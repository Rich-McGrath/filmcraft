//! Optional desktop render provider. Only a build-time configured provider can
//! start a worker. Neither executable nor script is selected by a project.
use crate::FilmcraftApp;
use serde_json::{Value, json};
use std::{
    io::Write,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

use filmcraft_project::{ClipId, ItemId};
fn run(python: &str, root: &Path, request: &Value) -> Option<PathBuf> {
    let mut cmd = Command::new(python)
        .args(["-I"])
        .arg(root.join(if request["premiere"] == true { "render_pp.py" } else { "render.py" }))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .spawn()
        .ok()?;
    let bytes = serde_json::to_vec(request).ok()?;
    cmd.stdin.take()?.write_all(&bytes).ok()?;
    let output = cmd.wait_with_output().ok()?;
    if !output.status.success() {
        return None;
    }
    let path: PathBuf = serde_json::from_slice(&output.stdout).ok()?;
    let cache = root.join("Movies");
    if path.parent() != Some(cache.as_path()) || path.extension()?.to_str()? != "mov" || !path.is_file() {
        return None;
    }
    if !root.join("Preview").join(path.file_name()?).is_file() {
        // Preview failure must never prevent linking the master.
        let _ = Command::new(python).arg("-I").arg(root.join("preview.py")).arg(&path).creation_flags(0x08000000).status();
    }
    Some(path)
}
#[derive(Default)]
pub(super) struct Live {
    slots: std::collections::BTreeMap<ClipId, Slot>,
    // Adobe hosts can overlap, but each owns a single render session.
    running: [Option<Worker>; 2],
    recent: std::collections::VecDeque<Movie>,
    scanned: Option<(u64, Option<ItemId>, u64)>,
    next: Option<Instant>,
    pub(crate) notice: Option<String>,
}
struct Worker {
    key: Value,
    result: Receiver<Option<PathBuf>>,
}

type Stamp = (u64, std::time::SystemTime);
struct Movie {
    key: Value,
    path: PathBuf,
    stamps: [Stamp; 2],
}

fn stamps(path: &Path) -> Option<[Stamp; 2]> {
    fn stamp(path: &Path) -> Option<Stamp> {
        let meta = path.metadata().ok()?;
        (meta.is_file() && meta.len() > 0).then_some((meta.len(), meta.modified().ok()?))
    }
    let root = path.parent()?.parent()?;
    if root.join("Wave12/Refresh").join(path.file_stem()?).try_exists().ok()? {
        return None;
    }
    Some([stamp(path)?, stamp(&root.join("Preview").join(path.file_name()?))?])
}

struct Slot {
    key: Value,
    due: Option<Instant>,
    ready: Option<PathBuf>,
}
fn link(app: &mut FilmcraftApp, clip: ClipId, file: &Path, linked: &mut std::collections::BTreeMap<PathBuf, ItemId>) -> Option<bool> {
    let (_, it) = app.session.active_sequence()?.find_item(clip)?;
    let item = it.item;
    let meta = app.session.execute("metadata.get", json!({"item":item})).ok()?;
    if meta["fields"].as_array()?.iter().any(|f| f["id"] == "File Path" && f["value"].as_str().map(Path::new) == Some(file)) {
        linked.entry(file.to_owned()).or_insert(item);
        return Some(false);
    }
    let id = if let Some(id) = linked.get(file) {
        *id
    } else {
        let selection = app.session.state.selection.clone();
        let result = app.session.execute("file.import", json!({"paths":[file]}));
        app.session.state.selection = selection;
        let id: ItemId = serde_json::from_value(result.ok()?["items"][0].clone()).ok()?;
        linked.insert(file.to_owned(), id);
        id
    };
    app.session
        .edit_sequence("Update animation", |q, _, _| {
            if let Some((_, it)) = q.find_item_mut(clip) {
                it.item = id;
            }
            Ok(())
        })
        .ok()?;
    Some(true)
}
impl Live {
    fn remember(&mut self, key: Value, path: PathBuf) {
        if let Some(stamps) = stamps(&path) {
            self.recent.retain(|m| m.key != key);
            self.recent.push_front(Movie { key, path, stamps });
            self.recent.truncate(32);
        }
    }

    fn reuse(&mut self, key: &Value) -> Option<PathBuf> {
        let i = self.recent.iter().position(|m| &m.key == key)?;
        let m = self.recent.remove(i)?;
        if stamps(&m.path)? != m.stamps {
            return None;
        }
        let path = m.path.clone();
        self.recent.push_front(m);
        Some(path)
    }

    fn complete(&mut self, key: &Value, path: Option<&Path>) -> bool {
        let mut matched = false;
        for slot in self.slots.values_mut().filter(|s| s.key == *key) {
            slot.due = None;
            slot.ready = path.map(Path::to_owned);
            matched = true;
        }
        matched
    }

    fn tick(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context, root: &Path, python: &'static str) {
        let now = Instant::now();
        if let Some(t) = self.next.filter(|&t| now < t) {
            ctx.request_repaint_after(t - now);
            return;
        }
        self.next = None;
        // Stable playback needs no file-system probes or control serialization.
        // Keep servicing pending edits and resume normal polling on stop.
        let revision = (app.session.document_epoch, app.session.state.active_sequence, app.session.render_revision());
        if app.playback.playing && self.scanned == Some(revision) && self.running.iter().all(Option::is_none) && self.slots.values().all(|s| s.due.is_none()) {
            return;
        }
        self.scanned = Some(revision);
        let mut jobs = Vec::new();
        if let Some(seq) = app.session.active_sequence() {
            for it in seq.video_tracks.iter().flat_map(|t| &t.items) {
                if let Some(id) = filmcraft_engine::graphic_templates::live_id(it) {
                    jobs.push((it.id, id.to_owned(), seq.settings.width, seq.settings.height, it.effects.iter().any(|e| e.params.contains_key("fc_live_pp"))));
                }
            }
        }
        let mut old = std::mem::take(&mut self.slots);
        if jobs.is_empty() {
            self.notice = None;
            return;
        }

        for (clip, id, width, height, premiere) in jobs {
            let Some(digest) = id.strip_prefix("mogrt:").filter(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit())) else { continue };
            if !root.join("Installed").join(digest).join("panel.json").is_file() {
                self.notice = Some(tl!("Install this template to render edits.").to_string());
                continue;
            }
            let Ok(info) = app.session.execute("graphics.template.controls", json!({"clip":clip})) else { continue };
            let Some(fields) = info["controls"].as_array() else { continue };
            let controls: Vec<_> = fields.iter().map(|v| json!({"id":v["id"],"value":v["value"]})).collect();
            let key = json!({"id":id,"premiere":premiere,"document":app.session.document_epoch,"sequence":app.session.state.active_sequence,"controls":controls,"width":width,"height":height});
            let slot = old.remove(&clip).filter(|s| s.key == key).unwrap_or_else(|| {
                if let Some(file) = self.reuse(&key) {
                    return Slot { key, due: None, ready: Some(file) };
                }
                self.notice = Some(tl!("Waiting for edits to finish…").to_string());
                Slot { key, due: Some(now + Duration::from_millis(450)), ready: None }
            });
            self.slots.insert(clip, slot);
        }
        for lane in 0..self.running.len() {
            let Some(worker) = &self.running[lane] else { continue };
            let path = match worker.result.try_recv() {
                Ok(p) => p,
                Err(mpsc::TryRecvError::Empty) => continue,
                Err(mpsc::TryRecvError::Disconnected) => None,
            };
            let key = worker.key.clone();
            self.running[lane] = None;
            if self.complete(&key, path.as_deref()) {
                self.notice = Some(
                    if path.is_some() {
                        tl!("Ready to update when playback stops.")
                    } else if key["premiere"] == true {
                        tl!("Premiere render failed. Check FilmCraft Render and the private sequence. Media unchanged.")
                    } else {
                        tl!("Render failed. The previous movie is still linked.")
                    }
                    .to_string(),
                );
            }
            if let Some(file) = path {
                self.remember(key, file);
            }
        }
        if !app.playback.playing {
            let mut linked = std::collections::BTreeMap::new();
            for (&clip, s) in &mut self.slots {
                if let Some(file) = s.ready.take() {
                    let msg = match link(app, clip, &file, &mut linked) {
                        Some(true) => tl!("Animation updated. Save to keep the new version."),
                        Some(false) => tl!("Animation up to date."),
                        None => tl!("Could not link the rendered animation."),
                    };
                    app.status(msg);
                    self.notice = Some(msg.to_string());
                    ctx.request_repaint();
                }
            }
        }
        for (lane, worker) in self.running.iter_mut().enumerate() {
            if worker.is_some() {
                continue;
            }
            let Some(s) = self.slots.values().find(|s| s.key["premiere"] == (lane == 1) && s.due.is_some_and(|t| now >= t)) else { continue };
            let key = s.key.clone();
            let (tx, rx) = mpsc::channel();
            let home = root.to_owned();
            *worker = Some(Worker { key: key.clone(), result: rx });
            self.notice = Some(
                if key["premiere"] == true {
                    tl!("Checking the cache or connecting to Premiere Pro…")
                } else {
                    tl!("Checking the cache or starting After Effects…")
                }
                .to_string(),
            );
            std::thread::spawn(move || {
                let path = run(python, &home, &key);
                let _ = tx.send(path);
            });
        }
        let busy = self.running.iter().any(Option::is_some) || self.slots.values().any(|s| s.due.is_some());
        let delay = Duration::from_millis(if busy && !app.playback.playing { 75 } else { 250 });
        self.next = Some(now + delay);
        ctx.request_repaint_after(delay);
    }
}
pub(super) fn poll(app: &mut FilmcraftApp, ctx: &egui::Context) {
    if let (Some(root), Some(python)) = (option_env!("FILMCRAFT_AUTO_HOME"), option_env!("FILMCRAFT_RENDER_PYTHON")) {
        let mut live = std::mem::take(&mut app.live_titles);
        live.tick(app, ctx, Path::new(root), python);
        app.live_titles = live;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_skips_changed_clips_and_other_hosts() {
        let mut live = Live::default();
        let key = json!({"premiere":true,"text":"A"});
        for (n, k) in [key.clone(), key.clone(), json!({"premiere":true,"text":"B"}), json!({"premiere":false,"text":"A"})].into_iter().enumerate() {
            live.slots.insert(ClipId(n as u64), Slot { key: k, due: Some(Instant::now()), ready: None });
        }
        let path = Path::new("movie.mov");
        assert!(live.complete(&key, Some(path)));
        for (&id, s) in &live.slots {
            assert_eq!(s.ready.as_deref(), (id.0 < 2).then_some(path));
            assert_eq!(s.due.is_some(), id.0 >= 2);
        }
    }

    #[test]
    fn reuse_is_bounded_and_requires_unchanged_master_and_preview() {
        let root = std::env::temp_dir().join(format!(
            "filmcraft-title-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        for folder in ["Movies", "Preview", "Wave12/Refresh"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let path = root.join("Movies/test.mov");
        let preview = root.join("Preview/test.mov");
        std::fs::write(&path, b"film").unwrap();
        std::fs::write(&preview, b"half").unwrap();
        let mut live = Live::default();
        for i in 0..33 {
            live.remember(json!(i), path.clone());
        }
        assert_eq!(live.recent.len(), 32);
        assert_eq!(live.reuse(&json!(0)), None);
        assert_eq!(live.reuse(&json!(1)), Some(path.clone()));
        std::fs::write(root.join("Wave12/Refresh/test"), b"refresh").unwrap();
        assert_eq!(live.reuse(&json!(2)), None);
        std::fs::remove_file(root.join("Wave12/Refresh/test")).unwrap();
        std::fs::write(&path, b"changed").unwrap();
        assert_eq!(live.reuse(&json!(3)), None);
        live.remember(json!(4), path);
        std::fs::remove_file(preview).unwrap();
        assert_eq!(live.reuse(&json!(4)), None);
        std::fs::remove_dir_all(root).unwrap();
    }
}
