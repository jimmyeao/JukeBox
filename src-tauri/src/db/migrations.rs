const SCHEMA: &str = r#"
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
CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
-- MusicBrainz look-ups already made (hits and misses), so re-runs are cheap.
CREATE TABLE IF NOT EXISTS mb_artist(
  name TEXT PRIMARY KEY,
  mbid TEXT,
  genre TEXT,
  checked_at INTEGER NOT NULL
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

const TRACKS: &str = r#"
CREATE TABLE IF NOT EXISTS tracks(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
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
  added_at INTEGER NOT NULL,
  server_path TEXT, loudness REAL, peak REAL, dup_of INTEGER, tempo_tag TEXT, tempo_saved INTEGER
);
CREATE INDEX IF NOT EXISTS tracks_album ON tracks(album_id);
CREATE INDEX IF NOT EXISTS tracks_genre ON tracks(genre);
CREATE INDEX IF NOT EXISTS tracks_source ON tracks(source_id);
 "#;

pub(super) fn migrate(db: &mut rusqlite::Connection) -> anyhow::Result<()> {
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let version: u32 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
    anyhow::ensure!(version <= 1, "This library requires a newer JukeBox");
    if version == 0 {
        upgrade_v1(&tx)?;
        tx.pragma_update(None, "user_version", 1)?;
    }
    tx.commit()?;
    Ok(())
}

// Pre-versioned libraries have several different column orders. Copy by
// name and preserve IDs. Never let an old queued ID refer to a new song.
fn upgrade_v1(tx: &rusqlite::Transaction<'_>) -> anyhow::Result<()> {
    tx.execute_batch(SCHEMA)?;
    if !tx
        .prepare("SELECT 1 FROM pragma_table_info('sources') WHERE name='offline'")?
        .exists([])?
    {
        tx.execute_batch("ALTER TABLE sources ADD COLUMN offline INTEGER NOT NULL DEFAULT 0")?;
    }
    // The legacy analysis cache has no file stamp, so cannot be trusted.
    tx.execute_batch("DROP TABLE IF EXISTS analysis")?;
    let legacy = tx
        .prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='tracks'")?
        .exists([])?;
    if legacy {
        for (column, kind) in [
            ("server_path", "TEXT"),
            ("loudness", "REAL"),
            ("peak", "REAL"),
            ("dup_of", "INTEGER"),
            ("tempo_tag", "TEXT"),
            ("tempo_saved", "INTEGER"),
        ] {
            if !tx
                .prepare("SELECT 1 FROM pragma_table_info('tracks') WHERE name=?1")?
                .exists([column])?
            {
                tx.execute_batch(&format!("ALTER TABLE tracks ADD COLUMN {column} {kind}"))?;
                if column == "server_path" {
                    tx.execute_batch("UPDATE tracks SET mtime=-1 WHERE path LIKE 'plex://%'")?;
                }
            }
        }
        tx.execute_batch(
            "ALTER TABLE tracks RENAME TO legacy_tracks;
            DROP INDEX IF EXISTS tracks_album;
            DROP INDEX IF EXISTS tracks_genre;
            DROP INDEX IF EXISTS tracks_source;",
        )?;
    }
    tx.execute_batch(TRACKS)?;
    if legacy {
        let columns = "id, source_id, path, mtime, size, title, artist, album_id, track_no, disc_no, year, genre, duration_ms, has_lyrics, is_video, play_count, last_played, added_at, server_path, loudness, peak, dup_of, tempo_tag, tempo_saved";
        tx.execute_batch(&format!(
            "INSERT INTO tracks ({columns}) SELECT {columns} FROM legacy_tracks;
            DROP TABLE legacy_tracks;"
        ))?;
    }
    tx.execute_batch(
        "CREATE TABLE analysis(
          track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
          version INTEGER NOT NULL, duration_ms INTEGER NOT NULL, json TEXT NOT NULL
        );
        CREATE INDEX playlist_by_path ON playlist_items(playlist_id,path);",
    )?;
    Ok(())
}
