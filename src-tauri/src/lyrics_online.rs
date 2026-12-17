//! Timed lyrics from LRCLIB (lrclib.net), a free, open, community-run
//! database. Opt-in. Used only when the song has no timed lyrics of its own.
//! Sends artist, title and length; never touches the music files. Results
//! (and misses, re-checked after 30 days) are cached in the app data folder.

use crate::db::TrackInfo;
use serde::Deserialize;
use std::path::Path;
use std::time::{Duration, SystemTime};

const API: &str = "https://lrclib.net/api";
/// Timings only line up with the same edit of the song.
const MAX_LENGTH_DIFF: f64 = 3.0;
const RECHECK: Duration = Duration::from_secs(30 * 86400);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Hit {
    duration: Option<f64>,
    instrumental: Option<bool>,
    synced_lyrics: Option<String>,
}

/// At least a few "[mm:ss" stamps.
pub fn is_timed(s: &str) -> bool {
    s.lines()
        .filter(|l| {
            let b = l.trim_start().as_bytes();
            b.len() > 6
                && b[0] == b'['
                && b[1].is_ascii_digit()
                && b.iter().skip(1).take(3).any(|&c| c == b':')
        })
        .count()
        >= 3
}

/// Cached or freshly fetched timed lyrics for this song, if LRCLIB has them.
pub fn timed_lyrics(cache_dir: &Path, t: &TrackInfo) -> Option<String> {
    let artist = crate::metadata::primary_artist(&t.artist);
    let key = crate::art::hash(
        format!(
            "{}\u{1}{}\u{1}{}",
            artist.to_lowercase(),
            t.title.to_lowercase(),
            t.duration.round()
        )
        .as_bytes(),
    );
    let hit = cache_dir.join(format!("{key}.lrc"));
    let miss = cache_dir.join(format!("{key}.none"));
    if let Ok(s) = std::fs::read_to_string(&hit) {
        return Some(s);
    }
    let fresh_miss = std::fs::metadata(&miss)
        .and_then(|m| m.modified())
        .is_ok_and(|m| SystemTime::now().duration_since(m).unwrap_or_default() < RECHECK);
    if fresh_miss {
        return None;
    }
    match fetch(&artist, &t.title, t.duration) {
        Ok(found) => {
            let _ = std::fs::create_dir_all(cache_dir);
            match &found {
                Some(s) => {
                    let _ = std::fs::write(&hit, s);
                }
                None => {
                    let _ = std::fs::write(&miss, b"");
                }
            }
            found
        }
        Err(e) => {
            log::warn!("LRCLIB lookup failed: {e:#}");
            None // offline: try again next time
        }
    }
}

fn fetch(artist: &str, title: &str, secs: f64) -> anyhow::Result<Option<String>> {
    let agent = ureq::AgentBuilder::new()
        .user_agent(&crate::metadata::user_agent())
        .timeout(Duration::from_secs(10))
        .build();
    let pick = |h: Hit| -> Option<String> {
        if h.instrumental == Some(true) {
            return None;
        }
        let close = h
            .duration
            .is_some_and(|d| (d - secs).abs() <= MAX_LENGTH_DIFF);
        h.synced_lyrics.filter(|s| close && is_timed(s))
    };
    // Exact match first (LRCLIB matches the length itself, within a couple of seconds).
    let dur = format!("{}", secs.round() as i64);
    match agent
        .get(&format!("{API}/get"))
        .query("artist_name", artist)
        .query("track_name", title)
        .query("duration", &dur)
        .call()
    {
        Ok(r) => {
            if let Some(s) = pick(r.into_json()?) {
                return Ok(Some(s));
            }
        }
        Err(ureq::Error::Status(404, _)) => {}
        Err(ureq::Error::Status(code, _)) => anyhow::bail!("LRCLIB returned error {code}"),
        Err(e) => return Err(e.into()),
    }
    // Then a search, for small differences in how the title is written.
    let hits: Vec<Hit> = agent
        .get(&format!("{API}/search"))
        .query("artist_name", artist)
        .query("track_name", title)
        .call()?
        .into_json()?;
    Ok(hits.into_iter().find_map(pick))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spots_timed_lyrics() {
        assert!(is_timed("[00:12.34] a\n[00:15.00] b\n[01:02.10] c"));
        assert!(!is_timed(
            "Something's got a hold of me lately\nNo, I don't know myself anymore"
        ));
        assert!(!is_timed("[ar:Someone]\n[ti:Song]\nplain"));
    }

    /// Hits the real LRCLIB API: `cargo test lrclib_live -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn lrclib_live() {
        let s = fetch("Teddy Swims", "Lose Control", 210.0).unwrap();
        eprintln!("{:?}", s.as_deref().map(|s| &s[..s.len().min(120)]));
        assert!(s.is_some_and(|s| is_timed(&s)));
    }
}
