use librespot::core::Session;
use std::{collections::BTreeMap, sync::{Arc, atomic::Ordering}};
use log::warn;
use crate::{config::{CONFIG, Config, load_config}, cover::CoverCache, fs::FileDB, state::{Added, Shared}};

#[derive(Debug, Default)]
pub struct Stats {
    pub downloaded: usize,
    pub skipped: usize,
    pub failed: usize,
}

pub struct DLContext {
    pub stats: Stats,
    pub config: Config,
    pub session: Session,
    pub cover_cache: CoverCache,
    pub filedb: FileDB,
    /// Artists seen this session that have no configured genre (id -> name).
    pub unsorted: BTreeMap<String, String>,
    /// Set in web mode; `None` for the stdin CLI.
    pub shared: Option<Arc<Shared>>,
    /// Tracks saved since the worker last took them.
    pub added: Vec<Added>,
}

impl DLContext {
    pub fn new(session: Session) -> Self {
        let config = load_config().unwrap_or_else(|e| {
            warn!("Config Fail \"{}\": {} (using defaults)", CONFIG, e);
            Config::default()
        });
        Self {
            stats: Stats::default(),
            config,
            session,
            cover_cache: CoverCache::new(),
            filedb: FileDB::new(),
            unsorted: BTreeMap::new(),
            shared: None,
            added: Vec::new(),
        }
    }

    /// Web mode: config.json is owned by the web side, so pick up its latest version.
    pub fn sync_config(&mut self) {
        if let Some(shared) = &self.shared {
            self.config = shared.cfg();
        }
    }

    pub fn cancelled(&self) -> bool {
        self.shared.as_ref().map(|s| s.cancel.load(Ordering::SeqCst)).unwrap_or(false)
    }

    pub fn progress(&self, msg: &str) {
        if let Some(shared) = &self.shared {
            let st = &self.stats;
            shared.set_progress(&format!("{} · this step: {} new, {} skipped, {} failed", msg, st.downloaded, st.skipped, st.failed));
        }
    }
}
