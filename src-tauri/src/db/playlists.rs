use super::*;

impl Db {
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
        let c = self.reader();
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
            let mut seen = std::collections::HashSet::new();
            for id in q.query_map([l.id], |r| r.get::<_, Option<i64>>(0))? {
                match id? {
                    // Two copies of one song (NAS and Plex) are listed once.
                    Some(id) if !seen.insert(id) => {}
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
}
