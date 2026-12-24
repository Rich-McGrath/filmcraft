//! Lossless scratch storage for long UHD previews. The renderer owns the
//! writer. A bounded background reader uploads upcoming frames to the GPU.
use eframe::wgpu;
use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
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
    next: usize,
    window: VecDeque<wgpu::TextureView>,
    incoming: mpsc::Receiver<wgpu::TextureView>,
}

pub(super) struct Spool {
    file: SharedFile,
    offsets: Arc<Vec<u64>>,
    // Multiple timeline positions can address one immutable file record.
    records: Arc<Vec<usize>>,
    size: Arc<AtomicU64>,
    writer: Option<Writer>,
    reader: Option<Reader>,
}

struct Writer {
    tx: mpsc::SyncSender<Vec<u8>>,
    task: std::thread::JoinHandle<io::Result<Vec<u64>>>,
    submitted: usize,
}

impl Spool {
    pub(super) fn create() -> io::Result<Self> {
        let file = Arc::new(Mutex::new(tempfile::tempfile()?));
        let size = Arc::new(AtomicU64::new(0));
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(2);
        let dest = file.clone();
        let bytes = size.clone();
        let task = std::thread::Builder::new().name("filmcraft-uhd-writer".into()).spawn(move || {
            let mut packed = Vec::new();
            let mut offsets = vec![0_u64];
            let mut end = 0;
            for rgba in rx {
                pack(&rgba, &mut packed);
                dest.lock().map_err(|_| io::ErrorKind::Other)?.write_all(&packed)?;
                end += packed.len() as u64;
                offsets.push(end);
                bytes.store(end, Ordering::Relaxed);
            }
            Ok(offsets)
        })?;
        Ok(Self { file, size, writer: Some(Writer { tx, task, submitted: 0 }), offsets: Arc::default(), records: Arc::default(), reader: None })
    }

    pub(super) fn count(&self) -> usize {
        self.records.len()
    }
    pub(super) fn bytes(&self) -> u64 {
        self.size.load(Ordering::Relaxed)
    }
    pub(super) fn unique(&self) -> usize {
        self.writer.as_ref().map_or_else(|| self.offsets.len().saturating_sub(1), |w| w.submitted)
    }
    pub(super) fn reuse(&mut self, earlier: usize) {
        let record = self.records[earlier];
        Arc::make_mut(&mut self.records).push(record);
    }
    pub(super) fn push(&mut self, pixels: Vec<u8>) -> io::Result<()> {
        if pixels.len() != BYTES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let writer = self.writer.as_mut().ok_or(io::ErrorKind::BrokenPipe)?;
        writer.tx.send(pixels).map_err(|_| io::ErrorKind::BrokenPipe)?;
        Arc::make_mut(&mut self.records).push(writer.submitted);
        writer.submitted += 1;
        Ok(())
    }
    fn finish(&mut self) -> io::Result<()> {
        if let Some(writer) = self.writer.take() {
            drop(writer.tx);
            self.offsets = Arc::new(writer.task.join().map_err(|_| io::ErrorKind::Other)??);
        }
        Ok(())
    }

    fn start(&mut self, start: usize, device: &wgpu::Device, queue: &wgpu::Queue) -> io::Result<()> {
        self.finish()?;
        let records = self.records.clone();
        let file = self.file.clone();
        let offsets = self.offsets.clone();
        let device = device.clone();
        let queue = queue.clone();
        let (tx, rx) = mpsc::sync_channel(TRANSFER);
        std::thread::Builder::new().name("filmcraft-uhd-preview".into()).spawn(move || {
            let mut packed = Vec::new();
            let mut pixels = vec![0; BYTES];
            let extent = wgpu::Extent3d { width: WIDTH, height: HEIGHT, depth_or_array_layers: 1 };
            let mut slots = Vec::with_capacity(SLOTS);
            for (i, &record) in records[start..].iter().enumerate() {
                let pair = &offsets[record..=record + 1];
                packed.resize((pair[1] - pair[0]) as usize, 0);
                {
                    let Ok(mut f) = file.lock() else { return };
                    if f.seek(SeekFrom::Start(pair[0])).and_then(|_| f.read_exact(&mut packed)).is_err() {
                        return;
                    }
                }
                if unpack(&packed, &mut pixels).is_none() {
                    return;
                }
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
                queue.write_texture(
                    view.texture().as_image_copy(),
                    &pixels,
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(WIDTH * 4), rows_per_image: Some(HEIGHT) },
                    extent,
                );
                queue.submit([]);
                if tx.send(view.clone()).is_err() {
                    return;
                }
            }
        })?;
        self.reader = Some(Reader { next: start, window: VecDeque::new(), incoming: rx });
        Ok(())
    }

    pub(super) fn frame(&mut self, index: usize, device: &wgpu::Device, queue: &wgpu::Queue) -> io::Result<(Option<wgpu::TextureView>, bool)> {
        if self.reader.as_ref().is_none_or(|r| index < r.next || index > r.next + r.window.len()) {
            self.start(index, device, queue)?;
        }
        let total = self.count();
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
