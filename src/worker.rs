//! The single download worker. It owns the `DLContext` (not `Send`-friendly, and downloads must stay
//! sequential), pulls queued jobs and records per-step results for the web panel.
use std::{collections::BTreeSet, path::PathBuf, sync::{Arc, atomic::Ordering}};
use librespot::{core::SpotifyId, metadata::{Album, Artist, Metadata, Track}};
use log::{error, info, warn};
use sanitize_filename::sanitize;
use crate::{
    ctx::{DLContext, Stats},
    download::GetById,
    fs::{FileDB, first_track_id},
    genre::{artist_of_track, generic_artist_folders},
    library::{apply_move, genre_of, name_of},
    metadata::TrackExt,
    state::{Added, IndexedArtist, Job, JobKind, Shared, Status, Step},
    url::download_by_url,
};

pub async fn run(ctx: &mut DLContext, shared: Arc<Shared>) {
    loop {
        drain_pending_moves(&shared);
        if let Some(id) = shared.enqueue_scheduled_if_due() {
            info!("Scheduled tracked update queued as job #{}", id);
        }
        let Some(job) = shared.start_next() else {
            // Sleep until woken by a new job or until the next scheduled update is due.
            let wait = shared.secs_until_due().unwrap_or(3600).clamp(1, 3600);
            tokio::select! {
                _ = shared.notify.notified() => {}
                _ = tokio::time::sleep(std::time::Duration::from_secs(wait)) => {}
            }
            continue;
        };
        info!("Job #{} start: {}", job.id, job.label);
        ctx.sync_config();
        ctx.filedb = FileDB::new(); // files may have been moved or deleted from the explorer since last time
        ctx.stats = Stats::default();
        ctx.added.clear();
        let (status, err) = run_job(ctx, &shared, &job).await;
        merge_unsorted(ctx, &shared);
        shared.finish_job(job.id, status, err);
        info!("Job #{} {:?}", job.id, status);
    }
}

fn drain_pending_moves(shared: &Shared) {
    let moves: Vec<(PathBuf, PathBuf)> = std::mem::take(&mut *shared.pending_moves.lock().unwrap());
    for (src, dst) in moves {
        match apply_move(&src, &dst) {
            Ok(_) => info!("Move {:?} -> {:?}", src, dst),
            Err(e) => error!("Move Fail {:?} -> {:?}: {}", src, dst, e),
        }
    }
}

/// Artists met during a job that have no genre yet become rows in the artist table.
fn merge_unsorted(ctx: &mut DLContext, shared: &Shared) {
    let found = std::mem::take(&mut ctx.unsorted);
    if found.is_empty() {
        return;
    }
    shared.update_index(|index| {
        for (id, name) in found {
            index.entry(id).or_insert_with(|| IndexedArtist { folder: sanitize(&name), name });
        }
    });
}

fn take_step(ctx: &mut DLContext, label: String, key: String, error: Option<String>) -> Step {
    let stats = std::mem::take(&mut ctx.stats);
    Step {
        label,
        key,
        downloaded: stats.downloaded,
        skipped: stats.skipped,
        failed: stats.failed,
        added: std::mem::take(&mut ctx.added),
        missing: Vec::new(),
        note: String::new(),
        error,
    }
}

async fn run_job(ctx: &mut DLContext, shared: &Shared, job: &Job) -> (Status, Option<String>) {
    let mut error = None;
    match &job.kind {
        JobKind::Download { url } => {
            let res = download_by_url(ctx, url).await;
            let err = res.err().map(|e| e.to_string());
            if let Some(e) = &err {
                ctx.stats.failed += 1;
                error!("Download Fail \"{}\": {}", url, e);
            }
            error = err.clone();
            shared.push_step(job.id, take_step(ctx, url.clone(), url.clone(), err));
        }
        JobKind::Tracked { ids, .. } => {
            let total = ids.len();
            for (i, id) in ids.iter().enumerate() {
                if ctx.cancelled() {
                    break;
                }
                let cfg = shared.cfg();
                let index = shared.index.lock().unwrap().clone();
                let label = name_of(&cfg, &index, id).unwrap_or_else(|| id.clone());
                ctx.sync_config();
                ctx.progress(&format!("Artist {}/{}: {}", i + 1, total, label));
                info!("Tracked [{}/{}] {}", i + 1, total, label);
                let res = match SpotifyId::from_base62(id) {
                    Ok(sid) => Artist::download_by_id(ctx, sid).await,
                    Err(e) => Err(e),
                };
                let err = res.err().map(|e| e.to_string());
                if let Some(e) = &err {
                    ctx.stats.failed += 1;
                    error!("Tracked Fail \"{}\": {}", label, e);
                }
                let mut step = take_step(ctx, label, id.clone(), err);
                if step.downloaded == 0 && step.failed == 0 && step.error.is_none() {
                    step.note = "Already up to date".into();
                }
                shared.push_step(job.id, step);
            }
        }
        JobKind::Missing { ids } => {
            let total = ids.len();
            for (i, id) in ids.iter().enumerate() {
                if ctx.cancelled() {
                    break;
                }
                let cfg = shared.cfg();
                let index = shared.index.lock().unwrap().clone();
                let label = name_of(&cfg, &index, id).unwrap_or_else(|| id.clone());
                ctx.sync_config();
                info!("Missing check [{}/{}] {}", i + 1, total, label);
                let step = check_missing(ctx, id, &label, &format!("Artist {}/{}: {}", i + 1, total, label)).await;
                shared.push_step(job.id, step);
            }
        }
        JobKind::Identify => {
            let step = identify(ctx, shared).await;
            shared.push_step(job.id, step);
        }
    }
    let status = if shared.cancel.swap(false, Ordering::SeqCst) {
        Status::Cancelled
    } else if error.is_some() {
        Status::Failed
    } else {
        Status::Done
    };
    (status, error)
}

/// Looks up names for artists the config only knows by id, and works out which artist each
/// folder in the default-genre folder belongs to (moving it if the artist already has a genre).
async fn identify(ctx: &mut DLContext, shared: &Shared) -> Step {
    let mut step = Step { label: "Identify artists".into(), ..Default::default() };
    let cfg = shared.cfg();
    let index = shared.index.lock().unwrap().clone();
    let mut ids: BTreeSet<String> = cfg.artist_genres.keys().chain(cfg.tracked_artists.keys()).cloned().collect();
    ids.retain(|id| name_of(&cfg, &index, id).is_none());
    let (mut named, mut failed, mut folders_found, mut moved) = (0, 0, 0, 0);
    let total = ids.len();
    for (i, id) in ids.into_iter().enumerate() {
        if ctx.cancelled() {
            break;
        }
        ctx.progress(&format!("Looking up names {}/{}", i + 1, total));
        let found = match SpotifyId::from_base62(&id) {
            Ok(sid) => Artist::get_by_id(ctx, sid).await,
            Err(e) => Err(e),
        };
        match found {
            Ok(artist) => {
                let name = artist.name.clone();
                let saved = shared.update_config(|c| {
                    c.artist_names.insert(id.clone(), name.clone());
                    if let Some(t) = c.tracked_artists.get_mut(&id) {
                        *t = name.clone();
                    }
                });
                match saved {
                    Ok(_) => named += 1,
                    Err(e) => {
                        error!("{}", e);
                        failed += 1;
                    }
                }
            }
            Err(e) => {
                warn!("<{}> Artist lookup failed: {}", id, e);
                failed += 1;
            }
        }
    }
    ctx.sync_config();
    let folders = generic_artist_folders(ctx);
    let total = folders.len();
    for (i, folder) in folders.into_iter().enumerate() {
        if ctx.cancelled() {
            break;
        }
        let folder_name = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if shared.index.lock().unwrap().values().any(|a| a.folder == folder_name) {
            continue;
        }
        ctx.progress(&format!("Identifying folders {}/{}: {}", i + 1, total, folder_name));
        let Some(track_id) = first_track_id(&folder) else {
            warn!("No downloaded tracks found in \"{}\"", folder_name);
            failed += 1;
            continue;
        };
        match artist_of_track(ctx, &track_id).await {
            Ok((id, name)) => {
                shared.update_index(|index| {
                    index.insert(id.clone(), IndexedArtist { name, folder: folder_name.clone() });
                });
                folders_found += 1;
                let cfg = shared.cfg();
                if let Some(genre) = genre_of(&cfg, &id).filter(|g| !g.eq_ignore_ascii_case(&cfg.default_genre)) {
                    let dst = PathBuf::from(&cfg.root_folder).join(&genre).join(&folder_name);
                    match apply_move(&folder, &dst) {
                        Ok(_) => moved += 1,
                        Err(e) => error!("Move Fail \"{}\": {}", folder_name, e),
                    }
                }
            }
            Err(e) => {
                warn!("Artist lookup failed for \"{}\": {}", folder_name, e);
                failed += 1;
            }
        }
    }
    step.failed = failed;
    step.note = format!("{} name(s) filled in, {} folder(s) identified, {} moved to their genre, {} failed", named, folders_found, moved, failed);
    step
}

/// Lists the tracks of an artist's releases that aren't on disk, without downloading anything.
async fn check_missing(ctx: &mut DLContext, id: &str, label: &str, progress: &str) -> Step {
    let mut step = Step { label: label.to_string(), key: id.to_string(), ..Default::default() };
    let artist = match SpotifyId::from_base62(id) {
        Ok(sid) => Artist::get_by_id(ctx, sid).await,
        Err(e) => Err(e),
    };
    let artist = match artist {
        Ok(a) => a,
        Err(e) => {
            step.error = Some(e.to_string());
            step.failed = 1;
            return step;
        }
    };
    let releases: Vec<_> = artist.albums.current_releases().into_iter().chain(artist.singles.current_releases()).collect();
    let (mut total, mut have) = (0usize, 0usize);
    for (n, uri) in releases.iter().enumerate() {
        if ctx.cancelled() {
            step.note = "Cancelled before the whole discography was checked".into();
            break;
        }
        ctx.progress(&format!("{} · release {}/{} · {} missing so far", progress, n + 1, releases.len(), step.missing.len()));
        let album = match Album::get_by_uri(ctx, uri).await {
            Ok(a) => a,
            Err(e) => {
                warn!("<{}> Album Fetch Fail ({:?})", uri, e);
                step.failed += 1;
                continue;
            }
        };
        if album.id.to_id().map(|a| ctx.config.exclude.contains_key(&a)).unwrap_or(false) {
            continue;
        }
        for track_uri in album.tracks() {
            let track = match Track::get(&ctx.session, track_uri).await {
                Ok(t) => t,
                Err(e) => {
                    warn!("<{}> Track Fetch Fail ({:?})", track_uri, e);
                    step.failed += 1;
                    continue;
                }
            };
            if track.id.to_id().map(|t| ctx.config.exclude.contains_key(&t)).unwrap_or(false) {
                continue;
            }
            // Tracks Spotify doesn't offer in any format can't be downloaded, so they aren't "missing".
            let Ok(ext) = TrackExt::new(ctx, track.clone()) else { continue };
            total += 1;
            if ext.is_missing(ctx) {
                step.missing.push(Added {
                    artist: track.album.artists.iter().next().map(|a| a.name.clone()).unwrap_or_default(),
                    album: track.album.name.clone(),
                    title: track.name.clone(),
                    path: String::new(),
                    format: ext.file.extension.clone(),
                });
            } else {
                have += 1;
            }
        }
    }
    step.skipped = have;
    if step.note.is_empty() {
        step.note = format!("{} of {} tracks on disk, {} missing", have, total, step.missing.len());
    }
    step
}
