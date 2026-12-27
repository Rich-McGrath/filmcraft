//! Anonymous process-local raster timings. Negative indices denote frame phases.
use super::{Hash, Hasher};
use std::{
    cell::Cell,
    hash::{BuildHasher, RandomState},
    io::Write,
    sync::{LazyLock, Mutex},
    time::Instant,
};
#[derive(Clone, Copy)]
pub(super) enum Field {
    Miss,
    Mask,
    Grid,
    Shadow,
    Stroke,
    Fill,
    Finish,
    PanelPaint,
    Sweep,
    ReplacedMask,
    Character,
    PanelType,
    MaskCount,
    Visible,
    Coverage,
    Blur,
    Glow,
    Radial,
    Probe,
    MaskKey,
    ShadowKey,
    RasterKey,
    Area,
    MaskReused,
    EdgeDistance,
}
use Field::*;
const N: usize = EdgeDistance as usize + 1;
struct Sink {
    file: Mutex<std::fs::File>,
    keys: RandomState,
    start: Instant,
}
static LOG: LazyLock<Option<Sink>> = LazyLock::new(|| {
    let mut p = std::env::var_os("FILMCRAFT_STAGE_D")?;
    if !std::path::Path::new(&p).is_absolute() {
        return None;
    }
    p.push(".csv");
    let mut f = std::fs::File::create_new(p).ok()?;
    writeln!(f,"layer,elapsed_us,miss,mask_us,grid_us,shadow_us,stroke_us,fill_us,finish_us,panel_us,sweep_us,replaced_mask,character,panel_type,mask_count,visible,coverage_us,blur_us,glow_us,radial_us,probe_us,mask_key,shadow_key,raster_key,area,mask_reused,edge_distance_us,tick,start_us").ok()?;
    Some(Sink { file: Mutex::new(f), keys: RandomState::new(), start: Instant::now() })
});
thread_local! {static ROW:Cell<[u64;N]>=const{Cell::new([0;N])};}
pub(super) struct Span {
    parent: [u64; N],
    layer: i64,
    start: Instant,
    tick: i64,
}
pub(super) fn span(layer: i64, tick: i64) -> Option<Span> {
    LOG.as_ref()?;
    Some(Span { parent: ROW.with(Cell::take), layer, start: Instant::now(), tick })
}
impl Drop for Span {
    fn drop(&mut self) {
        let us = self.start.elapsed().as_micros();
        let data = ROW.with(|v| v.replace(self.parent));
        if let Some(log) = LOG.as_ref() {
            use std::fmt::Write as _;
            let mut line = format!("{},{us}", self.layer);
            for n in data {
                let _ = write!(line, ",{n}");
            }
            if let Ok(mut f) = log.file.lock() {
                let _ = writeln!(f, "{line},{},{}", self.tick, self.start.duration_since(log.start).as_micros());
            }
        }
    }
}
pub(super) fn record(i: Field, n: u64) {
    if LOG.is_some() {
        ROW.with(|r| {
            let mut row = r.get();
            row[i as usize] = n;
            r.set(row);
        });
    }
}
pub(super) struct Timer(Instant, Field);
impl Drop for Timer {
    fn drop(&mut self) {
        record(self.1, self.0.elapsed().as_micros() as u64)
    }
}
pub(super) fn timer(i: Field) -> Option<Timer> {
    LOG.as_ref()?;
    Some(Timer(Instant::now(), i))
}
pub(super) fn paint(key: u64, panel: Option<super::panel::Panel>, count: usize) {
    use super::panel::Panel::*;
    if let Some(s) = LOG.as_ref() {
        record(RasterKey, s.keys.hash_one(key));
        record(MaskCount, count as u64);
        record(
            PanelType,
            match panel {
                None => 0,
                Some(Face) => 1,
                Some(Rail(_)) => 2,
                Some(BackRail(..)) => 3,
                Some(ReturnFace(..)) => 4,
                Some(ReverseRail(..)) => 5,
                Some(Plate) => 6,
                Some(End) => 7,
                Some(Reveal(..)) => 8,
                Some(Light(..)) => 9,
                Some(Shade(..)) => 10,
            },
        );
    }
}
pub(super) fn window(masks: &[super::native_mask::Sample], matrix: &super::Xform, rect: (i32, i32, usize, usize)) {
    if let Some(s) = LOG.as_ref() {
        record(Area, (rect.2 * rect.3) as u64);
        if !masks.is_empty() {
            record(MaskKey, s.keys.hash_one((masks, matrix.map(f32::to_bits), rect)));
        }
    }
}
// Exact clipped alpha and local shadow geometry. Process-salted keys
// are diagnostic only and never participate in the renderer's caches.
pub(super) fn shadow(mask: &super::Mask, size: f32, delta: (f32, f32), sigma: f32) {
    if let Some(s) = LOG.as_ref() {
        let _timer = timer(Probe);
        let mut h = s.keys.build_hasher();
        (mask.w, mask.h, size.to_bits(), delta.0.round() as i32, delta.1.round() as i32, sigma.to_bits()).hash(&mut h);
        let (blocks, tail) = mask.a.as_chunks::<16>();
        for block in blocks {
            h.write(block.map(f32::to_ne_bytes).as_flattened());
        }
        for x in tail {
            h.write_u32(x.to_bits());
        }
        record(ShadowKey, h.finish());
    }
}
