//! SQLite library store. One connection behind a mutex: writes are batched in
//! transactions by the scanner, reads are small and fast.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

pub struct Db {
    conn: Mutex<Connection>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistDto {
    pub id: i64,
    pub name: String,
    pub updated_at: i64,
    /// Songs available now, in order.
    pub track_ids: Vec<i64>,
    /// Songs whose files can't be found (offline share, moved or deleted).
    pub missing: usize,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SourceDto {
    pub id: i64,
    pub path: String,
    pub track_count: i64,
    /// Display name for sources that aren't folders (e.g. "Plex: Home, Music").
    pub label: Option<String>,
}

/// One subfolder in a folder listing.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct FolderDto {
    pub name: String,
    pub path: String,
    /// Songs anywhere below it.
    pub count: i64,
    /// A song inside, for a cover.
    pub sample_id: i64,
}

/// What one folder holds: its subfolders, its own songs, and every song below it.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct FolderListing {
    pub folders: Vec<FolderDto>,
    pub track_ids: Vec<i64>,
    pub all_ids: Vec<i64>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct AlbumDto {
    pub id: i64,
    pub title: String,
    pub artist: String,
    pub year: Option<i64>,
    pub genre: Option<String>,
    pub art: Option<String>,
    pub colors: Option<[String; 2]>,
    pub added_at: i64,
    pub track_count: i64,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct TrackDto {
    pub id: i64,
    pub title: String,
    pub artist: String,
    pub album_id: i64,
    pub genre: String,
    pub year: Option<i64>,
    pub track_no: Option<i64>,
    pub disc_no: Option<i64>,
    pub duration: f64,
    pub has_lyrics: bool,
    pub is_video: bool,
    pub play_count: i64,
    pub added_at: i64,
}

/// Compact track info for the phone remote.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct TrackInfo {
    pub id: i64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub art: Option<String>,
    pub duration: f64,
}

const INFO_SELECT: &str = "SELECT t.id, t.title, t.artist, a.title, a.art, t.duration_ms
    FROM tracks t JOIN albums a ON a.id = t.album_id";

fn info_row(r: &rusqlite::Row) -> rusqlite::Result<TrackInfo> {
    Ok(TrackInfo {
        id: r.get(0)?,
        title: r.get(1)?,
        artist: r.get(2)?,
        album: r.get(3)?,
        art: r.get(4)?,
        duration: r.get::<_, i64>(5)? as f64 / 1000.0,
    })
}

/// What the scanner extracted from one file.
#[derive(Clone)]
pub struct TrackRecord {
    pub path: String,
    pub mtime: i64,
    pub size: i64,
    pub title: String,
    pub artist: String,
    pub album_artist: String,
    pub album: String,
    pub genre: String,
    pub year: Option<i64>,
    pub track_no: Option<i64>,
    pub disc_no: Option<i64>,
    pub duration_ms: i64,
    pub has_lyrics: bool,
    pub is_video: bool,
    pub art: Option<(String, [String; 2])>,
    /// Where the file is on its server (Plex songs), for browsing by folder.
    pub server_path: Option<String>,
    /// A tempo saved in the file by JukeBox ("126.82 c5.25 v3").
    pub tempo_tag: Option<String>,
}

/// SQL that leaves out the `avoid` songs and any copy of them (the same
/// title and artist in another file or folder).
fn avoid_clause(avoid: &[i64]) -> String {
    if avoid.is_empty() {
        return String::new();
    }
    let ids = avoid.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    format!(
        "AND id NOT IN ({ids}) AND lower(title) || char(31) || lower(artist) NOT IN
           (SELECT lower(title) || char(31) || lower(artist) FROM tracks WHERE id IN ({ids}))"
    )
}

/// Which copy of a song to list: lower is better.
fn copy_rank(path: &str, size: i64, id: i64) -> (u8, u8, std::cmp::Reverse<i64>, i64) {
    let place = if crate::plex::is_plex(path) {
        2
    } else if path.starts_with(r"\\") || path.starts_with("//") {
        1
    } else {
        0
    };
    let lossless = if path.to_lowercase().ends_with(".flac") { 0 } else { 1 };
    (place, lossless, std::cmp::Reverse(size), id)
}

/// A file-saved tempo, if it's from the current analysis version.
fn tag_tempo(tag: &str) -> Option<crate::mix::Tempo> {
    let (bpm, confidence, v) = crate::tempo_tag::parse(tag)?;
    (v == crate::analysis::VERSION).then_some(crate::mix::Tempo { bpm, confidence })
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS sources(
  id INTEGER PRIMARY KEY,
  path TEXT UNIQUE NOT NULL,
  added_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS albums(
  id INTEGER PRIMARY KEY,
  key TEXT UNIQUE NOT NULL,
  title TEXT NOT NULL,
  artist TEXT NOT NULL,
  year INTEGER,
  genre TEXT,
  art TEXT,
  color_a TEXT,
  color_b TEXT,
  added_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS tracks(
  id INTEGER PRIMARY KEY,
  source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
  path TEXT UNIQUE NOT NULL,
  mtime INTEGER NOT NULL,
  size INTEGER NOT NULL,
  title TEXT NOT NULL,
  artist TEXT NOT NULL,
  album_id INTEGER NOT NULL REFERENCES albums(id),
  track_no INTEGER,
  disc_no INTEGER,
  year INTEGER,
  genre TEXT NOT NULL,
  duration_ms INTEGER NOT NULL,
  has_lyrics INTEGER NOT NULL DEFAULT 0,
  is_video INTEGER NOT NULL DEFAULT 0,
  play_count INTEGER NOT NULL DEFAULT 0,
  last_played INTEGER,
  added_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS tracks_album ON tracks(album_id);
CREATE INDEX IF NOT EXISTS tracks_genre ON tracks(genre);
CREATE INDEX IF NOT EXISTS tracks_source ON tracks(source_id);
CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
-- MusicBrainz look-ups already made (hits and misses), so re-runs are cheap.
CREATE TABLE IF NOT EXISTS mb_artist(
  name TEXT PRIMARY KEY,
  mbid TEXT,
  genre TEXT,
  checked_at INTEGER NOT NULL
);
-- Beat grid and sections per track (analysis.rs), redone if the file's length changes.
CREATE TABLE IF NOT EXISTS analysis(
  track_id INTEGER PRIMARY KEY,
  version INTEGER NOT NULL,
  duration_ms INTEGER NOT NULL,
  json TEXT NOT NULL
);
-- Playlists hold file paths, not track ids: a song keeps its place through a
-- rescan, or while its NAS is offline (it's hidden until it comes back).
CREATE TABLE IF NOT EXISTS playlists(
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS playlist_items(
  playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
  pos INTEGER NOT NULL,
  path TEXT NOT NULL,
  PRIMARY KEY(playlist_id, pos)
);
CREATE TABLE IF NOT EXISTS mb_album(
  album_id INTEGER PRIMARY KEY,
  mbid TEXT,
  found_art INTEGER NOT NULL DEFAULT 0,
  checked_at INTEGER NOT NULL
);
"#;

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch(SCHEMA)?;
        let has_server_path: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('tracks') WHERE name = 'server_path'")?
            .exists([])?;
        let has_loudness: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('tracks') WHERE name = 'loudness'")?
            .exists([])?;
        let has_offline: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('sources') WHERE name = 'offline'")?
            .exists([])?;
        if !has_offline {
            // offline: the folder or server couldn't be reached at the last look.
            conn.execute_batch("ALTER TABLE sources ADD COLUMN offline INTEGER NOT NULL DEFAULT 0;")?;
        }
        let has_dup_of: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('tracks') WHERE name = 'dup_of'")?
            .exists([])?;
        if !has_dup_of {
            // dup_of: the copy of this song that's listed instead (see mark_duplicates).
            conn.execute_batch("ALTER TABLE tracks ADD COLUMN dup_of INTEGER;")?;
        }
        let has_tempo_tag: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('tracks') WHERE name = 'tempo_tag'")?
            .exists([])?;
        if !has_tempo_tag {
            // tempo_tag: as read from the file; tempo_saved: the analysis
            // version saved to (or found in) the file, negative if it can't be.
            conn.execute_batch(
                "ALTER TABLE tracks ADD COLUMN tempo_tag TEXT;
                 ALTER TABLE tracks ADD COLUMN tempo_saved INTEGER;",
            )?;
        }
        if !has_loudness {
            // Measured as songs come up to play (loudness.rs).
            conn.execute_batch(
                "ALTER TABLE tracks ADD COLUMN loudness REAL;
                 ALTER TABLE tracks ADD COLUMN peak REAL;",
            )?;
        }
        if !has_server_path {
            // Plex songs' folders on the server; the next Plex scan re-reads
            // every song once to fill them in.
            conn.execute_batch(
                "ALTER TABLE tracks ADD COLUMN server_path TEXT;
                 UPDATE tracks SET mtime = -1 WHERE path LIKE 'plex://%';",
            )?;
        }
        let db = Self {
            conn: Mutex::new(conn),
        };
        db.mark_duplicates()?;
        Ok(db)
    }

    /// Copies of a song in one album (the same album in two places: a folder
    /// and Plex, say): the best copy is listed, the others point to it with
    /// dup_of. Best is a copy that can be reached; then a local drive, then a network share, then Plex; then
    /// FLAC; then the bigger file. Copies more than 2 s apart in length are
    /// different edits, and both stay. Returns how many are hidden.
    pub fn mark_duplicates(&self) -> Result<usize> {
        let mut c = self.c();
        let rows: Vec<(i64, i64, String, String, i64, String, i64, Option<i64>, bool)> = {
            let mut st = c.prepare(
                "SELECT t.id, t.album_id, t.title, t.artist, t.duration_ms, t.path, t.size, t.dup_of, s.offline
                 FROM tracks t JOIN sources s ON s.id = t.source_id WHERE t.is_video = 0",
            )?;
            let rows = st.query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?))
            })?;
            rows.collect::<Result<_, _>>()?
        };
        let fold = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
        let mut groups: HashMap<(i64, String, String), Vec<usize>> = HashMap::new();
        for (i, r) in rows.iter().enumerate() {
            groups.entry((r.1, fold(&r.2), fold(&r.3))).or_default().push(i);
        }
        let mut want: HashMap<i64, Option<i64>> = rows.iter().map(|r| (r.0, None)).collect();
        for mut g in groups.into_values().filter(|g| g.len() > 1) {
            // A copy that can't be reached right now (NAS off) comes last.
            g.sort_by_key(|&i| (rows[i].8, copy_rank(&rows[i].5, rows[i].6, rows[i].0)));
            let mut kept: Vec<usize> = Vec::new();
            for i in g {
                match kept.iter().find(|&&k| (rows[k].4 - rows[i].4).abs() <= 2000) {
                    Some(&k) => {
                        want.insert(rows[i].0, Some(rows[k].0));
                    }
                    None => kept.push(i),
                }
            }
        }
        let hidden = want.values().filter(|v| v.is_some()).count();
        let changed: Vec<(i64, Option<i64>)> = rows.iter().filter(|r| want[&r.0] != r.7).map(|r| (r.0, want[&r.0])).collect();
        if !changed.is_empty() {
            let tx = c.transaction()?;
            {
                let mut st = tx.prepare("UPDATE tracks SET dup_of = ?2 WHERE id = ?1")?;
                for (id, d) in &changed {
                    st.execute(params![id, d])?;
                }
            }
            tx.commit()?;
            log::info!("duplicates: {hidden} copies hidden ({} changed)", changed.len());
        }
        Ok(hidden)
    }

    fn c(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---------- sources ----------

    /// Record whether a source could be reached; true if that changed.
    pub fn set_source_offline(&self, id: i64, offline: bool) -> Result<bool> {
        let n = self.c().execute(
            "UPDATE sources SET offline = ?2 WHERE id = ?1 AND offline != ?2",
            params![id, offline],
        )?;
        if n > 0 {
            log::info!("source {id} is {}", if offline { "offline" } else { "back online" });
        }
        Ok(n > 0)
    }

    pub fn sources(&self) -> Result<Vec<SourceDto>> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT s.id, s.path, (SELECT COUNT(*) FROM tracks t WHERE t.source_id = s.id),
                    (SELECT value FROM settings WHERE key = 'label:' || s.path)
             FROM sources s ORDER BY s.path",
        )?;
        let rows = st.query_map([], |r| {
            Ok(SourceDto {
                id: r.get(0)?,
                path: r.get(1)?,
                track_count: r.get(2)?,
                label: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// One level of the folder tree under `dir`, from the paths in the library.
    /// A range query on the path index (`>= prefix` and `< prefix` with its
    /// separator bumped), so it stays quick on big libraries.
    pub fn browse_folder(&self, dir: &str) -> Result<FolderListing> {
        if let Some((source, rel)) = dir.split_once("::") {
            return self.browse_server_folder(source, rel);
        }
        let sep = if dir.contains('\\') || !dir.contains('/') { '\\' } else { '/' };
        let prefix = format!("{}{}", dir.trim_end_matches(['\\', '/']), sep);
        let upper = format!("{}{}", &prefix[..prefix.len() - 1], (sep as u8 + 1) as char);
        let c = self.c();
        let mut st = c.prepare(
            "SELECT id, path, COALESCE(disc_no, 0), COALESCE(track_no, 0)
             FROM tracks WHERE path >= ?1 AND path < ?2",
        )?;
        let mut rows: Vec<(i64, String, i64, i64)> = st
            .query_map(params![prefix, upper], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<Result<_, _>>()?;
        // File order; tracks cut from one file (cue sheets) by their numbers.
        let file = |p: &str| p.split("#cue=").next().unwrap_or(p).to_lowercase();
        rows.sort_by(|a, b| file(&a.1).cmp(&file(&b.1)).then(a.2.cmp(&b.2)).then(a.3.cmp(&b.3)));
        let mut folders: Vec<FolderDto> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut track_ids = Vec::new();
        let mut all_ids = Vec::with_capacity(rows.len());
        for (id, path, _, _) in &rows {
            all_ids.push(*id);
            let rest = &path[prefix.len()..];
            // A cue track's "#cue=" suffix never holds a separator, so this is the folder test.
            match rest.split("#cue=").next().unwrap_or(rest).find(sep) {
                Some(i) => {
                    let name = &rest[..i];
                    let k = *index.entry(name.to_lowercase()).or_insert_with(|| {
                        folders.push(FolderDto {
                            name: name.to_string(),
                            path: format!("{prefix}{name}"),
                            count: 0,
                            sample_id: *id,
                        });
                        folders.len() - 1
                    });
                    folders[k].count += 1;
                }
                None => track_ids.push(*id),
            }
        }
        folders.sort_by_key(|f| f.name.to_lowercase());
        Ok(FolderListing { folders, track_ids, all_ids })
    }

    /// One level of a Plex library's folders, from where its files are on
    /// the server. `dir` is "<source>::<folder>", the folder relative to the
    /// deepest one all the library's files share, '/'-separated.
    fn browse_server_folder(&self, source: &str, rel: &str) -> Result<FolderListing> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT t.id, t.server_path, COALESCE(t.disc_no, 0), COALESCE(t.track_no, 0)
             FROM tracks t JOIN sources s ON s.id = t.source_id
             WHERE s.path = ?1 AND t.server_path IS NOT NULL",
        )?;
        let mut rows: Vec<(i64, String, i64, i64)> = st
            .query_map([source], |r| Ok((r.get(0)?, r.get::<_, String>(1)?.replace('\\', "/"), r.get(2)?, r.get(3)?)))?
            .collect::<Result<_, _>>()?;
        // The folder every file shares.
        let mut common: &str = rows.first().map(|r| r.1.as_str()).unwrap_or("");
        for r in &rows {
            let n = common.char_indices().zip(r.1.chars()).take_while(|((_, a), b)| a == b).count();
            common = &common[..common.char_indices().nth(n).map_or(common.len(), |(i, _)| i)];
        }
        let base = common.rfind('/').map_or(0, |i| i + 1);
        let rel = rel.trim_matches('/');
        let want = if rel.is_empty() { String::new() } else { format!("{}/", rel.to_lowercase()) };
        rows.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()).then(a.2.cmp(&b.2)).then(a.3.cmp(&b.3)));
        let mut folders: Vec<FolderDto> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        let (mut track_ids, mut all_ids) = (Vec::new(), Vec::new());
        for (id, path, _, _) in &rows {
            let below = &path[base..];
            if !below.to_lowercase().starts_with(&want) {
                continue;
            }
            all_ids.push(*id);
            let rest = &below[want.len()..];
            match rest.find('/') {
                Some(i) => {
                    let name = &rest[..i];
                    let k = *index.entry(name.to_lowercase()).or_insert_with(|| {
                        let sub = if rel.is_empty() { name.to_string() } else { format!("{rel}/{name}") };
                        folders.push(FolderDto { name: name.to_string(), path: format!("{source}::{sub}"), count: 0, sample_id: *id });
                        folders.len() - 1
                    });
                    folders[k].count += 1;
                }
                None => track_ids.push(*id),
            }
        }
        folders.sort_by_key(|f| f.name.to_lowercase());
        Ok(FolderListing { folders, track_ids, all_ids })
    }

    /// A song's measured loudness (LUFS) and peak, if measured.
    pub fn loudness(&self, id: i64) -> Option<(f32, f32)> {
        self.c()
            .query_row(
                "SELECT loudness, peak FROM tracks WHERE id = ?1 AND loudness IS NOT NULL",
                [id],
                |r| Ok((r.get::<_, f64>(0)? as f32, r.get::<_, f64>(1)? as f32)),
            )
            .ok()
    }

    pub fn set_loudness(&self, id: i64, lufs: f32, peak: f32) {
        let _ = self.c().execute(
            "UPDATE tracks SET loudness = ?2, peak = ?3 WHERE id = ?1",
            params![id, lufs as f64, peak as f64],
        );
    }

    pub fn add_source(&self, path: &str) -> Result<i64> {
        let c = self.c();
        c.execute(
            "INSERT OR IGNORE INTO sources(path, added_at) VALUES(?1, ?2)",
            params![path, now()],
        )?;
        Ok(
            c.query_row("SELECT id FROM sources WHERE path = ?1", [path], |r| {
                r.get(0)
            })?,
        )
    }

    pub fn remove_source(&self, id: i64) -> Result<()> {
        let c = self.c();
        c.execute("DELETE FROM sources WHERE id = ?1", [id])?;
        c.execute(
            "DELETE FROM albums WHERE id NOT IN (SELECT DISTINCT album_id FROM tracks)",
            [],
        )?;
        drop(c);
        self.mark_duplicates()?;
        Ok(())
    }

    /// path -> (track id, mtime, size) for incremental scans.
    pub fn track_index(&self, source_id: i64) -> Result<HashMap<String, (i64, i64, i64)>> {
        let c = self.c();
        let mut st = c.prepare("SELECT path, id, mtime, size FROM tracks WHERE source_id = ?1")?;
        let rows = st.query_map([source_id], |r| {
            Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    // ---------- scanner writes ----------

    pub fn write_batch(&self, source_id: i64, recs: &[TrackRecord], removed: &[i64]) -> Result<()> {
        let mut c = self.c();
        let tx = c.transaction()?;
        for id in removed {
            tx.execute("DELETE FROM tracks WHERE id = ?1", [id])?;
        }
        let ts = now();
        for r in recs {
            let key = format!(
                "{}\u{1}{}",
                r.album_artist.to_lowercase(),
                r.album.to_lowercase()
            );
            tx.execute(
                "INSERT OR IGNORE INTO albums(key, title, artist, year, genre, added_at)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
                params![key, r.album, r.album_artist, r.year, r.genre, ts],
            )?;
            let album_id: i64 =
                tx.query_row("SELECT id FROM albums WHERE key = ?1", [&key], |x| x.get(0))?;
            if let Some((hash, [a, b])) = &r.art {
                tx.execute(
                    "UPDATE albums SET art = ?2, color_a = ?3, color_b = ?4 WHERE id = ?1 AND art IS NULL",
                    params![album_id, hash, a, b],
                )?;
            }
            tx.execute(
                "UPDATE albums SET year = COALESCE(year, ?2) WHERE id = ?1",
                params![album_id, r.year],
            )?;
            tx.execute(
                "INSERT INTO tracks(source_id, path, mtime, size, title, artist, album_id, track_no,
                    disc_no, year, genre, duration_ms, has_lyrics, is_video, added_at, server_path,
                    tempo_tag, tempo_saved)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,
                    CASE WHEN ?17 LIKE '% v' || ?18 THEN ?18 END)
                 ON CONFLICT(path) DO UPDATE SET
                    mtime=excluded.mtime, size=excluded.size, title=excluded.title,
                    artist=excluded.artist, album_id=excluded.album_id, track_no=excluded.track_no,
                    disc_no=excluded.disc_no, year=excluded.year, genre=excluded.genre,
                    duration_ms=excluded.duration_ms, has_lyrics=excluded.has_lyrics,
                    is_video=excluded.is_video, server_path=excluded.server_path,
                    loudness=CASE WHEN tracks.mtime = excluded.mtime AND tracks.size = excluded.size
                                  THEN tracks.loudness END,
                    peak=CASE WHEN tracks.mtime = excluded.mtime AND tracks.size = excluded.size
                              THEN tracks.peak END,
                    tempo_tag=excluded.tempo_tag,
                    tempo_saved=CASE WHEN excluded.tempo_tag LIKE '% v' || ?18 THEN ?18
                                     WHEN tracks.mtime = excluded.mtime AND tracks.size = excluded.size
                                     THEN tracks.tempo_saved END",
                params![
                    source_id, r.path, r.mtime, r.size, r.title, r.artist, album_id, r.track_no,
                    r.disc_no, r.year, r.genre, r.duration_ms, r.has_lyrics, r.is_video, ts, r.server_path,
                    r.tempo_tag, crate::analysis::VERSION
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn prune_albums(&self) -> Result<()> {
        self.c().execute(
            "DELETE FROM albums WHERE id NOT IN (SELECT DISTINCT album_id FROM tracks)",
            [],
        )?;
        self.mark_duplicates()?;
        Ok(())
    }

    // ---------- reads ----------

    pub fn albums(&self) -> Result<Vec<AlbumDto>> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT a.id, a.title, a.artist, a.year,
               (SELECT t.genre FROM tracks t WHERE t.album_id = a.id AND t.dup_of IS NULL
                  GROUP BY t.genre ORDER BY COUNT(*) DESC LIMIT 1),
               a.art, a.color_a, a.color_b,
               (SELECT MIN(t.added_at) FROM tracks t WHERE t.album_id = a.id),
               (SELECT COUNT(*) FROM tracks t WHERE t.album_id = a.id AND t.dup_of IS NULL)
             FROM albums a",
        )?;
        let rows = st.query_map([], |r| {
            let ca: Option<String> = r.get(6)?;
            let cb: Option<String> = r.get(7)?;
            Ok(AlbumDto {
                id: r.get(0)?,
                title: r.get(1)?,
                artist: r.get(2)?,
                year: r.get(3)?,
                genre: r.get(4)?,
                art: r.get(5)?,
                colors: ca.zip(cb).map(|(a, b)| [a, b]),
                added_at: r.get::<_, Option<i64>>(8)?.unwrap_or(0),
                track_count: r.get(9)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn tracks(&self) -> Result<Vec<TrackDto>> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT id, title, artist, album_id, genre, year, track_no, disc_no, duration_ms,
                    has_lyrics, is_video, play_count, added_at
             FROM tracks WHERE dup_of IS NULL
             ORDER BY artist COLLATE NOCASE, album_id, disc_no, track_no, title",
        )?;
        let rows = st.query_map([], |r| {
            Ok(TrackDto {
                id: r.get(0)?,
                title: r.get(1)?,
                artist: r.get(2)?,
                album_id: r.get(3)?,
                genre: r.get(4)?,
                year: r.get(5)?,
                track_no: r.get(6)?,
                disc_no: r.get(7)?,
                duration: r.get::<_, i64>(8)? as f64 / 1000.0,
                has_lyrics: r.get(9)?,
                is_video: r.get(10)?,
                play_count: r.get(11)?,
                added_at: r.get(12)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// (path, duration secs, genre) for playback.
    /// Every analysed song's tempo for sorting (None: analysed, no clear beat).
    pub fn analysed_bpms(&self) -> std::collections::HashMap<i64, Option<f64>> {
        let c = self.c();
        let Ok(mut st) = c.prepare("SELECT track_id, json FROM analysis WHERE version = ?1") else {
            return Default::default();
        };
        let rows = st.query_map([crate::analysis::VERSION], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)));
        let Ok(rows) = rows else { return Default::default() };
        let mut out: std::collections::HashMap<i64, Option<f64>> = rows
            .filter_map(|r| r.ok())
            .filter_map(|(id, j)| {
                let a: crate::analysis::Analysis = serde_json::from_str(&j).ok()?;
                Some((id, crate::mix::sort_bpm(&a)))
            })
            .collect();
        // Tempos saved in files by another JukeBox.
        if let Ok(mut st) = c.prepare("SELECT id, tempo_tag FROM tracks WHERE tempo_tag IS NOT NULL") {
            if let Ok(rows) = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
                for (id, tag) in rows.filter_map(|r| r.ok()) {
                    if let Some(t) = tag_tempo(&tag) {
                        out.entry(id).or_insert_with(|| crate::mix::sort_bpm(&t));
                    }
                }
            }
        }
        out
    }

    /// A song's tempo: from its analysis, else saved in its file.
    pub fn tempo(&self, id: i64) -> Option<crate::mix::Tempo> {
        use crate::mix::HasTempo;
        if let Some(a) = self
            .analysis(id, crate::analysis::VERSION)
            .and_then(|j| serde_json::from_str::<crate::analysis::Analysis>(&j).ok())
        {
            return Some(a.tempo());
        }
        let tag: Option<String> = self
            .c()
            .query_row("SELECT tempo_tag FROM tracks WHERE id = ?1", [id], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
            .flatten();
        tag_tempo(&tag?)
    }

    /// Measured songs whose tempo isn't in their file yet: (id, path, tempo).
    /// MP3 and FLAC files on disk or a share only; `skip` are busy for now.
    pub fn tempos_to_save(&self, skip: &[i64], n: usize) -> Vec<(i64, String, crate::mix::Tempo)> {
        use crate::mix::HasTempo;
        let not_in = skip.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
        let c = self.c();
        let q = format!(
            "SELECT t.id, t.path, a.json FROM tracks t
               JOIN analysis a ON a.track_id = t.id AND a.version = ?1 AND a.duration_ms = t.duration_ms
             WHERE COALESCE(t.tempo_saved, 0) NOT IN (?1, -?1) AND t.is_video = 0
               AND t.path NOT LIKE 'plex://%' AND t.path NOT LIKE '%#cue=%'
               AND (lower(t.path) LIKE '%.mp3' OR lower(t.path) LIKE '%.flac')
               AND t.id NOT IN ({not_in})
             LIMIT {n}"
        );
        let Ok(mut st) = c.prepare(&q) else { return Vec::new() };
        let rows = st.query_map([crate::analysis::VERSION], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
        });
        let Ok(rows) = rows else { return Vec::new() };
        rows.filter_map(|r| r.ok())
            .filter_map(|(id, path, j)| {
                let a: crate::analysis::Analysis = serde_json::from_str(&j).ok()?;
                Some((id, path, a.tempo()))
            })
            .collect()
    }

    /// A tempo is now in the file; its new time and size keep the next scan
    /// from treating it as changed.
    pub fn saved_tempo(&self, id: i64, tag: &str, version: i64, mtime: i64, size: i64) {
        let _ = self.c().execute(
            "UPDATE tracks SET tempo_tag = ?2, tempo_saved = ?3,
                    mtime = CASE WHEN ?4 > 0 THEN ?4 ELSE mtime END,
                    size = CASE WHEN ?5 > 0 THEN ?5 ELSE size END
             WHERE id = ?1",
            params![id, tag, version, mtime, size],
        );
    }

    /// The file can't take a tempo (a check failed): don't try again.
    pub fn saved_tempo_failed(&self, id: i64, version: i64) {
        let _ = self
            .c()
            .execute("UPDATE tracks SET tempo_saved = ?2 WHERE id = ?1", params![id, -version]);
    }


    /// Songs with no current beat analysis (videos left out), and how many
    /// there are in all; `skip` are ones that failed this session.
    pub fn unanalysed_tracks(&self, skip: &[i64], n: usize) -> (Vec<i64>, usize) {
        let c = self.c();
        let not_in = skip.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
        let filter = format!(
            "FROM tracks t LEFT JOIN analysis a
               ON a.track_id = t.id AND a.version = ?1 AND a.duration_ms = t.duration_ms
             WHERE a.track_id IS NULL AND t.is_video = 0 AND t.dup_of IS NULL AND t.id NOT IN ({not_in})
               AND COALESCE(t.tempo_tag, '') NOT LIKE '% v' || ?1"
        );
        let v = crate::analysis::VERSION;
        let total = c
            .query_row(&format!("SELECT COUNT(*) {filter}"), [v], |r| r.get::<_, i64>(0))
            .unwrap_or(0) as usize;
        let ids = c
            .prepare(&format!("SELECT t.id {filter} ORDER BY t.id LIMIT {n}"))
            .and_then(|mut st| Ok(st.query_map([v], |r| r.get::<_, i64>(0))?.filter_map(|x| x.ok()).collect()))
            .unwrap_or_default();
        (ids, total)
    }

    pub fn track_is_video(&self, id: i64) -> bool {
        self.c()
            .query_row("SELECT is_video FROM tracks WHERE id = ?1", [id], |r| r.get::<_, bool>(0))
            .unwrap_or(false)
    }

    /// The listed copy of a song (itself unless it's a hidden duplicate).
    pub fn listed_copy(&self, id: i64) -> i64 {
        self.c()
            .query_row("SELECT dup_of FROM tracks WHERE id = ?1", [id], |r| r.get::<_, Option<i64>>(0))
            .ok()
            .flatten()
            .unwrap_or(id)
    }

    pub fn track_file(&self, id: i64) -> Result<Option<(String, f64, String)>> {
        Ok(self
            .c()
            .query_row(
                "SELECT path, duration_ms, genre FROM tracks WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as f64 / 1000.0, r.get(2)?)),
            )
            .optional()?)
    }

    /// Auto-DJ: a random track from the same genre, avoiding recent plays.
    /// Up to `n` random songs (no videos), from `genre` first, then any.
    pub fn random_tracks(&self, genre: Option<&str>, avoid: &[i64], n: usize) -> Result<Vec<i64>> {
        let c = self.c();
        let not_in = avoid_clause(avoid);
        let mut out: Vec<i64> = Vec::new();
        if let Some(g) = genre {
            let q = format!("SELECT id FROM tracks WHERE genre = ?1 AND is_video = 0 AND dup_of IS NULL {not_in} ORDER BY RANDOM() LIMIT {n}");
            let mut st = c.prepare(&q)?;
            out.extend(st.query_map([g], |r| r.get::<_, i64>(0))?.filter_map(|x| x.ok()));
        }
        if out.len() < n {
            let q = format!("SELECT id FROM tracks WHERE is_video = 0 AND dup_of IS NULL {not_in} ORDER BY RANDOM() LIMIT {}", n - out.len());
            let mut st = c.prepare(&q)?;
            for id in st.query_map([], |r| r.get::<_, i64>(0))?.filter_map(|x| x.ok()) {
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        }
        Ok(out)
    }

    pub fn random_track(&self, genre: Option<&str>, avoid: &[i64]) -> Result<Option<i64>> {
        let c = self.c();
        let not_in = avoid_clause(avoid);
        if let Some(g) = genre {
            let q = format!(
                "SELECT id FROM tracks WHERE genre = ?1 AND is_video = 0 AND dup_of IS NULL {not_in} ORDER BY RANDOM() LIMIT 1"
            );
            if let Some(id) = c.query_row(&q, [g], |r| r.get(0)).optional()? {
                return Ok(Some(id));
            }
        }
        let q =
            format!("SELECT id FROM tracks WHERE is_video = 0 AND dup_of IS NULL {not_in} ORDER BY RANDOM() LIMIT 1");
        Ok(c.query_row(&q, [], |r| r.get(0)).optional()?)
    }

    /// Re-apply genre clean-up to every row, then merge spellings that differ
    /// only by spaces/punctuation ("Dance Pop" / "Dance-Pop") into whichever
    /// spelling the library uses most.
    pub fn normalise_genres(&self, f: impl Fn(&str) -> String) -> Result<usize> {
        let mut c = self.c();
        let counts: Vec<(String, i64)> = {
            let mut st = c.prepare("SELECT genre, COUNT(*) FROM tracks GROUP BY genre")?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<Result<_, _>>()?
        };
        let key = |g: &str| {
            g.chars()
                .filter(|c| c.is_alphanumeric())
                .collect::<String>()
                .to_lowercase()
        };
        // key -> spelling -> total count
        let mut groups: HashMap<String, HashMap<String, i64>> = HashMap::new();
        for (g, n) in &counts {
            let clean = f(g);
            *groups
                .entry(key(&clean))
                .or_default()
                .entry(clean)
                .or_default() += n;
        }
        let canon: HashMap<String, String> = groups
            .into_iter()
            .map(|(k, spellings)| {
                let best = spellings
                    .into_iter()
                    .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0)))
                    .unwrap()
                    .0;
                (k, best)
            })
            .collect();
        let tx = c.transaction()?;
        let mut changed = 0;
        for (g, _) in counts {
            let target = &canon[&key(&f(&g))];
            if *target != g {
                changed += tx.execute(
                    "UPDATE tracks SET genre = ?1 WHERE genre = ?2",
                    params![target, g],
                )?;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    pub fn track_info(&self, id: i64) -> Option<TrackInfo> {
        let c = self.c();
        c.query_row(&format!("{INFO_SELECT} WHERE t.id = ?1"), [id], info_row)
            .optional()
            .ok()
            .flatten()
    }

    /// Every word must match title, artist or album (case-insensitive). A
    /// quote or dash in a word matches any one character, so "can't" finds
    /// Plex's "Can’t" (curly apostrophe), and the other way round.
    pub fn search(&self, q: &str, limit: usize) -> Result<Vec<TrackInfo>> {
        let words: Vec<String> = q
            .split_whitespace()
            .take(6)
            .map(|w| {
                let w: String = w
                    .replace(['%', '_'], "")
                    .chars()
                    .map(|c| if "'\"`´‘’‚‛“”„-‐‑‒–—―".contains(c) { '_' } else { c })
                    .collect();
                format!("%{w}%")
            })
            .collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let cond = (1..=words.len())
            .map(|i| format!("(t.title LIKE ?{i} OR t.artist LIKE ?{i} OR a.title LIKE ?{i})"))
            .collect::<Vec<_>>()
            .join(" AND ");
        let sql = format!(
            "{INFO_SELECT} WHERE t.is_video = 0 AND {cond}
             ORDER BY t.play_count DESC, t.artist COLLATE NOCASE, t.title COLLATE NOCASE LIMIT {limit}"
        );
        let c = self.c();
        let mut st = c.prepare(&sql)?;
        let rows = st.query_map(rusqlite::params_from_iter(words.iter()), info_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Ideas for an empty search box: crowd favourites topped up with random picks.
    pub fn suggest(&self, limit: usize) -> Result<Vec<TrackInfo>> {
        let c = self.c();
        let sql = format!(
            "SELECT * FROM (
               SELECT * FROM ({INFO_SELECT} WHERE t.is_video = 0 AND t.play_count > 0
                 ORDER BY t.play_count DESC LIMIT {half})
               UNION
               SELECT * FROM ({INFO_SELECT} WHERE t.is_video = 0 ORDER BY RANDOM() LIMIT {limit})
             ) LIMIT {limit}",
            half = limit / 2
        );
        let mut st = c.prepare(&sql)?;
        let rows = st.query_map([], info_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    // ---------- online look-up (metadata.rs) ----------

    /// (songs with no genre, albums with no artwork)
    pub fn missing_counts(&self) -> Result<(i64, i64)> {
        let c = self.c();
        let g = c.query_row(
            "SELECT COUNT(*) FROM tracks WHERE genre = 'Unknown genre'",
            [],
            |r| r.get(0),
        )?;
        let a = c.query_row("SELECT COUNT(*) FROM albums WHERE art IS NULL", [], |r| {
            r.get(0)
        })?;
        Ok((g, a))
    }

    /// Artists with genre-less songs not checked in the last `days`.
    pub fn artists_missing_genre(&self, days: i64) -> Result<Vec<String>> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT t.artist FROM tracks t
             LEFT JOIN mb_artist m ON m.name = t.artist
             WHERE t.genre = 'Unknown genre' AND t.artist <> 'Unknown artist'
               AND (m.checked_at IS NULL OR m.checked_at < ?1 OR m.genre IS NOT NULL)
             GROUP BY t.artist ORDER BY COUNT(*) DESC",
        )?;
        let rows = st.query_map([now() - days * 86400], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Genre already found for an artist (also under a different spelling of the same name).
    pub fn cached_artist_genre(&self, name: &str) -> Option<String> {
        self.c()
            .query_row(
                "SELECT genre FROM mb_artist WHERE name = ?1 AND genre IS NOT NULL",
                [name],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn cache_artist(&self, name: &str, mbid: Option<&str>, genre: Option<&str>) -> Result<()> {
        self.c().execute(
            "INSERT INTO mb_artist(name, mbid, genre, checked_at) VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(name) DO UPDATE SET mbid = excluded.mbid, genre = excluded.genre,
               checked_at = excluded.checked_at",
            params![name, mbid, genre, now()],
        )?;
        Ok(())
    }

    /// Fill the genre of this artist's genre-less songs. Never overwrites a tag.
    pub fn fill_artist_genre(&self, name: &str, genre: &str) -> Result<usize> {
        Ok(self.c().execute(
            "UPDATE tracks SET genre = ?2 WHERE artist = ?1 AND genre = 'Unknown genre'",
            params![name, genre],
        )?)
    }

    /// Albums with no artwork not checked in the last `days`: (id, title, artist).
    pub fn albums_missing_art(&self, days: i64) -> Result<Vec<(i64, String, String)>> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT a.id, a.title, a.artist FROM albums a
             LEFT JOIN mb_album m ON m.album_id = a.id
             WHERE a.art IS NULL AND a.title <> 'Unknown album' AND a.artist <> 'Unknown artist'
               AND (m.checked_at IS NULL OR m.checked_at < ?1)
             ORDER BY a.id DESC",
        )?;
        let rows = st.query_map([now() - days * 86400], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn cache_album(&self, album_id: i64, mbid: Option<&str>, found_art: bool) -> Result<()> {
        self.c().execute(
            "INSERT INTO mb_album(album_id, mbid, found_art, checked_at) VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(album_id) DO UPDATE SET mbid = excluded.mbid, found_art = excluded.found_art,
               checked_at = excluded.checked_at",
            params![album_id, mbid, found_art, now()],
        )?;
        Ok(())
    }

    pub fn fill_album_art(&self, album_id: i64, hash: &str, colors: &[String; 2]) -> Result<()> {
        self.c().execute(
            "UPDATE albums SET art = ?2, color_a = ?3, color_b = ?4 WHERE id = ?1 AND art IS NULL",
            params![album_id, hash, colors[0], colors[1]],
        )?;
        Ok(())
    }

    /// Make the next scan re-read songs whose details came from the file name,
    /// once per change to the file-name rules (`version`).
    pub fn reread_untagged_once(&self, version: &str) -> Result<()> {
        if self.setting("filename_rules").as_deref() == Some(version) {
            return Ok(());
        }
        self.c().execute(
            "UPDATE tracks SET mtime = -1 WHERE artist = 'Unknown artist'",
            [],
        )?;
        self.set_setting("filename_rules", version);
        Ok(())
    }

    /// Forget covers that turned out to be damaged and make the next scan
    /// re-read their songs (which then fall back to a folder image).
    pub fn drop_art(&self, hashes: &[String]) -> Result<usize> {
        let mut c = self.c();
        let tx = c.transaction()?;
        let mut n = 0;
        for h in hashes {
            tx.execute(
                "UPDATE tracks SET mtime = -1 WHERE album_id IN (SELECT id FROM albums WHERE art = ?1)",
                [h],
            )?;
            n += tx.execute(
                "UPDATE albums SET art = NULL, color_a = NULL, color_b = NULL WHERE art = ?1",
                [h],
            )?;
        }
        tx.commit()?;
        Ok(n)
    }

    /// Cached analysis JSON, if it's current for this version and file.
    pub fn analysis(&self, id: i64, version: u32) -> Option<String> {
        self.c()
            .query_row(
                "SELECT a.json FROM analysis a JOIN tracks t ON t.id = a.track_id
                 WHERE a.track_id = ?1 AND a.version = ?2 AND a.duration_ms = t.duration_ms",
                rusqlite::params![id, version],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn save_analysis(&self, id: i64, version: u32, json: &str) -> Result<()> {
        self.c().execute(
            "INSERT OR REPLACE INTO analysis(track_id, version, duration_ms, json)
             SELECT ?1, ?2, duration_ms, ?3 FROM tracks WHERE id = ?1",
            rusqlite::params![id, version, json],
        )?;
        Ok(())
    }

    // ---------- playlists ----------

    /// Track id for a file path, for M3U import.
    pub fn track_by_path(&self, path: &str) -> Option<i64> {
        self.c()
            .query_row(
                "SELECT id FROM tracks WHERE path = ?1 COLLATE NOCASE",
                [path],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn playlists(&self) -> Result<Vec<PlaylistDto>> {
        let c = self.c();
        let mut lists: Vec<PlaylistDto> = c
            .prepare("SELECT id, name, updated_at FROM playlists ORDER BY name COLLATE NOCASE")?
            .query_map([], |r| {
                Ok(PlaylistDto {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    updated_at: r.get(2)?,
                    track_ids: Vec::new(),
                    missing: 0,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut q = c.prepare(
            // A hidden copy plays as the copy that's listed.
            "SELECT COALESCE(t.dup_of, t.id) FROM playlist_items i LEFT JOIN tracks t ON t.path = i.path
             WHERE i.playlist_id = ?1 ORDER BY i.pos",
        )?;
        for l in &mut lists {
            for id in q.query_map([l.id], |r| r.get::<_, Option<i64>>(0))? {
                match id? {
                    // Two copies of one song (NAS and Plex) are listed once.
                    Some(id) if l.track_ids.contains(&id) => {}
                    Some(id) => l.track_ids.push(id),
                    None => l.missing += 1,
                }
            }
        }
        Ok(lists)
    }

    pub fn create_playlist(&self, name: &str) -> Result<i64> {
        let c = self.c();
        c.execute(
            "INSERT INTO playlists(name, created_at, updated_at) VALUES(?1, ?2, ?2)",
            params![name, now()],
        )?;
        Ok(c.last_insert_rowid())
    }

    pub fn rename_playlist(&self, id: i64, name: &str) -> Result<()> {
        self.c().execute(
            "UPDATE playlists SET name = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, name, now()],
        )?;
        Ok(())
    }

    pub fn delete_playlist(&self, id: i64) -> Result<()> {
        self.c()
            .execute("DELETE FROM playlists WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Appends songs not already in the playlist; returns how many were added.
    pub fn add_to_playlist(&self, id: i64, track_ids: &[i64]) -> Result<usize> {
        let mut c = self.c();
        let tx = c.transaction()?;
        let mut added = 0;
        {
            let mut next: i64 = tx.query_row(
                "SELECT COALESCE(MAX(pos) + 1, 0) FROM playlist_items WHERE playlist_id = ?1",
                [id],
                |r| r.get(0),
            )?;
            let mut ins = tx.prepare(
                "INSERT INTO playlist_items(playlist_id, pos, path)
                 SELECT ?1, ?2, t.path FROM tracks t WHERE t.id = ?3 AND NOT EXISTS
                   (SELECT 1 FROM playlist_items i WHERE i.playlist_id = ?1 AND i.path = t.path)",
            )?;
            for &t in track_ids {
                let n = ins.execute(params![id, next, t])?;
                next += n as i64;
                added += n;
            }
            tx.execute(
                "UPDATE playlists SET updated_at = ?2 WHERE id = ?1",
                params![id, now()],
            )?;
        }
        tx.commit()?;
        Ok(added)
    }

    /// Replaces the order of a playlist's available songs (after a move or a
    /// removal). Songs that are offline keep their place at the end.
    pub fn set_playlist(&self, id: i64, track_ids: &[i64]) -> Result<()> {
        let mut c = self.c();
        let tx = c.transaction()?;
        {
            let mut paths: Vec<String> = Vec::with_capacity(track_ids.len());
            let mut path_of = tx.prepare("SELECT path FROM tracks WHERE id = ?1")?;
            for &t in track_ids {
                if let Some(p) = path_of.query_row([t], |r| r.get(0)).optional()? {
                    paths.push(p);
                }
            }
            let offline: Vec<String> = tx
                .prepare(
                    "SELECT i.path FROM playlist_items i WHERE i.playlist_id = ?1
                     AND NOT EXISTS (SELECT 1 FROM tracks t WHERE t.path = i.path) ORDER BY i.pos",
                )?
                .query_map([id], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            tx.execute("DELETE FROM playlist_items WHERE playlist_id = ?1", [id])?;
            let mut ins = tx
                .prepare("INSERT INTO playlist_items(playlist_id, pos, path) VALUES(?1, ?2, ?3)")?;
            for (pos, p) in paths.iter().chain(offline.iter()).enumerate() {
                ins.execute(params![id, pos as i64, p])?;
            }
            tx.execute(
                "UPDATE playlists SET updated_at = ?2 WHERE id = ?1",
                params![id, now()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// File paths of a playlist in order, for M3U export.
    pub fn playlist_paths(&self, id: i64) -> Result<Vec<(String, String, String, f64)>> {
        Ok(self
            .c()
            .prepare(
                "SELECT i.path, COALESCE(t.artist, ''), COALESCE(t.title, ''),
                        COALESCE(t.duration_ms, 0) / 1000.0
                 FROM playlist_items i LEFT JOIN tracks t ON t.path = i.path
                 WHERE i.playlist_id = ?1 ORDER BY i.pos",
            )?
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn mark_played(&self, id: i64) -> Result<()> {
        self.c().execute(
            "UPDATE tracks SET play_count = play_count + 1, last_played = ?2 WHERE id = ?1",
            params![id, now()],
        )?;
        Ok(())
    }

    pub fn setting(&self, key: &str) -> Option<String> {
        self.c()
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_setting(&self, key: &str, value: &str) {
        let _ = self.c().execute(
            "INSERT INTO settings(key, value) VALUES(?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(path: &str, title: &str) -> TrackRecord {
        TrackRecord {
            path: path.into(),
            mtime: 0,
            size: 0,
            title: title.into(),
            artist: "Artist".into(),
            album_artist: "Artist".into(),
            album: "Album".into(),
            genre: "Pop".into(),
            year: None,
            track_no: None,
            disc_no: None,
            duration_ms: 1000,
            has_lyrics: false,
            is_video: false,
            art: None,
            server_path: None,
            tempo_tag: None,
        }
    }

    #[test]
    fn folders_list_one_level_with_counts() {
        let db = Db::open(Path::new(":memory:")).unwrap();
        let src = db.add_source(r"Z:\Music").unwrap();
        let recs = [
            rec(r"Z:\Music\loose.mp3", "Loose"),
            rec(r"Z:\Music\Abba\Gold\01.mp3", "G1"),
            rec(r"Z:\Music\Abba\Gold\02.mp3", "G2"),
            rec(r"Z:\Music\Abba\live.mp3", "Live"),
            rec(r"Z:\Music\Mix\set.flac#cue=2-1000-2000", "Cue2"),
            rec(r"Z:\Music\Mix\set.flac#cue=1-0-1000", "Cue1"),
            rec(r"Z:\Musical\other.mp3", "Other"),
        ];
        db.write_batch(src, &recs, &[]).unwrap();
        let title = |id: i64| db.tracks().unwrap().into_iter().find(|t| t.id == id).unwrap().title;

        let top = db.browse_folder(r"Z:\Music\").unwrap();
        let names: Vec<_> = top.folders.iter().map(|f| (f.name.as_str(), f.count)).collect();
        assert_eq!(names, vec![("Abba", 3), ("Mix", 2)]);
        assert_eq!(top.track_ids.iter().map(|&i| title(i)).collect::<Vec<_>>(), vec!["Loose"]);
        assert_eq!(top.all_ids.len(), 6, "a sibling folder with the same prefix is not inside");

        let abba = db.browse_folder(&top.folders[0].path).unwrap();
        assert_eq!(abba.folders[0].name, "Gold");
        assert_eq!(abba.track_ids.iter().map(|&i| title(i)).collect::<Vec<_>>(), vec!["Live"]);

        let mix = db.browse_folder(r"Z:\Music\Mix").unwrap();
        assert!(mix.folders.is_empty());
        assert_eq!(mix.track_ids.iter().map(|&i| title(i)).collect::<Vec<_>>(), vec!["Cue1", "Cue2"]);
    }

    #[test]
    fn tempos_saved_in_files_count_as_measured() {
        let db = Db::open(Path::new(":memory:")).unwrap();
        let src = db.add_source("C:/music").unwrap();
        let v = crate::analysis::VERSION;
        let mut tagged = rec("C:/music/tagged.mp3", "Tagged");
        tagged.tempo_tag = Some(format!("128.00 c4.00 v{v}"));
        let mut old = rec("C:/music/old.mp3", "Old");
        old.tempo_tag = Some(format!("90.00 c4.00 v{}", v + 1)); // another version: not trusted
        let plain = rec("C:/music/plain.flac", "Plain");
        let cue = rec("C:/music/set.flac#cue=1-0-1000", "Cue");
        db.write_batch(src, &[tagged, old, plain, cue], &[]).unwrap();
        let id = |t: &str| db.tracks().unwrap().into_iter().find(|x| x.title == t).unwrap().id;

        assert_eq!(db.tempo(id("Tagged")), Some(crate::mix::Tempo { bpm: 128.0, confidence: 4.0 }));
        assert_eq!(db.tempo(id("Old")), None);
        let (todo, _) = db.unanalysed_tracks(&[], 10);
        assert!(!todo.contains(&id("Tagged")), "a saved tempo needn't be measured");
        assert!(todo.contains(&id("Old")) && todo.contains(&id("Plain")));
        assert_eq!(db.analysed_bpms().get(&id("Tagged")), Some(&Some(128.0)));

        // A file the tag came from is already done; a measured one is next.
        let a = crate::analysis::Analysis { version: v, bpm: 125.0, confidence: 3.0, beats: vec![], downbeats: vec![], sections: vec![] };
        for t in ["Tagged", "Plain", "Cue"] {
            db.save_analysis(id(t), v, &serde_json::to_string(&a).unwrap()).unwrap();
        }
        let next: Vec<i64> = db.tempos_to_save(&[], 10).into_iter().map(|(i, _, _)| i).collect();
        assert_eq!(next, vec![id("Plain")], "not the tagged file, not a cue track");
        db.saved_tempo(id("Plain"), &format!("125.00 c3.00 v{v}"), v as i64, 0, 0);
        assert!(db.tempos_to_save(&[], 10).is_empty());
        // A rescan of the unchanged file keeps it done.
        let mut plain = rec("C:/music/plain.flac", "Plain");
        plain.tempo_tag = Some(format!("125.00 c3.00 v{v}"));
        db.write_batch(src, &[plain], &[]).unwrap();
        assert!(db.tempos_to_save(&[], 10).is_empty());
    }

    #[test]
    fn copies_of_an_album_list_the_best_one() {
        let db = Db::open(Path::new(":memory:")).unwrap();
        let nas = db.add_source(r"\\nas\music").unwrap();
        let plex = db.add_source("plex://server/library/sections/1").unwrap();
        let local = db.add_source(r"C:\Music").unwrap();
        let song = |path: &str, title: &str, ms: i64| {
            let mut r = rec(path, title);
            r.duration_ms = ms;
            r
        };
        db.write_batch(plex, &[song("plex://server/library/parts/1/file.mp3", "El Niño", 236_500), song("plex://server/library/parts/2/file.mp3", "Other", 200_000)], &[]).unwrap();
        db.write_batch(nas, &[song(r"\\nas\music\a\01 El Niño.mp3", "El Niño", 236_300)], &[]).unwrap();
        // A different edit (well over 2 s longer) stays as its own song.
        db.write_batch(local, &[song(r"C:\Music\a\El Niño (Extended).mp3", "El Niño", 300_000)], &[]).unwrap();
        db.prune_albums().unwrap();
        let listed: Vec<(String, f64)> = db.tracks().unwrap().into_iter().map(|t| (t.title, t.duration)).collect();
        assert_eq!(listed.len(), 3, "{listed:?}");
        let id_of = |p: &str| db.c().query_row("SELECT id FROM tracks WHERE path = ?1", [p], |r| r.get::<_, i64>(0)).unwrap();
        let shown: Vec<i64> = db.tracks().unwrap().into_iter().map(|t| t.id).collect();
        assert!(shown.contains(&id_of(r"\\nas\music\a\01 El Niño.mp3")), "the NAS copy beats Plex");
        assert!(!shown.contains(&id_of("plex://server/library/parts/1/file.mp3")));
        assert_eq!(db.albums().unwrap().iter().map(|a| a.track_count).sum::<i64>(), 3);
        // The NAS switched off: the Plex copy stands in, and steps back when it returns.
        let plex_copy = id_of("plex://server/library/parts/1/file.mp3");
        assert!(db.set_source_offline(nas, true).unwrap());
        db.mark_duplicates().unwrap();
        assert!(db.tracks().unwrap().iter().any(|t| t.id == plex_copy));
        db.set_source_offline(nas, false).unwrap();
        db.mark_duplicates().unwrap();
        assert!(!db.tracks().unwrap().iter().any(|t| t.id == plex_copy));
        // Losing the NAS brings the Plex copy back.
        db.remove_source(nas).unwrap();
        let shown: Vec<i64> = db.tracks().unwrap().into_iter().map(|t| t.id).collect();
        assert!(shown.contains(&id_of("plex://server/library/parts/1/file.mp3")));
    }

    #[test]
    fn auto_dj_skips_copies_of_songs_it_avoids() {
        let db = Db::open(Path::new(":memory:")).unwrap();
        let src = db.add_source("C:/music").unwrap();
        db.write_batch(src, &[rec("C:/music/00s/adagio.mp3", "Adagio"), rec("C:/music/Trance/adagio.mp3", "adagio"), rec("C:/music/b.mp3", "Other")], &[]).unwrap();
        let id = |p: &str| db.tracks().unwrap().into_iter().find(|t| t.title == p).unwrap().id;
        let playing = id("Adagio");
        for _ in 0..20 {
            assert_eq!(db.random_track(None, &[playing]).unwrap(), Some(id("Other")));
            assert_eq!(db.random_tracks(None, &[playing], 5).unwrap(), vec![id("Other")]);
        }
    }

    #[test]
    fn loudness_survives_rescans_until_the_file_changes() {
        let db = Db::open(Path::new(":memory:")).unwrap();
        let src = db.add_source("C:/music").unwrap();
        db.write_batch(src, &[rec("C:/music/a.mp3", "A")], &[]).unwrap();
        let id = db.tracks().unwrap()[0].id;
        assert_eq!(db.loudness(id), None);
        db.set_loudness(id, -9.5, 0.98);
        db.write_batch(src, &[rec("C:/music/a.mp3", "A")], &[]).unwrap();
        assert_eq!(db.loudness(id), Some((-9.5, 0.98)), "same file: kept");
        let changed = TrackRecord { mtime: 5, ..rec("C:/music/a.mp3", "A") };
        db.write_batch(src, &[changed], &[]).unwrap();
        assert_eq!(db.loudness(id), None, "file changed: measured again");
    }

    #[test]
    fn plex_songs_browse_by_their_folders_on_the_server() {
        let db = Db::open(Path::new(":memory:")).unwrap();
        let source = "plex://abc/3";
        let src = db.add_source(source).unwrap();
        let on = |key: &str, file: &str, title: &str| TrackRecord {
            server_path: Some(file.into()),
            ..rec(&format!("plex://abc/library/parts/{key}/file.flac"), title)
        };
        let recs = [
            on("1", r"D:\Media\Music\Abba\Gold\01.flac", "G1"),
            on("2", r"D:\Media\Music\Abba\Gold\02.flac", "G2"),
            on("3", r"D:\Media\Music\Abba\live.flac", "Live"),
            on("4", r"D:\Media\Music\Moby\Play\01.flac", "P1"),
        ];
        db.write_batch(src, &recs, &[]).unwrap();
        let title = |id: i64| db.tracks().unwrap().into_iter().find(|t| t.id == id).unwrap().title;

        let top = db.browse_folder(&format!("{source}::")).unwrap();
        let names: Vec<_> = top.folders.iter().map(|f| (f.name.as_str(), f.count)).collect();
        assert_eq!(names, vec![("Abba", 3), ("Moby", 1)], "starts below the folder every file shares");
        assert!(top.track_ids.is_empty());
        assert_eq!(top.all_ids.len(), 4);

        let abba = db.browse_folder(&top.folders[0].path).unwrap();
        assert_eq!(top.folders[0].path, "plex://abc/3::Abba");
        assert_eq!(abba.folders.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), vec!["Gold"]);
        assert_eq!(abba.track_ids.iter().map(|&i| title(i)).collect::<Vec<_>>(), vec!["Live"]);

        let gold = db.browse_folder(&abba.folders[0].path).unwrap();
        assert_eq!(gold.track_ids.iter().map(|&i| title(i)).collect::<Vec<_>>(), vec!["G1", "G2"]);
    }

    #[test]
    fn playlists_keep_songs_through_rescans_and_outages() {
        let db = Db::open(Path::new(":memory:")).unwrap();
        let src = db.add_source("C:/music").unwrap();
        let recs = [
            rec("C:/music/a.mp3", "A"),
            rec("C:/music/b.mp3", "B"),
            rec("C:/music/c.mp3", "C"),
        ];
        db.write_batch(src, &recs, &[]).unwrap();
        let id_of = |t: &str| {
            db.tracks()
                .unwrap()
                .into_iter()
                .find(|x| x.title == t)
                .unwrap()
                .id
        };
        let (a, b, c) = (id_of("A"), id_of("B"), id_of("C"));

        let pl = db.create_playlist("Party").unwrap();
        assert_eq!(
            db.add_to_playlist(pl, &[a, b, a]).unwrap(),
            2,
            "duplicates are skipped"
        );
        assert_eq!(db.add_to_playlist(pl, &[c]).unwrap(), 1);
        assert_eq!(db.playlists().unwrap()[0].track_ids, vec![a, b, c]);

        // B goes offline: hidden, not forgotten; reordering keeps it.
        db.write_batch(src, &[], &[b]).unwrap();
        let l = &db.playlists().unwrap()[0];
        assert_eq!((l.track_ids.clone(), l.missing), (vec![a, c], 1));
        db.set_playlist(pl, &[c, a]).unwrap();

        // B comes back under a new id and reappears.
        db.write_batch(src, &[rec("C:/music/b.mp3", "B")], &[])
            .unwrap();
        let b2 = id_of("B");
        assert_ne!(b, b2);
        let l = &db.playlists().unwrap()[0];
        assert_eq!((l.track_ids.clone(), l.missing), (vec![c, a, b2], 0));

        db.set_playlist(pl, &[a]).unwrap();
        assert_eq!(db.playlists().unwrap()[0].track_ids, vec![a]);
        assert_eq!(db.track_by_path("c:/MUSIC/c.mp3"), Some(c));
        db.delete_playlist(pl).unwrap();
        assert!(db.playlists().unwrap().is_empty());
    }
}
