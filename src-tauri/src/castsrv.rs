//! Streams library songs to Music Assistant over the home network. Songs are
//! looked up by library id under a long random path, so nothing else on this
//! computer, and nothing at a guessed address, can be read.
use crate::db::Db;
use crate::library::Library;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use std::io::{Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot};

const PORTS: std::ops::Range<u16> = 47810..47820;
const PIECE: usize = 64 * 1024;
static PORT: Mutex<Option<u16>> = Mutex::new(None);

/// Kept between runs: songs still queued in Music Assistant carry it.
pub fn secret(db: &Db) -> String {
    if let Some(s) = db.setting("cast_secret").filter(|s| s.len() >= 32) {
        return s;
    }
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b).expect("no system randomness");
    let s: String = b.iter().map(|x| format!("{x:02x}")).collect();
    db.set_setting("cast_secret", &s);
    s
}

/// Starts the server once; returns its base URL as `server` (host:port) sees it.
pub fn ensure_started(lib: &Arc<Library>, server: &str) -> anyhow::Result<String> {
    use anyhow::Context;
    let secret = secret(&lib.db);
    let mut port = PORT.lock().unwrap_or_else(|e| e.into_inner());
    if port.is_none() {
        let l = PORTS
            .clone()
            .find_map(|p| std::net::TcpListener::bind(("0.0.0.0", p)).ok())
            .context("No free network port to stream songs from.")?;
        l.set_nonblocking(true)?;
        *port = Some(l.local_addr()?.port());
        let app = Router::new()
            .route(&format!("/{secret}/t/:id/:tag"), get(track))
            .route(&format!("/{secret}/art/:name"), get(art))
            .with_state(lib.clone());
        tauri::async_runtime::spawn(async move {
            let run = async { axum::serve(tokio::net::TcpListener::from_std(l)?, app).await };
            if let Err(e) = run.await {
                log::error!("song streaming stopped: {e}");
            }
            *PORT.lock().unwrap_or_else(|e| e.into_inner()) = None;
        });
    }
    // The address of ours that the server can reach (no packet is sent).
    let probe = std::net::UdpSocket::bind("0.0.0.0:0")?;
    probe
        .connect(server)
        .context("Can't reach Music Assistant.")?;
    let ip = probe.local_addr()?.ip();
    Ok(format!("http://{ip}:{}/{secret}", port.unwrap()))
}

async fn art(State(lib): State<Arc<Library>>, Path(name): Path<String>) -> Response {
    let hash = name.trim_end_matches(".jpg");
    if !hash.is_empty()
        && hash.chars().all(|c| c.is_ascii_hexdigit())
        && let Ok(b) = tokio::fs::read(lib.art.path_for(hash)).await
    {
        return ([(header::CONTENT_TYPE, "image/jpeg")], b).into_response();
    }
    let logo: &'static [u8] = include_bytes!("../icons/128x128@2x.png");
    ([(header::CONTENT_TYPE, "image/png")], logo).into_response()
}

fn mime(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "m4a" | "aac" | "alac" => "audio/mp4",
        "mp4" | "m4v" | "mov" => "video/mp4",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "wav" => "audio/wav",
        "aif" | "aiff" => "audio/aiff",
        _ => "application/octet-stream",
    }
}

type Pieces = mpsc::Sender<std::io::Result<Bytes>>;
struct Head {
    mime: &'static str,
    len: u64,
    start: u64,
    end: u64,
}

async fn track(
    State(lib): State<Arc<Library>>,
    Path((id, _tag)): Path<(i64, String)>,
    headers: HeaderMap,
) -> Response {
    let Ok(Some((path, _, _))) = lib.db.track_file(id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let ranged = range.is_some();
    let (head_tx, head_rx) = oneshot::channel();
    let (tx, mut rx) = mpsc::channel(8);
    // Files and Plex reads block, so they get a thread of their own.
    std::thread::spawn(move || {
        let cue = crate::cue::split_virtual(&path).1;
        let r = match cue {
            Some(seg) => send_segment(&path, seg, range.as_deref(), head_tx, &tx),
            None => send_file(&path, range.as_deref(), head_tx, &tx),
        };
        if let Err(e) = r {
            log::warn!("streaming {path}: {e:#}");
            let _ = tx.blocking_send(Err(std::io::Error::other(e.to_string())));
        }
    });
    let Ok(head) = head_rx.await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if head.start > head.end {
        return (
            StatusCode::RANGE_NOT_SATISFIABLE,
            [(header::CONTENT_RANGE, format!("bytes */{}", head.len))],
        )
            .into_response();
    }
    let body = Body::from_stream(futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx)));
    let mut r = Response::builder()
        .header(header::CONTENT_TYPE, head.mime)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_LENGTH, head.end + 1 - head.start);
    if ranged {
        r = r.status(StatusCode::PARTIAL_CONTENT).header(
            header::CONTENT_RANGE,
            format!("bytes {}-{}/{}", head.start, head.end, head.len),
        );
    }
    r.body(body).unwrap()
}

/// First and last byte to send; first > last when the range can't be met.
fn window(range: Option<&str>, len: u64) -> (u64, u64) {
    match range {
        None => (0, len.saturating_sub(1)),
        Some(h) => crate::mediasrv::parse_range(h, len).unwrap_or((1, 0)),
    }
}

fn send_file(
    path: &str,
    range: Option<&str>,
    head: oneshot::Sender<Head>,
    tx: &Pieces,
) -> anyhow::Result<()> {
    let mut f = crate::stream::open(std::path::Path::new(path))?;
    let len = match f.byte_len() {
        Some(n) => n,
        None => f.seek(SeekFrom::End(0))?,
    };
    anyhow::ensure!(len > 0, "the file is empty");
    let (start, end) = window(range, len);
    let mime = mime(path);
    if head
        .send(Head {
            mime,
            len,
            start,
            end,
        })
        .is_err()
        || start > end
    {
        return Ok(());
    }
    f.seek(SeekFrom::Start(start))?;
    let mut left = end + 1 - start;
    while left > 0 {
        let mut buf = vec![0u8; PIECE.min(left as usize)];
        let n = f.read(&mut buf)?;
        anyhow::ensure!(n > 0, "the file ended early");
        buf.truncate(n);
        left -= n as u64;
        if tx.blocking_send(Ok(buf.into())).is_err() {
            break; // the listener left (a skip or a seek)
        }
    }
    Ok(())
}

fn wav_header(rate: u32, data: u32) -> Vec<u8> {
    let mut h = Vec::with_capacity(44);
    h.extend(b"RIFF");
    h.extend((36 + data).to_le_bytes());
    h.extend(b"WAVEfmt ");
    h.extend(16u32.to_le_bytes());
    h.extend(1u16.to_le_bytes());
    h.extend(2u16.to_le_bytes());
    h.extend(rate.to_le_bytes());
    h.extend((rate * 4).to_le_bytes());
    h.extend(4u16.to_le_bytes());
    h.extend(16u16.to_le_bytes());
    h.extend(b"data");
    h.extend(data.to_le_bytes());
    h
}

/// One song out of a long cue-sheet mix, decoded and sent as a WAV file.
fn send_segment(
    path: &str,
    (from, to): (u64, u64),
    range: Option<&str>,
    head: oneshot::Sender<Head>,
    tx: &Pieces,
) -> anyhow::Result<()> {
    let mut head = Some(head);
    let (mut start, mut end, mut at, mut open) = (0u64, 0u64, 0u64, true);
    // Passes on the part of `bytes` (at offset `at` of the WAV) that was asked for.
    let mut give = |bytes: Vec<u8>, start: u64, end: u64| {
        let (a, b) = (at, at + bytes.len() as u64);
        at = b;
        let (x, y) = (a.max(start), b.min(end + 1));
        if x < y && open {
            let part = bytes[(x - a) as usize..(y - a) as usize].to_vec();
            open = tx.blocking_send(Ok(part.into())).is_ok();
        }
    };
    crate::analysis::for_each_block(std::path::Path::new(path), |rate, ch, samples| {
        if let Some(h) = head.take() {
            let data = ((to - from) * u64::from(rate) / 1000 * 4).min(u64::from(u32::MAX) - 44);
            let len = data + 44;
            (start, end) = window(range, len);
            let mime = "audio/wav";
            let _ = h.send(Head {
                mime,
                len,
                start,
                end,
            });
            give(wav_header(rate, data as u32), start, end);
        }
        let mut out = Vec::with_capacity(samples.len() / ch * 4);
        for f in samples.chunks_exact(ch) {
            for s in [f[0], f[1.min(ch - 1)]] {
                out.extend(((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
            }
        }
        give(out, start, end);
    })?;
    anyhow::ensure!(head.is_none(), "no sound in the file");
    // Rounding, or a mix shorter than its cue sheet says: silence to the end.
    while at <= end && start <= end && !tx.is_closed() {
        let n = PIECE.min((end + 1 - at) as usize);
        if at + n as u64 > start && tx.blocking_send(Ok(vec![0u8; n].into())).is_err() {
            break;
        }
        at += n as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(path: &str, range: Option<&str>) -> (Head, Vec<u8>) {
        let (htx, hrx) = oneshot::channel();
        let (tx, mut rx) = mpsc::channel(8);
        let (p, r) = (path.to_string(), range.map(String::from));
        let t = std::thread::spawn(move || match crate::cue::split_virtual(&p).1 {
            Some(s) => send_segment(&p, s, r.as_deref(), htx, &tx).unwrap(),
            None => send_file(&p, r.as_deref(), htx, &tx).unwrap(),
        });
        let mut all = Vec::new();
        while let Some(b) = rx.blocking_recv() {
            all.extend_from_slice(&b.unwrap());
        }
        t.join().unwrap();
        (hrx.blocking_recv().unwrap(), all)
    }

    #[test]
    fn sends_files_whole_and_in_part() {
        let path = crate::fixture("whole.flac");
        let bytes = std::fs::read(&path).unwrap();
        let path = path.to_string_lossy().to_string();
        assert_eq!(collect(&path, None).1, bytes);
        let (h, part) = collect(&path, Some("bytes=100-199"));
        assert_eq!((h.start, h.end, h.len), (100, 199, bytes.len() as u64));
        assert_eq!(part, bytes[100..200]);
        let (h, none) = collect(&path, Some("bytes=999999999-"));
        assert!(h.start > h.end && none.is_empty());
    }

    #[test]
    fn a_cue_song_is_a_wav_of_its_length_and_seekable() {
        let audio = crate::fixture("whole.flac");
        let path = crate::cue::virtual_path(&audio, 1, 200, 700);
        let (h, all) = collect(&path, None);
        assert_eq!(h.len as usize, all.len());
        assert_eq!(&all[..4], b"RIFF");
        assert!(all[44..].iter().any(|b| *b != 0));
        let (_, tail) = collect(&path, Some("bytes=5000-"));
        assert_eq!(tail, all[5000..]);
    }

    /// Over real HTTP, read with ffprobe as Music Assistant does.
    #[test]
    #[ignore = "needs ffprobe"]
    fn ffprobe_reads_songs_over_http() {
        let db = Arc::new(Db::open(std::path::Path::new(":memory:")).unwrap());
        let src = db.add_source("music").unwrap();
        let audio = crate::fixture("whole.flac");
        let cue = crate::cue::virtual_path(&audio, 1, 200, 700);
        let rec = |path: String| crate::db::TrackRecord {
            path,
            mtime: 0,
            size: 0,
            title: "T".into(),
            artist: "A".into(),
            album_artist: "A".into(),
            album: "B".into(),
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
        };
        let paths = [audio.to_string_lossy().to_string(), cue];
        db.write_batch(src, &paths.clone().map(rec), &[]).unwrap();
        let art = Arc::new(crate::art::ArtCache::new(std::env::temp_dir()));
        let lib = Arc::new(Library::new(db.clone(), art));
        let base = ensure_started(&lib, "127.0.0.1:8095").unwrap();
        let get = |url: &str| ureq::get(url).call();
        assert_eq!(get(&format!("{base}/art/none.jpg")).unwrap().status(), 200);
        assert!(get(&format!("{base}/t/9999/0")).is_err());
        let wrong = base.replace(&secret(&db), "guess");
        assert!(get(&format!("{wrong}/t/1/0")).is_err());
        for (path, format) in paths.iter().zip(["flac", "wav"]) {
            let id = db.track_by_path(path).unwrap();
            let url = format!("{base}/t/{id}/0");
            let r = ureq::get(&url).set("Range", "bytes=10-19").call().unwrap();
            assert_eq!(r.status(), 206);
            let out = std::process::Command::new("ffprobe")
                .args([
                    "-v",
                    "error",
                    "-show_entries",
                    "format=format_name,duration",
                ])
                .args(["-of", "csv=p=0", &url])
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout).to_string();
            println!("{format}: {text}");
            assert!(text.starts_with(format), "{text}");
            assert!(out.stderr.is_empty());
        }
    }
}
