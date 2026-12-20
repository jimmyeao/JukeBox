//! Cue-sheet parsing and the virtual paths used for cue-split tracks.
//!
//! A cue track is stored in the library as `<audio>#cue=<n>-<start>-<end>`
//! (milliseconds). The suffix cannot be a real audio extension, so it cannot
//! collide with a scanned file, and it carries everything playback needs.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct CueTrack {
    pub number: u32,
    pub title: Option<String>,
    pub performer: Option<String>,
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Clone, Debug)]
pub struct CueSheet {
    pub title: Option<String>,
    pub performer: Option<String>,
    pub genre: Option<String>,
    pub year: Option<i64>,
    pub file: String,
    pub tracks: Vec<CueTrack>,
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    s.strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .unwrap_or(s)
        .trim()
        .to_string()
}

/// mm:ss:ff, where ff is CD frames at 75 fps.
fn cue_time(s: &str) -> Option<u64> {
    let mut p = s.split(':');
    let m: u64 = p.next()?.parse().ok()?;
    let sec: u64 = p.next()?.parse().ok()?;
    let f: u64 = p.next()?.parse().ok()?;
    if p.next().is_some() || sec >= 60 || f >= 75 {
        return None;
    }
    Some(((m * 60 + sec) * 75 + f) * 1000 / 75)
}

/// Parse a cue sheet. Only single-file sheets are supported: those are the
/// long mixes this feature is for, and multi-file CD cue sheets need a
/// different playback model.
pub fn parse(text: &str, audio_len_ms: u64) -> Option<CueSheet> {
    let text = text.trim_start_matches('\u{feff}');
    let mut sheet = CueSheet {
        title: None,
        performer: None,
        genre: None,
        year: None,
        file: String::new(),
        tracks: Vec::new(),
    };
    let mut files = Vec::<String>::new();
    let mut cur: Option<CueTrack> = None;
    let mut in_track = false;

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("REM COMMENT") {
            continue;
        }
        let upper = line.to_ascii_uppercase();
        if upper.starts_with("FILE ") {
            // FILE is the one place where the original casing matters.
            let orig = line[4..].trim();
            let quoted = if orig.starts_with('"') {
                orig.strip_prefix('"')
                    .and_then(|x| x.split_once('"'))
                    .map(|(f, _)| f.to_string())
            } else {
                orig.split_whitespace().next().map(str::to_string)
            };
            if let Some(f) = quoted.filter(|f| !f.is_empty()) {
                files.push(f);
            }
            in_track = false;
            continue;
        }
        if upper.starts_with("TRACK ") {
            if let Some(t) = cur.take() {
                sheet.tracks.push(t);
            }
            let number = upper
                .split_whitespace()
                .nth(1)
                .and_then(|n| n.parse::<u32>().ok())?;
            cur = Some(CueTrack {
                number,
                title: None,
                performer: None,
                start_ms: 0,
                end_ms: 0,
            });
            in_track = true;
            continue;
        }
        if upper.starts_with("TITLE ") {
            let rest = line[5..].trim();
            let v = unquote(rest);
            if in_track {
                if let Some(t) = cur.as_mut() {
                    t.title = Some(v);
                }
            } else {
                sheet.title = Some(v);
            }
            continue;
        }
        if upper.starts_with("PERFORMER ") {
            let rest = line[9..].trim();
            let v = unquote(rest);
            if in_track {
                if let Some(t) = cur.as_mut() {
                    t.performer = Some(v);
                }
            } else {
                sheet.performer = Some(v);
            }
            continue;
        }
        if upper.starts_with("INDEX ") {
            let rest = upper[5..].trim();
            let mut p = rest.split_whitespace();
            let idx = p.next().and_then(|n| n.parse::<u32>().ok());
            let at = p.next().and_then(cue_time);
            if in_track
                && idx == Some(1)
                && let (Some(t), Some(at)) = (cur.as_mut(), at)
            {
                t.start_ms = at;
            }
            continue;
        }
        if upper.starts_with("REM GENRE ") {
            let rest = line[9..].trim();
            sheet.genre = Some(unquote(rest));
            continue;
        }
        if upper.starts_with("REM DATE ") {
            let rest = line[8..].trim();
            sheet.year = unquote(rest).get(..4).and_then(|y| y.parse::<i64>().ok());
        }
    }
    if let Some(t) = cur.take() {
        sheet.tracks.push(t);
    }

    if files.len() != 1 || sheet.tracks.len() < 2 {
        return None;
    }
    sheet.file = files.pop()?;
    sheet.tracks.sort_by_key(|t| t.number);
    for i in 0..sheet.tracks.len() {
        let end = sheet
            .tracks
            .get(i + 1)
            .map(|t| t.start_ms)
            .unwrap_or(audio_len_ms);
        sheet.tracks[i].end_ms = end;
        if sheet.tracks[i].end_ms <= sheet.tracks[i].start_ms {
            return None;
        }
    }
    Some(sheet)
}

pub fn read_sheet(path: &Path, audio_len_ms: u64) -> Option<CueSheet> {
    let bytes = std::fs::read(path).ok()?;
    // Cue files in the wild are commonly UTF-8, Latin-1-ish, or UTF-16LE with
    // a BOM. Lossy UTF-8 covers the first two well enough for titles.
    let text = if bytes.starts_with(&[0xff, 0xfe]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else if bytes.starts_with(&[0xfe, 0xff]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        match String::from_utf8(bytes.clone()) {
            Ok(s) => s,
            Err(_) => encoding_rs::WINDOWS_1252.decode(&bytes).0.into_owned(),
        }
    };
    parse(&text, audio_len_ms)
}

/// Resolve the FILE entry against the cue file's directory. Cue files often
/// use Windows separators even when the share is mounted on a Mac.
pub fn resolve_file(cue_path: &Path, file: &str) -> PathBuf {
    let fixed = file.replace(['\\', '/'], std::path::MAIN_SEPARATOR_STR);
    let p = PathBuf::from(&fixed);
    if p.is_absolute() {
        p
    } else {
        cue_path.parent().unwrap_or_else(|| Path::new("")).join(p)
    }
}

pub fn virtual_path(audio: &Path, number: u32, start_ms: u64, end_ms: u64) -> String {
    format!(
        "{}#cue={number}-{start_ms}-{end_ms}",
        audio.to_string_lossy()
    )
}

/// Split a library path into its real audio file and optional cue segment
/// `(start_ms, end_ms)`.
pub fn split_virtual(path: &str) -> (&str, Option<(u64, u64)>) {
    let Some((base, spec)) = path.rsplit_once("#cue=") else {
        return (path, None);
    };
    let mut p = spec.split('-');
    let ok =
        p.next().and_then(|x| x.parse::<u32>().ok()).is_some() && spec.matches('-').count() == 2;
    let (Some(start), Some(end)) = (
        spec.split('-').nth(1).and_then(|x| x.parse::<u64>().ok()),
        spec.split('-').nth(2).and_then(|x| x.parse::<u64>().ok()),
    ) else {
        return (path, None);
    };
    if ok && end > start {
        (base, Some((start, end)))
    } else {
        (path, None)
    }
}

pub fn source_path(path: &str) -> &str {
    split_virtual(path).0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_single_file_mix() {
        let s = r#"PERFORMER "DJ Test"
TITLE "Long Mix"
REM GENRE "House"
REM DATE 2024
FILE "mix.wav" WAVE
  TRACK 01 AUDIO
    TITLE "First"
    PERFORMER "A"
    INDEX 01 00:00:00
  TRACK 02 AUDIO
    TITLE "Second"
    INDEX 01 03:30:37
"#;
        let c = parse(s, 600_000).unwrap();
        assert_eq!(c.file, "mix.wav");
        assert_eq!(c.tracks[0].end_ms, 210_493);
        assert_eq!(c.tracks[1].start_ms, 210_493);
        assert_eq!(c.tracks[1].end_ms, 600_000);
    }

    #[test]
    fn accepts_lowercase_commands() {
        let s = r#"performer DJ
title Mix
file "mix.wav" WAVE
track 01 AUDIO
title One
index 01 00:00:00
track 02 AUDIO
index 01 00:01:00
"#;
        let c = parse(s, 120_000).unwrap();
        assert_eq!(c.tracks.len(), 2);
        assert_eq!(c.tracks[1].start_ms, 1000);
    }

    #[test]
    fn rejects_multiple_audio_files() {
        let s = r#"FILE "a.wav" WAVE
TRACK 01 AUDIO
INDEX 01 00:00:00
TRACK 02 AUDIO
INDEX 01 00:01:00
FILE "b.wav" WAVE
"#;
        assert!(parse(s, 120_000).is_none());
    }

    #[test]
    fn reads_windows_1252_titles() {
        let dir = std::env::temp_dir().join(format!("jukebox-cue-encoding-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cue = dir.join("mix.cue");
        let mut bytes = b"FILE \"mix.wav\" WAVE\nTRACK 01 AUDIO\nTITLE \"Caf".to_vec();
        bytes.push(0xe9);
        bytes.extend_from_slice(b"\"\nINDEX 01 00:00:00\nTRACK 02 AUDIO\nINDEX 01 00:01:00\n");
        std::fs::write(&cue, bytes).unwrap();
        let c = read_sheet(&cue, 120_000).unwrap();
        assert_eq!(c.tracks[0].title.as_deref(), Some("Café"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn virtual_paths_round_trip() {
        let p = virtual_path(Path::new("/music/mix.wav"), 2, 1234, 5678);
        assert_eq!(source_path(&p), "/music/mix.wav");
        assert_eq!(split_virtual(&p).1, Some((1234, 5678)));
    }
}
