//! Library scanner: walks local and UNC folders, reads tags with lofty, and
//! writes incremental changes (new/modified/removed files) to SQLite.

use crate::art::{self, ArtCache};
use crate::db::{Db, TrackRecord};
use lofty::config::ParseOptions;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::PictureType;
use lofty::prelude::Accessor;
use lofty::probe::Probe;
use lofty::tag::ItemKey;
use rayon::prelude::*;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager};

pub const AUDIO_EXT: &[&str] = &[
    "mp3", "flac", "m4a", "aac", "ogg", "oga", "opus", "wav", "aif", "aiff", "mka",
];
pub const VIDEO_EXT: &[&str] = &["mp4", "m4v", "mkv", "webm", "mov"];

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScanStatus {
    pub running: bool,
    pub done: usize,
    pub total: usize,
    pub phase: String,
    pub warning: Option<String>,
}

#[derive(Default, PartialEq)]
enum ScanWorker {
    #[default]
    Idle,
    Running,
    RescanRequested,
}

pub struct Library {
    pub db: Arc<Db>,
    pub art: Arc<ArtCache>,
    worker: Mutex<ScanWorker>,
    status: Mutex<ScanStatus>,
}

impl Library {
    /// Every minute, whether each music folder can be reached: when the NAS
    /// drops out, songs that are also elsewhere (Plex, say) switch to that
    /// copy, and back again when it returns.
    pub fn watch_folders(self: &Arc<Self>, app: AppHandle) {
        let lib = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("folder-watch".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(60));
                    let Some(lib) = lib.upgrade() else { return };
                    if *lib.worker.lock().unwrap() != ScanWorker::Idle {
                        continue; // the scan checks for itself
                    }
                    let Ok(sources) = lib.db.sources() else {
                        continue;
                    };
                    let mut changed = false;
                    for s in sources.iter().filter(|s| !crate::plex::is_plex(&s.path)) {
                        let ok = Path::new(&s.path).is_dir();
                        changed |= lib.db.set_source_offline(s.id, !ok).unwrap_or(false);
                    }
                    if changed && lib.db.mark_duplicates().is_ok() {
                        let _ = app.emit("library://changed", ());
                    }
                }
            })
            .ok();
    }

    pub fn new(db: Arc<Db>, art: Arc<ArtCache>) -> Self {
        Self {
            db,
            art,
            worker: Mutex::default(),
            status: Mutex::default(),
        }
    }

    pub fn status(&self) -> ScanStatus {
        self.status.lock().unwrap().clone()
    }

    fn set_status(&self, app: &AppHandle, s: ScanStatus) {
        *self.status.lock().unwrap() = s.clone();
        let _ = app.emit("library://scan", s);
    }

    /// Start a background scan of every source. If one is already running,
    /// it will run once more when it finishes.
    pub fn scan(self: &Arc<Self>, app: AppHandle) {
        {
            let mut worker = self.worker.lock().unwrap();
            if *worker != ScanWorker::Idle {
                *worker = ScanWorker::RescanRequested;
                return;
            }
            *worker = ScanWorker::Running;
        }
        let me = self.clone();
        let hold = |app: &AppHandle, on: bool| {
            if let Some(p) = app.try_state::<Arc<crate::player::Player>>() {
                p.set_scanning(on);
            }
        };
        std::thread::spawn(move || {
            hold(&app, true);
            loop {
                let mut warnings = Vec::new();
                if let Err(e) = me.scan_all(&app, &mut warnings) {
                    warnings.push(format!("Scan stopped early. {e}"));
                    log::error!("scan failed: {e:#}");
                }
                // Final status and playback must be settled before a new
                // worker can start. Never lose a rescan at the handoff.
                let mut worker = me.worker.lock().unwrap();
                if *worker == ScanWorker::RescanRequested {
                    *worker = ScanWorker::Running;
                    continue;
                }
                {
                    me.set_status(
                        &app,
                        ScanStatus {
                            warning: (!warnings.is_empty()).then(|| warnings.join(" ")),
                            ..Default::default()
                        },
                    );
                    let _ = app.emit("library://changed", ());
                    let _ = app.emit("library://scan-done", ());
                    hold(&app, false);
                    *worker = ScanWorker::Idle;
                    break;
                }
            }
        });
    }

    /// A Plex music library: read it from the server, store what changed.
    fn scan_plex(
        &self,
        app: &AppHandle,
        src_id: i64,
        path: &str,
        warnings: &mut Vec<String>,
    ) -> anyhow::Result<()> {
        let plex = crate::plex::get().ok_or_else(|| anyhow::anyhow!("Plex isn't set up"))?;
        let label = plex.label(path).unwrap_or_else(|| "Plex".into());
        let status = |done, total| {
            self.set_status(
                app,
                ScanStatus {
                    running: true,
                    done,
                    total,
                    phase: format!("Reading {label}"),
                    warning: None,
                },
            )
        };
        status(0, 0);
        let index = self.db.track_index(src_id)?;
        // Server off or signed out: keep the songs we have (shown as offline).
        let (recs, seen) = match plex.read_library(path, &index, &self.art, status) {
            Ok(x) => x,
            Err(e) => {
                warnings.push(format!("{label} is unavailable. Its library was kept."));
                log::warn!("Plex library {path}: {e:#}");
                if self.db.set_source_offline(src_id, true)? {
                    self.db.mark_duplicates()?;
                    let _ = app.emit("library://changed", ());
                }
                return Ok(());
            }
        };
        self.db.set_source_offline(src_id, false)?;
        let seen: std::collections::HashSet<String> = seen.into_iter().collect();
        let removed = removals(&index, &seen, true);
        self.db.write_batch(src_id, &[], &removed)?;
        for chunk in recs.chunks(500) {
            self.db.write_batch(src_id, chunk, &[])?;
        }
        Ok(())
    }

    fn scan_all(&self, app: &AppHandle, warnings: &mut Vec<String>) -> anyhow::Result<()> {
        for src in self.db.sources()? {
            if crate::plex::is_plex(&src.path) {
                self.scan_plex(app, src.id, &src.path, warnings)?;
                continue;
            }
            self.set_status(
                app,
                ScanStatus {
                    running: true,
                    phase: format!("Looking for music in {}", src.path),
                    ..Default::default()
                },
            );
            let (files, complete) = walk(Path::new(&src.path));
            let index = self.db.track_index(src.id)?;
            let mut seen = std::collections::HashSet::new();
            let mut todo = Vec::new();
            let mut cue_audio = std::collections::HashSet::new();
            let mut cue_recs = Vec::new();
            let mut media_files = Vec::new();
            let cue_covers: Mutex<HashMap<PathBuf, Option<PathBuf>>> = Mutex::default();
            for f in files {
                if f.0
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("cue"))
                {
                    if let Some((audio, recs)) = expand_cue(&f.0, f.1, f.2, &self.art, &cue_covers)
                    {
                        cue_audio.insert(audio.to_lowercase());
                        cue_recs.extend(recs);
                    }
                } else {
                    media_files.push(f);
                }
            }
            for r in &cue_recs {
                seen.insert(r.path.clone());
            }
            for (p, mtime, size) in media_files {
                let key = p.to_string_lossy().to_string();
                if cue_audio.contains(&key.to_lowercase()) {
                    // A valid cue replaces the single long file in the library.
                    continue;
                }
                match index.get(&key) {
                    Some((_, m, s)) if *m == mtime && *s == size => {}
                    _ => todo.push((p, mtime, size)),
                }
                seen.insert(key);
            }
            // A missing root (NAS offline) must not wipe the library.
            let root_ok = Path::new(&src.path).is_dir();
            self.db.set_source_offline(src.id, !root_ok)?;
            // An accessible root says nothing about a failed subtree. Defer
            // deletions for this entire source until the next complete walk.
            if !complete || !root_ok {
                warnings.push(format!(
                    "Could not scan all of {}. Existing tracks were kept.",
                    src.path
                ));
            }
            let removed = removals(&index, &seen, root_ok && complete);

            let total = todo.len();
            let done = AtomicUsize::new(0);
            let covers: Mutex<HashMap<PathBuf, Option<PathBuf>>> = Mutex::default();
            self.db.write_batch(src.id, &[], &removed)?;
            for chunk in todo.chunks(64) {
                let recs: Vec<TrackRecord> = chunk
                    .par_iter()
                    .filter_map(|(p, m, s)| {
                        let r = read_track(p, *m, *s, &self.art, &covers);
                        done.fetch_add(1, Ordering::Relaxed);
                        r
                    })
                    .collect();
                self.db.write_batch(src.id, &recs, &[])?;
                self.set_status(
                    app,
                    ScanStatus {
                        running: true,
                        done: done.load(Ordering::Relaxed),
                        total,
                        phase: format!("Reading tags in {}", src.path),
                        warning: None,
                    },
                );
            }
            let cue_writes: Vec<TrackRecord> = cue_recs
                .into_iter()
                .filter(|r| {
                    index
                        .get(&r.path)
                        .is_none_or(|(_, m, s)| *m != r.mtime || *s != r.size)
                })
                .collect();
            for chunk in cue_writes.chunks(500) {
                self.db.write_batch(src.id, chunk, &[])?;
            }
        }
        self.db.normalise_genres(normalise_genre)?;
        self.db.prune_albums()?;
        Ok(())
    }
}

fn removals(
    index: &HashMap<String, (i64, i64, i64)>,
    seen: &std::collections::HashSet<String>,
    complete: bool,
) -> Vec<i64> {
    if !complete {
        return Vec::new();
    }
    index
        .iter()
        .filter(|(k, _)| !seen.contains(*k))
        .map(|(_, v)| v.0)
        .collect()
}

fn walk(root: &Path) -> (Vec<(PathBuf, i64, i64)>, bool) {
    let complete = std::cell::Cell::new(true);
    let failed = |e: walkdir::Error| {
        complete.set(false);
        log::warn!("incomplete scan root={root:?} error={e}");
    };
    let files = walkdir::WalkDir::new(root)
        .follow_links(true)
        .into_iter()
        .filter_map(|e| e.map_err(failed).ok())
        .filter(|e| e.file_type().is_file())
        .filter(|e| {
            let n = e.file_name().to_string_lossy();
            !n.starts_with("._") // macOS resource forks on shares
        })
        .filter_map(|e| {
            let ext = e.path().extension()?.to_str()?.to_lowercase();
            if ext != "cue"
                && !AUDIO_EXT.contains(&ext.as_str())
                && !VIDEO_EXT.contains(&ext.as_str())
            {
                return None;
            }
            let md = e.metadata().map_err(failed).ok()?;
            let mtime = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            Some((e.into_path(), mtime, md.len() as i64))
        })
        .collect();
    (files, complete.get())
}

/// A file's modified time (seconds) and size, as the scan records them.
pub fn file_stamp(path: &Path) -> Option<(i64, i64)> {
    let md = std::fs::metadata(path).ok()?;
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Some((mtime, md.len() as i64))
}

fn clean_path(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            _ => out.push(c.as_os_str()),
        }
    }
    out
}

/// Expand a single-file cue sheet into virtual tracks. The underlying long
/// file supplies tags and artwork; the cue supplies track titles, artists,
/// numbers and exact time ranges.
fn expand_cue(
    cue_path: &Path,
    cue_mtime: i64,
    cue_size: i64,
    art: &ArtCache,
    covers: &Mutex<HashMap<PathBuf, Option<PathBuf>>>,
) -> Option<(String, Vec<TrackRecord>)> {
    // First parse with a huge length just to discover the FILE entry, then
    // probe that audio file and parse again with its real duration.
    let probe = crate::cue::read_sheet(cue_path, u64::MAX / 4)?;
    let audio = clean_path(&crate::cue::resolve_file(cue_path, &probe.file));
    let ext = audio.extension()?.to_str()?.to_lowercase();
    if !AUDIO_EXT.contains(&ext.as_str()) || !audio.is_file() {
        return None;
    }
    let md = std::fs::metadata(&audio).ok()?;
    let audio_mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let base = read_track(&audio, audio_mtime, md.len() as i64, art, covers)?;
    if base.duration_ms <= 0 {
        return None;
    }
    let sheet = crate::cue::read_sheet(cue_path, base.duration_ms as u64)?;
    let album = sheet.title.clone().unwrap_or_else(|| base.album.clone());
    let album_artist = sheet
        .performer
        .clone()
        .unwrap_or_else(|| base.album_artist.clone());
    let mut out = Vec::new();
    for t in &sheet.tracks {
        let mut r = base.clone();
        r.path = crate::cue::virtual_path(&audio, t.number, t.start_ms, t.end_ms);
        r.mtime = cue_mtime.max(audio_mtime);
        r.size = cue_size.saturating_add(md.len() as i64);
        r.title = t
            .title
            .clone()
            .unwrap_or_else(|| format!("Track {:02}", t.number));
        r.artist = t
            .performer
            .clone()
            .or_else(|| sheet.performer.clone())
            .unwrap_or_else(|| base.artist.clone());
        r.album = album.clone();
        r.album_artist = album_artist.clone();
        if let Some(g) = &sheet.genre {
            r.genre = normalise_genre(g);
        }
        r.year = sheet.year.or(base.year);
        r.track_no = Some(i64::from(t.number));
        r.disc_no = None;
        r.duration_ms = (t.end_ms - t.start_ms) as i64;
        r.has_lyrics = false;
        r.is_video = false;
        out.push(r);
    }
    Some((audio.to_string_lossy().to_string(), out))
}

fn clean(s: Option<std::borrow::Cow<'_, str>>) -> Option<String> {
    s.map(|x| x.trim().trim_matches('\0').to_string())
        .filter(|x| !x.is_empty())
}

fn read_track(
    path: &Path,
    mtime: i64,
    size: i64,
    art: &ArtCache,
    covers: &Mutex<HashMap<PathBuf, Option<PathBuf>>>,
) -> Option<TrackRecord> {
    let ext = path.extension()?.to_str()?.to_lowercase();
    let is_video = VIDEO_EXT.contains(&ext.as_str());
    let stem = path.file_stem()?.to_string_lossy().to_string();
    let folder = path
        .parent()
        .and_then(|p| p.file_name())
        .map(|s| s.to_string_lossy().to_string());

    let tagged = Probe::open(path).ok().and_then(|p| {
        p.options(ParseOptions::new().read_cover_art(true))
            .read()
            .ok()
    });

    let (mut title, mut artist, mut album_artist, mut album, mut genre) =
        (None, None, None, None, None);
    let (mut year, mut track_no, mut disc_no) = (None, None, None);
    let mut has_lyrics = false;
    let mut tempo_tag: Option<String> = None;
    let mut picture: Option<Vec<u8>> = None;
    let mut duration_ms = 0i64;

    if let Some(tf) = &tagged {
        duration_ms = tf.properties().duration().as_millis() as i64;
        if let Some(tag) = tf.primary_tag().or_else(|| tf.first_tag()) {
            title = clean(tag.title());
            artist = clean(tag.artist());
            album = clean(tag.album());
            genre = clean(tag.genre());
            album_artist = tag
                .get_string(&ItemKey::AlbumArtist)
                .map(str::to_string)
                .filter(|s| !s.trim().is_empty());
            year = tag
                .get_string(&ItemKey::Year)
                .or_else(|| tag.get_string(&ItemKey::RecordingDate))
                .and_then(|s| s.get(..4)?.parse::<i64>().ok());
            track_no = tag.track().map(i64::from);
            disc_no = tag.disk().map(i64::from);
            has_lyrics = tag
                .get_string(&ItemKey::Lyrics)
                .is_some_and(|l| !l.trim().is_empty());
            // A tempo another JukeBox measured and saved (tempo_tag.rs).
            tempo_tag = tag
                .get_string(&ItemKey::Unknown(crate::tempo_tag::KEY.into()))
                .filter(|s| crate::tempo_tag::parse(s).is_some())
                .map(str::to_string);
            let pics = tag.pictures();
            picture = pics
                .iter()
                .find(|p| p.pic_type() == PictureType::CoverFront)
                .or_else(|| pics.first())
                .map(|p| p.data().to_vec());
        }
    } else if !is_video {
        return None; // unreadable audio file: skip rather than index garbage
    }

    if !has_lyrics {
        has_lyrics = path.with_extension("lrc").exists();
    }

    if picture.is_none()
        && let Some(dir) = path.parent()
    {
        let cover = {
            let mut c = covers.lock().unwrap();
            c.entry(dir.to_path_buf())
                .or_insert_with(|| art::folder_cover(dir))
                .clone()
        };
        picture = cover.and_then(|p| std::fs::read(p).ok());
    }
    let art = picture.as_deref().and_then(|b| art.ensure(b));

    // Untagged files are often named "Artist - Title" or "01 - Artist - Title".
    let (stem_artist, stem_title) = split_stem(&stem);
    if artist.is_none() {
        // A title tag of "Artist - Title" (common in DJ libraries) wins; otherwise
        // trust the file name's artist only if it agrees with the title tag.
        let from_title = title
            .as_deref()
            .map(split_stem)
            .filter(|(a, _)| a.is_some());
        let found = if let Some((a, t)) = from_title {
            title = Some(t);
            a
        } else if title
            .as_deref()
            .is_none_or(|t| simple(t) == simple(&stem_title))
        {
            stem_artist
        } else {
            None
        };
        if found.is_some() {
            artist = found;
            // A folder of untagged files is usually a mix of artists: keep it
            // together as one album instead of one album per artist.
            if album.is_none() && album_artist.is_none() {
                album_artist = Some("Various artists".into());
            }
        }
    }
    let artist = artist.unwrap_or_else(|| "Unknown artist".into());
    Some(TrackRecord {
        path: path.to_string_lossy().to_string(),
        mtime,
        size,
        title: title.unwrap_or(stem_title),
        album_artist: album_artist.unwrap_or_else(|| artist.clone()),
        artist,
        server_path: None,
        tempo_tag,
        album: album.or(folder).unwrap_or_else(|| "Unknown album".into()),
        genre: genre
            .map(|g| normalise_genre(&g))
            .unwrap_or_else(|| UNKNOWN_GENRE.into()),
        year,
        track_no,
        disc_no,
        duration_ms,
        has_lyrics,
        is_video,
        art,
    })
}

pub const UNKNOWN_GENRE: &str = "Unknown genre";

/// Tidy free-text genre tags so one style gets one tile:
/// ID3v1 numbers ("(17)") become names, multi-value tags ("house, vocal house")
/// keep their first value, and casing is unified ("trance" / "TRANCE" become "Trance")
/// while short acronyms ("UK", "R&B", "EDM") stay as written.
fn simple(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .collect::<String>()
        .to_lowercase()
}

/// Split an untagged file name into (artist, title):
/// "Artist - Title", "01 - Artist - Title", "01. Title", "Artist_-_Title".
/// A leading number only counts as a track number when followed by ".", ")"
/// or " - ", so "2 Unlimited - No Limit" and "50 Cent - In Da Club" survive.
/// "5A", "12B" (Camelot key), "Am", "F#m" (musical key) or "128", "127.5" (BPM).
fn is_key_or_bpm(s: &str) -> bool {
    let s = s.trim();
    let camelot = s.len() <= 3
        && s.ends_with(['A', 'B', 'a', 'b'])
        && s[..s.len() - 1]
            .parse::<u8>()
            .is_ok_and(|n| (1..=12).contains(&n));
    let bpm = s.parse::<f32>().is_ok_and(|n| (60.0..=200.0).contains(&n)) && s.len() <= 6;
    let key = (1..=3).contains(&s.len())
        && s.starts_with(|c: char| ('A'..='G').contains(&c))
        && s[1..].chars().all(|c| matches!(c, '#' | 'b' | 'm'));
    camelot || bpm || key
}

pub fn split_stem(stem: &str) -> (Option<String>, String) {
    let s = stem.replace('_', " ");
    let s = s.trim();
    let digits = s.chars().take_while(char::is_ascii_digit).count();
    let mut rest = s;
    if (1..=3).contains(&digits) {
        let after = &s[digits..];
        for sep in [" - ", ". ", ".", ") ", " -", "-"] {
            if let Some(r) = after.strip_prefix(sep) {
                if !r.trim().is_empty() {
                    rest = r.trim_start();
                }
                break;
            }
        }
    }
    // DJ tools append the key and tempo: "Artist - Title - 5A - 128".
    let mut parts: Vec<&str> = rest.split(" - ").collect();
    while parts.len() > 2 && parts.last().is_some_and(|p| is_key_or_bpm(p)) {
        parts.pop();
    }
    let joined = parts.join(" - ");
    let rest = joined.as_str();
    match rest.split_once(" - ") {
        Some((a, t)) if !a.trim().is_empty() && !t.trim().is_empty() => {
            (Some(a.trim().to_string()), t.trim().to_string())
        }
        _ => (None, rest.to_string()),
    }
}

pub fn normalise_genre(g: &str) -> String {
    let g = g.trim().trim_matches('\0');
    let n = g.trim_start_matches('(').split(')').next().unwrap_or("");
    if let Ok(i) = n.parse::<usize>()
        && let Some(name) = lofty::id3::v1::GENRES.get(i)
    {
        return name.to_string();
    }
    let first = g
        .split(['/', ';', ',', '|', '\0'])
        .map(|x| x.trim().trim_matches(['"', '\'', '.']).trim())
        .find(|x| !x.is_empty())
        .unwrap_or("");
    if first.is_empty()
        || ["unknown", "unknown genre", "other", "genre"]
            .iter()
            .any(|u| first.eq_ignore_ascii_case(u))
    {
        return UNKNOWN_GENRE.to_string();
    }
    first
        .split_whitespace()
        .map(title_word)
        .collect::<Vec<_>>()
        .join(" ")
}

fn title_word(w: &str) -> String {
    let letters = w.chars().filter(|c| c.is_alphabetic()).count();
    let all_upper = w.chars().all(|c| !c.is_lowercase());
    if all_upper && letters <= 3 {
        return w.to_string(); // UK, R&B, EDM, DNB
    }
    // Capitalise after start, hyphen or slash: "dance-pop" -> "Dance-Pop"
    let mut out = String::with_capacity(w.len());
    let mut up = true;
    for c in w.chars() {
        if up {
            out.extend(c.to_uppercase());
        } else {
            out.extend(c.to_lowercase());
        }
        up = c == '-' || c == '&';
    }
    out
}

/// Lyrics for Now Playing: a sidecar .lrc wins (usually synced), then tags.
pub fn lyrics(path: &str) -> Option<String> {
    if crate::plex::is_plex(path) {
        return None; // Plex songs: online lyrics only
    }
    let p = Path::new(path);
    if let Ok(s) = std::fs::read_to_string(p.with_extension("lrc"))
        && !s.trim().is_empty()
    {
        return Some(s);
    }
    let tf = Probe::open(p)
        .ok()?
        .options(ParseOptions::new().read_cover_art(false))
        .read()
        .ok()?;
    let tag = tf.primary_tag().or_else(|| tf.first_tag())?;
    tag.get_string(&ItemKey::Lyrics).map(str::to_string)
}

#[cfg(test)]
mod tests;
