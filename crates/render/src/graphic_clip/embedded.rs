//! Resolve a package's own declared fonts from the retained original. A
//! template link alone never grants access to cached faces or library paths.
use filmcraft_project::{Project, TrackItem, template_packages::Packages};
use filmcraft_text::fonts::PrivateFonts;
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

pub fn referenced_faces(template: &craft_mogrt::Template) -> impl Iterator<Item = &craft_mogrt::EmbeddedFont> {
    template.embedded_fonts.iter().filter(|f| template.fonts.contains(&f.postscript_name))
}

fn load(packages: &Packages, id: &str) -> Option<PrivateFonts> {
    let bytes = packages.original(id)?;
    let report = craft_mogrt::read(bytes.into(), &Default::default()).ok()?;
    Some(PrivateFonts::new(referenced_faces(&report.template).map(|f| (f.postscript_name.as_str(), f.bytes.as_ref()))))
}

/// Check ownership even for a cache hit. Packages verifies the digest on
/// insertion and deserialization. Four reader-limited sets retain at most
/// 64 MiB of font data. Remember negative results separately so repeated
/// reference-only titles don't keep decompressing their original packages.
pub fn template_fonts(packages: &Packages, id: &str) -> PrivateFonts {
    if !packages.contains(id) {
        return PrivateFonts::default();
    }
    #[derive(Default)]
    struct Cache {
        faces: VecDeque<(String, PrivateFonts)>,
        empty: VecDeque<String>,
    }
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    let lock = CACHE.get_or_init(Default::default);
    {
        let mut cache = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = cache.faces.iter().position(|(key, _)| key == id)
            && let Some(entry) = cache.faces.remove(i)
        {
            let faces = entry.1.clone();
            cache.faces.push_front(entry);
            return faces;
        }
        if cache.empty.iter().any(|key| key == id) {
            return PrivateFonts::default();
        }
    }
    let faces = load(packages, id).unwrap_or_default();
    let mut cache = lock.lock().unwrap_or_else(|e| e.into_inner());
    if faces.is_empty() {
        cache.empty.push_front(id.into());
        cache.empty.truncate(4096);
    } else {
        if let Some((_, shared)) = cache.faces.iter().find(|(key, _)| key == id) {
            return shared.clone();
        }
        cache.faces.push_front((id.into(), faces.clone()));
        cache.faces.truncate(4);
    }
    faces
}

/// Keep the same scoped faces for an edit and any reflow it triggers.
pub fn item_fonts(project: &Project, item: &TrackItem) -> PrivateFonts {
    item.graphic.as_ref().and_then(|meta| meta.template.as_ref()).map(|link| template_fonts(&project.template_packages, &link.id)).unwrap_or_default()
}

pub fn with_template_fonts<T>(project: &Project, item: &TrackItem, draw: impl FnOnce() -> T) -> T {
    item_fonts(project, item).draw(draw)
}
