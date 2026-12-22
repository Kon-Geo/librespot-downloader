//! Local web panel: JSON API plus the embedded Bootstrap front end. Binds to 127.0.0.1 only.
use std::{collections::HashMap, path::{Path, PathBuf}, sync::Arc};
use axum::{
    Json, Router,
    extract::{Path as UrlPath, Query, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use crate::{
    files,
    library::{self, name_of},
    state::{JobKind, Shared, Status},
    url::parse_url,
    vdj::VdjIndex,
};

type Res = Result<Json<Value>, (StatusCode, Json<Value>)>;

fn err(code: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (code, Json(json!({ "error": msg.into() })))
}

fn bad(msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    err(StatusCode::BAD_REQUEST, msg)
}

/// Offline mode has no worker, so a queued job would sit there forever.
fn require_online(s: &Shared) -> Result<(), (StatusCode, Json<Value>)> {
    if s.offline.load(std::sync::atomic::Ordering::SeqCst) {
        Err(err(StatusCode::CONFLICT, "The panel is in offline mode, so this can't run. Restart it without --offline: cargo run --release -- serve"))
    } else {
        Ok(())
    }
}

fn busy_err() -> (StatusCode, Json<Value>) {
    err(StatusCode::CONFLICT, "A job is running; file changes are paused until it finishes")
}

pub async fn serve(shared: Arc<Shared>, port: u16) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    println!("Web panel: http://127.0.0.1:{}/", port);
    axum::serve(listener, router(shared)).await
}

pub fn router(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/", get(|| asset("text/html; charset=utf-8", include_str!("../web/index.html").as_bytes())))
        .route("/app.js", get(|| asset("text/javascript; charset=utf-8", include_str!("../web/app.js").as_bytes())))
        .route("/vendor/bootstrap.min.css", get(|| asset("text/css; charset=utf-8", include_bytes!("../web/vendor/bootstrap.min.css"))))
        .route("/vendor/bootstrap.bundle.min.js", get(|| asset("text/javascript; charset=utf-8", include_bytes!("../web/vendor/bootstrap.bundle.min.js"))))
        .route("/api/state", get(api_state))
        .route("/api/log", get(api_log))
        .route("/api/jobs/{id}", get(api_job))
        .route("/api/jobs/{id}/cancel", post(api_cancel))
        .route("/api/jobs/clear", post(api_clear))
        .route("/api/queue/download", post(api_queue_download))
        .route("/api/queue/tracked", post(api_queue_tracked))
        .route("/api/queue/identify", post(api_queue_identify))
        .route("/api/queue/missing", post(api_queue_missing))
        .route("/api/artists", get(api_artists))
        .route("/api/genre", post(api_genre))
        .route("/api/tracked", get(api_tracked).post(api_tracked_set))
        .route("/api/seen", post(api_seen))
        .route("/api/schedule", post(api_schedule))
        .route("/api/fs", get(api_fs))
        .route("/api/fs/mkdir", post(api_mkdir))
        .route("/api/fs/rename", post(api_rename))
        .route("/api/fs/move", post(api_move))
        .route("/api/fs/delete", post(api_delete))
        .route("/api/vdj/repair", get(api_vdj_repair_plan))
        .route("/api/vdj/repair/apply", post(api_vdj_repair_apply))
        .layer(middleware::from_fn(host_guard))
        .with_state(shared)
}

async fn asset(content_type: &'static str, body: &'static [u8]) -> Response {
    ([(header::CONTENT_TYPE, HeaderValue::from_static(content_type)), (header::CACHE_CONTROL, HeaderValue::from_static("no-cache"))], body).into_response()
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host.rsplit_once(':').map(|(a, _)| a).unwrap_or(host), "127.0.0.1" | "localhost" | "[::1]")
}

/// Rejects requests whose Host isn't loopback (DNS rebinding), and state-changing requests whose
/// Origin is another site (CSRF: a web page you visit could otherwise POST to this local API).
async fn host_guard(req: Request, next: Next) -> Response {
    let host_ok = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).map(is_loopback_host).unwrap_or(false);
    let origin_ok = req.method() == axum::http::Method::GET || match req.headers().get(header::ORIGIN) {
        None => true, // non-browser clients (curl) send no Origin
        Some(o) => o.to_str().ok()
            .and_then(|o| o.strip_prefix("http://"))
            .map(is_loopback_host)
            .unwrap_or(false),
    };
    if host_ok && origin_ok { next.run(req).await } else { (StatusCode::FORBIDDEN, "Forbidden").into_response() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request as HttpRequest};
    use tower::ServiceExt;

    fn app() -> Router {
        router(Arc::new(Shared::ephemeral(crate::config::Config::default())))
    }

    async fn status(method: &str, uri: &str, headers: &[(&str, &str)]) -> StatusCode {
        let mut b = HttpRequest::builder().method(method).uri(uri);
        for (k, v) in headers { b = b.header(*k, *v); }
        app().oneshot(b.body(Body::empty()).unwrap()).await.unwrap().status()
    }

    #[tokio::test]
    async fn blocks_foreign_host_and_cross_site_posts() {
        assert_eq!(status("GET", "/api/state", &[("host", "127.0.0.1:8080")]).await, StatusCode::OK);
        assert_eq!(status("GET", "/api/state", &[("host", "evil.example")]).await, StatusCode::FORBIDDEN);
        assert_eq!(status("POST", "/api/jobs/clear", &[("host", "localhost:8080"), ("origin", "https://evil.example")]).await, StatusCode::FORBIDDEN);
        assert_eq!(status("POST", "/api/jobs/clear", &[("host", "localhost:8080"), ("origin", "http://localhost:8080")]).await, StatusCode::OK);
        assert_eq!(status("POST", "/api/jobs/clear", &[("host", "localhost:8080")]).await, StatusCode::OK);
    }

    #[tokio::test]
    async fn file_api_refuses_escapes() {
        let s = status("GET", "/api/fs?path=..%2F..", &[("host", "localhost")]).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }
}

// ---------- status, queue ----------

fn job_summary(j: &crate::state::Job) -> Value {
    let (mut d, mut s, mut f, mut a, mut m) = (0, 0, 0, 0, 0);
    for st in &j.steps {
        m += st.missing.len();
        d += st.downloaded;
        s += st.skipped;
        f += st.failed;
        a += st.added.len();
    }
    json!({
        "id": j.id, "kind": j.kind, "label": j.label, "status": j.status, "created": j.created,
        "started": j.started, "finished": j.finished, "progress": j.progress, "error": j.error,
        "downloaded": d, "skipped": s, "failed": f, "added": a, "missing": m, "steps": j.steps.len(),
    })
}

async fn api_state(State(s): State<Arc<Shared>>) -> Json<Value> {
    let cfg = s.cfg();
    let jobs: Vec<Value> = s.jobs.lock().unwrap().list.iter().rev().take(150).map(job_summary).collect();
    Json(json!({
        "busy": s.is_busy(),
        "jobs": jobs,
        "root": cfg.root_folder,
        "default_genre": cfg.default_genre,
        "tracked": cfg.tracked_artists.len(),
        "pending_moves": s.pending_moves.lock().unwrap().len(),
        "new_count": s.new_count(),
        "offline": s.offline.load(std::sync::atomic::Ordering::SeqCst),
    }))
}

#[derive(Deserialize)]
struct LogQuery { since: Option<u64> }

async fn api_log(State(s): State<Arc<Shared>>, Query(q): Query<LogQuery>) -> Json<Value> {
    let log = s.log.lock().unwrap();
    let lines: Vec<_> = log.lines.iter().filter(|l| q.since.map(|n| l.seq >= n).unwrap_or(true)).cloned().collect();
    Json(json!({ "lines": lines, "next": log.next_seq }))
}

async fn api_job(State(s): State<Arc<Shared>>, UrlPath(id): UrlPath<u64>) -> Res {
    let jobs = s.jobs.lock().unwrap();
    jobs.list.iter().find(|j| j.id == id)
        .map(|j| Json(serde_json::to_value(j).unwrap_or(Value::Null)))
        .ok_or_else(|| err(StatusCode::NOT_FOUND, "No such job"))
}

async fn api_cancel(State(s): State<Arc<Shared>>, UrlPath(id): UrlPath<u64>) -> Res {
    if s.cancel_job(id) { Ok(Json(json!({ "ok": true }))) } else { Err(err(StatusCode::CONFLICT, "Job is not queued or running")) }
}

async fn api_clear(State(s): State<Arc<Shared>>) -> Json<Value> {
    s.clear_finished();
    Json(json!({ "ok": true }))
}

#[derive(Deserialize)]
struct DownloadReq { urls: String }

async fn api_queue_download(State(s): State<Arc<Shared>>, Json(req): Json<DownloadReq>) -> Res {
    require_online(&s)?;
    let (mut queued, mut invalid) = (Vec::new(), Vec::new());
    for url in req.urls.split_whitespace() {
        match parse_url(url) {
            Ok((kind @ ("track" | "album" | "artist" | "playlist"), id)) => {
                let label = format!("{} {}", kind, id.to_base62().unwrap_or_default());
                queued.push(s.add_job(JobKind::Download { url: url.to_string() }, label));
            }
            _ => invalid.push(url.to_string()),
        }
    }
    if queued.is_empty() {
        return Err(bad(if invalid.is_empty() { "Paste at least one Spotify link".to_string() } else { format!("Not a supported Spotify link: {}", invalid.join(", ")) }));
    }
    Ok(Json(json!({ "queued": queued, "invalid": invalid })))
}

#[derive(Deserialize)]
struct TrackedRunReq { ids: Option<Vec<String>> }

async fn api_queue_tracked(State(s): State<Arc<Shared>>, Json(req): Json<TrackedRunReq>) -> Res {
    require_online(&s)?;
    let cfg = s.cfg();
    let ids: Vec<String> = match req.ids {
        Some(ids) => ids.into_iter().filter(|id| cfg.tracked_artists.contains_key(id)).collect(),
        None => cfg.tracked_artists.keys().cloned().collect(),
    };
    if ids.is_empty() {
        return Err(bad("No tracked artists to update"));
    }
    let label = format!("Update {} tracked artist{}", ids.len(), if ids.len() == 1 { "" } else { "s" });
    let id = s.add_job(JobKind::Tracked { ids, scheduled: false }, label);
    Ok(Json(json!({ "queued": [id] })))
}

async fn api_queue_missing(State(s): State<Arc<Shared>>, Json(req): Json<TrackedRunReq>) -> Res {
    require_online(&s)?;
    let cfg = s.cfg();
    let ids: Vec<String> = match req.ids {
        Some(ids) => ids.into_iter().filter(|id| cfg.tracked_artists.contains_key(id)).collect(),
        None => cfg.tracked_artists.keys().cloned().collect(),
    };
    if ids.is_empty() {
        return Err(bad("No tracked artists to check"));
    }
    let label = format!("Check {} tracked artist{} for missing tracks", ids.len(), if ids.len() == 1 { "" } else { "s" });
    let id = s.add_job(JobKind::Missing { ids }, label);
    Ok(Json(json!({ "queued": [id] })))
}

async fn api_queue_identify(State(s): State<Arc<Shared>>) -> Res {
    require_online(&s)?;
    let id = s.add_job(JobKind::Identify, "Identify artists and folders".into());
    Ok(Json(json!({ "queued": [id] })))
}

// ---------- artists, genres, tracking ----------

async fn api_artists(State(s): State<Arc<Shared>>) -> Json<Value> {
    let cfg = s.cfg();
    let index = s.index.lock().unwrap().clone();
    Json(json!({
        "artists": library::list_artists(&cfg, &index),
        "genres": library::known_genres(&cfg),
        "default_genre": cfg.default_genre,
    }))
}

#[derive(Deserialize)]
struct GenreReq { ids: Vec<String>, genre: String }

async fn api_genre(State(s): State<Arc<Shared>>, Json(req): Json<GenreReq>) -> Res {
    if req.ids.is_empty() {
        return Err(bad("No artists selected"));
    }
    let (mut ok, mut errors) = (Vec::new(), Vec::new());
    for id in &req.ids {
        match library::set_artist_genre(&s, id, &req.genre) {
            Ok(m) => ok.push(m),
            Err(e) => errors.push(e),
        }
    }
    if ok.is_empty() {
        return Err(bad(errors.join("; ")));
    }
    Ok(Json(json!({ "messages": ok, "errors": errors })))
}

/// Artist id from a bare id or an open.spotify.com / spotify: artist link.
fn artist_id_from(input: &str) -> Result<String, String> {
    let input = input.trim();
    if input.len() == 22 && input.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Ok(input.to_string());
    }
    match parse_url(input) {
        Ok(("artist", id)) => id.to_base62().map_err(|e| e.to_string()),
        Ok((kind, _)) => Err(format!("\"{}\" is a {} link, not an artist link", input, kind)),
        Err(_) => Err(format!("\"{}\" is not an artist link or id", input)),
    }
}

#[derive(Deserialize)]
struct TrackedReq { #[serde(default)] add: Vec<String>, #[serde(default)] remove: Vec<String> }

async fn api_tracked_set(State(s): State<Arc<Shared>>, Json(req): Json<TrackedReq>) -> Res {
    let mut ids = Vec::new();
    for a in &req.add {
        ids.push(artist_id_from(a).map_err(bad)?);
    }
    let known: HashMap<String, String> = {
        let (cfg, index) = (s.cfg(), s.index.lock().unwrap().clone());
        ids.iter().filter_map(|id| name_of(&cfg, &index, id).map(|n| (id.clone(), n))).collect()
    };
    s.update_config(|c| {
        for id in &ids {
            c.tracked_artists.insert(id.clone(), known.get(id).cloned().unwrap_or_default());
        }
        for id in &req.remove {
            c.tracked_artists.remove(id);
        }
    }).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "ok": true, "added": ids })))
}

async fn api_tracked(State(s): State<Arc<Shared>>) -> Json<Value> {
    let cfg = s.cfg();
    let index = s.index.lock().unwrap().clone();
    let jobs = s.jobs.lock().unwrap();
    let rows: Vec<Value> = cfg.tracked_artists.keys().map(|id| {
        let mut last: Option<(u64, usize, bool)> = None; // (finished, added, had_error)
        let mut total = 0;
        for j in jobs.list.iter().filter(|j| matches!(j.kind, JobKind::Tracked { .. }) && j.finished.is_some()) {
            for st in j.steps.iter().filter(|st| &st.key == id) {
                total += st.added.len();
                last = Some((j.finished.unwrap_or(0), st.added.len(), st.error.is_some()));
            }
        }
        let genre = library::genre_of(&cfg, id).unwrap_or_else(|| cfg.default_genre.clone());
        json!({
            "id": id, "name": name_of(&cfg, &index, id), "genre": genre,
            "last_run": last.map(|l| l.0), "last_added": last.map(|l| l.1), "last_error": last.map(|l| l.2), "total_added": total,
        })
    }).collect();
    let last_job = jobs.list.iter().rev().find(|j| matches!(j.kind, JobKind::Tracked { .. }) && j.status != Status::Queued).map(|j| j.id);
    drop(jobs);
    let next_run = s.secs_until_due().map(|w| crate::state::now() + w);
    Json(json!({ "tracked": rows, "last_job": last_job, "schedule_hours": cfg.tracked_schedule_hours, "next_run": next_run }))
}

async fn api_seen(State(s): State<Arc<Shared>>) -> Json<Value> {
    s.mark_seen();
    Json(json!({ "ok": true }))
}

#[derive(Deserialize)]
struct ScheduleReq { hours: Option<u32> }

async fn api_schedule(State(s): State<Arc<Shared>>, Json(req): Json<ScheduleReq>) -> Res {
    let hours = req.hours.filter(|h| *h > 0);
    if hours.map(|h| h > 24 * 90).unwrap_or(false) {
        return Err(bad("Schedule must be 90 days or less"));
    }
    s.update_config(|c| c.tracked_schedule_hours = hours).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    s.notify.notify_one(); // let the worker recompute when it next wakes
    Ok(Json(json!({ "ok": true, "hours": hours })))
}

// ---------- explorer ----------

fn root_of(s: &Shared) -> PathBuf {
    PathBuf::from(s.cfg().root_folder)
}

/// Absolute path in VirtualDJ's style (backslashes on Windows) for a library-relative path.
fn abs_string(root: &Path, rel: &str) -> String {
    let mut p = root.to_path_buf();
    for part in files::clean_components(rel).unwrap_or_default() {
        p.push(part);
    }
    std::path::absolute(&p).unwrap_or(p).to_string_lossy().replace('/', "\\")
}

fn vdj_for(s: &Shared) -> (Option<Arc<VdjIndex>>, Option<String>, Option<String>) {
    let configured = s.cfg().vdj_database;
    let mut cache = s.vdj.lock().unwrap();
    let index = cache.get(configured.as_deref());
    (index, cache.error.clone(), cache.path.as_ref().map(|p| p.to_string_lossy().into_owned()))
}

#[derive(Deserialize)]
struct PathQuery { path: Option<String> }

async fn api_fs(State(s): State<Arc<Shared>>, Query(q): Query<PathQuery>) -> Res {
    let rel = q.path.unwrap_or_default();
    let cfg = s.cfg();
    let root = PathBuf::from(&cfg.root_folder);
    let s2 = s.clone();
    let rel2 = rel.clone();
    let (entries, parts, vdj, artists) = tokio::task::spawn_blocking(move || {
        let entries = files::list_dir(&root, &rel2)?;
        let parts = files::clean_components(&rel2)?;
        let vdj = vdj_for(&s2);
        let artists = if parts.len() == 1 {
            let index = s2.index.lock().unwrap().clone();
            library::list_artists(&s2.cfg(), &index)
        } else { Vec::new() };
        Ok::<_, String>((entries, parts, vdj, artists))
    }).await.map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?.map_err(bad)?;
    let (index, vdj_error, vdj_path) = vdj;
    let out: Vec<Value> = entries.iter().map(|e| {
        let abs = abs_string(Path::new(&cfg.root_folder), &e.rel);
        let mut v = serde_json::to_value(e).unwrap_or(Value::Null);
        if let Some(index) = &index {
            if e.is_dir {
                v["vdj_count"] = json!(index.count_under(&abs));
            } else if let Some(song) = index.get(&abs) {
                v["vdj"] = json!({
                    "bpm": song.bpm, "key": song.key, "length": song.length, "bitrate": song.bitrate,
                    "cues": song.cues, "play_count": song.play_count, "analysed": song.analysed, "comment": song.comment,
                });
            }
        }
        if e.is_dir && parts.len() == 1 {
            let wanted = format!("{}/{}", parts[0], e.name);
            if let Some(a) = artists.iter().find(|a| a.folder.as_deref().map(|f| f.eq_ignore_ascii_case(&wanted)).unwrap_or(false)) {
                v["artist"] = json!({ "id": a.id, "name": a.name, "tracked": a.tracked, "genre": a.genre });
            }
        }
        v
    }).collect();
    Ok(Json(json!({
        "path": files::rel_string(&parts), "parts": parts, "entries": out,
        "vdj": { "available": index.is_some(), "songs": index.as_ref().map(|i| i.songs.len()), "error": vdj_error, "path": vdj_path },
    })))
}

/// How many VirtualDJ entries sit at or under `rel`; moving or deleting them leaves those entries pointing nowhere.
fn vdj_affected(s: &Shared, rel: &str) -> usize {
    let (Some(index), _, _) = vdj_for(s) else { return 0 };
    let abs = abs_string(&root_of(s), rel);
    index.count_under(&abs) + usize::from(index.get(&abs).is_some())
}

#[derive(Deserialize)]
struct MkdirReq { parent: String, name: String }

async fn api_mkdir(State(s): State<Arc<Shared>>, Json(req): Json<MkdirReq>) -> Res {
    let name = files::mkdir(&root_of(&s), &req.parent, &req.name).map_err(bad)?;
    Ok(Json(json!({ "ok": true, "name": name })))
}

#[derive(Deserialize)]
struct RenameReq { path: String, name: String }

async fn api_rename(State(s): State<Arc<Shared>>, Json(req): Json<RenameReq>) -> Res {
    if s.is_busy() { return Err(busy_err()); }
    let affected = vdj_affected(&s, &req.path);
    files::rename(&root_of(&s), &req.path, &req.name).map_err(bad)?;
    Ok(Json(json!({ "ok": true, "vdj_affected": affected })))
}

#[derive(Deserialize)]
struct MoveReq { paths: Vec<String>, to: String }

async fn api_move(State(s): State<Arc<Shared>>, Json(req): Json<MoveReq>) -> Res {
    if s.is_busy() { return Err(busy_err()); }
    let root = root_of(&s);
    let (mut moved, mut errors, mut left, mut affected) = (0, Vec::new(), Vec::new(), 0);
    for p in &req.paths {
        affected += vdj_affected(&s, p);
        match files::move_into(&root, p, &req.to) {
            Ok(l) => { moved += 1; left.extend(l); }
            Err(e) => errors.push(format!("{}: {}", p, e)),
        }
    }
    if moved == 0 {
        return Err(bad(errors.join("; ")));
    }
    Ok(Json(json!({ "ok": true, "moved": moved, "errors": errors, "left_behind": left, "vdj_affected": affected })))
}

#[derive(Deserialize)]
struct DeleteReq { paths: Vec<String> }

async fn api_delete(State(s): State<Arc<Shared>>, Json(req): Json<DeleteReq>) -> Res {
    if s.is_busy() { return Err(busy_err()); }
    let root = root_of(&s);
    let (mut deleted, mut errors, mut affected) = (0, Vec::new(), 0);
    for p in &req.paths {
        affected += vdj_affected(&s, p);
        match files::delete(&root, p) {
            Ok(()) => deleted += 1,
            Err(e) => errors.push(format!("{}: {}", p, e)),
        }
    }
    if deleted == 0 {
        return Err(bad(errors.join("; ")));
    }
    Ok(Json(json!({ "ok": true, "deleted": deleted, "errors": errors, "vdj_affected": affected })))
}

fn scan_disk(root: &Path) -> Vec<PathBuf> {
    let (mut files, mut stack) = (Vec::new(), vec![root.to_path_buf()]);
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() { stack.push(p); } else { files.push(p); }
        }
    }
    files
}

/// Which VirtualDJ entries under the library point at a missing file, and where each one went.
fn compute_plan(s: &Shared) -> Result<(crate::vdj::Plan, PathBuf), (StatusCode, Json<Value>)> {
    let root = root_of(s);
    let (index, error, path) = vdj_for(s);
    let (Some(index), Some(db)) = (index, path) else {
        return Err(bad(error.unwrap_or_else(|| "VirtualDJ database not found".into())));
    };
    let disk = scan_disk(&root);
    Ok((crate::vdj::plan(&index, &abs_string(&root, ""), &disk, |p| Path::new(p).exists()), PathBuf::from(db)))
}

async fn api_vdj_repair_plan(State(s): State<Arc<Shared>>) -> Res {
    let (plan, db) = tokio::task::spawn_blocking(move || compute_plan(&s))
        .await.map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    let (repairs, skipped) = (plan.repairs.len(), plan.skipped.len());
    Ok(Json(json!({
        "database": db.to_string_lossy(), "total_under_root": plan.total_under_root,
        "repair_count": repairs, "skipped_count": skipped,
        "repairs": plan.repairs.into_iter().take(1000).collect::<Vec<_>>(),
        "skipped": plan.skipped.into_iter().take(1000).collect::<Vec<_>>(),
        "vdj_running": crate::vdj::is_running(),
    })))
}

#[derive(Deserialize)]
struct ApplyReq { confirm: bool }

/// Rewrites the VirtualDJ database. The plan is recomputed here rather than trusted from the page.
async fn api_vdj_repair_apply(State(s): State<Arc<Shared>>, Json(req): Json<ApplyReq>) -> Res {
    if !req.confirm {
        return Err(bad("Confirmation required"));
    }
    match crate::vdj::is_running() {
        Some(false) => {}
        Some(true) => return Err(err(StatusCode::CONFLICT, "VirtualDJ is running. Close it first: it rewrites database.xml when it exits and would undo (or clash with) this repair.")),
        None => return Err(err(StatusCode::CONFLICT, "Couldn't tell whether VirtualDJ is running, so nothing was changed. Close VirtualDJ and try again.")),
    }
    let s2 = s.clone();
    let (applied, backup) = tokio::task::spawn_blocking(move || {
        let (plan, db) = compute_plan(&s2)?;
        if plan.repairs.is_empty() {
            return Err(bad("Nothing to repair"));
        }
        let backup = crate::vdj::apply_repairs(&db, &plan.repairs).map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        Ok((plan.repairs.len(), backup))
    }).await.map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))??;
    log::info!("VirtualDJ database repaired: {} path(s); backup at {}", applied, backup.display());
    Ok(Json(json!({ "ok": true, "repaired": applied, "backup": backup.to_string_lossy() })))
}
