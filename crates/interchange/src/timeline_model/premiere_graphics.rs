//! Per-placement values on a project import. Only consume the extension produced
//! by craft-prproj, never arbitrary clip metadata from another interchange format.
//! T2 demonstrates a native graphic. No cross-file template binding is inferred.

use super::{film, shared};
use crate::{NativeGraphicInput, NativeLayer, Report, native_graphic};
use filmcraft_geom::Vec2;
use std::collections::HashMap;

#[derive(serde::Deserialize)]
struct Layers {
    canvas: [u32; 2],
    layers: Vec<NativeLayer>,
}

#[derive(serde::Deserialize)]
struct Extension {
    prproj: Values,
}

#[derive(serde::Deserialize)]
pub(super) struct Values {
    text: Option<String>,
    #[serde(rename = "objectID")]
    object_id: Option<String>,
    graphic: Option<Layers>,
}

type Placements = HashMap<film::ClipId, Values>;

/// Key by the clip ID, never by template name or shared source media. The
/// mapper reserves a distinct Graphic placeholder for each placement.
pub(super) fn collect(project: &shared::Project) -> Placements {
    let mut placements = HashMap::new();
    for sequence in project.items.values().filter_map(|p| p.as_sequence()) {
        for clip in sequence.video_tracks.iter().flat_map(|track| &track.items) {
            let Some(shared::ItemKind::Uncarried { what, .. }) = project.item(clip.item).map(|source| &source.kind) else {
                continue;
            };
            if what == "Graphic"
                && let Some(ext) = clip.ext.as_deref()
                && let Ok(data) = serde_json::from_str::<Extension>(ext)
            {
                placements.insert(film::ClipId(clip.id.0), data.prproj);
            }
        }
    }
    placements
}

pub(super) fn restore(project: &mut film::Project, mut placements: Placements, report: &mut Report) {
    if placements.is_empty() {
        return;
    }
    let mut sources = Vec::new();
    for sequence in project.items.values_mut().filter_map(|p| p.as_sequence_mut()) {
        let settings = &sequence.settings;
        let frame = (settings.width, settings.height);
        for clip in sequence.video_tracks.iter_mut().flat_map(|track| &mut track.items) {
            if let Some(values) = placements.remove(&clip.id)
                && recover(clip, frame, values, report)
            {
                sources.push((clip.item, film::ItemKind::Graphic { width: frame.0, height: frame.1, rate: settings.frame_rate }));
            }
        }
    }
    for (id, kind) in sources {
        if let Some(source) = project.item_mut(id) {
            source.kind = kind;
        }
    }
}

fn recover(clip: &mut film::TrackItem, frame: (u32, u32), values: Values, report: &mut Report) -> bool {
    // Unlike a package revision this identity is local to this imported project.
    if let Some(g) = values.graphic
        && let Some(id) = values.object_id
        && let Ok(native) = native_graphic(NativeGraphicInput {
            id: format!("prproj:{id}"),
            name: clip.name.clone(),
            canvas: g.canvas,
            duration: clip.duration,
            layers: g.layers,
        })
    {
        let (layers, meta) = native.template.instantiate(frame);
        clip.effects.extend(layers);
        clip.graphic = Some(Box::new(meta));
        for warning in native.warnings {
            report.warn(warning);
        }
        return true;
    }
    // A layer label is not the title. Do not fabricate a title when Source Text is absent.
    if let Some(text) = values.text.filter(|s| !s.is_empty()) {
        let center = Vec2::new(f64::from(frame.0) * 0.5, f64::from(frame.1) * 0.5);
        let size = (f64::from(frame.1) / 12.).clamp(1., 512.);
        let mut layer = film::graphic::new_text_layer(&text, center, size);
        film::gtemplate::ensure_uids(std::slice::from_mut(&mut layer));
        clip.effects.push(layer);
        report.warn("Recovered static graphic text as a plain editable title. Original layout, effects and animation are unavailable.");
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use film::graphic::{LayerContent, eval_layer};
    use filmcraft_time::Tick;

    #[test]
    fn plain_title_uses_only_recovered_source_text() {
        let mut clip = crate::common::Builder::new("T2").clip(film::ItemId(1), film::TrackKind::Video, "Graphic", Tick::ZERO, Tick(42), Tick::ZERO);
        let mut report = Report::default();
        let frame = (1920, 1080);
        let empty: Extension = serde_json::from_str(r#"{"prproj":{}}"#).unwrap();
        assert!(!recover(&mut clip, frame, empty.prproj, &mut report));
        let ext: Extension = serde_json::from_str(r#"{"prproj":{"text":"Field Notes  /  02"}}"#).unwrap();
        assert!(recover(&mut clip, frame, ext.prproj, &mut report));
        let title = eval_layer(clip.effects.last().unwrap(), Tick::ZERO, frame).unwrap();
        let LayerContent::Text(text) = title.content else { panic!("expected editable text") };
        assert_eq!(text.text, "Field Notes  /  02");
        assert!(clip.graphic.is_none());
    }
}
