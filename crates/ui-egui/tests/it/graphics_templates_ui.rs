//! Essential Graphics ▸ Browse (Graphics Templates), the template properties in the Edit tab and
//! the Export As Motion Graphics Template / Replace Fonts dialogs, driven headless through the
//! control channel (like `graphics_ui.rs`). With `FILMCRAFT_UI_SHOTS=<dir>` it also renders the
//! UI with wgpu and writes PNGs there for review.

use crate::support::{Drive, builder, demo_session, driver, save_shot, start, with_shots};
use craft::host::Files;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;

driver!(Driver);

impl Driver {
    fn demo(data: &str) -> Self {
        Self::demo_with_files(data).0
    }
    fn demo_with_files(data: &str) -> (Self, std::sync::Arc<craft::host::ScriptedFiles>) {
        let mut session = demo_session();
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("filmcraft-gfx-ui-{data}-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        session.prefs_path = Some(dir.join("prefs.json"));
        let (tx, rx) = std::sync::mpsc::channel();
        let app = filmcraft_ui_egui::FilmcraftApp::new(session, &egui::Context::default()).with_control(rx);
        let files = std::sync::Arc::new(craft::host::ScriptedFiles::held());
        let host_files = files.clone();
        let harness = with_shots(builder()).build_eframe(move |cc| {
            let mut services = filmcraft_ui_egui::framework::HostServices::headless();
            services.files = host_files;
            filmcraft_ui_egui::framework::install_headless_with(&cc.egui_ctx, std::sync::Arc::new(craft::window::system::NoWindows), services);
            app
        });
        (start(Driver { harness, tx }), files)
    }
    fn shot(&mut self, name: &str) {
        save_shot(self, 8, &format!("{name}.png"));
    }
    fn clips_named(&mut self, name: &str) -> Vec<u64> {
        let q = self.exec("sequence.inspect", json!({}));
        let mut out = Vec::new();
        for t in q["video"].as_array().cloned().unwrap_or_default() {
            for c in t["items"].as_array().cloned().unwrap_or_default() {
                if c["name"] == name {
                    out.push(c["clip"].as_u64().unwrap());
                }
            }
        }
        out
    }
}

#[test]
fn browse_search_apply_and_edit_template_properties() {
    let mut d = Driver::demo("browse");
    d.exec("playhead.set", json!({"seconds": 600}));
    let tagged = d.exec("graphics.newText", json!({"text": "Tagged"}));
    d.exec("graphics.template.export", json!({"clip": tagged["clip"], "name": "Unique Sample", "tags": ["quartzneedle"]}));
    d.ok("ui.set", json!({"workspace": "Captions and Graphics"}));
    d.ok("ui.menu.invoke", json!({"id": "window.panel.EssentialGraphics"}));
    d.ok("ui.set", json!({"gfxTemplates": {"tab": "browse"}}));
    d.frames(4);
    let items = d.ids("gfxTemplates.item.");
    assert!(items.len() >= 8, "built-in templates listed: {items:?}");
    assert!(items.contains(&"gfxTemplates.item.builtin:end-credits-roll".to_string()));
    d.shot("templates-browse");
    // search narrows the list
    d.ok("ui.click", json!({"id": "gfxTemplates.search"}));
    d.ok("ui.type", json!({"text": "credits"}));
    d.frames(3);
    assert_eq!(d.ids("gfxTemplates.item."), vec!["gfxTemplates.item.builtin:end-credits-roll"]);
    d.ok("ui.click", json!({"id": "gfxTemplates.search"}));
    d.ok("ui.key", json!({"key": "Cmd+A"}));
    d.ok("ui.type", json!({"text": "quartzneedle"}));
    d.frames(3);
    assert_eq!(d.ids("gfxTemplates.item."), vec!["gfxTemplates.item.user:unique-sample"]);
    d.ok("ui.click", json!({"id": "gfxTemplates.search"}));
    d.ok("ui.key", json!({"key": "Cmd+A"}));
    // narrow again to the built-in, so the apply step below picks it from the filtered list
    d.ok("ui.type", json!({"text": "credits"}));
    d.frames(3);
    // select and apply
    d.exec("playhead.set", json!({"seconds": 300}));
    d.ok("ui.click", json!({"id": "gfxTemplates.item.builtin:end-credits-roll"}));
    d.ok("ui.click", json!({"id": "gfxTemplates.apply"}));
    d.frames(3);
    let clips = d.clips_named("End Credits – Roll");
    assert_eq!(clips.len(), 1, "applied once");
    // the Edit tab shows the template's properties; editing one runs graphics.template.set
    d.ok("ui.set", json!({"gfxTemplates": {"tab": "edit", "browser": {"filter": ""}}}));
    d.frames(3);
    let ctl = d.ids("gfxTemplates.control.");
    assert!(ctl.contains(&"gfxTemplates.control.heading".to_string()), "{ctl:?}");
    d.shot("templates-edit");
    d.ok("ui.click", json!({"id": "gfxTemplates.control.heading"}));
    d.ok("ui.key", json!({"key": "Cmd+A"}));
    d.ok("ui.type", json!({"text": "THANKS"}));
    d.frames(2);
    let c = d.exec("graphics.template.controls", json!({"clip": clips[0]}));
    assert_eq!(c["controls"][0]["value"], "THANKS", "{c}");
    // the roll options are in Responsive Design - Time (no layer selected)
    d.exec("graphics.selectLayer", json!({"clip": clips[0], "layers": []}));
    d.frames(3);
    assert!(d.ids("graphics.roll.").contains(&"graphics.roll.startOffScreen".to_string()));
    assert!(d.ids("graphics.time.").contains(&"graphics.time.intro".to_string()));
}

#[test]
fn basic_title_from_browse_creates_one_editable_text_layer() {
    let name = "Title – Basic";
    let mut d = Driver::demo("basic-title");
    d.ok("ui.set", json!({"workspace": "Captions and Graphics"}));
    d.ok("ui.menu.invoke", json!({"id": "window.panel.EssentialGraphics"}));
    d.ok("ui.set", json!({"gfxTemplates": {"tab": "browse", "category": "Titles", "browser": {"filter": "basic"}}}));
    d.frames(4);
    assert_eq!(d.ids("gfxTemplates.item."), vec!["gfxTemplates.item.builtin:title-basic"]);
    d.exec("playhead.set", json!({"seconds": 300}));
    // The card is in the accessibility tree by its name, as a selectable option of the template list (the
    // framework's tile grid owns its role, focus and keyboard), and not selected yet.
    let selected =
        |harness: &crate::support::AppHarness, on: bool| harness.query_all_by_label_contains(name).any(|node| node.accesskit_node().is_selected() == Some(on));
    assert!(selected(&d.harness, false), "the card is listed, unselected");
    d.ok("ui.click", json!({"id": "gfxTemplates.item.builtin:title-basic"}));
    d.frames(2);
    assert!(selected(&d.harness, true), "the card says it is selected");
    d.shot("basic-title-browse");
    // Apply is reached and pressed by keyboard.
    d.harness.get_by_label("Apply").focus();
    d.frames(2);
    assert!(d.harness.get_by_label("Apply").is_focused());
    d.ok("ui.key", json!({"key": "Enter"}));
    d.frames(3);

    let clips = d.clips_named(name);
    assert_eq!(clips.len(), 1, "applied once");
    let clip = clips[0];
    let graphic = d.exec("graphics.list", json!({"clip": clip}));
    let layers = graphic["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 1, "{graphic}");
    assert_eq!(layers[0]["kind"], "text", "{graphic}");
    assert_eq!(layers[0]["text"], "Title", "{graphic}");

    d.ok("ui.click", json!({"id": "gfxTemplates.control.title"}));
    d.ok("ui.key", json!({"key": "Cmd+A"}));
    d.ok("ui.type", json!({"text": "Opening title"}));
    d.frames(2);
    let edited = d.exec("graphics.list", json!({"clip": clip}));
    assert_eq!(edited["layers"][0]["text"], "Opening title", "{edited}");
}

#[test]
fn drag_template_onto_the_timeline() {
    let mut d = Driver::demo("drag");
    d.ok("ui.set", json!({"workspace": "Captions and Graphics"}));
    d.ok("ui.menu.invoke", json!({"id": "window.panel.EssentialGraphics"}));
    d.ok("ui.set", json!({"gfxTemplates": {"tab": "browse", "browser": {"filter": "tag"}}}));
    d.frames(4);
    let before = d.clips_named("Callout – Tag").len();
    d.ok("ui.drag", json!({"from": {"id": "gfxTemplates.item.builtin:callout-tag"}, "to": {"id": "timeline.tracks", "fx": 0.85, "fy": 0.08}, "steps": 16}));
    d.frames(4);
    assert_eq!(d.clips_named("Callout – Tag").len(), before + 1, "dropped on the timeline");
}

#[test]
fn export_dialog_and_install_round_trip() {
    let mut d = Driver::demo("export");
    d.exec("playhead.set", json!({"seconds": 300}));
    let r = d.exec("graphics.newText", json!({"text": "Exported Title"}));
    assert!(r["clip"].as_u64().is_some());
    // the menu item opens the dialog
    let v = d.exec("graphics.template.export", json!({}));
    assert_eq!(v["dialog"], "exportTemplate");
    d.frames(3);
    assert!(d.ids("exportTemplate.").contains(&"exportTemplate.ok".to_string()));
    let st = d.ok("ui.inspect", json!({}));
    assert!(st["dialogs"].as_array().unwrap().iter().any(|dialog| dialog["key"] == "exportTemplate"), "{st}");
    d.ok("ui.dialog.set", json!({"dialog": "top", "field": "name", "value": "UI Title"}));
    d.ok("ui.dialog.set", json!({"dialog": "top", "field": "control.0.name", "value": "Title text"}));
    d.ok("ui.click", json!({"id": "exportTemplate.ok"}));
    d.frames(3);
    let list = d.exec("graphics.template.list", json!({"source": "user"}));
    assert_eq!(list[0]["name"], "UI Title", "{list}");
    assert_eq!(list[0]["controls"][0]["kind"], "text");
    assert_eq!(list[0]["controls"][0]["name"], "Title text");
    // the new template shows in Browse
    d.ok("ui.set", json!({"workspace": "Captions and Graphics"}));
    d.ok("ui.menu.invoke", json!({"id": "window.panel.EssentialGraphics"}));
    d.ok("ui.set", json!({"gfxTemplates": {"tab": "browse", "browser": {"filter": ""}}}));
    d.frames(4);
    assert!(d.ids("gfxTemplates.item.").contains(&"gfxTemplates.item.user:ui-title".to_string()));
    // Replace Fonts dialog
    let v = d.exec("file.replaceFonts", json!({}));
    assert_eq!(v["dialog"], "replaceFonts");
    d.frames(3);
    assert!(d.ids("replaceFonts.").contains(&"replaceFonts.ok".to_string()));
    d.ok("ui.dialog.set", json!({"dialog": "top", "fields": [{"field": "from", "value": "Inter"}, {"field": "to", "value": "Noto Serif"}]}));
    d.frames(2);
    d.ok("ui.click", json!({"id": "replaceFonts.ok"}));
    d.frames(2);
    let used = d.exec("graphics.fonts.used", json!({}));
    assert!(used.as_array().unwrap().iter().any(|f| f["family"] == "Noto Serif"), "{used}");
}

/// #611: installing a file FilmCraft refuses (a ZIP — EffectCraft's template package renamed
/// to .fcgt) from the Browse panel must say why on the status bar, not do nothing.
#[test]
fn install_refused_shows_the_reason_on_the_status_bar() {
    let (mut d, files) = Driver::demo_with_files("install-refused");
    let file = std::env::temp_dir().join(format!("filmcraft-gfx-ui-zip-{}.fcgt", std::process::id()));
    std::fs::write(&file, [0x50u8, 0x4b, 0x03, 0x04]).unwrap();
    d.ok("ui.set", json!({"workspace": "Captions and Graphics"}));
    d.ok("ui.set", json!({"gfxTemplates": {"tab": "browse"}}));
    d.ok("ui.click", json!({"id": "gfxTemplates.install"}));
    files.answer_next(craft::host::Picked::Paths(vec![file.clone()])).unwrap();
    d.frames(3);
    let st = d.ok("ui.inspect", json!({}));
    let _ = std::fs::remove_file(&file);
    let msg = st["ui"]["status"].as_str().unwrap_or_default().to_lowercase();
    assert!(msg.contains("zip archive"), "the refused install left no visible reason: {:?}", st["ui"]["status"]);
}

// Local UI corpus. See craft-mogrt's T1–T4 provenance and the associated
// expected files. No unlicensed packages are included in FilmCraft.
#[test]
fn package_cards_only_offer_placement_for_supported_graphics() {
    let Some(corpus) = std::env::var_os("CRAFT_MOGRT").map(std::path::PathBuf::from) else {
        assert!(std::env::var_os("CRAFT_MOGRT_REQUIRED").is_none(), "set CRAFT_MOGRT to the private T1–T4 directory");
        return;
    };
    let (mut d, files) = Driver::demo_with_files("package-cards");
    d.ok("ui.set", json!({"workspace": "Captions and Graphics"}));
    d.ok("ui.menu.invoke", json!({"id":"window.panel.EssentialGraphics"}));
    for name in ["01-lower-third", "03-font-test", "04-no-controls", "02-native-graphic"] {
        let file = format!("{name}.mogrt");
        let path = corpus.join(&file);
        let expected = filmcraft_project::template_packages::package_id(&std::fs::read(&path).unwrap());
        let hash = expected.strip_prefix("mogrt:").unwrap();
        assert!(
            include_str!("../../../engine/src/graphic_templates/local.tsv").lines().any(|row| row.split_once('\t') == Some((hash, file.as_str()))),
            "unrecognised local package"
        );
        // A poster without a project must never produce a clip, including when
        // the original package now supports native composition placement.
        let (path, expected) = if name == "02-native-graphic" {
            (path, expected)
        } else {
            let bytes = filmcraft_testkit::without_composition(&std::fs::read(path).unwrap());
            let dir = d.app().session.prefs_path.clone().unwrap().parent().unwrap().to_owned();
            let missing = dir.join(file);
            std::fs::write(&missing, &bytes).unwrap();
            (missing, filmcraft_project::template_packages::package_id(&bytes))
        };
        d.ok("ui.set", json!({"gfxTemplates":{"tab":"browse","browser":{"filter":name}}}));
        d.frames(3);
        d.ok("ui.click", json!({"id":"gfxTemplates.install"}));
        files.answer_next(craft::host::Picked::Paths(vec![path])).unwrap();
        d.frames(4);
        let cards = d.ids("gfxTemplates.item.");
        assert_eq!(cards.len(), 1, "{name} must be discoverable by its title");
        let key = &cards[0];
        let id = key.strip_prefix("gfxTemplates.item.").unwrap();
        assert_eq!(id, expected);
        assert!(d.harness.query_all_by_label_contains(name).any(|n| n.accesskit_node().is_selected().is_some()));
        if name == "02-native-graphic" {
            d.ok("ui.drag", json!({"from":{"id":key},"to":{"id":"timeline.tracks","fx":0.85,"fy":0.08},"steps":16}));
            d.frames(5);
            let clips = d.clips_named(name);
            assert_eq!(clips.len(), 1);
            let controls = d.ids("gfxTemplates.control.");
            assert_eq!(controls.len(), 1, "drop must select the native graphic and open Edit");
            d.ok("ui.click", json!({"id":controls[0]}));
            d.ok("ui.key", json!({"key":"Cmd+A"}));
            d.ok("ui.type", json!({"text":"Edited title"}));
            d.frames(3);
            let edited = d.exec("graphics.template.controls", json!({"clip":clips[0]}));
            assert_eq!(edited["controls"][0]["value"], "Edited title");
        } else {
            d.ok("ui.click", json!({"id":key}));
            d.frames(2);
            assert!(d.harness.get_by_label("Apply").accesskit_node().is_disabled());
            d.ok("ui.drag", json!({"from":{"id":key},"to":{"id":"timeline.tracks","fx":0.85,"fy":0.08},"steps":16}));
            d.frames(3);
            assert!(d.clips_named(name).is_empty(), "a preview must never become a clip");
        }
        d.exec("graphics.template.remove", json!({"template":id}));
    }
}

#[test]
fn automatic_compositions_drop_edit_and_start_playback() {
    let Some(corpus) = std::env::var_os("CRAFT_MOGRT").map(std::path::PathBuf::from) else {
        assert!(std::env::var_os("CRAFT_MOGRT_REQUIRED").is_none());
        return;
    };
    for (name, count) in [("01-lower-third", 4), ("03-font-test", 1), ("04-no-controls", 0)] {
        let (mut d, files) = Driver::demo_with_files("mapped-compositions");
        let file = format!("{name}.mogrt");
        let path = corpus.join(&file);
        let id = filmcraft_project::template_packages::package_id(&std::fs::read(&path).unwrap());
        let hash = id.strip_prefix("mogrt:").unwrap();
        assert!(include_str!("../../../engine/src/graphic_templates/local.tsv").lines().any(|row| row.split_once('\t') == Some((hash, file.as_str()))));
        assert!(!filmcraft_engine::graphic_templates::user_templates_dir(&d.app().session).unwrap().join("Mappings").exists());
        d.ok("ui.set", json!({"workspace":"Captions and Graphics"}));
        d.ok("ui.menu.invoke", json!({"id":"window.panel.EssentialGraphics"}));
        d.ok("ui.set", json!({"gfxTemplates":{"tab":"browse","browser":{"filter":name}}}));
        d.frames(3);
        d.ok("ui.click", json!({"id":"gfxTemplates.install"}));
        files.answer_next(craft::host::Picked::Paths(vec![path])).unwrap();
        d.frames(4);
        let key = format!("gfxTemplates.item.{id}");
        d.ok("ui.drag", json!({"from":{"id":key},"to":{"id":"timeline.tracks","fx":0.85,"fy":0.08},"steps":16}));
        d.frames(5);
        let clips = d.clips_named(name);
        assert_eq!(clips.len(), 1, "{name}");
        let controls = d.ids("gfxTemplates.control.");
        let values = d.exec("graphics.template.controls", json!({"clip":clips[0]}));
        // Compound widgets also register child elements under the control key.
        let authored = values["controls"].as_array().unwrap();
        assert_eq!(authored.len(), count, "{name}");
        let mut roots: Vec<_> = controls.iter().filter(|key| key.matches('.').count() == 2).cloned().collect();
        let mut expected: Vec<_> = authored.iter().map(|c| format!("gfxTemplates.control.{}", c["id"].as_str().unwrap())).collect();
        roots.sort();
        expected.sort();
        assert_eq!(roots, expected, "{name}: {controls:?}");
        if count > 0 {
            let text_id = values["controls"][0]["id"].as_str().unwrap();
            d.ok("ui.click", json!({"id":format!("gfxTemplates.control.{text_id}")}));
            d.ok("ui.key", json!({"key":"Cmd+A"}));
            d.ok("ui.type", json!({"text":"Local edit"}));
            d.frames(3);
            let edited = d.exec("graphics.template.controls", json!({"clip":clips[0]}));
            assert_eq!(edited["controls"][0]["value"], "Local edit");
            d.ok("ui.key", json!({"key":"Enter"}));
        }
        let q = d.exec("sequence.inspect", json!({}));
        let start = q["video"].as_array().unwrap().iter().flat_map(|v| v["items"].as_array().unwrap()).find(|it| it["clip"] == clips[0]).unwrap()["start"]
            .as_i64()
            .unwrap();
        // Target the program monitor even when a text field has keyboard focus.
        d.exec("playhead.set", json!({"time":start}));
        d.ok("ui.menu.invoke", json!({"id":"playback.toggle","params":{"monitor":"program"}}));
        assert!(d.app().playback.playing, "{name}");
        d.frames(4);
        d.ok("ui.menu.invoke", json!({"id":"playback.toggle","params":{"monitor":"program"}}));
        assert!(!d.app().playback.playing, "{name}");
    }
}
