//! Convert a static native title to the same editable layers used by templates.
//! No archive, XML or component payload handling here. The input comes from
//! the typed craft-prproj reader.
//!
//! Evidence: T2 (local user-directed original native graphic and its sidecar).
//! Source components are listed top first. FilmCraft paints back to front.

use filmcraft_geom::Vec2;
use filmcraft_project::graphic::{new_shape_layer, new_text_layer};
use filmcraft_project::gtemplate::{ControlKind, GraphicsTemplate, TemplateControl, ensure_uids, layer_uid};
use filmcraft_project::{EffectInstance, Param, ParamValue};
use filmcraft_time::Tick;

use crate::{Error, Result};

/// A static graphic supplied by the shared reader. The installer owns the
/// package identity and gives it a revision-specific ID, independent of labels.
pub struct NativeGraphicInput {
    pub id: String,
    pub name: String,
    pub canvas: [u32; 2],
    pub duration: Tick,
    /// Source order, front to back.
    pub layers: Vec<NativeLayer>,
}

/// Static placement in the source canvas, with centre-anchored rectangles.
#[derive(serde::Deserialize)]
pub struct NativeLayer {
    pub label: String,
    pub position: [f64; 2],
    pub scale: f64,
    pub content: NativeContent,
    #[serde(default)]
    pub text_style: Option<craft_prproj::TextAppearance>,
}

impl TryFrom<craft_prproj::GraphicLayer> for NativeLayer {
    type Error = Error;
    fn try_from(raw: craft_prproj::GraphicLayer) -> Result<Self> {
        use craft_prproj::GraphicContent;
        let content = match raw.content {
            GraphicContent::Text { text, face } => NativeContent::Text { text, face },
            GraphicContent::Rectangle { size, rgb } => NativeContent::Rectangle { size, rgb },
            _ => return Err(invalid()),
        };
        Ok(Self { label: raw.label, position: raw.position, scale: raw.scale, content, text_style: raw.text_style })
    }
}

/// The supported subset of native graphic content.
#[derive(serde::Deserialize)]
pub enum NativeContent {
    /// Exact source string and referenced PostScript name.
    Text { text: String, face: String },
    /// Unscaled dimensions and sRGB fill.
    Rectangle { size: [f32; 2], rgb: [u8; 3] },
}

/// An editable template and the warnings to surface on installation and use.
pub struct NativeGraphic {
    pub template: GraphicsTemplate,
    pub warnings: Vec<String>,
}

fn invalid() -> Error {
    Error::Other("Invalid native graphic parameters".into())
}

fn set(layer: &mut EffectInstance, key: &str, value: ParamValue) {
    layer.params.insert(key.into(), Param::new(value));
}

fn convert(layer: NativeLayer) -> Result<EffectInstance> {
    if !layer.position.iter().all(|v| v.abs() <= 1_000_000.0) || !(0.0..=4000.0).contains(&layer.scale) {
        return Err(invalid());
    }
    let [x, y] = layer.position;
    let pos = Vec2::new(x, y);
    let mut result = match layer.content {
        NativeContent::Text { text, face } => {
            // T2 default for records without verified styling.
            let mut result = new_text_layer(&text, pos, 100.0);
            if let Some(style) = layer.text_style {
                if !(1.0..=2000.).contains(&style.size) || style.alignment > 2 {
                    return Err(invalid());
                }
                let [r, g, b] = style.fill.map(|v| f32::from(v) / 255.);
                set(&mut result, "size", ParamValue::Float(f64::from(style.size)));
                set(&mut result, "align", ParamValue::Choice(style.alignment));
                set(&mut result, "fill_color", ParamValue::Color([r, g, b, 1.]));
            }
            if !face.is_empty() {
                set(&mut result, "font", ParamValue::Text(face));
            }
            result
        }
        NativeContent::Rectangle { size, rgb } => {
            if !size.iter().all(|v| *v > 0.0 && *v <= 100_000.0) {
                return Err(invalid());
            }
            let [w, h] = size.map(f64::from);
            let mut result = new_shape_layer(0, pos, Vec2::new(w, h), Vec::new());
            let [r, g, b] = rgb.map(|v| f32::from(v) / 255.0);
            set(&mut result, "fill_color", ParamValue::Color([r, g, b, 1.0]));
            result
        }
    };
    set(&mut result, "scale", ParamValue::Float(layer.scale));
    set(&mut result, "name", ParamValue::Text(layer.label));
    Ok(result)
}

/// Make an independent editable template for placement with
/// [`GraphicsTemplate::instantiate`]. Do not invent shape controls from hidden
/// layer labels. The Properties panel edits native shape and text parameters.
pub fn native_graphic(input: NativeGraphicInput) -> Result<NativeGraphic> {
    if input.id.trim().is_empty() || input.duration <= Tick::ZERO || input.duration > Tick::MAX || !(1..=64).contains(&input.layers.len()) {
        return Err(invalid());
    }
    let mut layers = input.layers.into_iter().rev().map(convert).collect::<Result<Vec<_>>>()?;
    ensure_uids(&mut layers);
    let mut controls = Vec::new();
    let mut warnings = Vec::new();
    for layer in layers.iter().rev() {
        if layer.effect == filmcraft_project::graphic::TEXT_LAYER {
            let uid = layer_uid(layer);
            controls.push(TemplateControl {
                id: format!("text_{uid}"),
                name: filmcraft_project::graphic::layer_display_name(layer, controls.len()),
                kind: ControlKind::Text,
                layer: uid,
                param: "text".into(),
                ..Default::default()
            });
        }
    }
    if !controls.is_empty() {
        warnings.push("Unsupported runs use defaults. Font substitution and text layout may change appearance.".into());
    }
    warnings.push("Only static text and solid rectangles are supported. Strokes, shadows and additional styling are omitted.".into());
    let template = GraphicsTemplate { id: input.id, name: input.name, canvas: input.canvas, duration: input.duration, layers, controls, ..Default::default() };
    template.validate().map_err(|_| invalid())?;
    Ok(NativeGraphic { template, warnings })
}

#[cfg(test)]
mod tests {
    use super::*;
    use filmcraft_project::graphic::{LayerContent, eval_layer};

    #[test]
    fn placement_reverses_source_order_and_edits_are_local_to_one_clip() {
        let input = NativeGraphicInput {
            id: "native-1".into(),
            name: "Chapter".into(),
            canvas: [640, 360],
            duration: Tick(42),
            layers: vec![
                NativeLayer {
                    text_style: None,
                    label: "Box".into(),
                    position: [100.0, 150.0],
                    scale: 40.0,
                    content: NativeContent::Rectangle { size: [60., 30.], rgb: [255, 128, 0] },
                },
                NativeLayer {
                    text_style: Some(craft_prproj::TextAppearance { size: 72., alignment: 1, fill: [192, 64, 32] }),
                    label: "Title".into(),
                    position: [40.0, 30.0],
                    scale: 100.0,
                    content: NativeContent::Text { text: "a  /  b".into(), face: "Example".into() },
                },
            ],
        };
        let native = native_graphic(input).unwrap();
        assert!(!native.warnings.is_empty());
        let template = native.template;
        let frame = (1280, 720);
        let (mut first, meta) = template.instantiate(frame);
        let (second, _) = template.instantiate(frame);
        let link = meta.template.unwrap();
        assert_eq!(link.controls.len(), 1);
        assert_eq!(link.controls[0].layer, layer_uid(&first[0]));
        set(&mut first[0], "text", ParamValue::Text("changed".into()));
        let text = eval_layer(&second[0], Tick::ZERO, frame).unwrap();
        assert_eq!(text.appearance.fill, Some([192. / 255., 64. / 255., 32. / 255., 1.]));
        let LayerContent::Text(text) = text.content else { panic!("text must paint first") };
        assert_eq!(text.size, 72.);
        assert_eq!(text.align, 1);
        assert_eq!(text.text, "a  /  b");
        let rect = eval_layer(&second[1], Tick::ZERO, frame).unwrap();
        assert_eq!(rect.transform.position, Vec2::new(200., 300.));
        assert_eq!(rect.appearance.fill, Some([1., 128. / 255., 0., 1.]));
        assert!((rect.transform.scale.x - 0.8).abs() < 1e-6);
        let LayerContent::Shape(shape) = rect.content else { panic!("shape must paint last") };
        assert_eq!(shape.size, (60., 30.));
    }
}
