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
    scan_after: Option<Instant>,
    rescan: Option<Instant>,
    pub(crate) notice: Option<String>,
}
struct Worker {
    key: Value,
    result: Receiver<Option<Rendered>>,
}

type Stamp = (u64, std::time::SystemTime);
struct Movie {
    key: Value,
    path: PathBuf,
    stamps: [Stamp; 2],
}

#[derive(Clone)]
struct Rendered {
    path: PathBuf,
    master: Stamp,
}

impl Rendered {
    fn capture(path: PathBuf) -> Option<Self> {
        Some(Self { master: master_stamp(&path)?, path })
    }

    fn current(&self) -> bool {
        master_stamp(&self.path) == Some(self.master)
    }
}

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = path.metadata().ok()?;
    (meta.is_file() && meta.len() > 0).then_some((meta.len(), meta.modified().ok()?))
}

fn master_stamp(path: &Path) -> Option<Stamp> {
    let root = path.parent()?.parent()?;
    if root.join("Wave12/Refresh").join(path.file_stem()?).try_exists().ok()? {
        return None;
    }
    stamp(path)
}

fn stamps(path: &Path) -> Option<[Stamp; 2]> {
    let root = path.parent()?.parent()?;
    Some([master_stamp(path)?, stamp(&root.join("Preview").join(path.file_name()?))?])
}

struct Slot {
    key: Value,
    due: Option<Instant>,
    ready: Option<Rendered>,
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

    fn reuse(&mut self, key: &Value) -> Option<Rendered> {
        let i = self.recent.iter().position(|m| &m.key == key)?;
        let m = self.recent.remove(i)?;
        if stamps(&m.path)? != m.stamps {
            return None;
        }
        let path = Rendered { path: m.path.clone(), master: m.stamps[0] };
        self.recent.push_front(m);
        Some(path)
    }

    fn complete(&mut self, key: &Value, path: Option<&Rendered>) -> bool {
        let mut matched = false;
        for slot in self.slots.values_mut().filter(|s| s.key == *key) {
            slot.due = None;
            slot.ready = path.cloned();
            matched = true;
        }
        matched
    }

    // One trailing deadline per clip. Unrelated revisions (e.g. another
    // title changing) must not extend this clip's wait.
    fn schedule(&mut self, previous: Option<Slot>, key: Value, now: Instant) -> Slot {
        if let Some(slot) = previous.filter(|s| s.key == key) {
            return slot;
        }
        if let Some(file) = self.reuse(&key) {
            return Slot { key, due: None, ready: Some(file) };
        }
        self.notice = Some(tl!("Waiting for edits to finish…").to_string());
        Slot { key, due: Some(now + Duration::from_millis(450)), ready: None }
    }

    fn first_pending(&self, lane: usize) -> Option<(Instant, &Value)> {
        self.slots.values().filter(|s| s.key["premiere"] == (lane == 1)).filter_map(|s| Some((s.due?, &s.key))).min_by_key(|(due, _)| *due)
    }

    fn scan(&mut self, app: &mut FilmcraftApp, root: &Path, now: Instant) {
        let mut jobs = Vec::new();
        if let Some(seq) = app.session.active_sequence() {
            for it in seq.video_tracks.iter().flat_map(|t| &t.items) {
                if let Some(id) = filmcraft_engine::graphic_templates::live_id(it) {
                    jobs.push((it.id, id.to_owned(), seq.settings.width, seq.settings.height, it.effects.iter().any(|e| e.params.contains_key("fc_live_pp"))));
                }
            }
        }
        let mut old = std::mem::take(&mut self.slots);
        self.rescan = (!jobs.is_empty()).then(|| now + Duration::from_secs(1));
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
            let slot = self.schedule(old.remove(&clip), key, now);
            self.slots.insert(clip, slot);
        }
    }

    fn tick(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context, root: &Path, python: &'static str) {
        let now = Instant::now();
        let revision = (app.session.document_epoch, app.session.state.active_sequence, app.session.render_revision());
        // Always reconcile changed controls before consuming workers, even
        // when a user stops playback and changes an edit on the same frame.
        // Idle checks detect external installation/removal. Worker wakes and
        // debounce timers do not need to serialize every control again.
        if self.scanned != Some(revision) || (!app.playback.playing && self.rescan.is_some_and(|due| now >= due)) {
            // Coalesce pointer moves and keystrokes without ever dispatching
            // or linking against a known out-of-date scan.
            if let Some(deadline) = self.scan_after.filter(|&t| t > now) {
                ctx.request_repaint_after(deadline - now);
                return;
            }
            self.scan(app, root, now);
            self.scan_after = Some(now + Duration::from_millis(50));
            self.scanned = Some(revision);
        }
        if app.playback.playing && self.running.iter().all(Option::is_none) && self.slots.values().all(|s| s.due.is_none()) {
            return;
        }
        // Drain both channels even after all titles have been removed.
        for lane in 0..self.running.len() {
            let Some(worker) = &self.running[lane] else { continue };
            let path = match worker.result.try_recv() {
                Ok(p) => p,
                Err(mpsc::TryRecvError::Empty) => continue,
                Err(mpsc::TryRecvError::Disconnected) => None,
            };
            let key = worker.key.clone();
            self.running[lane] = None;
            if self.complete(&key, path.as_ref()) {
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
                if let Some(file) = path.filter(Rendered::current) {
                    self.remember(key, file.path);
                }
            }
        }
        if !app.playback.playing {
            let mut linked = std::collections::BTreeMap::new();
            for (&clip, s) in &mut self.slots {
                if let Some(file) = s.ready.take() {
                    // A deferred master can disappear, be replaced or be
                    // marked for refresh while playback is in progress.
                    if !file.current() {
                        s.due = Some(now);
                        continue;
                    }
                    let msg = match link(app, clip, &file.path, &mut linked) {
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
        for lane in 0..self.running.len() {
            if self.running[lane].is_some() {
                continue;
            }
            let Some((due, key)) = self.first_pending(lane) else { continue };
            if let Some(delay) = due.checked_duration_since(Instant::now()) {
                ctx.request_repaint_after(delay);
                continue;
            }
            let key = key.clone();
            let (tx, rx) = mpsc::channel();
            let home = root.to_owned();
            self.running[lane] = Some(Worker { key: key.clone(), result: rx });
            self.notice = Some(
                if key["premiere"] == true {
                    tl!("Checking the cache or connecting to Premiere Pro…")
                } else {
                    tl!("Checking the cache or starting After Effects…")
                }
                .to_string(),
            );
            let wake = ctx.clone();
            let _ = std::thread::Builder::new().spawn(move || {
                let path = run(python, &home, &key).and_then(Rendered::capture);
                let _ = tx.send(path);
                wake.request_repaint();
            });
        }
        if !app.playback.playing
            && let Some(due) = self.rescan
        {
            ctx.request_repaint_after(due.saturating_duration_since(Instant::now()));
        }
        // Also service a disconnected channel if a worker fails to start
        // or exits before requesting its repaint.
        if self.running.iter().any(Option::is_some) {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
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
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("movie.mov");
        std::fs::write(&path, b"master").unwrap();
        let movie = Rendered::capture(path.clone()).unwrap();
        assert!(live.complete(&key, Some(&movie)));
        for (&id, s) in &live.slots {
            assert_eq!(s.ready.as_ref().map(|m| &m.path), (id.0 < 2).then_some(&path));
            assert_eq!(s.due.is_some(), id.0 >= 2);
        }
    }

    #[test]
    fn rapid_edits_only_dispatch_the_latest_key_and_keep_older_pending_titles_first() {
        let mut live = Live::default();
        let now = Instant::now();
        let first = json!({"premiere":false,"text":"first"});
        let latest = json!({"premiere":false,"text":"latest"});
        let other = json!({"premiere":false,"text":"other"});
        let pp = json!({"premiere":true,"text":"other"});
        let old = live.schedule(None, first.clone(), now);
        let initial = old.due.unwrap();
        let queued = live.schedule(None, other.clone(), now);
        let separate = live.schedule(None, pp.clone(), now);
        let edited = live.schedule(Some(old), latest.clone(), now + Duration::from_millis(10));
        let unchanged = live.schedule(Some(queued), other.clone(), now + Duration::from_millis(20));
        live.slots.insert(ClipId(1), edited);
        live.slots.insert(ClipId(2), unchanged);
        live.slots.insert(ClipId(3), separate);
        assert!(!live.complete(&first, None));
        assert_eq!(live.first_pending(0), Some((initial, &other)));
        assert_eq!(live.first_pending(1), Some((initial, &pp)));
        assert!(live.complete(&other, None));
        let (due, key) = live.first_pending(0).unwrap();
        assert!(due > initial);
        assert_eq!(key, &latest);
    }

    #[test]
    fn changing_sequence_discards_the_queued_movie_before_linking() {
        let mut live = Live::default();
        let now = Instant::now();
        let key = json!({"document":1,"sequence":2,"premiere":false});
        let old = live.schedule(None, key.clone(), now);
        live.slots.insert(ClipId(1), old);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("movie.mov");
        std::fs::write(&path, b"master").unwrap();
        let movie = Rendered::capture(path).unwrap();
        assert!(live.complete(&key, Some(&movie)));
        let previous = live.slots.remove(&ClipId(1));
        let next = live.schedule(previous, json!({"document":1,"sequence":3,"premiere":false}), now);
        assert!(next.ready.is_none());
        live.slots.insert(ClipId(1), next);
        assert!(!live.complete(&key, Some(&movie)));
        assert!(live.first_pending(0).is_some());
    }

    #[test]
    fn deferred_link_rejects_changed_and_invalidated_masters_without_requiring_preview() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("Movies/title.mov");
        let refresh = root.path().join("Wave12/Refresh/title");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::create_dir_all(refresh.parent().unwrap()).unwrap();
        std::fs::write(&path, b"master").unwrap();
        let movie = Rendered::capture(path.clone()).unwrap();
        assert!(movie.current());
        std::fs::write(&refresh, b"refresh").unwrap();
        assert!(!movie.current());
        std::fs::remove_file(refresh).unwrap();
        std::fs::write(&path, b"replacement").unwrap();
        assert!(!movie.current());
        std::fs::remove_file(path).unwrap();
        assert!(!movie.current());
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
        assert_eq!(live.reuse(&json!(0)).map(|m| m.path), None);
        assert_eq!(live.reuse(&json!(1)).map(|m| m.path), Some(path.clone()));
        std::fs::write(root.join("Wave12/Refresh/test"), b"refresh").unwrap();
        assert_eq!(live.reuse(&json!(2)).map(|m| m.path), None);
        std::fs::remove_file(root.join("Wave12/Refresh/test")).unwrap();
        std::fs::write(&path, b"changed").unwrap();
        assert_eq!(live.reuse(&json!(3)).map(|m| m.path), None);
        live.remember(json!(4), path);
        std::fs::remove_file(preview).unwrap();
        assert_eq!(live.reuse(&json!(4)).map(|m| m.path), None);
        std::fs::remove_dir_all(root).unwrap();
    }
}
