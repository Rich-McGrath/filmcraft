use super::*;
use filmcraft_project::graphic::{new_shape_layer, new_text_layer};
use filmcraft_project::{ParamValue, find_effect};

fn set(e: &mut EffectInstance, k: &str, v: ParamValue) {
    e.params.get_mut(k).unwrap_or_else(|| panic!("{k}")).value = v;
}

#[test]
fn shadow_shortcuts_match_union_and_transparent_over() {
    let path = filmcraft_text::Path::round_rect(10.3, 11.7, 163.5, 125.4, 7.);
    let mut cover = Mask::new(179, 141);
    fill_into(&path, &mut cover, 0., 0.);
    for filled in [false, true] {
        let source = StrokeCoverage { cover: &cover, text: None, transform: &[1., 0., 0., 1., 0., 0.], origin: (0, 0), scale: 1., filled };
        for kinds in [&[][..], &[0], &[1], &[2], &[0, 2]] {
            let ink = [0.24, 0.23, 0.35, 0.7];
            let mut expected = if filled { cover.clone() } else { Mask::new(cover.w, cover.h) };
            let plans: Vec<_> = kinds
                .iter()
                .map(|&kind| {
                    let style = StrokeStyle { enabled: true, kind, width: 2.3, color: ink };
                    let plan = source.prepare(&Stroke { style, runs: Vec::new() });
                    source.visit(&plan, |_| true, |mask, _| expected.max_with(mask));
                    plan
                })
                .collect();
            let actual = source.shadow_source(&plans);
            assert!(actual.a == expected.a);
            let mut a = vec![0.; cover.a.len() * 4];
            let mut b = a.clone();
            first_shadow(&mut a, &actual, ink, true);
            over_mask(&mut b, &expected, ink);
            assert!(a == b);
        }
    }
}

/// A 5 s graphic clip holding `layers` (canvas 400×300 at 25 fps).
fn graphic_item(layers: Vec<EffectInstance>) -> TrackItem {
    let mut p = filmcraft_project::Project::new("t");
    let rate = filmcraft_time::FrameRate::FPS_25;
    let g = p.add_item("G", filmcraft_project::Label::Rose, filmcraft_project::ItemKind::Graphic { width: 400, height: 300, rate }, None);
    let mut it = p
        .make_track_item(g, filmcraft_project::TrackKind::Video, Tick::ZERO, filmcraft_time::TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(5.0)), rate)
        .unwrap();
    it.effects.extend(layers);
    it
}

#[test]
fn nested_clip_reopens_with_animated_parent_and_editable_siblings() {
    use filmcraft_project::Param;
    let mut shape = new_shape_layer(0, Vec2::new(80., 60.), Vec2::new(40., 40.), vec![]);
    shape.params.insert("fc_nested_path".into(), Param::new(ParamValue::Text("1/2".into())));
    let mut fade = Param::new(ParamValue::Float(0.));
    let end = Tick::from_seconds_f64(1.);
    fade.put_keyframe(Tick::ZERO, ParamValue::Float(0.));
    fade.put_keyframe(end, ParamValue::Float(100.));
    shape.params.insert("fc_nested_0".into(), fade);
    shape.params.insert("fc_nested_1".into(), Param::new(ParamValue::Float(50.)));
    let encoded = serde_json::to_vec(&[shape.clone(), shape]).unwrap();
    let mut effects: Vec<EffectInstance> = serde_json::from_slice(&encoded).unwrap();
    set(&mut effects[1], "fill_color", ParamValue::Color([0., 1., 0., 1.]));
    let item = graphic_item(effects.clone());
    let canvas = (160, 120);
    assert!(graphic_specs(&effects, Tick::ZERO, canvas).iter().all(|s| s.transform.opacity == 0.));
    for (t, alpha) in [(Tick(end.0 / 2), 0.25), (end, 0.5)] {
        let mut image = Image::new(160, 120);
        render_graphic_layers(&effects, t, canvas, &Affine::IDENTITY, &mut image);
        let (clip, x, y) = render_graphic_tight(&item, t, canvas, &Affine::IDENTITY, 160, 120).unwrap();
        let pixel = image.get(80, 60);
        assert!((pixel[3] - alpha).abs() < 1e-5 && (pixel[1] - alpha).abs() < 1e-5, "{pixel:?}");
        assert_eq!(pixel, clip.get((80 - x) as usize, (60 - y) as usize));
    }
}

#[test]
fn estimated_panel_can_return_to_isolated_compositing_without_losing_edits() {
    use filmcraft_project::Param;
    let mut leaf = new_shape_layer(0, Vec2::new(40., 40.), Vec2::new(30., 30.), vec![]);
    leaf.params.insert("fc_nested_path".into(), Param::new(ParamValue::Text("3/4".into())));
    for name in ["fc_nested_0", "fc_nested_1"] {
        leaf.params.insert(name.into(), Param::new(ParamValue::Float(50.)));
    }
    set(&mut leaf, "opacity", ParamValue::Float(80.));
    for (enabled, alpha) in [(true, 0.36), (false, 0.24)] {
        leaf.params.insert("fc_panel_preview".into(), Param::new(ParamValue::Bool(enabled)));
        let mut image = Image::new(80, 80);
        render_graphic_layers(&[leaf.clone(), leaf.clone()], Tick::ZERO, (80, 80), &Affine::IDENTITY, &mut image);
        assert!((image.get(40, 40)[3] - alpha).abs() < 1e-5);
    }
}

#[test]
fn motion_siblings_fade_as_one_group_while_unrelated_preview_stays_pass_through() {
    use filmcraft_project::Param;
    let canvas = (160, 80);
    let layer = |x, path: &str, bound| {
        let mut leaf = new_shape_layer(0, Vec2::new(x, 40.), Vec2::new(30., 30.), vec![]);
        leaf.params.insert("fc_nested_path".into(), Param::new(ParamValue::Text(path.into())));
        for name in ["fc_nested_0", "fc_nested_1"] {
            leaf.params.insert(name.into(), Param::new(ParamValue::Float(50.)));
        }
        set(&mut leaf, "opacity", ParamValue::Float(80.));
        leaf.params.insert("fc_panel_preview".into(), Param::new(ParamValue::Bool(true)));
        if bound {
            leaf.params.insert("fc_motion_group".into(), Param::new(ParamValue::Bool(true)));
        }
        leaf
    };
    let mut lower = layer(40., "1/2", true);
    let mut upper = lower.clone();
    set(&mut lower, "fill_color", ParamValue::Color([1., 0., 0., 1.]));
    set(&mut upper, "fill_color", ParamValue::Color([0., 1., 0., 1.]));
    let preview = layer(120., "3/2", false);
    let effects = [lower, upper, preview.clone(), preview];
    let mut image = Image::new(160, 80);
    render_graphic_layers(&effects, Tick::ZERO, canvas, &Affine::IDENTITY, &mut image);
    // Uncovered part of the lower red sibling contributes 0.8 × 0.2 × 0.25.
    for (value, expected) in image.get(40, 40).into_iter().zip([0.04, 0.2, 0., 0.24]) {
        assert!((value - expected).abs() < 1e-5);
    }
    assert!((image.get(120, 40)[3] - 0.36).abs() < 1e-5);
}

fn ink_box(img: &Image) -> Option<[usize; 4]> {
    let mut b: Option<[usize; 4]> = None;
    for y in 0..img.h {
        for x in 0..img.w {
            if img.get(x, y)[3] > 0.5 {
                b = Some(match b {
                    Some(a) => [a[0].min(x), a[1].min(y), a[2].max(x), a[3].max(y)],
                    None => [x, y, x, y],
                });
            }
        }
    }
    b
}

#[test]
fn character_stroke_kind_colour_and_width_match_their_individual_references() {
    use filmcraft_project::graphic_design::{LayerExtra, StyleRun};
    for slot in ["stroke", "stroke2"] {
        let mut e = new_text_layer("HH", Vec2::new(30.0, 110.0), 70.0);
        set(&mut e, "tracking", ParamValue::Float(2000.0));
        set(&mut e, slot, ParamValue::Bool(true));
        set(&mut e, &format!("{slot}_color"), ParamValue::Color([1.0, 0.0, 0.0, 1.0]));
        set(&mut e, &format!("{slot}_width"), ParamValue::Float(2.0));
        let render = |e| {
            let mut image = Image::new(400, 200);
            render_graphic_layers(&[e], Tick::ZERO, (400, 200), &Affine::IDENTITY, &mut image);
            image
        };
        let outer = render(e.clone());
        let mut inner_layer = e.clone();
        set(&mut inner_layer, &format!("{slot}_type"), ParamValue::Choice(2));
        set(&mut inner_layer, &format!("{slot}_width"), ParamValue::Float(10.0));
        set(&mut inner_layer, &format!("{slot}_color"), ParamValue::Color([0.0, 0.0, 1.0, 1.0]));
        let inner = render(inner_layer);
        let (colour, width, kind) =
            if slot == "stroke" { ("strokeColor", "strokeWidth", "strokeType") } else { ("stroke2Color", "stroke2Width", "stroke2Type") };
        let style = serde_json::from_value(serde_json::json!({colour: [0.0, 0.0, 1.0, 1.0], width: 10.0, kind: 2})).unwrap();
        e.layer = Some(Box::new(LayerExtra { runs: vec![StyleRun { start: 0, end: 1, style }], ..Default::default() }));
        let mixed = render(e);
        for y in 0..mixed.h {
            for x in 0..mixed.w {
                let reference = if x < 150 { inner.get(x, y) } else { outer.get(x, y) };
                let actual = mixed.get(x, y);
                assert!(actual.iter().zip(reference).all(|(a, b)| (a - b).abs() < 1e-5), "{slot} at {x},{y}: {actual:?} vs {reference:?}");
            }
        }
    }
}

#[test]
fn per_character_stroke_width_and_enablement_render_independently() {
    use filmcraft_project::graphic_design::{LayerExtra, StyleRun};
    for slot in ["stroke", "stroke2"] {
        for kind in [0, 1, 2] {
            let mut e = new_text_layer("HH", Vec2::new(60.0, 100.0), 60.0);
            set(&mut e, "fill", ParamValue::Bool(false));
            set(&mut e, "tracking", ParamValue::Float(2000.0));
            set(&mut e, slot, ParamValue::Bool(true));
            set(&mut e, &format!("{slot}_width"), ParamValue::Float(2.0));
            set(&mut e, &format!("{slot}_type"), ParamValue::Choice(kind));
            let key = if slot == "stroke" { "strokeWidth" } else { "stroke2Width" };
            let style = serde_json::from_value(serde_json::json!({key: 40.0})).unwrap();
            e.layer = Some(Box::new(LayerExtra { runs: vec![StyleRun { start: 0, end: 1, style }], ..Default::default() }));
            let mut img = Image::new(400, 200);
            render_graphic_layers(&[e], Tick::ZERO, (400, 200), &Affine::IDENTITY, &mut img);
            let (mut left, mut right, mut min_x) = (0, 0, 400);
            for y in 0..img.h {
                for x in 0..img.w {
                    if img.get(x, y)[3] > 0.5 {
                        min_x = min_x.min(x);
                        if x < 170 { left += 1 } else { right += 1 }
                    }
                }
            }
            // An inner stroke saturates once it fills the glyph's narrow stems.
            let thicker = if kind == 2 { left > right * 6 / 5 } else { left > right * 3 / 2 };
            assert!(right > 50 && thicker, "{slot}, kind {kind}: selected {left}, inherited {right}");
            if kind == 0 {
                assert!(min_x <= 28, "a wide character stroke must not be clipped to the layer's narrow width: {min_x}");
            }
        }
        for enabled in [false, true] {
            let mut e = new_text_layer("HH", Vec2::new(30.0, 100.0), 60.0);
            set(&mut e, "fill", ParamValue::Bool(false));
            set(&mut e, "tracking", ParamValue::Float(2000.0));
            set(&mut e, slot, ParamValue::Bool(enabled));
            let style = serde_json::from_value(serde_json::json!({slot: !enabled})).unwrap();
            e.layer = Some(Box::new(LayerExtra { runs: vec![StyleRun { start: 0, end: 1, style }], ..Default::default() }));
            let mut img = Image::new(400, 200);
            render_graphic_layers(&[e], Tick::ZERO, (400, 200), &Affine::IDENTITY, &mut img);
            let visible = |start, end| (start..end).any(|x| (0..img.h).any(|y| img.get(x, y)[3] > 0.5));
            assert_eq!(visible(0, 140), !enabled, "{slot}: selected character's switch");
            assert_eq!(visible(140, 400), enabled, "{slot}: unselected character's switch");
        }
    }
}

#[test]
fn per_character_stroke_colours_render_independently() {
    use filmcraft_project::graphic_design::{LayerExtra, StyleRun};
    for slot in ["stroke", "stroke2"] {
        for kind in [0, 1, 2] {
            for filled in [false, true] {
                let mut e = new_text_layer("AAAA", Vec2::new(30.0, 110.0), 70.0);
                set(&mut e, "fill", ParamValue::Bool(filled));
                set(&mut e, slot, ParamValue::Bool(true));
                set(&mut e, &format!("{slot}_color"), ParamValue::Color([0.0, 0.0, 1.0, 1.0]));
                set(&mut e, &format!("{slot}_width"), ParamValue::Float(5.0));
                set(&mut e, &format!("{slot}_type"), ParamValue::Choice(kind));
                let key = if slot == "stroke" { "strokeColor" } else { "stroke2Color" };
                let style = serde_json::from_value(serde_json::json!({key: [1.0, 0.0, 0.0, 1.0]})).unwrap();
                e.layer = Some(Box::new(LayerExtra { runs: vec![StyleRun { start: 2, end: 4, style }], ..Default::default() }));
                let mut img = Image::new(300, 160);
                render_graphic_layers(&[e.clone()], Tick::ZERO, (300, 160), &Affine::IDENTITY, &mut img);
                let spec = eval_layer(&e, Tick::ZERO, (300, 160)).unwrap();
                let LayerContent::Text(t) = &spec.content else { panic!() };
                let split = 30.0 + text_layout(t).caret(2).0;
                let (mut red, mut blue) = (0, 0);
                for y in 0..img.h {
                    for x in 0..img.w {
                        let p = img.get(x, y);
                        if p[3] > 0.9 && p[1] < 0.05 {
                            if p[0] > 0.9 && p[2] < 0.05 {
                                red += 1;
                                assert!(x as f32 > split - 6.0, "red stays on the selected half");
                            } else if p[2] > 0.9 && p[0] < 0.05 {
                                blue += 1;
                                assert!((x as f32) < split + 6.0, "blue stays on the unselected half");
                            }
                        }
                    }
                }
                assert!(red > 50 && blue > 50, "{slot} kind={kind} filled={filled}: red={red}, blue={blue}");
            }
        }
    }
}

#[test]
fn per_character_fill_and_size() {
    use filmcraft_project::graphic_design::{CharStyle, LayerExtra, StyleRun};
    let mut e = new_text_layer("AAAA", Vec2::new(20.0, 100.0), 60.0);
    set(&mut e, "fill_color", ParamValue::Color([1.0, 1.0, 1.0, 1.0]));
    let red = CharStyle { fill: Some([1.0, 0.0, 0.0, 1.0]), ..Default::default() };
    e.layer = Some(Box::new(LayerExtra { runs: vec![StyleRun { start: 2, end: 4, style: red }], ..Default::default() }));
    let mut img = Image::new(400, 200);
    render_graphic_layers(&[e.clone()], Tick::ZERO, (400, 200), &Affine::IDENTITY, &mut img);
    let l = text_layout(match &eval_layer(&e, Tick::ZERO, (400, 200)).unwrap().content {
        LayerContent::Text(t) => t,
        _ => unreachable!(),
    });
    let split = 20.0 + l.caret(2).0;
    let (mut white, mut red_px) = (0, 0);
    for y in 0..200 {
        for x in 0..400 {
            let p = img.get(x, y);
            if p[3] > 0.9 {
                if p[1] > 0.9 {
                    white += 1;
                    assert!((x as f32) < split + 1.0, "white only in the first half at {x}");
                } else if p[0] > 0.9 && p[1] < 0.05 {
                    red_px += 1;
                    assert!((x as f32) > split - 1.0, "red only in the second half at {x}");
                }
            }
        }
    }
    assert!(white > 200 && red_px > 200, "{white} {red_px}");
    // a bigger run is taller and sits on the same baseline
    let big = CharStyle { size: Some(120.0), ..Default::default() };
    e.layer = Some(Box::new(LayerExtra { runs: vec![StyleRun { start: 3, end: 4, style: big }], ..Default::default() }));
    let mut img2 = Image::new(400, 200);
    render_graphic_layers(&[e], Tick::ZERO, (400, 200), &Affine::IDENTITY, &mut img2);
    let (b1, b2) = (ink_box(&img).unwrap(), ink_box(&img2).unwrap());
    assert!(b2[1] + 30 < b1[1], "the big letter rises higher: {b1:?} {b2:?}");
    assert!(b2[3].abs_diff(b1[3]) <= 1, "same baseline: {b1:?} {b2:?}");
}

#[test]
fn pinned_box_follows_text_growth() {
    use filmcraft_project::graphic_design::{LayerExtra, Pin, PinTarget};
    let mut t = new_text_layer("Hi", Vec2::new(50.0, 100.0), 40.0);
    t.layer = Some(Box::new(LayerExtra { uid: 1, ..Default::default() }));
    let mut bx = new_shape_layer(0, Vec2::new(60.0, 90.0), Vec2::new(40.0, 40.0), vec![]);
    let tb = layer_bounds(&eval_layer(&t, Tick::ZERO, (400, 300)).unwrap());
    let padded = [tb[0] - 10.0, tb[1] - 10.0, tb[2] + 10.0, tb[3] + 10.0];
    let pin = Pin::new(PinTarget::Layer(1), [true; 4], padded, tb);
    bx.layer = Some(Box::new(LayerExtra { uid: 2, pin: Some(pin), ..Default::default() }));
    for text in ["Hi", "Hello there, world"] {
        set(&mut t, "text", ParamValue::Text(text.into()));
        let specs = graphic_specs(&[bx.clone(), t.clone()], Tick::ZERO, (400, 300));
        let (b, tt) = (layer_bounds(&specs[0]), layer_bounds(&specs[1]));
        for k in 0..4 {
            let want = tt[k] + if k < 2 { -10.0 } else { 10.0 };
            assert!((b[k] - want).abs() < 1e-3, "{text}: edge {k}: {b:?} vs {tt:?}");
        }
    }
}

#[test]
fn roll_moves_the_whole_graphic() {
    use filmcraft_project::graphic_design::{GraphicMeta, Roll, RollMode};
    let e = new_shape_layer(0, Vec2::new(200.0, 150.0), Vec2::new(100.0, 100.0), vec![]);
    let mut item = graphic_item(vec![e]);
    item.graphic = Some(Box::new(GraphicMeta {
        roll: Roll { mode: RollMode::Roll, start_off_screen: true, end_off_screen: true, ..Default::default() },
        ..Default::default()
    }));
    let at = |item: &TrackItem, s: f64| {
        let sp = item_layer_specs(item, Tick::from_seconds_f64(s), (400, 300));
        layer_bounds(&sp[0].1)
    };
    // the box (y 100..200) starts with its top at the frame bottom and ends above the frame
    assert!((at(&item, 0.0)[1] - 300.0).abs() < 1e-6);
    assert!(at(&item, 5.0)[3].abs() < 1e-6);
    // half way: offset (200 + (-200)) / 2 = 0 → back where it was laid out
    assert!((at(&item, 2.5)[1] - 100.0).abs() < 1e-6, "{:?}", at(&item, 2.5));
    let mut img = Image::new(400, 300);
    render_graphic(&item, Tick::from_seconds_f64(2.5), (400, 300), &Affine::IDENTITY, &mut img);
    assert!(img.get(200, 150)[3] > 0.9, "centre at mid-roll");
    let mut img0 = Image::new(400, 300);
    render_graphic(&item, Tick::ZERO, (400, 300), &Affine::IDENTITY, &mut img0);
    assert!(ink_box(&img0).is_none(), "off screen at the start");
}

#[test]
fn text_layer_renders_white_text_at_position() {
    let e = new_text_layer("HELLO", Vec2::new(100.0, 150.0), 60.0);
    let mut img = Image::new(400, 200);
    render_graphic_layers(&[e], Tick::ZERO, (400, 200), &Affine::IDENTITY, &mut img);
    let ink: Vec<(usize, usize)> = (0..200).flat_map(|y| (0..400).map(move |x| (x, y))).filter(|&(x, y)| img.get(x, y)[3] > 0.5).collect();
    assert!(ink.len() > 500);
    let minx = ink.iter().map(|p| p.0).min().unwrap();
    let maxy = ink.iter().map(|p| p.1).max().unwrap();
    assert!((98..=106).contains(&minx), "starts at the position: {minx}");
    assert!((145..=152).contains(&maxy), "sits on the baseline: {maxy}");
    assert!(img.get(ink[0].0, ink[0].1)[0] > 0.4, "white");
}

#[test]
fn shape_appearance_layers() {
    let mut e = new_shape_layer(0, Vec2::new(100.0, 100.0), Vec2::new(80.0, 40.0), vec![]);
    set(&mut e, "fill_color", ParamValue::Color([0.0, 0.0, 1.0, 1.0]));
    set(&mut e, "stroke", ParamValue::Bool(true));
    set(&mut e, "stroke_width", ParamValue::Float(6.0));
    set(&mut e, "stroke_color", ParamValue::Color([1.0, 0.0, 0.0, 1.0]));
    set(&mut e, "shadow", ParamValue::Bool(true));
    set(&mut e, "shadow_distance", ParamValue::Float(20.0));
    set(&mut e, "shadow_blur", ParamValue::Float(0.0));
    let mut img = Image::new(200, 200);
    render_graphic_layers(&[e], Tick::ZERO, (200, 200), &Affine::IDENTITY, &mut img);
    let p = img.get(100, 100);
    assert!(p[2] > 0.9 && p[0] < 0.05, "blue fill {p:?}");
    let s = img.get(100, 78);
    assert!(s[0] > 0.9 && s[2] < 0.05, "red outer stroke above the box {s:?}");
    // shadow: below-right of the box, outside the stroke
    let sh = img.get(150, 135);
    assert!(sh[3] > 0.5 && sh[0] < 0.05 && sh[2] < 0.05, "black shadow {sh:?}");
    assert_eq!(img.get(20, 20)[3], 0.0);
}

#[test]
fn linear_gradient_runs_left_to_right_on_a_shape_and_on_text() {
    let mut shape = new_shape_layer(0, Vec2::new(100.0, 100.0), Vec2::new(80.0, 40.0), vec![]);
    set(&mut shape, "fill_kind", ParamValue::Choice(1));
    set(&mut shape, "gradient_start", ParamValue::Color([1.0, 0.0, 0.0, 1.0]));
    set(&mut shape, "gradient_end", ParamValue::Color([0.0, 0.0, 1.0, 1.0]));
    set(&mut shape, "gradient_angle", ParamValue::Float(0.0));
    let mut img = Image::new(200, 200);
    render_graphic_layers(&[shape], Tick::ZERO, (200, 200), &Affine::IDENTITY, &mut img);
    let left = img.get(70, 100);
    let right = img.get(130, 100);
    assert!(left[3] > 0.9 && left[0] > left[2], "redder on the left {left:?}");
    assert!(right[3] > 0.9 && right[2] > right[0], "bluer on the right {right:?}");

    let mut text = new_text_layer("HHHHHHHH", Vec2::new(16.0, 90.0), 64.0);
    set(&mut text, "fill_kind", ParamValue::Choice(1));
    set(&mut text, "gradient_start", ParamValue::Color([1.0, 0.0, 0.0, 1.0]));
    set(&mut text, "gradient_end", ParamValue::Color([0.0, 0.0, 1.0, 1.0]));
    let mut img = Image::new(500, 180);
    render_graphic_layers(&[text], Tick::ZERO, (500, 180), &Affine::IDENTITY, &mut img);
    let ink: Vec<(usize, usize)> = (0..img.h).flat_map(|y| (0..img.w).map(move |x| (x, y))).filter(|&(x, y)| img.get(x, y)[3] > 0.8).collect();
    let minx = ink.iter().map(|p| p.0).min().unwrap();
    let maxx = ink.iter().map(|p| p.0).max().unwrap();
    let span = (maxx - minx).max(1);
    let (mut ln, mut rn, mut ls, mut rs) = (0.0_f32, 0.0, 0.0, 0.0);
    for &(x, y) in &ink {
        let p = img.get(x, y)[0];
        if x < minx + span / 3 {
            ls += p;
            ln += 1.0;
        } else if x > maxx - span / 3 {
            rs += p;
            rn += 1.0;
        }
    }
    assert!(ln > 30.0 && rn > 30.0, "ink on both ends of the title: {ln} {rn} x {minx}..{maxx}");
    assert!(ls / ln > rs / rn + 0.15, "text ramps from red to blue: {} {}", ls / ln, rs / rn);
}

#[test]
fn linear_gradient_blends_in_linear_light_and_turns_with_the_layer() {
    let mut shape = new_shape_layer(0, Vec2::new(100.0, 100.0), Vec2::new(80.0, 40.0), vec![]);
    set(&mut shape, "fill_kind", ParamValue::Choice(1));
    set(&mut shape, "gradient_start", ParamValue::Color([0.0, 0.0, 0.0, 1.0]));
    set(&mut shape, "gradient_end", ParamValue::Color([1.0, 1.0, 1.0, 1.0]));
    let mut img = Image::new(200, 200);
    render_graphic_layers(&[shape.clone()], Tick::ZERO, (200, 200), &Affine::IDENTITY, &mut img);
    let mid = img.get(100, 100)[0];
    // Linear-light midpoint is ~0.5. An sRGB midpoint converted to linear is ~0.21.
    assert!(mid > 0.4 && mid < 0.6, "centre of black→white is linear 0.5, got {mid}");
    assert!(img.get(70, 100)[0] < mid && mid < img.get(130, 100)[0]);

    set(&mut shape, "gradient_start", ParamValue::Color([1.0, 0.0, 0.0, 1.0]));
    set(&mut shape, "gradient_end", ParamValue::Color([0.0, 0.0, 1.0, 1.0]));
    set(&mut shape, "rotation", ParamValue::Float(90.0));
    let mut turned = Image::new(200, 200);
    render_graphic_layers(&[shape], Tick::ZERO, (200, 200), &Affine::IDENTITY, &mut turned);
    let top = turned.get(100, 70);
    let bot = turned.get(100, 130);
    assert!(top[3] > 0.9 && bot[3] > 0.9, "the rotated ramp is inside the shape: {top:?} {bot:?}");
    assert!(top[0] > top[2], "clockwise 90° carries the start colour to the top {top:?}");
    assert!(bot[2] > bot[0], "and the end colour to the bottom {bot:?}");
}

#[test]
fn radial_gradient_uses_source_coordinates() {
    let mut shape = new_shape_layer(0, Vec2::new(100.0, 100.0), Vec2::new(80.0, 40.0), vec![]);
    set(&mut shape, "fill_kind", ParamValue::Choice(1));
    set(&mut shape, "gradient_start", ParamValue::Color([0., 0., 0., 1.]));
    set(&mut shape, "gradient_end", ParamValue::Color([1.; 4]));
    shape.params.insert("fc_gradient_center".into(), filmcraft_project::Param::new(ParamValue::Vec2(Vec2::new(20.5, 20.5))));
    shape.params.insert("fc_gradient_radius".into(), filmcraft_project::Param::new(ParamValue::Float(15.)));
    let mut img = Image::new(200, 200);
    render_graphic_layers(std::slice::from_ref(&shape), Tick::ZERO, (200, 200), &Affine::IDENTITY, &mut img);
    shape.params.insert("fc_encoded_gradient".into(), filmcraft_project::Param::new(ParamValue::Bool(true)));
    let mut encoded = Image::new(200, 200);
    render_graphic_layers(&[shape], Tick::ZERO, (200, 200), &Affine::IDENTITY, &mut encoded);
    assert!((encoded.get(88, 100)[0] - premul_linear([8. / 15., 0., 0., 1.])[0]).abs() < 0.001);
    assert!(img.get(80, 100)[0] < 0.01);
    assert!(img.get(95, 100)[0] > 0.99);
    assert_eq!(img.get(88, 100), img.get(80, 108));
}

#[test]
fn gradient_position_slides_the_ramp_without_moving_the_shape() {
    let mut shape = new_shape_layer(0, Vec2::new(100.0, 100.0), Vec2::new(80.0, 40.0), vec![]);
    set(&mut shape, "fill_kind", ParamValue::Choice(1));
    set(&mut shape, "gradient_start", ParamValue::Color([0.0, 0.0, 0.0, 1.0]));
    set(&mut shape, "gradient_end", ParamValue::Color([1.0, 1.0, 1.0, 1.0]));
    let render = |shape: &EffectInstance| {
        let mut img = Image::new(200, 200);
        render_graphic_layers(std::slice::from_ref(shape), Tick::ZERO, (200, 200), &Affine::IDENTITY, &mut img);
        img
    };
    let default = render(&shape);
    shape.params.remove("gradient_offset");
    assert_eq!(render(&shape).px, default.px, "older projects keep their centered gradient");
    shape.params.insert("gradient_offset".into(), filmcraft_project::Param::new(ParamValue::Float(25.0)));
    let shifted = render(&shape);
    assert!(shifted.get(100, 100)[0] < default.get(100, 100)[0]);
    assert!((shifted.get(120, 100)[0] - default.get(100, 100)[0]).abs() < 0.01, "the gradient midpoint moves by a quarter of its span");
    let (shifted_pixels, _) = shifted.px.as_chunks::<4>();
    let (default_pixels, _) = default.px.as_chunks::<4>();
    assert!(shifted_pixels.iter().zip(default_pixels).all(|(moved, original)| moved[3] == original[3]), "the shape stays in place");
}

#[test]
fn linear_gradient_keeps_a_per_character_fill_solid() {
    use filmcraft_project::graphic_design::{CharStyle, LayerExtra, StyleRun};
    let mut e = new_text_layer("AAAA", Vec2::new(20.0, 100.0), 60.0);
    set(&mut e, "fill_kind", ParamValue::Choice(1));
    set(&mut e, "gradient_start", ParamValue::Color([0.0, 1.0, 0.0, 1.0]));
    set(&mut e, "gradient_end", ParamValue::Color([0.0, 0.0, 1.0, 1.0]));
    let red = CharStyle { fill: Some([1.0, 0.0, 0.0, 1.0]), ..Default::default() };
    e.layer = Some(Box::new(LayerExtra { runs: vec![StyleRun { start: 2, end: 4, style: red }], ..Default::default() }));
    let mut img = Image::new(400, 200);
    render_graphic_layers(&[e.clone()], Tick::ZERO, (400, 200), &Affine::IDENTITY, &mut img);
    let l = text_layout(match &eval_layer(&e, Tick::ZERO, (400, 200)).unwrap().content {
        LayerContent::Text(t) => t,
        _ => unreachable!(),
    });
    let split = 20.0 + l.caret(2).0;
    let (mut green, mut red_px) = (0, 0);
    for y in 0..200 {
        for x in 0..400 {
            let p = img.get(x, y);
            if p[3] < 0.8 {
                continue;
            }
            if (x as f32) < split - 1.0 && p[1] > p[0] && p[1] > p[2] {
                green += 1;
            } else if (x as f32) > split + 1.0 && p[0] > 0.9 && p[1] < 0.05 {
                red_px += 1;
            }
        }
    }
    assert!(green > 80 && red_px > 80, "gradient on the plain letters, solid red on the styled ones: {green} {red_px}");
}

#[test]
fn inner_and_centre_strokes() {
    for (kind, inside, outside) in [(2u32, true, false), (1, true, true)] {
        let mut e = new_shape_layer(2, Vec2::new(100.0, 100.0), Vec2::new(120.0, 120.0), vec![]);
        set(&mut e, "sides", ParamValue::Float(4.0));
        set(&mut e, "stroke", ParamValue::Bool(true));
        set(&mut e, "stroke_width", ParamValue::Float(6.0));
        set(&mut e, "stroke_type", ParamValue::Choice(kind));
        set(&mut e, "stroke_color", ParamValue::Color([0.0, 1.0, 0.0, 1.0]));
        let mut img = Image::new(200, 200);
        render_graphic_layers(&[e], Tick::ZERO, (200, 200), &Affine::IDENTITY, &mut img);
        // diamond: top vertex at y = 40; probe straight below/above the right vertex (160, 100)
        let green = |x: usize| {
            let p = img.get(x, 100);
            p[1] > 0.9 && p[0] < 0.1
        };
        assert_eq!(green(157), inside, "kind {kind} inside");
        assert_eq!(green(161), outside, "kind {kind} outside");
        assert!(!green(120), "fill in the middle");
    }
}

#[test]
fn outer_stroke_without_fill_leaves_the_inside_empty() {
    let mut e = new_shape_layer(0, Vec2::new(100.0, 100.0), Vec2::new(100.0, 100.0), vec![]);
    set(&mut e, "fill", ParamValue::Bool(false));
    set(&mut e, "stroke", ParamValue::Bool(true));
    set(&mut e, "stroke_width", ParamValue::Float(6.0));
    set(&mut e, "stroke_type", ParamValue::Choice(0));
    set(&mut e, "stroke_color", ParamValue::Color([0.0, 1.0, 0.0, 1.0]));
    let mut img = Image::new(200, 200);
    render_graphic_layers(&[e], Tick::ZERO, (200, 200), &Affine::IDENTITY, &mut img);
    // rectangle spans 50..150: the ring is 150..156, everything left of the edge stays clear
    let p = img.get(153, 100);
    assert!(p[1] > 0.9 && p[0] < 0.1 && p[3] > 0.9, "ring is stroke-coloured: {p:?}");
    for x in [100, 140, 148] {
        assert_eq!(img.get(x, 100)[3], 0.0, "inside at x = {x}");
    }
}

#[test]
fn rotation_scale_and_opacity() {
    let mut e = new_shape_layer(0, Vec2::new(100.0, 100.0), Vec2::new(100.0, 10.0), vec![]);
    set(&mut e, "rotation", ParamValue::Float(90.0));
    set(&mut e, "opacity", ParamValue::Float(50.0));
    let mut img = Image::new(200, 200);
    render_graphic_layers(&[e.clone()], Tick::ZERO, (200, 200), &Affine::IDENTITY, &mut img);
    assert!((img.get(100, 60)[3] - 0.5).abs() < 0.02, "vertical after 90°");
    assert_eq!(img.get(60, 100)[3], 0.0);
    // a 2× output transform (e.g. Motion scale) draws vectors crisply at the larger size
    let mut big = Image::new(400, 400);
    render_graphic_layers(&[e], Tick::ZERO, (200, 200), &Affine::scale(2.0, 2.0), &mut big);
    assert!((big.get(200, 110)[3] - 0.5).abs() < 0.02);
    let q = layer_quad(&eval_layer(&find_effect("graphic_shape").unwrap().instance(), Tick::ZERO, (200, 200)).unwrap());
    assert!((q[0].x - (100.0 - 200.0)).abs() < 1e-6 && (q[2].y - (100.0 + 100.0)).abs() < 1e-6);
}

#[test]
fn tight_image_matches_full_render() {
    let a = new_text_layer("Tight", Vec2::new(50.0, 80.0), 40.0);
    let b = new_shape_layer(1, Vec2::new(150.0, 120.0), Vec2::new(60.0, 60.0), vec![]);
    let fx = vec![b, a];
    let mut full = Image::new(220, 160);
    let item = graphic_item(fx);
    render_graphic(&item, Tick::ZERO, (220, 160), &Affine::IDENTITY, &mut full);
    let (tight, x, y) = render_graphic_tight(&item, Tick::ZERO, (220, 160), &Affine::IDENTITY, 220, 160).unwrap();
    assert!(tight.w < 220 && tight.h < 160);
    for yy in 0..tight.h {
        for xx in 0..tight.w {
            let (p, q) = (tight.get(xx, yy), full.get(xx + x as usize, yy + y as usize));
            assert!((p[3] - q[3]).abs() < 1e-5);
        }
    }
}

/// #3361: Responsive Design – Time remaps the keyframes of the graphic's *layers* only. The clip's
/// own effects and masks (Opacity, Motion, ...) are read at plain media time, like on any clip,
/// so trimming a graphic with an outro moves a layer's outro animation with the clip end but not a
/// keyframe on the clip's own effect. Documented in docs/graphics.md.
#[test]
fn responsive_time_remaps_layer_keyframes_not_the_clips_own_effects() {
    use filmcraft_project::graphic_design::GraphicMeta;
    let sec = Tick::from_seconds_f64;
    let mut layer = new_shape_layer(0, Vec2::new(200.0, 150.0), Vec2::new(100.0, 100.0), vec![]);
    // layer opacity fades 100 → 0 over the designed outro (4 s .. 5 s)
    let p = layer.params.get_mut("opacity").expect("opacity");
    p.put_keyframe(sec(4.0), ParamValue::Float(100.0));
    p.put_keyframe(sec(5.0), ParamValue::Float(0.0));
    let mut item = graphic_item(vec![layer]);
    // the same fade on the clip's own (intrinsic) Opacity effect, at media times
    let own = item.effect_mut("opacity").expect("intrinsic opacity");
    let p = own.params.get_mut("opacity").expect("opacity");
    p.put_keyframe(sec(4.0), ParamValue::Float(100.0));
    p.put_keyframe(sec(5.0), ParamValue::Float(0.0));
    // designed 5 s with a 1 s outro, then trimmed to 3 s
    item.graphic = Some(Box::new(GraphicMeta { outro: sec(1.0), design_duration: sec(5.0), ..Default::default() }));
    item.duration = sec(3.0);
    // half way through the trimmed clip's outro (clip time 2.5 s of 3 s)
    let mt = sec(2.5);
    let (t, _, _) = graphic_time(&item, mt);
    assert_eq!(t, sec(4.5), "the layer reads its keyframes half way through the designed outro");
    let layer_opacity = item_layer_specs(&item, mt, (400, 300))[0].1.transform.opacity;
    assert!((layer_opacity - 0.5).abs() < 1e-4, "layer fade is half done: {layer_opacity}");
    // the clip's own Opacity is read at media time: 2.5 s is before its keyframes, so still 100 %
    assert_eq!(crate::opacity_blend(&item, item.effect_time_at(mt)).0, 1.0);
    // a head trim advances source_in; the clip's keyframes stay at their media times (4.5 s: half)
    item.source_in = sec(2.0);
    let own_at = |item: &TrackItem, clip_t: f64| crate::opacity_blend(item, item.effect_time_at(sec(clip_t))).0;
    assert!((own_at(&item, 2.5) - 0.5).abs() < 1e-4, "media 4.5 s: {}", own_at(&item, 2.5));
    assert!((own_at(&item, 0.0) - 1.0).abs() < 1e-4, "media 2 s: {}", own_at(&item, 0.0));
}

#[test]
fn style_runs_that_own_no_glyph_cost_no_colour_group() {
    use filmcraft_project::graphic_design::{CharStyle, LayerExtra, StyleRun};
    let mut e = new_text_layer("A", Vec2::new(20.0, 100.0), 60.0);
    set(&mut e, "fill_color", ParamValue::Color([1.0, 1.0, 1.0, 1.0]));
    // 3000 runs over the one character, each with its own fill: only the last one wins it, and
    // the rest own nothing, so they must not each cost a full-size mask and pass
    let runs: Vec<StyleRun> =
        (0..3000).map(|i| StyleRun { start: 0, end: 1, style: CharStyle { fill: Some([1.0, i as f32 / 3000.0, 0.0, 1.0]), ..Default::default() } }).collect();
    e.layer = Some(Box::new(LayerExtra { runs, ..Default::default() }));
    let mut img = Image::new(2000, 1000);
    let t = std::time::Instant::now();
    render_graphic_layers(&[e], Tick::ZERO, (2000, 1000), &Affine::IDENTITY, &mut img);
    assert!(t.elapsed() < std::time::Duration::from_secs(15), "{:?}", t.elapsed());
    assert!(ink_box(&img).is_some(), "the letter is still drawn");
}

#[test]
fn group_point_moves_both_titles_in_canvas_units_without_moving_the_plate() {
    use filmcraft_project::Param;
    let mut title = new_text_layer("A", Vec2::new(20., 40.), 18.);
    let subtitle = new_text_layer("B", Vec2::new(60., 80.), 18.);
    let plate = new_shape_layer(0, Vec2::new(70., 60.), Vec2::new(50., 20.), vec![]);
    for (key, point) in
        [("fc_text_group_position", Vec2::new(130., 130.)), ("fc_text_group_origin", Vec2::new(90., 150.)), ("fc_text_group_canvas", Vec2::new(800., 600.))]
    {
        title.params.insert(key.into(), Param::new(ParamValue::Vec2(point)));
    }
    let mut outline = new_shape_layer(0, Vec2::new(80., 50.), Vec2::new(90., 50.), vec![]);
    outline.params.insert("fc_text_group_decoration".into(), Param::new(ParamValue::Bool(true)));
    let item = graphic_item(vec![title, subtitle, plate, outline]);
    let at = Tick::ZERO;
    let canvas = (400, 300);
    let preview = graphic_specs(&item.effects, at, canvas);
    let placed = item_layer_specs(&item, at, canvas);
    for (i, pos) in [Vec2::new(40., 30.), Vec2::new(80., 70.), Vec2::new(70., 60.), Vec2::new(100., 40.)].into_iter().enumerate() {
        assert_eq!(preview[i].transform.position, pos);
        assert_eq!(placed[i].1.transform.position, pos);
    }
}

fn masked_shape(value: serde_json::Value) -> EffectInstance {
    let mut layer = new_shape_layer(0, Vec2::new(80., 60.), Vec2::new(100., 80.), vec![]);
    set(&mut layer, "fill_color", ParamValue::Color([1., 0., 0., 1.]));
    layer.params.insert("fc_native_mask".into(), filmcraft_project::Param::new(ParamValue::Text(value.to_string())));
    layer
}

fn mask_rect(left: i32, right: i32) -> [[i32; 6]; 4] {
    [[left, -40, 0, 0, 0, 0], [right, -40, 0, 0, 0, 0], [right, 40, 0, 0, 0, 0], [left, 40, 0, 0, 0, 0]]
}

#[test]
fn outline_alpha_multiplies_layer_opacity_without_clipping_the_subtract_mask() {
    let mut layer = masked_shape(serde_json::json!([
        {"mode":"add","keys":[{"tick":0,"opacity":0.5,"vertices":mask_rect(-30,30)},{"tick":100,"opacity":1.0,"vertices":mask_rect(-30,30)}]},
        {"mode":"subtract","keys":[{"tick":0,"vertices":mask_rect(-10,10)}]}
    ]));
    set(&mut layer, "opacity", ParamValue::Float(50.));
    layer.params.insert("fc_vector_outline".into(), filmcraft_project::Param::new(ParamValue::Bool(true)));
    for (tick, expected) in [(0, 0.25), (50, 0.375), (100, 0.5)] {
        let mut img = Image::new(160, 120);
        render_graphic_layers(std::slice::from_ref(&layer), Tick(tick), (160, 120), &Affine::IDENTITY, &mut img);
        assert_eq!(img.get(60, 60)[3], expected);
        assert_eq!(img.get(80, 60)[3], 0.);
    }
}

#[test]
fn vector_outline_keeps_a_separate_animated_subtract_mask() {
    let mut layer = masked_shape(serde_json::json!([
        {"mode":"add","keys":[{"tick":0,"vertices":mask_rect(-30,30)}]},
        {"mode":"subtract","keys":[{"tick":0,"vertices":mask_rect(-10,10)},{"tick":100,"vertices":mask_rect(10,30)}]}
    ]));
    layer.params.insert("fc_vector_outline".into(), filmcraft_project::Param::new(ParamValue::Bool(true)));
    let sample = |t| {
        let mut img = Image::new(160, 120);
        render_graphic_layers(std::slice::from_ref(&layer), Tick(t), (160, 120), &Affine::IDENTITY, &mut img);
        [40, 60, 80, 100, 120].map(|x| img.get(x, 60)[3])
    };
    assert_eq!(sample(0), [0., 1., 0., 1., 0.]);
    assert_eq!(sample(100), [0., 1., 1., 0., 0.]);
}

#[test]
fn vector_ramp_stays_in_layer_space_as_the_path_moves() {
    use serde_json::json;
    let mut l = masked_shape(json!([{"mode":"add","keys":[{"tick":0,"vertices":mask_rect(-30,30)},{"tick":100,"vertices":mask_rect(-10,40)}]}]));
    let stops = json!([[0, [1, 0, 0, 1]], [0.5, [0, 1, 0, 1]], [1, [0, 0, 1, 1]]]);
    for (k, v) in [
        ("fc_vector_outline", ParamValue::Bool(true)),
        ("fc_path_preview", ParamValue::Bool(true)),
        ("fc_path_stops", ParamValue::Text(stops.to_string())),
        ("fc_path_from", ParamValue::Vec2(Vec2::new(-19.5, 0.5))),
        ("fc_path_to", ParamValue::Vec2(Vec2::new(20.5, 0.5))),
        ("fc_path_radial", ParamValue::Bool(false)),
        ("fc_path_opacity", ParamValue::Float(50.)),
        ("fill_color", ParamValue::Color([0.; 4])),
        ("fill_kind", ParamValue::Choice(1)),
        ("gradient_start", ParamValue::Color([1., 0., 0., 1.])),
        ("gradient_end", ParamValue::Color([0., 0., 1., 1.])),
    ] {
        l.params.insert(k.into(), filmcraft_project::Param::new(v));
    }
    let render = |l: &EffectInstance, t| {
        let mut img = Image::new(160, 120);
        render_graphic_layers(std::slice::from_ref(l), Tick(t), (160, 120), &Affine::IDENTITY, &mut img);
        img
    };
    let a = render(&l, 0);
    assert!(a.get(60, 60)[0] > 0.49 && a.get(80, 60)[1] > 0.49 && a.get(100, 60)[2] > 0.49);
    assert!((a.get(70, 60)[0] - 0.107).abs() < 0.001);
    assert_eq!(a.get(80, 60), render(&l, 100).get(80, 60));
    assert_eq!(render(&l, 100).get(60, 60)[3], 0.);
    set(&mut l, "gradient_start", ParamValue::Color([1.; 4]));
    assert!(render(&l, 0).get(60, 60)[1] > 0.49);
    set(&mut l, "fc_path_radial", ParamValue::Bool(true));
    assert!(render(&l, 0).get(60, 80)[1] > 0.49);
    set(&mut l, "fc_path_stops", ParamValue::Text("[]".into()));
    assert_eq!(render(&l, 0).get(80, 60)[3], 0.);
    set(&mut l, "fc_path_stops", ParamValue::Text(stops.to_string()));
    set(&mut l, "fc_path_preview", ParamValue::Bool(false));
    assert_eq!(render(&l, 0).get(80, 60)[3], 0.);
}

#[test]
fn moving_an_alpha_stop_preserves_rgb_positions_and_clamps_outer_spans() {
    let mut l = masked_shape(serde_json::json!([{"mode":"add","keys":[{"tick":0,"vertices":mask_rect(-30,30)}]}]));
    for (name, value) in [
        ("fc_path_stops", ParamValue::Text("[[0,[1,0,0,1]],[0.5,[0,0,0,0]],[1,[0,0,1,1]]]".into())),
        ("fc_path_from", ParamValue::Vec2(Vec2::new(-19.5, 0.5))),
        ("fc_path_to", ParamValue::Vec2(Vec2::new(20.5, 0.5))),
        ("fc_path_opacity", ParamValue::Float(100.)),
        ("fc_path_color_1", ParamValue::Color([0., 1., 0., 0.])),
        ("gradient_start", ParamValue::Color([1., 0., 0., 1.])),
        ("gradient_end", ParamValue::Color([0., 0., 1., 1.])),
        ("fill_kind", ParamValue::Choice(1)),
    ] {
        l.params.insert(name.into(), filmcraft_project::Param::new(value));
    }
    let render = |layer: &EffectInstance| {
        let mut img = Image::new(160, 120);
        render_graphic_layers(std::slice::from_ref(layer), Tick(0), (160, 120), &Affine::IDENTITY, &mut img);
        img
    };
    assert_eq!(render(&l).get(80, 60)[3], 0.);
    l.params.insert("fc_path_alpha_pos_1".into(), filmcraft_project::Param::new(ParamValue::Float(25.)));
    let a = render(&l);
    assert_eq!(a.get(70, 60)[3], 0.);
    let pixel = a.get(80, 60);
    assert!((pixel[3] - 1. / 3.).abs() < 0.001 && (pixel[1] - pixel[3]).abs() < 0.001);
    assert_eq!(a.get(55, 60)[3], 1.);
    assert_eq!(a.get(105, 60)[3], 1.);

    // Three RGB stops and two independent opacity stops.
    for (key, value) in [("fc_path_alpha_pos_0", 0.), ("fc_path_alpha_pos_1", 100.), ("fc_path_alpha_value_0", 100.), ("fc_path_alpha_value_1", 0.)] {
        l.params.insert(key.into(), filmcraft_project::Param::new(ParamValue::Float(value)));
    }
    let p = render(&l).get(80, 60);
    assert!((p[3] - 0.5).abs() < 0.001 && (p[1] - p[3]).abs() < 0.001);
}

#[test]
fn closed_shape_path_strokes_the_contour_instead_of_its_carrier() {
    let mut layer = masked_shape(serde_json::json!([{"mode":"add","keys":[{"tick":0,"vertices":mask_rect(-20,20)}]}]));
    set(&mut layer, "stroke", ParamValue::Bool(true));
    set(&mut layer, "stroke_width", ParamValue::Float(6.));
    set(&mut layer, "stroke_type", ParamValue::Choice(1));
    set(&mut layer, "stroke_color", ParamValue::Color([0., 1., 0., 1.]));
    layer.params.insert("fc_vector_outline".into(), filmcraft_project::Param::new(ParamValue::Bool(true)));
    let mut img = Image::new(160, 120);
    render_graphic_layers(&[layer], Tick::ZERO, (160, 120), &Affine::IDENTITY, &mut img);
    assert!(img.get(60, 60)[1] > 0.9);
    assert!(img.get(80, 60)[0] > 0.9);
    assert_eq!(img.get(30, 60)[3], 0.);
}

#[test]
fn adjacent_hold_reuse_checks_mask_and_layer_animation() {
    let layer = masked_shape(serde_json::json!([{"mode":"add","keys":[{"tick":0,"vertices":mask_rect(-40,-20)},{"tick":100,"vertices":mask_rect(20,40)}]}]));
    let mut item = graphic_item(vec![layer]);
    let same = |item: &TrackItem, a, b| unchanged_package_frame(item, Tick(a), Tick(b), (160, 120));
    assert!(!same(&item, 0, 100));
    assert!(same(&item, 100, 200));
    let p = item.effects.last_mut().unwrap().params.get_mut("fill_color").unwrap();
    p.put_keyframe(Tick(100), ParamValue::Color([1., 0., 0., 1.]));
    p.put_keyframe(Tick(200), ParamValue::Color([0., 1., 0., 1.]));
    assert!(!same(&item, 100, 200));
}

#[test]
fn native_mask_animates_on_cpu_and_gpu_plans_without_stale_frames() {
    use filmcraft_frame::PixelData;
    use serde_json::json;
    let layer = masked_shape(json!([{"mode":"add","keys":[{"tick":0,"vertices":mask_rect(-40,-20)},{"tick":100,"vertices":mask_rect(20,40),"opacity":0.5}]}]));
    let mut unmasked = layer.clone();
    unmasked.params.remove("fc_native_mask");
    let canvas = (160, 120);
    let item = graphic_item(vec![layer]);
    let mut plain = Image::new(160, 120);
    render_graphic_layers(&[unmasked], Tick::ZERO, canvas, &Affine::IDENTITY, &mut plain);
    assert!(plain.get(80, 60)[3] > 0.99);
    for (time, x, opacity) in [(0, 50, 1.), (50, 80, 0.75), (100, 110, 0.5), (50, 80, 0.75), (0, 50, 1.)] {
        let mut cpu = Image::new(160, 120);
        render_graphic(&item, Tick(time), canvas, &Affine::IDENTITY, &mut cpu);
        let (frame, dx, dy) = plan_graphic(&item, Tick(time), canvas, &Affine::IDENTITY, 160, 120).unwrap();
        let PixelData::RgbaF32(px) = &frame.data else { panic!() };
        for col in [50, 80, 110] {
            let p = cpu.get(col, 60);
            let expected = if col == x { opacity } else { 0. };
            assert!((p[3] - expected).abs() < 0.001);
            assert!((p[0] - p[3]).abs() < 0.001);
            let i = ((60 - dy as usize) * frame.width as usize + col - dx as usize) * 4;
            assert_eq!(px.as_slice()[i + 3], p[3]);
        }
    }
}

#[test]
fn native_masks_compose_in_layer_space_and_reject_mismatched_topology() {
    use serde_json::json;
    let masks = json!([
        {"mode":"add","keys":[{"tick":0,"vertices":mask_rect(-40,40)}]},
        {"mode":"subtract","keys":[{"tick":0,"vertices":mask_rect(-10,10)}]},
        {"mode":"intersect","inverted":true,"keys":[{"tick":0,"vertices":mask_rect(0,50)}]}
    ]);
    let render = |v| {
        let mut img = Image::new(320, 240);
        render_graphic_layers(&[masked_shape(v)], Tick::ZERO, (160, 120), &Affine::scale(2., 2.), &mut img);
        img
    };
    let img = render(masks);
    assert!(img.get(110, 120)[3] > 0.99);
    assert_eq!(img.get(160, 120)[3], 0.);
    assert_eq!(img.get(210, 120)[3], 0.);
    let lens = json!([[-30, 0, 0, 30, 0, -30], [30, 0, 0, -30, 0, 30]]);
    let curved = render(json!([{"mode":"add","keys":[{"tick":0,"vertices":lens}]}]));
    assert!(curved.get(160, 90)[3] > 0.99);
    assert_eq!(curved.get(160, 60)[3], 0.);
    let broken = render(json!([{"mode":"add","keys":[{"tick":0,"vertices":lens},{"tick":100,"vertices":mask_rect(-10,10)}]}]));
    assert!(ink_box(&broken).is_none());
}

#[test]
fn native_mask_soft_edges_follow_key_time_and_cached_gpu_frames() {
    use filmcraft_frame::PixelData;
    use serde_json::json;
    let key = |tick: i32, expansion: i32, feather: i32| json!({"tick":tick,"vertices":mask_rect(-10,10),"expansion":expansion,"feather":feather});
    let layer = masked_shape(json!([{"mode":"add","keys":[key(0,-8,0),key(100,8,0),key(200,8,20)]}]));
    let item = graphic_item(vec![layer]);
    let canvas = (160, 120);
    // Sample 5.5 pixels beyond the original edge. Only feather and
    // expansion vary, so each must independently invalidate both caches.
    let at = |tick: i64, col: usize| {
        let mut img = Image::new(160, 120);
        render_graphic(&item, Tick(tick), canvas, &Affine::IDENTITY, &mut img);
        let (frame, dx, dy) = plan_graphic(&item, Tick(tick), canvas, &Affine::IDENTITY, 160, 120).unwrap();
        let PixelData::RgbaF32(px) = &frame.data else { panic!() };
        let i = ((60 - dy as usize) * frame.width as usize + col - dx as usize) * 4;
        let p = img.get(col, 60);
        assert_eq!(px.as_slice()[i + 3], p[3]);
        assert!((p[0] - p[3]).abs() < 0.001);
        p[3]
    };
    assert_eq!(at(0, 85), 0.);
    assert_eq!(at(50, 85), 1.);
    assert_eq!(at(50, 95), 0.);
    assert_eq!(at(100, 95), 1.);
    assert!((at(150, 95) - crate::mask::falloff(2.5, 10.)).abs() < 0.001);
    assert!((at(200, 95) - crate::mask::falloff(2.5, 20.)).abs() < 0.001);
    assert_eq!(at(100, 95), 1.);
}

#[test]
fn native_mask_edge_width_scales_with_layer_axes_and_rejects_invalid_radii() {
    use serde_json::json;
    let render = |feather: i32, expansion: i32, inverted: bool| {
        let layer =
            masked_shape(json!([{"mode":"add","inverted":inverted,"keys":[{"tick":0,"vertices":mask_rect(-10,10),"feather":feather,"expansion":expansion}]}]));
        let mut img = Image::new(320, 120);
        render_graphic_layers(&[layer], Tick::ZERO, (160, 120), &Affine::scale(2., 1.), &mut img);
        img
    };
    let positive = render(20, 8, false);
    let inverse = render(20, 8, true);
    // Layer-space x=15.25, so the expanded right edge at x=18
    // is 2.75 layer pixels from this sample after the horizontal stretch.
    let a = positive.get(190, 60)[3];
    assert!((a - crate::mask::falloff(2.75, 20.)).abs() < 0.001);
    assert!((a + inverse.get(190, 60)[3] - 1.).abs() < 0.001);
    for (f, e) in [(-1, 0), (4097, 0), (10, -4097), (0, 4097)] {
        assert!(ink_box(&render(f, e, false)).is_none());
    }
}

#[test]
fn transfer_segments_preserve_endpoint_and_interpolation_bits() {
    let table = Transfer::shared();
    let check = |curve: &TransferCurve, f: fn(f32) -> f32| {
        let samples: Vec<_> = (0..=TRANSFER_STEPS).map(|i| f(i as f32 / TRANSFER_STEPS as f32)).collect();
        let verify = |x: f32| {
            let u = x * TRANSFER_STEPS as f32;
            let i = (u as usize).min(TRANSFER_STEPS - 1);
            let expected = samples[i] + (samples[i + 1] - samples[i]) * (u - i as f32);
            assert_eq!(Transfer::sample(curve, x).to_bits(), expected.to_bits(), "at {x}");
        };
        for i in 0..=TRANSFER_STEPS {
            let edge = i as f32 / TRANSFER_STEPS as f32;
            for x in [edge.next_down(), edge, edge.next_up(), edge + 0.375 / TRANSFER_STEPS as f32] {
                verify(x);
            }
        }
        for x in [-128., -0., 1.5, 32., 65536., f32::NEG_INFINITY, f32::INFINITY] {
            verify(x);
        }
        assert!(Transfer::sample(curve, f32::NAN).is_nan());
    };
    check(&table.encode, filmcraft_color::linear_to_srgb);
    check(&table.decode, filmcraft_color::srgb_to_linear);
}

#[test]
fn multiply_transfer_matches_reference_on_dark_and_translucent_values() {
    let table = super::Transfer::shared();
    for i in 0..4096 {
        let level = i as f32 / 4095.;
        for a in [0.01, 0.5, 1.] {
            let s = [a * level, a * (1. - level), a * 0.5, a];
            for mut d in [[0.0031, level, level * level, 1.], [1., 0.2, 0.9, 1.], [0.1, 0.2, 0.4, 0.5], [1.2, 0.1, 0., 1.]] {
                let mut reference = d;
                crate::blend::blend_pixel(&mut reference, &s, crate::blend::Blend::Multiply);
                table.multiply(&mut d, &s);
                assert!(d.into_iter().zip(reference).all(|(a, b)| (a - b).abs() < 0.000002));
            }
        }
    }
}

#[test]
fn clipped_grid_matches_separate_paint_mask_and_opacity_passes() {
    let mut cover = Mask::new(41, 23);
    let mut clip = Mask::new(41, 23);
    for (i, (c, a)) in cover.a.iter_mut().zip(&mut clip.a).enumerate() {
        *c = (i % 5) as f32 / 4.;
        *a = (i % 7) as f32 / 6.;
    }
    let grid = filmcraft_project::graphic::GridPaint { shear: 0., cell: [8.1, 5.3], border: 1.25, anchor: [-4.1, 1.7] };
    let sample = grid_sampler(&grid, [0.6, -0.8, 0.8, 0.6, 0., 0.], [-10., -2., 30., 20.], (-1, 3), (41, 23));
    let color = [0.7, 0.4, 0.3, 0.57];
    let actual = paint_grid(|y| &cover.a[y * 41..(y + 1) * 41], &clip, color, 0.63, &sample);
    for (i, c) in cover.a.iter_mut().enumerate() {
        *c *= sample(i % 41, i / 41);
    }
    let mut expected = vec![0.; actual.len()];
    over_mask(&mut expected, &cover, premul_linear(color));
    native_mask::finish(&mut expected, &clip, None);
    expected.iter_mut().for_each(|v| *v *= 0.63);
    assert!(actual.iter().any(|v| *v > 0.));
    assert_eq!(actual, expected);
}

#[test]
fn grid_uses_local_anchor_and_never_fills_the_carrier_on_invalid_spacing() {
    let mut shape = new_shape_layer(0, Vec2::new(50., 50.), Vec2::new(80., 80.), vec![]);
    set(&mut shape, "fill_color", ParamValue::Color([0., 1., 0., 0.5]));
    for (key, value) in [
        ("fc_grid_cell", ParamValue::Vec2(Vec2::new(20., 10.))),
        ("fc_grid_border", ParamValue::Float(2.)),
        ("fc_grid_anchor", ParamValue::Vec2(Vec2::new(4., 5.))),
    ] {
        shape.params.insert(key.into(), filmcraft_project::Param::new(value));
    }
    let render = |l: &EffectInstance| {
        let mut img = Image::new(100, 100);
        render_graphic_layers(std::slice::from_ref(l), Tick::ZERO, (100, 100), &Affine::IDENTITY, &mut img);
        img
    };
    let img = render(&shape);
    for (x, y) in [(14, 15), (14, 20), (34, 20), (24, 25)] {
        assert_eq!(img.get(x, y)[3], 0.5);
    }
    assert_eq!(img.get(24, 20)[3], 0.);
    assert_eq!(img.get(4, 15)[3], 0.);
    set(&mut shape, "fc_grid_cell", ParamValue::Vec2(Vec2::new(0., 10.)));
    assert_eq!(render(&shape).get(14, 15)[3], 0.);
}

#[test]
fn gradient_overlay_respects_offset_and_preserves_alpha() {
    let mut layer = filmcraft_project::graphic::new_text_layer("Test", Vec2::new(0., 0.), 60.);
    let data = serde_json::json!([[[0, [1, 0, 0, 1]], [1, [0, 0, 1, 1]]], [0, 100, 1, 25, 0, 1]]);
    layer.params.insert("fc_gradient_style".into(), filmcraft_project::Param::new(ParamValue::Text(data.to_string())));
    layer.params.insert("fc_gradient_amount".into(), filmcraft_project::Param::new(ParamValue::Float(100.)));
    let mut r = super::LayerRaster { x: 0, y: 0, img: Image::new(4, 1), encoded_over: false, blend: crate::blend::Blend::Normal };
    r.img.px.fill(0.5);
    super::TextRamp::read(&layer, Tick::ZERO).unwrap().apply(&mut r, &super::xform(&Affine::IDENTITY), [0., 0., 4., 1.]);
    assert!(r.img.px[0] > 0.49 && r.img.px[2] < 0.01);
    assert!(r.img.px[14] > r.img.px[12]);
    assert!(r.img.px.as_chunks::<4>().0.iter().all(|p| p[3] == 0.5));
    set(&mut layer, "fc_gradient_amount", ParamValue::Float(0.));
    assert!(super::TextRamp::read(&layer, Tick::ZERO).is_none());
}

#[test]
fn unrestricted_character_range_remaps_styles_and_keeps_controls_editable() {
    let mut e = filmcraft_project::graphic::new_text_layer("AX", Vec2::new(0., 0.), 60.);
    for (j, v) in [(0, 100.), (1, 0.), (2, 100.), (3, 0.), (4, 100.), (7, 2.)] {
        e.params.insert(format!("fc_char_0_{j}"), filmcraft_project::Param::new(ParamValue::Float(v)));
    }
    let mut spec = super::graphic_specs(std::slice::from_ref(&e), Tick::ZERO, (1920, 1080)).remove(0);
    let filmcraft_project::graphic::LayerContent::Text(s) = &mut spec.content else { unreachable!() };
    s.runs.push((1..2, Default::default()));
    let sample = |e: &EffectInstance| {
        let filmcraft_project::graphic::LayerContent::Text(s) = super::character_frame(e, Tick::ZERO, &spec).unwrap().content else { unreachable!() };
        s
    };
    let first = sample(&e);
    assert_eq!(first.text, "¥¼");
    assert_eq!(first.runs[0].0, 2..4);
    set(&mut e, "fc_char_0_0", ParamValue::Float(-55.));
    assert_eq!(sample(&e).text, " !");
    set(&mut e, "fc_char_0_0", ParamValue::Float(0.));
    assert_eq!(sample(&e).text, "AX");
    assert_eq!(e.params["text"].value, ParamValue::Text("AX".into()));
}

#[test]
fn shifted_point_text_keeps_character_advances() {
    let mut e = filmcraft_project::graphic::new_text_layer("WIDE", Vec2::new(0., 0.), 60.);
    for (j, v) in [(0, 12.), (1, 0.), (2, 100.), (3, 0.), (4, 100.)] {
        e.params.insert(format!("fc_char_0_{j}"), filmcraft_project::Param::new(ParamValue::Float(v)));
    }
    let spec = super::graphic_specs(std::slice::from_ref(&e), Tick::ZERO, (1920, 1080)).remove(0);
    let filmcraft_project::graphic::LayerContent::Text(src) = &spec.content else { unreachable!() };
    let filmcraft_project::graphic::LayerContent::Text(dst) = super::character_frame(&e, Tick::ZERO, &spec).unwrap().content else { unreachable!() };
    let (before, after) = (text_layout(src), text_layout(&dst));
    assert_ne!(src.text, dst.text);
    for at in 0..=4 {
        assert!((before.caret(at).0 - after.caret(at).0).abs() < 0.1);
    }
}
#[test]
fn unavailable_substitution_keeps_a_blank_cell_and_original_spaces() {
    let mut e = filmcraft_project::graphic::new_text_layer("A A", Vec2::new(0., 0.), 60.);
    set(&mut e, "font", ParamValue::Text("Inter".into()));
    // A + 65470 = U+FFFF, a noncharacter missing from Inter.
    for (j, v) in [(0, 65470.), (1, 0.), (2, 100.), (3, 0.), (4, 100.), (7, 2.)] {
        e.params.insert(format!("fc_char_0_{j}"), filmcraft_project::Param::new(ParamValue::Float(v)));
    }
    let sample = |e: &EffectInstance| {
        let spec = super::graphic_specs(std::slice::from_ref(e), Tick::ZERO, (1920, 1080)).remove(0);
        let filmcraft_project::graphic::LayerContent::Text(s) = super::character_frame(e, Tick::ZERO, &spec).unwrap().content else { unreachable!() };
        s.text
    };
    assert_eq!(sample(&e), "   ");
    set(&mut e, "fc_char_0_0", ParamValue::Float(1.));
    assert_eq!(sample(&e), "B B");
    set(&mut e, "fc_char_0_0", ParamValue::Float(0.));
    assert_eq!(sample(&e), "A A");
}

#[test]
fn hard_character_selector_preserves_gaps() {
    let mut e = filmcraft_project::graphic::new_text_layer("AB", Vec2::new(0., 0.), 60.);
    for (j, v) in [(0, 10.), (1, 0.), (2, 40.), (3, 0.), (4, 100.), (6, 0.), (8, 0.)] {
        e.params.insert(format!("fc_char_0_{j}"), filmcraft_project::Param::new(ParamValue::Float(v)));
    }
    let spec = super::graphic_specs(std::slice::from_ref(&e), Tick::ZERO, (1920, 1080)).remove(0);
    let filmcraft_project::graphic::LayerContent::Text(s) = super::character_frame(&e, Tick::ZERO, &spec).unwrap().content else { unreachable!() };
    assert_eq!(s.text, "KB");
    assert_eq!(s.runs[0].1.fill.unwrap()[3], 0.);
    set(&mut e, "fc_char_0_8", ParamValue::Float(100.));
    let filmcraft_project::graphic::LayerContent::Text(s) = super::character_frame(&e, Tick::ZERO, &spec).unwrap().content else { unreachable!() };
    assert_eq!(s.text, "IB");
    assert!((s.runs[0].1.fill.unwrap()[3] - 0.2).abs() < 1e-5);
}

#[test]
fn offset_preserves_edited_text_and_spaces() {
    let mut e = filmcraft_project::graphic::new_text_layer("ABCDEF 1234", Vec2::new(0., 0.), 60.);
    for (j, v) in [5., 0., 100., 0., 100.].into_iter().enumerate() {
        e.params.insert(format!("fc_char_0_{j}"), filmcraft_project::Param::new(ParamValue::Float(v)));
    }
    let sample = |e: &EffectInstance| {
        let spec = super::graphic_specs(std::slice::from_ref(e), Tick::ZERO, (1920, 1080)).remove(0);
        let filmcraft_project::graphic::LayerContent::Text(s) = super::character_frame(e, Tick::ZERO, &spec).unwrap().content else { unreachable!() };
        s.text
    };
    assert_eq!(sample(&e), "FGHIJK 6789");
    set(&mut e, "text", ParamValue::Text("EDIT ME".into()));
    assert_eq!(sample(&e), "JINY RJ");
    assert_eq!(e.params["text"].value, ParamValue::Text("EDIT ME".into()));
}

#[test]
fn sheared_grid_reuses_only_the_stationary_axis_and_preserves_partial_spans() {
    let g = filmcraft_project::graphic::GridPaint { shear: 0.3, cell: [6.3, 9.1], border: 1.75, anchor: [1., -4.] };
    let mut clip = Mask::new(77, 41);
    for (i, a) in clip.a.iter_mut().enumerate() {
        if i % 77 >= 32 {
            *a = (i % 11) as f32 / 10.;
        }
    }
    let row = [0.8; 77];
    let color = [0.8, 0.3, 0.9, 0.6];
    for m in [[0.7, 0., -0.3, 1., 3., -2.], [0.9, -0.3, 0., -1., 1., 4.]] {
        let at = |dims| grid_sampler(&g, m, [-7., 3., 50., 25.], (-9, -4), dims);
        let direct = at((65537, 41));
        let mut cover = Mask::new(77, 41);
        for (i, v) in cover.a.iter_mut().enumerate() {
            *v = row[i % 77] * direct(i % 77, i / 77);
        }
        let mut expected = vec![0.; clip.a.len() * 4];
        over_mask(&mut expected, &cover, premul_linear(color));
        native_mask::finish(&mut expected, &clip, None);
        assert_eq!(paint_grid(|_| &row, &clip, color, 1., at((77, 41))), expected);
    }
}

#[test]
fn grid_strips_match_individual_samples() {
    let grid = filmcraft_project::graphic::GridPaint { shear: 0., cell: [7.1, 4.3], border: 1.3, anchor: [-1., 4.] };
    let sample = |dims| grid_sampler(&grid, [-0.6, 0., 0., 0.9, 2., 0.], [-8., -4., 10., 11.], (-3, 4), dims);
    let fast = sample((31, 25));
    let scalar = sample((65537, 25));
    for y in 0..25 {
        for x in 0..31 {
            assert_eq!(fast(x, y), scalar(x, y));
        }
    }
}

#[test]
fn narrow_positive_mask_crops_storage_without_moving_the_gradient() {
    let mut e = masked_shape(serde_json::json!([{"mode":"add","keys":[{"tick":0,"vertices":mask_rect(-10,10)}]}]));
    set(&mut e, "fill_kind", ParamValue::Choice(1));
    let s = eval_layer(&e, Tick::ZERO, (800, 600)).unwrap();
    let masks = native_mask::at(&e, Tick::ZERO, &s).unwrap();
    let m = [5., 0., 0., 5., 400., 300.];
    let full = raster_layer(&s, &m, 800, 600).unwrap();
    let crop = raster_masked(&s, &m, 800, 600, (&masks, &m), None, GlyphMode::Normal).unwrap();
    assert!(crop.img.w < full.img.w / 2);
    for x in [351, 380, 430, 448] {
        assert_eq!(crop.img.get((x - crop.x) as usize, (300 - crop.y) as usize), full.img.get((x - full.x) as usize, (300 - full.y) as usize));
    }
}

#[test]
fn cropped_shadow_matches_unbounded_mask() {
    let mut e = masked_shape(serde_json::json!([{"mode":"add","keys":[{"tick":0,"vertices":mask_rect(-10,10)}]}]));
    set(&mut e, "shadow", ParamValue::Bool(true));
    set(&mut e, "shadow_distance", ParamValue::Float(6.));
    set(&mut e, "shadow_blur", ParamValue::Float(5.));
    let s = eval_layer(&e, Tick::ZERO, (800, 600)).unwrap();
    assert!(s.appearance.shadow.is_some());
    let alt = masked_shape(serde_json::json!([
        {"mode":"add","keys":[{"tick":0,"vertices":mask_rect(-10,10)}]},
        {"mode":"subtract","keys":[{"tick":0,"vertices":mask_rect(90,100)}]}
    ]));
    let render = |layer| {
        let masks = native_mask::at(layer, Tick::ZERO, &s).unwrap();
        raster_masked(&s, &[5., 0., 0., 5., 400., 300.], 800, 600, (&masks, &[5., 0., 0., 5., 400., 300.]), None, GlyphMode::Normal).unwrap()
    };
    let small = render(&e);
    let large = render(&alt);
    assert!(small.img.w < large.img.w);
    let pixel = |r: &LayerRaster, x: i32, y: i32| {
        let (i, j) = ((x - r.x) as usize, (y - r.y) as usize);
        if i < r.img.w && j < r.img.h { r.img.get(i, j) } else { [0.; 4] }
    };
    for y in 0..600 {
        for x in 0..800 {
            for (a, b) in pixel(&small, x, y).into_iter().zip(pixel(&large, x, y)) {
                assert!((a - b).abs() < 1e-5);
            }
        }
    }
}

#[test]
fn nested_mask_stays_on_its_canvas_when_a_child_moves() {
    use filmcraft_project::Param;
    let mut layer = new_shape_layer(0, Vec2::new(50., 50.), Vec2::new(60., 60.), vec![]);
    let mut add = |key: &str, value: ParamValue| {
        layer.params.insert(key.to_owned(), Param::new(value));
    };
    add("fc_nested_canvas", ParamValue::Vec2(Vec2::new(100., 100.)));
    add("fc_nested_0", ParamValue::Float(100.));
    for (key, text) in [
        ("fc_nested_path", "42"),
        ("fc_nested_base", "[[0,[50,50,0,0,100,100,0]]]"),
        ("fc_nested_motion_0", "[[0,[50,50,20,20,100,100,0]]]"),
        ("fc_nested_local", "[[0,[20,20,0,0,100,100,0]]]"),
        ("fc_nested_skip", "0"),
        ("fc_nested_mask_0", r#"[{"mode":"add","keys":[{"tick":0,"vertices":[[5,5,0,0,0,0],[35,5,0,0,0,0],[35,35,0,0,0,0],[5,35,0,0,0,0]]}]}]"#),
        ("fc_native_mask", r#"[{"mode":"add","keys":[{"tick":0,"vertices":[[-15,-15,0,0,0,0],[15,-15,0,0,0,0],[15,15,0,0,0,0],[-15,15,0,0,0,0]]}]}]"#),
    ] {
        add(key, ParamValue::Text(text.into()));
    }
    let draw = |layer: &EffectInstance| {
        let mut out = Image::new(100, 100);
        render_graphic_layers(std::slice::from_ref(layer), Tick::ZERO, (100, 100), &Affine::IDENTITY, &mut out);
        ink_box(&out)
    };
    let rect = draw(&layer).unwrap();
    assert_eq!(rect, [35, 35, 64, 64]);
    set(&mut layer, "position", ParamValue::Vec2(Vec2::new(60., 50.)));
    assert_eq!(draw(&layer), Some(rect));
    set(&mut layer, "position", ParamValue::Vec2(Vec2::new(75., 50.)));
    assert_eq!(draw(&layer), Some([45, 35, 64, 64]));
    layer.params.insert("fc_title_zoom".into(), Param::new(ParamValue::Float(200.)));
    layer.params.insert("fc_title_zoom_base".into(), Param::new(ParamValue::Float(100.)));
    assert_eq!(draw(&layer), Some([40, 20, 79, 79]));
    for key in ["fc_grid_anchor", "fc_grid_cell"] {
        layer.params.insert(key.into(), Param::new(ParamValue::Vec2(Vec2::new(10., 10.))));
    }
    layer.params.insert("fc_grid_border".into(), Param::new(ParamValue::Float(10.)));
    for enabled in [true, false] {
        layer.params.insert("fc_panel_preview".into(), Param::new(ParamValue::Bool(enabled)));
        assert_eq!(draw(&layer), Some([40, 20, 79, 79]));
    }
}

#[test]
fn nested_rotation_follows_the_parent_arc_and_keeps_edit_offset() {
    use filmcraft_project::Param;
    let mut layer = new_shape_layer(0, Vec2::new(55., 60.), Vec2::new(8., 8.), vec![]);
    layer.params.insert("fc_nested_canvas".into(), Param::new(ParamValue::Vec2(Vec2::new(100., 100.))));
    for (key, text) in [
        ("fc_nested_base", "[[0,[50,60,0,0,100,100,90]]]"),
        ("fc_nested_motion_0", "[[0,[50,60,0,0,100,100,0]],[20,[50,60,0,0,100,100,180]]]"),
        ("fc_nested_local", "[[0,[20,0,0,0,100,100,0]]]"),
        ("fc_nested_skip", ""),
    ] {
        layer.params.insert(key.into(), Param::new(ParamValue::Text(text.into())));
    }
    set(&mut layer, "rotation", ParamValue::Float(90.));
    let spec = eval_layer(&layer, Tick(10), (100, 100)).unwrap();
    let read = |layer: &EffectInstance| spatial::Space::read(layer, Tick(10), &spec, 1, (100, 100), |_| Affine::IDENTITY);
    let transform = read(&layer).unwrap().transform(&spec);
    assert!((transform.apply(Vec2::new(0., 0.)) - Vec2::new(55., 80.)).length() < 1e-6);
    set(&mut layer, "fc_nested_motion_0", ParamValue::Text("[[0,[0,0,0,0,100,100,0]],[0,[0,0,0,0,100,100,0]]]".into()));
    assert!(read(&layer).is_none());
}
