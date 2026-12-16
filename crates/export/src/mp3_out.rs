//! MP3: the sequence mix alone, encoded by our MPEG Audio Layer III encoder (`filmcraft-mp3enc`)
//! at a constant bit rate into a plain `.mp3` stream of frames. MP3 carries 16-48 kHz, mono or
//! stereo: [`ExportSettings::mp3_stream`] maps the audio settings onto what it can carry. The
//! stream has no gapless (Xing / LAME) tag, so a player starts it with the encoder delay. Export ▸
//! Metadata, when any field is filled in, goes in front of the frames as an ID3v2.4 tag.

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use filmcraft_project::{ItemId, Project};
use filmcraft_render::SourceProvider;
use filmcraft_time::TimeRange;

use crate::audio_out::AudioOut;
use crate::{ExportError, ExportMetadata, ExportSettings, Out, Progress, Result};

/// Encode the mix of `range` to `settings.path`; returns (bytes written, samples per channel).
pub(crate) fn export(
    project: &Arc<Project>,
    seq: ItemId,
    settings: &ExportSettings,
    range: TimeRange,
    sources: &dyn SourceProvider,
    progress: &Progress,
) -> Result<(u64, u64)> {
    let cancelled = || progress.cancel.load(Ordering::Relaxed);
    let seq_sr = project.sequence(seq).ok_or(ExportError::NoSequence)?.settings.sample_rate;
    let (rate, channels, kbps) = settings.mp3_stream(seq_sr);
    let mut s = settings.clone();
    s.audio.sample_rate = Some(rate);
    s.audio.channels = channels;
    let mut a = AudioOut::new(project.clone(), seq, &s, range)?;
    let cfg = craft_audio::mp3::Config::cbr(a.sr, a.channels, kbps);
    let mut enc = craft_audio::mp3::Encoder::new(cfg).map_err(|e| ExportError::Encode(e.to_string()))?;
    let frames = a.remaining();
    // one second per chunk: memory stays flat however long the range is
    let chunk = i64::from(a.sr.max(1));
    if !settings.part_of_batch {
        progress.total.store(frames.div_ceil(chunk as u64).max(1), Ordering::Relaxed);
        progress.set_status(format!("Exporting audio ({})", settings.format.label()));
    }
    a.measure(&s, sources, &cancelled)?;
    *progress.loudness.lock().unwrap_or_else(|e| e.into_inner()) = a.loudness;
    let io = |e: std::io::Error| ExportError::Io(e.to_string());
    let mut out = Out::create(settings)?;
    out.write_all(&id3v2_tag(&settings.metadata)).map_err(io)?;
    while let Some(planar) = a.pull(a.out.saturating_add(chunk), sources) {
        if cancelled() {
            return Err(ExportError::Cancelled);
        }
        let refs: Vec<&[f32]> = planar.iter().map(Vec::as_slice).collect();
        out.write_all(&enc.encode(&refs)).map_err(io)?;
        if !settings.part_of_batch {
            progress.done.fetch_add(1, Ordering::Relaxed);
        }
    }
    out.write_all(&enc.flush()).map_err(io)?;
    let n = out.finish(settings)?;
    if settings.part_of_batch {
        progress.done.store(1, Ordering::Relaxed);
    }
    Ok((n, frames))
}

/// Export ▸ Metadata as an ID3v2.4 tag (ID3 tag version 2.4.0, main structure and native frames):
/// Title in `TIT2`, Creator in `TPE1` (lead artist), Copyright in `TCOP`, Comment in `COMM`,
/// Description in a `TXXX` frame named `description`, and the encoder in `TSSE`. Text is UTF-8
/// (encoding 3), which never holds a 0xFF byte, so no unsynchronisation is needed. Empty when no
/// field is filled in, so an export without metadata starts with its first frame as before.
pub(crate) fn id3v2_tag(m: &ExportMetadata) -> Vec<u8> {
    const UTF8: u8 = 3;
    let field = |s: &str| s.trim().to_string();
    let (title, creator, copyright, description, comment) = (field(&m.title), field(&m.creator), field(&m.copyright), field(&m.description), field(&m.comment));
    if [&title, &creator, &copyright, &description, &comment].iter().all(|s| s.is_empty()) {
        return Vec::new();
    }
    let text = |s: &str| [&[UTF8][..], s.as_bytes()].concat();
    let mut frames: Vec<(&[u8; 4], Vec<u8>)> = Vec::new();
    for (id, value) in [(b"TIT2", &title), (b"TPE1", &creator), (b"TCOP", &copyright)] {
        if !value.is_empty() {
            frames.push((id, text(value)));
        }
    }
    if !description.is_empty() {
        // user-defined text: encoding, a terminated description, then the value
        frames.push((b"TXXX", [&[UTF8][..], b"description\0", description.as_bytes()].concat()));
    }
    if !comment.is_empty() {
        // encoding, an undetermined language (ISO 639-2 `und`), an empty terminated short description, the text
        frames.push((b"COMM", [&[UTF8][..], b"und\0", comment.as_bytes()].concat()));
    }
    frames.push((b"TSSE", text(&format!("FilmCraft {}", env!("CARGO_PKG_VERSION")))));
    let mut body = Vec::new();
    for (id, data) in frames {
        // a frame or a tag past the 28 bits a syncsafe size holds is left out rather than cut
        let Some(size) = syncsafe(data.len()) else { continue };
        if syncsafe(body.len() + 10 + data.len()).is_none() {
            continue;
        }
        body.extend_from_slice(id);
        body.extend_from_slice(&size);
        body.extend_from_slice(&[0, 0]);
        body.extend_from_slice(&data);
    }
    let Some(size) = syncsafe(body.len()) else { return Vec::new() };
    // "ID3", version 2.4.0, no flags, the syncsafe size of everything after this header
    [&b"ID3\x04\0\0"[..], &size, &body].concat()
}

/// `n` as a 4-byte syncsafe integer (7 bits per byte, most significant first), if it fits in 28 bits.
fn syncsafe(n: usize) -> Option<[u8; 4]> {
    let n = u32::try_from(n).ok().filter(|&n| n < 1 << 28)?;
    Some([(n >> 21) as u8 & 0x7F, (n >> 14) as u8 & 0x7F, (n >> 7) as u8 & 0x7F, n as u8 & 0x7F])
}
