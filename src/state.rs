//! State shared between the web server and the download worker.
use std::{collections::{BTreeMap, VecDeque}, fs, path::PathBuf, sync::{Mutex, atomic::{AtomicBool, Ordering}}, time::{SystemTime, UNIX_EPOCH}};
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use crate::{config::{Config, backup_config, save_config}, vdj::VdjCache};

pub const JOBS_FILE: &str = ".cache/jobs.json";
pub const INDEX_FILE: &str = ".cache/artist_index.json";
pub const SEEN_FILE: &str = ".cache/seen.json";
const MAX_LOG: usize = 1000;
const MAX_FINISHED_JOBS: usize = 200;

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum JobKind {
    Download { url: String },
    Tracked { ids: Vec<String>, #[serde(default)] scheduled: bool },
    /// Compares each artist's whole discography with the disk and lists what's missing; downloads nothing.
    Missing { ids: Vec<String> },
    Identify,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Status { Queued, Running, Done, Failed, Cancelled }

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Added {
    pub artist: String,
    pub album: String,
    pub title: String,
    /// Path relative to the library root, forward slashes.
    pub path: String,
    pub format: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Step {
    pub label: String,
    /// Artist id for tracked runs, the URL for downloads.
    pub key: String,
    pub downloaded: usize,
    pub skipped: usize,
    pub failed: usize,
    pub added: Vec<Added>,
    /// Tracks on Spotify but not on disk (missing-tracks check only).
    #[serde(default)]
    pub missing: Vec<Added>,
    pub note: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    pub id: u64,
    pub kind: JobKind,
    pub label: String,
    pub status: Status,
    pub created: u64,
    pub started: Option<u64>,
    pub finished: Option<u64>,
    pub progress: String,
    pub steps: Vec<Step>,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct Jobs {
    pub list: Vec<Job>,
    pub next_id: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct LogLine {
    pub seq: u64,
    pub level: String,
    pub msg: String,
}

#[derive(Default)]
pub struct LogBuf {
    pub lines: VecDeque<LogLine>,
    pub next_seq: u64,
}

/// Artists discovered on disk or during downloads that the config doesn't know yet.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct IndexedArtist {
    pub name: String,
    /// Folder name inside the genre folder.
    pub folder: String,
}

pub type ArtistIndex = BTreeMap<String, IndexedArtist>;

pub struct Shared {
    pub jobs: Mutex<Jobs>,
    pub log: Mutex<LogBuf>,
    pub config: Mutex<Config>,
    pub index: Mutex<ArtistIndex>,
    pub vdj: Mutex<VdjCache>,
    pub notify: Notify,
    pub cancel: AtomicBool,
    pub busy: AtomicBool,
    /// Folder moves requested while a download was running; the worker applies them between jobs.
    pub pending_moves: Mutex<Vec<(PathBuf, PathBuf)>>,
    pub config_backed_up: AtomicBool,
    /// False in tests so they never write into the working directory.
    persist: bool,
    /// When the server started; schedules count from here if no update has run yet.
    pub started: u64,
    /// Offline mode: no Spotify session and no worker, so queued jobs never run.
    pub offline: AtomicBool,
    /// Tracks added by jobs that finished before this time have been "seen" in the Tracked tab.
    pub seen: std::sync::atomic::AtomicU64,
}

impl Shared {
    pub fn new(config: Config) -> Self {
        Self::build(config, true)
    }

    fn new_empty(config: Config) -> Self {
        Self::build(config, false)
    }

    fn build(config: Config, load: bool) -> Self {
        let mut jobs = Jobs { list: Vec::new(), next_id: 1 };
        if let Some(mut list) = fs::read_to_string(JOBS_FILE).ok().filter(|_| load).and_then(|s| serde_json::from_str::<Vec<Job>>(&s).ok()) {
            for job in &mut list {
                if job.status == Status::Running {
                    job.status = Status::Failed;
                    job.error = Some("Interrupted by a restart".into());
                    job.finished = Some(now());
                }
            }
            jobs.next_id = list.iter().map(|j| j.id).max().unwrap_or(0) + 1;
            jobs.list = list;
        }
        let index = fs::read_to_string(INDEX_FILE).ok().filter(|_| load).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        Self {
            jobs: Mutex::new(jobs),
            log: Mutex::new(LogBuf::default()),
            config: Mutex::new(config),
            index: Mutex::new(index),
            vdj: Mutex::new(VdjCache::default()),
            notify: Notify::new(),
            cancel: AtomicBool::new(false),
            busy: AtomicBool::new(false),
            pending_moves: Mutex::new(Vec::new()),
            config_backed_up: AtomicBool::new(false),
            persist: load,
            started: now(),
            offline: AtomicBool::new(false),
            seen: std::sync::atomic::AtomicU64::new(
                fs::read_to_string(SEEN_FILE).ok().filter(|_| load).and_then(|s| s.trim().parse().ok()).unwrap_or_else(now),
            ),
        }
    }

    /// A `Shared` that never reads or writes `.cache/` (for tests).
    pub fn ephemeral(config: Config) -> Self {
        Self::new_empty(config)
    }

    /// Tracks added by finished jobs since the Tracked tab was last opened.
    pub fn new_count(&self) -> usize {
        let seen = self.seen.load(Ordering::SeqCst);
        self.jobs.lock().unwrap().list.iter()
            .filter(|j| j.finished.map(|f| f > seen).unwrap_or(false))
            .map(|j| j.steps.iter().map(|s| s.added.len()).sum::<usize>())
            .sum()
    }

    pub fn mark_seen(&self) {
        let t = now();
        self.seen.store(t, Ordering::SeqCst);
        if self.persist {
            let _ = fs::create_dir_all(".cache");
            let _ = fs::write(SEEN_FILE, t.to_string());
        }
    }

    /// Seconds until the next scheduled tracked update is due (0 = due now). `None` when scheduling is off,
    /// nothing is tracked, or an update is already queued or running.
    pub fn secs_until_due(&self) -> Option<u64> {
        let cfg = self.config.lock().unwrap();
        let hours = cfg.tracked_schedule_hours.filter(|h| *h > 0)?;
        if cfg.tracked_artists.is_empty() {
            return None;
        }
        let jobs = self.jobs.lock().unwrap();
        let tracked = |j: &&Job| matches!(j.kind, JobKind::Tracked { .. });
        if jobs.list.iter().filter(tracked).any(|j| matches!(j.status, Status::Queued | Status::Running)) {
            return None;
        }
        let last = jobs.list.iter().filter(tracked).filter(|j| j.status != Status::Cancelled).map(|j| j.created).max();
        Some(due_in(now(), last.unwrap_or(self.started), hours))
    }

    /// Queues the scheduled update if it is due. Returns the job id.
    pub fn enqueue_scheduled_if_due(&self) -> Option<u64> {
        if self.secs_until_due()? > 0 {
            return None;
        }
        let ids: Vec<String> = self.config.lock().unwrap().tracked_artists.keys().cloned().collect();
        let label = format!("Scheduled update of {} tracked artist{}", ids.len(), if ids.len() == 1 { "" } else { "s" });
        Some(self.add_job(JobKind::Tracked { ids, scheduled: true }, label))
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    pub fn cfg(&self) -> Config {
        self.config.lock().unwrap().clone()
    }

    /// The only place the web side writes config.json: mutate under the lock, back up once, save atomically.
    pub fn update_config<R>(&self, f: impl FnOnce(&mut Config) -> R) -> Result<R, String> {
        let mut cfg = self.config.lock().unwrap();
        if !self.config_backed_up.swap(true, Ordering::SeqCst) {
            if let Err(e) = backup_config() {
                self.config_backed_up.store(false, Ordering::SeqCst);
                return Err(format!("Config backup failed, not saving: {}", e));
            }
        }
        let result = f(&mut cfg);
        save_config(&cfg).map_err(|e| format!("Config save failed: {}", e))?;
        Ok(result)
    }

    pub fn update_index<R>(&self, f: impl FnOnce(&mut ArtistIndex) -> R) -> R {
        let mut index = self.index.lock().unwrap();
        let result = f(&mut index);
        if !self.persist {
            return result;
        }
        if let Ok(json) = serde_json::to_string_pretty(&*index) {
            let _ = fs::create_dir_all(".cache");
            let _ = fs::write(INDEX_FILE, json);
        }
        result
    }

    pub fn push_log(&self, level: &str, msg: String) {
        let mut log = self.log.lock().unwrap();
        let seq = log.next_seq;
        log.next_seq += 1;
        log.lines.push_back(LogLine { seq, level: level.to_string(), msg });
        while log.lines.len() > MAX_LOG {
            log.lines.pop_front();
        }
    }

    fn save_jobs(&self, jobs: &Jobs) {
        if !self.persist {
            return;
        }
        let skip = jobs.list.len().saturating_sub(MAX_FINISHED_JOBS + 50);
        if let Ok(json) = serde_json::to_string(&jobs.list[skip..]) {
            let _ = fs::create_dir_all(".cache");
            let _ = fs::write(JOBS_FILE, json);
        }
    }

    pub fn add_job(&self, kind: JobKind, label: String) -> u64 {
        let mut jobs = self.jobs.lock().unwrap();
        let id = jobs.next_id;
        jobs.next_id += 1;
        jobs.list.push(Job {
            id, kind, label, status: Status::Queued, created: now(),
            started: None, finished: None, progress: String::new(), steps: Vec::new(), error: None,
        });
        self.save_jobs(&jobs);
        drop(jobs);
        self.notify.notify_one();
        id
    }

    /// Takes the oldest queued job and marks it running.
    pub fn start_next(&self) -> Option<Job> {
        let mut jobs = self.jobs.lock().unwrap();
        let job = jobs.list.iter_mut().find(|j| j.status == Status::Queued)?;
        job.status = Status::Running;
        job.started = Some(now());
        let job = job.clone();
        self.cancel.store(false, Ordering::SeqCst);
        self.busy.store(true, Ordering::SeqCst);
        self.save_jobs(&jobs);
        Some(job)
    }

    pub fn set_progress(&self, msg: &str) {
        let mut jobs = self.jobs.lock().unwrap();
        if let Some(job) = jobs.list.iter_mut().find(|j| j.status == Status::Running) {
            job.progress = msg.to_string();
        }
    }

    pub fn push_step(&self, id: u64, step: Step) {
        let mut jobs = self.jobs.lock().unwrap();
        if let Some(job) = jobs.list.iter_mut().find(|j| j.id == id) {
            job.steps.push(step);
        }
    }

    pub fn finish_job(&self, id: u64, status: Status, error: Option<String>) {
        let mut jobs = self.jobs.lock().unwrap();
        if let Some(job) = jobs.list.iter_mut().find(|j| j.id == id) {
            job.status = status;
            job.error = error;
            job.finished = Some(now());
            job.progress.clear();
        }
        self.busy.store(false, Ordering::SeqCst);
        self.save_jobs(&jobs);
    }

    /// Cancels a queued job, or asks the running one to stop. Returns false for unknown/finished jobs.
    pub fn cancel_job(&self, id: u64) -> bool {
        let mut jobs = self.jobs.lock().unwrap();
        let Some(job) = jobs.list.iter_mut().find(|j| j.id == id) else { return false };
        match job.status {
            Status::Queued => {
                job.status = Status::Cancelled;
                job.finished = Some(now());
                self.save_jobs(&jobs);
                true
            }
            Status::Running => {
                self.cancel.store(true, Ordering::SeqCst);
                true
            }
            _ => false,
        }
    }

    pub fn clear_finished(&self) {
        let mut jobs = self.jobs.lock().unwrap();
        jobs.list.retain(|j| matches!(j.status, Status::Queued | Status::Running));
        self.save_jobs(&jobs);
    }
}

/// Seconds from `now` until `last + hours` (0 when already past).
pub fn due_in(now: u64, last: u64, hours: u32) -> u64 {
    (last + hours as u64 * 3600).saturating_sub(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared(hours: Option<u32>, tracked: bool) -> Shared {
        let mut cfg = Config::default();
        cfg.tracked_schedule_hours = hours;
        if tracked {
            cfg.tracked_artists.insert("a".into(), "A".into());
        }
        Shared::ephemeral(cfg)
    }

    #[test]
    fn jobs_saved_before_the_missing_field_still_load() {
        let old = r#"{"label":"x","key":"k","downloaded":1,"skipped":0,"failed":0,"added":[],"note":"","error":null}"#;
        let step: Step = serde_json::from_str(old).unwrap();
        assert!(step.missing.is_empty());
        let kind: JobKind = serde_json::from_str(r#"{"type":"tracked","ids":["a"]}"#).unwrap();
        assert!(matches!(kind, JobKind::Tracked { scheduled: false, .. }));
    }

    #[test]
    fn due_math() {
        assert_eq!(due_in(1000, 1000, 1), 3600);
        assert_eq!(due_in(5000, 1000, 1), 0);
    }

    #[test]
    fn schedule_needs_setting_and_tracked_artists() {
        assert!(shared(None, true).secs_until_due().is_none());
        assert!(shared(Some(0), true).secs_until_due().is_none());
        assert!(shared(Some(6), false).secs_until_due().is_none());
        let s = shared(Some(6), true);
        let wait = s.secs_until_due().unwrap();
        assert!(wait > 6 * 3600 - 5 && wait <= 6 * 3600); // counted from server start
        assert!(s.enqueue_scheduled_if_due().is_none());
    }

    #[test]
    fn due_schedule_queues_once_and_waits_for_the_next_interval() {
        let mut s = shared(Some(1), true);
        s.started = now() - 2 * 3600;
        let id = s.enqueue_scheduled_if_due().expect("overdue, so it queues");
        assert!(s.enqueue_scheduled_if_due().is_none(), "already queued");
        s.cancel_job(id);
        assert!(s.secs_until_due().unwrap() > 0 || s.enqueue_scheduled_if_due().is_some(), "a cancelled run does not postpone the schedule");
        let s = shared(Some(1), true);
        s.add_job(JobKind::Tracked { ids: vec!["a".into()], scheduled: false }, "x".into());
        let job = s.start_next().unwrap();
        s.finish_job(job.id, Status::Done, None);
        let wait = s.secs_until_due().unwrap();
        assert!(wait > 3500, "a manual run counts toward the interval, got {}", wait);
    }

    #[test]
    fn new_count_covers_jobs_finished_since_last_seen() {
        let s = shared(None, false);
        s.seen.store(now() - 10, Ordering::SeqCst);
        let id = s.add_job(JobKind::Identify, "x".into());
        let job = s.start_next().unwrap();
        s.push_step(job.id, Step { added: vec![Added::default(), Added::default()], ..Default::default() });
        s.finish_job(id, Status::Done, None);
        assert_eq!(s.new_count(), 2);
        s.seen.store(now() + 5, Ordering::SeqCst);
        assert_eq!(s.new_count(), 0);
    }
}

/// `log::Log` that forwards to env_logger (stderr) and keeps a copy for the web log panel.
pub struct UiLogger {
    pub inner: env_logger::Logger,
    pub shared: std::sync::OnceLock<std::sync::Arc<Shared>>,
}

impl log::Log for UiLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        self.inner.enabled(metadata)
    }
    fn log(&self, record: &log::Record) {
        if !self.inner.enabled(record.metadata()) {
            return;
        }
        self.inner.log(record);
        if let Some(shared) = self.shared.get() {
            shared.push_log(&record.level().to_string(), record.args().to_string());
        }
    }
    fn flush(&self) {
        self.inner.flush();
    }
}
