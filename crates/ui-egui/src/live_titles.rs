//! Optional desktop render provider. Only a build-time configured profile can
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

#[derive(Default)]
pub(super) struct Live {
    path: Option<String>,
    profile: Option<Value>,
    desired: Option<Value>,
    due: Option<Instant>,
    running: Option<Receiver<(Value, Option<PathBuf>)>>,
    ready: Option<(Value, PathBuf)>,
    next: Option<Instant>,
    pub(crate) notice: Option<String>,
}
fn run(python: &str, root: &Path, request: &Value) -> Option<PathBuf> {
    let mut cmd = Command::new(python)
        .args(["-I"])
        .arg(root.join("render.py"))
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
    (path.parent() == Some(cache.as_path()) && path.extension()?.to_str()? == "mov" && path.is_file()).then_some(path)
}
fn snapshot(app: &mut FilmcraftApp, profile: &Value) -> Option<Value> {
    let seq = app.session.execute("sequence.inspect", json!({})).ok()?;
    let tracks = seq["video"].as_array()?;
    let [a] = tracks.first()?["items"].as_array()?.as_slice() else { return None };
    let [b] = tracks.get(1)?["items"].as_array()?.as_slice() else { return None };
    if a["clip"] != profile["clip"]
        || b["item"] != profile["item"]
        || a["start"] != b["start"]
        || a["durationFrames"] != profile["frames"]
        || b["durationFrames"] != profile["frames"]
    {
        return None;
    }
    let info = app.session.execute("graphics.template.controls", json!({"clip":a["clip"]})).ok()?;
    if info["template"] != profile["template"] {
        return None;
    }
    let controls = info["controls"].as_array()?;
    if controls.len() != profile["ids"].as_array()?.len() {
        return None;
    }
    let mut values = Vec::new();
    for (i, control) in controls.iter().enumerate() {
        if control["id"] != profile["ids"][i] {
            return None;
        }
        values.push(control["value"].clone());
    }
    Some(json!({"title":profile["title"],"values":values,"document":app.session.document_epoch}))
}
impl Live {
    fn tick(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context, root: &Path, python: &'static str) {
        let now = Instant::now();
        if self.path != app.session.path {
            self.path.clone_from(&app.session.path);
            self.notice = None;
            self.desired = None;
            self.due = None;
            self.ready = None;
            self.profile = self.path.as_ref().and_then(|s| {
                let file = Path::new(s).canonicalize().ok()?;
                if !file.starts_with(root.canonicalize().ok()?) {
                    return None;
                }
                let manifest: Value = serde_json::from_slice(&std::fs::read(root.join("profiles.json")).ok()?).ok()?;
                manifest.as_array()?.iter().find(|p| p["file"].as_str().and_then(|n| root.join(n).canonicalize().ok()).as_ref() == Some(&file)).cloned()
            });
        }
        let Some(profile) = &self.profile else { return };
        ctx.request_repaint_after(Duration::from_millis(250));
        if self.next.is_some_and(|t| now < t) {
            return;
        }
        self.next = Some(now + Duration::from_millis(240));
        let Some(key) = snapshot(app, profile) else {
            self.desired = None;
            self.notice = Some(tl!("Check the paired title tracks.").to_string());
            self.ready = None;
            return;
        };
        if self.desired.as_ref() != Some(&key) {
            self.desired = Some(key.clone());
            self.notice = Some(tl!("Waiting for edits to finish…").to_string());
            self.due = Some(now + Duration::from_millis(1400));
            self.ready = None;
        }
        if let Some(rx) = &self.running {
            match rx.try_recv() {
                Ok((requested, result)) => {
                    self.running = None;
                    if requested == key {
                        if let Some(movie) = result {
                            self.ready = Some((key.clone(), movie));
                            self.notice = Some(tl!("Ready to update when playback stops.").to_string());
                        } else {
                            self.notice = Some(tl!("Render failed. The previous movie is still linked.").to_string());
                            app.status(tl!("Render failed. The previous movie is still linked."));
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(_) => {
                    self.running = None;
                    self.notice = Some(tl!("The render worker stopped.").to_string());
                    app.status(tl!("The render worker stopped."));
                }
            }
        }
        if self.due.is_some_and(|t| now >= t) {
            self.due = None;
            let (tx, rx) = mpsc::channel();
            let home = root.to_owned();
            self.running = Some(rx);
            self.notice = Some(tl!("Updating animation in the background…").to_string());
            app.status(tl!("Updating animation in the background…"));
            std::thread::spawn(move || {
                let output = run(python, &home, &key);
                let _ = tx.send((key, output));
            });
            return;
        }
        if app.playback.playing {
            return;
        }
        if let Some((requested, file)) = self.ready.take()
            && requested == key
        {
            let item = &profile["item"];
            let Ok(meta) = app.session.execute("metadata.get", json!({"item":item})) else { return };
            let linked = meta["fields"].as_array().and_then(|v| v.iter().find(|v| v["id"] == "File Path")).and_then(|v| v["value"].as_str());
            if linked.map(Path::new) == Some(file.as_path()) {
                self.notice = Some(tl!("Animation up to date.").to_string());
                app.status(tl!("Animation up to date."));
                return;
            }
            if app.session.execute("media.replaceFootage", json!({"item":item,"path":file})).is_ok() {
                self.notice = Some(tl!("Animation updated. Save to keep the new version.").to_string());
                app.status(tl!("Animation updated. Save to keep the new version."));
                ctx.request_repaint();
            } else {
                self.notice = Some(tl!("Could not link the rendered animation.").to_string());
                app.status(tl!("Could not link the rendered animation."));
            }
        }
    }
}
pub(super) fn poll(app: &mut FilmcraftApp, ctx: &egui::Context) {
    if let (Some(root), Some(python)) = (option_env!("FILMCRAFT_RENDER_HOME"), option_env!("FILMCRAFT_RENDER_PYTHON")) {
        let mut live = std::mem::take(&mut app.live_titles);
        live.tick(app, ctx, Path::new(root), python);
        app.live_titles = live;
    }
}
