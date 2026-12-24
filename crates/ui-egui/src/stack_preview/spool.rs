//! Lossless scratch storage for long UHD previews. The renderer owns the
//! writer. A bounded background reader uploads upcoming frames to the GPU.
use super::bank::{Bank, Recipe};
use eframe::wgpu;
use filmcraft_render::plan::FramePlan;
#[derive(Clone)]
enum Ready {
    Disk(u64, usize),
    Layers(Arc<FramePlan>),
}
#[derive(Clone)]
enum Picture {
    File(usize),
    Layers(Arc<FramePlan>),
}

use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
};

const WIDTH: u32 = 3840;
const HEIGHT: u32 = 2160;
const BYTES: usize = WIDTH as usize * HEIGHT as usize * 4;
const BLOCK: usize = 256;
const AHEAD: usize = 16;
const TRANSFER: usize = 2;
// At most AHEAD views are kept by the monitor, TRANSFER are queued, and
// one send can be pending. Leave extra separation from the last display.
const SLOTS: usize = AHEAD + TRANSFER + 6;

// Omit flat blocks (especially empty title backgrounds). Store each block's
// own pixel, so this works for arbitrary RGBA including partial transparency.
fn pack(pixels: &[u8], out: &mut Vec<u8>) {
    out.clear();
    let mut last = None;
    for chunk in pixels.as_chunks::<BLOCK>().0 {
        if chunk[4..] == chunk[..BLOCK - 4] {
            if let Some(i) = last
                && out[i] < 255
                && out[i + 1..i + 5] == chunk[..4]
            {
                out[i] += 1;
            } else {
                last = Some(out.len());
                out.push(1);
                out.extend_from_slice(&chunk[..4]);
            }
        } else {
            last = None;
            out.push(0);
            out.extend_from_slice(chunk);
        }
    }
}

fn unpack(mut src: &[u8], mut dst: &mut [u8]) -> Option<()> {
    while let Some((&count, rest)) = src.split_first() {
        if count == 0 {
            let (raw, tail) = rest.split_at_checked(BLOCK)?;
            let (out, next) = dst.split_at_mut_checked(BLOCK)?;
            out.copy_from_slice(raw);
            dst = next;
            src = tail;
        } else {
            let (color, tail) = rest.split_at_checked(4)?;
            let (out, next) = dst.split_at_mut_checked(BLOCK * usize::from(count))?;
            out.as_chunks_mut::<4>().0.fill(color.try_into().ok()?);
            dst = next;
            src = tail;
        }
    }
    dst.is_empty().then_some(())
}

type SharedFile = Arc<Mutex<File>>;
struct Reader {
    cancelled: Arc<AtomicBool>,
    next: usize,
    window: VecDeque<wgpu::TextureView>,
    incoming: mpsc::Receiver<wgpu::TextureView>,
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

#[derive(Default)]
struct Index {
    direct: usize,
    records: Vec<Picture>,
    stored: Vec<Ready>,
    committed: usize,
}
impl Index {
    fn advance(&mut self) {
        while self.records.get(self.committed).is_some_and(|n| match n {
            Picture::File(i) => *i < self.stored.len(),
            Picture::Layers(_) => true,
        }) {
            self.committed += 1;
        }
    }
}

enum Job {
    First(Vec<u8>, Arc<crate::frames::GpuPlan>, Option<Recipe>),
    Plan(Arc<crate::frames::GpuPlan>, Option<Recipe>),
}

pub(super) struct Spool {
    file: SharedFile,
    index: Arc<Mutex<Index>>,
    size: Arc<AtomicU64>,
    tx: Option<mpsc::SyncSender<Job>>,
    task: std::thread::JoinHandle<io::Result<()>>,
    submitted: usize,
    pub(super) bank: Bank,
    pub(super) layered: usize,
    count: usize,
    total: usize,
    began: web_time::Instant,
    reader: Option<Reader>,
}

// Reserve three seconds for scheduling and the last upload. Discount measured
// throughput because disk reads, GPU presentation and Adobe may compete.
fn buffered(done: usize, total: usize, start: usize, seconds: f64, fps: f64) -> bool {
    if done >= total {
        return true;
    }
    let playable = done.saturating_sub(start) as f64 / fps;
    let remaining = (total - done) as f64;
    playable >= 5.0 && remaining <= (playable - 3.0) * (0.48 * done as f64 / seconds.max(0.001)).min(1.65)
}

// A readback waits for submissions on its device. Keep these waits off
// the monitor device, matching the adapter and feature set of the prepared plans.
fn preview_device(info: &wgpu::AdapterInfo, features: wgpu::Features) -> Option<(wgpu::Device, wgpu::Queue)> {
    if info.backend == wgpu::Backend::Gl {
        return None;
    }
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = info.backend.into();
    desc.flags = desc.flags.with_env();
    desc.backend_options = desc.backend_options.with_env();
    let instance = wgpu::Instance::new(desc);
    let adapter = pollster::block_on(instance.enumerate_adapters(info.backend.into())).into_iter().find(|a| {
        let id = a.get_info();
        id.device == info.device && id.vendor == info.vendor && id.name == info.name
    })?;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_features: features, ..Default::default() })).ok()
}

impl Spool {
    pub(super) fn create(total: usize, info: wgpu::AdapterInfo, device: &wgpu::Device, queue: &wgpu::Queue) -> io::Result<Self> {
        let file = Arc::new(Mutex::new(tempfile::tempfile()?));
        let index = Arc::new(Mutex::new(Index::default()));
        let progress = index.clone();
        let size = Arc::new(AtomicU64::new(0));
        let (tx, rx) = mpsc::sync_channel::<Job>(1);
        let dest = file.clone();
        let bytes = size.clone();
        let device = device.clone();
        let queue = queue.clone();
        let bank = Bank::default();
        let tiles = bank.clone();
        let task = std::thread::Builder::new().name("filmcraft-uhd-writer".into()).spawn(move || {
            let mut packed = Vec::new();
            let mut end = 0;
            let (device, queue) = preview_device(&info, device.features()).unwrap_or((device, queue));
            let mut compositor = filmcraft_gpu::GpuCompositor::new(&device, &queue);
            for job in rx {
                let rgba = match job {
                    Job::First(pixels, plan, recipe) => {
                        tiles.learn(recipe.as_ref(), &plan.plan);
                        pixels
                    }
                    Job::Plan(plan, recipe) => {
                        tiles.learn(recipe.as_ref(), &plan.plan);
                        if let Some(plan) = recipe.as_ref().and_then(|r| tiles.lookup(r)) {
                            let mut map = progress.lock().map_err(|_| io::ErrorKind::Other)?;
                            map.stored.push(Ready::Layers(plan));
                            map.direct += 1;
                            map.advance();
                            continue;
                        }
                        let (_, size) = compositor.composite_prepared(&plan.plan, Some(&plan.prepared));
                        if size != (WIDTH, HEIGHT) {
                            return Err(io::ErrorKind::InvalidData.into());
                        }
                        compositor.read_output().ok_or(io::ErrorKind::Other)?.2
                    }
                };
                if rgba.len() != BYTES {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                pack(&rgba, &mut packed);
                if end + packed.len() as u64 > 48 * 1024 * 1024 * 1024 {
                    return Err(io::ErrorKind::StorageFull.into());
                }
                {
                    let mut f = dest.lock().map_err(|_| io::ErrorKind::Other)?;
                    f.seek(SeekFrom::Start(end))?;
                    f.write_all(&packed)?;
                }
                let mut map = progress.lock().map_err(|_| io::ErrorKind::Other)?;
                map.stored.push(Ready::Disk(end, packed.len()));
                end += packed.len() as u64;
                bytes.store(end, Ordering::Relaxed);
                map.advance();
            }
            Ok(())
        })?;
        Ok(Self { bank, layered: 0, file, index, size, tx: Some(tx), task, submitted: 0, count: 0, total, began: web_time::Instant::now(), reader: None })
    }
    pub(super) fn count(&self) -> usize {
        self.count
    }
    pub(super) fn committed(&self) -> usize {
        self.index.lock().map_or(0, |m| m.committed)
    }
    pub(super) fn bytes(&self) -> u64 {
        self.size.load(Ordering::Relaxed)
    }
    pub(super) fn live_layers(&self) -> usize {
        self.layered + self.index.lock().map_or(0, |i| i.direct)
    }
    pub(super) fn unique(&self) -> usize {
        self.submitted + self.layered
    }
    pub(super) fn enough(&self, start: usize, fps: f64) -> bool {
        buffered(self.committed(), self.total, start, self.began.elapsed().as_secs_f64(), fps)
    }
    pub(super) fn failed(&self) -> bool {
        self.task.is_finished() && self.committed() < self.total
    }
    fn append(&mut self, earlier: Option<usize>) {
        let mut m = self.index.lock().unwrap_or_else(|e| e.into_inner());
        let id = earlier.map_or_else(|| Picture::File(self.submitted), |i| m.records[i].clone());
        m.records.push(id);
        m.advance();
        self.count += 1;
        if earlier.is_none() {
            self.submitted += 1;
        }
        if self.count == self.total {
            self.tx = None;
        }
    }
    pub(super) fn resolve(
        &mut self,
        reuse: &mut super::reuse::Reuse,
        project: &filmcraft_project::Project,
        sequence: &filmcraft_project::Sequence,
        at: filmcraft_time::Tick,
    ) -> Result<(), Option<Recipe>> {
        if let Some(previous) = reuse.earlier(at, self.count()) {
            self.reuse(previous);
        } else {
            let recipe = super::bank::recipe(project, sequence, at);
            let Some(plan) = recipe.as_ref().and_then(|parts| self.bank.lookup(parts)) else { return Err(recipe) };
            self.layer(plan);
        }
        Ok(())
    }
    fn reuse(&mut self, earlier: usize) {
        self.append(Some(earlier));
    }
    pub(super) fn layer(&mut self, plan: Arc<FramePlan>) {
        let mut m = self.index.lock().unwrap_or_else(|e| e.into_inner());
        m.records.push(Picture::Layers(plan));
        m.advance();
        self.count += 1;
        self.layered += 1;
        if self.count == self.total {
            self.tx = None;
        }
    }
    pub(super) fn push(&mut self, pixels: Vec<u8>, plan: Arc<crate::frames::GpuPlan>, recipe: Option<Recipe>) -> io::Result<()> {
        self.tx.as_ref().ok_or(io::ErrorKind::BrokenPipe)?.try_send(Job::First(pixels, plan, recipe)).map_err(|_| io::ErrorKind::BrokenPipe)?;
        self.append(None);
        Ok(())
    }
    pub(super) fn submit(&mut self, plan: Arc<crate::frames::GpuPlan>, recipe: Option<Recipe>) {
        if let Some(tx) = &self.tx
            && tx.try_send(Job::Plan(plan, recipe)).is_ok()
        {
            self.append(None);
        }
    }
    fn start(&mut self, start: usize, device: &wgpu::Device, queue: &wgpu::Queue) -> io::Result<()> {
        let index = self.index.clone();
        let total = self.total;
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let file = self.file.clone();

        let device = device.clone();
        let queue = queue.clone();
        let (tx, rx) = mpsc::sync_channel(TRANSFER);
        std::thread::Builder::new().name("filmcraft-uhd-preview".into()).spawn(move || {
            let mut packed = Vec::new();
            let mut pixels = vec![0; BYTES];
            let extent = wgpu::Extent3d { width: WIDTH, height: HEIGHT, depth_or_array_layers: 1 };
            let mut compositor = None;
            let mut slots = Vec::with_capacity(SLOTS);
            for (i, n) in (start..total).enumerate() {
                let picture = loop {
                    if stop.load(Ordering::Acquire) {
                        return;
                    }
                    let Ok(m) = index.lock() else { return };
                    if n < m.committed {
                        break match &m.records[n] {
                            Picture::File(id) => m.stored[*id].clone(),
                            Picture::Layers(plan) => Ready::Layers(plan.clone()),
                        };
                    }
                    drop(m);
                    std::thread::sleep(std::time::Duration::from_millis(3));
                };
                if slots.len() < SLOTS {
                    let texture = device.create_texture(&wgpu::TextureDescriptor {
                        label: Some("FilmCraft UHD lookahead"),
                        size: extent,
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                        view_formats: &[],
                    });
                    slots.push(texture.create_view(&Default::default()));
                }
                let view = &slots[i % SLOTS];
                match picture {
                    Ready::Disk(offset, length) => {
                        packed.resize(length, 0);
                        {
                            let Ok(mut f) = file.lock() else { return };
                            if f.seek(SeekFrom::Start(offset)).and_then(|_| f.read_exact(&mut packed)).is_err() {
                                return;
                            }
                        }
                        if unpack(&packed, &mut pixels).is_none() {
                            return;
                        }
                        queue.write_texture(
                            view.texture().as_image_copy(),
                            &pixels,
                            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(WIDTH * 4), rows_per_image: Some(HEIGHT) },
                            extent,
                        );
                        queue.submit([]);
                    }
                    Ready::Layers(plan) => {
                        let gpu = compositor.get_or_insert_with(|| filmcraft_gpu::GpuCompositor::new(&device, &queue));
                        let (output, size) = gpu.composite_prepared(&plan, None);
                        if size != (WIDTH, HEIGHT) {
                            return;
                        }
                        let mut encoder = device.create_command_encoder(&Default::default());
                        encoder.copy_texture_to_texture(output.texture().as_image_copy(), view.texture().as_image_copy(), extent);
                        queue.submit([encoder.finish()]);
                    }
                }
                if tx.send(view.clone()).is_err() {
                    return;
                }
            }
        })?;
        self.reader = Some(Reader { cancelled, next: start, window: VecDeque::new(), incoming: rx });
        Ok(())
    }

    pub(super) fn frame(&mut self, index: usize, device: &wgpu::Device, queue: &wgpu::Queue) -> io::Result<(Option<wgpu::TextureView>, bool)> {
        if self.reader.as_ref().is_none_or(|r| index < r.next || index > r.next + r.window.len()) {
            self.start(index, device, queue)?;
        }
        let total = self.total;
        let r = self.reader.as_mut().ok_or(io::ErrorKind::Other)?;
        while r.next < index {
            r.window.pop_front();
            r.next += 1;
        }
        let want = AHEAD.min(total - index);
        while r.window.len() < want {
            match r.incoming.try_recv() {
                Ok(view) => r.window.push_back(view),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return Err(io::ErrorKind::UnexpectedEof.into()),
            }
        }
        Ok((r.window.front().cloned(), r.window.len() == want))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn early_start_accounts_for_throughput_and_seeks() {
        assert!(!buffered(600, 2100, 0, 30.0, 30.0));
        assert!(!buffered(1800, 2100, 0, 90.0, 30.0));
        assert!(buffered(2020, 2100, 0, 90.0, 30.0));
        assert!(!buffered(1800, 2100, 1750, 90.0, 30.0));
        assert!(buffered(2100, 2100, 2099, 100.0, 30.0));
    }
    #[test]
    fn publication_waits_for_contiguous_writes() {
        let mut m = Index { records: vec![Picture::File(0), Picture::File(1), Picture::File(0)], stored: vec![Ready::Disk(0, 4)], direct: 0, committed: 0 };
        m.advance();
        assert_eq!(m.committed, 1);
        m.stored.push(Ready::Disk(4, 7));
        m.advance();
        assert_eq!(m.committed, 3);
    }
    #[test]
    fn run_length_boundary_and_truncation() {
        let repeated = vec![15; BLOCK * 513];
        let mut packed = vec![];
        pack(&repeated, &mut packed);
        assert_eq!(packed.len(), 15);
        let mut dst = vec![0; repeated.len()];
        unpack(&packed, &mut dst).unwrap();
        assert_eq!(dst, repeated);
        assert!(unpack(&packed, &mut dst[4..]).is_none());
    }

    #[test]
    fn round_trips_flat_and_detailed_alpha_blocks() {
        assert_eq!(BYTES % BLOCK, 0);
        let mut rgba = [7u8; BLOCK * 3];
        for (n, v) in rgba[BLOCK..2 * BLOCK].iter_mut().enumerate() {
            *v = n as u8;
        }
        rgba[2 * BLOCK..].as_chunks_mut::<4>().0.fill([13, 64, 255, 127]);
        let mut packed = vec![];
        pack(&rgba, &mut packed);
        let mut actual = [0; BLOCK * 3];
        assert!(packed.len() < rgba.len());
        assert_eq!(unpack(&packed, &mut actual), Some(()));
        assert_eq!(rgba, actual);
        packed.pop();
        assert_eq!(unpack(&packed, &mut actual), None);
    }
}
