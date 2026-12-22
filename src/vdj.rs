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

    #[test]
    fn malformed_xml_is_an_error() {
        assert!(parse(b"<VirtualDJ_Database><Song FilePath=\"x\"></Oops></VirtualDJ_Database>").is_err());
    }
}
