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
    running: Option<Receiver<(Value, Option<PathBuf>)>>,
    next: Option<Instant>,
    pub(crate) notice: Option<String>,
}
struct Slot {
    key: Value,
    due: Option<Instant>,
    ready: Option<PathBuf>,
}
fn link(app: &mut FilmcraftApp, clip: ClipId, file: &Path) -> Option<bool> {
    let (_, it) = app.session.active_sequence()?.find_item(clip)?;
    let item = it.item;
    let meta = app.session.execute("metadata.get", json!({"item":item})).ok()?;
    if meta["fields"].as_array()?.iter().any(|f| f["id"] == "File Path" && f["value"].as_str().map(Path::new) == Some(file)) {
        return Some(false);
    }
    let selection = app.session.state.selection.clone();
    let result = app.session.execute("file.import", json!({"paths":[file]}));
    app.session.state.selection = selection;
    let id: ItemId = serde_json::from_value(result.ok()?["items"][0].clone()).ok()?;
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
    fn tick(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context, root: &Path, python: &'static str) {
        let now = Instant::now();
        if self.next.is_some_and(|t| now < t) {
            ctx.request_repaint_after(Duration::from_millis(250));
            return;
        }
        self.next = None;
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
        ctx.request_repaint_after(Duration::from_millis(250));
        self.next = Some(now + Duration::from_millis(240));
        for (clip, id, width, height, premiere) in jobs {
            let Some(digest) = id.strip_prefix("mogrt:").filter(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit())) else { continue };
            if !root.join("Installed").join(digest).join("panel.json").is_file() {
                self.notice = Some(tl!("Install this template to render edits.").to_string());
                continue;
            }
            let Ok(info) = app.session.execute("graphics.template.controls", json!({"clip":clip})) else { continue };
            let Some(fields) = info["controls"].as_array() else { continue };
            let controls: Vec<_> = fields.iter().map(|v| json!({"id":v["id"],"value":v["value"]})).collect();
            let key = json!({"id":id,"premiere":premiere,"document":app.session.document_epoch,"sequence":app.session.state.active_sequence,"clip":clip,"controls":controls,"width":width,"height":height});
            let slot = old.remove(&clip).filter(|s| s.key == key).unwrap_or_else(|| {
                self.notice = Some(tl!("Waiting for edits to finish…").to_string());
                Slot { key, due: Some(now + Duration::from_millis(1400)), ready: None }
            });
            self.slots.insert(clip, slot);
        }
        if let Some(rx) = &self.running {
            match rx.try_recv() {
                Ok((key, path)) => {
                    self.running = None;
                    if let Some(slot) = self.slots.values_mut().find(|s| s.key == key) {
                        slot.ready = path;
                        self.notice = Some(
                            if slot.ready.is_some() {
                                tl!("Ready to update when playback stops.")
                            } else if key["premiere"] == true {
                                tl!("Premiere render failed. Check FilmCraft Render and the private sequence. Media unchanged.")
                            } else {
                                tl!("Render failed. The previous movie is still linked.")
                            }
                            .to_string(),
                        );
                    }
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(_) => {
                    self.running = None;
                    self.notice = Some(tl!("The render worker stopped.").to_string());
                }
            }
        }
        if !app.playback.playing {
            for (&clip, s) in &mut self.slots {
                if let Some(file) = s.ready.take() {
                    let msg = match link(app, clip, &file) {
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
        if let Some(s) = self.slots.values_mut().find(|s| s.due.is_some_and(|t| now >= t)) {
            s.due = None;
            let key = s.key.clone();
            let (tx, rx) = mpsc::channel();
            let home = root.to_owned();
            self.running = Some(rx);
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
                let _ = tx.send((key, path));
            });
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
