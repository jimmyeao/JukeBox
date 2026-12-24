//! Spotify as a separate source, within Spotify's developer terms:
//! - Sign-in is OAuth with PKCE in the user's browser, with their own client ID
//!   (Personal tier). The refresh token goes in the OS credential store.
//! - Playback is Spotify Connect: we ask the user's own Spotify app to play.
//!   Spotify audio never passes through our engine, so no mixing or visuals.
//! - Spotify content (search results, playlists) is fetched live and kept only
//!   in memory; it is never written to our database (Developer Terms IV.3).
//! - Saving songs goes to the user's own Spotify playlists.
use crate::db::Db;
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Must be registered as a Redirect URI in the user's Spotify app settings.
pub const REDIRECT: &str = "http://127.0.0.1:43821/callback";
const PORT: u16 = 43821;
const SCOPES: &str = "streaming user-read-email user-read-private \
    user-read-playback-state user-modify-playback-state \
    playlist-read-private playlist-read-collaborative playlist-modify-private playlist-modify-public";
const API: &str = "https://api.spotify.com/v1";
const KEYRING_SERVICE: &str = "com.jukebox.app.spotify";

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SpotifyStatus {
    pub client_id: Option<String>,
    pub connected: bool,
    pub user: Option<String>,
    pub user_id: Option<String>,
    pub redirect_uri: &'static str,
    /// Signed in before in-app playback existed: sign in again to allow it.
    pub needs_reconnect: bool,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SpTrack {
    pub uri: String,
    pub name: String,
    pub artists: String,
    pub album: String,
    pub image: Option<String>,
    pub duration: f64,
    /// Link back to Spotify (required with Spotify metadata and art).
    pub url: Option<String>,
    pub explicit: bool,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SpPlaylist {
    pub id: String,
    pub uri: String,
    pub name: String,
    pub image: Option<String>,
    pub total: u64,
    pub owner_id: String,
    pub url: Option<String>,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SpDevice {
    pub id: Option<String>,
    pub name: String,
    pub kind: String,
    pub active: bool,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SpPlayback {
    pub playing: bool,
    pub device: Option<String>,
    pub track: Option<SpTrack>,
    pub position: f64,
    /// 0 to 1; None when the device doesn't let other apps set its volume.
    pub volume: Option<f64>,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: u64,
    pub next: Option<u64>,
}

struct Token {
    access: String,
    expires: Instant,
}

pub struct Spotify {
    db: Arc<Db>,
    agent: ureq::Agent,
    token: Mutex<Option<Token>>,
    user: Mutex<Option<(String, String)>>,
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn random(n: usize) -> Result<String> {
    let mut buf = vec![0u8; n];
    getrandom::getrandom(&mut buf).map_err(|e| anyhow!("no random source: {e}"))?;
    Ok(b64(&buf))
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

fn query_param(q: &str, key: &str) -> Option<String> {
    q.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| {
            // Percent-decoding for the few characters Spotify sends.
            let mut out = Vec::new();
            let b = v.as_bytes();
            let mut i = 0;
            while i < b.len() {
                if b[i] == b'%'
                    && i + 2 < b.len()
                    && let Ok(x) = u8::from_str_radix(&v[i + 1..i + 3], 16)
                {
                    out.push(x);
                    i += 3;
                    continue;
                }
                out.push(if b[i] == b'+' { b' ' } else { b[i] });
                i += 1;
            }
            String::from_utf8_lossy(&out).into_owned()
        })
    })
}

fn keyring() -> Result<keyring::Entry> {
    Ok(keyring::Entry::new(KEYRING_SERVICE, "refresh-token")?)
}

fn image(v: &Value) -> Option<String> {
    // Images come largest first; take a mid-sized one when there is one.
    let imgs = v.as_array()?;
    let pick = imgs
        .iter()
        .find(|i| i["width"].as_u64().is_some_and(|w| w <= 320))
        .or(imgs.first())?;
    pick["url"].as_str().map(String::from)
}

fn track(v: &Value) -> Option<SpTrack> {
    if v["type"].as_str().is_some_and(|t| t != "track") {
        return None; // podcast episodes in playlists
    }
    Some(SpTrack {
        uri: v["uri"].as_str()?.to_string(),
        name: v["name"].as_str().unwrap_or("").to_string(),
        artists: v["artists"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x["name"].as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default(),
        album: v["album"]["name"].as_str().unwrap_or("").to_string(),
        image: image(&v["album"]["images"]),
        duration: v["duration_ms"].as_f64().unwrap_or(0.0) / 1000.0,
        url: v["external_urls"]["spotify"].as_str().map(String::from),
        explicit: v["explicit"].as_bool().unwrap_or(false),
    })
}

fn playlist(v: &Value) -> Option<SpPlaylist> {
    Some(SpPlaylist {
        id: v["id"].as_str()?.to_string(),
        uri: v["uri"].as_str().unwrap_or("").to_string(),
        name: v["name"].as_str().unwrap_or("").to_string(),
        image: image(&v["images"]),
        // The count moved from `tracks` to `items` in 2026; accept either.
        total: v["items"]["total"]
            .as_u64()
            .or(v["tracks"]["total"].as_u64())
            .unwrap_or(0),
        owner_id: v["owner"]["id"].as_str().unwrap_or("").to_string(),
        url: v["external_urls"]["spotify"].as_str().map(String::from),
    })
}

fn next_offset(v: &Value) -> Option<u64> {
    v["next"].as_str()?;
    Some(v["offset"].as_u64().unwrap_or(0) + v["limit"].as_u64().unwrap_or(0))
}

impl Spotify {
    pub fn new(db: Arc<Db>) -> Self {
        Self {
            db,
            agent: ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(15))
                .build(),
            token: Mutex::new(None),
            user: Mutex::new(None),
        }
    }

    pub fn client_id(&self) -> Option<String> {
        self.db
            .setting("spotify_client_id")
            .filter(|s| !s.is_empty())
    }

    fn has_refresh(&self) -> bool {
        keyring().and_then(|k| Ok(k.get_password()?)).is_ok()
    }

    pub fn status(&self) -> SpotifyStatus {
        let connected = self.client_id().is_some() && self.has_refresh();
        if connected && self.user.lock().unwrap().is_none() {
            let _ = self.load_user();
        }
        let user = self.user.lock().unwrap().clone();
        SpotifyStatus {
            client_id: self.client_id(),
            connected,
            user: user.as_ref().map(|u| u.1.clone()),
            user_id: user.map(|u| u.0),
            redirect_uri: REDIRECT,
            needs_reconnect: connected
                && !self
                    .db
                    .setting("spotify_scope")
                    .unwrap_or_default()
                    .split(' ')
                    .any(|s| s == "streaming"),
        }
    }

    fn load_user(&self) -> Result<()> {
        let me = self.get("/me")?;
        let id = me["id"].as_str().unwrap_or("").to_string();
        let name = me["display_name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(&id)
            .to_string();
        *self.user.lock().unwrap() = Some((id, name));
        Ok(())
    }

    pub fn disconnect(&self) {
        if let Ok(k) = keyring() {
            let _ = k.delete_credential();
        }
        self.db.set_setting("spotify_scope", "");
        *self.token.lock().unwrap() = None;
        *self.user.lock().unwrap() = None;
    }

    /// Runs the browser sign-in. `open` shows the authorise page; this then
    /// waits (up to three minutes) for Spotify to redirect back to us.
    pub fn connect(&self, client_id: &str, open: impl FnOnce(&str) -> Result<()>) -> Result<()> {
        let client_id = client_id.trim();
        if client_id.len() < 20 || !client_id.chars().all(|c| c.is_ascii_alphanumeric()) {
            bail!(
                "That doesn't look like a Spotify Client ID. Copy it from your app's page on developer.spotify.com."
            );
        }
        let listener = TcpListener::bind(("127.0.0.1", PORT))
            .with_context(|| format!("Port {PORT} is in use, so sign-in can't finish. Close the other program and try again."))?;
        listener.set_nonblocking(true)?;

        let verifier = random(64)?;
        let challenge = b64(&Sha256::digest(verifier.as_bytes()));
        let state = random(16)?;
        let url = format!(
            "https://accounts.spotify.com/authorize?client_id={}&response_type=code&redirect_uri={}\
             &code_challenge_method=S256&code_challenge={}&scope={}&state={}",
            enc(client_id),
            enc(REDIRECT),
            challenge,
            enc(SCOPES),
            state
        );
        open(&url)?;

        let deadline = Instant::now() + Duration::from_secs(180);
        let code = loop {
            if Instant::now() > deadline {
                bail!("Spotify sign-in timed out. Try again.");
            }
            let (mut sock, _) = match listener.accept() {
                Ok(s) => s,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            sock.set_nonblocking(false)?;
            sock.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req.split_whitespace().nth(1).unwrap_or("");
            let Some(q) = path.strip_prefix("/callback?") else {
                let _ = sock.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                continue;
            };
            let ok = query_param(q, "state").as_deref() == Some(state.as_str());
            let code = query_param(q, "code").filter(|_| ok);
            let err = query_param(q, "error");
            let msg = if code.is_some() {
                "JukeBox is connected to Spotify. You can close this tab."
            } else {
                "Spotify sign-in didn't finish. Go back to JukeBox and try again."
            };
            let body = format!(
                "<!doctype html><meta charset=utf-8><title>JukeBox</title>\
                 <body style=\"font-family:system-ui;background:#14153a;color:#ecebff;display:grid;place-items:center;height:90vh\">\
                 <p style=\"font-size:20px\">{msg}</p>"
            );
            let _ = sock.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
            match (code, err) {
                (Some(c), _) => break c,
                (None, Some(e)) if e == "access_denied" => bail!("Spotify access wasn't allowed."),
                (None, Some(e)) => bail!("Spotify sign-in failed ({e})."),
                (None, None) => bail!("Spotify sign-in failed. Try again."),
            }
        };

        let res: Value = self
            .agent
            .post("https://accounts.spotify.com/api/token")
            .send_form(&[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", REDIRECT),
                ("client_id", client_id),
                ("code_verifier", &verifier),
            ])
            .map_err(|e| anyhow!("Spotify didn't accept the sign-in: {}", describe(e)))?
            .into_json()?;
        self.db.set_setting("spotify_client_id", client_id);
        self.save_tokens(&res)?;
        self.load_user()?;
        Ok(())
    }

    fn save_tokens(&self, res: &Value) -> Result<String> {
        let access = res["access_token"]
            .as_str()
            .context("no access token")?
            .to_string();
        let secs = res["expires_in"].as_u64().unwrap_or(3600);
        if let Some(scope) = res["scope"].as_str() {
            self.db.set_setting("spotify_scope", scope);
        }
        if let Some(r) = res["refresh_token"].as_str() {
            keyring()?
                .set_password(r)
                .context("Couldn't save the Spotify sign-in to the credential store")?;
        }
        *self.token.lock().unwrap() = Some(Token {
            access: access.clone(),
            expires: Instant::now() + Duration::from_secs(secs.saturating_sub(60)),
        });
        Ok(access)
    }

    /// A current access token for the in-app player (Web Playback SDK).
    pub fn token(&self) -> Result<String> {
        self.access(false)
    }

    fn access(&self, force_refresh: bool) -> Result<String> {
        if !force_refresh
            && let Some(t) = &*self.token.lock().unwrap()
            && Instant::now() < t.expires
        {
            return Ok(t.access.clone());
        }
        let client_id = self.client_id().context("Spotify isn't connected.")?;
        let refresh = keyring()?
            .get_password()
            .map_err(|_| anyhow!("Spotify isn't connected."))?;
        let res = self
            .agent
            .post("https://accounts.spotify.com/api/token")
            .send_form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", &refresh),
                ("client_id", &client_id),
            ]);
        match res {
            Ok(r) => self.save_tokens(&r.into_json()?),
            Err(ureq::Error::Status(400 | 401, _)) => {
                // Revoked or expired: sign in again.
                self.disconnect();
                bail!("Spotify signed JukeBox out. Connect again in Music sources.")
            }
            Err(e) => bail!("Couldn't reach Spotify: {}", describe(e)),
        }
    }

    fn call(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value> {
        let url = if path.starts_with("http") {
            path.to_string()
        } else {
            format!("{API}{path}")
        };
        for attempt in 0..2 {
            let token = self.access(attempt > 0)?;
            let req = self
                .agent
                .request(method, &url)
                .set("Authorization", &format!("Bearer {token}"));
            let res = match &body {
                Some(b) => req.send_json(b.clone()),
                None if method == "GET" => req.call(),
                None => req.set("Content-Length", "0").send_bytes(&[]),
            };
            match res {
                Ok(r) if r.status() == 204 => return Ok(Value::Null),
                Ok(r) => {
                    let text = r.into_string()?;
                    return parse_reply(method, &text);
                }
                Err(ureq::Error::Status(401, _)) if attempt == 0 => continue,
                Err(e) => bail!(describe(e)),
            }
        }
        unreachable!()
    }

    fn get(&self, path: &str) -> Result<Value> {
        self.call("GET", path, None)
    }

    pub fn search(&self, q: &str, offset: u64) -> Result<Page<SpTrack>> {
        // Personal-tier apps get at most 10 results a request.
        let v = self.get(&format!(
            "/search?type=track&limit=10&offset={offset}&q={}",
            enc(q)
        ))?;
        let t = &v["tracks"];
        Ok(Page {
            items: t["items"]
                .as_array()
                .map(|a| a.iter().filter_map(track).collect())
                .unwrap_or_default(),
            total: t["total"].as_u64().unwrap_or(0),
            next: next_offset(t),
        })
    }

    pub fn playlists(&self) -> Result<Vec<SpPlaylist>> {
        let mut out = Vec::new();
        let mut url = format!("{API}/me/playlists?limit=50");
        for _ in 0..20 {
            let v = self.get(&url)?;
            out.extend(
                v["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(playlist),
            );
            match v["next"].as_str() {
                Some(n) => url = n.to_string(),
                None => break,
            }
        }
        Ok(out)
    }

    pub fn playlist_items(&self, id: &str, offset: u64) -> Result<Page<SpTrack>> {
        let v = self.get(&format!(
            "/playlists/{}/items?limit=50&offset={offset}",
            enc(id)
        ))?;
        Ok(Page {
            // Each entry's song was `track`, and is `item` since 2026.
            items: v["items"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|i| {
                            track(if i["item"].is_object() {
                                &i["item"]
                            } else {
                                &i["track"]
                            })
                        })
                        .collect()
                })
                .unwrap_or_default(),
            total: v["total"].as_u64().unwrap_or(0),
            next: next_offset(&v),
        })
    }

    pub fn create_playlist(&self, name: &str) -> Result<SpPlaylist> {
        let v = self.call(
            "POST",
            "/me/playlists",
            Some(json!({ "name": name, "public": false })),
        )?;
        playlist(&v).context("Spotify didn't return the new playlist")
    }

    pub fn add_to_playlist(&self, id: &str, uris: &[String]) -> Result<()> {
        for chunk in uris.chunks(100) {
            self.call(
                "POST",
                &format!("/playlists/{}/items", enc(id)),
                Some(json!({ "uris": chunk })),
            )?;
        }
        Ok(())
    }

    pub fn devices(&self) -> Result<Vec<SpDevice>> {
        let v = self.get("/me/player/devices")?;
        Ok(v["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|d| SpDevice {
                id: d["id"].as_str().map(String::from),
                name: d["name"].as_str().unwrap_or("").to_string(),
                kind: d["type"].as_str().unwrap_or("").to_string(),
                active: d["is_active"].as_bool().unwrap_or(false),
            })
            .collect())
    }

    /// Plays songs (or a playlist from a position) on a Spotify Connect device.
    pub fn play(
        &self,
        device: Option<&str>,
        uris: Vec<String>,
        context: Option<(String, u64)>,
    ) -> Result<()> {
        let q = device
            .map(|d| format!("?device_id={}", enc(d)))
            .unwrap_or_default();
        let body = match context {
            Some((ctx, pos)) => json!({ "context_uri": ctx, "offset": { "position": pos } }),
            None => json!({ "uris": uris }),
        };
        self.call("PUT", &format!("/me/player/play{q}"), Some(body))
            .map(|_| ())
    }

    /// Moves whatever Spotify has on to another Connect device, still playing
    /// if it was. `playing`: the caller knows music was on, even if Spotify
    /// reports a pause halfway through an earlier move. Returns whether music
    /// should now be playing there; with nothing to move, does nothing.
    pub fn transfer(&self, device: &str, playing: bool) -> Result<bool> {
        let now = self.get("/me/player")?;
        let Some(play) = transfer_play(&now, device, playing) else {
            return Ok(now["is_playing"].as_bool().unwrap_or(false));
        };
        let body = json!({ "device_ids": [device], "play": play });
        self.call("PUT", "/me/player", Some(body))?;
        Ok(play)
    }

    pub fn seek(&self, secs: f64) -> Result<()> {
        let ms = (secs.max(0.0) * 1000.0).round() as u64;
        self.call("PUT", &format!("/me/player/seek?position_ms={ms}"), None)
            .map(|_| ())
    }

    pub fn volume(&self, volume: f64) -> Result<()> {
        let pc = (volume.clamp(0.0, 1.0) * 100.0).round() as u64;
        self.call(
            "PUT",
            &format!("/me/player/volume?volume_percent={pc}"),
            None,
        )
        .map(|_| ())
    }

    /// Spotify's own queue: what it plays next.
    pub fn queue(&self) -> Result<Vec<SpTrack>> {
        Ok(upcoming(&self.get("/me/player/queue")?))
    }

    pub fn queue_add(&self, uri: &str) -> Result<()> {
        self.call("POST", &format!("/me/player/queue?uri={}", enc(uri)), None)
            .map(|_| ())
    }

    pub fn pause(&self) -> Result<()> {
        self.call("PUT", "/me/player/pause", None).map(|_| ())
    }

    pub fn resume(&self) -> Result<()> {
        self.call("PUT", "/me/player/play", None).map(|_| ())
    }

    pub fn skip(&self, forward: bool) -> Result<()> {
        self.call(
            "POST",
            if forward {
                "/me/player/next"
            } else {
                "/me/player/previous"
            },
            None,
        )
        .map(|_| ())
    }

    pub fn playback(&self) -> Result<Option<SpPlayback>> {
        let v = self.get("/me/player")?;
        if v.is_null() {
            return Ok(None);
        }
        Ok(Some(SpPlayback {
            playing: v["is_playing"].as_bool().unwrap_or(false),
            device: v["device"]["name"].as_str().map(String::from),
            track: track(&v["item"]),
            position: v["progress_ms"].as_f64().unwrap_or(0.0) / 1000.0,
            volume: v["device"]["volume_percent"]
                .as_f64()
                .filter(|_| v["device"]["supports_volume"].as_bool().unwrap_or(true))
                .map(|p| p / 100.0),
        }))
    }
}

/// Reads a successful reply. Spotify answers some player commands (pause,
/// next) with text that isn't JSON; the command still worked.
fn parse_reply(method: &str, text: &str) -> Result<Value> {
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    match serde_json::from_str(text) {
        Ok(v) => Ok(v),
        Err(_) if method != "GET" => Ok(Value::Null),
        Err(e) => Err(e.into()),
    }
}

/// The songs in a queue reply. With nothing queued, Spotify can repeat the
/// current song instead of sending an empty list.
fn upcoming(v: &Value) -> Vec<SpTrack> {
    let songs: Vec<SpTrack> = v["queue"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(track)
        .collect();
    let current = v["currently_playing"]["uri"].as_str();
    if songs.len() > 1 && songs.iter().all(|t| Some(t.uri.as_str()) == current) {
        return Vec::new();
    }
    songs
}

/// The `play` flag for a transfer to `device`, or None if none is needed.
fn transfer_play(now: &Value, device: &str, playing: bool) -> Option<bool> {
    let is_playing = now["is_playing"].as_bool().unwrap_or(false);
    let play = is_playing || playing;
    let there = now["device"]["id"].as_str() == Some(device);
    if (now.is_null() && !play) || (there && is_playing == play) {
        return None;
    }
    Some(play)
}

/// Plain-language text for a Spotify API error.
fn describe(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, r) => {
            let retry = r.header("Retry-After").map(String::from);
            let body: Value = r.into_json().unwrap_or(Value::Null);
            let reason = body["error"]["reason"].as_str().unwrap_or("").to_string();
            let msg = body["error"]["message"]
                .as_str()
                .or(body["error_description"].as_str())
                .or(body["error"].as_str())
                .unwrap_or("")
                .to_string();
            match (code, reason.as_str()) {
                (404, _) if reason == "NO_ACTIVE_DEVICE" || msg.to_lowercase().contains("device") => {
                    "No Spotify device is available. Open Spotify on this computer, your phone or a speaker, then try again.".into()
                }
                (403, "PREMIUM_REQUIRED") => "Playing songs needs Spotify Premium.".into(),
                (403, _) if msg.to_lowercase().contains("premium") => "Playing songs needs Spotify Premium.".into(),
                (403, _) => format!(
                    "Spotify refused this ({msg}). If you're not the app's owner, ask them to add your Spotify account under User Management."
                ),
                (429, _) => format!("Spotify is busy. Try again in {} seconds.", retry.unwrap_or_else(|| "a few".into())),
                (400, _) if msg.contains("redirect") => {
                    format!("Add {REDIRECT} as a Redirect URI in your Spotify app's settings, then try again.")
                }
                _ if msg.is_empty() => format!("Spotify returned error {code}."),
                _ => format!("Spotify: {msg}"),
            }
        }
        ureq::Error::Transport(t) => format!("couldn't reach Spotify ({})", t.kind()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_callback_and_encodes() {
        assert_eq!(
            query_param("code=AQ%2Bx&state=ab", "code").as_deref(),
            Some("AQ+x")
        );
        assert_eq!(
            query_param("error=access_denied&state=s", "error").as_deref(),
            Some("access_denied")
        );
        assert_eq!(query_param("a=1", "code"), None);
        assert_eq!(enc("Big Love & more"), "Big%20Love%20%26%20more");
        // PKCE S256 test vector from RFC 7636 appendix B.
        let v = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            b64(&Sha256::digest(v.as_bytes())),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn commands_accept_replies_that_are_not_json() {
        assert!(parse_reply("PUT", "8f3kQz").unwrap().is_null());
        assert!(parse_reply("POST", "AbC").unwrap().is_null());
        assert_eq!(parse_reply("POST", r#"{"id":"x"}"#).unwrap()["id"], "x");
        assert!(parse_reply("GET", "AbC").is_err());
    }

    #[test]
    fn an_empty_queue_is_not_the_current_song_repeated() {
        let t =
            |id: &str| json!({ "uri": format!("spotify:track:{id}"), "name": id, "type": "track" });
        let q = |ids: &[&str]| json!({ "currently_playing": t("a"), "queue": ids.iter().map(|i| t(i)).collect::<Vec<_>>() });
        assert_eq!(upcoming(&q(&["a", "a", "a"])).len(), 0);
        assert_eq!(upcoming(&q(&["b", "a"])).len(), 2);
    }

    #[test]
    fn transfers_only_when_there_is_something_to_move() {
        let at = |id: &str, playing: bool| json!({ "device": { "id": id }, "is_playing": playing });
        assert_eq!(transfer_play(&Value::Null, "echo", false), None);
        assert_eq!(transfer_play(&at("pc", true), "echo", false), Some(true));
        assert_eq!(transfer_play(&at("pc", false), "echo", false), Some(false));
        assert_eq!(transfer_play(&at("echo", true), "echo", true), None);
        // Mid-move, Spotify can report nothing, or a pause: keep the music on.
        assert_eq!(transfer_play(&Value::Null, "pc", true), Some(true));
        assert_eq!(transfer_play(&at("pc", false), "pc", true), Some(true));
    }

    #[test]
    fn reads_tracks_in_old_and_new_shapes() {
        let t = json!({"type":"track","uri":"spotify:track:1","name":"Song","duration_ms":200000,
            "artists":[{"name":"A"},{"name":"B"}],"album":{"name":"Al","images":[{"url":"big","width":640},{"url":"mid","width":300}]},
            "external_urls":{"spotify":"https://open.spotify.com/track/1"}});
        let s = track(&t).unwrap();
        assert_eq!(
            (s.artists.as_str(), s.image.as_deref(), s.duration),
            ("A, B", Some("mid"), 200.0)
        );
        assert!(track(&json!({"type":"episode","uri":"x"})).is_none());
        let p = playlist(&json!({"id":"p","name":"P","items":{"total":7},"owner":{"id":"me"}}))
            .unwrap();
        assert_eq!(p.total, 7);
        let p = playlist(&json!({"id":"p","name":"P","tracks":{"total":3},"owner":{"id":"me"}}))
            .unwrap();
        assert_eq!(p.total, 3);
    }
}
