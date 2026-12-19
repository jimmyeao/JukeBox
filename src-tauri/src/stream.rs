//! Opens a song for decoding: a local file, or a Plex song streamed from the
//! server with HTTP range requests (so seeking and gapless work as for files).
use anyhow::{Context, Result, anyhow};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use symphonia::core::io::MediaSource;

/// Smaller in tests, so they cross piece edges.
const CHUNK: u64 = if cfg!(test) { 16 * 1024 } else { 512 * 1024 };

pub fn open(path: &Path) -> Result<Box<dyn MediaSource>> {
    let s = path.to_string_lossy();
    if crate::plex::is_plex(&s) {
        return Ok(Box::new(HttpSource::open(&s)?));
    }
    let real = crate::cue::source_path(&s);
    Ok(Box::new(
        File::open(real).with_context(|| format!("open {real}"))?,
    ))
}

/// A remote file read in 512 KB pieces, each fetched with a Range request.
pub struct HttpSource {
    path: String,
    url: String,
    agent: ureq::Agent,
    len: u64,
    pos: u64,
    buf: Vec<u8>,
    buf_start: u64,
}

impl HttpSource {
    pub fn open(path: &str) -> Result<Self> {
        let plex = crate::plex::get().ok_or_else(|| anyhow!("Plex isn't set up"))?;
        let (server, key) = crate::plex::split(path).context("bad Plex path")?;
        let url = plex.url(server, key)?;
        match Self::from_url(path, url) {
            Ok(me) => Ok(me),
            Err(e) => {
                // The address may have gone stale (or a handshake failed):
                // look the server up again and try once more.
                log::warn!("Plex stream failed, retrying on a fresh address: {e:#}");
                plex.forget(server);
                let url = plex.url(server, key)?;
                Self::from_url(path, url).inspect_err(|e| {
                    log::warn!("Plex stream failed again: {e:#}");
                    plex.forget(server)
                })
            }
        }
    }

    pub fn from_url(path: &str, url: String) -> Result<Self> {
        // A fresh connection for each piece: Plex closes idle keep-alive
        // connections without a TLS goodbye, and a piece asked for on one of
        // those fails at once ("peer closed connection without close_notify").
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(std::time::Duration::from_secs(5))
            .timeout_read(std::time::Duration::from_secs(20))
            .max_idle_connections(0)
            .max_idle_connections_per_host(0)
            .build();
        let mut me = Self {
            path: path.to_string(),
            url,
            agent,
            len: 0,
            pos: 0,
            buf: Vec::new(),
            buf_start: 0,
        };
        me.fill(0)?;
        Ok(me)
    }

    /// Fetch the piece at `at`, retrying a failed request (a dropped
    /// connection, a TLS hiccup) twice before giving up on the song.
    fn fill(&mut self, at: u64) -> std::io::Result<()> {
        let mut tries = 0;
        loop {
            match self.fill_once(at) {
                Ok(()) => return Ok(()),
                Err(e) if tries < 2 => {
                    tries += 1;
                    log::warn!("{} (try {tries} of 3)", e);
                    std::thread::sleep(std::time::Duration::from_millis(300 * tries));
                }
                Err(e) => {
                    log::warn!("{e}");
                    return Err(e);
                }
            }
        }
    }

    fn fill_once(&mut self, at: u64) -> std::io::Result<()> {
        let end = at + CHUNK - 1;
        let resp = self
            .agent
            .get(&self.url)
            .set("Range", &format!("bytes={at}-{end}"))
            .call()
            .map_err(|e| std::io::Error::other(format!("{}: {e}", self.path)))?;
        if self.len == 0 {
            self.len = resp
                .header("Content-Range")
                .and_then(|h| h.rsplit('/').next())
                .and_then(|n| n.parse().ok())
                .or_else(|| resp.header("Content-Length").and_then(|n| n.parse().ok()))
                .unwrap_or(0);
        }
        let partial = resp.status() == 206;
        let expected: Option<u64> = resp.header("Content-Length").and_then(|n| n.parse().ok());
        let mut data = Vec::with_capacity(CHUNK as usize);
        let read = resp
            .into_reader()
            .take(if partial { CHUNK } else { u64::MAX })
            .read_to_end(&mut data);
        if let Err(e) = read {
            // Plex often hangs up without a TLS goodbye (close_notify) once it
            // has sent everything; rustls reports that as an error. Keep the
            // piece if every byte arrived.
            // Plex also cuts pieces off partway (most often while several
            // reads of the same song overlap). For a range read, keep what
            // arrived: the next read asks for the rest from where it stopped.
            let complete = e.kind() == std::io::ErrorKind::UnexpectedEof
                && expected.is_some_and(|n| n > 0 && data.len() as u64 >= n.min(if partial { CHUNK } else { n }));
            let usable = complete || (partial && !data.is_empty());
            if !usable {
                return Err(std::io::Error::new(e.kind(), format!("{}: {e}", self.path)));
            }
        }
        if partial {
            self.buf_start = at;
            self.buf = data;
        } else {
            // Server ignored the range: keep the whole file.
            self.len = data.len() as u64;
            self.buf_start = 0;
            self.buf = data;
        }
        Ok(())
    }
}

impl Read for HttpSource {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.len > 0 && self.pos >= self.len {
            return Ok(0);
        }
        let in_buf =
            self.pos >= self.buf_start && self.pos < self.buf_start + self.buf.len() as u64;
        if !in_buf {
            self.fill(self.pos)?;
            if self.buf.is_empty() || self.pos < self.buf_start {
                return Ok(0);
            }
        }
        let off = (self.pos - self.buf_start) as usize;
        let n = out.len().min(self.buf.len() - off);
        out[..n].copy_from_slice(&self.buf[off..off + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for HttpSource {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let p = match to {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::End(d) => self.len as i64 + d,
            SeekFrom::Current(d) => self.pos as i64 + d,
        };
        if p < 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "seek before start",
            ));
        }
        self.pos = p as u64;
        Ok(self.pos)
    }
}

impl MediaSource for HttpSource {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        (self.len > 0).then_some(self.len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    /// A tiny HTTP server that answers Range requests for one file.
    fn serve(bytes: Vec<u8>) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let mut req = [0u8; 2048];
                let n = s.read(&mut req).unwrap_or(0);
                let req = String::from_utf8_lossy(&req[..n]).to_string();
                let range = req
                    .lines()
                    .find_map(|l| l.strip_prefix("Range: bytes="))
                    .unwrap_or("0-");
                let (a, b) = range.trim().split_once('-').unwrap();
                let a: usize = a.parse().unwrap();
                let b: usize = b
                    .parse()
                    .map(|b: usize| b.min(bytes.len() - 1))
                    .unwrap_or(bytes.len() - 1);
                let body = &bytes[a.min(bytes.len())..=b];
                let _ = write!(
                    s,
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {a}-{b}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bytes.len(),
                    body.len()
                );
                let _ = s.write_all(body);
            }
        });
        format!("http://{addr}/song")
    }

    #[test]
    fn streamed_song_decodes_like_the_file() {
        let p =
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/whole.flac");
        let Ok(bytes) = std::fs::read(&p) else { return };
        let mut src = HttpSource::from_url("plex://x/song.flac", serve(bytes.clone())).unwrap();
        assert_eq!(src.byte_len(), Some(bytes.len() as u64));
        // Read across chunk edges, then seek back and forth.
        let mut all = Vec::new();
        src.read_to_end(&mut all).unwrap();
        assert_eq!(all, bytes);
        src.seek(SeekFrom::Start(10)).unwrap();
        let mut b = [0u8; 4];
        src.read_exact(&mut b).unwrap();
        assert_eq!(&b, &bytes[10..14]);
        src.seek(SeekFrom::End(-4)).unwrap();
        src.read_exact(&mut b).unwrap();
        assert_eq!(&b, &bytes[bytes.len() - 4..]);
    }
}
