//! `--repo folder:<name>:<path>`: a Buzz Folder, a shared unversioned
//! directory on this server bound to a channel. The host lists Folders in a
//! registry (`BUZZ_FOLDERS`, JSON `{"folders": [{community, name, channel}]}`)
//! under a root (`BUZZ_FOLDERS_ROOT`), each at `<root>/<community>/<name>`,
//! the community being the relay's host (`BUZZ_RELAY_URL`). Files are written
//! straight into it, no commit: each under a temporary name and renamed into
//! place, so a reader never sees half a file, and never over an existing one.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;

pub const PREFIX: &str = "folder:";

#[derive(Deserialize)]
struct Registry {
    folders: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    community: String,
    name: String,
    channel: String,
}

#[derive(Debug)]
pub struct Target {
    pub name: String,
    /// The Folder's directory.
    pub dir: PathBuf,
    /// Where in it, as `--repo` paths are read.
    pub path: String,
}

/// The relay URL's host (with its port), lowercase.
fn community_of(relay: &str) -> Option<String> {
    let rest = relay
        .strip_prefix("wss://")
        .or_else(|| relay.strip_prefix("ws://"))
        .or_else(|| relay.strip_prefix("https://"))?;
    let host = rest.split(['/', '?']).next()?;
    (!host.is_empty()).then(|| host.to_lowercase())
}

fn plain(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// The Folder `spec` (`folder:<name>:<path>`) names, for a request from
/// `sender` in `channel`, from the environment buzz-agents sets: one bound to
/// that channel, or (from a DM, say) to a channel `sender` belongs to.
pub fn resolve(buzz: &Path, channel: &str, sender: &str, spec: &str) -> Result<Target, String> {
    let registry =
        std::env::var_os("BUZZ_FOLDERS").ok_or("Folders aren't set up on this server")?;
    let root =
        std::env::var_os("BUZZ_FOLDERS_ROOT").ok_or("Folders aren't set up on this server")?;
    let relay = std::env::var("BUZZ_RELAY_URL").map_err(|_| "no BUZZ_RELAY_URL")?;
    let text = fs::read_to_string(&registry).map_err(|e| format!("the Folders list: {e}"))?;
    resolve_in(&text, &relay, Path::new(&root), spec, channel, |bound| {
        crate::repo::channel_members(buzz, bound)
            .map(|members| members.iter().any(|m| m.eq_ignore_ascii_case(sender)))
    })
}

fn resolve_in(
    registry: &str,
    relay: &str,
    root: &Path,
    spec: &str,
    channel: &str,
    sender_in: impl Fn(&str) -> Result<bool, String>,
) -> Result<Target, String> {
    let rest = spec.strip_prefix(PREFIX).ok_or("not a Folder")?;
    let (name, path) = rest.split_once(':').unwrap_or((rest, ""));
    if !plain(name) {
        return Err(format!("`{name}` isn't a Folder name"));
    }
    let registry: Registry =
        serde_json::from_str(registry).map_err(|e| format!("unreadable Folders list: {e}"))?;
    let community = community_of(relay).ok_or("no community in BUZZ_RELAY_URL")?;
    let entry = registry
        .folders
        .iter()
        .find(|f| f.community == community && f.name == name)
        .ok_or_else(|| format!("no Folder named `{name}`"))?;
    // On disk every Folder is reachable; only these are the request's to write.
    if !entry.channel.eq_ignore_ascii_case(channel) && !sender_in(&entry.channel)? {
        return Err(format!(
            "the Folder `{name}` isn't bound to this channel or one you belong to"
        ));
    }
    Ok(Target {
        name: name.to_string(),
        dir: root.join(&community).join(name),
        path: validate_path(path)?,
    })
}

fn validate_path(path: &str) -> Result<String, String> {
    let normalized = path.trim().replace('\\', "/");
    let bad = normalized.starts_with('/')
        || normalized
            .split('/')
            .any(|part| part == ".." || part.starts_with('.') && part != ".");
    if bad {
        return Err(format!(
            "`{path}` must be a relative path inside the Folder"
        ));
    }
    Ok(normalized.trim_start_matches("./").to_string())
}

/// Writes the generated files into the Folder, each image and its sidecar
/// under a name nothing has yet (`fox (2).png` beside `fox.png`), and each
/// source once at its `.sources/` path. Returns the Folder paths written.
pub fn save(
    target: &Target,
    images: &[PathBuf],
    sidecars: &[PathBuf],
    sources: &[(PathBuf, String)],
) -> Result<Vec<String>, String> {
    let placed = crate::repo::destinations(
        &target.path,
        |folder| target.dir.join(folder).is_dir(),
        images,
        sidecars,
    )?;
    let placed = free_names(placed, |rel| target.dir.join(rel).exists());
    let mut written = Vec::new();
    for (src, rel) in &placed {
        write(&target.dir, src, rel)?;
        written.push(rel.clone());
    }
    for (src, rel) in sources {
        if !target.dir.join(rel).exists() {
            write(&target.dir, src, rel)?;
        }
    }
    Ok(written)
}

/// Each group of files sharing a stem (an image and its sidecar) moved to
/// `<stem> (n)` when any of them would land on something already there.
fn free_names(
    placed: Vec<(PathBuf, String)>,
    taken: impl Fn(&str) -> bool,
) -> Vec<(PathBuf, String)> {
    let split = |rel: &str| match rel.rsplit_once('.') {
        Some((stem, ext)) if !stem.ends_with('/') && !stem.is_empty() => {
            (stem.to_string(), format!(".{ext}"))
        }
        _ => (rel.to_string(), String::new()),
    };
    let mut stems: Vec<String> = Vec::new();
    for (_, rel) in &placed {
        let (stem, _) = split(rel);
        if !stems.contains(&stem) {
            stems.push(stem);
        }
    }
    let mut renamed = std::collections::HashMap::new();
    for stem in stems {
        let group: Vec<String> = placed
            .iter()
            .map(|(_, rel)| split(rel))
            .filter(|(s, _)| *s == stem)
            .map(|(_, ext)| ext)
            .collect();
        let free = |candidate: &str| group.iter().all(|ext| !taken(&format!("{candidate}{ext}")));
        let mut chosen = stem.clone();
        let mut n = 2;
        while !free(&chosen) {
            chosen = format!("{stem} ({n})");
            n += 1;
        }
        renamed.insert(stem, chosen);
    }
    placed
        .into_iter()
        .map(|(src, rel)| {
            let (stem, ext) = split(&rel);
            (src, format!("{}{ext}", renamed[&stem]))
        })
        .collect()
}

/// Copies `src` to `rel` under `dir` by way of a hidden temporary name,
/// making its parent folders; readable and writable by the Folder's group.
fn write(dir: &Path, src: &Path, rel: &str) -> Result<(), String> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let dest = dir.join(rel);
    let parent = dest.parent().ok_or("no parent folder")?;
    fs::create_dir_all(parent).map_err(|e| format!("could not make {}: {e}", parent.display()))?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let temporary = parent.join(format!(
        ".upload-{}-{nanos}-{}.tmp",
        std::process::id(),
        COUNT.fetch_add(1, Ordering::Relaxed)
    ));
    let result = fs::copy(src, &temporary)
        .and_then(|_| group_writable(&temporary))
        .and_then(|_| fs::rename(&temporary, &dest));
    if let Err(e) = result {
        let _ = fs::remove_file(&temporary);
        return Err(format!("could not write {rel}: {e}"));
    }
    Ok(())
}

#[cfg(unix)]
fn group_writable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o660))
}

#[cfg(not(unix))]
fn group_writable(_: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHANNEL: &str = "11111111-1111-1111-1111-111111111111";
    const REGISTRY: &str = r#"{"folders":[{"community":"buzz.example","name":"data","channel":"11111111-1111-1111-1111-111111111111"}]}"#;

    #[test]
    fn writes_only_to_folders_of_the_request_channel_or_the_sender() {
        let root = Path::new("/srv/f");
        let at = |relay: &str, spec: &str, channel: &str| {
            resolve_in(REGISTRY, relay, root, spec, channel, |_| Ok(false))
        };
        let t = at("wss://buzz.example", "folder:data:art/", CHANNEL).unwrap();
        assert_eq!(t.dir, Path::new("/srv/f/buzz.example/data"));
        assert_eq!(t.path, "art/");
        let dm = "22222222-2222-2222-2222-222222222222";
        assert!(at("wss://buzz.example", "folder:data:", dm).is_err());
        assert!(at("wss://other.example", "folder:data:", CHANNEL).is_err());
        assert!(at("wss://buzz.example", "folder:data:../x/", CHANNEL).is_err());
        assert!(at("wss://buzz.example", "folder:../data:", CHANNEL).is_err());
        // From a DM, by a member of the Folder's channel.
        let member = |bound: &str| Ok(bound == CHANNEL);
        assert!(resolve_in(
            REGISTRY,
            "wss://buzz.example",
            root,
            "folder:data:",
            dm,
            member
        )
        .is_ok());
    }

    #[test]
    fn saves_beside_existing_files_without_replacing_them() {
        let tmp = std::env::temp_dir().join(format!("imagine-folder-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let out = tmp.join("out");
        fs::create_dir_all(&out).unwrap();
        let (image, sidecar, source) = (out.join("h1.png"), out.join("h1.json"), out.join("s.png"));
        fs::write(&image, "new").unwrap();
        fs::write(&sidecar, "{}").unwrap();
        fs::write(&source, "src").unwrap();
        let dir = tmp.join("data");
        fs::create_dir_all(dir.join("art")).unwrap();
        fs::write(dir.join("art/fox.png"), "old").unwrap();
        let target = Target {
            name: "data".into(),
            dir: dir.clone(),
            path: "art/fox.png".into(),
        };
        let sources = [(source, ".sources/ab.png".to_string())];
        let written = save(&target, &[image], &[sidecar], &sources).unwrap();
        assert_eq!(written, ["art/fox (2).png", "art/fox (2).json"]);
        assert_eq!(fs::read_to_string(dir.join("art/fox.png")).unwrap(), "old");
        assert_eq!(
            fs::read_to_string(dir.join("art/fox (2).png")).unwrap(),
            "new"
        );
        assert_eq!(
            fs::read_to_string(dir.join(".sources/ab.png")).unwrap(),
            "src"
        );
        let left: Vec<_> = fs::read_dir(dir.join("art"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left.len(), 3, "no temporary files left: {left:?}");
        let _ = fs::remove_dir_all(&tmp);
    }
}
