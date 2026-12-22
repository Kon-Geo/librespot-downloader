//! Artist table and genre assignment for the web panel (no stdin, no Spotify session needed).
use std::{fs, path::{Path, PathBuf}};
use sanitize_filename::sanitize;
use serde::Serialize;
use crate::{config::Config, genre::move_dir_merge, state::{ArtistIndex, Shared}};

#[derive(Debug, Serialize)]
pub struct ArtistView {
    pub id: String,
    pub name: Option<String>,
    pub genre: String,
    /// The genre was chosen by the user (present in `artist_genres`) and isn't just the default.
    pub configured: bool,
    pub tracked: bool,
    /// `<genre>/<artist folder>` relative to the library root, when the folder name is known.
    pub folder: Option<String>,
    pub exists: bool,
}

pub fn name_of(cfg: &Config, index: &ArtistIndex, id: &str) -> Option<String> {
    cfg.artist_names.get(id).cloned()
        .or_else(|| index.get(id).map(|a| a.name.clone()))
        .or_else(|| cfg.tracked_artists.get(id).cloned())
        .filter(|n| !n.is_empty())
}

fn folder_name(cfg: &Config, index: &ArtistIndex, id: &str) -> Option<String> {
    index.get(id).map(|a| a.folder.clone()).filter(|f| !f.is_empty())
        .or_else(|| name_of(cfg, index, id).map(|n| sanitize(n)))
}

pub fn genre_of(cfg: &Config, id: &str) -> Option<String> {
    cfg.artist_genres.get(id).and_then(|v| v.first()).cloned()
}

pub fn list_artists(cfg: &Config, index: &ArtistIndex) -> Vec<ArtistView> {
    let mut ids: Vec<&String> = cfg.artist_genres.keys()
        .chain(cfg.tracked_artists.keys())
        .chain(index.keys())
        .collect();
    ids.sort();
    ids.dedup();
    let root = Path::new(&cfg.root_folder);
    ids.into_iter().map(|id| {
        let configured_genre = genre_of(cfg, id);
        let genre = configured_genre.clone().unwrap_or_else(|| cfg.default_genre.clone());
        let folder = folder_name(cfg, index, id).map(|f| format!("{}/{}", genre, f));
        let exists = folder.as_ref().map(|f| root.join(f).is_dir()).unwrap_or(false);
        ArtistView {
            id: id.clone(),
            name: name_of(cfg, index, id),
            configured: configured_genre.map(|g| !g.eq_ignore_ascii_case(&cfg.default_genre)).unwrap_or(false),
            genre,
            tracked: cfg.tracked_artists.contains_key(id),
            folder,
            exists,
        }
    }).collect()
}

/// Genres in use plus the default, case-insensitively de-duplicated.
pub fn known_genres(cfg: &Config) -> Vec<String> {
    let mut genres: Vec<String> = cfg.artist_genres.values().filter_map(|v| v.first().cloned()).collect();
    genres.push(cfg.default_genre.clone());
    genres.sort_by_key(|g| g.to_lowercase());
    genres.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    genres
}

/// Moves a folder, merging into an existing one, and removes the emptied genre folder.
pub fn apply_move(src: &Path, dst: &Path) -> Result<usize, String> {
    let conflicts = move_dir_merge(src, dst).map_err(|e| e.to_string())?;
    if let Some(parent) = src.parent() {
        let _ = fs::remove_dir(parent);
    }
    Ok(conflicts.len())
}

/// Sets one artist's genre and re-files the folder (deferred while a download runs). Returns a user-facing message.
pub fn set_artist_genre(shared: &Shared, id: &str, genre: &str) -> Result<String, String> {
    let genre = sanitize(genre.trim());
    if genre.is_empty() {
        return Err("Genre can't be empty".into());
    }
    let (old, new_dirs, name_known) = {
        let index = shared.index.lock().unwrap();
        let cfg = shared.config.lock().unwrap();
        let old = genre_of(&cfg, id).unwrap_or_else(|| cfg.default_genre.clone());
        let folder = folder_name(&cfg, &index, id);
        let root = PathBuf::from(&cfg.root_folder);
        let dirs = folder.map(|f| (root.join(&old).join(&f), root.join(&genre).join(&f)));
        (old, dirs, name_of(&cfg, &index, id))
    };
    let name = name_known.clone();
    shared.update_config(|c| {
        c.artist_genres.insert(id.to_string(), vec![genre.clone()]);
        if let Some(n) = &name {
            c.artist_names.insert(id.to_string(), n.clone());
        }
    })?;
    if old.eq_ignore_ascii_case(&genre) {
        return Ok(format!("Genre set to {}", genre));
    }
    let Some((src, dst)) = new_dirs else {
        return Ok(format!("Genre set to {}. Folder unknown yet: run Identify to file existing downloads.", genre));
    };
    if !src.exists() {
        return Ok(format!("Genre set to {}", genre));
    }
    if shared.is_busy() {
        shared.pending_moves.lock().unwrap().push((src, dst));
        return Ok(format!("Genre set to {}. Folder will move when the current job finishes.", genre));
    }
    match apply_move(&src, &dst) {
        Ok(0) => Ok(format!("Genre set to {} and folder moved", genre)),
        Ok(n) => Ok(format!("Genre set to {}; {} file(s) clashed and were left in the old folder", genre, n)),
        Err(e) => Err(format!("Genre saved but the folder move failed: {}", e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::IndexedArtist;

    #[test]
    fn artist_table_merges_sources_and_flags_state() {
        let mut cfg = Config::default();
        cfg.default_genre = "Generic".into();
        cfg.artist_genres.insert("a".into(), vec!["Rock".into()]);
        cfg.artist_names.insert("a".into(), "Band".into());
        cfg.tracked_artists.insert("b".into(), "".into());
        let mut index = ArtistIndex::new();
        index.insert("c".into(), IndexedArtist { name: "Solo/Dolo".into(), folder: "Solo Dolo".into() });
        let list = list_artists(&cfg, &index);
        assert_eq!(list.len(), 3);
        let a = &list[0];
        assert!(a.configured && a.genre == "Rock" && a.folder.as_deref() == Some("Rock/Band") && !a.tracked);
        let b = &list[1];
        assert!(b.tracked && b.name.is_none() && b.folder.is_none() && !b.configured && b.genre == "Generic");
        assert_eq!(list[2].folder.as_deref(), Some("Generic/Solo Dolo"));
    }

    #[test]
    fn genres_are_unique_and_include_default() {
        let mut cfg = Config::default();
        cfg.artist_genres.insert("a".into(), vec!["rock".into()]);
        cfg.artist_genres.insert("b".into(), vec!["Rock".into()]);
        let g = known_genres(&cfg);
        assert_eq!(g.len(), 2);
        assert!(g.iter().any(|x| x == "Generic"));
    }
}
