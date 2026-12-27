//! Keep recovered text controls tied to real text identities across panel
//! ordering changes. A composition-local layer number alone is ambiguous.
use craft_mogrt::composition::{Channel, Target};
use filmcraft_project::{
    graphic::TEXT_LAYER,
    gtemplate::{ControlKind, GraphicsTemplate, layer_uid},
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub(super) fn attach(template: &mut GraphicsTemplate, targets: &HashMap<String, Target>, trace: &mut super::mapping::Handoff) -> Value {
    let mut used = template.layers.iter().map(layer_uid).collect::<HashSet<_>>();
    let mut remap = HashMap::new();
    let mut result = json!({});
    for c in &template.controls {
        if c.kind != ControlKind::Text || c.param != "text" || c.layer == 0 {
            continue;
        }
        let Some(t) = targets.get(&c.id) else { continue };
        if t.channel != Channel::Text || t.composition == 0 || t.layer == 0 {
            continue;
        }
        // Numeric control links travel over JSON to clients using doubles.
        let uid = (u64::from(t.composition) << 32) | u64::from(t.layer);
        if uid >= (1u64 << 53) || used.contains(&uid) {
            continue;
        }
        if !template.layers.iter().any(|l| layer_uid(l) == c.layer && l.effect == TEXT_LAYER) {
            continue;
        }
        if remap.insert(c.layer, uid).is_some() {
            return json!({});
        }
        used.insert(uid);
        result[&c.id] = json!({"composition":t.composition,"layer":t.layer,"uid":uid});
    }
    if remap.is_empty() {
        return result;
    }
    let mut revised = template.clone();
    for layer in &mut revised.layers {
        if let Some(meta) = &mut layer.layer
            && let Some(uid) = remap.get(&meta.uid)
        {
            meta.uid = *uid;
        }
    }
    for c in &mut revised.controls {
        if let Some(uid) = remap.get(&c.layer) {
            c.layer = *uid;
        }
    }
    if revised.validate().is_err() {
        return json!({});
    }
    trace.remap(&remap);
    *template = revised;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphic_templates::{mogrt::mapping, tests::local_template};
    use filmcraft_time::{TICKS_PER_SECOND, Tick};
    #[test]
    fn recovered_text_links_survive_layer_and_panel_reordering_and_round_trip() {
        let Some(bytes) = local_template("01-lower-third.mogrt") else { return };
        let report = craft_mogrt::read(bytes.into(), &Default::default()).unwrap();
        let mut targets = craft_mogrt::composition::verified_text_targets(&report);
        let (id, first) = targets.iter().next().map(|(id, t)| (id.clone(), *t)).unwrap();
        let mut other = first;
        other.composition += 1;
        targets.insert("second".into(), other);
        let mut src = report.template;
        let mut item = src.items.iter().find(|i| i.id == id).unwrap().clone();
        item.id = "second".into();
        src.items.push(item);
        let mut results = Vec::new();
        for _ in 0..2 {
            let mut template = mapping::titles(&src, "test", Tick(TICKS_PER_SECOND), [1920, 1080]).unwrap().0.template;
            let links = attach(&mut template, &targets, &mut mapping::Handoff::default());
            assert_ne!(links[&id]["uid"], links["second"]["uid"]);
            let saved = serde_json::to_string(&template).unwrap();
            let loaded: GraphicsTemplate = serde_json::from_str(&saved).unwrap();
            loaded.validate().unwrap();
            for c in &loaded.controls {
                assert!(loaded.layers.iter().any(|l| layer_uid(l) == c.layer));
                if c.kind == ControlKind::Text {
                    assert_eq!(links[&c.id]["uid"], c.layer);
                }
            }
            results.push(links);
            src.items.reverse();
        }
        assert_eq!(results[0], results[1]);
    }
}
