//! SQLite library store. Batch writes and long snapshot reads use separate WAL connections.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

pub struct Db {
    conn: Mutex<Connection>,
    reader: Option<Mutex<Connection>>,
    reconcile: Mutex<()>,
    copies: Mutex<Arc<HashMap<i64, i64>>>,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "Playlist"))]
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

#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "Source"))]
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
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "Folder"))]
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
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct FolderListing {
    pub folders: Vec<FolderDto>,
    pub track_ids: Vec<i64>,
    pub all_ids: Vec<i64>,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "Album"))]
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

#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "Track"))]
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

// Shared by phone search, suggestions, and both Auto-DJ modes.
const PLAYABLE: &str =
    "t.is_video=0 AND t.dup_of IS NULL AND t.source_id IN (SELECT id FROM sources WHERE offline=0)";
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
    let ids = avoid
        .iter()
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(",");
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
    let lossless = if path.to_lowercase().ends_with(".flac") {
        0
    } else {
        1
    };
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

#[derive(Debug, PartialEq)]
pub struct TrackFile {
    pub id: i64,
    pub path: String,
    pub mtime: i64,
    pub size: i64,
}

impl TrackFile {
    fn row(r: &rusqlite::Row) -> rusqlite::Result<Self> {
        Ok(Self {
            id: r.get(0)?,
            path: r.get(1)?,
            mtime: r.get(2)?,
            size: r.get(3)?,
        })
    }
}

mod analysis_cache;
mod migrations;
mod playlists;

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        let mut conn = Connection::open(path)?;
        migrations::migrate(&mut conn)?;
        let reader = if path == Path::new(":memory:") {
            None
        } else {
            Some(Mutex::new(Connection::open_with_flags(
                path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?))
        };
        let db = Self {
            conn: Mutex::new(conn),
            reader,
            reconcile: Mutex::default(),
            copies: Mutex::default(),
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
        // Serialize reconciliation passes while keeping SQLite available
        // to the player and scanner during the CPU-intensive grouping.
        let _guard = self.reconcile.lock().unwrap_or_else(|e| e.into_inner());
        struct CopyRow {
            id: i64,
            album: i64,
            title: String,
            artist: String,
            ms: i64,
            path: String,
            size: i64,
            listed: Option<i64>,
            offline: bool,
        }
        let rows: Vec<CopyRow> = {
            let c = self.reader();
            let mut st = c.prepare(
                "SELECT t.id, t.album_id, t.title, t.artist, t.duration_ms, t.path, t.size, t.dup_of, s.offline
                 FROM tracks t JOIN sources s ON s.id = t.source_id WHERE t.is_video = 0",
            )?;
            let rows = st.query_map([], |r| {
                Ok(CopyRow {
                    id: r.get(0)?,
                    album: r.get(1)?,
                    title: r.get(2)?,
                    artist: r.get(3)?,
                    ms: r.get(4)?,
                    path: r.get(5)?,
                    size: r.get(6)?,
                    listed: r.get(7)?,
                    offline: r.get(8)?,
                })
            })?;
            rows.collect::<Result<_, _>>()?
        };
        let fold = |s: &str| {
            s.chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect::<String>()
        };
        let mut groups: HashMap<(i64, String, String), Vec<usize>> = HashMap::new();
        for (i, r) in rows.iter().enumerate() {
            groups
                .entry((r.album, fold(&r.title), fold(&r.artist)))
                .or_default()
                .push(i);
        }
        let mut want: HashMap<i64, Option<i64>> = rows.iter().map(|r| (r.id, None)).collect();
        for mut g in groups.into_values().filter(|g| g.len() > 1) {
            // A copy that can't be reached right now (NAS off) comes last.
            g.sort_by_key(|&i| {
                (
                    rows[i].offline,
                    copy_rank(&rows[i].path, rows[i].size, rows[i].id),
                )
            });
            let mut kept: Vec<usize> = Vec::new();
            for i in g {
                match kept
                    .iter()
                    .find(|&&k| (rows[k].ms - rows[i].ms).abs() <= 2000)
                {
                    Some(&k) => {
                        want.insert(rows[i].id, Some(rows[k].id));
                    }
                    None => kept.push(i),
                }
            }
        }
        let hidden = want.values().filter(|v| v.is_some()).count();
        let changed: Vec<(i64, Option<i64>)> = rows
            .iter()
            .filter(|r| want[&r.id] != r.listed)
            .map(|r| (r.id, want[&r.id]))
            .collect();
        if !changed.is_empty() {
            let mut c = self.c();
            let tx = c.transaction()?;
            {
                let mut st = tx.prepare("UPDATE tracks SET dup_of = ?2 WHERE id = ?1")?;
                for (id, d) in &changed {
                    st.execute(params![id, d])?;
                }
            }
            tx.commit()?;
            log::info!(
                "duplicates: {hidden} copies hidden ({} changed)",
                changed.len()
            );
        }
        let aliases = want
            .into_iter()
            .filter_map(|(id, to)| to.map(|copy| (id, copy)))
            .collect();
        *self.copies.lock().unwrap_or_else(|e| e.into_inner()) = Arc::new(aliases);
        Ok(hidden)
    }

    fn c(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn reader(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.reader
            .as_ref()
            .unwrap_or(&self.conn)
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    // ---------- sources ----------

    /// Record whether a source could be reached; true if that changed.
    pub fn set_source_offline(&self, id: i64, offline: bool) -> Result<bool> {
        let n = self.c().execute(
            "UPDATE sources SET offline = ?2 WHERE id = ?1 AND offline != ?2",
            params![id, offline],
        )?;
        if n > 0 {
            log::info!(
                "source {id} is {}",
                if offline { "offline" } else { "back online" }
            );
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
        let sep = if dir.contains('\\') || !dir.contains('/') {
            '\\'
        } else {
            '/'
        };
        let prefix = format!("{}{}", dir.trim_end_matches(['\\', '/']), sep);
        let upper = format!("{}{}", &prefix[..prefix.len() - 1], (sep as u8 + 1) as char);
        let c = self.c();
        let mut st = c.prepare(
            "SELECT id, path, COALESCE(disc_no, 0), COALESCE(track_no, 0)
             FROM tracks WHERE path >= ?1 AND path < ?2",
        )?;
        let mut rows: Vec<(i64, String, i64, i64)> = st
            .query_map(params![prefix, upper], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<Result<_, _>>()?;
        // File order; tracks cut from one file (cue sheets) by their numbers.
        let file = |p: &str| p.split("#cue=").next().unwrap_or(p).to_lowercase();
        rows.sort_by(|a, b| {
            file(&a.1)
                .cmp(&file(&b.1))
                .then(a.2.cmp(&b.2))
                .then(a.3.cmp(&b.3))
        });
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
        Ok(FolderListing {
            folders,
            track_ids,
            all_ids,
        })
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
            .query_map([source], |r| {
                Ok((
                    r.get(0)?,
                    r.get::<_, String>(1)?.replace('\\', "/"),
                    r.get(2)?,
                    r.get(3)?,
                ))
            })?
            .collect::<Result<_, _>>()?;
        // The folder every file shares.
        let mut common: &str = rows.first().map(|r| r.1.as_str()).unwrap_or("");
        for r in &rows {
            let n = common
                .char_indices()
                .zip(r.1.chars())
                .take_while(|((_, a), b)| a == b)
                .count();
            common = &common[..common
                .char_indices()
                .nth(n)
                .map_or(common.len(), |(i, _)| i)];
        }
        let base = common.rfind('/').map_or(0, |i| i + 1);
        let rel = rel.trim_matches('/');
        let want = if rel.is_empty() {
            String::new()
        } else {
            format!("{}/", rel.to_lowercase())
        };
        rows.sort_by(|a, b| {
            a.1.to_lowercase()
                .cmp(&b.1.to_lowercase())
                .then(a.2.cmp(&b.2))
                .then(a.3.cmp(&b.3))
        });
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
                        let sub = if rel.is_empty() {
                            name.to_string()
                        } else {
                            format!("{rel}/{name}")
                        };
                        folders.push(FolderDto {
                            name: name.to_string(),
                            path: format!("{source}::{sub}"),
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
        Ok(FolderListing {
            folders,
            track_ids,
            all_ids,
        })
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
        let mut invalidate = tx.prepare_cached(
            "DELETE FROM analysis WHERE track_id = (SELECT id FROM tracks WHERE path=?1
                AND (mtime<>?2 OR size<>?3 OR duration_ms<>?4))",
        )?;
        for r in recs {
            invalidate.execute(params![r.path, r.mtime, r.size, r.duration_ms])?;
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
        drop(invalidate);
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

    pub fn snapshot(&self, after: Option<i64>) -> Result<(Vec<AlbumDto>, Vec<TrackDto>)> {
        let mut c = self.reader();
        let tx = c.transaction()?;
        let tracks = Self::read_tracks(&tx, after.unwrap_or(0))?;
        let albums = if after.is_some() && tracks.is_empty() {
            Vec::new()
        } else {
            Self::read_albums(&tx, after)?
        };
        tx.commit()?;
        Ok((albums, tracks))
    }

    #[cfg(test)]
    pub fn albums(&self) -> Result<Vec<AlbumDto>> {
        Self::read_albums(&self.reader(), None)
    }

    fn read_albums(c: &Connection, after: Option<i64>) -> Result<Vec<AlbumDto>> {
        let mut st = c.prepare(
            "SELECT a.id, a.title, a.artist, a.year,
               (SELECT t.genre FROM tracks t WHERE t.album_id = a.id AND t.dup_of IS NULL
                  GROUP BY t.genre ORDER BY COUNT(*) DESC LIMIT 1),
               a.art, a.color_a, a.color_b,
               (SELECT MIN(t.added_at) FROM tracks t WHERE t.album_id = a.id),
               (SELECT COUNT(*) FROM tracks t WHERE t.album_id = a.id AND t.dup_of IS NULL)
             FROM albums a WHERE ?1 IS NULL OR a.id IN
              (SELECT album_id FROM tracks WHERE id>?1 AND dup_of IS NULL)",
        )?;
        let rows = st.query_map([after], |r| {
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

    #[cfg(test)]
    pub fn tracks(&self) -> Result<Vec<TrackDto>> {
        Self::read_tracks(&self.reader(), 0)
    }

    fn read_tracks(c: &Connection, after: i64) -> Result<Vec<TrackDto>> {
        let mut st = c.prepare(
            "SELECT id, title, artist, album_id, genre, year, track_no, disc_no, duration_ms,
                    has_lyrics, is_video, play_count, added_at
             FROM tracks WHERE dup_of IS NULL AND id>?1
             ORDER BY artist COLLATE NOCASE, album_id, disc_no, track_no, title",
        )?;
        let rows = st.query_map([after], |r| {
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

    pub fn track_is_video(&self, id: i64) -> bool {
        self.c()
            .query_row("SELECT is_video FROM tracks WHERE id = ?1", [id], |r| {
                r.get::<_, bool>(0)
            })
            .unwrap_or(false)
    }

    // Use a single consistent mapping for every item of a queue snapshot.
    pub fn copy_resolver(&self) -> impl Fn(i64) -> i64 + use<> {
        let copies = self
            .copies
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        move |id| copies.get(&id).copied().unwrap_or(id)
    }

    pub fn listed_copy(&self, id: i64) -> i64 {
        self.copy_resolver()(id)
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
        let c = self.reader();
        let not_in = avoid_clause(avoid);
        let mut out: Vec<i64> = Vec::new();
        if let Some(g) = genre {
            let q = format!(
                "SELECT id FROM tracks t WHERE genre = ?1 AND {PLAYABLE} {not_in} ORDER BY RANDOM() LIMIT {n}"
            );
            let mut st = c.prepare(&q)?;
            out.extend(
                st.query_map([g], |r| r.get::<_, i64>(0))?
                    .filter_map(|x| x.ok()),
            );
        }
        if out.len() < n {
            let q = format!(
                "SELECT id FROM tracks t WHERE {PLAYABLE} {not_in} ORDER BY RANDOM() LIMIT {}",
                n - out.len()
            );
            let mut st = c.prepare(&q)?;
            for id in st
                .query_map([], |r| r.get::<_, i64>(0))?
                .filter_map(|x| x.ok())
            {
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        }
        Ok(out)
    }

    pub fn random_track(&self, genre: Option<&str>, avoid: &[i64]) -> Result<Option<i64>> {
        let c = self.reader();
        let not_in = avoid_clause(avoid);
        if let Some(g) = genre {
            let q = format!(
                "SELECT id FROM tracks t WHERE genre = ?1 AND {PLAYABLE} {not_in} ORDER BY RANDOM() LIMIT 1"
            );
            if let Some(id) = c.query_row(&q, [g], |r| r.get(0)).optional()? {
                return Ok(Some(id));
            }
        }
        let q =
            format!("SELECT id FROM tracks t WHERE {PLAYABLE} {not_in} ORDER BY RANDOM() LIMIT 1");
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
                    .map(|c| {
                        if "'\"`´‘’‚‛“”„-‐‑‒–—―".contains(c) {
                            '_'
                        } else {
                            c
                        }
                    })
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
            "{INFO_SELECT} WHERE {PLAYABLE} AND {cond}
             ORDER BY t.play_count DESC, t.artist COLLATE NOCASE, t.title COLLATE NOCASE LIMIT {limit}"
        );
        let c = self.reader();
        let mut st = c.prepare(&sql)?;
        let rows = st.query_map(rusqlite::params_from_iter(words.iter()), info_row)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Ideas for an empty search box: crowd favourites topped up with random picks.
    pub fn suggest(&self, limit: usize) -> Result<Vec<TrackInfo>> {
        let c = self.reader();
        let sql = format!(
            "SELECT * FROM (
               SELECT * FROM ({INFO_SELECT} WHERE {PLAYABLE} AND t.play_count > 0
                 ORDER BY t.play_count DESC LIMIT {half})
               UNION
               SELECT * FROM ({INFO_SELECT} WHERE {PLAYABLE} ORDER BY RANDOM() LIMIT {limit})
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
mod tests;
