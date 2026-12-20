//! Plex: the user's own music on their own server, so Plex songs are full
//! JukeBox songs (library, playlists, analysis, visuals, gapless playback).
//!
//! - Sign-in: Plex's PIN flow. The browser opens app.plex.tv, the user approves
//!   JukeBox there, and we poll for the token; we never see a password. The
//!   token is kept in the OS credential store.
//! - A Plex music library is a source with path `plex://<server id>/<section>`.
//! - Each song's path is `plex://<server id><part key>` (the part key ends in
//!   the file name, so its extension still hints the format); `media::open`
//!   streams it from the server with HTTP range requests.
//! - Server addresses (local first, then remote, then relay) are found through
//!   plex.tv and cached in memory.
use crate::db::{Db, TrackRecord};
use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const KEYRING_SERVICE: &str = "com.jukebox.app.plex";
const PRODUCT: &str = "JukeBox";

static PLEX: OnceLock<Arc<Plex>> = OnceLock::new();

/// The app's Plex service (set up at start), for `media::open`.
pub fn get() -> Option<&'static Arc<Plex>> {
    PLEX.get()
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PlexStatus {
    pub connected: bool,
    pub user: Option<String>,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PlexLibrary {
    pub server: String,
    pub server_id: String,
    pub key: String,
    pub title: String,
    /// Source path, `plex://<server id>/<key>`.
    pub path: String,
    pub reachable: bool,
}

#[derive(Clone)]
struct Server {
    name: String,
    token: String,
    /// Candidate addresses, best first.
    connections: Vec<String>,
    /// The address that answered last.
    uri: Option<String>,
}

pub struct Plex {
    db: Arc<Db>,
    agent: ureq::Agent,
    servers: Mutex<HashMap<String, Server>>,
    fetched: Mutex<Option<Instant>>,
}

fn keyring() -> Result<keyring::Entry> {
    Ok(keyring::Entry::new(KEYRING_SERVICE, "token")?)
}

fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out += &format!("%{b:02X}"),
        }
    }
    out
}

/// Splits `plex://<server>/<rest>` into (server, "/<rest>").
pub fn split(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix("plex://")?;
    let i = rest.find('/')?;
    Some((&rest[..i], &rest[i..]))
}

pub fn is_plex(path: &str) -> bool {
    path.starts_with("plex://")
}

impl Plex {
    pub fn init(db: Arc<Db>) -> Arc<Self> {
        PLEX.get_or_init(|| {
            Arc::new(Self {
                db,
                agent: ureq::AgentBuilder::new()
                    .timeout_connect(Duration::from_secs(4))
                    .timeout_read(Duration::from_secs(30))
                    .build(),
                servers: Mutex::new(HashMap::new()),
                fetched: Mutex::new(None),
            })
        })
        .clone()
    }

    fn client_id(&self) -> String {
        if let Some(id) = self.db.setting("plex_client_id").filter(|s| !s.is_empty()) {
            return id;
        }
        let mut b = [0u8; 16];
        let _ = getrandom::getrandom(&mut b);
        let id: String = b.iter().map(|x| format!("{x:02x}")).collect();
        self.db.set_setting("plex_client_id", &id);
        id
    }

    fn token(&self) -> Option<String> {
        keyring().ok()?.get_password().ok()
    }

    fn plex_tv(&self, method: &str, url: &str, token: Option<&str>) -> ureq::Request {
        let mut r = self
            .agent
            .request(method, url)
            .set("Accept", "application/json")
            .set("X-Plex-Product", PRODUCT)
            .set("X-Plex-Version", env!("CARGO_PKG_VERSION"))
            .set("X-Plex-Client-Identifier", &self.client_id())
            .set("X-Plex-Platform", std::env::consts::OS)
            .set("X-Plex-Device-Name", PRODUCT);
        if let Some(t) = token {
            r = r.set("X-Plex-Token", t);
        }
        r
    }

    pub fn status(&self) -> PlexStatus {
        let Some(t) = self.token() else {
            return PlexStatus {
                connected: false,
                user: None,
            };
        };
        let user = self
            .plex_tv("GET", "https://plex.tv/api/v2/user", Some(&t))
            .call()
            .ok()
            .and_then(|r| r.into_json::<Value>().ok())
            .and_then(|v| {
                v["title"]
                    .as_str()
                    .or(v["username"].as_str())
                    .map(String::from)
            });
        PlexStatus {
            connected: true,
            user,
        }
    }

    /// PIN sign-in: shows Plex's approval page, then waits up to five minutes.
    pub fn connect(&self, open: impl FnOnce(&str) -> Result<()>) -> Result<()> {
        let pin: Value = self
            .plex_tv("POST", "https://plex.tv/api/v2/pins?strong=true", None)
            .call()
            .map_err(|e| anyhow!("Couldn't reach Plex: {e}"))?
            .into_json()?;
        let id = pin["id"].as_u64().context("Plex didn't return a PIN")?;
        let code = pin["code"].as_str().context("Plex didn't return a PIN")?;
        open(&format!(
            "https://app.plex.tv/auth#?clientID={}&code={}&context%5Bdevice%5D%5Bproduct%5D={}",
            enc(&self.client_id()),
            enc(code),
            PRODUCT
        ))?;
        let deadline = Instant::now() + Duration::from_secs(300);
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_secs(2));
            let v: Value = match self
                .plex_tv("GET", &format!("https://plex.tv/api/v2/pins/{id}"), None)
                .call()
            {
                Ok(r) => r.into_json()?,
                Err(_) => continue,
            };
            if let Some(t) = v["authToken"].as_str().filter(|t| !t.is_empty()) {
                keyring()?
                    .set_password(t)
                    .context("Couldn't save the Plex sign-in to the credential store")?;
                *self.fetched.lock().unwrap() = None;
                return Ok(());
            }
        }
        bail!("Plex sign-in timed out. Try again.")
    }

    pub fn disconnect(&self) {
        if let Ok(k) = keyring() {
            let _ = k.delete_credential();
        }
        self.servers.lock().unwrap().clear();
        *self.fetched.lock().unwrap() = None;
    }

    /// Servers on the account, from plex.tv (at most once a minute).
    fn refresh_servers(&self, force: bool) -> Result<()> {
        if !force
            && self
                .fetched
                .lock()
                .unwrap()
                .is_some_and(|t| t.elapsed() < Duration::from_secs(60))
        {
            return Ok(());
        }
        let token = self.token().context("Plex isn't connected.")?;
        let v: Value = self
            .plex_tv(
                "GET",
                "https://plex.tv/api/v2/resources?includeHttps=1&includeRelay=1",
                Some(&token),
            )
            .call()
            .map_err(|e| anyhow!("Couldn't reach plex.tv: {e}"))?
            .into_json()?;
        let mut map = self.servers.lock().unwrap();
        for r in v.as_array().into_iter().flatten() {
            if !r["provides"]
                .as_str()
                .unwrap_or("")
                .split(',')
                .any(|p| p == "server")
            {
                continue;
            }
            let Some(id) = r["clientIdentifier"].as_str() else {
                continue;
            };
            let mut conns: Vec<(u8, String)> = r["connections"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| {
                    let uri = c["uri"].as_str()?.trim_end_matches('/').to_string();
                    let rank = if c["relay"].as_bool() == Some(true) {
                        2
                    } else if c["local"].as_bool() == Some(true) {
                        0
                    } else {
                        1
                    };
                    Some((rank, uri))
                })
                .collect();
            conns.sort_by_key(|c| c.0);
            let prev = map.get(id).and_then(|s| s.uri.clone());
            map.insert(
                id.to_string(),
                Server {
                    name: r["name"].as_str().unwrap_or("Plex").to_string(),
                    token: r["accessToken"].as_str().unwrap_or(&token).to_string(),
                    connections: conns.into_iter().map(|c| c.1).collect(),
                    uri: prev,
                },
            );
        }
        *self.fetched.lock().unwrap() = Some(Instant::now());
        Ok(())
    }

    /// A working address and token for a server.
    pub fn resolve(&self, id: &str) -> Result<(String, String)> {
        if let Some(s) = self.servers.lock().unwrap().get(id)
            && let Some(u) = &s.uri
        {
            return Ok((u.clone(), s.token.clone()));
        }
        self.refresh_servers(false)?;
        let s = self
            .servers
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("That Plex server isn't on your Plex account any more."))?;
        // Try every address at once (one at a time, each dead one cost 3 s)
        // and take the first that answers, preferring a better-ranked one
        // (local before remote before relay) that answers within a moment.
        let (tx, rx) = std::sync::mpsc::channel();
        for (rank, uri) in s.connections.iter().enumerate() {
            let (tx, uri, token) = (tx.clone(), uri.clone(), s.token.clone());
            std::thread::spawn(move || {
                let quick = ureq::AgentBuilder::new()
                    .timeout(Duration::from_secs(3))
                    .build();
                let ok = quick
                    .get(&format!("{uri}/identity"))
                    .set("X-Plex-Token", &token)
                    .set("Accept", "application/json")
                    .call()
                    .is_ok();
                let _ = tx.send((rank, uri, ok));
            });
        }
        drop(tx);
        let started = Instant::now();
        let mut best: Option<(usize, String)> = None;
        let mut first_ok: Option<Instant> = None;
        loop {
            let wait = match first_ok {
                Some(t) => Duration::from_millis(250).saturating_sub(t.elapsed()),
                None => Duration::from_secs(4),
            };
            match rx.recv_timeout(wait) {
                Ok((rank, uri, true)) => {
                    first_ok.get_or_insert_with(Instant::now);
                    if best.as_ref().is_none_or(|b| rank < b.0) {
                        best = Some((rank, uri));
                    }
                    if rank == 0 {
                        break;
                    }
                }
                Ok(_) => {}
                Err(_) => break, // all answered, or the moment is up
            }
        }
        if let Some((_, uri)) = best {
            log::info!(
                "Plex server \"{}\" at {uri} ({} ms)",
                s.name,
                started.elapsed().as_millis()
            );
            if let Some(x) = self.servers.lock().unwrap().get_mut(id) {
                x.uri = Some(uri.clone());
            }
            return Ok((uri, s.token.clone()));
        }
        log::warn!(
            "Plex server \"{}\": none of {} addresses answered",
            s.name,
            s.connections.len()
        );
        bail!(
            "Can't reach the Plex server \"{}\". Check that it's on.",
            s.name
        )
    }

    /// Forget a server's address after a failure, so the next call looks again.
    pub fn forget(&self, id: &str) {
        if let Some(s) = self.servers.lock().unwrap().get_mut(id) {
            s.uri = None;
        }
    }

    /// Full URL (with token) for a server path such as a song's part key.
    pub fn url(&self, id: &str, path: &str) -> Result<String> {
        let (uri, token) = self.resolve(id)?;
        let sep = if path.contains('?') { '&' } else { '?' };
        Ok(format!("{uri}{path}{sep}X-Plex-Token={}", enc(&token)))
    }

    fn server_get(&self, id: &str, path: &str) -> Result<Value> {
        let url = self.url(id, path)?;
        match self
            .agent
            .get(&url)
            .set("Accept", "application/json")
            .call()
        {
            Ok(r) => Ok(r.into_json()?),
            Err(e) => {
                self.forget(id);
                bail!("The Plex server didn't answer: {e}")
            }
        }
    }

    /// Music libraries on every server of the account.
    pub fn libraries(&self) -> Result<Vec<PlexLibrary>> {
        self.refresh_servers(true)?;
        let servers: Vec<(String, String)> = self
            .servers
            .lock()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.name.clone()))
            .collect();
        // Every server at once: one that's off mustn't hold up the rest.
        let answers: Vec<(String, String, Result<Value>)> = std::thread::scope(|sc| {
            let jobs: Vec<_> = servers
                .into_iter()
                .map(|(id, name)| {
                    sc.spawn(move || {
                        let r = self.server_get(&id, "/library/sections");
                        (id, name, r)
                    })
                })
                .collect();
            jobs.into_iter().filter_map(|j| j.join().ok()).collect()
        });
        let mut out = Vec::new();
        for (id, name, answer) in answers {
            match answer {
                Ok(v) => {
                    for d in v["MediaContainer"]["Directory"]
                        .as_array()
                        .into_iter()
                        .flatten()
                    {
                        if d["type"].as_str() != Some("artist") {
                            continue;
                        }
                        let key = d["key"].as_str().unwrap_or("").to_string();
                        out.push(PlexLibrary {
                            server: name.clone(),
                            server_id: id.clone(),
                            title: d["title"].as_str().unwrap_or("Music").to_string(),
                            path: format!("plex://{id}/{key}"),
                            key,
                            reachable: true,
                        });
                    }
                }
                Err(_) => out.push(PlexLibrary {
                    server: name.clone(),
                    server_id: id.clone(),
                    key: String::new(),
                    title: String::new(),
                    path: String::new(),
                    reachable: false,
                }),
            }
        }
        Ok(out)
    }

    /// Every song in a music library, paged.
    fn all(&self, id: &str, section: &str, kind: u8) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        let size = 1000;
        loop {
            let v = self.server_get(
                id,
                &format!(
                    "/library/sections/{section}/all?type={kind}&X-Plex-Container-Start={}&X-Plex-Container-Size={size}",
                    out.len()
                ),
            )?;
            let items = v["MediaContainer"]["Metadata"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let n = items.len();
            out.extend(items);
            let total = v["MediaContainer"]["totalSize"].as_u64().unwrap_or(0) as usize;
            if n < size || (total > 0 && out.len() >= total) {
                break;
            }
        }
        Ok(out)
    }

    /// Reads a library into track records. `known` maps song paths to
    /// (mtime, size) already stored: those are skipped unless changed.
    /// Returns the changed records and every path seen.
    pub fn read_library(
        &self,
        source: &str,
        known: &HashMap<String, (i64, i64, i64)>,
        art: &crate::art::ArtCache,
        progress: impl Fn(usize, usize),
    ) -> Result<(Vec<TrackRecord>, Vec<String>)> {
        let (id, rest) = split(source).context("bad Plex source")?;
        let section = rest.trim_start_matches('/');
        // Albums carry the genres and the artwork.
        type AlbumDetails = (Option<String>, Option<i64>, Option<String>);
        let mut albums: HashMap<String, AlbumDetails> = HashMap::new();
        for a in self.all(id, section, 9)? {
            let Some(k) = a["ratingKey"].as_str() else {
                continue;
            };
            let genre = a["Genre"]
                .as_array()
                .and_then(|g| g.first())
                .and_then(|g| g["tag"].as_str())
                .map(String::from);
            albums.insert(
                k.to_string(),
                (
                    genre,
                    a["year"].as_i64(),
                    a["thumb"].as_str().map(String::from),
                ),
            );
        }
        let tracks = self.all(id, section, 10)?;
        let total = tracks.len();
        let mut seen = Vec::with_capacity(total);
        let mut recs = Vec::new();
        let mut covers: HashMap<String, Option<(String, [String; 2])>> = HashMap::new();
        for (i, t) in tracks.iter().enumerate() {
            let Some(part) = t["Media"].get(0).and_then(|m| m["Part"].get(0)) else {
                continue;
            };
            let Some(key) = part["key"].as_str() else {
                continue;
            };
            let path = format!("plex://{id}{key}");
            let mtime = t["updatedAt"].as_i64().unwrap_or(0);
            let size = part["size"].as_i64().unwrap_or(0);
            seen.push(path.clone());
            if known
                .get(&path)
                .is_some_and(|k| k.1 == mtime && k.2 == size)
            {
                continue;
            }
            let album_key = t["parentRatingKey"].as_str().unwrap_or("").to_string();
            let (genre, year, thumb) = albums
                .get(&album_key)
                .cloned()
                .unwrap_or((None, None, None));
            let cover = covers
                .entry(album_key)
                .or_insert_with(|| {
                    let thumb = thumb.or_else(|| t["parentThumb"].as_str().map(String::from))?;
                    let url = self
                        .url(id, &format!("/photo/:/transcode?width=600&height=600&minSize=1&upscale=0&url={}", enc(&thumb)))
                        .ok()?;
                    let mut bytes = Vec::new();
                    use std::io::Read;
                    self.agent.get(&url).call().ok()?.into_reader().take(8 << 20).read_to_end(&mut bytes).ok()?;
                    art.ensure(&bytes)
                })
                .clone();
            let album_artist = t["grandparentTitle"]
                .as_str()
                .unwrap_or("Unknown artist")
                .to_string();
            let artist = t["originalTitle"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| album_artist.clone());
            recs.push(TrackRecord {
                path,
                mtime,
                size,
                title: t["title"].as_str().unwrap_or("Unknown title").to_string(),
                artist,
                album_artist,
                album: t["parentTitle"]
                    .as_str()
                    .unwrap_or("Unknown album")
                    .to_string(),
                genre: genre
                    .map(|g| crate::library::normalise_genre(&g))
                    .unwrap_or_else(|| crate::library::UNKNOWN_GENRE.into()),
                year: year.or(t["parentYear"].as_i64()).or(t["year"].as_i64()),
                track_no: t["index"].as_i64(),
                disc_no: t["parentIndex"].as_i64(),
                duration_ms: t["duration"].as_i64().unwrap_or(0),
                has_lyrics: false,
                is_video: false,
                art: cover,
                server_path: part["file"].as_str().map(String::from),
                tempo_tag: None,
            });
            if i % 200 == 0 {
                progress(i, total);
            }
        }
        Ok((recs, seen))
    }

    /// Friendly name for a source path, e.g. "Plex: Home server, Music".
    pub fn label(&self, source: &str) -> Option<String> {
        self.db.setting(&format!("label:{source}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn splits_paths() {
        assert_eq!(
            split("plex://abc123/library/parts/5/17/song.flac"),
            Some(("abc123", "/library/parts/5/17/song.flac"))
        );
        assert_eq!(split("plex://abc/3"), Some(("abc", "/3")));
        assert_eq!(split("C:/music/a.mp3"), None);
        assert_eq!(
            std::path::Path::new("plex://abc/library/parts/5/17/My Song.flac")
                .extension()
                .and_then(|e| e.to_str()),
            Some("flac")
        );
    }
}
