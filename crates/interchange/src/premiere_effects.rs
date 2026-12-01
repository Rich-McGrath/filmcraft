//! Opacity and the fixed effects FilmCraft has a counterpart for (Timecode, Warp Stabilizer),
//! by the stable `ParameterID`s and value ranges observed in contributor-owned project XML.
//! Display names are UI-language text and are not matched. Original work.
use super::xml::child_text;
use super::{error, referred, spend, static_parameter_value, value, warning};
use crate::{Report, Result};
use filmcraft_geom::Vec2;
use filmcraft_project::{EffectInstance, Interpolation, Keyframe, Param, ParamKind, ParamValue, find_effect};
use filmcraft_time::Tick;
use roxmltree::Node;
use std::collections::BTreeMap;

/// A component's parameters by `ParameterID`; the first of a repeated identifier is kept.
pub(super) fn params_by_id<'a, 'i>(component: Node<'a, 'i>, ids: &BTreeMap<&str, Node<'a, 'i>>, work: &mut usize) -> Result<BTreeMap<&'a str, Node<'a, 'i>>> {
    let mut found = BTreeMap::new();
    for pointer in component.descendants().filter(|n| n.has_tag_name("Param")) {
        let Some(p) = referred(Some(pointer), ids, "ObjectRef") else { continue };
        spend(work, p)?;
        if let Some(id) = child_text(p, "ParameterID") {
            found.entry(id).or_insert(p);
        }
    }
    Ok(found)
}

/// A finite number within `min..=max`; a value outside is clamped.
fn number(raw: &str, min: f64, max: f64) -> Result<f64> {
    let n: f64 = raw.trim().parse().map_err(|_| error("invalid effect number"))?;
    if !n.is_finite() {
        return Err(error("non-finite effect number"));
    }
    Ok(n.clamp(min, max))
}

/// A stored switch.
fn switch(raw: &str) -> Option<bool> {
    match raw.trim() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

/// A normalised `x:y` point.
pub(super) fn point(raw: &str) -> Option<Vec2> {
    let (x, y) = raw.split_once(':')?;
    let (x, y) = (x.trim().parse::<f64>().ok()?, y.trim().parse::<f64>().ok()?);
    (x.is_finite() && y.is_finite() && x.abs() <= 1_000_000.0 && y.abs() <= 1_000_000.0).then(|| Vec2::new(x, y))
}

/// A scalar parameter within `min..=max`: its static value and its keyframes, linear or hold.
pub(super) fn scalar(p: Node<'_, '_>, min: f64, max: f64, what: &str, report: &mut Report) -> Result<Option<Param>> {
    let Some(raw) = static_parameter_value(p) else { return Ok(None) };
    let mut param = Param::new(ParamValue::Float(number(raw, min, max)?));
    let hold = child_text(p, "DiscontinuousInterpolate").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    for entry in child_text(p, "Keyframes").unwrap_or("").split(';').filter(|s| !s.trim().is_empty()) {
        if param.keyframes.len() >= 10000 {
            return Err(error(format!("too many {what} keyframes")));
        }
        let mut fields = entry.split(',');
        let time: i64 = fields.next().and_then(|t| t.trim().parse().ok()).ok_or_else(|| error(format!("invalid {what} keyframe time")))?;
        if !(0..=Tick::MAX.0).contains(&time) {
            return Err(error(format!("{what} keyframe outside tick bounds")));
        }
        let v = number(fields.next().ok_or_else(|| error(format!("{what} keyframe missing value")))?, min, max)?;
        let mut k = Keyframe::new(Tick(time), ParamValue::Float(v));
        k.interp = if hold { Interpolation::Hold } else { Interpolation::Linear };
        param.keyframes.push(k);
    }
    param.keyframes.sort_by_key(|k| k.time);
    if param.keyframes.windows(2).any(|k| k[0].time == k[1].time) {
        return Err(error(format!("duplicate {what} keyframe time")));
    }
    if !param.keyframes.is_empty() {
        warning(report, format!("{what} keyframe values/times imported; easing approximated by linear or hold segments"));
    }
    Ok(Some(param))
}

/// FilmCraft's blend mode for the position Premiere stores of its Blend Mode menu. The stored
/// range is 0..=31: the 27 modes in the menu's order with the five separators between its six
/// groups counted. `None` for a separator or a position outside the menu.
pub(super) fn blend_mode(position: u32) -> Option<u32> {
    // The first menu position of each group, and the modes before it.
    const GROUPS: [(u32, u32, u32); 6] = [(0, 2, 0), (3, 5, 2), (9, 5, 7), (15, 7, 12), (23, 4, 19), (28, 4, 23)];
    GROUPS.iter().find(|(first, len, _)| (*first..first + len).contains(&position)).map(|(first, _, before)| before + position - first)
}

/// Opacity and blend mode of the intrinsic Opacity component: the opacity (parameter 1, with its
/// keyframes) and the blend mode (parameter 3, a menu position).
pub(super) fn opacity<'a, 'i>(
    component: Node<'a, 'i>,
    ids: &BTreeMap<&str, Node<'a, 'i>>,
    work: &mut usize,
    label: &str,
    report: &mut Report,
) -> Result<(Option<Param>, Option<u32>)> {
    let params = params_by_id(component, ids, work)?;
    let level = match params.get("1") {
        Some(p) => scalar(*p, 0.0, 100.0, "Opacity", report)?,
        None => None,
    };
    let mut blend = None;
    if let Some(raw) = params.get("3").and_then(|p| static_parameter_value(*p)) {
        match raw.trim().parse::<u32>().ok().and_then(blend_mode) {
            Some(mode) => blend = Some(mode),
            None => warning(report, format!("{label}: blend mode {raw} is not a known menu position; Normal used")),
        }
        if params.get("3").is_some_and(|p| child_text(*p, "Keyframes").is_some()) {
            warning(report, format!("{label}: animated blend mode unsupported; its first value used"));
        }
    }
    Ok((level, blend))
}

/// Set `effect`'s parameter `key` from the stored static value of `p`, by the kind FilmCraft
/// defines for it. A choice outside FilmCraft's options and an unreadable value are left at the
/// default and returned as `false`.
fn set_static(effect: &mut EffectInstance, key: &str, p: Node<'_, '_>) -> Result<bool> {
    let Some(def) = find_effect(&effect.effect).and_then(|d| d.params.iter().find(|d| d.id == key)) else { return Ok(false) };
    let Some(raw) = static_parameter_value(p) else { return Ok(false) };
    let value = match &def.kind {
        ParamKind::Bool => switch(raw).map(ParamValue::Bool),
        ParamKind::Float { min, max, .. } => Some(ParamValue::Float(number(raw, *min, *max)?)),
        ParamKind::Choice(options) => raw.trim().parse::<u32>().ok().filter(|c| (*c as usize) < options.len()).map(ParamValue::Choice),
        ParamKind::Point => point(raw).map(ParamValue::Vec2),
        _ => None,
    };
    Ok(match value {
        Some(v) => {
            effect.params.insert(key.to_string(), Param::new(v));
            true
        }
        None => false,
    })
}

/// A fixed effect with a FilmCraft counterpart, by `(ParameterID, FilmCraft parameter)` pairs.
/// Static values only: an animated parameter keeps its first value, with a warning.
fn mapped<'a, 'i>(
    id: &str,
    pairs: &[(&str, &str)],
    component: Node<'a, 'i>,
    ids: &BTreeMap<&str, Node<'a, 'i>>,
    work: &mut usize,
    label: &str,
    report: &mut Report,
) -> Result<Option<EffectInstance>> {
    let Some(def) = find_effect(id) else { return Ok(None) };
    let mut effect = def.instance();
    effect.enabled = !matches!(value(component, "Bypass"), Some("true" | "1"));
    let params = params_by_id(component, ids, work)?;
    for (pid, key) in pairs {
        let Some(p) = params.get(pid) else { continue };
        if !set_static(&mut effect, key, *p)? {
            warning(report, format!("{label}: {} {key} could not be read; default kept", def.name));
        }
        if child_text(*p, "Keyframes").is_some() {
            warning(report, format!("{label}: animated {} {key} unsupported; its first value used", def.name));
        }
    }
    Ok(Some(effect))
}

/// The Timecode effect: its position (normalised here, scaled to the frame on import) and opacity.
/// Its size is a different measure in FilmCraft and keeps FilmCraft's default.
pub(super) fn timecode<'a, 'i>(
    component: Node<'a, 'i>,
    ids: &BTreeMap<&str, Node<'a, 'i>>,
    work: &mut usize,
    label: &str,
    report: &mut Report,
) -> Result<Option<EffectInstance>> {
    let effect = mapped("timecode", &[("1", "position"), ("3", "opacity")], component, ids, work, label, report)?;
    if effect.is_some() {
        warning(report, "Timecode position and opacity imported; size, format, source and offset keep FilmCraft's defaults");
    }
    Ok(effect)
}

/// The Warp Stabilizer's settings. Its stored analysis is opaque and is not imported.
pub(super) fn warp_stabilizer<'a, 'i>(
    component: Node<'a, 'i>,
    ids: &BTreeMap<&str, Node<'a, 'i>>,
    work: &mut usize,
    label: &str,
    report: &mut Report,
) -> Result<Option<EffectInstance>> {
    const PAIRS: &[(&str, &str)] = &[
        ("19", "result"),
        ("20", "smoothness"),
        ("28", "method"),
        ("44", "preserve_scale"),
        ("22", "framing"),
        ("4", "max_scale"),
        ("3", "action_safe"),
        ("16", "additional_scale"),
        ("36", "detailed"),
        ("23", "crop_less"),
    ];
    let effect = mapped("warp_stabilizer", PAIRS, component, ids, work, label, report)?;
    if effect.is_some() {
        warning(report, "Warp Stabilizer settings imported; its stored analysis is not, so FilmCraft stabilises the clip itself and the result can differ");
    }
    Ok(effect)
}

/// Normalised points of an imported effect become sequence pixels.
pub(super) fn in_pixels(effect: &mut EffectInstance, keys: &[&str], width: u32, height: u32) {
    for key in keys {
        if let Some(param) = effect.params.get_mut(*key) {
            param.map_values(|value| match value {
                ParamValue::Vec2(p) if !p.x.is_nan() && !p.y.is_nan() => ParamValue::Vec2(Vec2::new(p.x * f64::from(width), p.y * f64::from(height))),
                other => other,
            });
        }
    }
}
