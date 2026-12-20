use super::*;

impl Db {
    /// Every analysed song's tempo for sorting (None: analysed, no clear beat).
    pub fn analysed_bpms(&self) -> std::collections::HashMap<i64, Option<f64>> {
        let measured: Vec<_> = {
            let c = self.reader();
            let sql = "SELECT a.track_id, a.json FROM analysis a JOIN tracks t ON t.id=a.track_id
                     WHERE a.version=?1 AND a.duration_ms=t.duration_ms";
            let Ok(mut st) = c.prepare(sql) else {
                return Default::default();
            };
            let rows = st.query_map([crate::analysis::VERSION], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            });
            let Ok(rows) = rows else {
                return Default::default();
            };
            rows.flatten().collect()
        };
        let mut out: HashMap<i64, Option<f64>> = measured
            .into_iter()
            .filter_map(|(id, j)| {
                let a: crate::analysis::Analysis = serde_json::from_str(&j).ok()?;
                Some((id, crate::mix::sort_bpm(&a)))
            })
            .collect();
        // Tempos saved in files by another JukeBox.
        let c = self.reader();
        if let Ok(mut st) =
            c.prepare("SELECT id, tempo_tag FROM tracks WHERE tempo_tag IS NOT NULL")
            && let Ok(rows) =
                st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        {
            for (id, tag) in rows.filter_map(|r| r.ok()) {
                if let Some(t) = tag_tempo(&tag) {
                    out.entry(id).or_insert_with(|| crate::mix::sort_bpm(&t));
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
            .query_row("SELECT tempo_tag FROM tracks WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()
            .ok()
            .flatten()
            .flatten();
        tag_tempo(&tag?)
    }

    /// Measured songs whose tempo isn't in their file yet: (id, path, tempo).
    /// MP3 and FLAC files on disk or a share only; `skip` are busy for now.
    pub fn tempos_to_save(&self, skip: &[i64], n: usize) -> Vec<(TrackFile, crate::mix::Tempo)> {
        use crate::mix::HasTempo;
        let not_in = skip
            .iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let c = self.c();
        let q = format!(
            "SELECT t.id, t.path, t.mtime,t.size,a.json FROM tracks t
               JOIN analysis a ON a.track_id = t.id AND a.version = ?1 AND a.duration_ms = t.duration_ms
             WHERE t.source_id IN (SELECT id FROM sources WHERE offline=0) AND COALESCE(t.tempo_saved, 0) NOT IN (?1, -?1) AND t.is_video = 0
               AND t.path NOT LIKE 'plex://%' AND t.path NOT LIKE '%#cue=%'
               AND (lower(t.path) LIKE '%.mp3' OR lower(t.path) LIKE '%.flac')
               AND t.id NOT IN ({not_in})
             LIMIT {n}"
        );
        let Ok(mut st) = c.prepare(&q) else {
            return Vec::new();
        };
        let rows = st.query_map([crate::analysis::VERSION], |r| {
            Ok((TrackFile::row(r)?, r.get::<_, String>(4)?))
        });
        let Ok(rows) = rows else { return Vec::new() };
        rows.filter_map(|r| r.ok())
            .filter_map(|(file, j)| {
                let a: crate::analysis::Analysis = serde_json::from_str(&j).ok()?;
                Some((file, a.tempo()))
            })
            .collect()
    }

    /// A tempo is now in the file; its new time and size keep the next scan
    /// from treating it as changed.
    pub fn saved_tempo(&self, file: &TrackFile, tag: &str, version: i64, mtime: i64, size: i64) {
        let _ = self.c().execute(
            "UPDATE tracks SET tempo_tag = ?2, tempo_saved = ?3,
                    mtime = CASE WHEN ?4 > 0 THEN ?4 ELSE mtime END,
                    size = CASE WHEN ?5 > 0 THEN ?5 ELSE size END
             WHERE id=?1 AND path=?6 AND mtime=?7 AND size=?8",
            params![
                file.id, tag, version, mtime, size, file.path, file.mtime, file.size
            ],
        );
    }

    /// The file can't take a tempo (a check failed): don't try again.
    pub fn saved_tempo_failed(&self, file: &TrackFile, version: i64) {
        let _ = self.c().execute(
            "UPDATE tracks SET tempo_saved = ?2 WHERE id=?1 AND path=?3 AND mtime=?4 AND size=?5",
            params![file.id, -version, file.path, file.mtime, file.size],
        );
    }

    /// Songs with no current beat analysis (videos left out), and how many
    /// there are in all; `skip` are ones that failed this session.
    pub fn unanalysed_tracks(&self, skip: &[i64], n: usize) -> (Vec<i64>, usize) {
        let c = self.c();
        let not_in = skip
            .iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let filter = format!(
            "FROM tracks t LEFT JOIN analysis a
               ON a.track_id = t.id AND a.version = ?1 AND a.duration_ms = t.duration_ms
             WHERE a.track_id IS NULL AND {PLAYABLE} AND t.id NOT IN ({not_in})
               AND COALESCE(t.tempo_tag, '') NOT LIKE '% v' || ?1"
        );
        let v = crate::analysis::VERSION;
        let total = c
            .query_row(&format!("SELECT COUNT(*) {filter}"), [v], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap_or(0) as usize;
        let ids = c
            .prepare(&format!("SELECT t.id {filter} ORDER BY t.id LIMIT {n}"))
            .and_then(|mut st| {
                Ok(st
                    .query_map([v], |r| r.get::<_, i64>(0))?
                    .filter_map(|x| x.ok())
                    .collect())
            })
            .unwrap_or_default();
        (ids, total)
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

    pub fn analysis_file(&self, id: i64) -> Option<TrackFile> {
        self.c()
            .query_row(
                "SELECT id,path,mtime,size FROM tracks WHERE id=?1",
                [id],
                TrackFile::row,
            )
            .optional()
            .ok()
            .flatten()
    }

    // A scan can finish while a background decoder is still analysing an old file.
    pub fn save_analysis(&self, file: &TrackFile, version: u32, json: &str) -> Result<bool> {
        Ok(self.c().execute(
            "INSERT OR REPLACE INTO analysis(track_id, version, duration_ms, json)
             SELECT ?1, ?2, duration_ms, ?3 FROM tracks WHERE id=?1 AND path=?4 AND mtime=?5 AND size=?6",
            params![file.id,version,json,file.path,file.mtime,file.size],
        )? == 1)
    }
}
