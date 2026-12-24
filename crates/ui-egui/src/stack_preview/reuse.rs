//! Match repeated, clip-local live title stacks within one render revision.
//! Unrecognized operations, transitions and captions take the normal path.
use filmcraft_project::{Sequence, TrackItem};
use filmcraft_time::Tick;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Reuse {
    clips: Vec<(Tick, Tick, usize)>,
    frames: HashMap<Vec<(usize, Tick)>, usize>,
}

impl Reuse {
    pub(super) fn new(q: &Sequence) -> Self {
        if !q.caption_tracks.is_empty() || q.multicam.is_some() {
            return Self::default();
        }
        let mut index = Self::default();
        for track in q.video_tracks.iter().filter(|t| t.enabled) {
            if !track.transitions.is_empty() || !track.effects.is_empty() {
                return Self::default();
            }
            let mut classes: Vec<(TrackItem, usize)> = vec![];
            for it in track.items.iter().filter(|it| it.enabled) {
                if it.multicam.is_some()
                    || filmcraft_engine::graphic_templates::live_id(it).is_none()
                    || it.effects.iter().any(|e| {
                        !matches!(e.effect.as_str(), "motion" | "opacity" | "time_remap")
                            && !e.params.contains_key("fc_live_pp")
                            && !e.params.contains_key("fc_live_ae")
                    })
                {
                    return Self::default();
                }
                // Compare every other property including the linked movie,
                // source trim, speed, graphic metadata and effect parameters.
                let mut local = it.clone();
                local.start = Tick::ZERO;
                local.id = Default::default();
                let class = if let Some((_, id)) = classes.iter().find(|(c, _)| *c == local) {
                    *id
                } else {
                    let id = index.clips.len();
                    classes.push((local, id));
                    id
                };
                index.clips.push((it.start, it.end(), class));
            }
        }
        index
    }
    pub(super) fn earlier(&mut self, time: Tick, frame: usize) -> Option<usize> {
        if self.clips.is_empty() {
            return None;
        }
        let layers: Vec<_> =
            self.clips.iter().filter(|(start, end, _)| *start <= time && time < *end).map(|(start, _, class)| (*class, time - *start)).collect();
        if layers.is_empty() {
            return None;
        }
        let first = *self.frames.entry(layers).or_insert(frame);
        // The scheduler can revisit this same request before its plan arrives.
        (first < frame).then_some(first)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matches_only_equal_layers_at_the_same_local_time() {
        let mut r =
            Reuse { clips: vec![(Tick(0), Tick(10), 0), (Tick(10), Tick(20), 0), (Tick(20), Tick(30), 0), (Tick(20), Tick(30), 1)], ..Default::default() };
        assert_eq!(r.earlier(Tick(2), 2), None);
        assert_eq!(r.earlier(Tick(2), 2), None);
        assert_eq!(r.earlier(Tick(12), 12), Some(2));
        assert_eq!(r.earlier(Tick(13), 13), None);
        assert_eq!(r.earlier(Tick(22), 22), None);
        assert_eq!(r.earlier(Tick(30), 30), None);
    }
}
