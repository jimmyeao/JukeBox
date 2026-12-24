//! Playing on another device through Music Assistant. While one is selected,
//! Music Assistant holds the queue, and the player's commands go there. They
//! run in order on one thread, so a slow speaker never holds up the screen.
use super::*;
use crate::ma::{ExtTrack, Item, Ma, Song};
use anyhow::{Context as _, Result};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Weak;
use std::time::Instant;

/// Most songs sent at once: Music Assistant limits the size of a request.
const MAX_SONGS: usize = 500;
/// Most songs brought along when the music comes back to this JukeBox.
const MAX_MOVED: usize = 1000;
/// How far ahead the queue is read and shown.
const SHOWN: usize = 200;
/// Auto-DJ adds a song when this much of the last one is left: enough for the
/// device to load it, and not at once when someone empties the queue.
const TOP_UP_SECS: f64 = 40.0;
/// Setting: the queue whose Autoplay we turned off, to turn on again after.
const AUTOPLAY: &str = "output_autoplay";
/// After a command, how long to trust it over what the server still reports.
const HOLD: Duration = Duration::from_millis(3000);

type Job = Box<dyn FnOnce(&Arc<Player>) -> Result<()> + Send>;

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    pub name: String,
}

/// Songs on their way: Music Assistant can take half a minute to look up a
/// Spotify song, so they're shown in the queue before it has them.
#[derive(Clone)]
struct Pending {
    token: u32,
    songs: Vec<Song>,
    next: bool,
    /// Music Assistant has them: the next reading of the queue replaces these.
    done: bool,
}

#[derive(Clone)]
pub(super) struct Snap {
    pub device: Device,
    /// The queue the device plays: its group's, when it's in one.
    queue_id: String,
    pub playing: bool,
    pub volume: f32,
    pub current: Option<Item>,
    /// Entries with an empty key are `pending` ones.
    pub upcoming: Vec<Item>,
    pending: Vec<Pending>,
    /// How many of `upcoming` the device has loaded already.
    pub locked: usize,
    /// Songs waiting beyond the ones in `upcoming`.
    pub more: usize,
    pub error: Option<String>,
    pos: f64,
    at: Instant,
    stamp: f64,
    /// Music Assistant's own Autoplay has been dealt with for this device.
    autoplay_done: bool,
    /// Index, length and current entry: the list is re-read when they change.
    seen: Option<(i64, i64, String, i64)>,
    listed: Instant,
    hold_playing: Option<Instant>,
    hold_volume: Option<Instant>,
}

impl Snap {
    fn new(device: Device) -> Self {
        Self {
            queue_id: device.id.clone(),
            device,
            playing: false,
            volume: 0.5,
            current: None,
            upcoming: Vec::new(),
            pending: Vec::new(),
            locked: 0,
            more: 0,
            error: None,
            pos: 0.0,
            at: Instant::now(),
            stamp: 0.0,
            autoplay_done: false,
            seen: None,
            listed: Instant::now(),
            hold_playing: None,
            hold_volume: None,
        }
    }
    pub fn position(&self) -> f64 {
        self.pos
            + if self.playing {
                self.at.elapsed().as_secs_f64()
            } else {
                0.0
            }
    }
    /// Puts the pending songs where they will end up in the queue.
    fn place_pending(&mut self) {
        self.upcoming.retain(|i| !i.key.is_empty());
        for p in &self.pending {
            let at = if p.next {
                self.locked.min(self.upcoming.len())
            } else {
                let rest = self.upcoming.iter().skip(self.locked);
                let picks = rest.take_while(|i| !i.listed).count();
                (self.locked + picks).min(self.upcoming.len())
            };
            let items = p.songs.iter().map(|s| Item {
                key: String::new(),
                song: s.clone(),
                listed: false,
            });
            self.upcoming.splice(at..at, items);
        }
    }
    fn set_playing(&mut self, on: bool) {
        self.pos = self.position();
        self.at = Instant::now();
        self.playing = on;
    }
    pub fn external(&self) -> Vec<ExtTrack> {
        let mut out: Vec<ExtTrack> = Vec::new();
        for i in self.current.iter().chain(&self.upcoming) {
            if let Song::Other(t) = &i.song
                && !out.iter().any(|x| x.id == t.id)
            {
                out.push(t.clone());
            }
        }
        out
    }
}

/// The entries just inserted: the first run in `after` that `before` lacks.
fn new_keys(before: &[Item], after: &[Item]) -> Vec<String> {
    let known: HashSet<&str> = before.iter().map(|i| i.key.as_str()).collect();
    after
        .iter()
        .skip_while(|i| known.contains(i.key.as_str()))
        .take_while(|i| !known.contains(i.key.as_str()))
        .map(|i| i.key.clone())
        .collect()
}

pub(super) struct Output {
    pub ma: Arc<Ma>,
    tx: Sender<Job>,
    /// Adding songs can be slow, so it has a thread of its own: pausing and
    /// skipping never wait for it.
    adds: Sender<Job>,
    /// None: this JukeBox plays.
    snap: Mutex<Option<Snap>>,
    /// Who asked for the songs queued with each tag.
    guests: Mutex<HashMap<String, (String, Option<String>)>>,
    want_volume: Mutex<Option<f32>>,
}

impl Output {
    pub fn new(ma: Arc<Ma>) -> (Self, [Receiver<Job>; 2]) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let (adds, adds_rx) = crossbeam_channel::unbounded();
        let me = Self {
            ma,
            tx,
            adds,
            snap: Mutex::new(None),
            guests: Mutex::new(HashMap::new()),
            want_volume: Mutex::new(None),
        };
        (me, [rx, adds_rx])
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Snap>> {
        self.snap.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn active(&self) -> bool {
        self.lock().is_some()
    }
    pub fn playing(&self) -> bool {
        self.lock().as_ref().is_some_and(|s| s.playing)
    }
    pub fn snap(&self) -> Option<Snap> {
        self.lock().clone()
    }
    fn with(&self, f: impl FnOnce(&mut Snap)) {
        if let Some(s) = self.lock().as_mut() {
            f(s);
        }
    }
    fn send(&self, job: impl FnOnce(&Arc<Player>) -> Result<()> + Send + 'static) {
        let _ = self.tx.send(Box::new(job));
    }
    fn send_add(&self, job: impl FnOnce(&Arc<Player>) -> Result<()> + Send + 'static) {
        let _ = self.adds.send(Box::new(job));
    }
    fn replace_pending(&self, f: impl FnOnce(&mut Vec<Pending>)) {
        self.with(|s| {
            f(&mut s.pending);
            s.place_pending();
        });
    }
    /// Shows songs in the queue while they're being added.
    fn show(&self, songs: Vec<Song>, next: bool) -> u32 {
        let token = fastrand::u32(..);
        self.replace_pending(|p| {
            p.push(Pending {
                token,
                songs,
                next,
                done: false,
            })
        });
        token
    }
    fn settle(&self, token: u32, added: bool) {
        self.replace_pending(|all| {
            if added {
                all.iter_mut()
                    .filter(|p| p.token == token)
                    .for_each(|p| p.done = true);
            } else {
                all.retain(|p| p.token != token);
            }
        });
    }
    /// The guest (id, name) an entry was queued for.
    pub fn owner(&self, i: &Item) -> (Option<String>, Option<String>) {
        let Song::Library { tag, .. } = &i.song else {
            return (None, None);
        };
        let g = self.guests.lock().unwrap_or_else(|e| e.into_inner());
        g.get(tag)
            .map(|(id, name)| (Some(id.clone()), name.clone()))
            .unwrap_or_default()
    }
    fn tag(&self, q: &QItem) -> String {
        let Some(guest) = &q.guest else {
            return "0".into();
        };
        let tag = format!("{:08x}", fastrand::u32(1..));
        let mut g = self.guests.lock().unwrap_or_else(|e| e.into_inner());
        if g.len() > 5000 {
            g.clear();
        }
        g.insert(tag.clone(), (guest.clone(), q.name.clone()));
        tag
    }
}

impl Player {
    pub(super) fn output_loop(w: Weak<Self>, rx: Receiver<Job>) {
        let mut next = Instant::now();
        loop {
            let job = rx.recv_timeout(next.saturating_duration_since(Instant::now()));
            let Some(p) = w.upgrade() else { return };
            match job {
                Ok(job) => {
                    if let Err(e) = job(&p) {
                        let _ = p.app.emit("output://error", format!("{e:#}"));
                    }
                    p.out.with(|s| s.seen = None);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            next = Instant::now() + Duration::from_secs(1);
            // Finish a burst of commands before asking where things stand.
            if rx.is_empty() && p.out.active() {
                let r = p.poll_output();
                p.out.with(|s| {
                    s.error = r.err().map(|e| format!("{e:#}"));
                    if s.error.is_some() {
                        s.set_playing(false);
                    }
                });
            }
        }
    }

    pub(super) fn adds_loop(w: Weak<Self>, rx: Receiver<Job>) {
        for job in rx {
            let Some(p) = w.upgrade() else { return };
            if let Err(e) = job(&p) {
                let _ = p.app.emit("output://error", format!("{e:#}"));
            }
        }
    }

    fn poll_output(self: &Arc<Self>) -> Result<()> {
        let Some(old) = self.out.snap() else {
            return Ok(());
        };
        let ma = &self.out.ma;
        let id = &old.device.id;
        let mut q = ma.call("player_queues/get_active_queue", json!({ "player_id": id }))?;
        if q.is_null() {
            q = ma.call("player_queues/get", json!({ "queue_id": id }))?;
        }
        anyhow::ensure!(!q.is_null(), "{} isn't available.", old.device.name);
        let player = ma.call("players/get", json!({ "player_id": id }))?;
        let queue_id = q["queue_id"].as_str().unwrap_or(id).to_string();
        // Autoplay would keep adding songs of its own; Auto-DJ does that job here.
        if !old.autoplay_done {
            if q["autoplay_enabled"].as_bool().unwrap_or(false) {
                self.db.set_setting(AUTOPLAY, &queue_id);
                let args = json!({ "queue_id": queue_id, "autoplay_enabled": false });
                ma.call("player_queues/autoplay", args)?;
                self.out.with(|s| {
                    s.autoplay_done = s.device == old.device;
                    s.seen = None;
                });
                return Ok(()); // its songs are gone now, so read the queue afresh
            }
            self.out.with(|s| s.autoplay_done = s.device == old.device);
        }
        let ended = q["ended"].as_bool().unwrap_or(false);
        let index = q["current_index"].as_i64();
        let buffered = q["index_in_buffer"].as_i64().unwrap_or(-1);
        let seen = (
            index.unwrap_or(-1),
            q["items"].as_i64().unwrap_or(0),
            q["current_item"]["queue_item_id"]
                .as_str()
                .unwrap_or("")
                .to_string(),
            buffered,
        );
        let relist = old.seen.as_ref() != Some(&seen)
            || old.queue_id != queue_id
            || old.pending.iter().any(|p| p.done)
            || old.listed.elapsed() > Duration::from_secs(8);
        let list = if ended {
            Some((None, Vec::new()))
        } else if relist {
            let mut items = self.entries(&queue_id, index.unwrap_or(0))?;
            let current = (index.is_some() && !items.is_empty()).then(|| items.remove(0));
            Some((current, items))
        } else {
            None
        };
        if old.seen.as_ref() != Some(&seen) {
            log::info!(
                "music assistant queue: state={} index={:?} buffer={buffered} items={} ended={ended} dynamic={} own={} upcoming={:?}",
                q["state"].as_str().unwrap_or("?"),
                index,
                q["items"],
                q["is_dynamic"],
                queue_id == *id,
                list.as_ref()
                    .map(|l| l.1.iter().take(8).map(Item::id).collect::<Vec<_>>())
            );
        }
        let playing = q["state"].as_str() == Some("playing");
        let elapsed = q["elapsed_time"].as_f64().unwrap_or(0.0);
        let stamp = q["elapsed_time_last_updated"].as_f64().unwrap_or(0.0);
        let mut changed_to = None;
        self.out.with(|s| {
            if s.device != old.device {
                return; // switched meanwhile
            }
            let fresh = |h: Option<Instant>| h.is_some_and(|t| t.elapsed() < HOLD);
            if let Some((current, upcoming)) = list {
                let key = |c: &Option<Item>| c.as_ref().map(|i| i.key.clone());
                if key(&current) != key(&s.current) {
                    // (Not for the song already on when the device was chosen.)
                    if s.stamp != 0.0 {
                        changed_to = current.as_ref().map(|c| c.id());
                    }
                    if s.stamp != 0.0 {
                        s.stamp = f64::NAN;
                    }
                }
                s.current = current;
                s.upcoming = upcoming;
                s.more = if ended {
                    0
                } else {
                    (seen.1 - index.unwrap_or(-1) - 1 - s.upcoming.len() as i64).max(0) as usize
                };
                s.listed = Instant::now();
            }
            s.locked = (buffered - index.unwrap_or(-1)).clamp(0, s.upcoming.len() as i64) as usize;
            if relist || ended {
                // Only what was added before this reading: it's in the list now.
                let there = |t: u32| old.pending.iter().any(|p| p.done && p.token == t);
                s.pending.retain(|p| !there(p.token));
                s.place_pending();
            }
            s.queue_id = queue_id;
            s.seen = Some(seen);
            if !fresh(s.hold_playing) && s.playing != playing {
                s.set_playing(playing);
            }
            if stamp != s.stamp && !fresh(s.hold_playing) {
                // The first reading may be old; later ones are at most a
                // second old, whatever the two computers' clocks say.
                let first = s.stamp == 0.0 && playing;
                let age = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0.0, |t| t.as_secs_f64() - stamp);
                s.pos = elapsed
                    + if first && (0.0..600.0).contains(&age) {
                        age
                    } else {
                        0.0
                    };
                s.at = Instant::now();
                s.stamp = stamp;
            }
            if !fresh(s.hold_volume)
                && let Some(v) = player["volume_level"].as_f64()
            {
                s.volume = (v / 100.0) as f32;
            }
        });
        if let Some(id) = changed_to.filter(|id| *id > 0) {
            let mut st = self.lock();
            st.history.push(id);
            if st.history.len() > 200 {
                st.history.remove(0);
            }
            st.tail = Some(id);
            drop(st);
            let _ = self.db.mark_played(id);
        }
        let dry = self.out.snap().is_some_and(|s| {
            let length = match s.current.as_ref().map(|i| &i.song) {
                Some(Song::Library { id, .. }) => {
                    self.db.track_info(*id).map_or(0.0, |t| t.duration)
                }
                Some(Song::Other(t)) => t.duration,
                None => return false,
            };
            s.playing && s.upcoming.is_empty() && length - s.position() < TOP_UP_SECS
        });
        if dry {
            let pick = {
                let st = self.lock();
                st.auto_dj.then(|| self.auto_pick(&st)).flatten()
            };
            if let Some(id) = pick {
                self.send_songs(vec![QItem::plain(id)], "add")?;
                self.out.with(|s| s.seen = None);
            }
        }
        Ok(())
    }

    /// Hands songs to the selected device's queue ("play", "add", "next", "replace").
    fn send_songs(&self, items: Vec<QItem>, option: &str) -> Result<()> {
        self.send_media(self.media(items)?, option)
    }

    /// Library songs in the form Music Assistant takes.
    fn media(&self, mut items: Vec<QItem>) -> Result<Value> {
        use tauri::Manager;
        let url = self
            .out
            .ma
            .url()
            .context("Music Assistant isn't connected.")?;
        let host = url.split("://").nth(1).unwrap_or("");
        let host = if host.contains(':') {
            host.to_string()
        } else {
            format!("{host}:443")
        };
        let lib = self
            .app
            .state::<Arc<crate::library::Library>>()
            .inner()
            .clone();
        let base = crate::castsrv::ensure_started(&lib, &host)?;
        items.truncate(MAX_SONGS);
        let media: Vec<Value> = items
            .iter()
            .filter_map(|q| {
                if q.id < 0 {
                    return self.song(q.id).map(|t| self.out.ma.spotify_media(&t));
                }
                let t = self.db.track_info(self.db.listed_copy(q.id))?;
                Some(crate::ma::track_media(&base, &self.out.tag(q), &t))
            })
            .collect();
        anyhow::ensure!(!media.is_empty(), "That song is no longer in the library.");
        Ok(json!(media))
    }

    fn send_media(&self, media: Value, option: &str) -> Result<()> {
        let s = self.out.snap().context("No device is selected.")?;
        // JukeBox decides the order, so the device's own shuffle stays off.
        let args = json!({
            "queue_id": s.queue_id, "media": media, "option": option, "shuffle": false,
        });
        let songs = args["media"].as_array().map_or(1, Vec::len);
        let began = Instant::now();
        self.out.ma.call("player_queues/play_media", args)?;
        log::info!(
            "music assistant: {option} {songs} accepted in {} ms",
            began.elapsed().as_millis()
        );
        Ok(())
    }

    fn queue_cmd(&self, cmd: &'static str, args: Value) {
        self.out.send(move |p| {
            let s = p.out.snap().context("No device is selected.")?;
            let mut a = args;
            a["queue_id"] = json!(s.queue_id);
            p.out.ma.call(&format!("player_queues/{cmd}"), a)?;
            Ok(())
        });
    }

    // ---------- the player's commands, for the selected device ----------

    pub(super) fn out_play(&self, ids: Vec<i64>) {
        self.out.with(|s| s.hold_playing = None);
        self.out
            .send_add(move |p| p.send_songs(ids.into_iter().map(QItem::plain).collect(), "play"));
    }

    /// The entries from the playing one on, as Music Assistant has them now.
    fn entries(&self, queue_id: &str, from: i64) -> Result<Vec<Item>> {
        self.entries_to(queue_id, from, SHOWN)
    }

    fn entries_to(&self, queue_id: &str, from: i64, limit: usize) -> Result<Vec<Item>> {
        let v = self.out.ma.call(
            "player_queues/items",
            json!({ "queue_id": queue_id, "limit": limit, "offset": from }),
        )?;
        let secret = crate::castsrv::secret(&self.db);
        let base = self.out.ma.url().unwrap_or_default();
        Ok(v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|i| crate::ma::read_item(i, &base, &secret))
            .collect())
    }

    /// Adds picked songs: behind earlier picks, but ahead of what's left of a
    /// playlist, which can be thousands long.
    fn add_media(&self, media: Value, next: bool) -> Result<()> {
        let s = self.out.snap().context("No device is selected.")?;
        // Asked afresh: a song tapped a moment ago may not show in `s` yet.
        let q = self
            .out
            .ma
            .call("player_queues/get", json!({ "queue_id": s.queue_id }))?;
        let quiet = q["ended"].as_bool().unwrap_or(false) || q["current_index"].is_null();
        if quiet && (next || q["items"].as_i64().unwrap_or(0) == 0) {
            return self.send_media(media, "play");
        }
        let from = q["current_index"].as_i64().unwrap_or(0);
        let before = self.entries(&s.queue_id, from)?;
        let locked = (q["index_in_buffer"].as_i64().unwrap_or(from) - from).max(0) as usize;
        let waiting = before.iter().skip(1 + locked);
        let picks = waiting.take_while(|i| !i.listed).count();
        let rest = before.len().saturating_sub(1 + locked + picks);
        let option = if !quiet && (next || rest > 0) {
            "next"
        } else {
            "add"
        };
        self.send_media(media, option)?;
        let after = self.entries(&s.queue_id, from)?;
        let new = new_keys(&before, &after);
        if option == "next" && !next && picks > 0 {
            // They went in front of the earlier picks: move them behind, last first.
            for key in new.iter().rev() {
                self.out.ma.call(
                    "player_queues/move_item",
                    json!({ "queue_id": s.queue_id, "queue_item_id": key, "pos_shift": picks }),
                )?;
            }
        }
        if quiet {
            self.queue_cmd("play", json!({}));
        }
        Ok(())
    }

    /// Empties the device's queue but lets the playing song finish.
    pub fn out_clear(&self) -> Result<(), String> {
        if !self.out.active() {
            return Err("No device is selected.".into());
        }
        // After any songs still being added, so those go too.
        self.out.send_add(|p| {
            let s = p.out.snap().context("No device is selected.")?;
            let ma = &p.out.ma;
            let id = &s.queue_id;
            let q = ma.call("player_queues/get", json!({ "queue_id": id }))?;
            let from = q["current_index"].as_i64().unwrap_or(0);
            let uri = q["current_item"]["media_item"]["uri"].as_str();
            let (Some(uri), true) = (uri, s.playing) else {
                ma.call("player_queues/clear", json!({ "queue_id": id }))?;
                return Ok(());
            };
            // Clearing would stop the music. Instead, swap everything that
            // follows for one song, and take that out again.
            let before = p.entries(id, from)?;
            p.send_media(json!([uri]), "replace_next")?;
            for key in new_keys(&before, &p.entries(id, from)?) {
                ma.call(
                    "player_queues/delete_item",
                    json!({ "queue_id": id, "item_id_or_index": key }),
                )?;
            }
            Ok(())
        });
        Ok(())
    }

    pub(super) fn out_enqueue(&self, items: Vec<QItem>, next: bool) {
        self.add_songs(items, next);
    }

    fn add_songs(&self, items: Vec<QItem>, next: bool) {
        // Shown at once, whoever they are for; the real entries follow.
        let songs = items
            .iter()
            .take(SHOWN)
            .map(|q| Song::Library {
                id: self.db.listed_copy(q.id),
                tag: self.out.tag(q),
            })
            .collect();
        let token = self.out.show(songs, next);
        self.out.send_add(move |p| {
            let r = p.media(items).and_then(|m| p.add_media(m, next));
            p.out.settle(token, r.is_ok());
            r
        });
    }

    pub(super) fn out_enqueue_guest(&self, id: i64, guest: Guest) -> Result<(), String> {
        let item = {
            let mut snap = self.out.lock();
            let s = snap.as_mut().ok_or("No device is selected.")?;
            if s.current.as_ref().map(Item::id) == Some(id) {
                return Err("That song is playing right now.".into());
            }
            let waiting: Vec<QItem> = s
                .upcoming
                .iter()
                .map(|i| {
                    let (guest, name) = self.out.owner(i);
                    QItem {
                        id: i.id(),
                        guest,
                        name,
                    }
                })
                .collect();
            let mut added = VecDeque::new();
            queue::add_guest(&mut added, &waiting, id, guest, |id| id)?;
            added.pop_front().ok_or("Couldn't add that song.")?
        };
        // Shown at once, so it counts towards the guest's limit too.
        self.add_songs(vec![item], false);
        Ok(())
    }

    /// Spotify songs, played by Music Assistant's own Spotify source.
    pub fn out_spotify(
        &self,
        uris: Vec<String>,
        playlist: Option<String>,
        add: bool,
        show: Option<ExtTrack>,
    ) -> Result<(), String> {
        if !self.out.ma.spotify_allowed() {
            return Err("To play Spotify here, turn on “Spotify songs in the queue” in Music sources, under Music Assistant.".into());
        }
        if !self.out.active() {
            let t = show
                .ok_or("Playlists can't go in this JukeBox's queue. Add songs from it instead.")?;
            return self.ext_add(t, add);
        }
        let bad = "That can't be played through Music Assistant.";
        let uris: Vec<String> = uris
            .iter()
            .map(|u| crate::ma::spotify_uri(u).ok_or(bad))
            .collect::<Result<_, _>>()?;
        let known = show.clone();
        let list = playlist
            .map(|p| crate::ma::spotify_uri(&p).ok_or(bad))
            .transpose()?;
        // Waits for the answer, so nobody is told a song was added when it wasn't.
        let (tx, rx) = crossbeam_channel::bounded(1);
        let work = move |p: &Arc<Player>| -> Result<()> {
            let songs = match &known {
                Some(t) => json!([p.out.ma.spotify_media(t)]),
                None => json!(uris),
            };
            match list {
                Some(l) => p.send_media(json!([l]), if add { "add" } else { "play" }),
                None if add => p.add_media(songs, false),
                None => p.send_media(songs, "play"),
            }
        };
        let token = show
            .filter(|_| add)
            .map(|t| self.out.show(vec![Song::Other(t)], false));
        self.out.send_add(move |p| {
            let r = work(p);
            if let Some(t) = token {
                p.out.settle(t, r.is_ok());
            }
            let _ = tx.send(r);
            Ok(())
        });
        rx.recv()
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("{e:#}"))
    }

    pub(super) fn out_remove(&self, index: usize) -> Result<(), String> {
        let mut snap = self.out.lock();
        let s = snap.as_mut().ok_or("No device is selected.")?;
        if index < s.locked {
            return Err("That song is already starting and can't be removed.".into());
        }
        if index < s.upcoming.len() && !s.upcoming[index].key.is_empty() {
            let i = s.upcoming.remove(index);
            drop(snap);
            self.queue_cmd("delete_item", json!({ "item_id_or_index": i.key }));
        }
        Ok(())
    }

    pub(super) fn out_move(&self, from: usize, to: usize) -> Result<(), String> {
        let snap = self.out.snap().ok_or("No device is selected.")?;
        if from < snap.locked || to < snap.locked {
            return Err("That song is already starting and can't be moved.".into());
        }
        if let Some(i) = snap.upcoming.get(from).filter(|_| from != to) {
            // Songs still being added have no place in the real queue yet.
            let (a, b) = (from.min(to), from.max(to).min(snap.upcoming.len() - 1));
            let steps = snap.upcoming[a..=b]
                .iter()
                .filter(|i| !i.key.is_empty())
                .count() as i64
                - 1;
            let steps = steps.max(0);
            if i.key.is_empty() || steps == 0 {
                return Ok(());
            }
            let shift = if to > from { steps } else { -steps };
            self.queue_cmd(
                "move_item",
                json!({ "queue_item_id": i.key, "pos_shift": shift }),
            );
        }
        Ok(())
    }

    pub(super) fn out_skip(&self, forward: bool) {
        self.queue_cmd(if forward { "next" } else { "previous" }, json!({}));
    }

    pub(super) fn out_toggle(&self) -> Result<(), String> {
        let s = self.out.snap().ok_or("No device is selected.")?;
        if s.current.is_none() && s.upcoming.is_empty() {
            let pick = {
                let st = self.lock();
                st.auto_dj.then(|| self.auto_pick(&st)).flatten()
            };
            let id = pick.ok_or("The queue is empty. Tap a song to start.")?;
            self.out_play(vec![id]);
            return Ok(());
        }
        let play = !s.playing;
        self.out.with(|s| {
            s.set_playing(play);
            s.hold_playing = Some(Instant::now());
        });
        self.queue_cmd(if play { "play" } else { "pause" }, json!({}));
        Ok(())
    }

    pub(super) fn out_seek(&self, secs: f64) {
        self.out.with(|s| {
            s.pos = secs.max(0.0);
            s.at = Instant::now();
            s.hold_playing = Some(Instant::now());
        });
        self.queue_cmd("seek", json!({ "position": secs.max(0.0).round() as i64 }));
    }

    pub(super) fn out_volume(&self, v: f32) {
        self.out.with(|s| {
            s.volume = v;
            s.hold_volume = Some(Instant::now());
        });
        // Dragging the slider: only the newest value waiting is sent.
        let mut want = self
            .out
            .want_volume
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if want.replace(v).is_some() {
            return;
        }
        drop(want);
        self.out.send(|p| {
            let v = p
                .out
                .want_volume
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let (Some(v), Some(s)) = (v, p.out.snap()) {
                let args = json!({
                    "player_id": s.device.id, "volume_level": (v * 100.0).round() as i64,
                });
                p.out.ma.call("players/cmd/volume_set", args)?;
            }
            Ok(())
        });
    }

    // ---------- choosing the device ----------

    pub fn ma(&self) -> &Arc<Ma> {
        &self.out.ma
    }

    /// Shows the device used last time (its queue has carried on meanwhile).
    pub(super) fn restore_output(&self) {
        let saved = self.db.setting("output_device").unwrap_or_default();
        if let Some((id, name)) = saved.split_once('\n')
            && self.out.ma.connected()
        {
            *self.out.lock() = Some(Snap::new(Device {
                id: id.into(),
                name: name.into(),
            }));
        }
    }

    fn set_device(&self, to: Option<Device>) {
        let saved = to
            .as_ref()
            .map(|d| format!("{}\n{}", d.id, d.name))
            .unwrap_or_default();
        self.db.set_setting("output_device", &saved);
        *self.out.lock() = to.map(Snap::new);
    }

    /// Plays on `to` (None: this JukeBox) from now on, and moves what's
    /// playing and queued there. Waits until it's done. Returns how many
    /// songs couldn't come along.
    pub fn select_output(&self, to: Option<Device>) -> Result<usize, String> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.out.send(move |p| {
            let _ = tx.send(p.move_to(to));
            Ok(())
        });
        rx.recv()
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("{e:#}"))
    }

    fn move_to(self: &Arc<Self>, to: Option<Device>) -> Result<usize> {
        let from = self.out.snap();
        log::info!(
            "output: {:?} to {:?}, playing={}",
            from.as_ref().map(|s| &s.device.name),
            to.as_ref().map(|d| &d.name),
            self.state().playing
        );
        match (from, to) {
            (None, None) => Ok(0),
            (Some(a), Some(b)) if a.device.id == b.id => Ok(0),
            (None, Some(b)) => self.leave_local(b),
            (Some(a), Some(b)) => {
                if a.current.is_some() || !a.upcoming.is_empty() {
                    self.out.ma.call(
                        "player_queues/transfer",
                        json!({ "source_queue_id": a.queue_id, "target_queue_id": b.id }),
                    )?;
                }
                self.give_back_autoplay();
                self.set_device(Some(b));
                Ok(0)
            }
            (Some(a), None) => self.return_local(a),
        }
    }

    /// Turns Music Assistant's Autoplay on again where we turned it off.
    fn give_back_autoplay(&self) {
        let Some(id) = self.db.setting(AUTOPLAY).filter(|s| !s.is_empty()) else {
            return;
        };
        let args = json!({ "queue_id": id, "autoplay_enabled": true });
        match self.out.ma.call("player_queues/autoplay", args) {
            Ok(_) => self.db.set_setting(AUTOPLAY, ""),
            Err(e) => log::warn!("couldn't turn Autoplay on again: {e:#}"),
        }
    }

    fn leave_local(self: &Arc<Self>, to: Device) -> Result<usize> {
        let status = self.engine.as_ref().map(|e| (e.status(), !e.paused()));
        let ext = self
            .lock()
            .ext
            .as_ref()
            .map(|x| (x.item.clone(), x.position(), x.playing));
        let now = match (ext, status) {
            (Some((item, pos, true)), _) => Some((item, pos, Vec::new())),
            (None, Some((s, true))) => s
                .current
                .map(|id| (QItem::plain(id), s.position, s.upcoming.clone())),
            _ => None,
        };
        let Some((current, position, ahead)) = now else {
            if let Some((item, ..)) = self.ext_stop() {
                self.lock().queue.push_front(item);
            }
            // Nothing playing here: carry on with whatever the device has.
            self.set_device(Some(to));
            return Ok(0);
        };
        let e = self.engine.as_ref().context("No audio output")?;
        e.set_paused(true);
        let mut items = vec![current];
        items.extend(ahead);
        items.extend(self.lock().queue.iter().cloned());
        let left = items.len().saturating_sub(MAX_SONGS);
        self.set_device(Some(to));
        if let Err(err) = self.send_songs(items, "replace") {
            self.set_device(None);
            // (A Spotify song never stopped.)
            e.set_paused(self.lock().ext.is_some());
            return Err(err);
        }
        self.ext_stop();
        // Songs decoded ahead go back to the queue as the engine stops: wait
        // for that, then empty it, since they've all moved.
        e.stop();
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(25));
            let s = e.status();
            if s.current.is_none() && s.upcoming.is_empty() {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
        self.lock().queue.clear();
        if position > 5.0 {
            let s = self.out.snap().context("No device is selected.")?;
            let args = json!({ "queue_id": s.queue_id, "position": position as i64 });
            if let Err(e) = self.out.ma.call("player_queues/seek", args) {
                log::warn!("couldn't carry on from the same point: {e:#}");
            }
        }
        Ok(left)
    }

    fn return_local(self: &Arc<Self>, from: Snap) -> Result<usize> {
        if from.playing {
            // If it can't be reached there's nothing to stop from here.
            let args = json!({ "queue_id": from.queue_id });
            if let Err(e) = self.out.ma.call("player_queues/stop", args) {
                log::warn!("couldn't stop {}: {e:#}", from.device.name);
            }
        }
        self.give_back_autoplay();
        // Spotify songs come too, for JukeBox's own Spotify player.
        let mixed = self.out.ma.mixed();
        let here = |i: &Item| {
            let id = match &i.song {
                Song::Library { id, .. } => *id,
                Song::Other(t) if mixed && t.uri.is_some() => self.keep_song(t.clone()),
                Song::Other(_) => return None,
            };
            let (guest, name) = self.out.owner(i);
            Some(QItem { id, guest, name })
        };
        // Only the first songs are kept at hand: fetch the rest of a long queue.
        let mut later = from.upcoming.clone();
        let mut unread = from.more;
        if from.more > 0 {
            let first = 1 + from.seen.as_ref().map_or(0, |s| s.0);
            match self.entries_to(&from.queue_id, first, MAX_MOVED) {
                Ok(all) => {
                    unread = (from.more + later.len()).saturating_sub(all.len());
                    later = all;
                }
                Err(e) => log::warn!("couldn't read the whole queue: {e:#}"),
            }
        }
        let all = from.current.iter().chain(&later);
        let left = unread + all.clone().filter(|i| here(i).is_none()).count();
        let mut items: VecDeque<QItem> = all.filter_map(here).collect();
        let same = from.current.as_ref().is_some_and(|c| here(c).is_some());
        let at = if same { from.position() } else { 0.0 };
        self.set_device(None);
        if items.front().is_some_and(|q| q.id < 0) {
            let first = items.pop_front();
            let mut st = self.lock();
            for q in items.into_iter().rev() {
                st.queue.push_front(q);
            }
            drop(st);
            if let Some(q) = first {
                if from.playing && self.may_play() {
                    self.ext_start(q, at);
                } else {
                    self.lock().queue.push_front(q);
                }
            }
            return Ok(left);
        }
        let first = queue::next_available(&mut items, |q| self.resolve(q));
        if let (Some(e), Some(t)) = (&self.engine, first) {
            {
                let mut st = self.lock();
                for q in items.into_iter().rev() {
                    st.queue.push_front(q);
                }
                st.tail = Some(t.item.id);
            }
            e.load(t, at, from.playing && self.may_play(), false);
        }
        Ok(left)
    }

    pub fn ma_disconnect(&self) {
        if self.out.active() {
            let _ = self.select_output(None);
        }
        self.out.ma.disconnect();
    }

    /// Fills in `state` from the selected device.
    pub(super) fn output_state(
        &self,
        state: &mut PlayerState,
        owners: Option<&mut Vec<Option<String>>>,
    ) {
        state.outputs = self.out.ma.connected();
        let Some(s) = self.out.snap() else { return };
        let who: Vec<_> = s.upcoming.iter().map(|i| self.out.owner(i)).collect();
        state.queue = s.upcoming.iter().map(Item::id).collect();
        state.queued_by = who.iter().map(|w| w.1.clone()).collect();
        if let Some(o) = owners {
            *o = who.into_iter().map(|w| w.0).collect();
        }
        state.external = s.external();
        state.current = s.current.as_ref().map(Item::id);
        state.locked = s.locked;
        state.adding = s
            .upcoming
            .iter()
            .enumerate()
            .filter(|(_, i)| i.key.is_empty())
            .map(|(n, _)| n)
            .collect();
        state.more = s.more;
        state.playing = s.playing && s.current.is_some();
        state.position = s.position();
        state.volume = s.volume;
        state.audio_ok = true;
        state.scanning = false;
        state.output_error = s.error;
        state.output = Some(s.device);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(keys: &str) -> Vec<Item> {
        keys.chars()
            .map(|c| Item {
                key: c.to_string(),
                song: Song::Library {
                    id: 1,
                    tag: "0".into(),
                },
                listed: false,
            })
            .collect()
    }

    #[test]
    fn songs_being_added_show_behind_earlier_picks() {
        let mut s = Snap::new(Device {
            id: "d".into(),
            name: "D".into(),
        });
        let other = |key: &str| Item {
            key: key.into(),
            song: Song::Other(crate::ma::spotify_song("u", "T", "A", None, 1.0)),
            listed: key == "rest",
        };
        s.upcoming = vec![other("held"), other("pick"), other("rest")];
        s.locked = 1;
        for token in [1, 2] {
            s.pending.push(Pending {
                token,
                songs: vec![other("").song],
                next: false,
                done: false,
            });
        }
        let keys = |s: &Snap| s.upcoming.iter().map(|i| i.key.clone()).collect::<Vec<_>>();
        s.place_pending();
        s.place_pending(); // again: nothing doubles up
        assert_eq!(keys(&s), ["held", "pick", "", "", "rest"]);
        s.pending.clear();
        s.place_pending();
        assert_eq!(keys(&s), ["held", "pick", "rest"]);
    }

    #[test]
    fn finds_the_entries_just_added() {
        assert_eq!(new_keys(&items("abcd"), &items("abXYcd")), ["X", "Y"]);
        assert_eq!(new_keys(&items("abc"), &items("abcX")), ["X"]);
        // The window moved on meanwhile: its new last entry isn't one of ours.
        assert_eq!(new_keys(&items("abcd"), &items("bXcde")), ["X"]);
        assert!(new_keys(&items("ab"), &items("ab")).is_empty());
    }
}
