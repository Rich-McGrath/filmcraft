//! Full-scale GPU previews. Cache the compositor's actual output
//! so that playback with audio only has to present one texture per frame.
use crate::{
    FilmcraftApp,
    frames::{FrameKey, Target},
};
use eframe::wgpu;
use std::time::Duration;
use web_time::Instant;

#[cfg(not(target_arch = "wasm32"))]
mod bank;
#[cfg(not(target_arch = "wasm32"))]
mod hd;
#[cfg(not(target_arch = "wasm32"))]
mod idle;
#[cfg(not(target_arch = "wasm32"))]
mod reuse;
#[cfg(not(target_arch = "wasm32"))]
mod spool;

#[derive(Default)]
pub(crate) struct Stack {
    first: Option<FrameKey>,
    end: i64,
    epoch: u64,
    views: Vec<wgpu::TextureView>,
    #[cfg(not(target_arch = "wasm32"))]
    producer: Option<hd::Stream>,
    #[cfg(not(target_arch = "wasm32"))]
    idle: idle::Idle,
    holds: HoldWindow,
    // Only when every visible input is invariant for the entire cached span.
    still: bool,
    #[cfg(not(target_arch = "wasm32"))]
    spool: Option<spool::Spool>,
    #[cfg(not(target_arch = "wasm32"))]
    reuse: reuse::Reuse,
    streaming: bool,
    recovering: Option<Instant>,
    catching_up: bool,
    pub(crate) max_lag: i64,
    repaint: Option<Instant>,
    // A ready, ordered HD plan left in the cache when a batch yielded.
    waiting_since: Option<Instant>,
    // Only set after registering this stack's own immutable HD picture.
    pub(crate) bound_hd: Option<FrameKey>,
    slow: Option<Instant>,
    failed: bool,
    progress: Option<Instant>,
    touched: Option<Instant>,
    pub(crate) preparing: bool,
}

fn fits(frames: i64, width: u32, height: u32, mib: u64) -> bool {
    let bytes = u64::from(width) * u64::from(height);
    frames > 0 && bytes > 0 && bytes.saturating_mul(4).saturating_mul(frames as u64) <= mib.min(7680) * 1024 * 1024
}

fn recovery_allowed(since: &mut Option<Instant>, lag: i64, fps: f64, disk: bool, silent_hd: bool, now: Instant) -> bool {
    // A complete silent HD stack can drain a short scheduling hiccup on
    // subsequent repaints. Keep the tighter limits for audio and disk I/O.
    let limit = if disk {
        0.17
    } else if silent_hd {
        0.4
    } else {
        0.1
    };
    if lag < 1 || lag > (fps * limit).floor() as i64 {
        *since = None;
        return false;
    }
    within_recovery(since, lag, fps, now)
}

fn within_recovery(since: &mut Option<Instant>, lag: i64, fps: f64, now: Instant) -> bool {
    // Only time the excursion outside normal (100 ms) recovery.
    // A one-frame backlog at the end of a stall is still safe to
    // present, even if the first delayed refresh was a while ago.
    if lag <= (fps * 0.1).floor() as i64 {
        *since = None;
    } else if now.duration_since(*since.get_or_insert(now)).as_millis() > 250 {
        *since = None;
        return false;
    }

    true
}

// The GPU plan includes native layers as well as linked render movies.
// Only live titles qualify for the clip-local disk shortcuts in reuse/bank.
fn package_title(meta: Option<&filmcraft_project::graphic_design::GraphicMeta>) -> bool {
    meta.and_then(|m| m.template.as_ref()).is_some_and(|t| t.id.starts_with("mogrt:"))
}

fn has_stack(q: &filmcraft_project::Sequence, at: filmcraft_time::Tick) -> bool {
    q.video_tracks
        .iter()
        .filter(|t| t.enabled)
        .flat_map(|t| &t.items)
        .filter(|it| it.enabled && it.start <= at && it.end() > at && package_title(it.graphic.as_deref()))
        .nth(1)
        .is_some()
}

// Several separately masked ramps can exceed the real-time planning
// budget even for a single HD title. Reuse the existing in-memory queue
// only for short spans. The on-disk format is exclusively UHD.
fn hd_span(w: u32, h: u32, frames: i64, budget: u64) -> bool {
    (w, h) == (1920, 1080) && fits(frames, w, h, budget.min(2048))
}

fn dense_title(q: &filmcraft_project::Sequence, at: filmcraft_time::Tick) -> bool {
    q.video_tracks
        .iter()
        .filter(|t| t.enabled)
        .flat_map(|t| &t.items)
        .filter(|it| it.enabled && it.start <= at && it.end() > at && package_title(it.graphic.as_deref()))
        .any(|it| it.effects.iter().filter(|e| e.params.contains_key("fc_vector_outline") && e.params.contains_key("fc_path_stops")).nth(3).is_some())
}

fn eligible_span(q: &filmcraft_project::Sequence, at: filmcraft_time::Tick, frames: i64, budget: u64) -> bool {
    match (q.settings.width, q.settings.height) {
        (3840, 2160) => has_stack(q, at),
        (w, h) => hd_span(w, h, frames, budget) && dense_title(q, at),
    }
}

fn held_title_frame(project: &filmcraft_project::Project, q: &filmcraft_project::Sequence, frame: i64) -> bool {
    use filmcraft_project::{ItemKind, graphic_design::RollMode};
    if frame <= 0 || q.multicam.is_some() || !q.caption_tracks.is_empty() {
        return false;
    }
    let rate = q.settings.frame_rate;
    let (a, b) = (rate.tick_of(frame - 1), rate.tick_of(frame));
    let mut found = false;
    for track in q.video_tracks.iter().filter(|t| t.enabled) {
        if !track.transitions.is_empty() || !track.effects.is_empty() {
            return false;
        }
        for it in track.items.iter().filter(|it| it.enabled && it.start <= b && it.end() > a) {
            if it.start > a
                || it.end() <= b
                || it.multicam.is_some()
                || it.has_opacity_masks()
                || it.has_standard_effects()
                || !matches!(project.item(it.item).map(|i| &i.kind), Some(ItemKind::Graphic { .. }))
                || !package_title(it.graphic.as_deref())
                || it.graphic.as_ref().is_none_or(|m| m.roll.mode != RollMode::Off)
            {
                return false;
            }
            let Some(size) = filmcraft_render::source_size(project, it.item) else {
                return false;
            };
            if !filmcraft_render::graphic_clip::unchanged_package_frame(it, a, b, size) {
                return false;
            }
            found = true;
        }
    }
    found
}

// Scoped to one Stack (document epoch, render revision and preview range).
// Repaints while waiting for a plan should not repeatedly sample its masks.
#[derive(Default)]
struct HoldWindow(std::collections::VecDeque<(i64, bool)>);

impl HoldWindow {
    fn held(&mut self, frame: i64, check: impl FnOnce() -> bool) -> bool {
        if let Some((_, held)) = self.0.iter().find(|(f, _)| *f == frame) {
            return *held;
        }
        let held = check();
        if self.0.len() == 16 {
            self.0.pop_front();
        }
        self.0.push_back((frame, held));
        held
    }

    fn needs_plan(&mut self, first: i64, frame: i64, still: bool, check: impl FnOnce() -> bool) -> bool {
        frame == first || (!still && !self.held(frame, check))
    }
}

fn lookahead(width: u32) -> i64 {
    if width == 1920 { 4 } else { 2 }
}

// Limit the number of concurrent missing plans without reducing the
// cache window or changing the worker pool used by the other monitors.
fn hd_plan_workers(workers: usize, limit: Option<usize>) -> usize {
    workers.clamp(6, 10).min(limit.filter(|&n| n > 0).unwrap_or(usize::MAX))
}

fn plan_window(frames: &crate::frames::FrameServer, start: FrameKey, end: i64, width: u32, hd: bool) -> (i64, usize, usize, [bool; 12]) {
    if hd {
        static LIMIT: std::sync::LazyLock<Option<usize>> = std::sync::LazyLock::new(|| std::env::var("FILMCRAFT_HD_PLAN_WORKERS").ok()?.parse().ok());
        let (slots, ready) = frames.hd_stack_window(start);
        (end, slots, hd_plan_workers(frames.workers(), *LIMIT), ready)
    } else {
        let n = lookahead(width);
        (end.min(start.frame.saturating_add(n)), n as usize, n as usize, [false; 12])
    }
}

// Count completed plans toward cache pressure but not worker occupancy.
// A held frame shares a texture and consumes neither. Keep the scan bounded
// even for long holds and submit missing frames in presentation order.
fn pending_frames(start: i64, end: i64, slots: usize, workers: usize, ready: [bool; 12], mut needed: impl FnMut(i64) -> bool) -> impl Iterator<Item = i64> {
    ready
        .into_iter()
        .enumerate()
        .map(move |(offset, cached)| (start.saturating_add(offset as i64), cached))
        .take_while(move |&(f, _)| f < end)
        .filter(move |&(f, _)| needed(f))
        .take(slots)
        .filter_map(|(f, cached)| (!cached).then_some(f))
        .take(workers)
}

fn wake_waiting_preview(ctx: &egui::Context, hd: bool) {
    if hd {
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    } else {
        ctx.request_repaint();
    }
}

// An HD worker can finish several pictures between monitor repaints.
// A plan left waiting between passes can cost far more than its submission.
// Use a third of the observed delay for the next batch, capped below
// a 30 fps frame. Keep the normal slice on a miss or a fast repaint.
// Never wait for a plan or submit more than a single lookahead window.
fn can_feed(hd_preroll: bool, submitted: i64, elapsed: Duration, ready_wait: Duration) -> bool {
    let slice = (ready_wait / 3).clamp(Duration::from_millis(6), Duration::from_millis(24));
    submitted == 0 || (hd_preroll && submitted < lookahead(1920) && elapsed < slice)
}
fn fixed_layer(e: &filmcraft_project::EffectInstance) -> bool {
    !e.is_animated()
        && !e.params.contains_key("fc_native_mask")
        && (filmcraft_project::graphic::is_layer(e) || matches!(e.effect.as_str(), "motion" | "opacity" | "time_remap"))
}

fn fixed_stack(project: &filmcraft_project::Project, q: &filmcraft_project::Sequence, first: i64, end: i64) -> bool {
    use filmcraft_project::{ItemKind, graphic_design::RollMode};
    if end <= first || q.multicam.is_some() || !q.caption_tracks.is_empty() {
        return false;
    }
    let start = q.settings.frame_rate.tick_of(first);
    let last = q.settings.frame_rate.tick_of(end - 1);
    let mut count = 0;
    for track in q.video_tracks.iter().filter(|tr| tr.enabled) {
        if !track.transitions.is_empty() || !track.effects.is_empty() {
            return false;
        }
        for it in track.items.iter().filter(|it| it.enabled && it.start <= last && it.end() > start) {
            if it.start > start
                || it.end() <= last
                || it.multicam.is_some()
                || it.has_opacity_masks()
                || !matches!(project.item(it.item).map(|i| &i.kind), Some(ItemKind::Graphic { .. }))
                || !package_title(it.graphic.as_deref())
                || it.graphic.as_ref().is_none_or(|m| m.roll.mode != RollMode::Off)
                || !it.effects.iter().all(fixed_layer)
            {
                return false;
            }
            count += 1;
        }
    }
    count >= 2
}

impl Stack {
    fn warming(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.idle.active()
        }
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    }

    // After a stop or timeout do not let another repaint immediately
    // schedule the very same range that has just been discarded.
    fn discard(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        let idle = idle::Idle::blocked(self.first, self.end, self.epoch);
        *self = Self {
            #[cfg(not(target_arch = "wasm32"))]
            idle,
            ..Default::default()
        };
    }

    pub(crate) fn producing(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.producer.is_some()
        }
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    }

    // Advance bounded runs of already known pictures without scheduling
    // redundant decodes. A miss needs the authoritative plan from the worker.
    #[cfg(not(target_arch = "wasm32"))]
    fn advance(&mut self, project: &filmcraft_project::Project, q: &filmcraft_project::Sequence) -> Result<(bool, Option<bank::Recipe>), ()> {
        let Some(s) = &mut self.spool else { return Ok((false, None)) };
        if s.failed() {
            return Err(());
        }
        let first = self.first.ok_or(())?.frame;
        for _ in 0..128 {
            let frame = first + s.count() as i64;
            if frame >= self.end {
                return Ok((false, None));
            }
            let at = q.settings.frame_rate.tick_of(frame);
            if let Err(miss) = s.resolve(&mut self.reuse, project, q, at) {
                return Ok((false, miss));
            }
            self.progress = Some(Instant::now());
        }
        Ok((first + (s.count() as i64) < self.end, None))
    }

    // Catch up only with committed pictures. Give a brief stall a bounded
    // recovery window, without shifting the clock or queuing work indefinitely.
    pub(crate) fn recover(&mut self, key: FrameKey, lag: i64, fps: f64, silent_hd: bool) -> bool {
        self.catching_up = false;
        if lag < 1 || !self.ready(key) || !self.ready(FrameKey { frame: key.frame + 1, ..key }) {
            self.recovering = None;
            return false;
        }
        let disk = self.on_disk();
        if !recovery_allowed(&mut self.recovering, lag, fps, disk, silent_hd, Instant::now()) {
            return false;
        }
        self.catching_up = disk;
        self.max_lag = self.max_lag.max(lag);
        true
    }
    fn request_plan(&mut self, preroll: bool, first: i64, frame: i64, check: impl FnOnce() -> bool) -> bool {
        !preroll || self.on_disk() || self.holds.needs_plan(first, frame, self.still, check)
    }
    fn reuse_held(&mut self, preroll: bool, first: i64, end: i64, project: &filmcraft_project::Project, q: &filmcraft_project::Sequence) {
        if preroll && !self.still && !self.on_disk() && !self.views.is_empty() {
            for _ in 0..12 {
                let frame = first + self.views.len() as i64;
                if frame >= end || !self.holds.held(frame, || held_title_frame(project, q, frame)) {
                    break;
                }
                let Some(view) = self.views.last().cloned() else { break };
                self.views.push(view);
                self.progress = Some(Instant::now());
            }
        }
    }
    fn should_feed(&mut self, preroll: bool) -> bool {
        // Keep presentation ahead of composition. Allow one outstanding
        // picture. Back off after missed refresh deadlines, allowing time
        // for the display to recover before requesting another decode.
        let now = Instant::now();
        if !preroll && self.repaint.is_some_and(|t| t.elapsed().as_millis() > 33) {
            self.slow = Some(now);
        }
        self.repaint = Some(now);
        let delay = if self.slow.is_some_and(|t| t.elapsed().as_millis() < 750) { 460 } else { 320 };
        preroll || (!self.catching_up && self.count() == self.committed() && self.progress.is_none_or(|t| t.elapsed().as_millis() >= delay))
    }

    pub(crate) fn count(&self) -> usize {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(s) = &self.spool {
            return s.count();
        }
        if self.still
            && !self.views.is_empty()
            && let Some(first) = self.first
        {
            return (self.end - first.frame) as usize;
        }
        self.views.len()
    }
    fn on_disk(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.spool.is_some()
        }
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    }
    pub(crate) fn committed(&self) -> usize {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(s) = &self.spool {
            return s.committed();
        }
        self.count()
    }
    pub(crate) fn layer_stats(&self) -> (usize, u64) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(s) = &self.spool {
            return (s.live_layers(), s.bank.bytes());
        }
        (0, 0)
    }
    pub(crate) fn unique(&self) -> usize {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(s) = &self.spool {
            return s.unique();
        }
        self.views.len()
    }
    pub(crate) fn disk_bytes(&self) -> u64 {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(s) = &self.spool {
            return s.bytes();
        }
        0
    }
    pub(crate) fn making_progress(&self) -> bool {
        self.preparing && self.progress.is_some_and(|t| t.elapsed().as_secs() < 15)
    }
    pub(crate) fn contains(&self, key: FrameKey) -> bool {
        self.first.is_some_and(|first| first == FrameKey { frame: first.frame, ..key } && (first.frame..self.end).contains(&key.frame))
    }
    pub(crate) fn ready(&self, key: FrameKey) -> bool {
        self.contains(key)
            && self.first.is_some_and(|f| {
                let end = f.frame + self.committed() as i64;
                end == self.end || (self.streaming && key.frame < end)
            })
    }

    pub(crate) fn resident(&self, key: FrameKey, epoch: u64) -> bool {
        self.epoch == epoch && !self.failed && !self.on_disk() && self.ready(key)
    }
}

impl FilmcraftApp {
    pub(crate) fn expire_stack(&mut self) {
        if let Some(g) = self.gpu.as_mut() {
            let c = &mut g.stack;
            if c.first.is_some_and(|f| f.revision != self.session.render_revision() || c.epoch != self.session.document_epoch)
                || (!self.playback.playing && c.touched.is_some_and(|t| t.elapsed().as_secs() >= 60))
            {
                c.discard();
            }
            if !self.playback.playing && (c.failed || (c.producing() && !c.warming())) {
                c.discard();
            }
            if !self.playback.playing {
                c.preparing = false;
                c.waiting_since = None;
                c.bound_hd = None;
                c.recovering = None;
                c.catching_up = false;
            }
        }
    }

    fn supports_stack_preview(&self, key: FrameKey) -> bool {
        matches!(key.target, Target::SequencePlan(..))
            && key.size == 1000
            && !key.draft
            && self.playback.speed == 1.0
            && !self.session.voiceover.recording()
            && self.ui.mode != crate::state::Mode::Export
    }
    pub(crate) fn prepare_stack(&mut self, ctx: &egui::Context, key: FrameKey, end: i64) -> Option<egui::TextureId> {
        self.supports_stack_preview(key).then_some(())?;
        let gpu = self.gpu.as_mut()?;
        let c = &mut gpu.stack;
        if c.failed || gpu.broken.load(std::sync::atomic::Ordering::Relaxed) {
            return None;
        }
        let q = self.session.active_sequence()?;
        let (w, h) = (q.settings.width, q.settings.height);
        let preroll = self.playback.preroll.is_some();
        #[cfg(not(target_arch = "wasm32"))]
        if c.warming() {
            if !preroll || c.first != Some(key) || c.end != end || c.epoch != self.session.document_epoch {
                c.discard();
            } else {
                c.idle = idle::Idle::default();
                c.progress = Some(Instant::now());
                c.preparing = true;
            }
        }
        if !c.contains(key) || c.end != end || c.epoch != self.session.document_epoch {
            let budget = option_env!("FILMCRAFT_STACK_CACHE_MIB")?.parse().ok()?;
            if !preroll || budget == 0 || end <= key.frame {
                return None;
            }
            if !eligible_span(q, self.session.playhead(), end - key.frame, budget) {
                return None;
            }
            let still = fixed_stack(&self.session.project, q, key.frame, end);
            let long = !still && !fits(end - key.frame, w, h, budget);
            #[cfg(target_arch = "wasm32")]
            if long {
                return None;
            }
            #[cfg(not(target_arch = "wasm32"))]
            let spool = if long {
                let Ok(file) =
                    spool::Spool::create((end - key.frame) as usize, gpu.render_state.adapter.get_info(), &gpu.render_state.device, &gpu.render_state.queue)
                else {
                    *c = Stack { failed: true, ..Default::default() };
                    self.ui.status = "Could not create temporary storage for the 4K preview.".into();
                    return None;
                };
                Some(file)
            } else {
                None
            };
            *c = Stack {
                first: Some(key),
                #[cfg(not(target_arch = "wasm32"))]
                producer: if (w, h) == (1920, 1080) && !long && !still {
                    hd::Stream::start(&self.frames, &self.session.project, key, end, &gpu.render_state.device, &gpu.render_state.queue, ctx)
                } else {
                    None
                },
                still,
                end,
                epoch: self.session.document_epoch,
                progress: Some(Instant::now()),
                #[cfg(not(target_arch = "wasm32"))]
                spool,
                #[cfg(not(target_arch = "wasm32"))]
                reuse: reuse::Reuse::new(q),
                ..Default::default()
            };
        }
        let first = c.first?;
        self.playback.trace_stack(c, end - first.frame);
        c.touched = Some(Instant::now());
        #[cfg(not(target_arch = "wasm32"))]
        let mut recipe = match c.advance(&self.session.project, q) {
            Err(()) => {
                *c = Stack { failed: true, ..Default::default() };
                self.ui.status = "Could not finish the 4K preview. Check temporary storage.".into();
                return None;
            }
            Ok((true, _)) if preroll && gpu.last_key == Some(key) => {
                ctx.request_repaint();
                return gpu.texture;
            }
            Ok((_, recipe)) => recipe,
        };
        let hd = cfg!(not(target_arch = "wasm32")) && w == 1920 && !c.on_disk();
        let hd_preroll = hd && preroll;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(producer) = &mut c.producer {
            c.preparing = preroll;
            let total = (end - first.frame) as usize;
            let before = c.views.len();
            if producer.receive(&mut c.views, total).is_err() {
                // Resume ordinary plan scheduling on a failed worker. Never
                // mark a partially generated span complete.
                c.producer = None;
                if !preroll {
                    *c = Stack { failed: true, ..Default::default() };
                    return None;
                }
            } else {
                if before != c.views.len() {
                    c.progress = Some(Instant::now());
                    if preroll {
                        self.ui.status = format!("Preparing HD preview  {}/{}", c.views.len(), total);
                    }
                }
                if preroll {
                    ctx.request_repaint_after(Duration::from_millis(45));
                }
                if c.views.len() == total {
                    c.producer = None;
                }
            }
        }
        if !c.producing() {
            c.reuse_held(preroll, first.frame, end, &self.session.project, q);
        }
        let feed = !c.producing() && c.should_feed(preroll);
        let started = Instant::now();
        let ready_wait = c.waiting_since.take().filter(|_| gpu.last_key == Some(key)).map_or(Duration::ZERO, |t| started.saturating_duration_since(t));
        let mut submitted = 0;
        while feed && first.frame + (c.count() as i64) < end && can_feed(hd_preroll, submitted, started.elapsed(), ready_wait) {
            if !preroll && !c.streaming {
                return None;
            }
            let next = FrameKey { frame: first.frame + c.count() as i64, ..first };
            let rate = self.session.sequence_rate();
            let plan = if hd_preroll { self.frames.hd_stack_plan(&next) } else { self.frames.get_plan(&next) };
            if plan.is_some()
                && let Some(trace) = &mut self.playback.startup
            {
                trace.once("first_plan");
            }
            // Feed the workers in order. Two eight-layer 4K plans already
            // occupy almost the entire normal plan cache.
            // Fill the native frame pool during HD preparation. Keep the
            // per-repaint submission limit and the disk queue unchanged.
            // The in-memory path appends held views directly.
            // Once the next plan is in hand its worker slot can already be
            // refilled, before submitting the GPU composition.
            let start = next.frame + i64::from(hd_preroll && plan.is_some());
            let (limit, slots, workers, ready) = plan_window(&self.frames, FrameKey { frame: start, ..next }, end, w, hd_preroll);
            let upcoming = pending_frames(start, limit, slots, workers, ready, |f| {
                c.request_plan(preroll, first.frame, f, || held_title_frame(&self.session.project, q, f))
            });
            for f in upcoming {
                self.frames.request(FrameKey { frame: f, ..next }, rate.tick_of(f), 1.0, &self.session.project, 1);
            }
            c.preparing = preroll;
            let Some(plan) = plan else {
                // A native worker normally wakes the monitor on completion.
                // Keep a fallback wake for cancelled or failed jobs.
                wake_waiting_preview(ctx, hd_preroll);
                break;
            };
            ctx.request_repaint();
            {
                let device = &gpu.render_state.device;
                let queue = &gpu.render_state.queue;
                if crate::gpu::plan_side(&plan.plan) > gpu.max_texture as usize {
                    return None;
                }
                #[cfg(not(target_arch = "wasm32"))]
                if !c.views.is_empty()
                    && let Some(s) = &mut c.spool
                {
                    s.submit(plan.clone(), recipe.take());
                }
                if c.views.is_empty() || !c.on_disk() {
                    let (view, size) = gpu.compositor.composite_prepared(&plan.plan, Some(&plan.prepared));
                    if size != (w, h) {
                        return None;
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(s) = &mut c.spool {
                        let saved = gpu.compositor.read_output().is_some_and(|(_, _, rgba)| s.push(rgba, plan.clone(), recipe.take()).is_ok());
                        if !saved {
                            *c = Stack { failed: true, ..Default::default() };
                            self.ui.status = "Could not store the 4K preview. Check temporary disk space.".into();
                            return None;
                        }
                    }
                    // Keep only the starting picture resident during a disk build.
                    if c.count() == c.views.len() || c.views.is_empty() {
                        let extent = view.texture().size();
                        let tex = device.create_texture(&wgpu::TextureDescriptor {
                            label: Some("FilmCraft UHD playback frame"),
                            size: extent,
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: view.texture().format(),
                            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                            view_formats: &[],
                        });
                        let mut encoder = device.create_command_encoder(&Default::default());
                        encoder.copy_texture_to_texture(view.texture().as_image_copy(), tex.as_image_copy(), extent);
                        queue.submit([encoder.finish()]);
                        c.views.push(tex.create_view(&Default::default()));
                    }
                }
                if first.frame + c.count() as i64 > next.frame {
                    c.progress = Some(Instant::now());
                }
                if preroll {
                    let resolution = if w == 1920 { "HD" } else { "4K" };
                    self.ui.status = format!("Preparing {resolution} preview  {}/{}", c.committed(), end - first.frame);
                }
            }
            submitted += 1;
            c.reuse_held(hd_preroll, first.frame, end, &self.session.project, q);
            self.playback.trace_stack(c, end - first.frame);
        }
        if hd_preroll && submitted > 0 {
            let next = FrameKey { frame: first.frame + c.count() as i64, ..first };
            if next.frame < end && self.frames.is_ready(&next) && std::env::var_os("FILMCRAFT_HD_LEGACY_PREROLL").is_none() {
                c.waiting_since = Some(Instant::now());
            }
        }
        let index = (key.frame - first.frame) as usize;
        let mut view = c.views.get(if c.still { 0 } else { index }).cloned();
        #[cfg(not(target_arch = "wasm32"))]
        if preroll && let Some(s) = &c.spool {
            c.streaming = s.enough(index, self.session.sequence_rate().as_f64());
            if !c.streaming {
                ctx.request_repaint();
            }
        }
        let mut ready = c.ready(key);
        #[cfg(not(target_arch = "wasm32"))]
        if ready && let Some(s) = &mut c.spool {
            match s.frame(index, &gpu.render_state.device, &gpu.render_state.queue) {
                Ok((loaded, primed)) => {
                    if loaded.is_some() || !preroll {
                        view = loaded;
                    }
                    ready = primed;
                    if preroll && !primed {
                        ctx.request_repaint();
                    }
                }
                Err(_) => {
                    *c = Stack { failed: true, ..Default::default() };
                    self.ui.status = "Could not read the 4K preview.".into();
                    return None;
                }
            }
        }
        if preroll {
            self.playback.preroll_ready = ready;
            c.preparing = !self.playback.preroll_ready;
            if !c.preparing {
                self.ui.status = tl!("Ready").to_string();
            }
        }
        let view = &view?;
        // A paused monitor can have the same key but point at the mutable
        // compositor output. Only reuse our own already bound HD copy.
        if hd && c.bound_hd == Some(key) && gpu.last_key == Some(key) && gpu.texture.is_some() {
            return gpu.texture;
        }
        let mut renderer = gpu.render_state.renderer.write();
        let dev = &gpu.render_state.device;
        let id = match gpu.texture {
            Some(id) => {
                renderer.update_egui_texture_from_wgpu_texture(dev, view, wgpu::FilterMode::Linear, id);
                id
            }
            None => renderer.register_native_texture(dev, view, wgpu::FilterMode::Linear),
        };
        gpu.texture = Some(id);
        gpu.size = (w, h);
        gpu.last_key = Some(key);
        c.bound_hd = hd.then_some(key);
        Some(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hd_worker_cap_restricts_missing_work_without_losing_cached_slots() {
        let mut ready = [false; 12];
        ready[0] = true;
        ready[2] = true;
        let pending = |limit| pending_frames(5, 15, 6, hd_plan_workers(8, limit), ready, |_| true).collect::<Vec<_>>();
        assert_eq!(pending(Some(2)), [6, 8]);
        assert_eq!(pending(Some(0)), pending(None));
        assert_eq!(pending(Some(usize::MAX)), pending(None));
        assert_eq!(pending(None), [6, 8, 9, 10]);
    }
    #[test]
    fn hd_refills_behind_out_of_order_plans_without_overbooking_memory() {
        let mut ready = [false; 12];
        ready[1] = true;
        ready[3] = true;
        let pending = |slots, workers, end| pending_frames(10, end, slots, workers, ready, |f| f != 12).collect::<Vec<_>>();
        assert_eq!(pending(8, 4, 99), [10, 14, 15, 16]);
        assert_eq!(pending(4, 4, 99), [10, 14]);
        assert_eq!(pending(8, 4, 14), [10]);
        assert_eq!(pending(12, 8, 99).len(), 8);
    }
    #[test]
    fn hd_batches_are_bounded_and_other_playback_keeps_one_submission() {
        assert!(can_feed(true, 0, Duration::from_millis(50), Duration::ZERO));
        assert!(can_feed(true, 3, Duration::from_millis(5), Duration::ZERO));
        assert!(!can_feed(true, 4, Duration::ZERO, Duration::ZERO));
        assert!(!can_feed(true, 1, Duration::from_millis(6), Duration::ZERO));
        assert!(can_feed(false, 0, Duration::ZERO, Duration::ZERO));
        assert!(!can_feed(false, 1, Duration::ZERO, Duration::ZERO));
    }
    #[test]
    fn ready_plans_can_drain_after_a_slow_repaint_without_unbounded_ui_work() {
        let elapsed = Duration::from_millis(10);
        let waited = Duration::from_millis(80);
        assert!(!can_feed(true, 2, elapsed, elapsed));
        assert!(can_feed(true, 2, elapsed, waited));
        assert!(!can_feed(true, lookahead(1920), elapsed, waited));
        assert!(can_feed(true, 3, elapsed * 2, waited));
        assert!(!can_feed(true, 2, Duration::from_millis(24), Duration::from_secs(1)));
        assert!(!can_feed(false, 1, elapsed, waited));
    }
    #[test]
    fn lookahead_skips_holds_but_always_requests_the_first_picture() {
        let mut holds = HoldWindow::default();
        assert!(holds.needs_plan(12, 12, true, || panic!("no prior frame")));
        assert!(!holds.needs_plan(12, 13, true, || panic!("fixed stack")));
        assert!(!holds.needs_plan(12, 13, false, || true));
        assert!(holds.needs_plan(12, 14, false, || false));
        assert!(holds.held(13, || panic!("already sampled")));
        assert!(!holds.held(14, || panic!("already sampled")));
        for f in 15..40 {
            assert!(!holds.held(f, || false));
        }
        assert_eq!(holds.0.len(), 16);
        assert!(!holds.held(13, || false));
    }

    #[test]
    fn silent_hd_backlog_drains_in_order_without_moving_the_clock() {
        let now = Instant::now();
        let mut since = None;
        let mut shown = 130;
        // A delayed refresh, followed by display refreshes at twice the
        // sequence rate. The due frame is always computed independently.
        for repaint in 0..18 {
            let due = 140 + repaint / 2;
            let lag = due - shown - 1;
            let at = now + Duration::from_secs_f64(repaint as f64 / 60.);
            let first = if recovery_allowed(&mut since, lag, 30., false, true, at) { shown + 1 } else { due };
            assert_eq!(first, shown + 1);
            shown = first;
        }
        assert!(since.is_none());
        assert!(!recovery_allowed(&mut since, 9, 30., false, false, now));
        assert!(!recovery_allowed(&mut since, 9, 30., true, false, now));
        assert!(!recovery_allowed(&mut since, 30, 30., false, true, now));
        assert!(recovery_allowed(&mut since, 9, 30., false, true, now));
        assert!(!recovery_allowed(&mut since, 9, 30., false, true, now + Duration::from_millis(300)));
    }
    #[test]
    fn returning_to_normal_lag_resets_the_extended_window() {
        let now = Instant::now();
        let later = now + std::time::Duration::from_millis(251);
        let mut since = None;
        assert!(within_recovery(&mut since, 4, 30.0, now));
        assert!(within_recovery(&mut since, 2, 30.0, later));
        assert!(since.is_none());
        assert!(within_recovery(&mut since, 4, 30.0, now));
        assert!(!within_recovery(&mut since, 4, 30.0, later));
    }
    #[test]
    fn hd_preparation_stays_in_memory_and_respects_the_budget() {
        assert!(hd_span(1920, 1080, 240, 7680));
        assert!(!hd_span(1920, 1080, 260, 7680));
        assert!(!hd_span(1920, 1080, 240, 1024));
        assert!(!hd_span(3840, 2160, 60, 7680));
    }
    #[test]
    fn native_package_layers_also_qualify_for_uhd_preparation() {
        use filmcraft_project::{graphic_design::GraphicMeta, gtemplate::TemplateLink};
        let mut meta = GraphicMeta::default();
        assert!(!package_title(None));
        assert!(!package_title(Some(&meta)));
        meta.template = Some(TemplateLink { id: "local-title".into(), ..Default::default() });
        assert!(!package_title(Some(&meta)));
        meta.template = Some(TemplateLink { id: "mogrt:example".into(), ..Default::default() });
        assert!(package_title(Some(&meta)));
    }

    #[test]
    fn fixed_stacks_exclude_keyed_graphics_and_mask_motion() {
        use filmcraft_project::{ParamValue, graphic};
        use filmcraft_time::Tick;
        let mut layer = graphic::new_text_layer("Demo", Default::default(), 32.);
        assert!(fixed_layer(&layer));
        layer.params.get_mut("opacity").unwrap().put_keyframe(Tick(14), ParamValue::Float(75.));
        assert!(!fixed_layer(&layer));
        let mut mask = graphic::new_text_layer("Mask", Default::default(), 32.);
        mask.params.insert("fc_native_mask".into(), filmcraft_project::Param::new(ParamValue::Text("[]".into())));
        assert!(!fixed_layer(&mask));
    }
    #[test]
    fn bounded_uhd_storage() {
        assert!(fits(240, 3840, 2160, 7680));
        assert!(!fits(250, 3840, 2160, 7680));
        assert!(!fits(240, 3840, 2160, 4096));
        assert!(!fits(0, 3840, 2160, 7680));
        assert!(!fits(i64::MAX, 3840, 2160, u64::MAX));
    }
}
