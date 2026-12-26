//! Keep repeated title layers resident across scans of changing UHD rasters.
//! Both classes share the same pixel and entry limits. A short weak history
//! also catches repeats whose first use was evicted within a single frame.
use super::LayerRaster;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock, Weak};

const LIMIT: usize = 96;
type Raster = Option<Arc<LayerRaster>>;

struct Entry {
    key: u64,
    raster: Raster,
    bytes: usize,
    reused: bool,
}

#[derive(Default)]
struct Cache {
    // Oldest first. A miss gets no protection until we see the key again.
    entries: VecDeque<Entry>,
    history: VecDeque<(u64, Weak<LayerRaster>)>,
    pending: HashMap<u64, Weak<OnceLock<Raster>>>,
    used: usize,
}

impl Cache {
    // Frame-server threads may miss simultaneously on the same expensive
    // layer. Never block a Rayon worker: its pool may be painting that layer.
    fn pending_job(&mut self, key: u64) -> Option<Arc<OnceLock<Raster>>> {
        if rayon::current_thread_index().is_some() {
            return None;
        }
        if let Some(job) = self.pending.get(&key).and_then(Weak::upgrade) {
            return Some(job);
        }
        if self.pending.len() >= LIMIT {
            self.pending.retain(|_, job| job.strong_count() != 0);
            if self.pending.len() >= LIMIT {
                return None;
            }
        }
        let job = Arc::new(OnceLock::new());
        self.pending.insert(key, Arc::downgrade(&job));
        Some(job)
    }

    fn hit(&mut self, key: u64) -> Option<Raster> {
        let pos = self.entries.iter().rposition(|e| e.key == key)?;
        let mut e = self.entries.remove(pos)?;
        e.reused = true;
        let r = e.raster.clone();
        self.entries.push_back(e);
        Some(r)
    }

    fn insert(&mut self, key: u64, raster: Raster, budget: usize, mut reused: bool) -> Vec<Arc<LayerRaster>> {
        let mut retired = Vec::new();
        let bytes = raster.as_ref().map_or(0, |v| v.img.px.capacity().saturating_mul(size_of::<f32>()));
        if bytes > budget {
            return retired;
        }
        if let Some(i) = self.history.iter().position(|(k, _)| *k == key) {
            self.history.remove(i);
            reused = true;
        }
        if self.entries.len() >= LIMIT || self.used + bytes > budget {
            // Reserve a quarter for discovering new stable layers. Older
            // repeated layers compete normally once this window is full.
            let mut available = budget - budget / 4;
            let mut slots = LIMIT * 3 / 4;
            for e in self.entries.iter_mut().rev().filter(|e| e.reused) {
                if slots == 0 || e.bytes > available {
                    e.reused = false;
                } else {
                    available -= e.bytes;
                    slots -= 1;
                }
            }
        }
        while self.entries.len() >= LIMIT || self.used + bytes > budget {
            let i = self.entries.iter().position(|e| !e.reused).unwrap_or(0);
            let Some(old) = self.entries.remove(i) else { return retired };
            self.used -= old.bytes;
            if let Some(r) = old.raster {
                if self.history.len() == LIMIT {
                    self.history.pop_front();
                }
                self.history.push_back((old.key, Arc::downgrade(&r)));
                retired.push(r);
            }
        }
        self.used += bytes;
        self.entries.push_back(Entry { key, raster, bytes, reused });
        retired
    }
}

pub(super) fn get_or_render(key: u64, budget: usize, render: impl FnOnce() -> Raster) -> Raster {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    lookup(CACHE.get_or_init(Default::default), key, budget, render)
}

fn lookup(cache: &Mutex<Cache>, key: u64, budget: usize, render: impl FnOnce() -> Raster) -> Raster {
    let (reused, live, job) = {
        let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = c.hit(key) {
            return hit;
        }
        let prior = c.history.iter().find(|(k, _)| *k == key);
        let live = prior.and_then(|(_, weak)| weak.upgrade());
        let reused = prior.is_some();
        let job = if live.is_none() { c.pending_job(key) } else { None };
        (reused, live, job)
    };
    // The weak job entry holds no pixels. Keep our strong reference through
    // publication, including when a panic leaves another caller to retry.
    let r = match (live, &job) {
        (Some(r), _) => Some(r),
        (_, Some(job)) => job.get_or_init(render).clone(),
        _ => render(),
    };
    let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(hit) = c.hit(key) {
        return hit;
    }
    let retired = c.insert(key, r.clone(), budget, reused);
    drop(c);
    drop(retired); // Free large pixel vectors outside the cache lock.
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Image, blend::Blend};

    fn layer() -> Raster {
        Some(Arc::new(LayerRaster { x: 0, y: 0, img: Image::new(8, 8), encoded_over: false, blend: Blend::Normal }))
    }

    #[test]
    fn overlapping_frame_jobs_share_only_the_same_layer() {
        let mut cache = Cache::default();
        let first = cache.pending_job(4).unwrap();
        let second = cache.pending_job(4).unwrap();
        let other = cache.pending_job(5).unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert!(!Arc::ptr_eq(&first, &other));
        assert!(rayon::join(|| Cache::default().pending_job(4), || ()).0.is_none());
        let rendered = first.get_or_init(layer);
        let shared = second.get_or_init(|| panic!("duplicate raster"));
        assert!(Arc::ptr_eq(rendered.as_ref().unwrap(), shared.as_ref().unwrap()));
        drop((first, second));
        assert!(cache.pending_job(4).unwrap().get().is_none());
    }

    #[test]
    fn stable_layers_survive_animated_scans_within_budget() {
        let cache = Mutex::new(Cache::default());
        let budget = 4 * 8 * 8 * 16;
        let get = |key| lookup(&cache, key, budget, layer).unwrap();
        let stable = Arc::downgrade(&get(0));
        drop(get(0));
        for key in 1..200 {
            drop(get(key));
            let c = cache.lock().unwrap();
            assert!(c.used <= budget && c.entries.len() <= LIMIT && c.history.len() <= LIMIT);
        }
        assert!(stable.upgrade().is_some());
        // New repeated layers eventually displace old ones.
        for key in 200..206 {
            drop(get(key));
            drop(get(key));
        }
        assert!(stable.upgrade().is_none());
    }

    #[test]
    fn weak_history_reuses_live_raster_but_releases_pixels() {
        let cache = Mutex::new(Cache::default());
        let budget = 8 * 8 * 16;
        let first = lookup(&cache, 1, budget, layer).unwrap();
        let weak = Arc::downgrade(&first);
        drop(lookup(&cache, 2, budget, layer));
        let again = lookup(&cache, 1, budget, || panic!("already held by another frame")).unwrap();
        assert!(Arc::ptr_eq(&again, &first));
        drop((first, again));
        drop(lookup(&cache, 2, budget, layer));
        assert!(weak.upgrade().is_none());
    }
}
