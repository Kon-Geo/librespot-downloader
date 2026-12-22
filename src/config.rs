use std::{collections::BTreeMap, fs, path::Path};

use librespot::metadata::audio::AudioFileFormat;
use lofty::tag::TagType;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub root_folder: String,
    pub singles_folder: String,
    pub default_genre: String,
    pub artist_genres: BTreeMap<String, Vec<String>>,
    pub exclude: BTreeMap<String, String>,
    /// Artist id -> display name, written when a genre is assigned so the file stays readable.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub artist_names: BTreeMap<String, String>,
    /// Artists whose libraries "download tracked" keeps up to date (id -> name; name may be empty until identified).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tracked_artists: BTreeMap<String, String>,
    /// Path to VirtualDJ's database.xml. Autodetected under Documents\VirtualDJ when unset. Only ever read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vdj_database: Option<String>,
    /// While the web panel is running, update all tracked artists this often (hours). Unset = off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracked_schedule_hours: Option<u32>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            root_folder: "downloads".to_string(),
            singles_folder: "Singles".to_string(),
            default_genre: "Generic".to_string(),
            artist_genres: BTreeMap::new(),
            exclude: BTreeMap::new(),
            artist_names: BTreeMap::new(),
            tracked_artists: BTreeMap::new(),
            vdj_database: None,
            tracked_schedule_hours: None,
        }
    }
}

pub const CONFIG: &str = "config.json";
pub const CACHE: &str = ".cache";
pub const CACHE_FILES: &str = ".cache/files";
pub const SPOTIFY_OGG_HEADER_END: u64 = 0xa7;
pub const IMAGE_URL: &str = "https://i.scdn.co/image/";
pub const FORMAT_PREFERENCE: [AudioFileFormat; 19] = [
    AudioFileFormat::FLAC_FLAC_24BIT,   // 1. Lossless, 24-bit high resolution
    AudioFileFormat::FLAC_FLAC,         // 2. Standard lossless FLAC
    AudioFileFormat::AAC_320,           // 3. High-bitrate AAC (excellent perceptual quality)
    AudioFileFormat::MP3_320,           // 4. Highest-bitrate MP3 (widely compatible)
    AudioFileFormat::MP3_256,           // 5. Mid-high MP3 bitrate
    AudioFileFormat::OGG_VORBIS_320,    // 6. High-quality Vorbis (slightly less efficient than AAC)
    AudioFileFormat::AAC_160,           // 7. Medium-bitrate AAC
    AudioFileFormat::MP3_160_ENC,       // 8. Possibly a special encoder variant, quality similar to MP3_160
    AudioFileFormat::MP3_160,           // 9. Standard MP3 midrange quality
    AudioFileFormat::OGG_VORBIS_160,    // 10. Mid-bitrate Vorbis
    AudioFileFormat::MP4_128,           // 11. Medium-low quality (likely AAC in MP4 container)
    AudioFileFormat::AAC_48,            // 12. Low-quality AAC variant
    AudioFileFormat::AAC_24,            // 13. Very low bitrate AAC
    AudioFileFormat::XHE_AAC_24,        // 14. xHE-AAC at 24 kbps — better compression than plain AAC_24
    AudioFileFormat::XHE_AAC_16,        // 15. Lower bitrate xHE-AAC
    AudioFileFormat::XHE_AAC_12,        // 16. Minimal bitrate, speech quality only
    AudioFileFormat::OGG_VORBIS_96,     // 17. Low-quality Vorbis
    AudioFileFormat::MP3_96,            // 18. Low-quality MP3
    AudioFileFormat::OTHER5,            // 19. Unknown/legacy format, last resort
];

pub fn get_extension_from_format(format: AudioFileFormat) -> &'static str {
    match format {
        AudioFileFormat::OGG_VORBIS_96
        | AudioFileFormat::OGG_VORBIS_160
        | AudioFileFormat::OGG_VORBIS_320 => "ogg",
        AudioFileFormat::MP3_96
        | AudioFileFormat::MP3_160
        | AudioFileFormat::MP3_256
        | AudioFileFormat::MP3_320
        | AudioFileFormat::MP3_160_ENC => "mp3",
        AudioFileFormat::AAC_24
        | AudioFileFormat::AAC_48
        | AudioFileFormat::AAC_160
        | AudioFileFormat::AAC_320
        | AudioFileFormat::MP4_128
        | AudioFileFormat::XHE_AAC_12
        | AudioFileFormat::XHE_AAC_16
        | AudioFileFormat::XHE_AAC_24 => "aac",
        AudioFileFormat::FLAC_FLAC | AudioFileFormat::FLAC_FLAC_24BIT => "flac",
        _ => "bin",
    }
}

/// Higher is better. Derived from the position of the best format using this
/// extension in `FORMAT_PREFERENCE`, so ranking can't drift from the download order.
pub fn get_extension_rank(extension: &str) -> i32 {
    FORMAT_PREFERENCE
        .iter()
        .position(|&f| get_extension_from_format(f) == extension)
        .map(|i| (FORMAT_PREFERENCE.len() - i) as i32)
        .unwrap_or(0)
}

pub fn format_data_rate(format: AudioFileFormat) -> usize {
    let kbps = match format {
        AudioFileFormat::OGG_VORBIS_96 => 12.,
        AudioFileFormat::OGG_VORBIS_160 => 20.,
        AudioFileFormat::OGG_VORBIS_320 => 40.,
        AudioFileFormat::MP3_256 => 32.,
        AudioFileFormat::MP3_320 => 40.,
        AudioFileFormat::MP3_160 => 20.,
        AudioFileFormat::MP3_96 => 12.,
        AudioFileFormat::MP3_160_ENC => 20.,
        AudioFileFormat::AAC_24 => 3.,
        AudioFileFormat::AAC_48 => 6.,
        AudioFileFormat::AAC_160 => 20.,
        AudioFileFormat::AAC_320 => 40.,
        AudioFileFormat::MP4_128 => 16.,
        AudioFileFormat::OTHER5 => 40.,
        AudioFileFormat::FLAC_FLAC => 112., // assume 900 kbit/s on average
        AudioFileFormat::XHE_AAC_12 => 1.5,
        AudioFileFormat::XHE_AAC_16 => 2.,
        AudioFileFormat::XHE_AAC_24 => 3.,
        AudioFileFormat::FLAC_FLAC_24BIT => 3.,
    };
    let data_rate: f32 = kbps * 1024.;
    data_rate.ceil() as usize
}

pub fn format_tag_type(format: AudioFileFormat) -> TagType {
    match get_extension_from_format(format) {
        "ogg" | "flac" => TagType::VorbisComments,
        _ => TagType::Id3v2,
    }
}

pub fn load_config() -> Result<Config, Box<dyn std::error::Error>> {
    load_config_from(CONFIG)
}

pub fn load_config_from(path: &str) -> Result<Config, Box<dyn std::error::Error>> {
    let contents = match fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(e) => return Err(e.into()),
    };
    let config: Config = serde_json::from_str(&contents)?;
    Ok(config)
}

/// Writes the config atomically (temp file + rename) so a crash can't leave a truncated file.
pub fn save_config_to(path: &str, config: &Config) -> Result<(), Box<dyn std::error::Error>> {
    let json = serde_json::to_string_pretty(config)?;
    let tmp = format!("{}.tmp", path);
    fs::write(&tmp, json)?;
    if let Err(e) = fs::rename(&tmp, Path::new(path)) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// Copies the config to `<path>.bak` unless a backup already exists, so the earliest
/// hand-written version is never overwritten. Returns the backup path if one was made.
pub fn backup_config_to(path: &str) -> std::io::Result<Option<String>> {
    let bak = format!("{}.bak", path);
    if !Path::new(path).exists() || Path::new(&bak).exists() {
        return Ok(None);
    }
    fs::copy(path, &bak)?;
    Ok(Some(bak))
}

pub fn backup_config() -> std::io::Result<Option<String>> {
    backup_config_to(CONFIG)
}

pub fn save_config(config: &Config) -> Result<(), Box<dyn std::error::Error>> {
    save_config_to(CONFIG, config)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str, contents: Option<&str>) -> String {
        let path = std::env::temp_dir().join(format!("lsd-test-{}-{}", std::process::id(), name));
        let _ = fs::remove_file(&path);
        if let Some(c) = contents {
            fs::write(&path, c).unwrap();
        }
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn missing_config_gives_defaults() {
        let config = load_config_from(&temp_file("missing.json", None)).unwrap();
        assert_eq!(config.root_folder, "downloads");
        assert_eq!(config.singles_folder, "Singles");
    }

    #[test]
    fn malformed_config_is_an_error() {
        assert!(load_config_from(&temp_file("bad.json", Some("{ nope"))).is_err());
    }

    #[test]
    fn valid_config_loads() {
        let path = temp_file("ok.json", Some(
            r#"{"root_folder":"x","singles_folder":"S","default_genre":"G","artist_genres":{"a":["Rock"]},"exclude":{}}"#,
        ));
        let config = load_config_from(&path).unwrap();
        assert_eq!(config.root_folder, "x");
        assert_eq!(config.artist_genres["a"], vec!["Rock".to_string()]);
    }

    #[test]
    fn extension_rank_follows_preference_order() {
        assert!(get_extension_rank("flac") > get_extension_rank("aac"));
        assert!(get_extension_rank("aac") > get_extension_rank("mp3"));
        assert!(get_extension_rank("mp3") > get_extension_rank("ogg"));
        assert_eq!(get_extension_rank("txt"), 0);
    }

    #[test]
    fn config_round_trips_through_save() {
        let path = temp_file("save.json", None);
        let mut config = Config::default();
        config.artist_genres.insert("b".into(), vec!["Pop".into()]);
        config.artist_genres.insert("a".into(), vec!["Rock".into()]);
        config.artist_names.insert("a".into(), "Artist A".into());
        save_config_to(&path, &config).unwrap();
        let loaded = load_config_from(&path).unwrap();
        assert_eq!(loaded.artist_genres, config.artist_genres);
        assert_eq!(loaded.artist_names["a"], "Artist A");
        assert!(!Path::new(&format!("{}.tmp", path)).exists());
    }

    #[test]
    fn backup_is_made_once_and_never_overwritten() {
        let path = temp_file("bak.json", Some("original"));
        let bak = format!("{}.bak", path);
        let _ = fs::remove_file(&bak);
        assert_eq!(backup_config_to(&path).unwrap().as_deref(), Some(bak.as_str()));
        fs::write(&path, "changed").unwrap();
        assert_eq!(backup_config_to(&path).unwrap(), None);
        assert_eq!(fs::read_to_string(&bak).unwrap(), "original");
        assert_eq!(backup_config_to(&temp_file("nofile.json", None)).unwrap(), None);
        let _ = fs::remove_file(&bak);
    }

    #[test]
    fn old_config_without_web_fields_still_loads() {
        let path = temp_file("oldweb.json", Some(
            r#"{"root_folder":"x","singles_folder":"S","default_genre":"G","artist_genres":{},"exclude":{}}"#,
        ));
        let c = load_config_from(&path).unwrap();
        assert!(c.tracked_artists.is_empty() && c.vdj_database.is_none());
    }

    #[test]
    fn old_config_without_artist_names_still_loads() {
        let path = temp_file("old.json", Some(
            r#"{"root_folder":"x","singles_folder":"S","default_genre":"G","artist_genres":{},"exclude":{}}"#,
        ));
        assert!(load_config_from(&path).unwrap().artist_names.is_empty());
    }
}
