//! In-memory ZIPs generated here from original test metadata and FilmCraft's
//! unmodified JetBrains Mono Regular (OFL-1.1, assets/fonts/*.attribution).
use super::{clip_of, demo, item, local_template};
use craft_zip::{Archive, Compression, Limits, Writer};
use filmcraft_project::{Project, graphic::LayerContent, gtemplate::TemplateLink};
use filmcraft_render::graphic_clip::{item_layer_specs, render_graphic_tight, template_fonts, text_layout, with_template_fonts};
use filmcraft_text::fonts::{self, JETBRAINS_MONO_REGULAR};
use filmcraft_time::Tick;
use serde_json::{Value, json};

const FACE: &str = "JetBrainsMono-Regular";

fn package(definition: Value, wrapper: Option<&[u8]>) -> Vec<u8> {
    let mut writer = Writer::new();
    writer.add("definition.json", &serde_json::to_vec(&definition).unwrap(), Compression::Stored).unwrap();
    writer.add("fonts/title.ttf", JETBRAINS_MONO_REGULAR, Compression::Stored).unwrap();
    if let Some(data) = wrapper {
        writer.add("project.prgraphic", data, Compression::Stored).unwrap();
    }
    writer.finish().unwrap()
}

#[test]
fn mogrt_embedded_font_is_private_to_its_declared_template_even_on_a_warm_cache() {
    let definition = json!({
        "apiVersion":"2.3", "authorApp":"ppro", "capsuleID":"private-font", "capsuleName":"Private font",
        "clientControls":[], "usedFontsLocalized":{"en_US":[FACE]}, "usedEffects":[]
    });
    let bytes = package(definition.clone(), None);
    let mut s = demo("gt-private-font");
    let dir = tempfile::tempdir().unwrap();
    s.prefs_path = Some(dir.path().join("prefs.json"));
    let path = dir.path().join("private.mogrt");
    std::fs::write(&path, &bytes).unwrap();
    let card = s.execute("graphics.template.install", json!({"path":path})).unwrap();
    assert_eq!(card["embeddedFonts"], json!([FACE]));
    assert_eq!(card["fontsRegistered"], 0);
    let id = card["id"].as_str().unwrap();
    let mut project = Project::new("font test");
    project.template_packages.retain_source(id, &bytes).unwrap();
    let mut unrelated = definition;
    unrelated["usedFontsLocalized"]["en_US"] = json!(["OtherFace"]);
    let unused = package(unrelated, None);
    let other_id = filmcraft_project::template_packages::package_id(&unused);
    project.template_packages.retain_source(&other_id, &unused).unwrap();
    assert!(template_fonts(&project.template_packages, &other_id).is_empty());

    let clip = clip_of(&s.execute("graphics.newText", json!({"text":"Mono","position":[20,80],"size":40})).unwrap());
    let mut title = item(&s, clip);
    title.graphic.get_or_insert_default().template = Some(TemplateLink { id: id.into(), ..Default::default() });
    let layer = title.effects.iter_mut().find(|e| e.effect == filmcraft_project::graphic::TEXT_LAYER).unwrap();
    layer.params.insert("font".into(), filmcraft_project::Param::new(filmcraft_project::ParamValue::Text(FACE.into())));
    let canvas = (320, 160);
    let specs = item_layer_specs(&title, Tick::ZERO, canvas);
    let LayerContent::Text(text) = &specs[0].1.content else { panic!("expected text") };
    let glyph = || text_layout(text).glyphs[0].face;
    let global = glyph();
    let local = with_template_fonts(&project, &title, || {
        let private = glyph();
        assert_ne!(private, global);
        assert_eq!(fonts::face(private).info.origin, "template");
        assert!(render_graphic_tight(&title, Tick::ZERO, canvas, &filmcraft_geom::Affine::IDENTITY, 320, 160).is_some());
        assert_eq!(with_template_fonts(&s.project, &title, glyph), global);
        assert_eq!(glyph(), private);
        private
    });
    assert_eq!(glyph(), global);
    assert!(!fonts::all_faces().iter().any(|f| f.id == local));
    assert!(template_fonts(&s.project.template_packages, id).is_empty());

    // The same text, even with the same template link, must not use a
    // cached private face until the project owns that package.
    s.edit_sequence("Link test title", |seq, _, _| {
        *seq.find_item_mut(clip).unwrap().1 = title;
        Ok(())
    })
    .unwrap();
    let query = json!({"clip":clip.0});
    assert_eq!(s.execute("graphics.list", query.clone()).unwrap()["layers"][0]["usesEmbeddedFont"], false);
    std::sync::Arc::make_mut(&mut s.project).template_packages = project.template_packages;
    assert_eq!(s.execute("graphics.list", query.clone()).unwrap()["layers"][0]["usesEmbeddedFont"], true);
    s.execute("graphics.setTextType", json!({"clip":clip.0,"type":"paragraph"})).unwrap();
    let paragraph = s.execute("graphics.list", query).unwrap();
    assert_eq!(paragraph["layers"][0]["usesEmbeddedFont"], true);
    assert_eq!(paragraph["layers"][0]["overflow"], false);
}

#[test]
fn mogrt_native_placement_restores_private_faces_after_library_removal() {
    // Optional second check from the pinned original T2, repacked in memory.
    // T3 is intentionally left unchanged as the external-reference fixture.
    let Some(t2) = local_template("02-native-graphic.mogrt") else { return };
    let mut zip = Archive::open(&t2, Limits { max_entries: 8, max_total_bytes: 8 << 20 }).unwrap();
    let mut definition: Value = serde_json::from_slice(&zip.read("definition.json", 1 << 20).unwrap().unwrap()).unwrap();
    definition["usedFontsLocalized"]["en_US"] = json!([FACE]);
    let wrapper = zip.read("project.prgraphic", 4 << 20).unwrap().unwrap();
    let bytes = package(definition, Some(&wrapper));
    let dir = tempfile::tempdir().unwrap();
    let mut s = demo("gt-private-placement");
    s.prefs_path = Some(dir.path().join("prefs.json"));
    let path = dir.path().join("font.mogrt");
    std::fs::write(&path, &bytes).unwrap();
    let card = s.execute("graphics.template.install", json!({"path":path})).unwrap();
    let id = card["id"].as_str().unwrap();
    let placed = s.execute("graphics.template.apply", json!({"template":id})).unwrap();
    assert_eq!(placed["privateFontCount"], 1);
    let project = dir.path().join("portable.fcproj");
    s.execute("file.saveAs", json!({"path":project})).unwrap();
    s.execute("graphics.template.remove", json!({"template":id})).unwrap();
    std::fs::remove_file(path).unwrap();
    let mut reopened = crate::Session::default();
    reopened.execute("file.open", json!({"path":project})).unwrap();
    let table = &reopened.project.template_packages;
    assert_eq!(table.original(id).unwrap(), bytes);
    assert_eq!(template_fonts(table, id).len(), 1);
}
