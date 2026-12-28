//! Compile a proved control's change of pose for each surviving instance.
//! Keep the projected pose, missing default displacement and editable
//! coefficient distinct. Unknown baselines support relative edits only.
use super::{ControlKind, DefaultValue, Handoff, Role, Template, TemplateControl, V, layer_uid, set};
use super::{GraphicsTemplate, Vec2, graphic};
use craft_mogrt::composition::{Composition, MotionLink};

pub(super) struct Driver {
    index: u32,
    key: &'static str,
    leaves: Vec<(usize, Change, usize, usize)>,
}
enum Change {
    Turn { center: Vec2, sign: f64, offset: Option<f64> },
    Move { axis: Vec2, clock: Vec2, before_turn: bool, initial: Option<Vec2> },
}

fn outer_instance(e: &super::EffectInstance) -> Option<u64> {
    let V::Text(path) = &e.params.get("fc_nested_path")?.value else { return None };
    path.split('/').next()?.parse().ok()
}

// The entire precomposition must fade and clip as a single image, even
// where a controller only affects some of the paths sharing that image.
fn mark_groups(t: &mut GraphicsTemplate) {
    let groups: std::collections::HashSet<_> =
        t.layers.iter().filter(|e| e.params.contains_key("fc_move_axis") || e.params.contains_key("fc_turn_center")).filter_map(outer_instance).collect();
    if groups.is_empty() {
        return;
    }
    for e in &mut t.layers {
        if outer_instance(e).is_some_and(|id| groups.contains(&id)) {
            set(e, "fc_motion_group", V::Bool(true));
        }
    }
}

impl Driver {
    pub(super) fn compile(source: &Template, comp: &Composition, links: &[MotionLink], link: &MotionLink) -> Option<Self> {
        let [target] = link.targets.as_slice() else { return None };
        let key = match (target.channel, target.formula) {
            ("rotation", "direct") if !target.parented => "fc_bound_angle",
            ("x", "affineX") => "fc_bound_x",
            _ => return None,
        };
        if link.kind != "slider" {
            return None;
        }
        let item = source.items.iter().find(|i| i.source_index == link.source_index && !i.hidden)?;
        let Role::Editable { default: DefaultValue::Slider { value: authored, .. }, .. } = item.role else { return None };
        let mut leaves = vec![];
        for (i, l) in comp.layers.iter().enumerate().filter(|(_, l)| target.affects(l)) {
            let depth = target.depth(l)?;
            let (basis, dynamic) = if let Some(matrix) = target.to_root(l) {
                (matrix, 0)
            } else {
                let spaces = l.nested_spaces().get(..depth)?;
                if depth > 8
                    || spaces.iter().any(|s| {
                        s.motion.is_empty()
                            || s.motion
                                .iter()
                                .any(|(_, m)| !m.iter().all(|x| x.is_finite()) || (key == "fc_bound_angle" && (m[4].abs() - m[5].abs()).abs() > 1e-5))
                    })
                {
                    return None;
                }
                ([1., 0., 0., 1., 0., 0.], depth)
            };
            let [a, b, c, d, e, f] = basis;
            let scale = a.hypot(b);
            if !(1e-6..=1024.).contains(&scale) || ![a, b, c, d, e, f].into_iter().all(f64::is_finite) {
                return None;
            }
            let op = if key == "fc_bound_angle" {
                if (scale - c.hypot(d)).abs() > 1e-6 * scale || (a * c + b * d).abs() > 1e-6 * scale * scale {
                    return None;
                }
                let [x, y] = target.origin?;
                let offset = if target.is_direct(l) { None } else { target.projected_parent_angle().map(|base| authored - base) };
                Change::Turn { center: Vec2::new(a * x + c * y + e, b * x + d * y + f), sign: (a * d - b * c).signum(), offset }
            } else {
                let [constant, rate] = target.x_delta?;
                let [start, slope] = target.local_clock(l)?;
                let clock = Vec2::new(constant + start * rate, rate * slope);
                let axis = if let Some(parent) = target.parent {
                    // A separated child X channel moves along its parent's
                    // original X axis, before an edited rotation is applied.
                    let other=links.iter().find(|v|matches!(v.targets.as_slice(),[p] if p.composition==target.composition && p.layer==parent && p.channel=="rotation" && p.formula=="direct" && !p.parented))?;
                    let item = source.items.iter().find(|it| it.source_index == other.source_index)?;
                    let Role::Editable { default: DefaultValue::Slider { value, .. }, .. } = item.role else { return None };
                    let angle = if other.targets[0].is_direct(l) { value } else { other.targets[0].projected_parent_angle().unwrap_or(value) };
                    let (sin, cos) = angle.to_radians().sin_cos();
                    Vec2::new(a * cos + c * sin, b * cos + d * sin) * (other.targets[0].scale?[0] / 100.)
                } else {
                    Vec2::new(a, b)
                };
                let initial = target.x_correction(l, authored).map(|[x, y]| Vec2::new(x, y));
                Change::Move { axis, clock, before_turn: target.parented, initial }
            };
            leaves.push((i, op, dynamic, depth));
        }
        (!leaves.is_empty()).then_some(Self { index: link.source_index, key, leaves })
    }

    pub(super) fn bind(&self, source: &Template, t: &mut GraphicsTemplate, trace: &Handoff) -> Option<u32> {
        let item = source.items.iter().find(|i| i.source_index == self.index && !i.hidden)?;
        let Role::Editable { default: DefaultValue::Slider { value, min, max }, .. } = item.role else { return None };
        if !value.is_finite() || t.controls.iter().any(|x| x.id == item.id) || t.layers.iter().any(|e| e.params.contains_key(self.key)) {
            return None;
        }
        let mut next = t.clone();
        let owner = next.layers.iter_mut().find(|e| e.effect == graphic::TEXT_LAYER)?;
        let uid = layer_uid(owner);
        set(owner, self.key, V::Float(value));
        set(owner, &format!("{}_base", self.key), V::Float(value));
        let [w, h] = next.canvas.map(f64::from);
        set(owner, "fc_motion_canvas", V::Vec2(Vec2::new(w, h)));
        next.controls.push(TemplateControl {
            id: item.id.clone(),
            name: item.label.clone(),
            kind: ControlKind::Slider,
            layer: uid,
            param: self.key.into(),
            min,
            max,
        });
        for (ordinal, op, depth, scope) in &self.leaves {
            let uid = trace.destination(*ordinal)?;
            let l = next.layers.iter_mut().find(|l| layer_uid(l) == uid)?;
            if (0..*depth).any(|i| !l.params.contains_key(&format!("fc_nested_motion_{i}"))) {
                return None;
            }
            let (depth_key, scope_key) = match *op {
                Change::Turn { .. } => ("fc_turn_depth", "fc_turn_scope"),
                Change::Move { .. } => ("fc_move_depth", "fc_move_scope"),
            };
            // Static transforms can precompute the basis but still belong
            // to their own nested composition, below any enclosing masks.
            set(l, scope_key, V::Choice(*scope as u32));
            set(l, depth_key, V::Choice(*depth as u32));
            match *op {
                Change::Turn { center, sign, offset } => {
                    if let Some(value) = offset {
                        set(l, "fc_turn_offset", V::Float(value));
                    }
                    set(l, "fc_turn_center", V::Vec2(center));
                    set(l, "fc_turn_sign", V::Float(sign));
                }
                Change::Move { axis, clock, before_turn, initial } => {
                    if let Some(value) = initial {
                        set(l, "fc_move_initial", V::Vec2(value));
                    }
                    if clock.y != 0. || initial.is_some_and(|v| v.y != 0.) {
                        l.params.insert("fc_move_time".into(), super::animation_clock(next.duration));
                    }
                    set(l, "fc_move_axis", V::Vec2(axis));
                    set(l, "fc_move_clock", V::Vec2(clock));
                    set(l, "fc_move_before_turn", V::Bool(before_turn));
                }
            }
        }
        mark_groups(&mut next);
        next.validate().ok()?;
        *t = next;
        Some(self.index)
    }
}
