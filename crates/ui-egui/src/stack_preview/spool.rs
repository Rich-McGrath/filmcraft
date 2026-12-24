//! Lossless scratch storage for long UHD previews. The renderer owns the
//! writer. A bounded background reader uploads upcoming frames to the GPU.
use eframe::wgpu;
use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    sync::{Arc, Mutex, mpsc},
};

const WIDTH: u32 = 3840;
const HEIGHT: u32 = 2160;
const BYTES: usize = WIDTH as usize * HEIGHT as usize * 4;
const BLOCK: usize = 512;
const AHEAD: usize = 16;
const TRANSFER: usize = 2;
// At most AHEAD views are kept by the monitor, TRANSFER are queued, and
// one send can be pending. Leave extra separation from the last display.
const SLOTS: usize = AHEAD + TRANSFER + 6;

// Omit flat blocks (especially empty title backgrounds). Store each block's
// own pixel, so this works for arbitrary RGBA including partial transparency.
fn pack(pixels: &[u8], out: &mut Vec<u8>) {
    out.clear();
    for chunk in pixels.as_chunks::<BLOCK>().0 {
        if chunk[4..] == chunk[..BLOCK - 4] {
            out.push(0);
            out.extend_from_slice(&chunk[..4]);
        } else {
            out.push(1);
            out.extend_from_slice(chunk);
        }
    }
}

fn unpack(mut src: &[u8], dst: &mut [u8]) -> Option<()> {
    for block in dst.as_chunks_mut::<BLOCK>().0 {
        let (&tag, rest) = src.split_first()?;
        match tag {
            0 => {
                let (first, tail) = rest.split_at_checked(4)?;
                block.as_chunks_mut::<4>().0.fill(first.try_into().ok()?);
                src = tail;
            }
            1 => {
                let (raw, tail) = rest.split_at_checked(BLOCK)?;
                block.copy_from_slice(raw);
                src = tail;
            }
            _ => return None,
        }
    }
    src.is_empty().then_some(())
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
    packed: Vec<u8>,
    reader: Option<Reader>,
}

impl Spool {
    pub(super) fn create() -> io::Result<Self> {
        Ok(Self { file: Arc::new(Mutex::new(tempfile::tempfile()?)), offsets: Arc::new(vec![0]), packed: vec![], reader: None })
    }

    pub(super) fn count(&self) -> usize {
        self.offsets.len() - 1
    }
    pub(super) fn bytes(&self) -> u64 {
        self.offsets[self.count()]
    }
    pub(super) fn push(&mut self, pixels: &[u8]) -> io::Result<()> {
        if pixels.len() != BYTES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        pack(pixels, &mut self.packed);
        let end = self.bytes() + self.packed.len() as u64;
        self.file.lock().map_err(|_| io::ErrorKind::Other)?.write_all(&self.packed)?;
        Arc::make_mut(&mut self.offsets).push(end);
        Ok(())
    }

    fn start(&mut self, start: usize, device: &wgpu::Device, queue: &wgpu::Queue) -> io::Result<()> {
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
            for (i, pair) in offsets[start..].windows(2).enumerate() {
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
