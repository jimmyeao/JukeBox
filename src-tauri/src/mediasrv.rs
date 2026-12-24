//! `media://localhost/<track id>`: serves a library video to the UI's
//! <video> element, with byte ranges so it can seek. Only files in the
//! library can be served (looked up by id), never arbitrary paths.

use crate::db::Db;
use std::io::{Read, Seek, SeekFrom};
use tauri::http::{Request, Response, StatusCode};

/// Largest piece returned per request; the player asks for the rest as needed.
const MAX_CHUNK: u64 = 4 * 1024 * 1024;

fn mime(path: &str) -> &'static str {
    match path
        .rsplit('.')
        .next()
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("mp4" | "m4v") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
        Some("mkv") => "video/x-matroska",
        _ => "application/octet-stream",
    }
}

/// "bytes=START-[END]" -> (start, inclusive end), clamped to the file.
pub(crate) fn parse_range(h: &str, len: u64) -> Option<(u64, u64)> {
    let spec = h.strip_prefix("bytes=")?.split(',').next()?.trim();
    let (a, b) = spec.split_once('-')?;
    let (start, end) = if a.is_empty() {
        // Suffix range: the last N bytes.
        let n: u64 = b.parse().ok()?;
        (len.saturating_sub(n), len.checked_sub(1)?)
    } else {
        let s: u64 = a.parse().ok()?;
        let e = if b.is_empty() {
            len.checked_sub(1)?
        } else {
            b.parse::<u64>().ok()?.min(len.checked_sub(1)?)
        };
        (s, e)
    };
    (start <= end && start < len).then_some((start, end))
}

pub fn serve(db: &Db, req: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let fail = |code: StatusCode| Response::builder().status(code).body(Vec::new()).unwrap();
    let Some(id) = req.uri().path().trim_start_matches('/').parse::<i64>().ok() else {
        return fail(StatusCode::BAD_REQUEST);
    };
    let Ok(Some((path, _, _))) = db.track_file(id) else {
        return fail(StatusCode::NOT_FOUND);
    };
    let Ok(mut f) = std::fs::File::open(crate::cue::source_path(&path)) else {
        return fail(StatusCode::NOT_FOUND);
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let range = req.headers().get("range").and_then(|v| v.to_str().ok());
    let (start, end, partial) = match range {
        Some(h) => match parse_range(h, len) {
            Some((s, e)) => (s, e.min(s + MAX_CHUNK - 1), true),
            None => {
                return Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header("Content-Range", format!("bytes */{len}"))
                    .body(Vec::new())
                    .unwrap();
            }
        },
        None => (0, len.saturating_sub(1).min(MAX_CHUNK - 1), len > MAX_CHUNK),
    };
    let mut buf = vec![0u8; (end + 1 - start) as usize];
    if f.seek(SeekFrom::Start(start))
        .and_then(|_| f.read_exact(&mut buf))
        .is_err()
    {
        return fail(StatusCode::INTERNAL_SERVER_ERROR);
    }
    let mut r = Response::builder()
        .header("Content-Type", mime(&path))
        .header("Accept-Ranges", "bytes")
        .header("Access-Control-Allow-Origin", "*");
    if partial {
        r = r
            .status(StatusCode::PARTIAL_CONTENT)
            .header("Content-Range", format!("bytes {start}-{end}/{len}"));
    }
    r.body(buf).unwrap()
}

#[cfg(test)]
mod tests {
    use super::parse_range;

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-", 1000), Some((0, 999)));
        assert_eq!(parse_range("bytes=100-199", 1000), Some((100, 199)));
        assert_eq!(parse_range("bytes=900-5000", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=-100", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=1000-", 1000), None);
        assert_eq!(parse_range("bytes=5-2", 1000), None);
        assert_eq!(parse_range("items=0-1", 1000), None);
    }
}
