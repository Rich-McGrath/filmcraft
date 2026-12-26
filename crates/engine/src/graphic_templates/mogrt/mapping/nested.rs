//! Capture instance paths before conversion consumes the reader's layers.
//! A shared composition can occur more than once under different parents.
use super::{EffectInstance, Layer, Param, Tick, V, animate, set};
use std::collections::{HashMap, HashSet};

type Group = (u32, u32, f64, Vec<(i32, f64)>);

fn id(group: &Group) -> u64 {
    (u64::from(group.0) << 32) | u64::from(group.1)
}

// One group can have only one opacity curve and one contiguous paint
// interval. If independent projections disagree, preserve the flattened
// result for that root without disabling other top-level compositions.
fn eligibility<'a>(paths: impl Iterator<Item = &'a [Group]>) -> Vec<bool> {
    let mut seen = HashMap::new();
    let mut invalid = HashSet::new();
    let mut roots = Vec::new();
    for (index, groups) in paths.enumerate() {
        roots.push(groups.first().map(id));
        let Some(root) = groups.first().map(id) else { continue };
        if groups.len() > 8 {
            invalid.insert(root);
            continue;
        }
        let mut prefix = Vec::new();
        for group in groups {
            prefix.push(id(group));
            if !(0.0..=100.).contains(&group.2)
                || group.3.iter().any(|(_, v)| !(0.0..=100.).contains(v))
                || seen.insert(prefix.clone(), (index, group)).is_some_and(|(last, previous)| last + 1 != index || previous != group)
            {
                invalid.insert(root);
                break;
            }
        }
    }
    roots.into_iter().map(|root| root.is_some_and(|key| !invalid.contains(&key))).collect()
}

pub(super) fn enabled(layers: &[Layer]) -> Vec<bool> {
    eligibility(layers.iter().map(Layer::nested_groups))
}

pub(super) struct Pass {
    path: String,
    parents: Vec<Param>,
    local: Param,
    spatial: Option<super::spaces::Placement>,
}

impl Pass {
    fn new(groups: &[Group], local: (f64, &[(i32, f64)]), clock: (u64, u64), duration: Tick) -> Option<Self> {
        let opacity = |base, keys: &[(i32, f64)]| {
            let mut param = Param::new(V::Float(base));
            animate(&mut param, clock, duration, keys.iter().map(|&(t, value)| (t, V::Float(value))))?;
            Some(param)
        };
        let path = groups.iter().map(|g| id(g).to_string()).collect::<Vec<_>>().join("/");
        let parents = groups.iter().map(|g| opacity(g.2, &g.3)).collect::<Option<_>>()?;
        Some(Self { path, parents, local: opacity(local.0, local.1)?, spatial: None })
    }

    fn install(self, layer: &mut EffectInstance) {
        set(layer, "fc_nested_path", V::Text(self.path));
        for (depth, parent) in self.parents.into_iter().enumerate() {
            layer.params.insert(format!("fc_nested_{depth}"), parent);
        }
        // Replace the flattened opacity so the group is applied only once.
        layer.params.insert("opacity".into(), self.local);
        if let Some(spatial) = self.spatial {
            spatial.install(layer);
        }
    }
}

pub(super) fn install(pass: Option<Pass>, layer: &mut EffectInstance) {
    if let Some(pass) = pass {
        pass.install(layer);
    }
}

pub(super) fn passes(layers: &[Layer], clock: (u64, u64), duration: Tick, canvas: [u32; 2]) -> Option<Vec<Option<Pass>>> {
    let active = enabled(layers);
    let spatial = super::spaces::available(layers, &active);
    layers
        .iter()
        .zip(active)
        .zip(spatial)
        .map(|((layer, active), spatial)| {
            if !active {
                return Some(None);
            }
            let mut pass = Pass::new(layer.nested_groups(), layer.local_opacity(), clock, duration)?;
            if spatial {
                pass.spatial = super::spaces::Placement::new(layer, clock, duration, canvas);
            }
            Some(Some(pass))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphic_templates::mogrt::TICKS_PER_SECOND;
    use filmcraft_geom::Vec2;
    use filmcraft_project::graphic;

    #[test]
    fn independent_group_keys_and_local_edits_survive_serialization() {
        let groups = [(1, 9, 50., vec![]), (2, 7, 0., vec![(-5, 0.), (15, 100.)])];
        let duration = Tick(TICKS_PER_SECOND);
        let mut layer = graphic::new_text_layer("Leaf", Vec2::new(10., 20.), 24.);
        set(&mut layer, "opacity", V::Float(10.));
        Pass::new(&groups, (80., &[]), (1, 10), duration).unwrap().install(&mut layer);
        assert_eq!(layer.params["opacity"].value, V::Float(80.));
        set(&mut layer, "opacity", V::Float(40.));
        let restored: EffectInstance = serde_json::from_slice(&serde_json::to_vec(&layer).unwrap()).unwrap();
        assert_eq!(restored.params["fc_nested_path"].value, V::Text("4294967305/8589934599".into()));
        assert_eq!(restored.params["opacity"].value, V::Float(40.));
        assert_eq!(restored.params["fc_nested_0"].value, V::Float(50.));
        assert_eq!(restored.params["fc_nested_1"].value_at(Tick::ZERO), V::Float(25.));
        assert_eq!(restored.params["fc_nested_1"].value_at(duration), V::Float(75.));
    }

    #[test]
    fn incompatible_or_disjoint_instances_only_disable_their_own_root() {
        let a = [(1, 1, 50., vec![]), (2, 1, 40., vec![])];
        let b = [(1, 2, 50., vec![]), (2, 1, 70., vec![])];
        let mut c = a.clone();
        c[1].2 = 90.;
        let flags = |paths: [&[Group]; 3]| eligibility(paths.into_iter());
        assert_eq!(flags([&a, &a, &b]), [true, true, true]);
        assert_eq!(flags([&a, &c, &b]), [false, false, true]);
        assert_eq!(flags([&a, &b, &a]), [false, true, false]);
    }
}
