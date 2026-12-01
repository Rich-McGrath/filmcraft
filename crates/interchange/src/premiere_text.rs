//! A text layer's Source Text payload and transform as a FilmCraft text layer, by the JSON
//! fields and `ParameterID`s observed in contributor-owned project XML. Original work.
use super::effects::{params_by_id, point};
use super::xml::child_text;
use super::{static_parameter_value, warning};
use crate::{Report, Result};
use filmcraft_geom::Vec2;
use filmcraft_project::{EffectInstance, Param, ParamValue};
use roxmltree::Node;
use serde_json::Value;
use std::collections::BTreeMap;

/// A text layer's text and the style its payload states. A legacy payload states only the text.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Styled {
    /// The displayed text; empty for a layer with no text.
    pub text: String,
    /// The style values present, by FilmCraft text-layer parameter.
    pub style: BTreeMap<&'static str, ParamValue>,
    /// Several characters of the layer differ in font, size or colour.
    pub mixed: bool,
    /// A colour whose byte order the payload does not settle was left at its default.
    pub unread_color: bool,
}

/// The first value of a style sheet entry (`mParamValues` lists `[character index, value]`
/// runs), and whether a later run differs from it.
fn first_run<'v>(sheet: &'v Value, key: &str) -> (Option<&'v Value>, bool) {
    let runs = sheet.get(key).and_then(|k| k.get("mParamValues")).and_then(Value::as_array);
    let first = runs.and_then(|r| r.first()).and_then(|r| r.get(1));
    let differs = |a: &Value, b: &Value| match (a.as_f64(), b.as_f64()) {
        // Sizes a fraction of a pixel apart are one size.
        (Some(a), Some(b)) => (a - b).abs() > 1.0,
        _ => a != b,
    };
    let mixed = first.is_some_and(|f| runs.into_iter().flatten().filter_map(|r| r.get(1)).any(|v| differs(f, v)));
    (first, mixed)
}

/// A stored colour integer. Every colour observed has equal first and third bytes, which does not
/// settle whether red or blue comes first, so only such a colour is read.
fn color(v: &Value) -> Option<[f32; 4]> {
    let n = u32::try_from(v.as_u64()?).ok().filter(|n| *n <= 0x00FF_FFFF)?;
    let [_, a, g, b] = n.to_be_bytes();
    (a == b).then(|| [f32::from(a) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0, 1.0])
}

impl Styled {
    /// A payload that states only its text.
    pub(super) fn plain(text: String) -> Self {
        Styled { text, ..Default::default() }
    }

    /// The styled JSON payload's text and style. `None` when it has no `mText`.
    pub(super) fn from_json(document: &Value) -> Option<Self> {
        let param = document.get("mTextParam")?;
        let sheet = param.get("mStyleSheet")?;
        let text = sheet.get("mText")?.as_str()?.replace("\r\n", "\n").replace('\r', "\n");
        let mut s = Styled::plain(text);
        let finite = |v: Option<&Value>| v.and_then(Value::as_f64).filter(|n| n.is_finite());
        let (font, mixed_font) = first_run(sheet, "mFontName");
        if let Some(name) = font.and_then(Value::as_str).filter(|n| !n.is_empty() && n.len() <= 256 && !n.chars().any(char::is_control)) {
            // A PostScript name: `Family-Style`, or the family alone.
            let (family, style) = name.rsplit_once('-').filter(|(f, st)| !f.is_empty() && !st.is_empty()).unwrap_or((name, ""));
            s.style.insert("font", ParamValue::Text(family.into()));
            if !style.is_empty() {
                s.style.insert("font_style", ParamValue::Text(style.into()));
            }
        }
        let (size, mixed_size) = first_run(sheet, "mFontSize");
        if let Some(size) = finite(size).filter(|n| *n > 0.0) {
            s.style.insert("size", ParamValue::Float(size.clamp(1.0, 2000.0)));
        }
        let (fill, mixed_fill) = first_run(sheet, "mFillColor");
        match fill.map(color) {
            Some(Some(c)) => drop(s.style.insert("fill_color", ParamValue::Color(c))),
            Some(None) => s.unread_color = true,
            None => {}
        }
        s.mixed = mixed_font || mixed_size || mixed_fill;
        if let Some(on) = first_run(sheet, "mFillVisible").0.and_then(Value::as_bool) {
            s.style.insert("fill", ParamValue::Bool(on));
        }
        for (key, to) in [("mFauxBold", "faux_bold"), ("mFauxItalic", "faux_italic")] {
            if let Some(on) = first_run(sheet, key).0.and_then(Value::as_bool) {
                s.style.insert(to, ParamValue::Bool(on));
            }
        }
        if let Some(n) = finite(first_run(sheet, "mTracking").0) {
            s.style.insert("tracking", ParamValue::Float(n.clamp(-1000.0, 10_000.0)));
        }
        if first_run(sheet, "mStrokeVisible").0.and_then(Value::as_bool) == Some(true) {
            s.style.insert("stroke", ParamValue::Bool(true));
            if let Some(w) = finite(first_run(sheet, "mStrokeWidth").0) {
                s.style.insert("stroke_width", ParamValue::Float(w.clamp(0.0, 1000.0)));
            }
            match first_run(sheet, "mStrokeColor").0.map(color) {
                Some(Some(c)) => drop(s.style.insert("stroke_color", ParamValue::Color(c))),
                Some(None) => s.unread_color = true,
                None => {}
            }
        }
        // Alignment as observed: 0 on left-aligned titles, 2 on titles centred in a box that is
        // itself centred in the frame; 1 is then the remaining side.
        if let Some(align) = param.get("mAlignment").and_then(Value::as_u64).and_then(|a| [0u32, 2, 1].get(usize::try_from(a).ok()?).copied()) {
            s.style.insert("align", ParamValue::Choice(align));
        }
        if let Some(n) = finite(param.get("mLeading")) {
            s.style.insert("leading", ParamValue::Float(n.clamp(-5000.0, 5000.0)));
        }
        // A text box: both sides are stored; point text stores zeros.
        if let (Some(w), Some(h)) = (finite(param.get("mWidth")).filter(|n| *n > 0.0), finite(param.get("mHeight")).filter(|n| *n > 0.0)) {
            s.style.insert("box_width", ParamValue::Float(w.min(100_000.0)));
            s.style.insert("box_height", ParamValue::Float(h.min(100_000.0)));
        }
        if param.get("mIsVerticalText").and_then(Value::as_bool) == Some(true) {
            s.style.insert("vertical", ParamValue::Bool(true));
        }
        if param.get("mShadowVisible").and_then(Value::as_bool) == Some(true) {
            s.style.insert("shadow", ParamValue::Bool(true));
            for (key, to, max) in [
                ("mShadowAngle", "shadow_angle", 36_000.0),
                ("mShadowBlur", "shadow_blur", 1000.0),
                ("mShadowOffset", "shadow_distance", 1000.0),
                ("mShadowOpacity", "shadow_opacity", 100.0),
                ("mShadowSize", "shadow_size", 1000.0),
            ] {
                if let Some(n) = finite(param.get(key)) {
                    s.style.insert(to, ParamValue::Float(n.clamp(if to == "shadow_angle" { -max } else { 0.0 }, max)));
                }
            }
            match param.get("mShadowColor").map(color) {
                Some(Some(c)) => drop(s.style.insert("shadow_color", ParamValue::Color(c))),
                Some(None) => s.unread_color = true,
                None => {}
            }
        }
        Some(s)
    }
}

/// The FilmCraft text layer for `styled`, with the transform the layer's component `c` stores:
/// position (parameter 3) and anchor point (9), normalised here and scaled to the frame on import,
/// scale (4), rotation (7) and opacity (8). Static values; an animated one keeps its first.
pub(super) fn layer<'a, 'i>(
    styled: &Styled,
    c: Node<'a, 'i>,
    ids: &BTreeMap<&str, Node<'a, 'i>>,
    work: &mut usize,
    label: &str,
    report: &mut Report,
) -> Result<EffectInstance> {
    let mut e = filmcraft_project::graphic::new_text_layer(&styled.text, Vec2::new(0.5, 0.5), 54.0);
    for (key, value) in &styled.style {
        e.params.insert((*key).to_string(), Param::new(value.clone()));
    }
    e.enabled = !matches!(super::value(c, "Bypass"), Some("true" | "1"));
    let params = params_by_id(c, ids, work)?;
    let mut animated = false;
    let mut stored = |id: &str| {
        let p = params.get(id)?;
        animated |= child_text(*p, "Keyframes").is_some();
        static_parameter_value(*p)
    };
    for (id, key) in [("3", "position"), ("9", "anchor")] {
        if let Some(p) = stored(id).and_then(point) {
            e.params.insert(key.to_string(), Param::new(ParamValue::Vec2(p)));
        }
    }
    for (id, key, min, max) in [("4", "scale", 0.0, 100_000.0), ("7", "rotation", -1_000_000.0, 1_000_000.0), ("8", "opacity", 0.0, 100.0)] {
        if let Some(n) = stored(id).and_then(|raw| raw.trim().parse::<f64>().ok()).filter(|n| n.is_finite()) {
            e.params.insert(key.to_string(), Param::new(ParamValue::Float(n.clamp(min, max))));
        }
    }
    if animated {
        warning(report, format!("{label}: animated text layer transform unsupported; its first values used"));
    }
    if styled.mixed {
        warning(report, format!("{label}: text with several fonts, sizes or colours imported with its first character's style"));
    }
    if styled.unread_color {
        warning(report, format!("{label}: a text colour could not be read; FilmCraft's default kept"));
    }
    Ok(e)
}
