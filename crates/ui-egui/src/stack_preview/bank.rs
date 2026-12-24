//! Reuse decoded, untransformed title pixels only within one preview revision.
//! The ordinary planner remains authoritative for every cache miss.
use filmcraft_frame::{Region, VideoFrame};
use filmcraft_geom::Affine;
use filmcraft_project::{ItemId, Project, Sequence};
use filmcraft_render::{
    Blend,
    plan::{FramePlan, PlanLayer},
};
use filmcraft_time::Tick;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

type Key = (ItemId, Tick);
pub(super) struct Placement {
    id: Key,
    transform: Affine,
    opacity: f32,
}
pub(super) type Recipe = Vec<Placement>;
struct Tile {
    frame: Arc<VideoFrame>,
    origin: Affine,
}
#[derive(Default)]
struct Store {
    tiles: HashMap<Key, Tile>,
    bytes: u64,
}
#[derive(Default, Clone)]
pub(super) struct Bank(Arc<Mutex<Store>>);

fn budget() -> u64 {
    option_env!("FILMCRAFT_TITLE_BANK_MIB").and_then(|n| n.parse::<u64>().ok()).unwrap_or(0).min(7168) * 1024 * 1024
}
pub(super) fn recipe(project: &Project, q: &Sequence, t: Tick) -> Option<Recipe> {
    if budget() == 0 || q.multicam.is_some() || !q.caption_tracks.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for tr in q.video_tracks.iter().filter(|tr| tr.enabled) {
        if !tr.transitions.is_empty() || !tr.effects.is_empty() {
            return None;
        }
        let Some(it) = tr.item_at(t).filter(|x| x.enabled) else { continue };
        filmcraft_engine::graphic_templates::live_id(it)?;
        if !matches!(project.item(it.item)?.kind, filmcraft_project::ItemKind::Media(_))
            || it.time_interpolation != filmcraft_project::TimeInterpolation::FrameSampling
            || out.len() >= 24
            || it.multicam.is_some()
            || it.has_opacity_masks()
            || it.has_standard_effects()
            || it.speed != 1.0
            || it.reverse
            || it.frame_hold.is_some()
            || it.effects.iter().any(|e| {
                e.enabled
                    && (e.is_animated()
                        || !matches!(e.effect.as_str(), "motion" | "opacity" | "time_remap")
                            && !e.params.contains_key("fc_live_pp")
                            && !e.params.contains_key("fc_live_ae"))
            })
        {
            return None;
        }
        let size = filmcraft_render::source_size(project, it.item)?;
        if size != (3840, 2160) {
            return None;
        }
        let mt = it.effect_time_at(t);
        let (opacity, blend) = filmcraft_render::opacity_blend(it, mt);
        if blend != Blend::Normal || !opacity.is_finite() {
            return None;
        }
        let transform = filmcraft_render::motion_matrix(q, it, size, filmcraft_render::source_par(project, it.item), mt);
        if !transform.e.is_finite()
            || !transform.f.is_finite()
            || transform.b != 0.0
            || transform.c != 0.0
            || !(0.4..=1.5).contains(&transform.a)
            || !(0.4..=1.5).contains(&transform.d)
        {
            return None;
        }
        out.push(Placement { id: (it.item, it.source_time_at(t)), transform, opacity });
    }
    (!out.is_empty()).then_some(out)
}

// Leave a transparent guard around the image for linear filtering. Round
// outwards to even coordinates to preserve the chroma grid and pixel phase.
fn crop(r: Region, w: usize, h: usize) -> Region {
    if r.is_empty() {
        return Region { x: 0, y: 0, w: 2, h: 2 };
    }
    let x = r.x.saturating_sub(8) & !1;
    let y = r.y.saturating_sub(8) & !1;
    Region { x, y, w: ((r.x + r.w + 9) & !1).min(w) - x, h: ((r.y + r.h + 9) & !1).min(h) - y }
}
impl Bank {
    pub(super) fn learn(&self, recipe: Option<&Recipe>, plan: &FramePlan) {
        let (Some(parts), FramePlan::Layers { layers, .. }) = (recipe, plan) else { return };
        if layers.len() != parts.len() {
            return;
        }
        for (p, l) in parts.iter().zip(layers) {
            if l.fx.is_some()
                || l.input.is_some()
                || l.blend != Blend::Normal
                || p.transform != l.matrix
                || p.opacity != l.opacity
                || (l.frame.width, l.frame.height) != (3840, 2160)
            {
                continue;
            }
            {
                let Ok(store) = self.0.lock() else { return };
                if store.bytes >= budget() || store.tiles.contains_key(&p.id) {
                    continue;
                }
            }
            let Some(region) = l.frame.alpha_region(1) else { continue };
            let r = crop(region, 3840, 2160);
            let frame = Arc::new(l.frame.cropped(r));
            let bytes = frame.byte_size() as u64;
            let Ok(mut store) = self.0.lock() else { return };
            if store.bytes + bytes > budget() {
                continue;
            }
            store.bytes += bytes;
            store.tiles.insert(p.id, Tile { frame, origin: Affine::translate(r.x as f64, r.y as f64) });
        }
    }
    pub(super) fn bytes(&self) -> u64 {
        self.0.lock().map_or(0, |s| s.bytes)
    }
    pub(super) fn lookup(&self, parts: &Recipe) -> Option<Arc<FramePlan>> {
        let store = self.0.lock().ok()?;
        let mut layers = Vec::with_capacity(parts.len());
        for p in parts {
            let tile = store.tiles.get(&p.id)?;
            layers.push(PlanLayer::new(tile.frame.clone(), p.transform.then_apply(&tile.origin), p.opacity, Blend::Normal));
        }
        Some(Arc::new(FramePlan::Layers { width: 3840, height: 2160, layers }))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guards_include_edges_and_preserve_phase() {
        assert_eq!(crop(Region { x: 11, y: 5, w: 8, h: 3 }, 24, 12), Region { x: 2, y: 0, w: 22, h: 12 });
        assert_eq!(crop(Region::default(), 24, 12).w, 2);
    }
    #[test]
    fn only_matching_source_and_time_are_reused() {
        let bank = Bank::default();
        let id = (ItemId(42), Tick(7));
        bank.0.lock().unwrap().tiles.insert(id, Tile { frame: Arc::new(VideoFrame::transparent_f32(2, 2)), origin: Affine::translate(6.0, 4.0) });
        let mut v = vec![Placement { id, transform: Affine::scale(0.5, 0.5), opacity: 0.6 }];
        let a = bank.lookup(&v).unwrap();
        let FramePlan::Layers { layers, .. } = a.as_ref() else { panic!() };
        assert_eq!(layers[0].opacity, 0.6);
        assert_eq!(layers[0].matrix.e, 3.0);
        v[0].id.1 = Tick(8);
        assert!(bank.lookup(&v).is_none());
    }
    #[test]
    fn uhd_cached_pixels_match_full_frame_composition() {
        if budget() == 0 || std::env::var_os("FILMCRAFT_REQUIRE_GPU").is_none() {
            return;
        }
        let mut desc = eframe::wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = eframe::wgpu::Backends::PRIMARY;
        let instance = eframe::wgpu::Instance::new(desc);
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) = pollster::block_on(
            adapter.request_device(&eframe::wgpu::DeviceDescriptor { required_features: filmcraft_gpu::optional_features(&adapter), ..Default::default() }),
        )
        .unwrap();
        let mut gpu = filmcraft_gpu::GpuCompositor::new(&device, &queue);
        let mut pixels = vec![0; 3840 * 2160 * 4];
        for y in 1325..1486 {
            for x in 834..2011 {
                let i = (3840 * y + x) * 4;
                pixels[i..i + 4].copy_from_slice(&[235, (x % 243) as u8, 61, (y % 254) as u8]);
            }
        }
        let full = Arc::new(VideoFrame::rgba8(3840, 2160, pixels));
        let make =
            |matrix, opacity| FramePlan::Layers { width: 3840, height: 2160, layers: vec![PlanLayer::new(full.clone(), matrix, opacity, Blend::Normal)] };
        let bank = Bank::default();
        let mut recipe = vec![Placement { id: (ItemId(3), Tick(8)), transform: Affine::IDENTITY, opacity: 1.0 }];
        bank.learn(Some(&recipe), &make(Affine::IDENTITY, 1.0));
        assert!(bank.bytes() > 0 && bank.bytes() < full.byte_size() as u64 / 10);
        for scale in [1.0, 0.73] {
            let m = Affine::translate(17.5, 22.75).then_apply(&Affine::scale(scale, scale));
            recipe[0].transform = m;
            recipe[0].opacity = 0.76;
            let cached = bank.lookup(&recipe).unwrap();
            gpu.composite_prepared(&make(m, 0.76), None);
            let expected = gpu.read_output().unwrap().2;
            gpu.composite_prepared(&cached, None);
            let actual = gpu.read_output().unwrap().2;
            assert!(expected.iter().any(|&v| v > 32));
            let max = actual.iter().zip(&expected).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            assert!(max <= 2, "max channel error {max}");
        }
    }
}
