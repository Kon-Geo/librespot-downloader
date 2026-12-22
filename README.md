# librespot-downloader

Downloads Spotify tracks, albums, artists and playlists with [librespot](https://github.com/librespot-org/librespot)
(requires a Premium account), tags them and files them as `root/<genre>/<artist>/<album>/`.

## Usage

    cargo run --release

On first run a browser window opens for OAuth login; credentials are cached in `.cache/`.
Then paste Spotify URLs (several per line is fine) or `q` to quit. Accepted forms:
`https://open.spotify.com/{track,album,artist,playlist}/ID`, `intl-xx/` and `user/<name>/` variants,
and `spotify:track:ID` URIs.

## Behaviour

- Best available format is chosen (FLAC > AAC 320 > MP3 > Vorbis ...).
- Files are named `Artist - Title (<id>).ext`. Existing files are detected by that name, so re-running skips them.
- A track found both in an album and as a single keeps the album copy; a better format replaces a worse one.
- Downloads are written to `.part` files and renamed when finished.

## Config

Copy `config.example.json` to `config.json` (git-ignored). A missing file means defaults; a malformed one logs a warning.

- `artist_genres`: artist id -> genres; first entry is the folder name (genre is not written into file tags). You normally don't edit this by hand (see below).
- `artist_names`: optional artist id -> name, filled in automatically so the file stays readable.
- `exclude`: album/track ids to skip.

## Assigning genres

After each batch, any artist without a genre is offered a menu (genres already in use, or type a new one, Enter to skip).
The answer is saved to `config.json` and the artist's existing folder is moved under the new genre.

- `genre <artist url> <Genre>`: set a genre directly (also re-files that artist's folder).
- `genres`: be prompted again for artists you skipped.

## Sorting an existing library

`sort` goes through the artist folders under `<root>/<default_genre>` (normally `Generic`), finds each artist from a
downloaded track's id, and shows the genre menu. Answers are saved to `config.json` straight away and the folder is moved.

- `sort --dry-run`: only reports what would happen; nothing is asked, written or moved.
- Before the first write, `config.json` is copied to `config.json.bak` (an existing `.bak` is never overwritten).
- `q` at the menu stops; Enter skips an artist. Folders without recognisable files are listed as skipped.

## Web panel

    cargo run --release -- serve [--port 8080]

Opens a panel at `http://127.0.0.1:8080/` (loopback only; foreign Host/Origin headers are refused). The plain
`cargo run` stdin prompt still works. `serve --offline` skips the Spotify login and downloads (browse/manage files only).

- **Queue**: paste Spotify links; one job per link, processed one at a time. Stop the running job, cancel queued ones, open a finished job to see which tracks it added. Jobs persist in `.cache/jobs.json`.
- **Library**: file explorer over `root_folder` with BPM, key, length, bitrate, cue count and analysed/not-in-VDJ status from VirtualDJ. Create folders, rename, move (folder picker) and delete (to the Recycle Bin). Changes are refused while a job runs.
- **Artists & genres**: all known artists, filter by genre/unsorted, bulk-assign a genre (the folder is re-filed; while a job runs the move waits until it finishes). *Identify artists* fills in names for ids and matches folders in the default genre to artists.
- **Tracked**: *Auto-update* (6 h to weekly, only while the server runs) and a "new" badge for tracks added since you last opened the tab. Star artists (here, in Artists or in the Library) or paste an artist link. *Download all tracked* / *selected* updates just those artists and reports new tracks per artist and album, kept per run. *Check for missing* compares each artist's whole Spotify discography with your disk and lists what's missing (with a *Download this artist* button) without downloading anything.
- **VirtualDJ**: *Check VirtualDJ paths* previews entries whose file moved and can re-point them (match by the track id in the file name, else an identical file name; ambiguous ones are skipped). Applying needs VirtualDJ closed, asks for confirmation, saves `database.xml.lsd-backup-<time>` first and verifies the result. Otherwise `database.xml` is found under `Documents\VirtualDJ` (or set `vdj_database` in `config.json`) and is **only read**. Moving/deleting files does not update it, so cues/beatgrids stay on the old path; the tab lists entries whose file is gone and where a same-named file now is.

### UI check

`tests/ui/check.mjs` drives the panel in headless Chrome/Edge (via `puppeteer-core`) against a throwaway library and VirtualDJ sample, with the server in `--offline` mode:

    cargo build && cd tests/ui && npm install && node check.mjs [path-to-chrome]

It writes screenshots to a temp folder and never touches your library or config.
