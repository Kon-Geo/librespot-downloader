//! File operations for the web explorer. Every path arrives relative to the library root and is
//! checked to stay inside it.
use std::{fs, path::{Path, PathBuf}};
use sanitize_filename::sanitize;
use serde::Serialize;
use crate::{fs::split_id_suffix, genre::move_dir_merge};

#[derive(Debug, Serialize)]
pub struct Entry {
    pub name: String,
    /// Path relative to the root, forward slashes.
    pub rel: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<u64>,
    pub ext: String,
    pub track_id: Option<String>,
}

/// Splits a user-supplied relative path into safe components. Rejects `..`, drive letters and absolute paths.
pub fn clean_components(rel: &str) -> Result<Vec<String>, String> {
    let mut parts = Vec::new();
    for part in rel.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => return Err("Path may not contain '..'".into()),
            p if p.contains(':') => return Err("Path may not contain ':'".into()),
            p => parts.push(p.to_string()),
        }
    }
    Ok(parts)
}

pub fn rel_string(parts: &[String]) -> String {
    parts.join("/")
}

/// Resolves a relative path under `root`, also refusing anything that escapes via junctions/symlinks.
pub fn resolve(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let parts = clean_components(rel)?;
    let mut path = root.to_path_buf();
    for p in &parts {
        path.push(p);
    }
    let root_c = root.canonicalize().map_err(|e| format!("Library root unavailable: {}", e))?;
    let mut probe = path.as_path();
    while !probe.exists() {
        probe = probe.parent().ok_or("Invalid path")?;
    }
    let probe_c = probe.canonicalize().map_err(|e| e.to_string())?;
    if !probe_c.starts_with(&root_c) {
        return Err("Path is outside the library".into());
    }
    Ok(path)
}

pub fn list_dir(root: &Path, rel: &str) -> Result<Vec<Entry>, String> {
    let dir = resolve(root, rel)?;
    let base = clean_components(rel)?;
    let mut entries = Vec::new();
    for e in fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
        let Ok(meta) = e.metadata() else { continue };
        let name = e.file_name().to_string_lossy().into_owned();
        let mut parts = base.clone();
        parts.push(name.clone());
        let path = e.path();
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        entries.push(Entry {
            rel: rel_string(&parts),
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            modified: meta.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()),
            ext: if meta.is_dir() { String::new() } else { path.extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase() },
            track_id: if meta.is_dir() { None } else { split_id_suffix(stem).map(|(_, id)| id) },
            name,
        });
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Ok(entries)
}

fn valid_name(name: &str) -> Result<String, String> {
    let clean = sanitize(name.trim());
    if clean.is_empty() || clean == "." || clean == ".." {
        Err("Invalid name".into())
    } else {
        Ok(clean)
    }
}

pub fn mkdir(root: &Path, parent_rel: &str, name: &str) -> Result<String, String> {
    let name = valid_name(name)?;
    let path = resolve(root, parent_rel)?.join(&name);
    if path.exists() {
        return Err("Already exists".into());
    }
    fs::create_dir_all(&path).map_err(|e| e.to_string())?;
    Ok(name)
}

pub fn rename(root: &Path, rel: &str, new_name: &str) -> Result<(), String> {
    if clean_components(rel)?.is_empty() {
        return Err("Cannot rename the library root".into());
    }
    let src = resolve(root, rel)?;
    if !src.exists() {
        return Err("Not found".into());
    }
    let dst = src.with_file_name(valid_name(new_name)?);
    if dst.exists() && dst != src {
        return Err("A file or folder with that name already exists".into());
    }
    fs::rename(&src, &dst).map_err(|e| e.to_string())
}

/// Moves `rel` into the folder `to_dir_rel`. Folders are merged; a file that would overwrite another is an error.
/// Returns the paths left behind because of name clashes.
pub fn move_into(root: &Path, rel: &str, to_dir_rel: &str) -> Result<Vec<String>, String> {
    let from_parts = clean_components(rel)?;
    let Some(name) = from_parts.last() else { return Err("Cannot move the library root".into()) };
    let src = resolve(root, rel)?;
    let dest_dir = resolve(root, to_dir_rel)?;
    if !src.exists() {
        return Err("Not found".into());
    }
    if dest_dir.exists() && !dest_dir.is_dir() {
        return Err("Destination is not a folder".into());
    }
    let dst = dest_dir.join(name);
    if dst == src {
        return Ok(Vec::new());
    }
    if src.is_dir() {
        if dest_dir.starts_with(&src) {
            return Err("Cannot move a folder into itself".into());
        }
        let left = move_dir_merge(&src, &dst).map_err(|e| e.to_string())?;
        Ok(left.iter().map(|p| p.to_string_lossy().into_owned()).collect())
    } else {
        if dst.exists() {
            return Err(format!("\"{}\" already exists in the destination", name));
        }
        fs::create_dir_all(&dest_dir).map_err(|e| e.to_string())?;
        fs::rename(&src, &dst).map_err(|e| e.to_string())?;
        Ok(Vec::new())
    }
}

/// Sends to the Recycle Bin rather than deleting for good.
pub fn delete(root: &Path, rel: &str) -> Result<(), String> {
    if clean_components(rel)?.is_empty() {
        return Err("Cannot delete the library root".into());
    }
    let path = resolve(root, rel)?;
    if !path.exists() {
        return Err("Not found".into());
    }
    trash::delete(&path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("lsd-files-{}-{}", std::process::id(), name));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn rejects_escapes() {
        let root = tmp("esc");
        assert!(resolve(&root, "../x").is_err());
        assert!(resolve(&root, "a/../../x").is_err());
        assert!(resolve(&root, "C:/Windows").is_err());
        assert!(resolve(&root, "a\\..\\b").is_err());
        assert!(resolve(&root, "Rock/Band").is_ok());
        assert!(resolve(&root, "").unwrap() == root);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn move_rename_and_conflicts() {
        let root = tmp("ops");
        fs::create_dir_all(root.join("Generic/A")).unwrap();
        fs::create_dir_all(root.join("Rock")).unwrap();
        fs::write(root.join("Generic/A/one.mp3"), b"1").unwrap();
        assert!(move_into(&root, "Generic/A", "Rock").unwrap().is_empty());
        assert!(root.join("Rock/A/one.mp3").exists() && !root.join("Generic/A").exists());
        assert!(move_into(&root, "Rock", "Rock/A").is_err());
        fs::write(root.join("Rock/one.mp3"), b"2").unwrap();
        assert!(move_into(&root, "Rock/one.mp3", "Rock/A").is_err());
        rename(&root, "Rock/one.mp3", "two.mp3").unwrap();
        assert!(root.join("Rock/two.mp3").exists());
        assert!(rename(&root, "Rock/two.mp3", "A").is_err());
        assert!(rename(&root, "", "x").is_err());
        assert!(delete(&root, "").is_err());
        assert_eq!(mkdir(&root, "Rock", "New/Dir?").unwrap().contains('/'), false);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn lists_dirs_first_with_track_ids() {
        let root = tmp("list");
        fs::create_dir_all(root.join("Sub")).unwrap();
        fs::write(root.join("b - t (4uLU6hMCjMI75M1A2tKUQC).flac"), b"x").unwrap();
        fs::write(root.join("a.txt"), b"x").unwrap();
        let entries = list_dir(&root, "").unwrap();
        assert!(entries[0].is_dir);
        assert_eq!(entries[2].track_id.as_deref(), Some("4uLU6hMCjMI75M1A2tKUQC"));
        assert!(entries[1].track_id.is_none());
        let _ = fs::remove_dir_all(&root);
    }
}
