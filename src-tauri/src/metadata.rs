//! Fill gaps in the library from MusicBrainz and the Cover Art Archive:
//! genres for songs that have none (looked up per artist) and artwork for
//! albums that have none. Opt-in, never overwrites a tag, never writes to
//! the music files. Results (including misses) are cached in SQLite.
//!
//! MusicBrainz asks clients to stay at or below 1 request per second and to
//! send a descriptive User-Agent; both are honoured here.

use crate::db::Db;
use crate::library::{Library, UNKNOWN_GENRE, normalise_genre};
use serde::Serialize;
use serde_json::Value;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

const MB: &str = "https://musicbrainz.org/ws/2";
const CAA: &str = "https://coverartarchive.org";
/// MusicBrainz wants an app name, version and a way to reach the project.
/// Set `repository` in Cargo.toml once the project is public.
pub fn user_agent() -> String {
    let contact = match env!("CARGO_PKG_REPOSITORY") {
        "" => "open-source party music player",
        repo => repo,
    };
    format!("JukeBox/{} ( {contact} )", env!("CARGO_PKG_VERSION"))
}
/// Pause when MusicBrainz keeps refusing, and how many pauses before giving up for this run.
const BUSY_PAUSE_SECS: u64 = 120;
const BUSY_PAUSES: u32 = 3;

/// MusicBrainz is limiting requests (HTTP 503) even after backing off.
#[derive(Debug)]
struct Busy;
impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("MusicBrainz is limiting requests")
    }
}
impl std::error::Error for Busy {}
/// Re-check misses after this many days (MusicBrainz keeps growing).
const RECHECK_DAYS: i64 = 30;

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct LookupStatus {
    pub enabled: bool,
    pub running: bool,
    pub done: usize,
    pub total: usize,
    pub phase: String,
    pub missing_genre: i64,
    pub missing_art: i64,
    pub found_genres: usize,
    pub found_art: usize,
}

pub struct Lookup {
    lib: Arc<Library>,
    running: AtomicBool,
    cancel: AtomicBool,
    status: Mutex<LookupStatus>,
}

impl Lookup {
    pub fn new(lib: Arc<Library>) -> Arc<Self> {
        Arc::new(Self {
            lib,
            running: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            status: Mutex::default(),
        })
    }

    fn db(&self) -> &Db {
        &self.lib.db
    }

    pub fn enabled(&self) -> bool {
        self.db().setting("lookup_enabled").as_deref() == Some("1")
    }

    pub fn status(&self) -> LookupStatus {
        let mut s = self.status.lock().unwrap().clone();
        s.enabled = self.enabled();
        s.running = self.running.load(Ordering::SeqCst);
        if let Ok((g, a)) = self.db().missing_counts() {
            s.missing_genre = g;
            s.missing_art = a;
        }
        s
    }

    fn emit(&self, app: &AppHandle) {
        let _ = app.emit("lookup://status", self.status());
    }

    fn set(&self, app: &AppHandle, f: impl FnOnce(&mut LookupStatus)) {
        f(&mut self.status.lock().unwrap());
        self.emit(app);
    }

    pub fn set_enabled(self: &Arc<Self>, app: AppHandle, on: bool) {
        self.db()
            .set_setting("lookup_enabled", if on { "1" } else { "0" });
        if on {
            self.start(app);
        } else {
            self.cancel.store(true, Ordering::SeqCst);
            self.emit(&app);
        }
    }

    /// Run in the background (no-op if already running).
    pub fn start(self: &Arc<Self>, app: AppHandle) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        self.cancel.store(false, Ordering::SeqCst);
        let me = self.clone();
        std::thread::spawn(move || {
            me.set(&app, |s| {
                *s = LookupStatus {
                    phase: "Getting ready".into(),
                    ..Default::default()
                }
            });
            if let Err(e) = me.run(&app) {
                log::warn!("lookup stopped: {e:#}");
                let msg = if e.is::<Busy>() {
                    "Stopped: MusicBrainz is limiting requests. What was found is saved; \
                     the rest is tried again after the next scan, or press Look up again later."
                        .to_string()
                } else {
                    format!("Stopped: {e}")
                };
                me.set(&app, |s| s.phase = msg);
            }
            let _ = me.db().normalise_genres(normalise_genre);
            me.running.store(false, Ordering::SeqCst);
            me.emit(&app);
            let _ = app.emit("library://changed", ());
        });
    }

    /// Sleep in small steps so turning the look-up off takes effect quickly.
    /// Returns false if cancelled.
    fn wait(&self, secs: u64) -> bool {
        for _ in 0..secs * 4 {
            if self.cancel.load(Ordering::SeqCst) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        true
    }

    /// Run one item's look-up; when MusicBrainz is busy, pause and retry it.
    fn patiently<T>(
        &self,
        app: &AppHandle,
        mut f: impl FnMut() -> anyhow::Result<T>,
    ) -> anyhow::Result<Option<T>> {
        let mut pauses = 0;
        loop {
            match f() {
                Err(e) if e.is::<Busy>() && pauses < BUSY_PAUSES => {
                    pauses += 1;
                    let phase = self.status.lock().unwrap().phase.clone();
                    self.set(app, |s| {
                        s.phase = format!("MusicBrainz is busy, so JukeBox is waiting {} minutes before carrying on", BUSY_PAUSE_SECS / 60)
                    });
                    if !self.wait(BUSY_PAUSE_SECS) {
                        return Ok(None);
                    }
                    self.set(app, |s| s.phase = phase);
                }
                r => return r.map(Some),
            }
        }
    }

    fn run(&self, app: &AppHandle) -> anyhow::Result<()> {
        let mb = Client::new();
        let artists = self.db().artists_missing_genre(RECHECK_DAYS)?;
        let albums = self.db().albums_missing_art(RECHECK_DAYS)?;
        let total = artists.len() + albums.len();
        self.set(app, |s| s.total = total);

        for (i, name) in artists.iter().enumerate() {
            if self.cancel.load(Ordering::SeqCst) {
                return Ok(());
            }
            self.set(app, |s| {
                s.done = i;
                s.phase = format!("Looking up genres: {name}");
            });
            // Full credit first ("Above & Beyond" is one act), then the main
            // artist of a collaboration ("Chicane Feat. Bryan Adams" -> "Chicane").
            let key = primary_artist(name);
            let mut candidates = vec![name.clone()];
            if key != *name && !key.is_empty() {
                candidates.push(key.clone());
            }
            let Some(found) = self.patiently(app, || {
                for cand in &candidates {
                    if let Some(g) = self.db().cached_artist_genre(cand) {
                        return Ok(Some((None, g)));
                    }
                    if let Some(f) = mb.artist_genre(cand)? {
                        return Ok(Some(f));
                    }
                }
                Ok(None)
            })?
            else {
                return Ok(()); // cancelled
            };
            let (mbid, genre) = match &found {
                Some((id, g)) => (id.clone(), Some(normalise_genre(g))),
                None => (None, None),
            };
            let genre = genre.filter(|g| g != UNKNOWN_GENRE);
            self.db()
                .cache_artist(name, mbid.as_deref(), genre.as_deref())?;
            if key != *name && genre.is_some() {
                self.db()
                    .cache_artist(&key, mbid.as_deref(), genre.as_deref())?;
            }
            if let Some(g) = genre {
                let n = self.db().fill_artist_genre(name, &g)?;
                self.set(app, |s| s.found_genres += n);
                if n > 0 && i % 10 == 0 {
                    let _ = app.emit("library://changed", ());
                }
            }
        }

        for (j, (id, title, artist)) in albums.iter().enumerate() {
            if self.cancel.load(Ordering::SeqCst) {
                return Ok(());
            }
            self.set(app, |s| {
                s.done = artists.len() + j;
                s.phase = format!("Finding artwork: {title}");
            });
            let Some(rg) =
                self.patiently(app, || mb.release_group(title, &primary_artist(artist)))?
            else {
                return Ok(()); // cancelled
            };
            let mut found = false;
            if let Some(rg) = &rg {
                if let Some(bytes) = mb.front_cover(rg)? {
                    if let Some((hash, colors)) = self.lib.art.ensure(&bytes) {
                        self.db().fill_album_art(*id, &hash, &colors)?;
                        found = true;
                        self.set(app, |s| s.found_art += 1);
                        let _ = app.emit("library://changed", ());
                    }
                }
            }
            self.db().cache_album(*id, rg.as_deref(), found)?;
        }
        self.set(app, |s| {
            s.done = total;
            s.phase = "Done".into();
        });
        Ok(())
    }
}

/// HTTP client that keeps to MusicBrainz's rate limit: one request a
/// second, slowing down for the rest of the run once it has been throttled.
struct Client {
    agent: ureq::Agent,
    last: Mutex<Option<Instant>>,
    interval: Mutex<Duration>,
}

impl Client {
    fn new() -> Self {
        let agent = ureq::AgentBuilder::new()
            .user_agent(&user_agent())
            .timeout(Duration::from_secs(20))
            .build();
        Self {
            agent,
            last: Mutex::new(None),
            interval: Mutex::new(Duration::from_millis(1500)),
        }
    }

    fn pace(&self) {
        let interval = *self.interval.lock().unwrap();
        let mut last = self.last.lock().unwrap();
        if let Some(t) = *last {
            std::thread::sleep(interval.saturating_sub(t.elapsed()));
        }
        *last = Some(Instant::now());
    }

    /// GET a MusicBrainz JSON resource. Ok(None) on 404. When throttled (503)
    /// it waits as asked (Retry-After) or backs off, and returns `Busy` if
    /// MusicBrainz still refuses after about a minute and a half.
    fn mb(&self, path: &str, query: &[(&str, &str)]) -> anyhow::Result<Option<Value>> {
        const BACKOFF: [u64; 4] = [5, 15, 30, 45];
        for attempt in 0..=BACKOFF.len() {
            self.pace();
            let mut req = self.agent.get(&format!("{MB}/{path}")).query("fmt", "json");
            for (k, v) in query {
                req = req.query(k, v);
            }
            match req.call() {
                Ok(r) => return Ok(Some(r.into_json()?)),
                Err(ureq::Error::Status(404, _)) => return Ok(None),
                Err(ureq::Error::Status(503 | 429, r)) => {
                    // Throttled: go slower from now on, then wait before retrying.
                    let mut iv = self.interval.lock().unwrap();
                    *iv = (*iv * 2).min(Duration::from_secs(4));
                    drop(iv);
                    let Some(&backoff) = BACKOFF.get(attempt) else {
                        break;
                    };
                    let asked = r
                        .header("Retry-After")
                        .and_then(|v| v.trim().parse::<u64>().ok())
                        .unwrap_or(0);
                    std::thread::sleep(Duration::from_secs(asked.clamp(backoff, 120)));
                }
                Err(ureq::Error::Status(code, _)) => {
                    anyhow::bail!("MusicBrainz returned error {code}")
                }
                Err(ureq::Error::Transport(t)) => {
                    // When busy, MusicBrainz may drop the connection instead of
                    // answering 503: treat it the same. A failed name lookup
                    // means there's no internet.
                    if t.kind() == ureq::ErrorKind::Dns {
                        anyhow::bail!("Can't reach MusicBrainz. Check the internet connection.");
                    }
                    log::warn!("MusicBrainz connection dropped: {t}");
                    let mut iv = self.interval.lock().unwrap();
                    *iv = (*iv * 2).min(Duration::from_secs(4));
                    drop(iv);
                    let Some(&backoff) = BACKOFF.get(attempt) else {
                        break;
                    };
                    std::thread::sleep(Duration::from_secs(backoff));
                }
            }
        }
        Err(Busy.into())
    }

    /// (artist MBID, top genre) for a confidently matched artist.
    fn artist_genre(&self, name: &str) -> anyhow::Result<Option<(Option<String>, String)>> {
        let q = format!("artist:\"{}\"", escape(name));
        let Some(res) = self.mb("artist", &[("query", &q), ("limit", "5")])? else {
            return Ok(None);
        };
        let Some(id) = best_match(&res["artists"], name, |a| a["name"].as_str(), 95) else {
            return Ok(None);
        };
        let Some(full) = self.mb(&format!("artist/{id}"), &[("inc", "genres")])? else {
            return Ok(None);
        };
        Ok(top_genre(&full["genres"]).map(|g| (Some(id), g)))
    }

    /// Release-group MBID for an album title + artist.
    fn release_group(&self, title: &str, artist: &str) -> anyhow::Result<Option<String>> {
        for t in [title.to_string(), strip_brackets(title)] {
            if t.is_empty() {
                continue;
            }
            let q = format!(
                "releasegroup:\"{}\" AND artist:\"{}\"",
                escape(&t),
                escape(artist)
            );
            if let Some(res) = self.mb("release-group", &[("query", &q), ("limit", "5")])? {
                if let Some(id) =
                    best_match(&res["release-groups"], &t, |r| r["title"].as_str(), 90)
                {
                    return Ok(Some(id));
                }
            }
            if t == strip_brackets(title) {
                break;
            }
        }
        Ok(None)
    }

    /// Front cover from the Cover Art Archive (500px), if there is one.
    fn front_cover(&self, release_group: &str) -> anyhow::Result<Option<Vec<u8>>> {
        let url = format!("{CAA}/release-group/{release_group}/front-500");
        match self.agent.get(&url).call() {
            Ok(r) => {
                let mut buf = Vec::new();
                r.into_reader()
                    .take(15 * 1024 * 1024)
                    .read_to_end(&mut buf)?;
                Ok(Some(buf))
            }
            Err(ureq::Error::Status(404, _)) => Ok(None),
            Err(ureq::Error::Status(_, _)) => Ok(None),
            Err(e) => Err(anyhow::anyhow!("Can't reach the Cover Art Archive ({e}).")),
        }
    }
}

/// Lucene special characters must be escaped inside MusicBrainz queries.
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if "+-&|!(){}[]^\"~*?:\\/".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn simplify(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .collect::<String>()
        .to_lowercase()
}

/// First result with score >= `min` whose name matches ours (ignoring case/punctuation).
fn best_match(
    list: &Value,
    want: &str,
    name: impl Fn(&Value) -> Option<&str>,
    min: i64,
) -> Option<String> {
    let want = simplify(want);
    list.as_array()?
        .iter()
        .filter(|x| x["score"].as_i64().unwrap_or(0) >= min)
        .find(|x| name(x).map(simplify).as_deref() == Some(want.as_str()))
        .and_then(|x| x["id"].as_str().map(str::to_string))
}

/// Most-voted genre.
fn top_genre(genres: &Value) -> Option<String> {
    genres
        .as_array()?
        .iter()
        .filter_map(|g| Some((g["name"].as_str()?, g["count"].as_i64().unwrap_or(0))))
        .max_by_key(|(_, c)| *c)
        .map(|(n, _)| n.to_string())
}

/// "Chicane Feat. Bryan Adams" -> "Chicane"; "Calvin Harris & Dua Lipa" -> "Calvin Harris".
pub fn primary_artist(name: &str) -> String {
    let lower = name.to_lowercase();
    let mut cut = name.len();
    for sep in [
        " feat. ",
        " feat ",
        " ft. ",
        " ft ",
        " featuring ",
        " & ",
        " x ",
        " vs. ",
        " vs ",
        " and ",
        ", ",
        " with ",
    ] {
        if let Some(i) = lower.find(sep) {
            cut = cut.min(i);
        }
    }
    name[..cut].trim().to_string()
}

/// "Ibiza Anthems (Deluxe Edition) [2CD]" -> "Ibiza Anthems"
fn strip_brackets(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0i32;
    for c in s.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = (depth - 1).max(0),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn primary_artist_drops_featured_credits() {
        assert_eq!(primary_artist("Chicane Feat. Bryan Adams"), "Chicane");
        assert_eq!(primary_artist("Calvin Harris & Dua Lipa"), "Calvin Harris");
        assert_eq!(
            primary_artist("Armin van Buuren vs. Tiësto"),
            "Armin van Buuren"
        );
        assert_eq!(primary_artist("Groove Armada"), "Groove Armada");
        // Only used as a fallback after the full credit fails to match.
        assert_eq!(primary_artist("Above & Beyond"), "Above");
    }

    #[test]
    fn query_escaping() {
        assert_eq!(escape("AC/DC"), "AC\\/DC");
        assert_eq!(escape("Hits! (Vol. 1)"), "Hits\\! \\(Vol. 1\\)");
    }

    #[test]
    fn brackets_are_stripped() {
        assert_eq!(
            strip_brackets("Ibiza Anthems (Deluxe Edition) [2CD]"),
            "Ibiza Anthems"
        );
        assert_eq!(strip_brackets("Plain"), "Plain");
    }

    #[test]
    fn matches_need_score_and_name() {
        let list = json!([
            { "id": "a", "score": 100, "name": "Groove Armada" },
            { "id": "b", "score": 100, "name": "Groove Armada Tribute Band" },
        ]);
        assert_eq!(
            best_match(&list, "groove armada", |x| x["name"].as_str(), 95).as_deref(),
            Some("a")
        );
        let weak = json!([{ "id": "c", "score": 80, "name": "Groove Armada" }]);
        assert_eq!(
            best_match(&weak, "Groove Armada", |x| x["name"].as_str(), 95),
            None
        );
        let other = json!([{ "id": "d", "score": 100, "name": "Basement Jaxx" }]);
        assert_eq!(
            best_match(&other, "Groove Armada", |x| x["name"].as_str(), 95),
            None
        );
    }

    #[test]
    fn picks_most_voted_genre() {
        let g = json!([
            { "name": "electronic", "count": 3 },
            { "name": "big beat", "count": 7 },
            { "name": "house", "count": 5 },
        ]);
        assert_eq!(top_genre(&g).as_deref(), Some("big beat"));
        assert_eq!(top_genre(&json!([])), None);
    }

    /// Hits the real MusicBrainz API: `cargo test musicbrainz_live -- --ignored`
    #[test]
    #[ignore]
    fn musicbrainz_live() {
        let c = Client::new();
        let (id, genre) = c.artist_genre("Daft Punk").unwrap().expect("found");
        eprintln!("Daft Punk -> {id:?} {genre}");
        assert!(id.is_some());
        let rg = c
            .release_group("Discovery", "Daft Punk")
            .unwrap()
            .expect("release group");
        let cover = c.front_cover(&rg).unwrap().expect("cover");
        assert!(cover.len() > 10_000, "cover is {} bytes", cover.len());
    }
}
