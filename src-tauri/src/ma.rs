//! Music Assistant: a client for its HTTP API, and the shapes we send and read.
//! With one of its players selected, Music Assistant holds the queue and plays
//! it; JukeBox controls it and streams it library songs (see castsrv.rs).
//! Written against server 2.11 (API schema 133).
use crate::db::{Db, TrackInfo};
use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const KEYRING_SERVICE: &str = "com.jukebox.app.musicassistant";
const PORT: u16 = 8095;
/// Setting: allow Spotify songs in the Music Assistant queue.
const SPOTIFY: &str = "ma_spotify";

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct MaStatus {
    pub connected: bool,
    pub url: Option<String>,
    /// The host allows Spotify songs in the shared queue.
    pub spotify: bool,
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MaPlayer {
    pub id: String,
    pub name: String,
    pub group: bool,
}

/// A song in the queue that isn't from JukeBox's library (e.g. from Spotify).
/// Its id is negative, so it can stand beside library songs.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ExtTrack {
    pub id: i64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub image: Option<String>,
    pub duration: f64,
    /// Link to the song on its own service.
    pub url: Option<String>,
    /// "spotify:track:…": JukeBox can play it itself.
    pub uri: Option<String>,
    pub spotify: bool,
}

/// One entry of a Music Assistant queue.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Music Assistant's id for the entry; empty until it has confirmed it.
    pub key: String,
    pub song: Song,
    /// It came with a whole playlist or album, or from Autoplay: nobody picked
    /// this song itself.
    pub listed: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Song {
    /// A library song we stream, and the tag it was queued with (see castsrv.rs).
    Library {
        id: i64,
        tag: String,
    },
    Other(ExtTrack),
}
impl Item {
    pub fn id(&self) -> i64 {
        match &self.song {
            Song::Library { id, .. } => *id,
            Song::Other(t) => t.id,
        }
    }
}

pub struct Ma {
    db: Arc<Db>,
    agent: ureq::Agent,
    /// Address and token; read from the credential store once.
    login: Mutex<Option<(String, String)>>,
    spotify: AtomicBool,
    /// The server's Spotify source, once known.
    source: Mutex<Option<String>>,
}

fn keyring() -> Result<keyring::Entry> {
    Ok(keyring::Entry::new(KEYRING_SERVICE, "token")?)
}

/// "192.168.0.5", "host:8095" or a full URL, as the server's base URL.
pub fn base_url(typed: &str) -> Option<String> {
    let t = typed.trim().trim_end_matches('/');
    let (scheme, rest) = match t.split_once("://") {
        Some((s @ ("http" | "https"), r)) => (s, r),
        Some(_) => return None,
        None => ("http", t),
    };
    let host = rest.split('/').next().unwrap_or("");
    if host.is_empty() || host.contains(char::is_whitespace) {
        return None;
    }
    let has_port = host
        .rsplit_once(':')
        .is_some_and(|(_, p)| p.parse::<u16>().is_ok());
    Some(if has_port || scheme == "https" {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}:{PORT}")
    })
}

impl Ma {
    pub fn new(db: Arc<Db>) -> Self {
        let login = db.setting("ma_url").filter(|u| !u.is_empty()).zip(
            keyring()
                .ok()
                .and_then(|k| k.get_password().ok())
                .filter(|t| !t.is_empty()),
        );
        Self {
            spotify: AtomicBool::new(db.setting(SPOTIFY).as_deref() == Some("1")),
            source: Mutex::new(None),
            db,
            agent: ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(4))
                // Starting a song waits for the speaker, which can be slow.
                .timeout_read(Duration::from_secs(30))
                .build(),
            login: Mutex::new(login),
        }
    }

    fn login(&self) -> Option<(String, String)> {
        self.login.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub fn connected(&self) -> bool {
        self.login().is_some()
    }
    pub fn url(&self) -> Option<String> {
        self.login().map(|l| l.0)
    }
    pub fn spotify_allowed(&self) -> bool {
        self.spotify.load(Ordering::Relaxed)
    }
    /// Spotify and library songs share one queue.
    pub fn mixed(&self) -> bool {
        self.spotify_allowed() && self.connected()
    }
    pub fn allow_spotify(&self, on: bool) {
        self.spotify.store(on, Ordering::Relaxed);
        self.db.set_setting(SPOTIFY, if on { "1" } else { "0" });
    }
    pub fn status(&self) -> MaStatus {
        MaStatus {
            connected: self.connected(),
            url: self.db.setting("ma_url").filter(|u| !u.is_empty()),
            spotify: self.spotify_allowed(),
        }
    }

    /// Looks for a server at the names it and Home Assistant use at home.
    pub fn find(&self) -> Option<String> {
        ["musicassistant.local", "homeassistant.local", "localhost"]
            .iter()
            .filter_map(|h| base_url(h))
            .find(|u| self.info(u).is_ok())
    }

    fn info(&self, base: &str) -> Result<()> {
        let v: Value = self
            .agent
            .get(&format!("{base}/info"))
            .timeout(Duration::from_secs(5))
            .call()
            .map_err(|_| anyhow!("Can't reach Music Assistant at {base}."))?
            .into_json()
            .unwrap_or(Value::Null);
        if v["schema_version"].is_null() {
            bail!("{base} isn't a Music Assistant server.");
        }
        Ok(())
    }

    pub fn connect(&self, typed: &str, token: &str) -> Result<()> {
        let base = base_url(typed).context("That isn't a valid address.")?;
        let token = token.trim();
        if token.is_empty() {
            bail!("Paste a Music Assistant token.");
        }
        self.info(&base)?;
        self.request(&base, token, "players/all", json!({}))?;
        keyring()?
            .set_password(token)
            .context("Couldn't save the token to the credential store")?;
        self.db.set_setting("ma_url", &base);
        *self.login.lock().unwrap_or_else(|e| e.into_inner()) = Some((base, token.into()));
        Ok(())
    }

    pub fn disconnect(&self) {
        if let Ok(k) = keyring() {
            let _ = k.delete_credential();
        }
        *self.login.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn call(&self, command: &str, args: Value) -> Result<Value> {
        let (base, token) = self
            .login()
            .context("Connect Music Assistant in Music sources first.")?;
        self.request(&base, &token, command, args)
    }

    fn request(&self, base: &str, token: &str, command: &str, args: Value) -> Result<Value> {
        let res = self
            .agent
            .post(&format!("{base}/api"))
            .set("Authorization", &format!("Bearer {token}"))
            .send_json(json!({ "message_id": "jukebox", "command": command, "args": args }));
        match res {
            Ok(r) => {
                let text = r.into_string()?;
                Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
            }
            Err(ureq::Error::Status(401, _)) => {
                bail!("Music Assistant didn't accept the token. Make a new one and connect again.")
            }
            Err(ureq::Error::Status(code, r)) => {
                let text = r.into_string().unwrap_or_default();
                let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                let why = v["details"].as_str().unwrap_or(&text).trim().to_string();
                log::warn!("music assistant: {command}: {code} {why}");
                if why.is_empty() {
                    bail!("Music Assistant returned error {code}.");
                }
                bail!("Music Assistant: {why}")
            }
            Err(ureq::Error::Transport(e)) => {
                log::warn!("music assistant: {command}: {:?}", e.kind());
                bail!("Can't reach Music Assistant.")
            }
        }
    }

    /// A Spotify song for the queue, with all its details: given only a link,
    /// Music Assistant asks Spotify for them, which can take half a minute.
    pub fn spotify_media(&self, t: &ExtTrack) -> Value {
        let uri = t.uri.clone().unwrap_or_default();
        let mut source = self.source.lock().unwrap_or_else(|e| e.into_inner());
        if source.is_none() {
            *source = self.call("providers", json!({})).ok().and_then(|v| {
                let all = v.as_array()?;
                let p = all
                    .iter()
                    .find(|p| p["domain"].as_str() == Some("spotify"))?;
                Some(p["instance_id"].as_str()?.to_string())
            });
        }
        match (&*source, uri.strip_prefix("spotify:track:")) {
            (Some(s), Some(id)) => spotify_track(s, id, t),
            _ => json!(spotify_uri(&uri).unwrap_or(uri)),
        }
    }

    pub fn players(&self) -> Result<Vec<MaPlayer>> {
        Ok(read_players(&self.call("players/all", json!({}))?))
    }
}

pub fn read_players(v: &Value) -> Vec<MaPlayer> {
    let mut list: Vec<MaPlayer> = v
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| {
            p["available"].as_bool().unwrap_or(false)
                && p["enabled"].as_bool().unwrap_or(true)
                && !p["hide_in_ui"].as_bool().unwrap_or(false)
        })
        .filter_map(|p| {
            Some(MaPlayer {
                id: p["player_id"].as_str()?.to_string(),
                name: p["name"]
                    .as_str()
                    .or(p["display_name"].as_str())?
                    .to_string(),
                group: p["type"].as_str() == Some("group"),
            })
        })
        .collect();
    list.sort_by_key(|p| p.name.to_lowercase());
    list
}

/// A library song as Music Assistant's "Track", with our own details. It
/// always has a picture: for songs without one, Music Assistant re-reads the
/// file's tags and would replace them.
pub fn track_media(stream_base: &str, tag: &str, t: &TrackInfo) -> Value {
    let url = format!("{stream_base}/t/{}/{tag}", t.id);
    let art = t.art.as_deref().unwrap_or("none");
    let image = json!({
        "type": "thumb",
        "path": format!("{stream_base}/art/{art}.jpg"),
        "provider": "builtin",
        "remotely_accessible": false,
    });
    let named = |kind: &str, name: &str| json!({ "media_type": kind, "item_id": name, "provider": "builtin", "name": name });
    let mut m = json!({
        "media_type": "track",
        "item_id": url,
        "provider": "builtin",
        "name": t.title,
        "duration": t.duration,
        "artists": [named("artist", &t.artist)],
        "provider_mappings": [{
            "item_id": url,
            "provider_domain": "builtin",
            "provider_instance": "builtin",
        }],
        "metadata": { "images": [image] },
    });
    if !t.album.is_empty() {
        let mut album = named("album", &t.album);
        album["image"] = image;
        m["album"] = album;
    }
    m
}

fn spotify_track(source: &str, id: &str, t: &ExtTrack) -> Value {
    let images: Vec<Value> = t
        .image
        .iter()
        .map(|i| json!({ "type": "thumb", "path": i, "provider": source, "remotely_accessible": true }))
        .collect();
    json!({
        "media_type": "track",
        "item_id": id,
        "provider": source,
        "name": t.title,
        "duration": t.duration,
        "artists": [{ "media_type": "artist", "item_id": t.artist, "provider": source, "name": t.artist }],
        "provider_mappings": [{
            "item_id": id,
            "provider_domain": "spotify",
            "provider_instance": source,
            "url": t.url,
        }],
        "metadata": { "images": images },
    })
}

/// The song and tag in one of our stream URLs.
pub fn our_song(url: &str, secret: &str) -> Option<(i64, String)> {
    let (_, rest) = url.split_once(&format!("/{secret}/t/"))?;
    let mut p = rest.split('/');
    let id = p.next()?.parse().ok()?;
    Some((id, p.next().unwrap_or("0").to_string()))
}

fn ext_id(uri: &str) -> i64 {
    // FNV-1a, kept within what JavaScript numbers hold exactly.
    let h = uri.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    -((h >> 12) as i64) - 1
}

/// A Spotify song from JukeBox's own Spotify pages.
pub fn spotify_song(
    uri: &str,
    title: &str,
    artist: &str,
    image: Option<String>,
    duration: f64,
) -> ExtTrack {
    ExtTrack {
        id: ext_id(uri),
        title: title.into(),
        artist: artist.into(),
        album: String::new(),
        image,
        duration,
        url: uri
            .strip_prefix("spotify:track:")
            .map(|i| format!("https://open.spotify.com/track/{i}")),
        uri: Some(uri.into()),
        spotify: true,
    }
}

pub fn read_item(v: &Value, base: &str, secret: &str) -> Option<Item> {
    let key = v["queue_item_id"].as_str()?.to_string();
    let m = &v["media_item"];
    let listed =
        v["origin"]["container"].is_object() || v["added_by_autoplay"].as_bool().unwrap_or(false);
    let item_id = m["item_id"].as_str().unwrap_or("");
    if let Some((id, tag)) = our_song(item_id, secret) {
        return Some(Item {
            key,
            song: Song::Library { id, tag },
            listed,
        });
    }
    let names = m["artists"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a["name"].as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let picture = [
        &v["image"],
        &m["album"]["image"],
        &m["metadata"]["images"][0],
    ]
    .into_iter()
    .find(|i| i.is_object());
    let image = picture.and_then(|i| {
        let path = i["path"].as_str().unwrap_or("");
        if path.starts_with("https://") {
            return Some(path.to_string());
        }
        Some(format!(
            "{base}/imageproxy/{}?size=500",
            i["proxy_id"].as_str()?
        ))
    });
    let spotify_id = m["provider_mappings"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["provider_domain"].as_str() == Some("spotify"))
        .and_then(|p| p["item_id"].as_str())
        .or_else(|| {
            let from_spotify = m["provider"].as_str().unwrap_or("").starts_with("spotify");
            (from_spotify && !item_id.is_empty()).then_some(item_id)
        });
    let uri = spotify_id.map(|i| format!("spotify:track:{i}"));
    // One id per Spotify song, wherever we met it.
    let id = ext_id(uri.as_deref().or(m["uri"].as_str()).unwrap_or(&key));
    Some(Item {
        song: Song::Other(ExtTrack {
            id,
            uri,
            title: m["name"]
                .as_str()
                .or(v["name"].as_str())
                .unwrap_or("")
                .to_string(),
            artist: names,
            album: m["album"]["name"].as_str().unwrap_or("").to_string(),
            image,
            duration: v["duration"]
                .as_f64()
                .or(m["duration"].as_f64())
                .unwrap_or(0.0),
            url: spotify_id.map(|i| format!("https://open.spotify.com/track/{i}")),
            spotify: spotify_id.is_some(),
        }),
        key,
        listed,
    })
}

/// "spotify:track:ID" as Music Assistant writes it: "spotify://track/ID".
pub fn spotify_uri(uri: &str) -> Option<String> {
    let mut p = uri.split(':');
    match (p.next(), p.next(), p.next(), p.next()) {
        (Some("spotify"), Some(kind @ ("track" | "playlist" | "album")), Some(id), None)
            if !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            Some(format!("spotify://{kind}/{id}"))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let f = |s| base_url(s);
        assert_eq!(f("192.168.0.5").as_deref(), Some("http://192.168.0.5:8095"));
        assert_eq!(
            f(" http://ha.local:8095/ ").as_deref(),
            Some("http://ha.local:8095")
        );
        assert_eq!(
            f("https://ma.example.com/x").as_deref(),
            Some("https://ma.example.com")
        );
        assert_eq!(f("ftp://x"), None);
        assert_eq!(f("  "), None);
    }

    #[test]
    fn our_songs_come_back_as_library_songs() {
        let t = TrackInfo {
            id: 42,
            title: "Song".into(),
            artist: "Band".into(),
            album: "LP".into(),
            art: None,
            duration: 200.0,
        };
        let m = track_media("http://10.0.0.2:47810/s3cret", "ab12", &t);
        let v = json!({ "queue_item_id": "k", "media_item": m });
        let song = Song::Library {
            id: 42,
            tag: "ab12".into(),
        };
        assert_eq!(read_item(&v, "", "s3cret").unwrap().song, song);
        // Someone else's stream isn't ours.
        assert!(read_item(&v, "", "other").unwrap().id() < 0);
        assert!(
            m["metadata"]["images"][0]["path"]
                .as_str()
                .unwrap()
                .ends_with("/art/none.jpg")
        );
    }

    #[test]
    fn reads_spotify_songs() {
        let v = json!({ "queue_item_id": "k", "duration": 180, "media_item": {
            "uri": "library://track/9", "provider": "library", "item_id": "9", "name": "Dancing Queen",
            "artists": [{ "name": "ABBA" }, { "name": "Guest" }],
            "album": { "name": "Arrival", "image": { "path": "/x.jpg", "proxy_id": "p1" } },
            "provider_mappings": [{ "provider_domain": "spotify", "item_id": "abc" }] } });
        let Song::Other(t) = read_item(&v, "http://ma:8095", "s").unwrap().song else {
            panic!("not external")
        };
        assert_eq!(
            (t.title.as_str(), t.artist.as_str()),
            ("Dancing Queen", "ABBA, Guest")
        );
        assert_eq!(
            t.image.as_deref(),
            Some("http://ma:8095/imageproxy/p1?size=500")
        );
        assert_eq!(t.url.as_deref(), Some("https://open.spotify.com/track/abc"));
        assert!(t.spotify && t.id < 0 && t.id > -(1 << 53));
    }

    #[test]
    fn tells_picked_songs_from_a_playlists() {
        let read = |origin: Value| {
            let v = json!({ "queue_item_id": "k", "origin": origin, "media_item": {} });
            read_item(&v, "", "s").unwrap().listed
        };
        assert!(!read(Value::Null));
        assert!(!read(json!({ "container": null, "item_id": "x" })));
        assert!(read(
            json!({ "container": { "uri": "spotify://playlist/p" } })
        ));
    }

    #[test]
    fn a_spotify_song_sent_with_details_comes_back_the_same() {
        let t = spotify_song(
            "spotify:track:abc",
            "T",
            "A",
            Some("https://i/x".into()),
            9.0,
        );
        let v = json!({ "queue_item_id": "k", "duration": 9.0, "media_item": spotify_track("spotify--1", "abc", &t) });
        assert_eq!(read_item(&v, "", "s").unwrap().song, Song::Other(t));
    }

    #[test]
    fn spotify_uris() {
        assert_eq!(
            spotify_uri("spotify:track:aB1").as_deref(),
            Some("spotify://track/aB1")
        );
        assert_eq!(spotify_uri("spotify:show:aB1"), None);
        assert_eq!(spotify_uri("spotify:track:a/b"), None);
    }
}
