//! Graphic clips: text and shape layers.
//!
//! A graphic clip is a track item whose project item is an [`ItemKind::Graphic`](crate::ItemKind)
//! source (a transparent canvas the size of the sequence frame). Its **layers** are effect
//! instances of the hidden effects [`TEXT_LAYER`] and [`SHAPE_LAYER`] in the clip's effect list,
//! in paint order (first = back). Being effect instances, layers serialize with the project, get
//! keyframes for every animatable property (Source Text holds), show in Effect Controls, and copy
//! with the clip — like Premiere's Text / Shape components. Standard effects on the clip apply to
//! the composed graphic; Motion and Opacity apply last.
//!
//! [`eval_layer`] evaluates a layer at a clip time into a plain [`LayerSpec`] that renderers and
//! editors use.

use filmcraft_geom::Vec2;
use filmcraft_time::Tick;

use crate::effect::{EffectDef, EffectInstance, EffectKind, ParamDef, ParamKind};
use crate::keyframe::{Param, ParamValue};

pub const TEXT_LAYER: &str = "graphic_text";
pub const SHAPE_LAYER: &str = "graphic_shape";

pub const ALIGN_OPTS: &[&str] = &["Left", "Center", "Right", "Justify"];
pub const CAPS_OPTS: &[&str] = &["Normal", "All Caps", "Small Caps"];
pub const STROKE_OPTS: &[&str] = &["Outer", "Center", "Inner"];
pub const SHAPE_OPTS: &[&str] = &["Rectangle", "Ellipse", "Polygon", "Path"];
pub const FILL_KIND_OPTS: &[&str] = &["Solid", "Linear Gradient"];

/// Whether an effect instance is a graphic layer.
pub fn is_layer_id(id: &str) -> bool {
    id == TEXT_LAYER || id == SHAPE_LAYER
}

pub fn is_layer(e: &EffectInstance) -> bool {
    is_layer_id(&e.effect)
}

/// Give every graphic layer without a uid (or with a uid another layer already uses) a fresh one
/// that is unique among `effects`; non-layer effects are left alone.
///
/// This is the project-format lazy upgrade: files written before layers had uids (or with a
/// duplicate written by a hostile/buggy producer) get stable identities when they are opened, so
/// reorder/delete/undo and the Program monitor's text editor keep addressing the same layer.
/// The optional `layer.uid` field means the file schema does not change; a save simply writes the
/// assigned uid. Returns whether anything changed.
pub fn ensure_layer_uids(effects: &mut [EffectInstance]) -> bool {
    let mut used: std::collections::BTreeSet<u64> =
        effects.iter().filter(|e| is_layer(e)).filter_map(|e| e.layer.as_ref()).map(|x| x.uid).filter(|uid| *uid != 0).collect();
    let mut seen = std::collections::BTreeSet::new();
    let mut next = 1u64;
    let mut changed = false;
    for e in effects.iter_mut().filter(|e| is_layer(e)) {
        let uid = e.layer.as_ref().map_or(0, |x| x.uid);
        if uid != 0 && seen.insert(uid) {
            continue;
        }
        // Zero means "not assigned yet"; a repeated uid must move to a free one so two identical
        // layers can never share an identity.
        while used.contains(&next) {
            let Some(after) = next.checked_add(1) else {
                // A hostile file used every uid; leave this layer without one rather than loop.
                next = 0;
                break;
            };
            next = after;
        }
        if next == 0 {
            continue;
        }
        e.layer.get_or_insert_with(Default::default).uid = next;
        used.insert(next);
        seen.insert(next);
        changed = true;
        next = next.saturating_add(1);
    }
    changed
}

fn p(id: &'static str, label: &'static str, kind: ParamKind, default: ParamValue, animatable: bool, group: &'static str) -> ParamDef {
    ParamDef { id, label, kind, default, animatable, group: if group.is_empty() { None } else { Some(group) } }
}
fn fl(id: &'static str, label: &'static str, def: f64, (min, max): (f64, f64), (smin, smax): (f64, f64), unit: &'static str, group: &'static str) -> ParamDef {
    p(id, label, ParamKind::Float { min, max, soft_min: smin, soft_max: smax, unit, decimals: 1 }, ParamValue::Float(def), true, group)
}
fn bo(id: &'static str, label: &'static str, v: bool, group: &'static str) -> ParamDef {
    p(id, label, ParamKind::Bool, ParamValue::Bool(v), false, group)
}
fn co(id: &'static str, label: &'static str, c: [f32; 4], group: &'static str) -> ParamDef {
    p(id, label, ParamKind::Color, ParamValue::Color(c), true, group)
}
fn chc(id: &'static str, label: &'static str, opts: &'static [&'static str], def: u32, group: &'static str) -> ParamDef {
    p(id, label, ParamKind::Choice(opts), ParamValue::Choice(def), false, group)
}
fn tx(id: &'static str, label: &'static str, def: &str, animatable: bool, group: &'static str) -> ParamDef {
    p(id, label, ParamKind::Text, ParamValue::Text(def.into()), animatable, group)
}

fn appearance() -> Vec<ParamDef> {
    const A: &str = "Appearance";
    vec![
        bo("fill", "Fill", true, A),
        co("fill_color", "Fill Color", [1.0, 1.0, 1.0, 1.0], A),
        chc("fill_kind", "Fill Type", FILL_KIND_OPTS, 0, A),
        co("gradient_start", "Gradient Start", [1.0, 1.0, 1.0, 1.0], A),
        co("gradient_end", "Gradient End", [0.15, 0.15, 0.15, 1.0], A),
        p("gradient_angle", "Gradient Angle", ParamKind::Angle, ParamValue::Float(0.0), true, A),
        fl("gradient_offset", "Gradient Position", 0.0, (-100.0, 100.0), (-100.0, 100.0), "%", A),
        bo("stroke", "Stroke", false, A),
        co("stroke_color", "Stroke Color", [0.0, 0.0, 0.0, 1.0], A),
        fl("stroke_width", "Stroke Width", 4.0, (0.0, 1000.0), (0.0, 100.0), "", A),
        chc("stroke_type", "Stroke Type", STROKE_OPTS, 0, A),
        bo("stroke2", "Stroke 2", false, A),
        co("stroke2_color", "Stroke 2 Color", [1.0, 0.85, 0.2, 1.0], A),
        fl("stroke2_width", "Stroke 2 Width", 10.0, (0.0, 1000.0), (0.0, 100.0), "", A),
        chc("stroke2_type", "Stroke 2 Type", STROKE_OPTS, 0, A),
        bo("background", "Background", false, A),
        co("background_color", "Background Color", [0.0, 0.0, 0.0, 1.0], A),
        fl("background_opacity", "Background Opacity", 75.0, (0.0, 100.0), (0.0, 100.0), "%", A),
        fl("background_size", "Background Size", 12.0, (0.0, 1000.0), (0.0, 100.0), "", A),
        fl("background_radius", "Background Corner Radius", 0.0, (0.0, 1000.0), (0.0, 100.0), "", A),
        bo("shadow", "Shadow", false, A),
        bo("shadow_only", "Shadow Only", false, A),
        co("shadow_color", "Shadow Color", [0.0, 0.0, 0.0, 1.0], A),
        fl("shadow_opacity", "Shadow Opacity", 75.0, (0.0, 100.0), (0.0, 100.0), "%", A),
        p("shadow_angle", "Shadow Angle", ParamKind::Angle, ParamValue::Float(135.0), true, A),
        fl("shadow_distance", "Shadow Distance", 10.0, (0.0, 1000.0), (0.0, 100.0), "", A),
        fl("shadow_size", "Shadow Size", 0.0, (0.0, 1000.0), (0.0, 100.0), "", A),
        fl("shadow_blur", "Shadow Blur", 40.0, (0.0, 1000.0), (0.0, 200.0), "", A),
    ]
}

fn transform() -> Vec<ParamDef> {
    const T: &str = "Transform";
    vec![
        p("position", "Position", ParamKind::Point, ParamValue::Vec2(Vec2::new(f64::NAN, f64::NAN)), true, T),
        p("anchor", "Anchor Point", ParamKind::Point, ParamValue::Vec2(Vec2::new(0.0, 0.0)), true, T),
        fl("scale", "Scale", 100.0, (0.0, 100_000.0), (0.0, 400.0), "%", T),
        fl("scale_width", "Scale Width", 100.0, (0.0, 100_000.0), (0.0, 400.0), "%", T),
        bo("uniform_scale", "Uniform Scale", true, T),
        p("rotation", "Rotation", ParamKind::Angle, ParamValue::Float(0.0), true, T),
        fl("opacity", "Opacity", 100.0, (0.0, 100.0), (0.0, 100.0), "%", T),
    ]
}

fn layer_def(id: &'static str, name: &'static str, mut params: Vec<ParamDef>) -> EffectDef {
    params.extend(appearance());
    params.extend(transform());
    EffectDef { id, name, kind: EffectKind::Video, category: &[], params, intrinsic: false, accelerated: true, float32: true, yuv: false }
}

/// Definitions of the two layer kinds (appended to the effect registry; not in the Effects panel).
pub(crate) fn layer_defs() -> Vec<EffectDef> {
    const X: &str = "Text";
    const S: &str = "Shape";
    vec![
        layer_def(
            TEXT_LAYER,
            "Text",
            vec![
                tx("name", "Layer Name", "", false, ""),
                tx("text", "Source Text", "", true, ""),
                tx("font", "Font", "Inter", false, X),
                tx("font_style", "Font Style", "Regular", false, X),
                fl("size", "Font Size", 100.0, (1.0, 2000.0), (6.0, 400.0), "", X),
                chc("align", "Alignment", ALIGN_OPTS, 0, X),
                fl("tracking", "Tracking", 0.0, (-1000.0, 10_000.0), (-200.0, 1000.0), "", X),
                bo("kerning", "Metrics Kerning", true, X),
                bo("ligatures", "Ligatures", true, X),
                fl("leading", "Leading", 0.0, (-5000.0, 5000.0), (-100.0, 400.0), "", X),
                fl("baseline_shift", "Baseline Shift", 0.0, (-5000.0, 5000.0), (-100.0, 100.0), "", X),
                bo("faux_bold", "Faux Bold", false, X),
                bo("faux_italic", "Faux Italic", false, X),
                chc("caps", "Capitalisation", CAPS_OPTS, 0, X),
                bo("underline", "Underline", false, X),
                bo("strikethrough", "Strikethrough", false, X),
                fl("box_width", "Text Box Width", 0.0, (0.0, 100_000.0), (0.0, 3840.0), "", X),
                fl("box_height", "Text Box Height", 0.0, (0.0, 100_000.0), (0.0, 2160.0), "", X),
                bo("vertical", "Vertical Text", false, X),
            ],
        ),
        layer_def(
            SHAPE_LAYER,
            "Shape",
            vec![
                tx("name", "Layer Name", "", false, ""),
                chc("shape", "Shape", SHAPE_OPTS, 0, S),
                p("size", "Size", ParamKind::Point, ParamValue::Vec2(Vec2::new(400.0, 200.0)), true, S),
                fl("sides", "Polygon Sides", 6.0, (3.0, 64.0), (3.0, 16.0), "", S),
                fl("corner_radius", "Corner Radius", 0.0, (0.0, 10_000.0), (0.0, 200.0), "", S),
                p("points", "Path Points", ParamKind::Curve { hue: false }, ParamValue::Curve(vec![]), false, S),
            ],
        ),
    ]
}

/// A linear fill across the layer's local bounds. Colours are sRGB-encoded straight RGBA.
/// Angle is degrees clockwise on screen (y down); 0 runs left to right.
#[derive(Clone, Debug, PartialEq)]
pub struct LinearGradient {
    pub start: [f32; 4],
    pub end: [f32; 4],
    pub angle: f32,
    /// Offset along the ramp, as a percentage of its full span.
    pub offset: f32,
    /// Optional radial center relative to the top left, and radius in local pixels.
    pub radial: Option<[f32; 3]>,
    /// Imported ramps in non-linear projects interpolate encoded channels.
    pub encoded: bool,
    /// A path gradient uses absolute layer coordinates, independent of
    /// the animated contour's current bounding box.
    pub vector: Option<VectorGradient>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VectorGradient {
    pub origin: [f32; 2],
    pub axis: [f32; 2],
    pub radial: bool,
    pub stops: Vec<(f32, [f32; 4])>,
    /// Independent transparency positions, sorted with their associated opacity.
    pub alpha_stops: Vec<(f32, f32)>,
    pub opacity: f32,
}

fn path_gradient(e: &EffectInstance, t: Tick) -> Option<VectorGradient> {
    let ParamValue::Text(data) = &e.params.get("fc_path_stops")?.value else { return None };
    if data.len() > 16384 {
        return None;
    }
    let mut stops: Vec<(f32, [f32; 4])> = serde_json::from_str(data).ok()?;
    if !(2..=64).contains(&stops.len())
        || stops.windows(2).any(|p| p[0].0 > p[1].0)
        || stops.iter().any(|(p, c)| !(0.0..=1.).contains(p) || c.iter().any(|x| !(0.0..=1.).contains(x)))
    {
        return None;
    }
    let point = |key: &str| {
        let ParamValue::Vec2(p) = e.params.get(key)?.value_at(t) else { return None };
        (p.x.abs() <= 100000. && p.y.abs() <= 100000.).then_some([p.x as f32, p.y as f32])
    };
    let origin = point("fc_path_from")?;
    let end = point("fc_path_to")?;
    let axis = [end[0] - origin[0], end[1] - origin[1]];
    if axis[0] * axis[0] + axis[1] * axis[1] < 1e-6 {
        return None;
    }
    stops.first_mut()?.1 = cc(e, "gradient_start", t);
    stops.last_mut()?.1 = cc(e, "gradient_end", t);
    let weights = match e.params.get("fc_path_mid_weights").map(|p| &p.value) {
        Some(ParamValue::Text(s)) if s.len() <= 2048 && e.params.contains_key("fc_mid_link") => {
            let weights: Vec<f32> = serde_json::from_str(s).ok()?;
            if weights.len() != stops.len() || weights.iter().any(|w| !(0.0..=1.0).contains(w)) {
                return None;
            }
            Some((weights, cc(e, "fc_mid_original", t), cc(e, "fc_mid_color", t)))
        }
        _ => None,
    };
    let standalone = e.params.contains_key("fc_path_alpha_value_0");
    let mut alpha_stops = Vec::with_capacity(stops.len());
    let count = stops.len();
    for (i, (p, c)) in stops.iter_mut().enumerate() {
        if i > 0
            && i + 1 < count
            && let Some(value) = e.params.get(&format!("fc_path_color_{i}"))
        {
            *c = value.value_at(t).as_color()?;
        }
        // Apply the linked palette delta after evaluating the user's stop
        // edits. Alpha uses its own curve and must not track palette color.
        if let Some((weights, old, new)) = &weights
            && old != new
        {
            for j in 0..3 {
                c[j] = (c[j] + weights[i] * (new[j] - old[j])).clamp(0., 1.);
            }
        }
        if c.iter().any(|v| !v.is_finite()) {
            return None;
        }
        if standalone {
            continue;
        }
        let at = if let Some(value) = e.params.get(&format!("fc_path_alpha_pos_{i}")) { (value.value_at(t).as_f64()? / 100.) as f32 } else { *p };
        if !(0.0..=1.).contains(&at) {
            return None;
        }
        alpha_stops.push((at, c[3].clamp(0., 1.)));
    }
    if standalone {
        for i in 0..64 {
            let Some(value) = e.params.get(&format!("fc_path_alpha_value_{i}")) else { break };
            let at = (e.params.get(&format!("fc_path_alpha_pos_{i}"))?.value_at(t).as_f64()? / 100.) as f32;
            let alpha = (value.value_at(t).as_f64()? / 100.) as f32;
            if !(0.0..=1.).contains(&at) || !(0.0..=1.).contains(&alpha) {
                return None;
            }
            alpha_stops.push((at, alpha));
        }
        if alpha_stops.len() < 2 {
            return None;
        }
    }
    alpha_stops.sort_by(|a, b| a.0.total_cmp(&b.0));
    let opacity = ff(e, "fc_path_opacity", t) / 100.;
    if !(0.0..=1.).contains(&opacity) {
        return None;
    }
    Some(VectorGradient { origin, axis, radial: bb(e, "fc_path_radial", t), stops, alpha_stops, opacity })
}

/// Repeating rectangular grid measured from the plate's top-left corner.
#[derive(Clone, Debug, PartialEq)]
pub struct GridPaint {
    pub shear: f64,
    pub anchor: [f32; 2],
    pub cell: [f32; 2],
    pub border: f32,
}

fn grid_paint(e: &EffectInstance, t: Tick) -> Option<GridPaint> {
    let pair = |key: &str| {
        let point = e.params.get(key)?.value_at(t).as_vec2()?;
        (point.x.abs() <= 100_000. && point.y.abs() <= 100_000.).then_some([point.x as f32, point.y as f32])
    };
    let anchor = pair("fc_grid_anchor")?;
    let cell = pair("fc_grid_cell")?;
    let border = ff(e, "fc_grid_border", t);
    let shear = e.params.get("fc_grid_shear").and_then(|p| p.value_at(t).as_f64()).filter(|v| v.abs() <= 1000.).unwrap_or(0.);
    (cell.iter().all(|&v| v >= 0.001) && (0.0..=100_000.).contains(&border)).then_some(GridPaint { anchor, cell, border, shear })
}

/// Fill / strokes / background / shadow of a layer (colours are sRGB-encoded straight RGBA).
#[derive(Clone, Debug, PartialEq)]
pub struct Appearance {
    pub fill: Option<[f32; 4]>,
    /// Set when Fill Type is Linear Gradient. Replaces the solid fill. A text run with its own
    /// fill colour stays solid; the other characters keep the ramp.
    pub gradient: Option<LinearGradient>,
    pub grid: Option<GridPaint>,
    /// Enabled strokes, outermost last.
    pub strokes: Vec<Stroke>,
    /// (colour with opacity in alpha, padding px, corner radius px).
    pub background: Option<([f32; 4], f32, f32)>,
    pub shadow: Option<Shadow>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    pub style: StrokeStyle,
    /// Resolved styles in the same order as `TextProps::runs`.
    pub runs: Vec<StrokeStyle>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrokeStyle {
    pub enabled: bool,
    pub color: [f32; 4],
    /// Width in layer pixels.
    pub width: f32,
    /// 0 outer, 1 centre, 2 inner.
    pub kind: u32,
}

impl StrokeStyle {
    pub fn active(&self) -> bool {
        self.enabled && self.width.is_finite() && self.width > 0.0
    }

    fn with_char_style(self, c: &crate::graphic_design::CharStyle, second: bool) -> Self {
        let (enabled, color, width, kind) =
            if second { (c.stroke2, c.stroke2_color, c.stroke2_width, c.stroke2_type) } else { (c.stroke, c.stroke_color, c.stroke_width, c.stroke_type) };
        Self {
            enabled: enabled.unwrap_or(self.enabled),
            color: color.unwrap_or(self.color),
            width: width.filter(|v| v.is_finite()).map_or(self.width, |v| v.clamp(0.0, 1000.0)),
            kind: kind.filter(|v| *v <= 2).unwrap_or(self.kind),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shadow {
    pub only: bool,
    /// Colour with opacity in alpha.
    pub color: [f32; 4],
    /// Offset in layer pixels (from angle and distance; 135° casts down-right).
    pub offset: (f32, f32),
    pub size: f32,
    pub blur: f32,
}

/// Layer → graphic-source transform parameters.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerTransform {
    pub position: Vec2,
    pub anchor: Vec2,
    pub scale: Vec2,
    pub rotation: f64,
    pub opacity: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextProps {
    pub text: String,
    pub font: String,
    pub style: String,
    pub size: f32,
    /// 0 left, 1 centre, 2 right, 3 justify.
    pub align: u32,
    pub tracking: f32,
    pub kerning: bool,
    pub ligatures: bool,
    pub leading: f32,
    pub baseline_shift: f32,
    pub faux_bold: bool,
    pub faux_italic: bool,
    /// 0 normal, 1 all caps, 2 small caps.
    pub caps: u32,
    pub underline: bool,
    pub strikethrough: bool,
    /// Paragraph-text box width (0 = point text).
    pub box_width: f32,
    /// Paragraph-text box height: lines that do not fit are not shown (0 = as tall as the text).
    pub box_height: f32,
    /// Vertical text (characters stacked top to bottom; columns right to left).
    pub vertical: bool,
    /// Per-character style overrides as *byte* ranges of `text` (sorted, non-overlapping).
    pub runs: Vec<(std::ops::Range<usize>, crate::graphic_design::CharStyle)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShapeProps {
    /// 0 rectangle, 1 ellipse, 2 polygon, 3 path.
    pub shape: u32,
    pub size: (f32, f32),
    pub sides: u32,
    pub corner_radius: f32,
    /// Path vertices in layer pixels (shape 3), closed.
    pub points: Vec<[f32; 2]>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LayerContent {
    Text(TextProps),
    Shape(ShapeProps),
}

/// A layer evaluated at one time.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerSpec {
    pub name: String,
    pub enabled: bool,
    /// Stable layer id within the clip (0 = none).
    pub uid: u64,
    /// Responsive Design – Position.
    pub pin: Option<crate::graphic_design::Pin>,
    pub content: LayerContent,
    pub appearance: Appearance,
    pub transform: LayerTransform,
}

fn val(e: &EffectInstance, id: &str, t: Tick) -> ParamValue {
    match e.params.get(id) {
        Some(p) => p.value_at(t),
        None => crate::effect::find_effect(&e.effect).and_then(|d| d.param(id)).map(|d| d.default.clone()).unwrap_or(ParamValue::Float(0.0)),
    }
}
fn ff(e: &EffectInstance, id: &str, t: Tick) -> f32 {
    val(e, id, t).as_f64().unwrap_or(0.0) as f32
}
fn bb(e: &EffectInstance, id: &str, t: Tick) -> bool {
    val(e, id, t).as_bool().unwrap_or(false)
}
fn cc(e: &EffectInstance, id: &str, t: Tick) -> [f32; 4] {
    val(e, id, t).as_color().unwrap_or([1.0, 1.0, 1.0, 1.0])
}
// A tritone is piecewise linear in its palette. Change only the
// midtone contribution, retaining source alpha and the other two colors.
fn paint_color(e: &EffectInstance, id: &str, t: Tick) -> [f32; 4] {
    let mut paint = cc(e, id, t);
    if e.params.contains_key("fc_mid_weights") && matches!(id, "fill_color" | "stroke_color") {
        let weights = vv(e, "fc_mid_weights", t);
        let weight = if id == "fill_color" { weights.x } else { weights.y } as f32;
        let old = cc(e, "fc_mid_original", t);
        let new = cc(e, "fc_mid_color", t);
        if (0.0..=1.).contains(&weight) && new != old {
            for i in 0..3 {
                paint[i] = (paint[i] + (new[i] - old[i]) * weight).clamp(0., 1.);
            }
        }
    }
    paint
}
fn ch(e: &EffectInstance, id: &str, t: Tick) -> u32 {
    match val(e, id, t) {
        ParamValue::Choice(c) => c,
        v => v.as_f64().unwrap_or(0.0) as u32,
    }
}
fn ss(e: &EffectInstance, id: &str, t: Tick) -> String {
    match val(e, id, t) {
        ParamValue::Text(s) => s,
        _ => String::new(),
    }
}
fn vv(e: &EffectInstance, id: &str, t: Tick) -> Vec2 {
    val(e, id, t).as_vec2().unwrap_or_default()
}

/// Largest shadow distance, size or blur, in layer pixels (the parameters' range).
const MAX_SHADOW_PX: f32 = 1000.0;

/// Evaluate a layer at clip (media) time `t`. `frame` is the graphic's canvas size; a NaN position
/// means the canvas centre.
pub fn eval_layer(e: &EffectInstance, t: Tick, frame: (u32, u32)) -> Option<LayerSpec> {
    let content = match e.effect.as_str() {
        TEXT_LAYER => LayerContent::Text({
            let text = ss(e, "text", t);
            let runs = byte_runs(&text, e.layer.as_ref().map_or(&[][..], |x| &x.runs[..]));
            TextProps {
                text,
                runs,
                font: ss(e, "font", t),
                style: ss(e, "font_style", t),
                size: ff(e, "size", t).max(0.1),
                align: ch(e, "align", t),
                tracking: ff(e, "tracking", t),
                kerning: bb(e, "kerning", t),
                ligatures: bb(e, "ligatures", t),
                leading: ff(e, "leading", t),
                baseline_shift: ff(e, "baseline_shift", t),
                faux_bold: bb(e, "faux_bold", t),
                faux_italic: bb(e, "faux_italic", t),
                caps: ch(e, "caps", t),
                underline: bb(e, "underline", t),
                strikethrough: bb(e, "strikethrough", t),
                box_width: ff(e, "box_width", t).max(0.0),
                box_height: ff(e, "box_height", t).max(0.0),
                vertical: bb(e, "vertical", t),
            }
        }),
        SHAPE_LAYER => {
            let sz = vv(e, "size", t);
            LayerContent::Shape(ShapeProps {
                shape: ch(e, "shape", t),
                size: (sz.x.max(0.0) as f32, sz.y.max(0.0) as f32),
                sides: ff(e, "sides", t).round().clamp(3.0, 64.0) as u32,
                corner_radius: ff(e, "corner_radius", t).max(0.0),
                points: val(e, "points", t).as_curve().map(<[_]>::to_vec).unwrap_or_default(),
            })
        }
        _ => return None,
    };
    let mut strokes = Vec::new();
    for (on, c, w, k) in [("stroke", "stroke_color", "stroke_width", "stroke_type"), ("stroke2", "stroke2_color", "stroke2_width", "stroke2_type")] {
        let style = StrokeStyle { enabled: bb(e, on, t), color: paint_color(e, c, t), width: ff(e, w, t).clamp(0.0, 1000.0), kind: ch(e, k, t) };
        let runs: Vec<_> = match &content {
            LayerContent::Text(text) => text.runs.iter().map(|(_, s)| style.with_char_style(s, on == "stroke2")).collect(),
            LayerContent::Shape(_) => Vec::new(),
        };
        if style.active() || runs.iter().any(StrokeStyle::active) {
            strokes.push(Stroke { style, runs });
        }
    }
    let background = bb(e, "background", t).then(|| {
        let mut c = cc(e, "background_color", t);
        c[3] *= (ff(e, "background_opacity", t) / 100.0).clamp(0.0, 1.0);
        (c, ff(e, "background_size", t).max(0.0), ff(e, "background_radius", t).max(0.0))
    });
    let shadow = bb(e, "shadow", t).then(|| {
        let mut c = cc(e, "shadow_color", t);
        c[3] *= (ff(e, "shadow_opacity", t) / 100.0).clamp(0.0, 1.0);
        // Premiere: 135° casts the shadow down and to the right.
        let a = (ff(e, "shadow_angle", t) - 90.0).to_radians();
        // Distance, size and blur size the layer's raster (and its blur kernel): keep them within
        // the parameters' own 0..1000 range, whatever a stored project or template says.
        // clamped as stored (f64): converting first would turn a huge finite value into infinity
        let d = val(e, "shadow_distance", t).as_f64().unwrap_or(0.0);
        let d = if d.is_finite() { d.clamp(0.0, f64::from(MAX_SHADOW_PX)) as f32 } else { 0.0 };
        let extent = |v: f32| if v.is_nan() { 0.0 } else { v.clamp(0.0, MAX_SHADOW_PX) };
        Shadow {
            only: bb(e, "shadow_only", t),
            color: c,
            offset: (a.cos() * d, a.sin() * d),
            size: extent(ff(e, "shadow_size", t)),
            blur: extent(ff(e, "shadow_blur", t)),
        }
    });
    let pos = vv(e, "position", t);
    let position = if pos.x.is_nan() || pos.y.is_nan() { Vec2::new(frame.0 as f64 / 2.0, frame.1 as f64 / 2.0) } else { pos };
    let position = if e.params.contains_key("fc_native_offset") {
        let offset = vv(e, "fc_native_offset", t);
        if offset.x.abs() <= 100_000. && offset.y.abs() <= 100_000. { Vec2::new(position.x + offset.x, position.y + offset.y) } else { position }
    } else {
        position
    };
    let s = ff(e, "scale", t) as f64 / 100.0;
    let sw = if bb(e, "uniform_scale", t) { s } else { ff(e, "scale_width", t) as f64 / 100.0 };
    let grid = grid_paint(e, t);
    let vector = path_gradient(e, t);
    let show_gradient = bb(e, "fill", t)
        && ch(e, "fill_kind", t) == 1
        && (!e.params.contains_key("fc_path_stops") || vector.is_some())
        && (!e.params.contains_key("fc_path_preview") || bb(e, "fc_path_preview", t));
    Some(LayerSpec {
        name: ss(e, "name", t),
        enabled: e.enabled
            && (!e.params.contains_key("fc_grid_cell") || grid.is_some())
            && (!e.params.contains_key("fc_rebased_strips") || bb(e, "fc_rebased_strips", t))
            && (!e.params.contains_key("fc_base_preview") || bb(e, "fc_base_preview", t)),
        uid: e.layer.as_ref().map_or(0, |x| x.uid),
        pin: e.layer.as_ref().and_then(|x| x.pin.clone()).filter(|p| p.any()),
        content,
        appearance: Appearance {
            grid,
            fill: bb(e, "fill", t).then(|| paint_color(e, "fill_color", t)),
            gradient: show_gradient.then(|| LinearGradient {
                vector,
                start: cc(e, "gradient_start", t),
                end: cc(e, "gradient_end", t),
                angle: ff(e, "gradient_angle", t),
                offset: ff(e, "gradient_offset", t).clamp(-100.0, 100.0),
                encoded: bb(e, "fc_encoded_gradient", t),
                radial: e.params.get("fc_gradient_radius").and_then(|r| {
                    let radius = r.value_at(t).as_f64()?;
                    let p = vv(e, "fc_gradient_center", t);
                    ((0.001..=100000.).contains(&radius) && p.x.abs() <= 100000. && p.y.abs() <= 100000.).then_some([p.x as f32, p.y as f32, radius as f32])
                }),
            }),
            strokes,
            background,
            shadow,
        },
        transform: LayerTransform {
            position,
            anchor: vv(e, "anchor", t),
            scale: Vec2::new(sw, s),
            rotation: ff(e, "rotation", t) as f64,
            opacity: if e.params.contains_key("fc_native_visibility") && ff(e, "fc_native_visibility", t) < 0.5 {
                0.
            } else {
                (ff(e, "opacity", t) / 100.0).clamp(0.0, 1.0)
            },
        },
    })
}

/// Character-offset style runs → byte ranges of `text` (clamped; empty runs dropped).
pub fn byte_runs(text: &str, runs: &[crate::graphic_design::StyleRun]) -> Vec<(std::ops::Range<usize>, crate::graphic_design::CharStyle)> {
    if runs.is_empty() {
        return Vec::new();
    }
    let offs: Vec<usize> = text.char_indices().map(|(b, _)| b).chain(std::iter::once(text.len())).collect();
    let at = |c: usize| offs[c.min(offs.len() - 1)];
    runs.iter().map(|r| (at(r.start)..at(r.end), r.style.clone())).filter(|(r, s)| r.start < r.end && !s.is_empty()).collect()
}

/// Character count of a text layer's source text at time `t` (for style-run commands).
pub fn text_chars(e: &EffectInstance, t: Tick) -> usize {
    ss(e, "text", t).chars().count()
}

fn set(e: &mut EffectInstance, id: &str, v: ParamValue) {
    e.params.insert(id.to_string(), Param::new(v));
}

/// A fresh instance of a built-in layer effect (bare, with no parameters, if it were ever
/// missing from the registry; `set` adds the ones the constructors fill in).
fn layer_instance(id: &str) -> EffectInstance {
    crate::effect::find_effect(id).map(crate::effect::EffectDef::instance).unwrap_or_else(|| EffectInstance {
        effect: id.to_string(),
        enabled: true,
        params: Default::default(),
        masks: Vec::new(),
        post_fader: false,
        essential: false,
        layer: None,
        analysis: None,
    })
}

/// A new text layer at `position` (graphic canvas pixels).
pub fn new_text_layer(text: &str, position: Vec2, size: f64) -> EffectInstance {
    let mut e = layer_instance(TEXT_LAYER);
    set(&mut e, "text", ParamValue::Text(text.into()));
    set(&mut e, "position", ParamValue::Vec2(position));
    set(&mut e, "size", ParamValue::Float(size));
    e
}

/// A new vertical text layer (Graphics ▸ New Layer ▸ Vertical Text).
pub fn new_vertical_text_layer(text: &str, position: Vec2, size: f64) -> EffectInstance {
    let mut e = new_text_layer(text, position, size);
    set(&mut e, "vertical", ParamValue::Bool(true));
    e
}

/// Reset a layer's parameters to their defaults, keeping its content (name, text, shape kind,
/// geometry and path) — Graphics ▸ Reset All Parameters.
pub fn reset_layer_params(e: &mut EffectInstance) {
    const KEEP: &[&str] = &["name", "text", "shape", "size", "sides", "points", "vertical", "box_width", "box_height"];
    let Some(def) = crate::effect::find_effect(&e.effect) else { return };
    let mut fresh = def.instance();
    for k in KEEP {
        if let Some(p) = e.params.remove(*k) {
            fresh.params.insert((*k).to_string(), p);
        }
    }
    e.params = fresh.params;
}

/// A new shape layer centred at `position`.
pub fn new_shape_layer(shape: u32, position: Vec2, size: Vec2, points: Vec<[f32; 2]>) -> EffectInstance {
    let mut e = layer_instance(SHAPE_LAYER);
    set(&mut e, "shape", ParamValue::Choice(shape.min(3)));
    set(&mut e, "position", ParamValue::Vec2(position));
    set(&mut e, "size", ParamValue::Vec2(size));
    set(&mut e, "points", ParamValue::Curve(points));
    // shapes default to a red fill (Premiere's new-shape default is a coloured fill)
    set(&mut e, "fill_color", ParamValue::Color([0.85, 0.2, 0.25, 1.0]));
    e
}

/// Display name of a layer: its name, else the text (first line), else "Shape 01"-style.
pub fn layer_display_name(e: &EffectInstance, index: usize) -> String {
    let name = ss(e, "name", Tick::ZERO);
    if !name.is_empty() {
        return name;
    }
    if e.effect == TEXT_LAYER {
        let t = ss(e, "text", Tick::ZERO);
        let first = t.lines().next().unwrap_or("").trim().to_string();
        if first.is_empty() { "Text".into() } else { first.chars().take(40).collect() }
    } else {
        format!("Shape {:02}", index + 1)
    }
}

/// Indices (into `effects`) of the graphic layers, in paint order.
pub fn layer_indices(effects: &[EffectInstance]) -> Vec<usize> {
    effects.iter().enumerate().filter(|(_, e)| is_layer(e)).map(|(i, _)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers_round_trip_and_evaluate() {
        let mut e = new_text_layer("Hello", Vec2::new(100.0, 200.0), 72.0);
        e.params.get_mut("fill_color").unwrap().value = ParamValue::Color([1.0, 0.0, 0.0, 1.0]);
        let json = serde_json::to_string(&e).unwrap();
        let back: EffectInstance = serde_json::from_str(&json).unwrap();
        assert_eq!(back, e);
        let s = eval_layer(&back, Tick::ZERO, (1920, 1080)).unwrap();
        let LayerContent::Text(t) = &s.content else { panic!() };
        assert_eq!(t.text, "Hello");
        assert_eq!(t.size, 72.0);
        assert_eq!(t.font, "Inter");
        assert_eq!(s.appearance.fill, Some([1.0, 0.0, 0.0, 1.0]));
        assert!(s.appearance.gradient.is_none(), "solid fill stays solid");
        assert_eq!(s.transform.position, Vec2::new(100.0, 200.0));
        assert!(s.appearance.strokes.is_empty() && s.appearance.shadow.is_none());
        e.params.get_mut("fill_kind").unwrap().value = ParamValue::Choice(1);
        e.params.get_mut("gradient_start").unwrap().value = ParamValue::Color([1.0, 0.0, 0.0, 1.0]);
        e.params.get_mut("gradient_end").unwrap().value = ParamValue::Color([0.0, 0.0, 1.0, 1.0]);
        e.params.get_mut("gradient_angle").unwrap().value = ParamValue::Float(90.0);
        let g = eval_layer(&e, Tick::ZERO, (1920, 1080)).unwrap().appearance.gradient.expect("linear fill");
        assert_eq!(g.start, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(g.end, [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(g.angle, 90.0);
        assert!(is_layer(&e));
        assert_eq!(layer_display_name(&e, 0), "Hello");
    }

    #[test]
    fn assigning_a_new_layer_uid_never_reuses_an_existing_layers_uid() {
        let make = |uid| {
            let mut layer = new_text_layer("text", Vec2::new(10.0, 20.0), 40.0);
            layer.layer = Some(Box::new(crate::graphic_design::LayerExtra { uid, ..Default::default() }));
            layer
        };
        for initial in [[1, 0, 2, 1], [0, 1, 2, 1], [1, 2, 0, 1]] {
            let mut layers: Vec<_> = initial.into_iter().map(make).collect();
            assert!(ensure_layer_uids(&mut layers));
            let uids: Vec<_> = layers.iter().map(crate::gtemplate::layer_uid).collect();
            assert_eq!(uids.iter().copied().collect::<std::collections::BTreeSet<_>>().len(), 4, "{uids:?}");
            assert_eq!(uids[initial.iter().position(|uid| *uid == 1).unwrap()], 1);
            assert_eq!(uids[initial.iter().position(|uid| *uid == 2).unwrap()], 2);
            assert!(!ensure_layer_uids(&mut layers), "a second pass must preserve identity");
        }
    }

    #[test]
    fn layer_uids_are_unique_and_repair_legacy_or_duplicate_entries() {
        let a = new_text_layer("one", Vec2::new(10.0, 20.0), 40.0);
        let mut b = new_text_layer("two", Vec2::new(10.0, 20.0), 40.0);
        let mut shape = crate::effect::find_effect(SHAPE_LAYER).unwrap().instance();
        // Legacy file: no uids at all; one layer already carries a duplicate uid.
        assert_eq!(crate::gtemplate::layer_uid(&a), 0);
        b.layer = Some(Box::new(crate::graphic_design::LayerExtra { uid: 7, ..Default::default() }));
        shape.layer = Some(Box::new(crate::graphic_design::LayerExtra { uid: 7, ..Default::default() }));
        let mut effects = vec![a, b, shape];
        assert!(ensure_layer_uids(&mut effects));
        let uids: Vec<u64> = effects.iter().filter(|e| is_layer(e)).map(crate::gtemplate::layer_uid).collect();
        assert!(uids.iter().all(|uid| *uid != 0));
        let unique: std::collections::BTreeSet<u64> = uids.iter().copied().collect();
        assert_eq!(unique.len(), uids.len(), "every layer keeps its own identity: {uids:?}");
        // Idempotent: a second pass changes nothing.
        assert!(!ensure_layer_uids(&mut effects));
    }

    #[test]
    fn hostile_shadow_values_are_held_to_the_parameter_range() {
        let mut e = crate::effect::find_effect(SHAPE_LAYER).unwrap().instance();
        e.params.get_mut("shadow").unwrap().value = ParamValue::Bool(true);
        for (name, v) in [("shadow_distance", 1e30), ("shadow_size", f64::INFINITY), ("shadow_blur", 1e9)] {
            e.params.get_mut(name).unwrap().value = ParamValue::Float(v);
        }
        let sh = eval_layer(&e, Tick::ZERO, (1920, 1080)).unwrap().appearance.shadow.unwrap();
        assert!(sh.offset.0.abs() <= MAX_SHADOW_PX && sh.offset.1.abs() <= MAX_SHADOW_PX);
        assert_eq!((sh.size, sh.blur), (MAX_SHADOW_PX, MAX_SHADOW_PX));
        // below the parameter's range the shadow must not flip to the opposite side of its angle
        e.params.get_mut("shadow_distance").unwrap().value = ParamValue::Float(-50.0);
        assert_eq!(eval_layer(&e, Tick::ZERO, (1920, 1080)).unwrap().appearance.shadow.unwrap().offset, (0.0, 0.0));
        // a finite value beyond f32 range is capped, not dropped
        e.params.get_mut("shadow_distance").unwrap().value = ParamValue::Float(f64::MAX);
        let (ox, oy) = eval_layer(&e, Tick::ZERO, (1920, 1080)).unwrap().appearance.shadow.unwrap().offset;
        assert!((ox.hypot(oy) - MAX_SHADOW_PX).abs() < 0.01, "{ox} {oy}");
        e.params.get_mut("shadow_distance").unwrap().value = ParamValue::Float(f64::NAN);
        assert_eq!(eval_layer(&e, Tick::ZERO, (1920, 1080)).unwrap().appearance.shadow.unwrap().offset, (0.0, 0.0));
    }

    #[test]
    fn defaults_centre_and_shadow_direction() {
        let mut e = crate::effect::find_effect(SHAPE_LAYER).unwrap().instance();
        e.params.get_mut("shadow").unwrap().value = ParamValue::Bool(true);
        let s = eval_layer(&e, Tick::ZERO, (1920, 1080)).unwrap();
        assert_eq!(s.transform.position, Vec2::new(960.0, 540.0));
        let sh = s.appearance.shadow.unwrap();
        assert!(sh.offset.0 > 5.0 && sh.offset.1 > 5.0, "135° casts down-right: {:?}", sh.offset);
        assert_eq!(layer_display_name(&e, 2), "Shape 03");
    }

    #[test]
    fn source_text_keyframes_hold() {
        let mut e = new_text_layer("A", Vec2::new(0.0, 0.0), 50.0);
        let p = e.params.get_mut("text").unwrap();
        p.toggle_animation(Tick(0));
        p.set_at(Tick(100), ParamValue::Text("B".into()));
        let at = |t| match eval_layer(&e, Tick(t), (10, 10)).unwrap().content {
            LayerContent::Text(x) => x.text,
            _ => unreachable!(),
        };
        assert_eq!(at(50), "A");
        assert_eq!(at(150), "B");
    }
}

#[test]
fn tritone_gradient_preserves_alpha_and_stop_edits() {
    use crate::{Param, ParamValue as V};
    let mut e = new_shape_layer(0, Vec2::new(0., 0.), Vec2::new(20., 20.), vec![]);
    for (k, v) in [
        ("fc_path_stops", V::Text("[[0,[0,0,0,1]],[0.5,[1,0,0,1]],[1,[1,1,1,1]]]".into())),
        ("fc_path_from", V::Vec2(Vec2::new(0., 0.))),
        ("fc_path_to", V::Vec2(Vec2::new(20., 0.))),
        ("gradient_start", V::Color([0., 0., 0., 0.])),
        ("gradient_end", V::Color([1.; 4])),
        ("fc_path_color_1", V::Color([1., 0., 0.25, 0.75])),
        ("fc_mid_original", V::Color([1., 0., 0., 1.])),
        ("fc_mid_color", V::Color([0., 1., 0., 0.])),
        ("fc_mid_link", V::Text("test".into())),
        ("fc_path_mid_weights", V::Text("[0,1,0]".into())),
    ] {
        e.params.insert(k.into(), Param::new(v));
    }
    let gradient = path_gradient(&e, Tick::ZERO).unwrap();
    assert_eq!(gradient.stops[1].1, [0., 1., 0.25, 0.75]);
    assert_eq!(gradient.alpha_stops, [(0., 0.), (0.5, 0.75), (1., 1.)]);
    e.params.insert("fc_path_mid_weights".into(), Param::new(V::Text("[1]".into())));
    assert!(path_gradient(&e, Tick::ZERO).is_none());
}
