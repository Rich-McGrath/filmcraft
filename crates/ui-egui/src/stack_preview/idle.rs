//! Prepare a single dense HD title during a quiet pause at its in point.
//! Only the producer and immutable pictures are shared with the next Play.
//! No clock, UI texture or editor state is changed during a pause.
use super::{Duration, FilmcraftApp, FrameKey, Instant, Stack, Target, eligible_span, fixed_stack, hd, hd_span};

const SETTLE: Duration = Duration::from_millis(450);
const IDLE_POLL: Duration = Duration::from_millis(180);

#[derive(Clone, Copy, PartialEq, Eq)]
struct Span {
    key: FrameKey,
    end: i64,
    epoch: u64,
}

#[derive(Default)]
pub(super) struct Idle {
    observed: Option<Span>,
    since: Option<Instant>,
    active: bool,
}

impl Idle {
    pub(super) fn active(&self) -> bool {
        self.active
    }

    pub(super) fn blocked(first: Option<FrameKey>, end: i64, epoch: u64) -> Self {
        Self { observed: first.map(|key| Span { key, end, epoch }), ..Self::default() }
    }

    // None means the current range already had its opportunity. A new
    // frame, project, revision or output configuration resets the delay.
    fn remaining(&mut self, span: Span, now: Instant) -> Option<Duration> {
        if self.observed != Some(span) {
            self.observed = Some(span);
            self.since = Some(now);
        }
        let wait = SETTLE.saturating_sub(now.saturating_duration_since(self.since?));
        if wait.is_zero() {
            self.since = None;
        }
        Some(wait)
    }
}

impl FilmcraftApp {
    pub(crate) fn warm_paused_title(&mut self, ctx: &egui::Context, key: FrameKey, end: i64, stable: bool) {
        let epoch = self.session.document_epoch;
        let now = Instant::now();
        let Some(gpu) = self.gpu.as_mut() else { return };
        let c = &mut gpu.stack;
        let span = Span { key, end, epoch };
        let allowed = stable
            && key.size == 1000
            && !key.draft
            && !self.source_playback.clock.playing
            && !self.session.voiceover.recording()
            && self.ui.mode != crate::state::Mode::Export
            && !gpu.broken.load(std::sync::atomic::Ordering::Relaxed);
        if c.warming() {
            if !allowed || c.idle.observed != Some(span) {
                c.discard();
                return;
            }
            let before = c.views.len();
            let total = (end - key.frame) as usize;
            if c.producer.as_mut().is_none_or(|stream| stream.receive(&mut c.views, total).is_err()) {
                c.discard();
                return;
            }
            if c.views.len() > before {
                c.progress = Some(now);
            }
            if c.views.len() == total {
                c.producer = None;
                c.idle.active = false;
                c.touched = Some(now);
            } else if c.progress.is_some_and(|p| now.duration_since(p) > Duration::from_secs(15)) {
                c.discard();
            } else {
                ctx.request_repaint_after(IDLE_POLL);
            }
            return;
        }
        if c.first.is_some() || !allowed {
            if c.idle.since.is_some() {
                c.idle = Idle::default();
            }
            return;
        }
        let Target::SequencePlan(id, _) = key.target else { return };
        let Some(q) = self.session.active_sequence() else { return };
        let Some(budget) = option_env!("FILMCRAFT_STACK_CACHE_MIB").and_then(|s| s.parse().ok()) else { return };
        let count = end.saturating_sub(key.frame);
        if count < 48 || !hd_span(q.settings.width, q.settings.height, count, budget) || Some(id) != self.session.state.active_sequence {
            return;
        }
        let Some(wait) = c.idle.remaining(span, now) else { return };
        if !wait.is_zero() {
            ctx.request_repaint_after(wait);
            return;
        }
        let at = q.settings.frame_rate.tick_of(key.frame);
        if !eligible_span(q, at, count, budget)
            || !q.video_tracks.iter().filter(|t| t.enabled).flat_map(|t| &t.items).any(|it| it.enabled && q.settings.frame_rate.frame_at(it.start) == key.frame)
            || fixed_stack(&self.session.project, q, key.frame, end)
        {
            return;
        }
        let Some(stream) = hd::Stream::start(&self.frames, &self.session.project, key, end, &gpu.render_state.device, &gpu.render_state.queue, ctx) else {
            return;
        };
        *c = Stack {
            idle: Idle { observed: Some(span), since: None, active: true },
            first: Some(key),
            end,
            epoch,
            producer: Some(stream),
            touched: Some(now),
            progress: Some(now),
            ..Stack::default()
        };
        ctx.request_repaint_after(IDLE_POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn span() -> Span {
        let target = Target::SequencePlan(filmcraft_project::ItemId(1), filmcraft_render::plan::DeviceCaps::NONE);
        Span { key: FrameKey { target, frame: 0, size: 1000, revision: 1, draft: false }, end: 240, epoch: 2 }
    }
    #[test]
    fn idle_waits_for_stability_and_only_runs_once_per_range() {
        let mut idle = Idle::default();
        let now = Instant::now();
        let mut a = span();
        assert_eq!(idle.remaining(a, now), Some(SETTLE));
        a.key.revision += 1;
        assert_eq!(idle.remaining(a, now + SETTLE), Some(SETTLE));
        assert_eq!(idle.remaining(a, now + SETTLE * 2), Some(Duration::ZERO));
        assert_eq!(idle.remaining(a, now + SETTLE * 3), None);
    }
    #[test]
    fn stop_blocks_relaunch_until_the_requested_range_changes() {
        let a = span();
        let now = Instant::now();
        for b in [
            Span { epoch: 3, ..a },
            Span { end: 239, ..a },
            Span { key: FrameKey { frame: 1, ..a.key }, ..a },
            Span { key: FrameKey { revision: 2, ..a.key }, ..a },
            Span { key: FrameKey { size: 500, ..a.key }, ..a },
        ] {
            let mut idle = Idle::blocked(Some(a.key), a.end, a.epoch);
            assert_eq!(idle.remaining(a, now), None);
            assert_eq!(idle.remaining(b, now), Some(SETTLE));
        }
    }
}
