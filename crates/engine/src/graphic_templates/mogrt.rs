//! The library side of FilmCraft #3453 and EffectCraft #1542.
//! Only craft-mogrt may interpret the package. A poster is for browsing, never playback.

use std::io::{Cursor, ErrorKind};
use std::sync::Arc;

use filmcraft_project::gtemplate::GraphicsTemplate;
use filmcraft_time::{TICKS_PER_SECOND, Tick};
use image::{ImageFormat, ImageReader, Limits, RgbaImage};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{LibraryEntry, entry_json, library_changed, thumbnail_dimensions, user_templates_dir};
use crate::{EngineError, Result, Session};

const MAX_BYTES: u64 = 64 << 20;

/// Projection of the approved reader contract. Keep the full package out of the UI cache.
struct Metadata {
    name: String,
    canvas: Option<[u32; 2]>,
    duration: Option<(u64, u64)>,
    thumbnail_png: Option<Arc<[u8]>>,
    issues: Vec<String>,
    omitted: u32,
}

// Temporary boundary until the craft-libs pin includes craft-mogrt. Never treat a filename,
// ZIP signature or a preview image as evidence that a package is valid.
fn inspect(bytes: Arc<[u8]>) -> Result<Metadata> {
    #[cfg(test)]
    if bytes.as_ref() == super::tests::STUB_PACKAGE {
        let png = filmcraft_export::encode_png([255, 0, 0, 255].repeat(8), 4, 2).map_err(|e| EngineError::Other(e.to_string()))?;
        return Ok(Metadata {
            name: "Card / name".into(),
            canvas: Some([1920, 1080]),
            duration: Some((15, 2)),
            thumbnail_png: Some(png.into()),
            issues: vec!["UnknownControl".into()],
            omitted: 0,
        });
    }
    drop(bytes);
    Err(EngineError::Other("The .mogrt package reader is unavailable in this build.".into()))
}

#[derive(Debug, Clone)]
pub(super) struct Package {
    poster: Option<Arc<RgbaImage>>,
    issues: Vec<String>,
    omitted: u32,
}

impl Package {
    pub(super) fn preview(&self, width: u32) -> Option<(u32, u32, Vec<u8>)> {
        let image = self.poster.as_deref()?;
        let (w, h) = thumbnail_dimensions([image.width(), image.height()], width);
        let rgba = image::imageops::resize(image, w, h, image::imageops::FilterType::Triangle);
        Some((w, h, rgba.into_raw()))
    }

    pub(super) fn json(&self, entry: &LibraryEntry) -> Value {
        let t = &entry.template;
        let duration = (t.duration > Tick::ZERO).then_some(t.duration);
        json!({
            "id": t.id, "name": t.name, "category": t.category, "source": "user", "path": entry.path,
            "format": "mogrt", "canvas": (!t.canvas.contains(&0)).then_some(t.canvas),
            "duration": duration.map(|d| d.0), "seconds": duration.map(|d| d.seconds()),
            "thumbnail": self.poster.is_some(), "partial": true, "canApply": false,
            "issues": self.issues, "omitted": self.omitted, "fontsRegistered": 0,
        })
    }
}

fn poster(bytes: &[u8]) -> Option<Arc<RgbaImage>> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(32 << 20);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    Some(Arc::new(image.thumbnail(512, 512).into_rgba8()))
}

fn duration((n, d): (u64, u64)) -> Option<Tick> {
    let ticks = (u128::from(n) * TICKS_PER_SECOND as u128).checked_div(u128::from(d))?;
    i64::try_from(ticks).ok().filter(|ticks| *ticks > 0).map(Tick)
}

pub(super) fn load(s: &Session, path: &str) -> Result<(LibraryEntry, Arc<[u8]>)> {
    let bytes: Arc<[u8]> = s.services.read_file_bounded(path, MAX_BYTES).map_err(|e| EngineError::Other(format!("Cannot read .mogrt ({})", e.kind())))?.into();
    let metadata = inspect(Arc::clone(&bytes))?;
    let mut issues = metadata.issues;
    let poster = metadata.thumbnail_png.as_deref().and_then(poster);
    if poster.is_none() {
        issues.push("PosterUnavailable".into());
    }
    let duration = metadata.duration.and_then(duration);
    if duration.is_none() {
        issues.push("DurationUnavailable".into());
    }
    issues.push("PlacementUnsupported".into());
    let template = GraphicsTemplate {
        id: format!("mogrt:{:x}", Sha256::digest(bytes.as_ref())),
        name: metadata.name,
        category: "My Templates".into(),
        duration: duration.unwrap_or(Tick::ZERO),
        canvas: metadata.canvas.unwrap_or_default(),
        format: "mogrt".into(),
        ..Default::default()
    };
    let package = Package { poster, issues, omitted: metadata.omitted };
    Ok((LibraryEntry { template, path: Some(path.to_string()), package: Some(package) }, bytes))
}

pub(super) fn install(s: &mut Session, path: &str) -> Result<Value> {
    let (mut entry, bytes) = load(s, path)?;
    let dir = user_templates_dir(s).ok_or_else(|| EngineError::Other("No data directory for templates".into()))?;
    let destination = dir.join(format!("{}.mogrt", entry.template.id.trim_start_matches("mogrt:"))).to_string_lossy().into_owned();
    match s.services.write_file_new(&destination, &bytes) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists && s.services.read_file_bounded(&destination, MAX_BYTES).is_ok_and(|b| b == bytes.as_ref()) => {}
        Err(e) => return Err(EngineError::Other(format!("Cannot install .mogrt ({})", e.kind()))),
    }
    entry.path = Some(destination);
    library_changed(s);
    s.toast(format!("Installed \"{}\" for browsing only. Timeline placement is unsupported.", entry.template.name));
    Ok(entry_json(&entry))
}
