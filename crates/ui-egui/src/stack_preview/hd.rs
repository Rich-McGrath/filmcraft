//! Producer for a continuous, silent HD title. The monitor only presents
//! immutable textures. Upcoming plans and GPU uploads stay off the UI thread.
use super::{FrameKey, Target, held_title_frame, wgpu};
use crate::frames::{FrameServer, GpuPlan, PreviewPlanner};
use filmcraft_project::{ItemKind, Project, Sequence, graphic_design::RollMode};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

pub(super) struct Stream {
    cancel: Arc<AtomicBool>,
    incoming: mpsc::Receiver<wgpu::TextureView>,
}
impl Drop for Stream {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn continuous(project: &Project, q: &Sequence, first: i64, end: i64) -> bool {
    let rate = q.settings.frame_rate;
    if end - first < 48
        || !(23.0..=30.01).contains(&rate.as_f64())
        || q.multicam.is_some()
        || !q.caption_tracks.is_empty()
        || q.audio_tracks.iter().any(|t| !t.items.is_empty())
    {
        return false;
    }
    let start = rate.tick_of(first);
    let last = rate.tick_of(end - 1);
    let mut found = false;
    for track in q.video_tracks.iter().filter(|t| t.enabled) {
        if !track.transitions.is_empty() || !track.effects.is_empty() {
            return false;
        }
        for it in track.items.iter().filter(|it| it.enabled && it.start <= last && it.end() > start) {
            if found
                || it.start > start
                || it.end() <= last
                || it.multicam.is_some()
                || it.has_opacity_masks()
                || !matches!(project.item(it.item).map(|i| &i.kind), Some(ItemKind::Graphic { .. }))
                || !super::package_title(it.graphic.as_deref())
                || it.graphic.as_ref().is_none_or(|m| m.roll.mode != RollMode::Off)
            {
                return false;
            }
            found = true;
        }
    }
    found
}

// Keep the same cap on live plans, including those waiting for upload.
// On large hosts use the queue's spare slots for independent frames.
// This also leaves work for another core during serial layer painting.
const MAX_PLANS: usize = 15;
fn window(workers: usize, cpus: usize, limit: Option<usize>) -> usize {
    let max = if cpus >= 24 && workers >= 10 { MAX_PLANS } else { workers.min(12) };
    max.min(cpus.saturating_sub(2)).min(limit.filter(|&n| n > 0).unwrap_or(usize::MAX)).max(1)
}

// Keep many concurrent scanline jobs from repeatedly splitting across
// the whole machine. Small hosts retain the ordinary shared pool.
fn lanes(cpus: usize, workers: usize) -> usize {
    if cpus >= 24 && workers >= 6 { (cpus / workers).clamp(2, 4) } else { 0 }
}

impl Stream {
    pub(super) fn start(
        frames: &FrameServer,
        project: &Arc<Project>,
        first: FrameKey,
        end: i64,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ctx: &egui::Context,
    ) -> Option<Self> {
        let Target::SequencePlan(id, _) = first.target else { return None };
        let q = project.sequence(id)?;
        let cpus = std::thread::available_parallelism().ok()?.get();
        if cpus < 8 || !continuous(project, q, first.frame, end) {
            return None;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        // The channel and the monitor partition the same budgeted set of
        // views. Paused monitors needn't repaint to make room in the queue.
        let count = usize::try_from(end.checked_sub(first.frame)?).ok()?;
        if !super::hd_span(1920, 1080, count as i64, 2048) {
            return None;
        }
        let (tx, incoming) = mpsc::sync_channel(count);
        let seed = frames.hd_stack_plan(&first);
        let ctx = ctx.clone();
        let runner = Producer {
            planner: Arc::new(PreviewPlanner::new(frames, project.clone())),
            project: project.clone(),
            first,
            end,
            cancel: cancel.clone(),
            tx,
            workers: window(frames.workers(), cpus, std::env::var("FILMCRAFT_HD_PLAN_WORKERS").ok().and_then(|v| v.parse().ok())),
        };
        let (device, queue) = (device.clone(), queue.clone());
        std::thread::Builder::new()
            .name("filmcraft-hd".into())
            .spawn(move || {
                let finished = runner.run(device, queue, seed).is_some();
                if !runner.cancel.load(Ordering::Relaxed) {
                    if !finished {
                        log::warn!("HD producer stopped before the end of the sequence");
                    }
                    ctx.request_repaint();
                }
            })
            .ok()?;
        Some(Self { cancel, incoming })
    }
    pub(super) fn receive(&mut self, views: &mut Vec<wgpu::TextureView>, total: usize) -> Result<(), ()> {
        while views.len() < total {
            match self.incoming.try_recv() {
                Ok(view) => views.push(view),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return Err(()),
            }
        }
        Ok(())
    }
}

struct Producer {
    planner: Arc<PreviewPlanner>,
    project: Arc<Project>,
    first: FrameKey,
    end: i64,
    cancel: Arc<AtomicBool>,
    tx: mpsc::SyncSender<wgpu::TextureView>,
    workers: usize,
}
struct Task {
    key: FrameKey,
    time: filmcraft_time::Tick,
    send: Option<mpsc::Sender<(i64, Option<GpuPlan>)>>,
}
impl Drop for Task {
    fn drop(&mut self) {
        // A panic or cancellation must also resolve this slot. A shared
        // completion channel can't detect the loss of one worker.
        if let Some(send) = self.send.take() {
            let _ = send.send((self.key.frame, None));
        }
    }
}

#[derive(Default)]
enum Picture<T> {
    #[default]
    Pending,
    Hold,
    Ready(T),
}

// Keep only finished GPU views here. Publish the contiguous prefix so a
// late frame can never shift a picture or a hold onto the wrong tick.
struct Timeline<T> {
    slots: Vec<Picture<T>>,
    head: usize,
    previous: Option<T>,
}
impl<T: Clone> Timeline<T> {
    fn new(len: usize) -> Self {
        Self { slots: (0..len).map(|_| Picture::Pending).collect(), head: 0, previous: None }
    }
    fn flush(&mut self, tx: &mpsc::SyncSender<T>) -> Option<()> {
        while let Some(slot) = self.slots.get_mut(self.head) {
            match std::mem::take(slot) {
                Picture::Pending => break,
                Picture::Hold => (),
                Picture::Ready(view) => self.previous = Some(view),
            }
            tx.send(self.previous.clone()?).ok()?;
            self.head += 1;
        }
        Some(())
    }
}
impl Producer {
    // Dropping the sender wakes idle workers.
    fn pool(&self) -> Option<mpsc::Sender<Task>> {
        let (tx, rx) = mpsc::channel::<Task>();
        let jobs = Arc::new(Mutex::new(rx));
        let count = lanes(std::thread::available_parallelism().ok()?.get(), self.workers);
        // Keep an explicit global Rayon thread budget authoritative.
        let count = if std::env::var_os("RAYON_NUM_THREADS").is_some() { 0 } else { count };
        for i in 0..self.workers {
            let (planner, cancel, queue) = (self.planner.clone(), self.cancel.clone(), jobs.clone());
            std::thread::Builder::new()
                .name(format!("filmcraft-hd-{i}"))
                .spawn(move || {
                    let consume = || {
                        while !cancel.load(Ordering::Relaxed) {
                            let job = queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner).recv();
                            let Ok(mut job) = job else { break };
                            let plan = planner.frame(job.key, job.time, cancel.clone());
                            if job.send.take().unwrap().send((job.key.frame, plan)).is_err() {
                                break;
                            }
                        }
                    };
                    if count > 0
                        && let Ok(pool) = rayon::ThreadPoolBuilder::new().num_threads(count).thread_name(move |n| format!("filmcraft-rows-{i}-{n}")).build()
                    {
                        pool.install(consume);
                    } else {
                        consume();
                    }
                })
                .ok()?;
        }
        Some(tx)
    }
    fn run(&self, device: wgpu::Device, queue: wgpu::Queue, seed: Option<Arc<GpuPlan>>) -> Option<()> {
        let Target::SequencePlan(id, _) = self.first.target else { return None };
        let q = self.project.sequence(id)?;
        let rate = q.settings.frame_rate;
        let jobs = self.pool()?;
        let mut compositor = filmcraft_gpu::GpuCompositor::new(&device, &queue);
        // A few plans can finish out of order without starving the workers.
        // A single HD RGBA32F plan plus its upload takes about 48 MiB.
        let capacity = (self.workers + 3).min(MAX_PLANS);
        let (send, ready) = mpsc::channel();
        let mut pending = 0;
        let mut output = Timeline::new((self.end - self.first.frame) as usize);
        // Own the first frame too. A paused monitor can reuse the same
        // plan but must never lend its mutable presentation texture.
        let mut next = self.first.frame;
        if let Some(plan) = seed {
            if self.cancel.load(Ordering::Relaxed) || crate::gpu::plan_side(&plan.plan) > device.limits().max_texture_dimension_2d as usize {
                return None;
            }
            let (view, size) = compositor.composite_prepared_owned(&plan.plan, Some(&plan.prepared));
            if size != (1920, 1080) {
                return None;
            }
            output.slots[0] = Picture::Ready(view);
            next += 1;
        }
        loop {
            while next < self.end && pending < capacity {
                if self.cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let frame = next;
                next += 1;
                if frame > self.first.frame && held_title_frame(&self.project, q, frame) {
                    output.slots[(frame - self.first.frame) as usize] = Picture::Hold;
                    continue;
                }
                let key = FrameKey { frame, ..self.first };
                jobs.send(Task { key, time: rate.tick_of(frame), send: Some(send.clone()) }).ok()?;
                pending += 1;
            }
            output.flush(&self.tx)?;
            if pending == 0 {
                return (output.head == output.slots.len()).then_some(());
            }
            // Upload whichever CPU plan finishes first and immediately
            // refill its slot, even if an earlier frame is still rendering.
            let (frame, plan) = ready.recv().ok()?;
            let plan = plan?;
            pending -= 1;
            if self.cancel.load(Ordering::Relaxed) || crate::gpu::plan_side(&plan.plan) > device.limits().max_texture_dimension_2d as usize {
                return None;
            }
            let (view, size) = compositor.composite_prepared_owned(&plan.plan, Some(&plan.prepared));
            if size != (1920, 1080) {
                return None;
            }
            output.slots[(frame - self.first.frame) as usize] = Picture::Ready(view);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn out_of_order_uploads_do_not_move_holds_or_skip_missing_pictures() {
        let (tx, rx) = mpsc::sync_channel(6);
        let mut output = Timeline::new(6);
        output.slots[3] = Picture::Ready(3);
        output.slots[1] = Picture::Hold;
        output.slots[4] = Picture::Hold;
        output.slots[5] = Picture::Ready(5);
        output.flush(&tx).unwrap();
        assert!(rx.try_recv().is_err());
        output.slots[0] = Picture::Ready(0);
        output.flush(&tx).unwrap();
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [0, 0]);
        output.slots[2] = Picture::Ready(2);
        output.flush(&tx).unwrap();
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [2, 3, 3, 5]);
        assert_eq!(output.head, 6);
    }
    #[test]
    fn window_caps_large_machines_and_preserves_smaller_configurations() {
        assert_eq!(lanes(20, 8), 0);
        assert_eq!(lanes(24, 12), 2);
        assert_eq!(lanes(24, 8), 3);
        assert_eq!(lanes(64, 12), 4);
        assert_eq!(window(10, 24, None), MAX_PLANS);
        assert_eq!(window(10, 24, Some(12)), 12);
        assert_eq!(window(10, 24, Some(64)), MAX_PLANS);
        assert_eq!(window(10, 22, None), 10);
        assert_eq!(lanes(24, MAX_PLANS), 2);
        assert_eq!(window(10, 24, Some(6)), 6);
        assert_eq!(window(8, 20, None), 8);
        assert_eq!(window(6, 8, None), 6);
        assert_eq!(window(10, 24, Some(0)), MAX_PLANS);
    }
    #[test]
    fn a_closed_stream_cannot_publish_an_incomplete_range() {
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, incoming) = mpsc::sync_channel(1);
        let mut stream = Stream { cancel: cancel.clone(), incoming };
        let mut views = Vec::new();
        assert!(stream.receive(&mut views, 1).is_ok());
        assert!(views.is_empty());
        drop(tx);
        assert!(stream.receive(&mut views, 1).is_err());
        drop(stream);
        assert!(cancel.load(Ordering::Relaxed));
    }
}
