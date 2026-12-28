//! Retain the relationship between published controls, expression consumers
//! and the surviving layer instances across projection and UID reassignment.
use super::{ControlKind, DefaultValue, Handoff, NativeGraphic, Role, Template, TemplateControl, V, attach_group_point, layer_uid, set};
use craft_mogrt::composition::{Composition, MotionLink, SwitchBinding};
use serde_json::{Value, json};

#[derive(Default)]
pub(in crate::graphic_templates::mogrt) struct Plan {
    links: Vec<MotionLink>,
    // One set of leaf ordinals per expression consumer. A repeated
    // precomp can produce multiple independently editable instances.
    members: Vec<Vec<Vec<usize>>>,
    bound: Vec<u32>,
    switches: Vec<SwitchBinding>,
    switch_members: Vec<Vec<usize>>,
    coverage: Value,
    frame_ticks: Option<i64>,
    declared_ticks: Option<u64>,
    drivers: Vec<super::drivers::Driver>,
}

impl Plan {
    pub(in crate::graphic_templates::mogrt) fn bind_switches(&self, source: &Template, t: &mut super::GraphicsTemplate, trace: &Handoff) -> (Vec<u32>, Value) {
        let (mut bound, details) = super::bind_switches(source, t, &self.switches, &self.switch_members, trace);
        for (n, s) in self.switches.iter().enumerate() {
            let Some(ordinal) = s.switch else { continue };
            if !s.centered || self.switch_members[n].is_empty() || self.switches.iter().filter(|other| other.switch == Some(ordinal)).count() != 1 {
                continue;
            }
            let key = match s.status {
                "horizontal_scale" => "fc_art_flip_x",
                "vertical_scale" => "fc_art_flip_y",
                _ => continue,
            };
            let Some(item) = source.items.iter().find(|i| !i.hidden && i.source_index == ordinal) else { continue };
            let Role::Editable { default: DefaultValue::Checkbox(initial), .. } = item.role else { continue };
            if t.controls.iter().any(|c| c.id == item.id) || t.layers.iter().any(|e| e.params.contains_key(key)) {
                continue;
            }
            let Some(targets) = self.switch_members[n].iter().map(|&o| trace.destination(o)).collect::<Option<Vec<_>>>() else { continue };
            let mut next = t.clone();
            let Some(owner) = next.layers.iter_mut().find(|l| l.effect == super::graphic::TEXT_LAYER) else { continue };
            let uid = layer_uid(owner);
            set(owner, key, V::Bool(initial));
            set(owner, &format!("{key}_base"), V::Bool(initial));
            set(owner, &format!("{key}_scoped"), V::Bool(true));
            next.controls.push(TemplateControl {
                id: item.id.clone(),
                name: item.label.clone(),
                kind: ControlKind::Checkbox,
                layer: uid,
                param: key.into(),
                ..Default::default()
            });
            let mut matched = 0;
            for layer in &mut next.layers {
                if targets.contains(&layer_uid(layer)) {
                    set(layer, &format!("{key}_member"), V::Bool(true));
                    matched += 1;
                }
            }
            if matched == targets.len() && next.validate().is_ok() {
                bound.push(ordinal);
                *t = next;
            }
        }
        (bound, details)
    }
    pub(in crate::graphic_templates::mogrt) fn new(report: &craft_mogrt::ReadReport, comp: &Composition) -> Self {
        let links = craft_mogrt::composition::motion_links(report);
        if links.iter().map(|l| l.targets.len()).sum::<usize>().saturating_mul(comp.layers.len()) > 262144 {
            return Self::default();
        }
        let members = links
            .iter()
            .map(|link| {
                link.targets.iter().map(|target| comp.layers.iter().enumerate().filter_map(|(i, layer)| target.affects(layer).then_some(i)).collect()).collect()
            })
            .collect();
        let switches = craft_mogrt::composition::switch_bindings(report);
        let switch_members = switches.iter().map(|s| comp.layers.iter().enumerate().filter_map(|(i, l)| s.affects(l).then_some(i)).collect()).collect();
        let coverage = json!(links.iter().flat_map(|link| link.targets.iter().map(|target| {
            let mut depth=Vec::new();
            let mut clocks=0;
            let mut direct=0;
            let mut spaces=0;
            for layer in comp.layers.iter().filter(|l|target.affects(l)) {
                if let Some(d)=target.depth(layer){
                    if !depth.contains(&d){depth.push(d);}
                    spaces+=usize::from(d<=layer.nested_spaces().len());
                }
                clocks+=usize::from(target.local_clock(layer).is_some());
                direct+=usize::from(target.is_direct(layer));
            }
            json!({"depth":depth,"clocks":clocks,"spaces":spaces,"direct":direct,"staticPosition":target.origin.is_some(),"staticAnchor":target.anchor.is_some(),
                "parentLinked":links.iter().flat_map(|x|&x.targets).any(|x|x.composition==target.composition && Some(x.layer)==target.parent)})
        })).collect::<Vec<_>>());
        let drivers = links.iter().filter_map(|link| super::drivers::Driver::compile(&report.template, comp, &links, link)).collect();
        let declared_ticks = report.template.frame.as_ref().and_then(|f| f.ticks_per_frame);
        let frame_ticks = comp.frame_time_ratio().and_then(|(n, d)| {
            let ticks = u128::from(n) * filmcraft_time::TICKS_PER_SECOND as u128;
            if !ticks.is_multiple_of(u128::from(d)) {
                return None;
            }
            let dt = i64::try_from(ticks / u128::from(d)).ok()?;
            (filmcraft_time::TICKS_PER_SECOND / 240..=filmcraft_time::TICKS_PER_SECOND).contains(&dt).then_some(dt)
        });
        Self { links, members, bound: Vec::new(), switches, switch_members, coverage, drivers, frame_ticks, declared_ticks }
    }

    pub(in crate::graphic_templates::mogrt) fn annotate(&self, trace: &mut Value, (switches, evidence): (Vec<u32>, Value)) {
        trace["switches"] = evidence;
        trace["coverage"] = self.coverage.clone();
        trace["pictureClock"] = json!({"rootTicks":self.frame_ticks,"packageTicks":self.declared_ticks});
        trace["switchConsumers"] = json!(self.switch_members.iter().map(Vec::len).collect::<Vec<_>>());
        trace["motion"] = json!(self.links);
        trace["consumers"] = json!(self.members.iter().map(|sets| sets.iter().map(Vec::len).collect::<Vec<_>>()).collect::<Vec<_>>());
        for row in trace["controls"].as_array_mut().into_iter().flatten() {
            let Some(source) = row["sourceIndex"].as_u64().and_then(|n| u32::try_from(n).ok()) else { continue };
            if row["placementIndex"].is_null() {
                continue;
            }
            if switches.contains(&source) {
                row["recovery"] = json!("expressionSwitch");
            } else if self.bound.contains(&source) {
                row["recovery"] = json!("expressionTransform");
            }
        }
    }

    pub(in crate::graphic_templates::mogrt) fn bind(
        &mut self,
        source: &Template,
        graphic: &mut NativeGraphic,
        published: Option<(&str, [f64; 2])>,
        trace: &Handoff,
    ) -> bool {
        for d in &self.drivers {
            if let Some(src) = d.bind(source, &mut graphic.template, trace) {
                self.bound.push(src);
            }
        }
        if let Some(dt) = self.frame_ticks
            && self.declared_ticks.is_none_or(|d| d == dt as u64)
            && graphic.template.layers.iter().any(|e| e.params.contains_key("fc_motion_group"))
            && let Some(owner) = graphic.template.layers.iter_mut().find(|e| e.params.contains_key("fc_motion_canvas"))
        {
            set(owner, "fc_source_frame_ticks", V::Float(dt as f64));
        }
        let Some((id, xy)) = published else { return false };
        let Some(item) = source.items.iter().find(|i| !i.hidden && i.id == id) else { return false };
        let Some(p) = self.links.iter().position(|link| link.kind == "point" && link.source_index == item.source_index) else { return false };
        let [pos] = self.links[p].targets.as_slice() else { return false };
        if !pos.root || pos.parented || pos.channel != "position" || pos.formula != "direct" {
            return false;
        }
        // A paired transform is safe only on the same root instance. A
        // partial solve would move the anchor but leave its scale behind.
        let mut matches = self.links.iter().enumerate().filter(|(_,link)| link.kind=="slider" && matches!(link.targets.as_slice(),[s] if s.root && s.composition==pos.composition && s.layer==pos.layer && s.channel=="scale" && s.formula=="uniform"));
        let Some((n, zoom)) = matches.next() else { return false };
        if matches.next().is_some() || self.members[p][0] != self.members[n][0] || self.members[p][0].is_empty() {
            return false;
        }
        let Some(scale) = source.items.iter().find(|i| !i.hidden && i.source_index == zoom.source_index) else { return false };
        let Role::Editable { default: DefaultValue::Slider { value, min, max }, .. } = scale.role else { return false };
        if !value.is_finite() || value <= 0. || graphic.template.controls.iter().any(|c| c.id == scale.id) {
            return false;
        }
        let mut next = NativeGraphic { template: graphic.template.clone(), warnings: graphic.warnings.clone() };
        if attach_group_point(source, item, &mut next, xy, false).is_none() {
            return false;
        }
        let Some(owner) = next.template.layers.iter_mut().find(|l| l.params.contains_key("fc_text_group_position")) else { return false };
        let uid = layer_uid(owner);
        set(owner, "fc_linked_zoom", V::Float(value));
        set(owner, "fc_linked_zoom_base", V::Float(value));
        next.template.controls.push(TemplateControl {
            id: scale.id.clone(),
            name: scale.label.clone(),
            kind: ControlKind::Slider,
            layer: uid,
            param: "fc_linked_zoom".into(),
            min,
            max,
        });
        for &ordinal in &self.members[p][0] {
            let Some(target) = trace.destination(ordinal) else { return false };
            let Some(layer) = next.template.layers.iter_mut().find(|l| layer_uid(l) == target) else { return false };
            set(layer, "fc_linked_transform", V::Bool(true));
        }
        // Synthetic ornaments follow the measured text bounds. They have no
        // independent source identity and must follow their owning title.
        if next.template.layers.iter().filter(|l| l.effect == super::graphic::TEXT_LAYER).all(|l| l.params.contains_key("fc_linked_transform")) {
            for layer in &mut next.template.layers {
                if layer.params.contains_key("fc_corner_index") {
                    set(layer, "fc_linked_transform", V::Bool(true));
                }
            }
        }
        if next.template.validate().is_err() {
            return false;
        }
        *graphic = next;
        self.bound.extend([item.source_index, scale.source_index]);
        true
    }
}
