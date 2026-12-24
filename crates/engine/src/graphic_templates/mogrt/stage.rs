//! Stage an installed, validated AE collection in its own digest directory.
//! Archive members never select a program, a script, or an output outside that directory.
use super::{Arc, LibraryEntry, Project, Role, item_json, json};
use std::fs;
use std::path::Path;

fn safe(name: &str) -> bool {
    name.len() < 750
        && !name.contains(['\\', ':', '<', '>', '|', '?', '*', '"'])
        && name.split('/').all(|part| {
            let stem = part.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
            !part.is_empty()
                && !part.ends_with(['.', ' '])
                && !part.chars().any(char::is_control)
                && !matches!(stem.as_str(), "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$")
                && !["COM", "LPT"].iter().any(|s| stem.strip_prefix(s).is_some_and(|n| n.len() == 1 && n.bytes().all(|b| b.is_ascii_digit())))
        })
}
fn write(folder: &Path, entry: &LibraryEntry, bytes: Arc<[u8]>) -> Option<()> {
    let report = craft_mogrt::read(bytes.clone(), &Default::default()).ok()?;
    let src = &report.template;
    if entry.uses_premiere() && src.kind == super::Kind::Premiere {
        let controls: Vec<_> = src.items.iter().filter(|v| !v.hidden && matches!(v.role, Role::Editable { .. })).map(item_json).collect();
        let panel = json!({"id":entry.template.id,"provider":"premiere","seconds":entry.template.duration.seconds(),"canvas":entry.template.canvas,"controls":controls});
        fs::write(folder.join("title.mogrt"), &bytes).ok()?;
        return fs::write(folder.join("panel.json"), serde_json::to_vec(&panel).ok()?).ok();
    }
    let Some(Project::Aep { composition_hint, .. }) = &src.project else { return None };
    let mut project = None;
    for (name, data) in craft_mogrt::ae_collection(src).ok()? {
        if !safe(&name) {
            return None;
        }
        let path = folder.join("source").join(&name);
        match path.extension().and_then(|v| v.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
            "aep" => {
                if project.replace(name).is_some() {
                    return None;
                }
            }
            "png" | "jpg" | "jpeg" | "tif" | "tiff" | "psd" | "ai" | "mov" | "mp4" | "m4v" | "mxf" | "avi" | "webp" | "exr" | "gif" | "wav" | "aif"
            | "aiff" | "json" | "csv" | "tsv" => {}
            _ => continue,
        }
        fs::create_dir_all(path.parent()?).ok()?;
        use std::io::Write;
        fs::File::create_new(path).ok()?.write_all(&data).ok()?;
    }
    let controls: Vec<_> = src.items.iter().filter(|v| !v.hidden && matches!(v.role, Role::Editable { .. })).map(item_json).collect();
    let manifest = json!({"id":entry.template.id,"project":project?,"hint":composition_hint,"name":src.name,"seconds":entry.template.duration.seconds(),"canvas":entry.template.canvas,"controls":controls});
    fs::write(folder.join("panel.json"), serde_json::to_vec(&manifest).ok()?).ok()?;
    Some(())
}
pub(in crate::graphic_templates) fn prepare(root: &str, entry: &LibraryEntry, bytes: Arc<[u8]>) -> Option<()> {
    let id = entry.template.id.strip_prefix("mogrt:")?;
    let parent = Path::new(root).join("Installed");
    fs::create_dir_all(&parent).ok()?;
    let dir = parent.join(id);
    if dir.join("panel.json").is_file() {
        return Some(());
    }
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    let temp = parent.join(format!(".install-{}-{nonce}", std::process::id()));
    fs::create_dir(&temp).ok()?;
    let result = write(&temp, entry, bytes).and_then(|()| fs::rename(&temp, &dir).ok());
    if result.is_none() {
        let _ = fs::remove_dir_all(&temp);
    }
    dir.join("panel.json").is_file().then_some(())
}

// Ask only for published points the reader could not type. The probe
// cannot supply IDs, scripts, paths or labels to a project.
#[cfg(windows)]
pub(in crate::graphic_templates) fn discover(root: &str, entry: &LibraryEntry, bytes: Arc<[u8]>) -> Option<()> {
    use std::os::windows::process::CommandExt;
    let id = entry.template.id.strip_prefix("mogrt:")?;
    let dir = Path::new(root).join("Installed").join(id);
    if dir.join("points.json").is_file() {
        return Some(());
    }
    let report = craft_mogrt::read(bytes, &Default::default()).ok()?;
    let unknown: Vec<_> = report.template.items.iter().filter(|i| !i.hidden && matches!(i.role, Role::Unknown)).map(item_json).collect();
    if unknown.is_empty() {
        return None;
    }
    fs::write(dir.join("unknown.json"), serde_json::to_vec(&unknown).ok()?).ok()?;
    let status = std::process::Command::new(option_env!("FILMCRAFT_RENDER_PYTHON")?)
        .arg("-I")
        .arg(Path::new(root).join("render.py"))
        .arg("--points")
        .arg(id)
        .creation_flags(0x08000000)
        .status()
        .ok()?;
    status.success().then_some(())
}

pub(in crate::graphic_templates) fn augment(source: &mut craft_mogrt::Template, root: &str, id: &str) -> Option<()> {
    let file = Path::new(root).join("Installed").join(id.strip_prefix("mogrt:")?).join("points.json");
    if fs::metadata(&file).ok()?.len() > 65536 {
        return None;
    }
    let points: std::collections::BTreeMap<String, [f64; 2]> = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
    // The host probe matches published names. Duplicate labels cannot be
    // disambiguated by a digest or a cached ID.
    let mut names = std::collections::HashMap::new();
    for item in &source.items {
        *names.entry(item.label.clone()).or_insert(0usize) += 1;
    }
    let mut changed = false;
    for i in &mut source.items {
        if !i.hidden
            && !i.label.trim().is_empty()
            && names.get(&i.label) == Some(&1)
            && matches!(i.role, Role::Unknown)
            && let Some(xy) = points.get(&i.id)
            && xy.iter().all(|v| v.abs() <= 100_000.)
        {
            changed = true;
            i.role = Role::Editable { default: craft_mogrt::Value::Pair(*xy), font: None };
        }
    }
    changed.then_some(())
}

#[cfg(test)]
mod tests {
    use super::safe;
    #[test]
    fn restrict_collection_paths() {
        for name in ["../x", "/x", "x/./f", "C:/f", "logo.jpg:stream", "lpt1.jpg", "a/CON.png", "a/../b", "a//b", "a./x", "f ", "aux.test"] {
            assert!(!safe(name), "{name}");
        }
        assert!(safe("Assets (1)/File 05.psd"));
    }
}
