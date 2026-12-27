//! Structural counts for a mapped template or a placed graphic. No layer
//! names, original identifiers, expressions, geometry or control values.
use super::{EffectInstance, ParamValue, Value, graphic, json};
use std::collections::BTreeMap;

fn masks(value: &ParamValue) -> Option<usize> {
    let ParamValue::Text(s) = value else { return None };
    if s.len() > 1 << 20 {
        return None;
    }
    let records = serde_json::from_str::<Vec<serde::de::IgnoredAny>>(s).ok()?;
    (1..=16).contains(&records.len()).then_some(records.len())
}

pub(crate) fn report(layers: &[EffectInstance]) -> Value {
    let mut rows = Vec::new();
    let mut counts = BTreeMap::new();
    let mut total = 0;
    let mut invalid = 0;
    let mut leaf = 0;
    let mut delegated = 0;
    let mut group_tracks = 0;
    for (i, l) in layers.iter().filter(|l| graphic::is_layer(l)).enumerate() {
        total += 1;
        let p = &l.params;
        let mut effects = Vec::new();
        for (name, key) in [
            ("glow", "fc_glow_radius"),
            ("radialShadow", "fc_radial_color"),
            ("radialGradient", "fc_gradient_radius"),
            ("grid", "fc_grid_cell"),
            ("overlay", "fc_style_color"),
            ("gradientStyle", "fc_gradient_style"),
            ("vectorGradient", "fc_path_stops"),
            ("estimatedBand", "fc_cutout_band"),
            ("estimatedCorner", "fc_corner_index"),
        ] {
            if p.contains_key(key) {
                effects.push(name)
            }
        }
        if p.get("shadow").is_some_and(|v| v.value == ParamValue::Bool(true)) {
            effects.push("shadow")
        }
        if p.keys().any(|k| k.starts_with("fc_box_config_")) {
            effects.push("nestedBlur")
        }
        for &name in &effects {
            *counts.entry(name).or_insert(0usize) += 1;
        }
        let mut count = |v: &ParamValue| {
            masks(v).unwrap_or_else(|| {
                invalid += 1;
                0
            })
        };
        let records = p.get("fc_native_mask").map_or(0, |v| count(&v.value));
        let outline = usize::from(records > 0 && p.get("fc_vector_outline").is_some_and(|v| v.value == ParamValue::Bool(true)));
        let groups = p.iter().filter(|(k, _)| k.starts_with("fc_nested_mask_")).map(|(_, v)| count(&v.value)).sum::<usize>();
        let skip = match p.get("fc_nested_skip").map(|v| &v.value) {
            Some(ParamValue::Text(s)) if !s.is_empty() => s.split(',').count(),
            _ => 0,
        };
        let local = records.saturating_sub(outline + skip);
        leaf += local;
        delegated += skip;
        group_tracks += groups;
        if i < 256 {
            rows.push(json!({
                "layer":i,"kind":if l.effect==graphic::TEXT_LAYER{"text"}else{"shape"},
                "effects":effects,"maskRecords":records,"outlineRecords":outline,
                "leafMasks":local,"delegatedMasks":skip,"groupMasks":groups,
                "spatial":p.contains_key("fc_nested_local"),"nested":p.contains_key("fc_nested_path"),
                "characterTracks":p.iter().filter(|(k,v)|k.starts_with("fc_char_")&&v.is_animated()).count(),
                "animatedParams":p.values().filter(|v|v.is_animated()).count()
            }));
        }
    }
    // Group masks are stored on each participating layer. Count references
    // here, not distinct groups (nested.maskedGroups handles that).
    json!({"layers":total,"rows":rows,"truncated":total>256,"effects":counts,"leafMasks":leaf,"delegatedMasks":delegated,
        "groupMaskReferences":group_tracks,"invalidMaskRecords":invalid})
}

#[test]
fn inventory_separates_outline_and_delegated_masks() {
    use filmcraft_geom::Vec2;
    use filmcraft_project::Param;
    let mut l = graphic::new_shape_layer(0, Vec2::new(0., 0.), Vec2::new(1., 1.), vec![]);
    for (k, v) in [("fc_native_mask", "[{},{},{}]"), ("fc_nested_skip", "2"), ("fc_nested_mask_0", "[{}]"), ("fc_nested_path", "private")] {
        l.params.insert(k.into(), Param::new(ParamValue::Text(v.into())));
    }
    l.params.insert("fc_vector_outline".into(), Param::new(ParamValue::Bool(true)));
    let result = report(&[l]);
    assert_eq!(result["leafMasks"], 1);
    assert_eq!(result["delegatedMasks"], 1);
    assert_eq!(result["groupMaskReferences"], 1);
    assert!(!result.to_string().contains("private"));
}
