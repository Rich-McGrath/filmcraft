use super::*;
use filmcraft_project::{Param, ParamValue, graphic_design::CharStyle};

#[test]
fn fitted_outlines_preserve_area_and_resolve_subscan_baseline_motion() {
    let dy = 1. / (3 * filmcraft_text::raster::SUB) as f32;
    let path = filmcraft_text::Path::rect(3., 4. + dy, 5., 6. + dy);
    let mut precise = Mask::new(4, 5);
    filmcraft_text::raster::fill_fitted_glyph(&path, &mut precise, -2., -3.);
    assert!((precise.a.iter().sum::<f32>() - 4.).abs() < 1e-5);
    assert!((precise.a[5] - (1. - dy)).abs() < 1e-5);
    assert!((precise.a[13] - dy).abs() < 1e-5);
    for mode in [GlyphMode::Fitted, GlyphMode::Displaced] {
        let mut plane = Mask::new(4, 5);
        fill_fitted_outline(&path, &mut plane, mode, (2, 3));
        assert_eq!(plane.a, precise.a);
    }
    let mut isolated = Mask::new(4, 5);
    fill_fitted_outline(&path, &mut isolated, GlyphMode::SinglePass, (2, 3));
    fitted_coverage(&mut precise);
    assert_eq!(isolated.a, precise.a);
    let mut ordinary = Mask::new(4, 5);
    fill_fitted_outline(&path, &mut ordinary, GlyphMode::Normal, (2, 3));
    assert_eq!(ordinary.a[13], 0.);
}

#[test]
fn horizontal_displacement_preserves_the_fitted_baseline() {
    let path = filmcraft_text::Path::rect(1.25, 1.08, 3.75, 3.08);
    let mut main = Mask::new(6, 5);
    let mut shifted = Mask::new(6, 5);
    fill_fitted_outline(&path, &mut main, GlyphMode::Fitted, (0, 0));
    fill_fitted_outline(&path, &mut shifted, GlyphMode::Displaced, (-1, 0));
    filter_displaced_plane::<1>(&mut shifted.a, 6, 5);
    for (a, b) in main.a.chunks_exact(6).zip(shifted.a.chunks_exact(6)) {
        assert!((a.iter().sum::<f32>() - b.iter().sum::<f32>()).abs() < 1e-5);
    }
}

#[test]
fn isolated_run_fade_changes_opacity_without_moving_or_recoloring_the_outline() {
    let (_, mut spec) = selector("H", 0., 100., 100.);
    let paint = [0.4, 0.75, 0.9, 1.];
    spec.appearance.fill = Some(paint);
    let render = |s: &LayerSpec| {
        let m = &[1., 0., 0., 1., 200., 200.25];
        raster_masked(s, m, 400, 400, (&[], m), None, GlyphMode::SinglePass).unwrap()
    };
    let full = render(&spec);
    let LayerContent::Text(text) = &mut spec.content else { unreachable!() };
    text.runs.push((0..1, CharStyle { fill: Some([paint[0], paint[1], paint[2], 0.5]), ..Default::default() }));
    let faded = render(&spec);
    assert_eq!((full.x, full.y, full.img.w, full.img.h), (faded.x, faded.y, faded.img.w, faded.img.h));
    assert!(full.img.px.iter().any(|v| *v > 0.));
    for (a, b) in full.img.px.iter().zip(&faded.img.px) {
        assert!((a * 0.5 - b).abs() < 1e-5);
    }
}

#[test]
fn displaced_filter_preserves_premultiplied_color_and_coverage() {
    let mut image = Image::new(5, 5);
    let center = 12 * 4;
    image.px[center..center + 4].copy_from_slice(&[0.5, 0.25, 0., 1.]);
    filter_displaced_plane::<4>(&mut image.px, image.w, image.h);
    assert_eq!(image.px[center + 3], 0.75);
    assert_eq!(image.px[center + 7], 0.125);
    assert_eq!(image.px[center + 4 * image.w + 3], 0.);
    let mut area = 0.;
    for &[r, g, b, a] in image.px.as_chunks::<4>().0 {
        assert_eq!([r, g, b], [a * 0.5, a * 0.25, 0.]);
        area += a;
    }
    assert_eq!(area, 1.);
}

#[test]
fn shared_fringe_has_one_coverage_and_exposed_edges_remain_symmetric() {
    for i in 0..=64 {
        let a = i as f32 / 64.;
        let shared = a * fringe_coverage_ratio(a, a, a);
        assert!((shared + shared * (1. - shared) - a).abs() < 1e-6);
        let exposed = a * fringe_coverage_ratio(a, 0., 1.);
        assert!((0.0..=1.).contains(&exposed));
        assert_eq!(exposed, a * fringe_coverage_ratio(a, 1., 0.));
        let opposite = (1. - a) * fringe_coverage_ratio(1. - a, 1., 0.);
        assert!((exposed + opposite - 1.).abs() < 1e-6);
    }
}

#[test]
fn shared_and_exposed_rims_integrate_to_the_same_footprint() {
    for i in 0..=64 {
        let c = i as f32 / 64.;
        let single = c * reconstructed_fringe_ratio(c, 0., 1.);
        let shared = c * reconstructed_fringe_ratio(c, c, c);
        assert!((single - (shared + shared * (1. - shared))).abs() < 1e-6);
        for gradient in [0., 0.25, 0.5, 1.] {
            let coverage = c * reconstructed_fringe_ratio(c, 0., gradient);
            assert!((0.0..=1.).contains(&coverage));
        }
    }
}

#[test]
fn exposed_rim_keeps_display_area_when_coverage_is_redistributed() {
    let paint = [0.125, 0.25, 0.5];
    for a in [0.25, 0.75] {
        let mut image = Image::new(3, 1);
        for (p, opacity) in image.px.as_chunks_mut::<4>().0.iter_mut().zip([0., a, 1.]) {
            for i in 0..3 {
                p[i] = paint[i] * opacity;
            }
            p[3] = opacity;
        }
        attenuate_fringe(&mut image, 1., None);
        let after = image.px[7];
        assert_eq!(after, a * fringe_coverage_ratio(a, 0., 1.));
        let ramp = a.powi(3) * (10. - 15. * a + 6. * a * a);
        for i in 0..3 {
            let value = image.px[4 + i];
            assert!((0.0..=after).contains(&value));
            let expected = a * filmcraft_color::linear_to_srgb(paint[i] * ramp);
            assert!((after * filmcraft_color::linear_to_srgb(value / after) - expected).abs() < 1e-5);
        }
    }
}

#[test]
fn displaced_emission_tracks_coverage_independently_of_opacity() {
    let mut image = Image::new(3, 1);
    image.px.copy_from_slice(&[0., 0., 0., 0., 0.125, 0., 0., 0.25, 0.25, 0., 0., 0.5]);
    attenuate_fringe(&mut image, 0.5, None);
    assert_eq!(image.px, [0., 0., 0., 0., 0.0625, 0., 0., 0.25, 0.25, 0., 0., 0.5]);
}

#[test]
fn fitted_ink_retains_fractional_baseline_motion() {
    let (_, spec) = selector("H", 0., 100., 100.);
    let centroid = |source: &LayerSpec, y| {
        let r = raster_masked(source, &[1., 0., 0., 1., 200., y], 400, 400, (&[], &[1., 0., 0., 1., 200., y]), None, GlyphMode::Fitted).unwrap();
        let mut weighted = 0.;
        let mut total = 0.;
        for (i, pixel) in r.img.px.as_chunks::<4>().0.iter().enumerate() {
            let a = f64::from(pixel[3]);
            weighted += (f64::from(r.y) + (i / r.img.w) as f64) * a;
            total += a;
        }
        weighted / total
    };
    assert!((centroid(&spec, 200.25) - centroid(&spec, 200.) - 0.25).abs() < 0.05);
    let (e, original) = selector("HH", 0., 50., 50.);
    let fading = character_frame(&e, Tick::ZERO, &original).unwrap();
    assert!((centroid(&fading, 200.25) - centroid(&fading, 200.) - 0.25).abs() < 0.05);
}

#[test]
fn displaced_glyph_opacity_preserves_straight_color() {
    let (_, mut spec) = selector("H", 0., 100., 100.);
    let paint = [0.7, 0.3, 0.9, 1.];
    spec.appearance.fill = Some(paint);
    spec.transform.opacity = 0.75;
    let render = |s: &LayerSpec| {
        raster_masked(s, &[1., 0., 0., 1., 200., 200.], 400, 400, (&[], &[1., 0., 0., 1., 200., 200.]), None, GlyphMode::Displaced).unwrap().img
    };
    let full = render(&spec);
    let faded = [paint[0], paint[1], paint[2], 0.5];
    let mut half = spec.clone();
    half.appearance.fill = Some(faded);
    let LayerContent::Text(t) = &mut spec.content else { unreachable!() };
    t.runs.push((0..1, CharStyle { fill: Some(faded), ..Default::default() }));
    for image in [render(&half), render(&spec)] {
        assert_eq!(image.px.len(), full.px.len());
        for (a, b) in image.px.iter().zip(&full.px) {
            assert!((a - b * 0.5).abs() < 1e-5);
        }
    }
}

fn selector(text: &str, offset: f64, end: f64, opacity: f64) -> (EffectInstance, LayerSpec) {
    let mut e = filmcraft_project::graphic::new_text_layer(text, Vec2::new(0., 0.), 60.);
    for (j, value) in [(0, offset), (1, 0.), (2, end), (3, 0.), (4, 100.), (6, opacity)] {
        e.params.insert(format!("fc_char_0_{j}"), Param::new(ParamValue::Float(value)));
    }
    let spec = graphic_specs(std::slice::from_ref(&e), Tick::ZERO, (1920, 1080)).remove(0);
    (e, spec)
}

#[test]
fn selector_scales_styled_fill_and_outline_without_changing_original() {
    let (e, mut spec) = selector("ÉA", 0., 50., 50.);
    let LayerContent::Text(text) = &mut spec.content else { unreachable!() };
    text.runs.push((0..3, CharStyle { fill: Some([1., 0., 0., 0.6]), baseline_shift: Some(4.), ..Default::default() }));
    let style = StrokeStyle { enabled: true, color: [0., 1., 0., 1.], width: 1., kind: 0 };
    spec.appearance.strokes = vec![Stroke { style, runs: vec![StrokeStyle { color: [0., 0., 1., 0.8], ..style }] }];
    let result = character_frame(&e, Tick::ZERO, &spec).unwrap();
    let LayerContent::Text(s) = result.content else { unreachable!() };
    assert_eq!(s.runs[0].0, 0..2);
    assert_eq!(s.runs[1].0, 2..3);
    assert_eq!(s.runs[0].1.fill, Some([1., 0., 0., 0.3]));
    assert_eq!(s.runs[1].1.fill, Some([1., 0., 0., 0.6]));
    assert!(s.runs.iter().all(|(_, c)| c.baseline_shift == Some(4.)));
    let outline = &result.appearance.strokes[0].runs;
    assert_eq!(outline[0].color, [0., 0., 1., 0.4]);
    assert_eq!(outline[1].color, [0., 0., 1., 0.8]);
    assert_eq!(spec.appearance.strokes[0].runs.len(), 1);
}

#[test]
fn scrambling_keeps_single_line_paragraph_cell_advances() {
    let (e, mut spec) = selector("WIDE", 12., 100., 100.);
    let LayerContent::Text(text) = &mut spec.content else { unreachable!() };
    text.box_width = 1000.;
    text.align = 1;
    let before = text_layout(text);
    let LayerContent::Text(s) = character_frame(&e, Tick::ZERO, &spec).unwrap().content else { unreachable!() };
    let after = text_layout(&s);
    assert_eq!(s.text, "IUPQ");
    for at in 0..=4 {
        assert!((before.caret(at).0 - after.caret(at).0).abs() < 0.1);
    }
}

#[test]
fn fitted_scramble_centers_surviving_ink_and_keeps_source_editable() {
    let (mut e, spec) = selector("ABCD", -36., 100., 100.);
    e.params.insert("fc_char_0_1".into(), Param::new(ParamValue::Float(75.)));
    e.params.insert("fc_char_0_7".into(), Param::new(ParamValue::Float(2.)));
    let ordinary = character_frame(&e, Tick::ZERO, &spec).unwrap();
    assert_eq!(ordinary.transform.position, spec.transform.position);
    e.params.insert("fc_fitted_row".into(), Param::new(ParamValue::Choice(0)));
    let centered = character_frame(&e, Tick::ZERO, &spec).unwrap();
    let LayerContent::Text(s) = &centered.content else { unreachable!() };
    assert_eq!(s.text, "ABC ");
    let center = |s| {
        let [x, y, right, bottom] = text_ink_bounds(s).unwrap();
        Vec2::new((x + right) * 0.5, (y + bottom) * 0.5)
    };
    assert!(center(&ordinary).x < center(&spec).x);
    let delta = center(&centered) - center(&spec);
    assert!(delta.x.hypot(delta.y) < 0.1);
    assert_eq!(e.params["text"].value, ParamValue::Text("ABCD".into()));
}

#[test]
fn individual_selector_fades_keep_kerning_and_text() {
    let (mut e, spec) = selector("AVATAR", 0., 43., 50.);
    e.params.insert("fc_fitted_row".into(), Param::new(ParamValue::Choice(0)));
    let LayerContent::Text(src) = &spec.content else { unreachable!() };
    let before = text_layout(src);
    let LayerContent::Text(out) = character_frame(&e, Tick::ZERO, &spec).unwrap().content else { unreachable!() };
    assert_eq!(out.text, src.text);
    let after = text_layout(&out);
    for i in 0..=src.text.len() {
        assert!((before.caret(i).0 - after.caret(i).0).abs() < 0.1);
    }
}

#[test]
fn fitted_substitutions_keep_cell_centers_and_total_advance() {
    let (_, spec) = selector("WIWI", 0., 100., 100.);
    let LayerContent::Text(source) = spec.content else { unreachable!() };
    let mut shifted = source.clone();
    shifted.text = "IWIW".into();
    let before = text_layout(&source);
    let mut plain = shifted.clone();
    plain.runs = (0..4).map(|i| (i..i + 1, Default::default())).collect();
    let natural = text_layout(&plain);
    hold_character_cells(&source, &mut shifted, 4, true);
    let after = text_layout(&shifted);
    let displacement = |i| {
        let width = natural.caret(i + 1).0 - natural.caret(i).0;
        after.caret(i).0 + width * 0.5 - (before.caret(i).0 + before.caret(i + 1).0) * 0.5
    };
    for i in 1..4 {
        assert!((displacement(i) - displacement(0)).abs() < 0.1);
    }
    assert!((before.caret(4).0 - after.caret(4).0).abs() < 0.1);
}

#[test]
fn fitted_scramble_keeps_pair_kerning_between_replacement_centers() {
    let (_, spec) = selector("AVATAR", 0., 100., 100.);
    let LayerContent::Text(mut source) = spec.content else { unreachable!() };
    source.font = "Inter".into();
    source.kerning = true;
    let mut nominal = source.clone();
    nominal.kerning = false;
    let mut shifted = source.clone();
    shifted.text = "HHHHHH".into();
    let (before, plain) = (text_layout(&source), text_layout(&nominal));
    hold_character_cells(&source, &mut shifted, 6, true);
    let after = text_layout(&shifted);
    let target = |i| before.caret(i).0 + 0.5 * (plain.caret(i + 1).0 - plain.caret(i).0);
    // Each substitute is the same width, so its origin-to-origin
    // distance must equal the distance between the two source centers.
    for i in 1..6 {
        assert!(((after.caret(i).0 - after.caret(0).0) - (target(i) - target(0))).abs() < 0.1);
    }
    assert!((before.caret(6).0 - after.caret(6).0).abs() < 0.1);
}

#[test]
fn only_visible_secondary_passes_count_towards_fitted_coverage() {
    let (mut main, spec) = selector("A", 0., 100., 100.);
    let mut pass = main.clone();
    main.params.insert("fc_glitch_spread".into(), Param::new(ParamValue::Float(35.)));
    pass.params.insert("fc_pass_shift".into(), Param::new(ParamValue::Vec2(Vec2::new(0.01, 0.))));
    let effects = [main, pass];
    let single = |enabled, opacity| {
        let mut other = spec.clone();
        other.enabled = enabled;
        other.transform.opacity = opacity;
        GroupPaint::read(&effects, Tick::ZERO, (400, 200), &Affine::IDENTITY, [(0, &spec), (1, &other)].into_iter()).single_pass
    };
    assert!(single(false, 1.));
    assert!(single(true, 0.));
    assert!(!single(true, 1.));
}
