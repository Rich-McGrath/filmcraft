//! Approximate group translation for recovered title tracks. Evaluate after
//! layer animation and pins so an edit never rewrites the underlying curves.
use super::{EffectInstance, LayerContent, LayerSpec, Tick, Vec2};
use filmcraft_project::ParamValue;

pub(super) fn translate(effects: &[EffectInstance], t: Tick, canvas: (u32, u32), specs: &mut [LayerSpec]) {
    let mut carriers = effects.iter().filter(|e| e.params.contains_key("fc_text_group_position") && filmcraft_project::graphic::is_layer(e));
    let Some(carrier) = carriers.next() else { return };
    if carriers.next().is_some() {
        return;
    }
    let point = |key: &str| {
        let ParamValue::Vec2(v) = carrier.params.get(key)?.value_at(t) else { return None };
        (v.x.abs() <= 100_000. && v.y.abs() <= 100_000.).then_some(v)
    };
    let (Some(pos), Some(origin), Some(size)) = (point("fc_text_group_position"), point("fc_text_group_origin"), point("fc_text_group_canvas")) else { return };
    if size.x < 1. || size.y < 1. {
        return;
    }
    let fit = (f64::from(canvas.0) / size.x).min(f64::from(canvas.1) / size.y);
    let delta = Vec2::new((pos.x - origin.x) * fit, (pos.y - origin.y) * fit);
    for s in specs {
        if matches!(s.content, LayerContent::Text(_)) {
            let p = &mut s.transform.position;
            p.x += delta.x;
            p.y += delta.y;
        }
    }
}
