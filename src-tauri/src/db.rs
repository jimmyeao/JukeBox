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
pub struct SourceDto {
    pub id: i64,
    pub path: String,
    pub track_count: i64,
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
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn c(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---------- sources ----------

    pub fn sources(&self) -> Result<Vec<SourceDto>> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT s.id, s.path, (SELECT COUNT(*) FROM tracks t WHERE t.source_id = s.id)
             FROM sources s ORDER BY s.path",
        )?;
        let rows = st.query_map([], |r| {
            Ok(SourceDto {
                id: r.get(0)?,
                path: r.get(1)?,
                track_count: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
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
                    disc_no, year, genre, duration_ms, has_lyrics, is_video, added_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)
                 ON CONFLICT(path) DO UPDATE SET
                    mtime=excluded.mtime, size=excluded.size, title=excluded.title,
                    artist=excluded.artist, album_id=excluded.album_id, track_no=excluded.track_no,
                    disc_no=excluded.disc_no, year=excluded.year, genre=excluded.genre,
                    duration_ms=excluded.duration_ms, has_lyrics=excluded.has_lyrics,
                    is_video=excluded.is_video",
                params![
                    source_id, r.path, r.mtime, r.size, r.title, r.artist, album_id, r.track_no,
                    r.disc_no, r.year, r.genre, r.duration_ms, r.has_lyrics, r.is_video, ts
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
        Ok(())
    }

    // ---------- reads ----------

    pub fn albums(&self) -> Result<Vec<AlbumDto>> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT a.id, a.title, a.artist, a.year,
               (SELECT t.genre FROM tracks t WHERE t.album_id = a.id
                  GROUP BY t.genre ORDER BY COUNT(*) DESC LIMIT 1),
               a.art, a.color_a, a.color_b,
               (SELECT MIN(t.added_at) FROM tracks t WHERE t.album_id = a.id),
               (SELECT COUNT(*) FROM tracks t WHERE t.album_id = a.id)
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
             FROM tracks ORDER BY artist COLLATE NOCASE, album_id, disc_no, track_no, title",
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
    pub fn random_track(&self, genre: Option<&str>, avoid: &[i64]) -> Result<Option<i64>> {
        let c = self.c();
        let avoid_sql = avoid
            .iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let not_in = if avoid_sql.is_empty() {
            String::new()
        } else {
            format!("AND id NOT IN ({avoid_sql})")
        };
        if let Some(g) = genre {
            let q = format!(
                "SELECT id FROM tracks WHERE genre = ?1 AND is_video = 0 {not_in} ORDER BY RANDOM() LIMIT 1"
            );
            if let Some(id) = c.query_row(&q, [g], |r| r.get(0)).optional()? {
                return Ok(Some(id));
            }
        }
        let q =
            format!("SELECT id FROM tracks WHERE is_video = 0 {not_in} ORDER BY RANDOM() LIMIT 1");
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

    /// Every word must match title, artist or album (case-insensitive).
    pub fn search(&self, q: &str, limit: usize) -> Result<Vec<TrackInfo>> {
        let words: Vec<String> = q
            .split_whitespace()
            .take(6)
            .map(|w| format!("%{}%", w.replace(['%', '_'], "")))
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
