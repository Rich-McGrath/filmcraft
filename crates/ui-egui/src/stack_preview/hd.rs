//! Producer for a continuous, silent HD title. The monitor only presents
//! immutable textures. Upcoming plans and GPU uploads stay off the UI thread.
use super::{FrameKey, Target, held_title_frame, wgpu};
use crate::frames::{FrameServer, GpuPlan, PreviewPlanner};
use filmcraft_project::{ItemKind, Project, Sequence, graphic_design::RollMode};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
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

// Only lightweight descriptors wait behind the active window.
fn window(workers: usize, cpus: usize, limit: Option<usize>) -> usize {
    let max = if cpus >= 24 && workers >= 10 { 12 } else { workers };
    max.min(cpus.saturating_sub(2)).min(limit.filter(|&n| n > 0).unwrap_or(usize::MAX)).clamp(1, 12)
}

// Keep many concurrent scanline jobs from repeatedly splitting across
// the whole machine. Small hosts retain the ordinary shared pool.
fn lanes(cpus: usize, workers: usize) -> usize {
    if cpus >= 24 && workers >= 6 { (cpus / workers).clamp(2, 4) } else { 0 }
}

impl Stream {
    pub(super) fn start(frames: &FrameServer, project: &Arc<Project>, first: FrameKey, end: i64, device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Self> {
        let Target::SequencePlan(id, _) = first.target else { return None };
        let q = project.sequence(id)?;
        let cpus = std::thread::available_parallelism().ok()?.get();
        if cpus < 8 || !continuous(project, q, first.frame, end) {
            return None;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, incoming) = mpsc::sync_channel(8);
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
                if runner.run(device, queue).is_none() && !runner.cancel.load(Ordering::Relaxed) {
                    log::warn!("HD producer stopped before the end of the sequence");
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
    send: mpsc::SyncSender<Option<GpuPlan>>,
}
enum Pending {
    Hold,
    Render(mpsc::Receiver<Option<GpuPlan>>),
}
impl Producer {
    // Dropping the sender wakes idle workers. On a failed job its receiver
    // disconnects, so no later frame can be mislabeled as the missing one.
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
                            let Ok(job) = job else { break };
                            let plan = planner.frame(job.key, job.time, cancel.clone());
                            if job.send.send(plan).is_err() {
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
    fn run(&self, device: wgpu::Device, queue: wgpu::Queue) -> Option<()> {
        let Target::SequencePlan(id, _) = self.first.target else { return None };
        let q = self.project.sequence(id)?;
        let rate = q.settings.frame_rate;
        let jobs = self.pool()?;
        let mut compositor = filmcraft_gpu::GpuCompositor::new(&device, &queue);
        // A few plans can finish out of order without starving the workers.
        // A single HD RGBA32F plan plus its upload takes about 48 MiB.
        let capacity = (self.workers + 3).min(15);
        let mut pending = VecDeque::with_capacity(capacity);
        // The first picture comes from the ordinary monitor. Start with
        // an independent texture before sharing holds within this stream.
        let mut next = self.first.frame + 1;
        let mut previous = None;
        while next < self.end || !pending.is_empty() {
            while next < self.end && pending.len() < capacity {
                if self.cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let frame = next;
                next += 1;
                if frame > self.first.frame + 1 && held_title_frame(&self.project, q, frame) {
                    pending.push_back(Pending::Hold);
                    continue;
                }
                let key = FrameKey { frame, ..self.first };
                let (send, rx) = mpsc::sync_channel(1);
                jobs.send(Task { key, time: rate.tick_of(frame), send }).ok()?;
                pending.push_back(Pending::Render(rx));
            }
            if let Pending::Render(rx) = pending.pop_front()? {
                let plan = rx.recv().ok()??;
                if self.cancel.load(Ordering::Relaxed) || crate::gpu::plan_side(&plan.plan) > device.limits().max_texture_dimension_2d as usize {
                    return None;
                }
                let (view, size) = compositor.composite_prepared_owned(&plan.plan, Some(&plan.prepared));
                if size != (1920, 1080) {
                    return None;
                }
                previous = Some(view);
            }
            self.tx.send(previous.clone()?).ok()?;
        }
        Some(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn window_caps_large_machines_and_preserves_smaller_configurations() {
        assert_eq!(lanes(20, 8), 0);
        assert_eq!(lanes(24, 12), 2);
        assert_eq!(lanes(24, 8), 3);
        assert_eq!(lanes(64, 12), 4);
        assert_eq!(window(10, 24, None), 12);
        assert_eq!(window(10, 24, Some(6)), 6);
        assert_eq!(window(8, 20, None), 8);
        assert_eq!(window(6, 8, None), 6);
        assert_eq!(window(10, 24, Some(0)), 12);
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
