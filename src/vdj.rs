//! Read-only access to VirtualDJ's `database.xml`.
use std::{collections::HashMap, fs, path::{Path, PathBuf}, sync::Arc, time::SystemTime};
use quick_xml::{events::{BytesStart, Event}, Reader};
use serde::Serialize;

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct VdjSong {
    pub path: String,
    pub size: Option<u64>,
    pub artist: Option<String>,
    pub title: Option<String>,
    pub album: Option<String>,
    pub genre: Option<String>,
    /// Beats per minute. VirtualDJ stores seconds per beat in `<Scan Bpm>`; this is 60 / that.
    pub bpm: Option<f64>,
    pub key: Option<String>,
    pub length: Option<f64>,
    pub bitrate: Option<u32>,
    pub play_count: Option<u32>,
    pub cues: u32,
    pub first_seen: Option<i64>,
    pub comment: Option<String>,
    /// VirtualDJ has analysed the track (has a `<Scan>` with a BPM).
    pub analysed: bool,
}

/// Key used to match a filesystem path against a VirtualDJ `FilePath`.
pub fn norm_key(path: &str) -> String {
    path.replace('/', "\\").to_lowercase()
}

fn attr(e: &BytesStart, key: &str) -> Option<String> {
    e.attributes().flatten()
        .find(|a| a.key.as_ref() == key.as_bytes())
        .and_then(|a| a.unescape_value().ok().map(|v| v.into_owned()))
        .filter(|v| !v.is_empty())
}

pub fn parse(xml: &[u8]) -> Result<HashMap<String, VdjSong>, String> {
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().trim_text(true);
    let mut songs = HashMap::new();
    let mut cur: Option<VdjSong> = None;
    let mut in_comment = false;
    let mut buf = Vec::new();
    loop {
        let ev = reader.read_event_into(&mut buf).map_err(|e| format!("XML error at byte {}: {}", reader.buffer_position(), e))?;
        match &ev {
            Event::Eof => break,
            Event::Start(e) | Event::Empty(e) => {
                let is_empty = matches!(ev, Event::Empty(_));
                match e.name().as_ref() {
                    b"Song" => {
                        let song = VdjSong {
                            path: attr(e, "FilePath").unwrap_or_default(),
                            size: attr(e, "FileSize").and_then(|v| v.parse().ok()),
                            ..Default::default()
                        };
                        if is_empty {
                            songs.insert(norm_key(&song.path), song);
                        } else {
                            cur = Some(song);
                        }
                    }
                    b"Tags" => if let Some(s) = cur.as_mut() {
                        s.artist = attr(e, "Author");
                        s.title = attr(e, "Title");
                        s.album = attr(e, "Album");
                        s.genre = attr(e, "Genre");
                        if s.key.is_none() { s.key = attr(e, "Key"); }
                    },
                    b"Infos" => if let Some(s) = cur.as_mut() {
                        s.length = attr(e, "SongLength").and_then(|v| v.parse().ok());
                        s.bitrate = attr(e, "Bitrate").and_then(|v| v.parse().ok());
                        s.play_count = attr(e, "PlayCount").and_then(|v| v.parse().ok());
                        s.first_seen = attr(e, "FirstSeen").and_then(|v| v.parse().ok());
                    },
                    b"Scan" => if let Some(s) = cur.as_mut() {
                        if let Some(spb) = attr(e, "Bpm").and_then(|v| v.parse::<f64>().ok()).filter(|v| *v > 0.0) {
                            s.bpm = Some(60.0 / spb);
                            s.analysed = true;
                        }
                        if let Some(k) = attr(e, "Key") { s.key = Some(k); }
                    },
                    b"Poi" => if let Some(s) = cur.as_mut() {
                        if attr(e, "Type").as_deref() == Some("cue") { s.cues += 1; }
                    },
                    b"Comment" if !is_empty => in_comment = true,
                    _ => {}
                }
            }
            Event::Text(t) if in_comment => {
                if let (Some(s), Ok(text)) = (cur.as_mut(), t.unescape()) {
                    s.comment = Some(text.into_owned()).filter(|c| !c.is_empty());
                }
            }
            Event::End(e) => match e.name().as_ref() {
                b"Comment" => in_comment = false,
                b"Song" => if let Some(song) = cur.take() {
                    songs.insert(norm_key(&song.path), song);
                },
                _ => {}
            },
            _ => {}
        }
        buf.clear();
    }
    Ok(songs)
}

pub struct VdjIndex {
    pub songs: HashMap<String, VdjSong>,
}

impl VdjIndex {
    pub fn get(&self, abs_path: &str) -> Option<&VdjSong> {
        self.songs.get(&norm_key(abs_path))
    }
    /// Songs whose path is inside `dir` (given in the same style as VirtualDJ paths).
    pub fn count_under(&self, dir: &str) -> usize {
        let mut prefix = norm_key(dir);
        if !prefix.ends_with('\\') { prefix.push('\\'); }
        self.songs.keys().filter(|k| k.starts_with(&prefix)).count()
    }
}

// ---------- path repair ----------

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Repair {
    pub from: String,
    pub to: String,
    /// "track id" or "file name": what the match was based on.
    pub how: &'static str,
    pub cues: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Skip {
    pub path: String,
    pub reason: String,
    pub cues: u32,
}

#[derive(Debug, Default, Serialize)]
pub struct Plan {
    pub total_under_root: usize,
    pub repairs: Vec<Repair>,
    pub skipped: Vec<Skip>,
}

/// Works out which VirtualDJ entries under `root_abs` point at a missing file and where each one
/// went. Only unambiguous matches become repairs: the file's track id (the `(<id>)` suffix this
/// downloader writes) first, then an identical file name. `disk` is every file under the library.
pub fn plan(index: &VdjIndex, root_abs: &str, disk: &[std::path::PathBuf], exists: impl Fn(&str) -> bool) -> Plan {
    let mut prefix = norm_key(root_abs);
    if !prefix.ends_with('\\') { prefix.push('\\'); }
    let mut by_id: HashMap<String, Vec<String>> = HashMap::new();
    let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
    for p in disk {
        let full = p.to_string_lossy().replace('/', "\\");
        let name = full.rsplit('\\').next().unwrap_or("").to_lowercase();
        if let Some(id) = track_id_of(&name) {
            by_id.entry(id).or_default().push(full.clone());
        }
        by_name.entry(name).or_default().push(full);
    }
    let mut stale: Vec<&VdjSong> = index.songs.iter()
        .filter(|(k, song)| k.starts_with(&prefix) && !exists(&song.path))
        .map(|(_, song)| song)
        .collect();
    stale.sort_by(|a, b| a.path.cmp(&b.path));
    let total_under_root = index.songs.keys().filter(|k| k.starts_with(&prefix)).count();
    let (mut repairs, mut skipped): (Vec<Repair>, Vec<Skip>) = (Vec::new(), Vec::new());
    let mut claimed: HashMap<String, String> = HashMap::new(); // target key -> source path
    for song in stale {
        let name = song.path.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase();
        let skip = |reason: &str| Skip { path: song.path.clone(), reason: reason.into(), cues: song.cues };
        let (cands, how) = match track_id_of(&name).and_then(|id| by_id.get(&id)) {
            Some(c) => (c.clone(), "track id"),
            None => (by_name.get(&name).cloned().unwrap_or_default(), "file name"),
        };
        let target = match cands.as_slice() {
            [] => { skipped.push(skip("no file with this id or name in the library")); continue; }
            [one] => one.clone(),
            _ => { skipped.push(skip("several files match; not guessing")); continue; }
        };
        let tkey = norm_key(&target);
        if index.songs.contains_key(&tkey) {
            skipped.push(skip("the new location already has its own VirtualDJ entry"));
            continue;
        }
        if let Some(other) = claimed.get(&tkey) {
            skipped.push(skip(&format!("same target as {}", other)));
            continue;
        }
        claimed.insert(tkey, song.path.clone());
        repairs.push(Repair { from: song.path.clone(), to: target, how, cues: song.cues });
    }
    Plan { total_under_root, repairs, skipped }
}

/// The track id from a `... (<22 chars>).ext` file name.
fn track_id_of(file_name: &str) -> Option<String> {
    let stem = file_name.rsplit_once('.').map(|(s, _)| s).unwrap_or(file_name);
    crate::fs::split_id_suffix(stem).map(|(_, id)| id)
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

/// Rewrites `<Song FilePath="...">` values listed in `map` (old path key -> new path) and leaves every
/// other byte of the document alone. Returns the new text and how many entries changed.
pub fn rewrite_paths(xml: &str, map: &HashMap<String, String>) -> (String, usize) {
    const OPEN: &str = "<Song FilePath=\"";
    let (mut out, mut rest, mut changed) = (String::with_capacity(xml.len()), xml, 0);
    while let Some(i) = rest.find(OPEN) {
        let start = i + OPEN.len();
        let Some(len) = rest[start..].find('"') else { break };
        let raw = &rest[start..start + len];
        out.push_str(&rest[..start]);
        let path = quick_xml::escape::unescape(raw).map(|c| c.into_owned()).unwrap_or_else(|_| raw.to_string());
        match map.get(&norm_key(&path)) {
            Some(new) => { out.push_str(&xml_escape(new)); changed += 1; }
            None => out.push_str(raw),
        }
        rest = &rest[start + len..];
    }
    out.push_str(rest);
    (out, changed)
}

/// Applies `repairs` to the database file: refuses nothing itself (callers check VirtualDJ isn't
/// running), but backs the file up first, writes atomically, re-parses the result and restores the
/// backup if anything doesn't add up. Returns the backup path.
pub fn apply_repairs(db: &Path, repairs: &[Repair]) -> Result<PathBuf, String> {
    let original = fs::read(db).map_err(|e| format!("Can't read {}: {}", db.display(), e))?;
    let text = String::from_utf8(original.clone()).map_err(|_| "database.xml is not valid UTF-8; not touching it".to_string())?;
    let before = parse(text.as_bytes())?;
    let map: HashMap<String, String> = repairs.iter().map(|r| (norm_key(&r.from), r.to.clone())).collect();
    let (new_text, changed) = rewrite_paths(&text, &map);
    if changed != repairs.len() {
        return Err(format!("Expected to change {} entries but matched {}; nothing written", repairs.len(), changed));
    }
    let after = parse(new_text.as_bytes()).map_err(|e| format!("Result would not parse ({}); nothing written", e))?;
    let ok = after.len() == before.len()
        && repairs.iter().all(|r| after.contains_key(&norm_key(&r.to)) && !after.contains_key(&norm_key(&r.from)));
    if !ok {
        return Err("Verification of the rewritten database failed; nothing written".into());
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let backup = db.with_file_name(format!("{}.lsd-backup-{}", db.file_name().and_then(|n| n.to_str()).unwrap_or("database.xml"), stamp));
    fs::write(&backup, &original).map_err(|e| format!("Backup failed, nothing written: {}", e))?;
    let tmp = db.with_extension("xml.lsd-tmp");
    let write = fs::write(&tmp, new_text.as_bytes()).and_then(|_| fs::rename(&tmp, db));
    if let Err(e) = write {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Write failed ({}); database is unchanged, backup at {}", e, backup.display()));
    }
    Ok(backup)
}

/// `Some(true/false)` if we could tell whether VirtualDJ is running; `None` if we couldn't.
pub fn is_running() -> Option<bool> {
    let out = if cfg!(windows) {
        std::process::Command::new("tasklist").args(["/FI", "IMAGENAME eq VirtualDJ.exe", "/NH"]).output().ok()?
    } else {
        let o = std::process::Command::new("pgrep").args(["-i", "virtualdj"]).output().ok()?;
        return Some(o.status.success());
    };
    if !out.status.success() { return None; }
    Some(String::from_utf8_lossy(&out.stdout).to_lowercase().contains("virtualdj.exe"))
}

/// Finds database.xml when the config doesn't say where it is.
pub fn detect_database() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(home) = std::env::var("USERPROFILE") {
        candidates.push(Path::new(&home).join("Documents").join("VirtualDJ").join("database.xml"));
        candidates.push(Path::new(&home).join("OneDrive").join("Documents").join("VirtualDJ").join("database.xml"));
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        candidates.push(Path::new(&local).join("VirtualDJ").join("database.xml"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

#[derive(Default)]
pub struct VdjCache {
    pub path: Option<PathBuf>,
    mtime: Option<SystemTime>,
    index: Option<Arc<VdjIndex>>,
    pub error: Option<String>,
}

impl VdjCache {
    /// Returns the parsed database, re-reading it only when the file or configured path changed.
    pub fn get(&mut self, configured: Option<&str>) -> Option<Arc<VdjIndex>> {
        let path = configured.map(PathBuf::from).or_else(detect_database);
        if path != self.path {
            self.path = path;
            self.mtime = None;
            self.index = None;
        }
        let Some(path) = self.path.clone() else {
            self.error = Some("No VirtualDJ database.xml found; set \"vdj_database\" in config.json".into());
            return None;
        };
        let mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
        if self.index.is_none() || mtime != self.mtime {
            match fs::read(&path).map_err(|e| e.to_string()).and_then(|b| parse(&b)) {
                Ok(songs) => {
                    self.index = Some(Arc::new(VdjIndex { songs }));
                    self.error = None;
                }
                Err(e) => {
                    self.index = None;
                    self.error = Some(format!("{}: {}", path.display(), e));
                }
            }
            self.mtime = mtime;
        }
        self.index.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<VirtualDJ_Database Version="2025">
 <Song FilePath="C:\Music\Λαικά\Οικονομόπουλος\Tha Ime Edo\Nikos &amp; Co - Song [39X1bBc9NztV4AxxORT7n7].m4a" FileSize="8586429">
  <Tags Author="Nikos &amp; Co" Flag="2" />
  <Infos SongLength="214.6560" Bitrate="320" FirstSeen="1750948684" />
  <Comment>Recorded &amp; saved</Comment>
  <Scan Version="801" Bpm="0.461508" Key="G#m" Flag="32768" />
  <Poi Pos="13.0" Type="beatgrid" />
  <Poi Pos="1.0" Num="1" Type="cue" />
  <Poi Pos="2.0" Num="2" Type="cue" />
 </Song>
 <Song FilePath="C:\Music\Rock\Band\A - B (4uLU6hMCjMI75M1A2tKUQC).mp3" FileSize="10">
  <Tags Year="2026" />
  <Infos SongLength="7.0" />
 </Song>
 <Song FilePath="C:\Music\Empty.mp3" />
</VirtualDJ_Database>"#;

    #[test]
    fn parses_escaped_greek_path_scan_and_cues() {
        let songs = parse(SAMPLE.as_bytes()).unwrap();
        assert_eq!(songs.len(), 3);
        let s = songs.get(&norm_key(r"c:\music\λαικά\οικονομόπουλος\tha ime edo\nikos & co - song [39x1bbc9nztv4axxorT7n7].m4a")).unwrap();
        assert_eq!(s.artist.as_deref(), Some("Nikos & Co"));
        assert_eq!(s.key.as_deref(), Some("G#m"));
        assert_eq!(s.cues, 2);
        assert!(s.analysed);
        assert_eq!(s.comment.as_deref(), Some("Recorded & saved"));
        assert!((s.bpm.unwrap() - 130.0).abs() < 0.1);
        assert_eq!(s.bitrate, Some(320));
    }

    #[test]
    fn song_without_scan_is_unanalysed() {
        let songs = parse(SAMPLE.as_bytes()).unwrap();
        let s = &songs[&norm_key(r"C:\Music\Rock\Band\A - B (4uLU6hMCjMI75M1A2tKUQC).mp3")];
        assert!(!s.analysed && s.bpm.is_none() && s.cues == 0);
        assert!(songs.contains_key(&norm_key(r"C:\Music\Empty.mp3")));
    }

    #[test]
    fn lookup_ignores_case_and_slash_style_and_counts_by_folder() {
        let index = VdjIndex { songs: parse(SAMPLE.as_bytes()).unwrap() };
        assert!(index.get("c:/music/rock/band/A - B (4uLU6hMCjMI75M1A2tKUQC).MP3").is_some());
        assert_eq!(index.count_under(r"C:\Music\Rock"), 1);
        assert_eq!(index.count_under(r"C:\Music"), 3);
        assert_eq!(index.count_under(r"C:\Mus"), 0);
    }

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lsd-vdj-{}-{}", std::process::id(), name));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    const ID: &str = "4uLU6hMCjMI75M1A2tKUQC";

    fn doc(paths: &[&str]) -> String {
        let songs: String = paths.iter().map(|p| format!(" <Song FilePath=\"{}\" FileSize=\"1\">\n  <Infos SongLength=\"7\"/>\n  <Poi Type=\"cue\" Num=\"1\"/>\n </Song>\n", xml_escape(p))).collect();
        format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<VirtualDJ_Database Version=\"2025\">\n{}</VirtualDJ_Database>", songs)
    }

    #[test]
    fn plan_matches_by_id_then_name_and_refuses_ambiguity() {
        let old_id = format!(r"C:\Lib\Generic\A\x\A - S ({ID}).mp3");
        let old_name = r"C:\Lib\Generic\A\x\plain.webm";
        let old_two = r"C:\Lib\Generic\A\x\twice.webm";
        let old_none = r"C:\Lib\Generic\A\x\lost.webm";
        let outside = r"D:\Else\x.mp3";
        let index = VdjIndex { songs: parse(doc(&[&old_id, old_name, old_two, old_none, outside]).as_bytes()).unwrap() };
        let disk: Vec<PathBuf> = [
            format!(r"C:\Lib\Rock\A\x\A - S ({ID}).flac"), // same id, new genre and format
            r"C:\Lib\Rock\A\x\plain.webm".into(),
            r"C:\Lib\Rock\A\x\twice.webm".into(), r"C:\Lib\Pop\A\x\twice.webm".into(),
        ].iter().map(PathBuf::from).collect();
        let p = plan(&index, r"C:\Lib", &disk, |_| false);
        assert_eq!(p.total_under_root, 4);
        assert_eq!(p.repairs.len(), 2);
        let by_from: HashMap<_, _> = p.repairs.iter().map(|r| (r.from.as_str(), r)).collect();
        assert_eq!(by_from[old_id.as_str()].how, "track id");
        assert!(by_from[old_id.as_str()].to.ends_with(".flac"));
        assert_eq!(by_from[old_name].how, "file name");
        let reasons: HashMap<_, _> = p.skipped.iter().map(|s| (s.path.as_str(), s.reason.as_str())).collect();
        assert!(reasons[old_two].contains("several"));
        assert!(reasons[old_none].contains("no file"));
        assert!(!reasons.contains_key(outside), "entries outside the library are never touched");
    }

    #[test]
    fn plan_skips_when_target_already_has_an_entry() {
        let old = r"C:\Lib\Generic\a.mp3";
        let new = r"C:\Lib\Rock\a.mp3";
        let index = VdjIndex { songs: parse(doc(&[old, new]).as_bytes()).unwrap() };
        let p = plan(&index, r"C:\Lib", &[PathBuf::from(new)], |path| path == new);
        assert!(p.repairs.is_empty());
        assert!(p.skipped[0].reason.contains("already"));
    }

    #[test]
    fn rewrite_changes_only_listed_paths_and_keeps_every_other_byte() {
        let a = r#"C:\Lib\Generic\Nikos & Co - "Quote" [x].mp3"#;
        let b = r"C:\Lib\Generic\keep.mp3";
        let c = r"C:\Lib\Generic\Don't Stop.mp3";
        let xml = doc(&[a, b, c]);
        assert!(xml.contains("Don&apos;t Stop"), "apostrophes are written the way VirtualDJ writes them");
        let map = HashMap::from([(norm_key(a), r#"C:\Lib\Λαικά\Nikos & Co - "Quote" [x].mp3"#.to_string())]);
        let (out, n) = rewrite_paths(&xml, &map);
        assert_eq!(n, 1);
        assert_eq!(out.replace("Λαικά", "Generic"), xml, "only the path text differs");
        let parsed = parse(out.as_bytes()).unwrap();
        assert!(parsed.contains_key(&norm_key(r#"C:\Lib\Λαικά\Nikos & Co - "Quote" [x].mp3"#)));
        assert!(parsed.contains_key(&norm_key(b)) && parsed.contains_key(&norm_key(c)) && parsed.len() == 3);
    }

    #[test]
    fn apply_backs_up_verifies_and_rewrites_the_file() {
        let dir = tmpdir("apply");
        let db = dir.join("database.xml");
        let old = r"C:\Lib\Generic\a.mp3";
        let new = r"C:\Lib\Rock\a.mp3";
        let xml = doc(&[old, r"C:\Lib\Generic\b.mp3"]);
        fs::write(&db, &xml).unwrap();
        let repairs = vec![Repair { from: old.into(), to: new.into(), how: "file name", cues: 1 }];
        let backup = apply_repairs(&db, &repairs).unwrap();
        assert_eq!(fs::read_to_string(&backup).unwrap(), xml, "backup is the untouched original");
        let after = parse(&fs::read(&db).unwrap()).unwrap();
        assert!(after.contains_key(&norm_key(new)) && !after.contains_key(&norm_key(old)) && after.len() == 2);
        // a repair that matches nothing must not write anything
        let before = fs::read_to_string(&db).unwrap();
        let bad = vec![Repair { from: r"C:\Nope.mp3".into(), to: r"C:\Lib\x.mp3".into(), how: "file name", cues: 0 }];
        assert!(apply_repairs(&db, &bad).is_err());
        assert_eq!(fs::read_to_string(&db).unwrap(), before);
        let _ = fs::remove_dir_all(&dir);
    }

    /// `VDJ_DB=path cargo test real_database -- --ignored`: a no-op rewrite must reproduce the real file exactly.
    #[test]
    #[ignore]
    fn real_database_survives_a_no_op_rewrite() {
        let path = std::env::var("VDJ_DB").expect("set VDJ_DB");
        let text = fs::read_to_string(path).unwrap();
        let songs = parse(text.as_bytes()).unwrap();
        let first = songs.values().next().unwrap();
        // map one entry to itself: exercises unescape + escape on real paths
        let map = HashMap::from([(norm_key(&first.path), first.path.clone())]);
        let (out, n) = rewrite_paths(&text, &map);
        println!("{} songs, first entry rewritten: {}", songs.len(), n);
        assert_eq!(out, text);
        // and every entry mapped to itself must also be identical
        let all: HashMap<_, _> = songs.values().map(|s| (norm_key(&s.path), s.path.clone())).collect();
        let (out, n) = rewrite_paths(&text, &all);
        assert_eq!(n, songs.len());
        assert_eq!(out, text, "escaping/unescaping every real path round-trips exactly");
    }

    #[test]
    fn malformed_xml_is_an_error() {
        assert!(parse(b"<VirtualDJ_Database><Song FilePath=\"x\"></Oops></VirtualDJ_Database>").is_err());
    }
}
