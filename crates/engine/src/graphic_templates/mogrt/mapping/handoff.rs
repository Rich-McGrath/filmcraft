//! Reconcile partial reader candidates with final layer order, without
//! adding metadata to projects. Internal UIDs never leave this join.
use super::{Composition, GraphicsTemplate, Layer, layer_uid};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

pub(super) fn effects(l: &Layer) -> Vec<&'static str> {
    [
        ("glow", l.glow().is_some()),
        ("radialShadow", l.radial_shadow().is_some()),
        ("radialGradient", l.solid_radial().is_some()),
        ("grid", l.grid().is_some()),
        ("overlay", l.vector_overlay().is_some()),
        ("gradientStyle", l.style_ramp().is_some()),
        ("vectorGradient", l.vector_gradient().is_some()),
        ("nestedBlur", l.nested_spaces().iter().any(|s| s.blur.is_some())),
    ]
    .into_iter()
    .filter_map(|(name, yes)| yes.then_some(name))
    .collect()
}

#[derive(Default)]
pub(in crate::graphic_templates::mogrt) struct Handoff {
    accepted: bool,
    rows: Vec<Candidate>,
}

struct Candidate {
    status: &'static str,
    target: Result<u64, &'static str>,
}

impl Handoff {
    pub(in crate::graphic_templates::mogrt) fn begin(&mut self, comp: &Composition) {
        self.rows = comp
            .layers
            .iter()
            .map(|l| {
                // Status describes the reader representation, not render parity.
                // A sampled layer may also have estimated or omitted properties.
                let estimated =
                    l.omitted_channels().into_iter().chain(l.matte_omissions().iter().copied()).any(|s| s.contains("estimated") || s.contains("approximate"));
                let status = if estimated {
                    "estimated"
                } else if l.projected_channels().iter().any(|s| s.starts_with("projected_")) {
                    "sampled"
                } else {
                    "native"
                };
                Candidate { status, target: Err("unaccounted") }
            })
            .collect();
    }

    pub(super) fn mapped(&mut self, i: usize, uid: u64) {
        self.rows[i].target = Ok(uid)
    }
    pub(super) fn skip(&mut self, i: usize, reason: &'static str) {
        self.rows[i].target = Err(reason)
    }
    pub(in crate::graphic_templates::mogrt) fn accept(&mut self) {
        self.accepted = true
    }

    pub(super) fn destination(&self, ordinal: usize) -> Option<u64> {
        self.accepted.then(|| self.rows.get(ordinal)?.target.ok()).flatten()
    }

    // Verified text identities replace temporary UIDs after layer ordering.
    // Follow exactly the same validated rekeying as the control bindings.
    pub(in crate::graphic_templates::mogrt) fn remap(&mut self, ids: &HashMap<u64, u64>) {
        for row in &mut self.rows {
            if let Ok(id) = &mut row.target
                && let Some(next) = ids.get(id)
            {
                *id = *next;
            }
        }
    }
    pub(in crate::graphic_templates::mogrt) fn finish(self, summary: &mut Value, t: &GraphicsTemplate) {
        if summary.is_null() {
            return;
        }
        let indices: HashMap<_, _> = t.layers.iter().enumerate().map(|(i, l)| (layer_uid(l), i)).collect();
        let mut by_status = BTreeMap::new();
        let mut by_reason = BTreeMap::new();
        let mut seen = HashSet::new();
        let mut unmatched = 0;
        let mut mapped = 0;
        for (i, row) in self.rows.iter().enumerate() {
            let result = match row.target {
                Err(reason) if reason != "unaccounted" => Err(reason),
                _ if !self.accepted => Err("projectionRejected"),
                Err(reason) => Err(reason),
                Ok(uid) => indices.get(&uid).copied().ok_or("mappedLayerMissing"),
            };
            let (status, reason, layer) = match result {
                Ok(index) => {
                    mapped += 1;
                    seen.insert(index);
                    (row.status, "mapped", Some(index))
                }
                Err(reason) => {
                    if matches!(reason, "unaccounted" | "mappedLayerMissing") {
                        unmatched += 1;
                    }
                    ("skipped", reason, None)
                }
            };
            *by_status.entry(status).or_insert(0usize) += 1;
            *by_reason.entry(reason).or_insert(0usize) += 1;
            if let Some(record) = summary["layerLosses"].get_mut(i) {
                record["mapping"] = json!({"status":status,"reason":reason,"layer":layer});
            }
        }
        summary["handoff"] = json!({
            "accepted":self.accepted,"candidates":self.rows.len(),"mapped":mapped,"skipped":self.rows.len()-mapped,"unmatched":unmatched,
            "byStatus":by_status,"byReason":by_reason,"distinctTargets":seen.len(),"additionalLayers":t.layers.len()-seen.len()
        });
        summary["mappedLayers"] = crate::graphics::inventory::report(&t.layers);
    }
}

#[test]
fn projection_follows_final_layer_order_and_accounts_for_rejections() {
    use filmcraft_geom::Vec2;
    use filmcraft_project::{graphic, gtemplate::ensure_uids};
    let layer = || graphic::new_text_layer("private", Vec2::new(0., 0.), 32.);
    let mut t = GraphicsTemplate { layers: vec![layer(), layer()], ..Default::default() };
    ensure_uids(&mut t.layers);
    let uid = layer_uid(&t.layers[0]);
    let trace = |accepted| Handoff {
        accepted,
        rows: vec![
            Candidate { status: "sampled", target: Ok(uid) },
            Candidate { status: "native", target: Err("missingTextTarget") },
            Candidate { status: "estimated", target: Ok(u64::MAX) },
        ],
    };
    t.layers.reverse();
    let mut summary = json!({"layerLosses":[{},{},{}]});
    let mut linked = trace(true);
    t.layers[1].layer.as_mut().unwrap().uid = 42;
    linked.remap(&HashMap::from([(uid, 42)]));
    linked.finish(&mut summary, &t);
    assert_eq!(summary["layerLosses"][0]["mapping"]["layer"], 1);
    assert_eq!(summary["handoff"]["byStatus"]["sampled"], 1);
    assert_eq!(summary["handoff"]["mapped"], 1);
    assert_eq!(summary["handoff"]["skipped"], 2);
    assert_eq!(summary["handoff"]["unmatched"], 1);
    assert_eq!(summary["handoff"]["additionalLayers"], 1);
    assert!(!summary.to_string().contains("private"));
    trace(false).finish(&mut summary, &t);
    assert_eq!(summary["handoff"]["byReason"]["projectionRejected"], 2);
    assert_eq!(summary["handoff"]["byReason"]["missingTextTarget"], 1);
    assert_eq!(summary["handoff"]["mapped"], 0);
}
