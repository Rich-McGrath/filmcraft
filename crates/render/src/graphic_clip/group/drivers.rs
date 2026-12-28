//! Apply a proved position or rotation expression only to its own instances.
//! Return the same correction for coverage masks and visible artwork.
use super::super::Affine;
use super::{EffectInstance, LayerSpec, Tick, Vec2};

fn delta(e: &EffectInstance, key: &str, base: &str, t: Tick) -> Option<f64> {
    let d = e.params.get(key)?.value_at(t).as_f64()? - e.params.get(base)?.value.as_f64()?;
    (d.is_finite() && d.abs() <= 1e6).then_some(d)
}

fn outer(e: &EffectInstance, key: &str, t: Tick) -> Option<Affine> {
    use filmcraft_project::ParamValue;
    let depth = match e.params.get(key).map(|p| &p.value) {
        None => 0,
        Some(ParamValue::Choice(n)) if *n <= 8 => *n,
        _ => return None,
    };
    let mut m = Affine::IDENTITY;
    for i in 0..depth {
        let ParamValue::Text(curve) = &e.params.get(&format!("fc_nested_motion_{i}"))?.value else { return None };
        m = m.then_apply(&super::super::spatial::sample(curve, t)?);
    }
    Some(m)
}

// Geometry2 acts in source space, before the precompâ€™s animated transform.
// Its projected axes stay perpendicular even when X and Y scales differ.
// Return twice the axis angle for the reflected layer's rotation.
pub(super) fn reflection(e: &EffectInstance, t: Tick, canvas: (u32, u32), fx: bool, fy: bool) -> Option<(Affine, f64)> {
    if !fx && !fy {
        return None;
    }
    let p = e.params.get("fc_flip_pivot")?.value.as_vec2()?;
    // A continuously rasterized root vector has already been transformed
    // into composition space when Geometry2 runs. Every split fill and
    // stroke must therefore use the original effect's one canvas pivot.
    let (size, m) = if e.params.contains_key("fc_flip_shape") {
        (e.params.get("fc_flip_size")?.value.as_vec2()?, Affine::IDENTITY)
    } else {
        let filmcraft_project::ParamValue::Text(track) = &e.params.get("fc_nested_motion_0")?.value else { return None };
        (e.params.get("fc_nested_canvas")?.value.as_vec2()?, super::super::spatial::sample(track, t)?)
    };
    if !(1.0..=100000.).contains(&size.x) || !(1.0..=100000.).contains(&size.y) || m.determinant().abs() < 1e-10 {
        return None;
    }
    let actual = Vec2::new(f64::from(canvas.0), f64::from(canvas.1));
    let pivot = actual * 0.5 + (m.apply(p) - size * 0.5) * (actual.x / size.x).min(actual.y / size.y);
    if ![pivot.x, pivot.y].into_iter().all(|v| v.is_finite() && v.abs() <= 1e7) {
        return None;
    }
    let angle = if fx == fy { 0. } else { 2. * m.b.atan2(m.a).to_degrees() };
    let scale = Vec2::new(if fx { -1. } else { 1. }, if fy { -1. } else { 1. });
    Some((Affine::motion(pivot, scale, angle, pivot), angle))
}

#[cfg(test)]
fn correction(owner: &EffectInstance, e: &EffectInstance, t: Tick, canvas: (u32, u32)) -> Option<(Affine, f64)> {
    correction_at(owner, e, t, canvas, usize::MAX)
}
pub(super) fn correction_at(owner: &EffectInstance, e: &EffectInstance, t: Tick, canvas: (u32, u32), depth: usize) -> Option<(Affine, f64)> {
    sample_pose(owner, e, t, canvas, depth).map(|(pose, angle, _)| (pose, angle))
}

fn sample_pose(owner: &EffectInstance, e: &EffectInstance, t: Tick, canvas: (u32, u32), depth: usize) -> Option<(Affine, f64, Vec2)> {
    if !e.params.contains_key("fc_move_axis") && !e.params.contains_key("fc_turn_center") {
        return None;
    }
    let size = owner.params.get("fc_motion_canvas")?.value.as_vec2()?;
    if !(1.0..=100000.).contains(&size.x) || !(1.0..=100000.).contains(&size.y) {
        return None;
    }
    let actual = Vec2::new(f64::from(canvas.0), f64::from(canvas.1));
    let fit = (actual.x / size.x).min(actual.y / size.y);
    let vector = |key: &str| e.params.get(key)?.value.as_vec2();
    let within = |key: &str| match e.params.get(key).map(|p| &p.value) {
        Some(filmcraft_project::ParamValue::Choice(n)) => depth >= *n as usize,
        None => true,
        _ => false,
    };
    let mut travel = Vec2::new(0., 0.);
    let shift = if let Some(axis) = vector("fc_move_axis").filter(|_| within("fc_move_scope")) {
        let change = delta(owner, "fc_bound_x", "fc_bound_x_base", t)?;
        let clock = vector("fc_move_clock")?;
        let m = outer(e, "fc_move_depth", t)?;
        let axis = Vec2::new(m.a * axis.x + m.c * axis.y, m.b * axis.x + m.d * axis.y);
        let base = vector("fc_move_initial").unwrap_or(Vec2::new(0., 0.));
        let seconds = t.seconds();
        travel = axis * ((base.y + clock.y * change) * seconds * fit);
        axis * ((base.x + base.y * seconds + (clock.x + clock.y * seconds) * change) * fit)
    } else {
        Vec2::new(0., 0.)
    };
    let (angle, origin) = if let Some(p) = vector("fc_turn_center").filter(|_| within("fc_turn_scope")) {
        let sign = e.params.get("fc_turn_sign")?.value.as_f64()?;
        let m = outer(e, "fc_turn_depth", t)?;
        let p = m.apply(p);
        let base = e.params.get("fc_turn_offset").and_then(|v| v.value.as_f64()).unwrap_or(0.);
        (m.determinant().signum() * sign * (base + delta(owner, "fc_bound_angle", "fc_bound_angle_base", t)?), actual * 0.5 + (p - size * 0.5) * fit)
    } else {
        (0., Vec2::new(0., 0.))
    };
    if (angle == 0. && shift.x == 0. && shift.y == 0.) || ![shift.x, shift.y, angle, origin.x, origin.y].into_iter().all(|v| v.is_finite() && v.abs() <= 1e7) {
        return None;
    }
    let turn = Affine::motion(origin, Vec2::new(1., 1.), angle, origin);
    let move_x = Affine::translate(shift.x, shift.y);
    let before = e.params.get("fc_move_before_turn").and_then(|v| v.value.as_bool()).unwrap_or(false);
    if before {
        travel = Vec2::new(turn.a * travel.x + turn.c * travel.y, turn.b * travel.x + turn.d * travel.y);
    }
    Some((if before { turn.then_apply(&move_x) } else { move_x.then_apply(&turn) }, angle, travel))
}

// The line generator repeats in its own coordinates. Keep the initial
// placement and the parent aperture fixed while its clock scrolls the ink.
// Map the displacement as a vector through the complete (possibly sheared)
// basis. Never wrap ordinary layers, user offsets or the enclosing mask.
fn scroll(grid: &mut filmcraft_project::graphic::GridPaint, matrix: Affine, travel: Vec2) -> Option<()> {
    let m = matrix.inverse()?;
    let local = [m.a * travel.x + m.c * travel.y, m.b * travel.x + m.d * travel.y];
    let mut anchor = grid.anchor;
    for i in 0..2 {
        let cell = f64::from(grid.cell[i]);
        if !local[i].is_finite() || !cell.is_finite() || cell <= 0. {
            return None;
        }
        anchor[i] += (local[i] % cell) as f32;
    }
    grid.anchor = anchor;
    Some(())
}

fn scroll_masked_grid(e: &EffectInstance, s: &mut LayerSpec, t: Tick, canvas: (u32, u32), travel: Vec2) -> Option<()> {
    use super::super::{motion_group, nested_path, spatial};
    let ap = &s.appearance;
    if ap.grid.is_none()
        || !motion_group(e)
        || !e.params.contains_key("fc_move_time")
        || !matches!(e.params.get("fc_move_scope")?.value, filmcraft_project::ParamValue::Choice(1))
        || !e.params.contains_key("fc_nested_mask_0")
        || !ap.strokes.is_empty()
        || ap.shadow.is_some()
        || ap.background.is_some()
        || ap.gradient.is_some()
        || ![travel.x, travel.y].iter().all(|x| x.is_finite() && x.abs() < 1e7)
    {
        return None;
    }
    let depth = nested_path(e, t).len();
    if depth != 1 {
        return None;
    }
    let space = spatial::Space::read(e, t, s, depth, canvas, |_| Affine::IDENTITY)?;
    if space.skip.is_empty() || !super::super::native_mask::at_skipping(e, t, s, &space.skip)?.is_empty() {
        return None;
    }
    let matrix = space.transform(s);
    scroll(s.appearance.grid.as_mut()?, matrix, travel)?;
    s.transform.position = s.transform.position - travel;
    Some(())
}
pub(super) fn apply(effects: &[EffectInstance], t: Tick, canvas: (u32, u32), specs: &mut [LayerSpec]) {
    let Some(owner) = effects.iter().find(|e| e.params.contains_key("fc_motion_canvas")) else { return };
    for (e, s) in effects.iter().filter(|e| filmcraft_project::graphic::is_layer(e)).zip(specs) {
        if let Some((pose, angle, travel)) = sample_pose(owner, e, t, canvas, usize::MAX) {
            let tr = &mut s.transform;
            tr.position = pose.apply(tr.position);
            tr.rotation += angle;
            let _ = scroll_masked_grid(e, s, t, canvas, travel);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use filmcraft_project::{Param, ParamValue as V, graphic};
    #[test]
    fn scroll_uses_local_periods_under_rotation_scale_and_shear() {
        let mut grid = graphic::GridPaint { anchor: [2., 3.], cell: [20., 15.], border: 1., shear: 0.5 };
        let mut basis = Affine::motion(Vec2::new(100., 80.), Vec2::new(2., 3.), 90., Vec2::new(0., 0.));
        basis.c += basis.a * grid.shear;
        basis.d += basis.b * grid.shear;
        let travel = basis.apply(Vec2::new(204., -49.)) - basis.apply(Vec2::new(0., 0.));
        scroll(&mut grid, basis, travel).unwrap();
        assert_eq!(grid.anchor, [6., -1.]);
        grid.cell[1] = 0.;
        assert!(scroll(&mut grid, basis, travel).is_none());
        assert_eq!(grid.anchor, [6., -1.]);
    }
    #[test]
    fn split_shape_effect_reflects_projected_parts_around_one_authored_pivot() {
        let mut e = graphic::new_shape_layer(0, Vec2::new(30., 40.), Vec2::new(22., 18.), vec![]);
        e.params.insert("fc_flip_shape".into(), Param::new(V::Bool(true)));
        e.params.insert("fc_flip_size".into(), Param::new(V::Vec2(Vec2::new(200., 100.))));
        e.params.insert("fc_flip_pivot".into(), Param::new(V::Vec2(Vec2::new(80., 30.))));
        let (m, a) = reflection(&e, Tick::ZERO, (400, 200), true, false).unwrap();
        assert_eq!(a, 0.);
        assert_eq!(m.apply(Vec2::new(160., 60.)), Vec2::new(160., 60.));
        assert_eq!(m.apply(Vec2::new(135., 80.)), Vec2::new(185., 80.));
        assert_eq!(m.apply(Vec2::new(145., 65.)), Vec2::new(175., 65.));
    }
    #[test]
    fn reflect_in_instance_space_before_an_animated_quarter_turn() {
        let mut child = graphic::new_text_layer("Demo", Vec2::new(0., 0.), 24.);
        let v = |x, y| Param::new(V::Vec2(Vec2::new(x, y)));
        child.params.insert("fc_nested_canvas".into(), v(200., 100.));
        child.params.insert("fc_flip_pivot".into(), v(10., 20.));
        child.params.insert("fc_nested_motion_0".into(), Param::new(V::Text("[[0,[25,35,10,20,100,50,0]],[10,[50,50,10,20,100,50,90]]]".into())));
        let p = Vec2::new(108., 106.);
        let move_to = |x, y| reflection(&child, Tick(10), (400, 200), x, y).unwrap().0.apply(p);
        assert!((move_to(true, false) - Vec2::new(108., 94.)).length() < 1e-5);
        assert!((move_to(false, true) - Vec2::new(92., 106.)).length() < 1e-5);
        assert!((move_to(true, true) - Vec2::new(92., 94.)).length() < 1e-5);
        assert!(reflection(&child, Tick(0), (400, 200), false, false).is_none());
    }
    #[test]
    fn only_the_bound_instance_uses_local_seconds_then_parent_rotation() {
        let mut owner = graphic::new_text_layer("Example", Vec2::new(0., 0.), 24.);
        let mut child = owner.clone();
        let v = |x, y| Param::new(V::Vec2(Vec2::new(x, y)));
        owner.params.insert("fc_motion_canvas".into(), v(100., 100.));
        for (k, n) in [("fc_bound_angle_base", 10.), ("fc_bound_angle", 100.), ("fc_bound_x_base", 2.), ("fc_bound_x", 4.)] {
            owner.params.insert(k.into(), Param::new(V::Float(n)));
        }
        assert!(correction(&owner, &child, Tick::ZERO, (200, 200)).is_none());
        child.params.insert("fc_turn_center".into(), v(50., 50.));
        child.params.insert("fc_turn_sign".into(), Param::new(V::Float(1.)));
        child.params.insert("fc_move_clock".into(), v(-1., 2.));
        child.params.insert("fc_move_axis".into(), v(1., 0.));
        child.params.insert("fc_move_before_turn".into(), Param::new(V::Bool(true)));
        let t = Tick(filmcraft_time::TICKS_PER_SECOND);
        let p = correction(&owner, &child, t, (200, 200)).unwrap().0.apply(Vec2::new(100., 100.));
        assert!((p - Vec2::new(100., 104.)).length() < 1e-6);
        for key in ["fc_move_scope", "fc_turn_scope"] {
            child.params.insert(key.into(), Param::new(V::Choice(1)));
        }
        assert!(correction_at(&owner, &child, t, (200, 200), 0).is_none());
        assert_eq!(correction_at(&owner, &child, t, (200, 200), 1), correction(&owner, &child, t, (200, 200)));
        for name in ["fc_bound_angle", "fc_bound_x"] {
            owner.params.insert(name.into(), owner.params[&format!("{name}_base")].clone());
        }
        assert!(correction(&owner, &child, t, (200, 200)).is_none());
        // The projected position was static. An unchanged slider still
        // drives the missing authored track, in its parent's rotated frame.
        child.params.insert("fc_move_initial".into(), v(-2., 5.));
        child.params.insert("fc_turn_offset".into(), Param::new(V::Float(90.)));
        let shifted = |owner: &EffectInstance, time| correction(owner, &child, time, (200, 200)).unwrap().0.apply(Vec2::new(100., 100.));
        assert!((shifted(&owner, Tick::ZERO) - Vec2::new(100., 96.)).length() < 1e-6);
        assert!((shifted(&owner, t) - Vec2::new(100., 106.)).length() < 1e-6);
        owner.params.insert("fc_bound_x".into(), Param::new(V::Float(4.)));
        assert!((shifted(&owner, t) - Vec2::new(100., 110.)).length() < 1e-6);
    }
}
