//! Per-render face lookup for a template's own text. Never add a package
//! face to the global database or use it for unrelated fallback glyphs.
use super::{Arc, Face, FaceData, FaceId, OnceLock, Resolved, info_from, read_faces_bytes};
use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Default)]
pub struct PrivateFonts(Arc<Vec<(String, Arc<Face>)>>);

thread_local! {
    static CURRENT: RefCell<PrivateFonts> = RefCell::new(PrivateFonts::default());
    static RESOLVING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl PrivateFonts {
    /// Input is already preflighted by the format reader, including embedding
    /// permissions and a single, unambiguous PostScript name per file.
    pub fn new<'a>(fonts: impl Iterator<Item = (&'a str, &'a [u8])>) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(usize::MAX);
        let mut faces = Vec::new();
        for (name, bytes) in fonts {
            let mut names = read_faces_bytes(bytes).into_iter();
            let (Some(names), None) = (names.next(), names.next()) else { continue };
            // Global indices grow up. Private indices grow down and are never
            // recycled since outlines and glyph masks are cached by FaceId.
            let Ok(id) = NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| (v > usize::MAX / 2).then_some(v - 1)) else { break };
            let info = info_from(names, FaceData::Shared(Arc::new(bytes.to_vec())), "template");
            let face = Arc::new(Face { id, info, bytes: OnceLock::new(), shaper: OnceLock::new() });
            if face.font().is_some() {
                faces.push((name.to_owned(), face));
            }
        }
        Self(Arc::new(faces))
    }

    /// A complete synchronous graphic draw, including glyph rasterization.
    /// Nested renders replace and restore the outer document's faces.
    pub fn draw<T>(&self, f: impl FnOnce() -> T) -> T {
        if self.is_empty() && Self::cache_key().is_none() {
            return f();
        }
        struct Restore(PrivateFonts);
        impl Drop for Restore {
            fn drop(&mut self) {
                CURRENT.replace(std::mem::take(&mut self.0));
            }
        }
        let _restore = Restore(CURRENT.replace(self.clone()));
        f()
    }

    /// Only the title layout opts in. A caption, UI label or unrelated text
    /// task on this worker still resolves against the ordinary font database.
    pub fn layout<T>(f: impl FnOnce() -> T) -> T {
        struct Restore(bool);
        impl Drop for Restore {
            fn drop(&mut self) {
                RESOLVING.set(self.0);
            }
        }
        let _restore = Restore(RESOLVING.replace(true));
        f()
    }

    pub fn cache_key() -> Option<FaceId> {
        CURRENT.with_borrow(|fonts| fonts.0.first().map(|(_, face)| face.id))
    }

    /// Whether a shaped glyph came from this package's face set.
    pub fn contains(&self, id: FaceId) -> bool {
        self.0.iter().any(|(_, f)| f.id == id)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

pub(crate) fn layout_key() -> Option<FaceId> {
    RESOLVING.get().then(PrivateFonts::cache_key).flatten()
}

pub(super) fn face(id: FaceId) -> Option<Arc<Face>> {
    CURRENT.with_borrow(|fonts| fonts.0.iter().find(|(_, f)| f.id == id).map(|(_, f)| f.clone()))
}

pub(super) fn resolve(family: &str, style: &str) -> Option<Resolved> {
    if !RESOLVING.get() {
        return None;
    }
    CURRENT.with_borrow(|fonts| {
        let mut matches =
            fonts.0.iter().filter(|(ps, face)| ps == family && (style.eq_ignore_ascii_case("Regular") || face.info.style.eq_ignore_ascii_case(style)));
        let (_, f) = matches.next()?;
        matches.next().is_none().then_some(Resolved { face: f.id, missing: false, synth_bold: false, synth_italic: false })
    })
}
