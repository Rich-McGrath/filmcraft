mod font_tests;

use serde_json::{Value, json};

use crate::Session;
use crate::media_test_util::tmp_dir;
use filmcraft_project::graphic::LayerContent;
use filmcraft_project::{ClipId, ParamValue, TrackItem};
use filmcraft_render::graphic_clip::{item_layer_specs, layer_bounds};
use filmcraft_time::Tick;

#[test]
fn headless_template_library_honours_the_configured_data_directory() {
    let mut s = Session::default();
    let dir = tmp_dir("headless-graphics");
    s.export_presets.set_dir(&dir);
    assert_eq!(super::user_templates_dir(&s), Some(dir.join("Graphics Templates")));
    let desktop = tmp_dir("desktop-graphics");
    s.prefs_path = Some(desktop.join("prefs.json"));
    assert_eq!(super::user_templates_dir(&s), Some(desktop.join("Graphics Templates")));
}

fn demo(dir: &str) -> Session {
    let mut s = Session::default();
    s.execute("file.openDemoProject", json!({})).unwrap();
    s.prefs_path = Some(tmp_dir(dir).join("prefs.json"));
    // far after the demo clips, so graphics have free tracks around them
    s.execute("playhead.set", json!({"seconds": 600})).unwrap();
    s
}

fn item(s: &Session, clip: ClipId) -> TrackItem {
    s.active_sequence().unwrap().find_item(clip).unwrap().1.clone()
}

fn canvas(s: &Session) -> (u32, u32) {
    let q = s.active_sequence().unwrap();
    (q.settings.width, q.settings.height)
}

fn texts(s: &Session, clip: ClipId) -> Vec<String> {
    let it = item(s, clip);
    item_layer_specs(&it, it.source_in, canvas(s))
        .into_iter()
        .filter_map(|(_, sp)| match sp.content {
            LayerContent::Text(t) => Some(t.text),
            _ => None,
        })
        .collect()
}

fn clip_of(v: &Value) -> ClipId {
    ClipId(v["clip"].as_u64().unwrap())
}

#[test]
fn the_library_is_read_again_after_install_remove_and_export() {
    fn snapshot(s: &mut Session) -> (u64, std::collections::HashSet<String>) {
        let (revision, entries) = super::shared_library(s);
        (revision, entries.iter().map(|entry| entry.template.id.clone()).collect())
    }

    let mut source = demo("gt-cache-source");
    let clip = clip_of(&source.execute("graphics.newText", json!({"text": "Headline"})).unwrap());
    let exported = source.execute("graphics.template.export", json!({"clip": clip.0, "name": "Cache Source"})).unwrap();
    let source_path = exported["path"].as_str().unwrap();
    let mut s = demo("gt-cache-library");
    let before = snapshot(&mut s);
    let installed = s.execute("graphics.template.install", json!({"path": source_path})).unwrap();
    let after_install = snapshot(&mut s);
    assert_ne!(before.0, after_install.0);
    assert_ne!(before.1, after_install.1);
    s.execute("graphics.template.remove", json!({"template": installed["id"]})).unwrap();
    let after_remove = snapshot(&mut s);
    assert_ne!(after_install.0, after_remove.0);
    assert_ne!(after_install.1, after_remove.1);
    let clip = clip_of(&s.execute("graphics.newText", json!({"text": "Title"})).unwrap());
    s.execute("graphics.template.export", json!({"clip": clip.0, "name": "Cache Export"})).unwrap();
    let after_export = snapshot(&mut s);
    assert_ne!(after_remove.0, after_export.0);
    assert_ne!(after_remove.1, after_export.1);
    let copied_id = installed["id"].as_str().unwrap();
    assert!(!after_export.1.contains(copied_id));
    let destination = super::user_templates_dir(&s).unwrap().join("copied.fcgt");
    std::fs::copy(source_path, destination).unwrap();
    super::library_changed(&mut s);
    let after_copy = snapshot(&mut s);
    assert_ne!(after_export.0, after_copy.0);
    assert!(after_copy.1.contains(copied_id));
}

#[test]
fn template_exports_keep_distinct_non_ascii_names() {
    let mut s = demo("gt-unicode-export");
    let c = clip_of(&s.execute("graphics.newText", json!({"text": "Headline"})).unwrap());
    let first = s.execute("graphics.template.export", json!({"clip": c.0, "name": "片头"})).unwrap();
    let first_path = first["path"].as_str().unwrap();
    let first_bytes = std::fs::read(first_path).unwrap();
    let second = s.execute("graphics.template.export", json!({"clip": c.0, "name": "片尾"})).unwrap();
    assert_ne!(first["path"], second["path"], "distinct names must not overwrite the first export");
    assert_ne!(first["id"], second["id"], "distinct templates need distinct library identities");
    assert_eq!(std::fs::read(first_path).unwrap(), first_bytes);
    let second_file: Value = serde_json::from_slice(&std::fs::read(second["path"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(second_file["name"], "片尾");
    let installed = s.execute("graphics.template.list", json!({"source": "user"})).unwrap();
    for exported in [&first, &second] {
        assert!(installed.as_array().unwrap().iter().any(|entry| entry["id"] == exported["id"] && entry["name"] == exported["name"]));
    }
}

#[test]
fn template_export_install_apply_round_trip() {
    let mut s = demo("gt-export");
    let c = clip_of(&s.execute("graphics.newText", json!({"text": "Headline", "position": [200, 900]})).unwrap());
    s.execute("graphics.newText", json!({"text": "Subhead", "clip": c.0, "position": [200, 960], "size": 40})).unwrap();
    s.execute("graphics.newShape", json!({"shape": "rectangle", "clip": c.0, "position": [400, 920], "size": [500, 150]})).unwrap();
    s.execute("graphics.arrangeLayer", json!({"clip": c.0, "layer": 2, "to": "back"})).unwrap();
    s.execute("graphics.setRoll", json!({"clip": c.0, "mode": "crawlLeft", "startOffScreen": true})).unwrap();
    let r = s
        .execute(
            "graphics.template.export",
            json!({"clip": c.0, "name": "Show Lower Third", "category": "Lower Thirds", "controls": [
                {"layer": 1, "param": "text", "name": "Headline"},
                {"layer": "Subhead", "param": "text", "name": "Subhead"},
                {"layer": 0, "param": "fill_color", "name": "Box Color"},
                {"layer": 1, "param": "size", "name": "Headline Size", "min": 20, "max": 200},
                {"layer": 2, "param": "enabled", "name": "Show Subhead"},
            ]}),
        )
        .unwrap();
    let path = r["path"].as_str().unwrap().to_string();
    assert!(path.ends_with("show-lower-third.fcgt"), "{path}");
    assert_eq!(r["controls"].as_array().unwrap().len(), 5);
    assert_eq!(r["controls"][3]["kind"], "slider");
    assert_eq!(r["controls"][4]["kind"], "checkbox");
    // the file is our documented JSON format
    let file: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(file["format"], "filmcraft.graphicsTemplate");
    assert_eq!(file["version"], 1);
    assert_eq!(file["graphic"]["roll"]["mode"], "crawlLeft");

    // install into another user's library
    let mut s2 = demo("gt-install");
    let ins = s2.execute("graphics.template.install", json!({"path": path})).unwrap();
    assert_eq!(ins["id"], "user:show-lower-third");
    let list = s2.execute("graphics.template.list", json!({"query": "lower third", "source": "user"})).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
    let all = s2.execute("graphics.template.list", json!({})).unwrap();
    assert!(all.as_array().unwrap().len() >= 9, "built-ins and the user template");
    let undo_before = s2.history.undo.len();
    let a = s2
        .execute(
            "graphics.template.apply",
            json!({"template": "Show Lower Third", "values": {"Headline": "Breaking News", "Box Color": "#ff0000", "headline_size": 500}}),
        )
        .unwrap();
    assert_eq!(s2.history.undo.len(), undo_before + 1, "one undo step");
    let c2 = clip_of(&a);
    assert_eq!(texts(&s2, c2), vec!["Breaking News", "Subhead"]);
    let it = item(&s2, c2);
    assert_eq!(it.graphic.as_ref().unwrap().roll.mode, filmcraft_project::RollMode::CrawlLeft);
    let ctl = s2.execute("graphics.template.controls", json!({"clip": c2.0})).unwrap();
    assert_eq!(ctl["controls"][0]["value"], "Breaking News");
    assert_eq!(ctl["controls"][2]["value"], "#ff0000");
    assert_eq!(ctl["controls"][3]["value"], 200.0, "slider clamped to its range");
    s2.execute("graphics.template.set", json!({"clip": c2.0, "control": "Show Subhead", "value": false})).unwrap();
    let ctl = s2.execute("graphics.template.controls", json!({"clip": c2.0})).unwrap();
    assert_eq!(ctl["controls"][4]["value"], false);
    s2.execute("edit.undo", json!({})).unwrap();
    s2.execute("edit.undo", json!({})).unwrap();
    assert!(s2.active_sequence().unwrap().find_item(c2).is_none(), "undo removes the applied template");
    // unknown property
    assert!(s2.execute("graphics.template.apply", json!({"template": "Show Lower Third", "values": {"Nope": 1}})).is_err());
    assert!(s2.active_sequence().unwrap().video_tracks.iter().all(|t| t.items.iter().all(|i| i.name != "Show Lower Third")));
    // remove
    s2.execute("graphics.template.remove", json!({"template": "user:show-lower-third"})).unwrap();
    assert!(s2.execute("graphics.template.list", json!({"source": "user"})).unwrap().as_array().unwrap().is_empty());
}

// Local, privately held T1–T4 from blank projects, made under the contributor's
// direction in a separate UI session. The manifest records origin and hashes.
pub(super) fn local_template(name: &str) -> Option<Vec<u8>> {
    let Some(root) = std::env::var_os("CRAFT_MOGRT") else {
        assert!(std::env::var_os("CRAFT_MOGRT_REQUIRED").is_none(), "Set CRAFT_MOGRT to the private Tier 1 folder");
        eprintln!("No local MOGRT corpus supplied");
        return None;
    };
    use sha2::{Digest, Sha256};
    let file = std::path::PathBuf::from(root).join(name);
    let bytes = std::fs::read(file).unwrap();
    let hash = format!("{:x}", Sha256::digest(&bytes));
    assert!(include_str!("local.tsv").lines().any(|row| row.split_once('\t') == Some((&hash, name))), "unrecognised fixture");
    Some(bytes)
}

#[test]
fn mogrt_install_preserves_the_package_and_browses_without_placing_a_blank_clip() {
    let Some(bytes) = local_template("04-no-controls.mogrt") else { return };
    let bytes = filmcraft_testkit::without_composition(&bytes);
    let mut s = demo("gt-package");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("incoming.MOGRT");
    std::fs::write(&path, &bytes).unwrap();
    let (revision, _) = super::shared_library(&mut s);
    let installed = s.execute("graphics.template.install", json!({"path": path})).unwrap();
    assert_ne!(revision, super::shared_library(&mut s).0);
    let dest = std::path::Path::new(installed["path"].as_str().unwrap());
    assert_eq!(dest.parent(), super::user_templates_dir(&s).as_deref());
    assert_eq!(std::fs::read(dest).unwrap(), bytes);
    assert!(s.execute("graphics.template.remove", json!({"template": path})).is_err());
    assert!(path.exists());
    s.execute("graphics.template.install", json!({"path": path})).unwrap();
    std::fs::remove_file(&path).unwrap();
    let cards = s.execute("graphics.template.list", json!({"source":"user","query":"no-controls"})).unwrap();
    assert_eq!(cards, json!([installed]));
    assert_eq!(installed["seconds"], 5.0);
    assert_eq!(installed["canApply"], false);
    assert_eq!(installed["controls"], json!([]));
    assert_eq!(installed["items"][0]["kind"], "comment");
    assert_eq!(installed["items"][0]["text"], "Fixed scale animation");
    assert!(installed["issues"].as_array().unwrap().contains(&json!("PlacementUnsupported")));
    let key = json!({"template": installed["id"], "width": 80});
    let thumbnail = s.execute("graphics.template.thumbnail", key.clone()).unwrap();
    assert_eq!((thumbnail["width"].as_u64(), thumbnail["height"].as_u64()), (Some(80), Some(45)));
    let png = filmcraft_project::gtemplate::base64_decode(thumbnail["pngBase64"].as_str().unwrap()).unwrap();
    let [red, green, blue, alpha] = image::load_from_memory(&png).unwrap().to_rgba8().get_pixel(40, 22).0;
    assert!(red > green && red > blue && alpha == 255);
    let before = s.history.undo.len();
    assert!(s.execute("graphics.template.apply", key.clone()).is_err());
    assert!(s.execute("graphics.template.apply", json!({"template":dest})).is_err());
    assert_eq!(before, s.history.undo.len());
    std::fs::write(dest, b"other content").unwrap();
    std::fs::write(&path, &bytes).unwrap();
    assert!(s.execute("graphics.template.install", json!({"path": path})).is_err());
    assert_eq!(std::fs::read(dest).unwrap(), b"other content");
    std::fs::write(dest, &bytes).unwrap();
    s.execute("graphics.template.remove", key).unwrap();
    assert!(!dest.exists());
}

#[test]
fn mogrt_aep_reports_groups_and_font_references_without_faking_placement() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = demo("gt-aep");
    s.prefs_path = Some(dir.path().join("prefs.json"));
    for name in ["01-lower-third.mogrt", "03-font-test.mogrt"] {
        let Some(bytes) = local_template(name) else { return };
        let bytes = filmcraft_testkit::without_composition(&bytes);
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        let card = s.execute("graphics.template.install", json!({"path":path})).unwrap();
        assert_eq!(card["canApply"], false);
        assert_eq!(card["renderMode"], "browseOnly");
        assert_eq!(card["fonts"], json!(["SourceCodePro-Bold"]));
        assert_eq!(card["embeddedFonts"], json!([]));
        assert_eq!(card["fontsRegistered"], 0);
        assert_eq!(card["controls"][0]["font"]["face"], card["fonts"][0]);
        if name.starts_with("01") {
            assert_eq!(card["items"][0]["name"], "Identity");
            assert_eq!(card["controls"][0]["groupId"], card["items"][0]["id"]);
            assert_eq!(card["controls"][0]["default"], "Mira Vale");
            assert_eq!(card["items"][2]["name"], "Shadow");
            assert_eq!(card["controls"][1]["groupId"], card["items"][2]["id"]);
            assert_eq!(card["controls"][1]["kind"], "color");
            assert_eq!(card["controls"][2]["default"], 50.0);
            assert_eq!(card["controls"][3]["default"], false);
        } else {
            assert_eq!(card["controls"][0]["default"], "Orbit 03");
        }
        assert!(s.execute("graphics.template.apply", json!({"template":card["id"]})).is_err());
    }
    assert!(s.project.template_packages.is_empty());
}

#[test]
fn mogrt_native_instances_keep_one_original_after_removal_and_reopen() {
    let Some(bytes) = local_template("02-native-graphic.mogrt") else { return };
    let dir = tempfile::tempdir().unwrap();
    let mut s = demo("gt-native");
    s.prefs_path = Some(dir.path().join("prefs.json"));
    let path = dir.path().join("original.mogrt");
    std::fs::write(&path, &bytes).unwrap();
    let card = s.execute("graphics.template.install", json!({"path":path})).unwrap();
    std::fs::remove_file(path).unwrap();
    assert_eq!(card["canApply"], true);
    assert_eq!(card["renderMode"], "native");
    assert_eq!(card["controls"].as_array().unwrap().len(), 1);
    let key = card["id"].as_str().unwrap();
    let id = card["controls"][0]["id"].as_str().unwrap();
    let params = json!({"template":key});
    assert!(s.execute("graphics.template.apply", json!({"template":key,"values":{"missing":"oops"}})).is_err());
    assert!(s.project.template_packages.is_empty());
    let placed = s.execute("graphics.template.apply", params.clone()).unwrap();
    assert_eq!(placed["controls"][0]["id"], id);
    let one = clip_of(&placed);
    assert_eq!(s.project.template_packages.original(key).unwrap(), bytes);
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.project.template_packages.is_empty());
    s.execute("edit.redo", json!({})).unwrap();
    let two = clip_of(&s.execute("graphics.template.apply", params.clone()).unwrap());
    s.execute("graphics.template.set", json!({"clip":one.0,"control":id,"value":"Edited"})).unwrap();
    assert_eq!(texts(&s, one), ["Edited"]);
    assert_eq!(texts(&s, two), ["Field Notes  /  02"]);
    let project = dir.path().join("offline.fcproj");
    s.execute("file.saveAs", json!({"path":project})).unwrap();
    s.execute("graphics.template.remove", params).unwrap();
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path":project})).unwrap();
    assert_eq!(reopened.project.template_packages.original(key).unwrap(), bytes);
    assert_eq!(texts(&reopened, one), ["Edited"]);
    assert_eq!(texts(&reopened, two), ["Field Notes  /  02"]);
    reopened.execute("graphics.template.set", json!({"clip":two.0,"control":id,"value":"Independent"})).unwrap();
    assert_eq!(texts(&reopened, two), ["Independent"]);
    assert_eq!(texts(&reopened, one), ["Edited"]);
}

#[test]
fn malformed_packages_and_renamed_archives_are_refused_without_installation() {
    let mut s = demo("gt-mogrt");
    let d = tmp_dir("gt-mogrt-files");
    let m = d.join("fancy.mogrt");
    std::fs::write(&m, b"PK\x03\x04whatever").unwrap();
    let e = s.execute("graphics.template.install", json!({"path": m.to_string_lossy()})).unwrap_err().to_string();
    assert!(e.contains(".mogrt"), "{e}");
    // a ZIP renamed to .fcgt is refused too
    let z = d.join("renamed.fcgt");
    std::fs::write(&z, b"PK\x03\x04whatever").unwrap();
    let e = s.execute("graphics.template.install", json!({"path": z.to_string_lossy()})).unwrap_err().to_string();
    assert!(e.contains("does not read"), "{e}");
    assert!(s.execute("graphics.template.list", json!({"source":"user"})).unwrap().as_array().unwrap().is_empty());
    assert!(!super::user_templates_dir(&s).unwrap().exists());
}

#[test]
fn builtin_templates_apply_and_thumbnail() {
    let mut s = demo("gt-builtin");
    let list = s.execute("graphics.template.list", json!({"category": "Callouts"})).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 2);
    for e in s.execute("graphics.template.list", json!({"source": "builtin"})).unwrap().as_array().unwrap().clone() {
        let id = e["id"].as_str().unwrap();
        let r = s.execute("graphics.template.apply", json!({"template": id})).unwrap();
        assert!(!texts(&s, clip_of(&r)).is_empty(), "{id}");
        let th = s.execute("graphics.template.thumbnail", json!({"template": id, "width": 160})).unwrap();
        assert_eq!((th["width"].as_u64(), th["height"].as_u64()), (Some(160), Some(90)));
        let png = filmcraft_project::gtemplate::base64_decode(th["pngBase64"].as_str().unwrap()).unwrap();
        assert!(png.starts_with(b"\x89PNG"));
        let (_, _, rgba) = super::thumbnail(&super::find_template(&s, id).unwrap().template, 160);
        assert!(rgba.chunks(4).filter(|p| p[3] > 128).count() > 50, "{id}: the thumbnail shows something");
        s.execute("playhead.set", json!({"seconds": 600 + 20 * s.history.undo.len()})).unwrap();
    }
}

#[test]
fn template_thumbnail_dimensions_fit_a_bounded_rectangle() {
    assert_eq!(super::thumbnail_dimensions([1920, 1080], 160), (160, 90));
    assert_eq!(super::thumbnail_dimensions([1, 16_384], 1920), (1, 1920));
    assert_eq!(super::thumbnail_dimensions([16_384, 1], 1920), (1920, 1));
}

#[test]
fn responsive_time_protects_intro_and_outro_when_trimmed() {
    let mut s = demo("gt-time");
    let c = clip_of(&s.execute("graphics.newText", json!({"text": "Fade", "seconds": 5})).unwrap());
    let sec = |x: f64| Tick::from_seconds_f64(x);
    // opacity: 0 → 100 over the first second, 100 → 0 over the last
    s.edit_sequence("kf", |q, _, _| {
        let (_, it) = q.find_item_mut(c).unwrap();
        let (si, d) = (it.source_in, it.duration);
        let e = it.effects.iter_mut().find(|e| e.effect == "graphic_text").unwrap();
        let p = e.params.get_mut("opacity").unwrap();
        p.toggle_animation(si);
        p.set_at(si, ParamValue::Float(0.0));
        for (t, v) in [(si + sec(1.0), 100.0), (si + d - sec(1.0), 100.0), (si + d, 0.0)] {
            p.set_at(t, ParamValue::Float(v));
        }
        Ok(())
    })
    .unwrap();
    s.execute("graphics.setResponsiveTime", json!({"clip": c.0, "introSeconds": 1, "outroSeconds": 1})).unwrap();
    // opacity (0..100) at clip-relative `u` seconds, or `u` seconds before the clip end
    let op = |s: &Session, u: f64| {
        let it = item(s, c);
        let sp = item_layer_specs(&it, it.source_in + sec(u), canvas(s));
        (sp[0].1.transform.opacity * 100.0) as f64
    };
    let op_end = |s: &Session, before: f64| {
        let it = item(s, c);
        let d = it.duration;
        let sp = item_layer_specs(&it, it.source_in + d - sec(before), canvas(s));
        (sp[0].1.transform.opacity * 100.0) as f64
    };
    let near = |a: f64, b: f64| (a - b).abs() < 1e-3;
    let d0 = item(&s, c).duration;
    assert!(near(op(&s, 0.5), 50.0));
    assert!(near(op_end(&s, 0.5), 50.0));
    // extend by 150 frames: the intro and outro keep their timing, the middle holds
    let rate = s.sequence_rate();
    s.execute("timeline.trim", json!({"clip": c.0, "edge": "out", "deltaFrames": 150})).unwrap();
    assert_eq!(item(&s, c).duration, d0 + rate.tick_of(150));
    assert!(near(op(&s, 0.5), 50.0));
    assert!(near(op(&s, 5.0), 100.0));
    assert!(near(op_end(&s, 0.5), 50.0));
    assert!(near(op_end(&s, 0.25), 25.0));
    // trim the head by 60 frames: the intro plays from the new start
    s.execute("timeline.trim", json!({"clip": c.0, "edge": "in", "deltaFrames": 60})).unwrap();
    assert!(near(op(&s, 0.0), 0.0));
    assert!(near(op(&s, 0.5), 50.0));
    assert!(near(op_end(&s, 0.5), 50.0), "the outro still ends at the clip end");
    // without responsive time the head trim would have cut the fade-in
    assert!(s.execute("graphics.setResponsiveTime", json!({"clip": c.0, "introSeconds": 30})).is_err());
}

#[test]
fn rolls_at_exact_times() {
    let mut s = demo("gt-roll");
    let c = clip_of(&s.execute("graphics.newShape", json!({"shape": "rectangle", "position": [960, 540], "size": [200, 100], "seconds": 4})).unwrap());
    s.execute("graphics.setRoll", json!({"clip": c.0, "mode": "roll", "startOffScreen": true, "endOffScreen": true, "prerollFrames": 0})).unwrap();
    let (w, h) = canvas(&s);
    let top = |s: &Session, u: Tick| {
        let it = item(s, c);
        layer_bounds(&item_layer_specs(&it, it.source_in + u, (w, h))[0].1)[1]
    };
    let d = item(&s, c).duration;
    // starts with its top on the frame bottom, ends with its bottom on the frame top: travel = h + 100
    assert!((top(&s, Tick::ZERO) - h as f64).abs() < 1e-6);
    assert!((top(&s, d) - (-100.0)).abs() < 1e-6);
    assert!((top(&s, Tick(d.0 / 4)) - (h as f64 - (h as f64 + 100.0) / 4.0)).abs() < 1e-6);
    // ease in / out
    s.execute("graphics.setRoll", json!({"clip": c.0, "easeInSeconds": 1, "easeOutSeconds": 1})).unwrap();
    let u = Tick::from_seconds_f64(0.5);
    let v = 1.0 / (d.seconds() - 1.0);
    let want = h as f64 - (h as f64 + 100.0) * v * 0.25 / 2.0;
    assert!((top(&s, u) - want).abs() < 1e-6, "{} vs {want}", top(&s, u));
    s.execute("graphics.setRoll", json!({"clip": c.0, "mode": "off"})).unwrap();
    assert!((top(&s, u) - 490.0).abs() < 1e-6);
    assert!(s.execute("graphics.setRoll", json!({"clip": c.0, "mode": "sideways"})).is_err());
}

#[test]
fn pins_follow_text_growth() {
    let mut s = demo("gt-pins");
    let c = clip_of(&s.execute("graphics.newText", json!({"text": "Hi", "position": [300, 500], "size": 80})).unwrap());
    s.execute("graphics.newShape", json!({"shape": "rectangle", "clip": c.0, "position": [330, 470], "size": [200, 120]})).unwrap();
    s.execute("graphics.arrangeLayer", json!({"clip": c.0, "layer": 1, "to": "back"})).unwrap();
    // box (layer 0) pinned to the text (layer 1) on all edges
    s.execute("graphics.pin", json!({"clip": c.0, "layer": 0, "to": 1})).unwrap();
    let boxes = |s: &mut Session| {
        let l = s.execute("graphics.list", json!({"clip": c.0})).unwrap();
        let q = |i: usize| {
            let v: Vec<f64> = l["layers"][i]["quad"].as_array().unwrap().iter().flat_map(|p| [p[0].as_f64().unwrap(), p[1].as_f64().unwrap()]).collect();
            [v[0], v[1], v[4], v[5]]
        };
        (q(0), q(1))
    };
    let (b0, t0) = boxes(&mut s);
    let gap = [b0[0] - t0[0], b0[1] - t0[1], b0[2] - t0[2], b0[3] - t0[3]];
    s.execute("graphics.setText", json!({"clip": c.0, "layer": 1, "text": "Hello, responsive world"})).unwrap();
    let (b1, t1) = boxes(&mut s);
    assert!(t1[2] > t0[2] + 300.0, "the text grew");
    for k in 0..4 {
        assert!((b1[k] - t1[k] - gap[k]).abs() < 1e-3, "edge {k}: {b1:?} {t1:?} {gap:?}");
    }
    // move the text: the box follows; unpin
    s.execute("graphics.set", json!({"clip": c.0, "layer": 1, "props": {"position": [100, 300]}})).unwrap();
    let (b2, t2) = boxes(&mut s);
    assert!((b2[0] - t2[0] - gap[0]).abs() < 1e-3);
    s.execute("graphics.pin", json!({"clip": c.0, "layer": 0, "to": "none"})).unwrap();
    let list = s.execute("graphics.list", json!({"clip": c.0})).unwrap();
    assert!(list["layers"][0]["pin"].is_null());
    assert!(s.execute("graphics.pin", json!({"clip": c.0, "layer": 0, "to": 0})).is_err(), "not to itself");
}

#[test]
fn character_stroke_sizes_and_switches_do_not_change_the_layer() {
    let mut s = demo("gt-char-stroke-size");
    let c = clip_of(&s.execute("graphics.newText", json!({"text": "甲12乙"})).unwrap());
    let before = item(&s, c);
    let style = json!({"stroke": true, "strokeWidth": 24, "strokeType": "inner", "stroke2": false, "stroke2Width": 36, "stroke2Type": "center"});
    let result = s.execute("graphics.setCharStyle", json!({"clip": c.0, "start": 1, "end": 3, "style": style})).unwrap();
    assert_eq!(
        result["styles"],
        json!([{"start": 1, "end": 3, "stroke": true, "strokeWidth": 24.0, "strokeType": 2,
        "stroke2": false, "stroke2Width": 36.0, "stroke2Type": 1}])
    );
    let after = item(&s, c);
    for (a, b) in after.effects.iter().zip(&before.effects) {
        assert_eq!(a.params, b.params, "layer parameters stay unchanged");
    }
    assert_eq!(serde_json::from_str::<TrackItem>(&serde_json::to_string(&after).unwrap()).unwrap(), after);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(item(&s, c), before);
    s.execute("edit.redo", json!({})).unwrap();
    assert_eq!(item(&s, c), after);
    let path = tmp_dir("gt-char-stroke-size-save").join("stroke-sizes.fcproj");
    s.execute("file.saveAs", json!({"path": path})).unwrap();
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path": path})).unwrap();
    assert_eq!(item(&reopened, c).effects, after.effects);
}

#[test]
fn character_stroke_sizes_and_types_reject_invalid_values_atomically() {
    let mut s = demo("gt-char-stroke-size-invalid");
    let c = clip_of(&s.execute("graphics.newText", json!({"text": "1234"})).unwrap());
    let before = item(&s, c);
    let history = s.execute("history.list", json!({})).unwrap();
    for key in ["strokeWidth", "stroke_width", "stroke2Width", "stroke2_width"] {
        for value in [json!(null), json!("wide"), json!(-1), json!(1001), json!(1e300)] {
            assert!(s.execute("graphics.setCharStyle", json!({"clip": c.0, "style": {key: value}})).is_err());
            assert_eq!(item(&s, c), before);
        }
    }
    for key in ["stroke", "stroke2", "strokeType", "stroke2Type"] {
        for value in [json!(null), json!("invalid"), json!(-1), json!(3)] {
            assert!(s.execute("graphics.setCharStyle", json!({"clip": c.0, "style": {key: value}})).is_err());
            assert_eq!(item(&s, c), before);
        }
    }
    assert_eq!(s.execute("history.list", json!({})).unwrap(), history);
}

#[test]
fn character_stroke_colours_are_local_undoable_and_persistent() {
    let mut s = demo("gt-char-strokes");
    let c = clip_of(&s.execute("graphics.newText", json!({"text": "甲12乙"})).unwrap());
    s.execute("graphics.setCharStyle", json!({"clip": c.0, "start": 1, "end": 3, "style": {"color": "#ffff00"}})).unwrap();
    let before = item(&s, c);
    let styled = s
        .execute(
            "graphics.setCharStyle",
            json!({
                "clip": c.0, "start": 1, "end": 3,
                "style": {"strokeColor": "#ff0000", "stroke2Color": "#0000ff"}
            }),
        )
        .unwrap()["styles"]
        .clone();
    assert_eq!(
        styled,
        json!([{
            "start": 1, "end": 3, "fill": [1.0, 1.0, 0.0, 1.0], "strokeColor": [1.0, 0.0, 0.0, 1.0], "stroke2Color": [0.0, 0.0, 1.0, 1.0]
        }])
    );
    let after = item(&s, c);
    assert_eq!(after.effects[0].params, before.effects[0].params, "layer appearance is unchanged");
    let saved = serde_json::to_string(&after).unwrap();
    assert_eq!(serde_json::from_str::<TrackItem>(&saved).unwrap(), after);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(item(&s, c), before);
    s.execute("edit.redo", json!({})).unwrap();
    assert_eq!(item(&s, c), after);
    let path = tmp_dir("gt-char-strokes-save").join("strokes.fcproj");
    s.execute("file.saveAs", json!({"path": path})).unwrap();
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path": path})).unwrap();
    assert_eq!(item(&reopened, c).effects, after.effects, "project files preserve both stroke colours");
    s.execute("graphics.setText", json!({"clip": c.0, "text": "新甲12乙"})).unwrap();
    let runs = s.execute("graphics.list", json!({"clip": c.0})).unwrap()["layers"][0]["styles"].clone();
    assert_eq!((runs[0]["start"].as_u64(), runs[0]["end"].as_u64()), (Some(2), Some(4)));
    s.execute("graphics.setCharStyle", json!({"clip": c.0, "clear": true})).unwrap();
    assert_eq!(s.execute("graphics.list", json!({"clip": c.0})).unwrap()["layers"][0]["styles"], json!([]));
}

#[test]
fn character_stroke_colours_reject_invalid_input_without_edits() {
    let mut s = demo("gt-char-strokes-invalid");
    let c = clip_of(&s.execute("graphics.newText", json!({"text": "1234"})).unwrap());
    let before = item(&s, c);
    let history = s.execute("history.list", json!({})).unwrap();
    for key in ["strokeColor", "stroke_color", "stroke2Color", "stroke2_color"] {
        for colour in [json!(null), json!(true), json!("invalid"), json!([1, 2]), json!([1e300, 0, 0, 1])] {
            assert!(s.execute("graphics.setCharStyle", json!({"clip": c.0, "style": {key: colour}})).is_err(), "{key}: {colour}");
            assert_eq!(item(&s, c), before);
            assert_eq!(s.execute("history.list", json!({})).unwrap(), history);
        }
    }
}

#[test]
fn character_styles_follow_edits() {
    let mut s = demo("gt-chars");
    let c = clip_of(&s.execute("graphics.newText", json!({"text": "Hello World"})).unwrap());
    s.execute("graphics.setCharStyle", json!({"clip": c.0, "start": 6, "end": 11, "style": {"bold": true, "color": "#ff0000", "size": 140}})).unwrap();
    let st = s.execute("graphics.list", json!({"clip": c.0})).unwrap()["layers"][0]["styles"].clone();
    assert_eq!(st, json!([{"start": 6, "end": 11, "fauxBold": true, "fill": [1.0, 0.0, 0.0, 1.0], "size": 140.0}]));
    s.execute("graphics.setText", json!({"clip": c.0, "text": "Oh, Hello World"})).unwrap();
    let st = s.execute("graphics.list", json!({"clip": c.0})).unwrap()["layers"][0]["styles"].clone();
    assert_eq!((st[0]["start"].as_u64(), st[0]["end"].as_u64()), (Some(10), Some(15)));
    // the layout uses the run: the styled word is taller
    let it = item(&s, c);
    let sp = &item_layer_specs(&it, it.source_in, canvas(&s))[0].1;
    let LayerContent::Text(t) = &sp.content else { panic!() };
    let l = filmcraft_render::graphic_clip::text_layout(t);
    assert!(l.glyphs.iter().filter(|g| g.run == 1).all(|g| g.size == 140.0 && g.synth_bold));
    s.execute("graphics.setCharStyle", json!({"clip": c.0, "clear": true})).unwrap();
    assert_eq!(s.execute("graphics.list", json!({"clip": c.0})).unwrap()["layers"][0]["styles"], json!([]));
    assert!(s.execute("graphics.setCharStyle", json!({"clip": c.0, "start": 3, "end": 3, "style": {"bold": true}})).is_err());
    assert!(s.execute("graphics.setCharStyle", json!({"clip": c.0, "style": {"sparkle": true}})).is_err());
}

#[test]
fn strikethrough_per_character_and_per_layer() {
    let mut s = demo("gt-strike");
    let c = clip_of(&s.execute("graphics.newText", json!({"text": "old new"})).unwrap());
    s.execute("graphics.setCharStyle", json!({"clip": c.0, "start": 0, "end": 3, "style": {"strikethrough": true}})).unwrap();
    let st = s.execute("graphics.list", json!({"clip": c.0})).unwrap()["layers"][0]["styles"].clone();
    assert_eq!(st, json!([{"start": 0, "end": 3, "strikethrough": true}]));
    let layout = |s: &Session| {
        let it = item(s, c);
        let sp = &item_layer_specs(&it, it.source_in, canvas(s))[0].1;
        let LayerContent::Text(t) = &sp.content else { panic!() };
        filmcraft_render::graphic_clip::text_layout(t)
    };
    let l = layout(&s);
    assert_eq!(l.underline_runs, vec![1], "one stroke, over the styled word");
    assert!(l.underlines[0][2] <= l.caret(3).0 + 0.01);
    s.execute("graphics.setCharStyle", json!({"clip": c.0, "clear": true})).unwrap();
    s.execute("graphics.set", json!({"clip": c.0, "props": {"strikethrough": true}})).unwrap();
    let l = layout(&s);
    assert_eq!(l.underlines.len(), 1);
    assert!((l.underlines[0][2] - l.underlines[0][0] - l.lines[0].width).abs() < 0.01, "the whole line");
}

#[test]
fn upgrade_caption_to_graphic() {
    let mut s = demo("gt-caption");
    s.execute("captions.add", json!({"text": "Hello <i>there</i>", "seconds": 600, "durationSeconds": 2})).unwrap();
    let caps = s.execute("captions.list", json!({})).unwrap()["tracks"][0]["captions"].clone();
    let before = caps.as_array().unwrap().len();
    let cap = caps.as_array().unwrap().iter().find(|c| c["text"] == "Hello <i>there</i>").unwrap().clone();
    let r = s.execute("graphics.upgradeCaption", json!({})).unwrap();
    assert_eq!(r["upgraded"], 1);
    let c = ClipId(r["clips"][0].as_u64().unwrap());
    assert_eq!(texts(&s, c), vec!["Hello there"]);
    let it = item(&s, c);
    assert_eq!(it.start.0, cap["start"].as_i64().unwrap());
    assert_eq!(it.end().0, cap["end"].as_i64().unwrap());
    let ex = it.effects.iter().find(|e| e.effect == "graphic_text").unwrap().layer.as_ref().unwrap();
    assert_eq!((ex.runs[0].start, ex.runs[0].end, ex.runs[0].style.faux_italic), (6, 11, Some(true)));
    let after = s.execute("captions.list", json!({})).unwrap()["tracks"][0]["captions"].as_array().unwrap().len();
    assert_eq!(after, before - 1, "the caption became a graphic");
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.active_sequence().unwrap().find_item(c).is_none());
    assert_eq!(s.execute("captions.list", json!({})).unwrap()["tracks"][0]["captions"].as_array().unwrap().len(), before);
}

#[test]
fn select_all_then_upgrade_converts_every_caption() {
    let mut s = demo("gt-caption-all");
    for (i, t) in ["One", "Two", "Three"].iter().enumerate() {
        s.execute("captions.add", json!({"text": t, "seconds": 600 + 3 * i, "durationSeconds": 2})).unwrap();
    }
    let n = s.execute("captions.list", json!({})).unwrap()["tracks"][0]["captions"].as_array().unwrap().len();
    s.execute("edit.deselectAll", json!({})).unwrap();
    s.execute("edit.selectAll", json!({})).unwrap();
    assert_eq!(s.state.caption_selection.len(), n, "Select All takes the captions too");
    let r = s.execute("graphics.upgradeCaption", json!({})).unwrap();
    assert_eq!(r["upgraded"], n);
    assert!(s.execute("captions.list", json!({})).unwrap()["tracks"][0]["captions"].as_array().unwrap().is_empty());
}

#[test]
fn select_all_then_delete_removes_clips_and_captions_in_one_undo() {
    for cmd in ["edit.clear", "edit.rippleDelete"] {
        let mut s = demo("gt-caption-all-delete");
        s.execute("captions.add", json!({"text": "One", "seconds": 600, "durationSeconds": 2})).unwrap();
        let count = |s: &Session| {
            let q = s.active_sequence().unwrap();
            let clips: usize = q.all_tracks().map(|t| t.items.len()).sum();
            let caps: usize = q.caption_tracks.iter().map(|t| t.captions.len()).sum();
            (clips, caps)
        };
        let before = count(&s);
        assert!(before.0 > 0 && before.1 > 0);
        s.execute("edit.selectAll", json!({})).unwrap();
        s.execute(cmd, json!({})).unwrap();
        assert_eq!(count(&s), (0, 0), "{cmd}: one Delete takes clips and captions");
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(count(&s), before, "{cmd}: one undo restores both");
    }
}

#[test]
fn select_all_then_delete_with_a_caption_inside_a_deleted_clip_and_a_locked_track() {
    for cmd in ["edit.clear", "edit.rippleDelete"] {
        // a caption lying inside the clips: the clip ripple takes it before the caption delete runs
        let mut s = demo("gt-caption-inside-delete");
        s.execute("captions.add", json!({"text": "Inside", "seconds": 1, "durationSeconds": 2})).unwrap();
        s.execute("edit.selectAll", json!({})).unwrap();
        assert!(!s.state.caption_selection.is_empty());
        s.execute(cmd, json!({})).unwrap();
        let q = s.active_sequence().unwrap();
        assert_eq!(q.all_tracks().map(|t| t.items.len()).sum::<usize>(), 0, "{cmd}: clips gone");
        assert_eq!(q.caption_tracks.iter().map(|t| t.captions.len()).sum::<usize>(), 0, "{cmd}: caption gone");
        assert!(s.state.caption_selection.is_empty());
        s.execute("edit.undo", json!({})).unwrap();
        assert!(s.active_sequence().unwrap().all_tracks().any(|t| !t.items.is_empty()), "{cmd}: one undo restores");
        // a caption on a locked track stays, and stays selected; the clips still go
        let mut s = demo("gt-caption-locked-delete");
        s.execute("captions.add", json!({"text": "Locked", "seconds": 600, "durationSeconds": 2})).unwrap();
        s.execute("captions.setTrack", json!({"track": "C1", "locked": true})).unwrap();
        s.execute("edit.selectAll", json!({})).unwrap();
        let caps = s.state.caption_selection.clone();
        s.execute(cmd, json!({})).unwrap();
        let q = s.active_sequence().unwrap();
        assert_eq!(q.all_tracks().map(|t| t.items.len()).sum::<usize>(), 0, "{cmd}: the clips go");
        assert_eq!(q.caption_tracks.iter().map(|t| t.captions.len()).sum::<usize>(), caps.len(), "{cmd}: the locked caption stays");
        assert_eq!(s.state.caption_selection, caps);
    }
}

#[test]
fn explicit_clip_deletion_keeps_selected_captions_and_rejects_invalid_targets() {
    for cmd in ["edit.clear", "edit.rippleDelete"] {
        let mut s = demo("gt-caption-explicit-delete");
        s.execute("captions.add", json!({"text": "Keep me", "seconds": 600, "durationSeconds": 2})).unwrap();
        s.execute("edit.selectAll", json!({})).unwrap();
        let captions = s.state.caption_selection.clone();
        let clips = s.state.selection.clone();
        let count = s.active_sequence().unwrap().caption_tracks.iter().map(|t| t.captions.len()).sum::<usize>();
        for target in [json!({"clip": null}), json!({"clips": []}), json!({"clips": [u64::MAX]})] {
            let before = s.project.clone();
            assert!(s.execute(cmd, target).is_err());
            assert!(std::sync::Arc::ptr_eq(&before, &s.project));
            assert_eq!(s.state.caption_selection, captions);
            assert_eq!(s.state.selection, clips);
        }
        s.execute(cmd, json!({"clips": clips.iter().map(|c| c.0).collect::<Vec<_>>()})).unwrap();
        assert_eq!(s.active_sequence().unwrap().caption_tracks.iter().map(|t| t.captions.len()).sum::<usize>(), count);
        assert_eq!(s.state.caption_selection, captions, "explicit clip targets leave captions selected");
    }
}

#[test]
fn caption_font_style_is_upgraded_listed_and_replaced() {
    let mut s = demo("gt-caption-font");
    s.execute("captions.add", json!({"text": "Styled", "seconds": 600, "durationSeconds": 2})).unwrap();
    s.execute("captions.setStyle", json!({"font": "Inter", "fontStyle": "Medium"})).unwrap();
    let used = s.execute("graphics.fonts.used", json!({})).unwrap().to_string();
    assert!(used.contains("Medium"), "{used}");
    // a style-specific replacement skips other styles and moves this one
    s.execute("file.replaceFonts", json!({"from": {"family": "Inter", "style": "Bold"}, "to": "Noto Serif"})).unwrap();
    assert_eq!(s.active_sequence().unwrap().caption_tracks[0].style.font, "Inter");
    // upgrading carries the style onto the graphic's text
    let r = s.execute("graphics.upgradeCaption", json!({})).unwrap();
    let it = item(&s, ClipId(r["clips"][0].as_u64().unwrap()));
    let e = it.effects.iter().find(|e| e.effect == "graphic_text").unwrap();
    assert_eq!(e.param("font_style").unwrap().value, ParamValue::Text("Medium".into()));
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("file.replaceFonts", json!({"from": {"family": "Inter", "style": "Medium"}, "to": {"family": "Noto Serif", "style": "Bold"}})).unwrap();
    let st = &s.active_sequence().unwrap().caption_tracks[0].style;
    assert_eq!((st.font.as_str(), st.font_style.as_str()), ("Noto Serif", "Bold"));
}

#[test]
fn source_graphics_share_edits() {
    let mut s = demo("gt-source");
    let c = clip_of(&s.execute("graphics.newText", json!({"text": "Shared"})).unwrap());
    let r = s.execute("graphics.upgradeToSourceGraphic", json!({"clip": c.0})).unwrap();
    let item_id = r["item"].as_u64().unwrap();
    assert!(s.execute("graphics.upgradeToSourceGraphic", json!({"clip": c.0})).is_err());
    // a second instance from the project item
    let v1 = s.active_sequence().unwrap().find_item(c).unwrap().0;
    s.execute("timeline.place", json!({"item": item_id, "track": v1.0, "time": Tick::from_seconds_f64(700.0).0})).unwrap();
    let c2 = s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).find(|i| i.item.0 == item_id && i.id != c).unwrap().id;
    assert_eq!(texts(&s, c2), vec!["Shared"]);
    s.execute("graphics.setText", json!({"clip": c2.0, "text": "Edited once"})).unwrap();
    assert_eq!(texts(&s, c), vec!["Edited once"], "the other instance follows");
    s.execute("graphics.set", json!({"clip": c.0, "props": {"size": 60}})).unwrap();
    let size = |s: &Session, cl: ClipId| item(s, cl).effects.iter().find(|e| e.effect == "graphic_text").unwrap().params["size"].value.clone();
    assert_eq!(size(&s, c2), ParamValue::Float(60.0));
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(size(&s, c2), size(&s, c), "undo restores both");
    assert_ne!(size(&s, c2), ParamValue::Float(60.0));
    // new plain graphics do not reuse the source graphic's item
    let c3 = clip_of(&s.execute("graphics.newText", json!({"text": "Plain", "seconds": 1, "time": Tick::from_seconds_f64(800.0).0})).unwrap());
    assert_ne!(item(&s, c3).item.0, item_id);
}

/// Sync takes the layers from the clip the command edited, not from an instance that already
/// differed from the master for another reason.
#[test]
fn applying_a_preset_to_one_instance_syncs_that_instance() {
    let mut s = demo("gt-sync-edited");
    let c = clip_of(&s.execute("graphics.newText", json!({"text": "Shared"})).unwrap());
    let item_id = s.execute("graphics.upgradeToSourceGraphic", json!({"clip": c.0})).unwrap()["item"].as_u64().unwrap();
    let v1 = s.active_sequence().unwrap().find_item(c).unwrap().0;
    s.execute("timeline.place", json!({"item": item_id, "track": v1.0, "time": Tick::from_seconds_f64(700.0).0})).unwrap();
    let c2 = s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).find(|i| i.item.0 == item_id && i.id != c).unwrap().id;
    // an earlier edit outside the shared-layer path leaves the second instance different
    s.execute("effects.setParam", json!({"clip": c2.0, "effect": "graphic_text", "param": "size", "value": 44.0})).unwrap();
    let p = clip_of(&s.execute("graphics.newText", json!({"text": "Preset", "time": Tick::from_seconds_f64(800.0).0})).unwrap());
    s.execute("graphics.set", json!({"clip": p.0, "props": {"size": 60}})).unwrap();
    let pi = item(&s, p).effects.iter().position(|e| e.effect == "graphic_text").unwrap();
    s.execute("presets.save", json!({"clip": p.0, "name": "text preset", "keyframes": "none", "effects": [pi]})).unwrap();
    let ci = item(&s, c).effects.iter().position(|e| e.effect == "graphic_text").unwrap();
    s.execute("presets.applyEffect", json!({"clip": c.0, "index": ci, "preset": "text preset"})).unwrap();
    let size = |s: &Session, cl: ClipId| item(s, cl).effects.iter().find(|e| e.effect == "graphic_text").unwrap().params["size"].value.clone();
    assert_eq!(size(&s, c), ParamValue::Float(60.0), "the preset reached the clicked instance");
    assert_eq!(size(&s, c2), ParamValue::Float(60.0), "the other instance follows the edited one");
}

/// Selecting a layer of one instance isn't an edit: an edit another instance holds stays.
#[test]
fn selecting_a_layer_of_one_instance_keeps_an_edit_of_another() {
    let mut s = demo("gt-sync-select");
    let c = clip_of(&s.execute("graphics.newText", json!({"text": "Shared"})).unwrap());
    let item_id = s.execute("graphics.upgradeToSourceGraphic", json!({"clip": c.0})).unwrap()["item"].as_u64().unwrap();
    let v1 = s.active_sequence().unwrap().find_item(c).unwrap().0;
    s.execute("timeline.place", json!({"item": item_id, "track": v1.0, "time": Tick::from_seconds_f64(700.0).0})).unwrap();
    let c2 = s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).find(|i| i.item.0 == item_id && i.id != c).unwrap().id;
    s.execute("effects.setParam", json!({"clip": c2.0, "effect": "graphic_text", "param": "size", "value": 44.0})).unwrap();
    s.execute("graphics.selectLayer", json!({"clip": c.0, "layers": [0]})).unwrap();
    let size = item(&s, c2).effects.iter().find(|e| e.effect == "graphic_text").unwrap().params["size"].value.clone();
    assert_eq!(size, ParamValue::Float(44.0));
}

#[test]
fn replace_fonts_in_project() {
    let mut s = demo("gt-fonts");
    let c = clip_of(&s.execute("graphics.newText", json!({"text": "Serif", "font": "Noto Serif"})).unwrap());
    s.execute("graphics.setCharStyle", json!({"clip": c.0, "start": 0, "end": 2, "style": {"font": "Noto Serif"}})).unwrap();
    let used = s.execute("graphics.fonts.used", json!({})).unwrap();
    assert!(used.as_array().unwrap().iter().any(|f| f["family"] == "Noto Serif" && f["missing"] == false), "{used}");
    let r = s.execute("file.replaceFonts", json!({"from": "Noto Serif", "to": "JetBrains Mono"})).unwrap();
    assert_eq!(r["replaced"], 2);
    let used = s.execute("graphics.fonts.used", json!({})).unwrap();
    assert!(!used.as_array().unwrap().iter().any(|f| f["family"] == "Noto Serif"));
    s.execute("edit.undo", json!({})).unwrap();
    let used = s.execute("graphics.fonts.used", json!({})).unwrap();
    assert!(used.as_array().unwrap().iter().any(|f| f["family"] == "Noto Serif"));
}

#[test]
fn caption_formats_through_the_engine() {
    let mut s = demo("gt-capfmt");
    s.execute("captions.add", json!({"text": "One", "seconds": 1, "durationSeconds": 2})).unwrap();
    s.execute("captions.add", json!({"text": "Two\nlines", "seconds": 4, "durationSeconds": 1})).unwrap();
    let d = tmp_dir("gt-capfmt-files");
    let want = s.execute("captions.list", json!({})).unwrap()["tracks"][0]["captions"].clone();
    for ext in ["mcc", "stl", "ttml", "dfxp"] {
        let path = d.join(format!("caps.{ext}")).to_string_lossy().to_string();
        let r = s.execute("captions.export", json!({"path": path})).unwrap();
        assert_eq!(r["captions"], 2, "{ext}");
        let imp = s.execute("captions.import", json!({"path": path})).unwrap();
        assert_eq!(imp["captions"], 2, "{ext}: {imp}");
        let got = s.execute("captions.list", json!({"track": "C1"})).unwrap()["tracks"][0]["captions"].clone();
        for i in 0..2 {
            assert_eq!(got[i]["text"], want[i]["text"], "{ext}");
            assert_eq!(got[i]["in"], want[i]["in"], "{ext}");
            assert_eq!(got[i]["out"], want[i]["out"], "{ext}");
        }
    }
}

/// #188: a copied Graphic clip pastes at the playhead as a second Graphic clip.
#[test]
fn copy_paste_duplicates_a_graphic_clip() {
    let mut s = demo("gt-paste");
    let c = clip_of(&s.execute("graphics.newText", json!({"text": "Lyric", "seconds": 2})).unwrap());
    s.execute("timeline.select", json!({"clips": [c.0]})).unwrap();
    let v = s.execute("edit.copy", json!({})).unwrap();
    assert_eq!(v["copied"], 1, "{v}");
    s.execute("playhead.set", json!({"seconds": 620})).unwrap();
    s.execute("edit.paste", json!({})).unwrap();
    let q = s.active_sequence().unwrap();
    let pasted: Vec<&TrackItem> = q.all_tracks().flat_map(|t| t.items.iter()).filter(|i| i.id != c && i.item == item(&s, c).item).collect();
    assert_eq!(pasted.len(), 1, "one copy");
    assert!((pasted[0].start.seconds() - 620.0).abs() < 0.05, "at the playhead: {:?}", pasted[0].start);
    assert_eq!(texts(&s, pasted[0].id), vec!["Lyric".to_string()]);
}

#[test]
fn character_style_drag_merges_only_its_target_and_range() {
    let mut s = demo("gt-char-drag");
    let c = clip_of(&s.execute("graphics.newText", json!({"text":"Alpha Bravo"})).unwrap());
    let before = s.project.clone();
    let n = s.history.undo.len();
    for i in 0..8 {
        s.execute("graphics.setCharStyle", json!({"clip":c.0,"start":0,"end":5,"style":{"size":105+i*5},"merge":true,"begin":i==0})).unwrap();
    }
    assert_eq!(s.history.undo.len(), n + 1, "one drag, one undo step");
    let after = s.project.clone();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(*s.project, *before);
    s.execute("edit.redo", json!({})).unwrap();
    assert_eq!(*s.project, *after);
    s.execute("graphics.setCharStyle", json!({"clip":c.0,"start":0,"end":5,"style":{"size":150},"merge":true,"begin":true})).unwrap();
    assert_eq!(s.history.undo.len(), n + 2, "a new gesture on the same range starts a new step");
    s.execute("graphics.setCharStyle", json!({"clip":c.0,"start":6,"end":11,"style":{"size":160},"merge":true})).unwrap();
    assert_eq!(s.history.undo.len(), n + 3, "another character range does not merge");
    let before = s.project.clone();
    assert!(s.execute("graphics.setCharStyle", json!({"clip":c.0,"start":3,"end":3,"style":{"size":170},"merge":true})).is_err());
    assert_eq!(*s.project, *before);
    assert_eq!(s.history.undo.len(), n + 3, "an invalid edit adds no undo step");
}

#[test]
fn character_style_merge_preserves_default_calls_and_separate_clips() {
    let mut s = demo("gt-char-merge-targets");
    let a = clip_of(&s.execute("graphics.newText", json!({"text":"First", "newClip":true})).unwrap());
    let b = clip_of(&s.execute("graphics.newText", json!({"text":"Other", "newClip":true})).unwrap());
    assert_ne!(a, b);
    let n = s.history.undo.len();
    for c in [a, b] {
        s.execute("graphics.setCharStyle", json!({"clip":c.0,"start":0,"end":5,"style":{"size":120},"merge":true})).unwrap();
    }
    assert_eq!(s.history.undo.len(), n + 2, "distinct clips do not merge");
    for size in [130, 140] {
        s.execute("graphics.setCharStyle", json!({"clip":b.0,"style":{"size":size}})).unwrap();
    }
    assert_eq!(s.history.undo.len(), n + 4, "default calls retain separate undo steps");
    let added = s.execute("graphics.newText", json!({"clip":b.0,"text":"Layer"})).unwrap();
    assert_eq!(clip_of(&added), b);
    let n = s.history.undo.len();
    for layer in [0, 1] {
        s.execute("graphics.setCharStyle", json!({"clip":b.0,"layer":layer,"start":0,"end":5,"style":{"size":150},"merge":true})).unwrap();
    }
    assert_eq!(s.history.undo.len(), n + 2, "distinct layers do not merge");
}

/// Issue #3094: a gradient stop set as `#rrggbbaa` keeps its opacity.
#[test]
fn gradient_stop_keeps_its_alpha() {
    let mut s = demo("gt-gradient-alpha");
    let c = clip_of(&s.execute("graphics.newText", json!({"text": "G"})).unwrap());
    s.execute("graphics.set", json!({"clip": c.0, "props": {"gradient_start": "#ff000080", "gradient_end": "#0000ff"}})).unwrap();
    let it = item(&s, c);
    let col = |id: &str| it.effects.iter().find_map(|e| e.params.get(id)).and_then(|p| p.value.as_color());
    let start = col("gradient_start").unwrap();
    assert!((start[3] - 128.0 / 255.0).abs() < 1e-3, "{start:?}");
    assert_eq!(col("gradient_end").unwrap()[3], 1.0);
}

/// Remove works on library entries only, and a key that names two of them removes neither.
#[test]
fn remove_picks_one_library_file_and_never_a_path_outside_it() {
    let mut s = demo("gt-remove");
    let c = clip_of(&s.execute("graphics.newText", json!({"text": "Headline", "position": [200, 900]})).unwrap());
    let r =
        s.execute("graphics.template.export", json!({"clip": c.0, "name": "Dup", "controls": [{"layer": 0, "param": "text", "name": "Headline"}]})).unwrap();
    let path = std::path::PathBuf::from(r["path"].as_str().unwrap());
    let twin = path.with_file_name("twin.fcgt");
    std::fs::copy(&path, &twin).unwrap();
    // two files claim the id: the id removes neither
    let e = s.execute("graphics.template.remove", json!({"template": "user:dup"})).unwrap_err().to_string();
    assert!(e.contains("more than one"), "{e}");
    assert!(path.exists() && twin.exists());
    // a path outside the library is not a library template
    let outside = tmp_dir("gt-remove-outside").join("elsewhere.fcgt");
    std::fs::copy(&path, &outside).unwrap();
    assert!(s.execute("graphics.template.remove", json!({"template": outside.to_string_lossy()})).is_err());
    assert!(outside.exists());
    // a library file is removed by its own path
    s.execute("graphics.template.remove", json!({"template": twin.to_string_lossy()})).unwrap();
    assert!(!twin.exists() && path.exists());
    s.execute("graphics.template.remove", json!({"template": "user:dup"})).unwrap();
    assert!(!path.exists());
}

/// A drag's values (`merge` with the gesture's key, `begin` on its first) fold into one undo step for the template
/// properties, the responsive time and the roll options; one undo restores the value before the drag. A change
/// without `merge` stays its own step.
#[test]
fn gesture_edits_of_template_time_and_roll_are_one_undo_step() {
    let mut s = demo("gt-gesture");
    let id = s.execute("graphics.template.list", json!({"source": "builtin"})).unwrap()[0]["id"].as_str().unwrap().to_string();
    let c = clip_of(&s.execute("graphics.template.apply", json!({"template": id})).unwrap());
    let control = s.execute("graphics.template.controls", json!({"clip": c.0})).unwrap()["controls"][0].clone();
    let value = |s: &mut Session| s.execute("graphics.template.controls", json!({"clip": c.0})).unwrap()["controls"][0]["value"].clone();
    let original = value(&mut s);
    let undo = s.history.undo.len();
    for (n, text) in ["A", "AB", "ABC"].into_iter().enumerate() {
        s.execute("graphics.template.set", json!({"clip": c.0, "control": control["id"], "value": text, "merge": "drag", "begin": n == 0})).unwrap();
    }
    assert_eq!(s.history.undo.len(), undo + 1, "the template drag is one step");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(value(&mut s), original, "one undo restores the value before the drag");

    let intro = |s: &Session| item(s, c).graphic.as_ref().map_or(Tick::ZERO, |m| m.intro);
    let before = intro(&s);
    let undo = s.history.undo.len();
    for (n, frames) in [3, 6, 9].into_iter().enumerate() {
        s.execute("graphics.setResponsiveTime", json!({"clip": c.0, "introFrames": frames, "merge": "drag", "begin": n == 0})).unwrap();
    }
    assert_eq!(s.history.undo.len(), undo + 1, "the Intro Duration drag is one step");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(intro(&s), before);

    let ease = |s: &Session| item(s, c).graphic.as_ref().map_or(Tick::ZERO, |m| m.roll.ease_in);
    let before = ease(&s);
    let undo = s.history.undo.len();
    for (n, frames) in [2, 4, 8].into_iter().enumerate() {
        s.execute("graphics.setRoll", json!({"clip": c.0, "easeInFrames": frames, "merge": "drag", "begin": n == 0})).unwrap();
    }
    assert_eq!(s.history.undo.len(), undo + 1, "the roll drag is one step");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(ease(&s), before);

    // without `merge`, each change is its own step
    let undo = s.history.undo.len();
    s.execute("graphics.setRoll", json!({"clip": c.0, "easeInFrames": 2})).unwrap();
    s.execute("graphics.setRoll", json!({"clip": c.0, "easeInFrames": 4})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 2);
}

#[test]
fn ae_collections_use_installed_bytes_and_keep_repeat_installs_idempotent() {
    let Some(bytes) = local_template("01-lower-third.mogrt") else { return };
    let dir = tempfile::tempdir().unwrap();
    let mut s = demo("gt-stage");
    s.prefs_path = Some(dir.path().join("prefs.json"));
    let file = dir.path().join("local.mogrt");
    std::fs::write(&file, bytes).unwrap();
    let (entry, bytes) = super::mogrt::load(&s, file.to_str().unwrap()).unwrap();
    let root = dir.path().to_str().unwrap();
    for _ in 0..2 {
        super::mogrt::stage::prepare(root, &entry, bytes.clone()).unwrap();
    }
    let installed = dir.path().join("Installed").join(entry.template.id.strip_prefix("mogrt:").unwrap());
    let manifest: Value = serde_json::from_slice(&std::fs::read(installed.join("panel.json")).unwrap()).unwrap();
    assert_eq!(manifest["id"], entry.template.id);
    assert!(installed.join("source").join(manifest["project"].as_str().unwrap()).is_file());
}

#[test]
fn legacy_title_recovery_uses_only_visible_published_premiere_text() {
    let Some(bytes) = local_template("02-native-graphic.mogrt") else { return };
    let mut source = craft_mogrt::read(bytes.into(), &Default::default()).unwrap().template;
    let recover =
        |src: &craft_mogrt::Template| super::mogrt::mapping::titles(src, "legacy", Tick::from_seconds_f64(2.), [1920, 1080]).map(|(graphic, _)| graphic);
    let title = recover(&source).unwrap();
    assert_eq!(title.template.layers.len(), 1);
    assert_eq!(title.template.controls.iter().filter(|v| v.kind.name() == "text").count(), 1);
    for i in &mut source.items {
        i.hidden = true;
    }
    assert!(recover(&source).is_none());
}

#[test]
fn premiere_container_warnings_and_unverified_controls_are_distinct() {
    let Some(bytes) = local_template("02-native-graphic.mogrt") else { return };
    let mut report = craft_mogrt::read(bytes.into(), &Default::default()).unwrap();
    report.partial = true;
    let diagnostic = report.issues.first_mut().unwrap();
    diagnostic.code = craft_mogrt::IssueCode::LegacyVersion;
    assert!(super::mogrt::premiere_candidate(&report));
    report.issues.first_mut().unwrap().code = craft_mogrt::IssueCode::UnknownMember;
    assert!(super::mogrt::premiere_candidate(&report));
    report.omitted = 1;
    assert!(!super::mogrt::premiere_candidate(&report));
    report.omitted = 0;
    report.issues.first_mut().unwrap().code = craft_mogrt::IssueCode::UnknownControl;
    assert!(!super::mogrt::premiere_candidate(&report));
}

#[test]
fn premiere_render_carrier_preserves_published_controls_without_ae() {
    let Some(bytes) = local_template("02-native-graphic.mogrt") else { return };
    let source = craft_mogrt::read(bytes.into(), &Default::default()).unwrap().template;
    let build = |seconds| super::mogrt::mapping::live(&source, "premiere", Tick::from_seconds_f64(seconds), [1920, 1080]);
    assert!(build(0.).is_none());
    assert!(build(601.).is_none());
    let carrier = build(3.).unwrap().template;
    assert_eq!(carrier.controls.len(), 1);
    assert_eq!(carrier.controls[0].kind.name(), "text");
    assert!(carrier.layers[0].params.contains_key("fc_live_pp"));
    assert!(!carrier.layers[0].params.contains_key("fc_live_ae"));
    assert!(carrier.layers[0].params.contains_key(&carrier.controls[0].param));
}

#[test]
fn legacy_points_require_unambiguous_host_confirmation() {
    use craft_mogrt::{Role, Value};
    let Some(bytes) = local_template("01-lower-third.mogrt") else { return };
    let mut source = craft_mogrt::read(bytes.into(), &Default::default()).unwrap().template;
    let mut item = source.items.remove(0);
    item.role = Role::Unknown;
    item.hidden = false;
    item.id = "p".into();
    item.label = "Offset".into();
    source.items = vec![item.clone()];
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("Installed/test");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("points.json");
    let apply = |src: &mut craft_mogrt::Template| super::mogrt::stage::augment(src, dir.path().to_str().unwrap(), "mogrt:test");
    for invalid in [r#"{"p":[0]}"#, r#"{"other":[0,0]}"#, r#"{"p":[0,100001]}"#] {
        std::fs::write(&file, invalid).unwrap();
        assert!(apply(&mut source).is_none());
    }
    std::fs::write(&file, r#"{"p":[32,64]}"#).unwrap();
    item.id = "q".into();
    source.items.push(item);
    assert!(apply(&mut source).is_none());
    source.items.pop();
    source.items[0].hidden = true;
    assert!(apply(&mut source).is_none());
    source.items[0].hidden = false;
    assert!(apply(&mut source).is_some());
    assert!(matches!(source.items[0].role, Role::Editable { default: Value::Pair([32., 64.]), .. }));
    assert!(apply(&mut source).is_none());
}

#[test]
fn native_mogrt_swatch_preserves_alpha_and_invalid_batch_rolls_back() {
    let Some(bytes) = local_template("01-lower-third.mogrt") else { return };
    let dir = tempfile::tempdir().unwrap();
    let mut s = demo("gt-native-swatch");
    s.prefs_path = Some(dir.path().join("prefs.json"));
    let file = dir.path().join("source.mogrt");
    std::fs::write(&file, bytes).unwrap();
    let card = s.execute("graphics.template.install", json!({"path":file})).unwrap();
    let c = clip_of(&s.execute("graphics.template.apply", json!({"template":card["id"]})).unwrap());
    let key = card["controls"][1]["id"].as_str().unwrap();
    let swatch = |s: &mut Session| {
        let list = s.execute("graphics.template.controls", json!({"clip":c.0})).unwrap();
        list["controls"].as_array().unwrap().iter().find(|p| p["id"] == key).unwrap()["value"].clone()
    };
    for (input, expected) in [("#aabbcc40", "#aabbcc40"), ("#001122", "#00112240"), ("#445566ff", "#445566")] {
        s.execute("graphics.template.set", json!({"clip":c.0,"control":key,"value":input})).unwrap();
        assert_eq!(swatch(&mut s), expected);
    }
    let undo = s.history.undo.len();
    assert!(s.execute("graphics.template.set", json!({"clip":c.0,"values":{(key):"#102030","zzzz_missing":false}})).is_err());
    assert_eq!(s.history.undo.len(), undo);
    assert_eq!(swatch(&mut s), "#445566");
}

#[test]
fn live_control_query_uses_six_digit_rgb() {
    let mut s = demo("gt-live-rgb");
    let c = clip_of(&s.execute("graphics.newText", json!({"text":"Color"})).unwrap());
    let mut it = item(&s, c);
    let layer = it.effects.iter_mut().find(|e| filmcraft_project::graphic::is_layer(e)).unwrap();
    let mut control =
        super::TemplateControl { layer: super::layer_uid(layer), kind: super::ControlKind::Color, param: "fc_live_0".into(), ..Default::default() };
    let value = filmcraft_project::Param::new(ParamValue::Color([1., 0., 0., 0.5]));
    layer.params.insert(control.param.clone(), value.clone());
    layer.params.insert("fill_color".into(), value);
    it.graphic.get_or_insert_default().template = Some(filmcraft_project::gtemplate::TemplateLink { id: "mogrt:example".into(), ..Default::default() });
    assert_eq!(super::control_value(&it, &control, Tick::ZERO), "#ff0000");
    control.param = "fill_color".into();
    assert_eq!(super::control_value(&it, &control, Tick::ZERO), "#ff000080");
}
