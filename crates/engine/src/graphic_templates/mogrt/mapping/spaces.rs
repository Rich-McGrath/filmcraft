//! Retain editable projected transforms as well as the original local motion.
//! The renderer applies the user's change relative to the projected baseline.
use super::{EffectInstance, Layer, TICKS_PER_SECOND, Tick, V, Vec2, animation_clock, mask_records, set};
use craft_mogrt::composition::NestedSpace;
use std::collections::{BTreeSet, HashMap, HashSet};

type Key = (i32, [f64; 7]);

// A mask on an ancestor must cover every sibling once. Mixed projections
// on the same instance stay on the original leaf-mask path.
pub(super) fn available(layers: &[Layer], active: &[bool]) -> Vec<bool> {
    let mut seen = HashMap::<Vec<(u32, u32)>, &NestedSpace>::new();
    let mut invalid = HashSet::new();
    let mut roots = Vec::with_capacity(layers.len());
    for (layer, &enabled) in layers.iter().zip(active) {
        let groups = layer.nested_groups();
        let root = groups.first().map(|g| (g.0, g.1)).filter(|_| enabled);
        roots.push(root);
        let Some(root) = root else { continue };
        let spaces = layer.nested_spaces();
        if spaces.len() != groups.len() || layer.local_motion().is_empty() {
            invalid.insert(root);
            continue;
        }
        let mut path = Vec::new();
        for (g, s) in groups.iter().zip(spaces) {
            path.push((g.0, g.1));
            if seen.insert(path.clone(), s).is_some_and(|old| old.motion != s.motion || old.masks != s.masks) {
                invalid.insert(root);
                break;
            }
        }
    }
    roots.into_iter().map(|r| r.is_some_and(|id| !invalid.contains(&id))).collect()
}

fn motion(keys: &[Key], clock: (u64, u64), duration: Tick) -> Option<String> {
    if !(1..=4096).contains(&keys.len()) || clock.0 == 0 || clock.1 == 0 {
        return None;
    }
    let mut frames = Vec::new();
    for &(units, pose) in keys {
        let value = (i128::from(units) * i128::from(TICKS_PER_SECOND)).checked_mul(i128::from(clock.0))?.checked_div(i128::from(clock.1))?;
        let tick = i64::try_from(value).ok()?;
        if tick < 0 || frames.last().is_some_and(|&(prev, _)| prev >= tick) || !pose.iter().all(|v| v.is_finite()) {
            return None;
        }
        frames.push((tick, pose));
        if tick >= duration.0 {
            break;
        }
    }
    serde_json::to_string(&frames).ok()
}

// Read the converted curves before fitting or binding edit controls. Sampling
// their union retains trim endpoints and independent X/Y scale key times.
fn projected(layer: &EffectInstance) -> Option<(String, bool)> {
    let params = &layer.params;
    let mut times = BTreeSet::from([Tick::ZERO]);
    for name in ["position", "rotation", "scale", "scale_width"] {
        if let Some(param) = params.get(name) {
            times.extend(param.keyframes.iter().map(|k| k.time));
        }
    }
    if times.len() > 4096 {
        return None;
    }
    let mut frames = Vec::with_capacity(times.len());
    for t in times {
        let pos = params.get("position")?.value_at(t).as_vec2()?;
        let rot = params.get("rotation")?.value_at(t).as_f64()?;
        let sy = params.get("scale")?.value_at(t).as_f64()?;
        let sx = if params.get("uniform_scale").and_then(|p| p.value.as_bool()) == Some(false) { params.get("scale_width")?.value_at(t).as_f64()? } else { sy };
        let pose = [pos.x, pos.y, 0., 0., sx, sy, rot];
        if !pose.iter().all(|x| x.is_finite()) {
            return None;
        }
        frames.push((t.0, pose));
    }
    Some((serde_json::to_string(&frames).ok()?, frames.len() > 1))
}

pub(super) struct Placement {
    records: Vec<(String, String)>,
    canvas: [u32; 2],
    duration: Tick,
    animated: bool,
}

impl Placement {
    pub(super) fn new(layer: &Layer, clock: (u64, u64), duration: Tick, canvas: [u32; 2]) -> Option<Self> {
        Self::encode(layer.nested_spaces(), layer.local_motion(), layer.masks.len(), clock, duration, canvas)
    }

    fn encode(spaces: &[NestedSpace], local: &[Key], leaf_masks: usize, clock: (u64, u64), duration: Tick, canvas: [u32; 2]) -> Option<Self> {
        let mut records = vec![("fc_nested_local".into(), motion(local, clock, duration)?)];
        let mut skip = BTreeSet::new();
        let mut animated = local.len() > 1;
        for (i, space) in spaces.iter().enumerate() {
            records.push((format!("fc_nested_motion_{i}"), motion(&space.motion, clock, duration)?));
            animated |= space.motion.len() > 1;
            if !space.masks.is_empty() {
                let (encoded, moving) = mask_records(&space.masks, clock, duration)?;
                records.push((format!("fc_nested_mask_{i}"), encoded));
                animated |= moving;
            }
            for &index in &space.projected {
                if index >= leaf_masks || !skip.insert(index) {
                    return None;
                }
            }
        }
        records.push(("fc_nested_skip".into(), skip.iter().map(usize::to_string).collect::<Vec<_>>().join(",")));
        Some(Self { records, canvas, duration, animated })
    }

    pub(super) fn install(self, layer: &mut EffectInstance) {
        let Some((base, moving)) = projected(layer) else { return };
        let [w, h] = self.canvas.map(f64::from);
        set(layer, "fc_nested_canvas", V::Vec2(Vec2::new(w, h)));
        set(layer, "fc_nested_base", V::Text(base));
        for (key, record) in self.records {
            set(layer, &key, V::Text(record));
        }
        if self.animated || moving {
            layer.params.insert("fc_nested_time".into(), animation_clock(self.duration));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_mogrt::composition::masks::Mask;
    use filmcraft_project::graphic;
    const POSE: [f64; 7] = [25., 40., 5., 10., 30., -50., 45.];
    #[test]
    fn physical_clocks_and_projection_survive_edit_and_reopen() {
        let mask = Mask { mode: "add", inverted: true, opacity: 0.5, feather: 4., expansion: 0., keys: vec![(0, vec![[0.; 6]; 4])], edges: vec![] };
        let space = NestedSpace { motion: vec![(0, POSE), (5, [0.; 7])], masks: vec![mask], projected: vec![1] };
        let end = Tick(TICKS_PER_SECOND);
        let sample = Placement::encode(&[space], &[(0, POSE)], 2, (1, 10), end, [1280, 720]).unwrap();
        let mut leaf = graphic::new_shape_layer(0, Vec2::new(2., 3.), Vec2::new(40., 10.), vec![]);
        set(&mut leaf, "uniform_scale", V::Bool(false));
        set(&mut leaf, "scale_width", V::Float(40.));
        let scale = leaf.params.get_mut("scale").unwrap();
        scale.put_keyframe(Tick::ZERO, V::Float(100.));
        scale.put_keyframe(end, V::Float(200.));
        sample.install(&mut leaf);
        set(&mut leaf, "position", V::Vec2(Vec2::new(99., 111.)));
        let saved: EffectInstance = serde_json::from_slice(&serde_json::to_vec(&leaf).unwrap()).unwrap();
        let records = |k: &str| {
            let V::Text(s) = &saved.params[k].value else { panic!("non-text record") };
            serde_json::from_str::<serde_json::Value>(s).unwrap()
        };
        assert_eq!(records("fc_nested_mask_0")[0]["inverted"], true);
        assert_eq!(records("fc_nested_motion_0")[1][0], TICKS_PER_SECOND / 2);
        assert_eq!(records("fc_nested_base")[1], serde_json::json!([TICKS_PER_SECOND, [2., 3., 0., 0., 40., 200., 0.]]));
        assert_eq!(saved.params["fc_nested_skip"].value, V::Text("1".into()));
        assert!(saved.params["fc_nested_time"].is_animated());
    }

    #[test]
    fn bad_spatial_clocks_do_not_replace_leaf_masks() {
        assert!(motion(&[(0, POSE), (1, POSE)], (1, u64::MAX), Tick(TICKS_PER_SECOND)).is_none());
        let group = NestedSpace { motion: vec![(0, POSE)], masks: vec![], projected: vec![10] };
        assert!(Placement::encode(&[group], &[(0, POSE)], 1, (1, 10), Tick(TICKS_PER_SECOND), [160, 90]).is_none());
    }
}
