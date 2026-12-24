//! Spotify songs in this JukeBox's own queue (opt-in, see ma.rs). The engine
//! can't play them: when one is next it runs dry, the page plays the song in
//! Spotify's web player, and the engine carries on after it.
use super::*;
use crate::ma::ExtTrack;
use std::time::Instant;

/// Give up when Spotify hasn't started a song by then.
const START_SECS: u64 = 25;

/// The Spotify song playing now.
pub(super) struct Ext {
    token: u32,
    pub item: QItem,
    pub track: ExtTrack,
    pub playing: bool,
    pos: f64,
    at: Instant,
    began: Instant,
    /// The web player has reported it.
    heard: bool,
}

impl Ext {
    pub fn position(&self) -> f64 {
        let on = self.playing && self.heard;
        self.pos
            + if on {
                self.at.elapsed().as_secs_f64()
            } else {
                0.0
            }
    }
    fn set(&mut self, playing: bool, pos: f64) {
        self.pos = pos;
        self.at = Instant::now();
        self.playing = playing;
    }
}

/// What the page's web player should do. `token` names the song.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SpotifyJob {
    /// play, pause, resume, seek, stop, or forget (leave it playing).
    pub action: String,
    pub token: u32,
    pub uri: String,
    pub position: f64,
}

/// What the page's web player says about the song it was given.
#[derive(serde::Deserialize)]
pub struct SpotifyReport {
    token: u32,
    playing: bool,
    position: f64,
    ended: bool,
    error: Option<String>,
}

impl PState {
    pub(super) fn next_is_external(&self) -> bool {
        self.queue.front().is_some_and(|q| q.id < 0)
    }
    /// Details of the queued and playing songs that aren't in the library.
    pub(super) fn externals(&self) -> Vec<ExtTrack> {
        let mut out: Vec<ExtTrack> = self.ext.iter().map(|e| e.track.clone()).collect();
        for q in self.queue.iter().filter(|q| q.id < 0) {
            if let Some(t) = self.songs.get(&q.id)
                && !out.iter().any(|x| x.id == t.id)
            {
                out.push(t.clone());
            }
        }
        out
    }
}

impl Player {
    fn job(&self, action: &str, token: u32, uri: &str, position: f64) {
        log::info!("spotify in the queue: {action} at {position:.0} s");
        let job = SpotifyJob {
            action: action.into(),
            token,
            uri: uri.into(),
            position,
        };
        let _ = self.app.emit("spotify://job", job);
    }

    /// Remembers a song so its id can stand in the queue.
    pub(super) fn keep_song(&self, t: ExtTrack) -> i64 {
        let mut st = self.lock();
        if st.songs.len() > 5000 {
            let used: Vec<i64> = st.queue.iter().map(|q| q.id).collect();
            st.songs.retain(|id, _| used.contains(id));
        }
        let id = t.id;
        st.songs.insert(id, t);
        id
    }

    pub(super) fn song(&self, id: i64) -> Option<ExtTrack> {
        self.lock().songs.get(&id).cloned()
    }

    /// Hands a song to the web player; the engine must have nothing on.
    pub(super) fn ext_start(&self, item: QItem, at: f64) {
        let Some(track) = self.song(item.id) else {
            return;
        };
        let uri = track.uri.clone().unwrap_or_default();
        let token = fastrand::u32(1..);
        if let Some(e) = &self.engine {
            e.set_paused(true);
        }
        self.lock().ext = Some(Ext {
            token,
            item,
            track,
            playing: true,
            pos: at,
            at: Instant::now(),
            began: Instant::now(),
            heard: false,
        });
        self.job("play", token, &uri, at);
    }

    /// Takes the song away from the web player: (song, position, was playing).
    pub(super) fn ext_stop(&self) -> Option<(QItem, f64, bool)> {
        let e = self.lock().ext.take()?;
        self.job("stop", e.token, "", 0.0);
        let pos = e.position();
        Some((e.item, pos, e.playing))
    }

    /// Someone started Spotify by itself: the song goes back to the queue,
    /// and the web player keeps what it now has.
    pub fn ext_forget(&self) {
        let mut st = self.lock();
        if let Some(e) = st.ext.take() {
            st.queue.push_front(e.item);
            drop(st);
            self.job("forget", e.token, "", 0.0);
        }
    }

    /// Carries on with the queue, whatever kind of song is next.
    pub(super) fn ext_advance(&self) {
        self.ext_stop();
        if let Some(e) = &self.engine {
            e.set_paused(!self.may_play());
            e.next();
        }
    }

    /// Starts a queued Spotify song once the engine has run dry, and moves on
    /// if the web player never says that one started or ended.
    pub(super) fn ext_tick(&self) {
        enum Do {
            Start(QItem),
            Advance,
            Fail,
        }
        let what = {
            let idle = self.idle();
            let paused = self.engine.as_ref().is_none_or(|e| e.paused());
            let mut st = self.lock();
            match &st.ext {
                Some(e) if !e.playing => return,
                Some(e) if !e.heard => {
                    if e.began.elapsed().as_secs() < START_SECS {
                        return;
                    }
                    Do::Fail
                }
                Some(e) if e.track.duration > 0.0 && e.position() > e.track.duration + 4.0 => {
                    Do::Advance
                }
                Some(_) => return,
                None if idle && !paused && !st.scanning && st.next_is_external() => {
                    match st.queue.pop_front() {
                        Some(q) => Do::Start(q),
                        None => return,
                    }
                }
                None => return,
            }
        };
        match what {
            Do::Start(q) => self.ext_start(q, 0.0),
            Do::Advance => self.ext_advance(),
            Do::Fail => self.ext_failed("Spotify didn't start the song."),
        }
    }

    /// Stops at the song that failed, rather than racing through the rest.
    fn ext_failed(&self, why: &str) {
        log::warn!("spotify song in the queue: {why}");
        if let Some((item, ..)) = self.ext_stop() {
            self.lock().queue.push_front(item);
        }
        let _ = self.app.emit("output://error", why);
    }

    /// The page's Spotify player has just started. If the page was reloaded in
    /// the middle of a song, that song stopped: play it again from there.
    pub fn ext_ready(&self) {
        // A song handed over a moment ago is still on its way.
        let lost = self.lock().ext.as_ref().is_some_and(|e| e.heard);
        if !lost {
            return;
        }
        if let Some((item, at, playing)) = self.ext_stop() {
            if playing {
                self.ext_start(item, at);
            } else {
                self.lock().queue.push_front(item);
            }
        }
    }

    pub fn ext_report(&self, r: SpotifyReport) {
        {
            let mut st = self.lock();
            let Some(e) = st.ext.as_mut().filter(|e| e.token == r.token) else {
                return;
            };
            if r.error.is_none() && !r.ended {
                if !e.heard || e.playing != r.playing {
                    log::info!(
                        "spotify in the queue: playing={} at {:.0} s",
                        r.playing,
                        r.position
                    );
                }
                e.heard = true;
                e.set(r.playing, r.position);
                return;
            }
        }
        match r.error {
            Some(why) => self.ext_failed(&why),
            None => self.ext_advance(),
        }
    }

    /// Pauses or resumes the Spotify song; false if there is none.
    pub(super) fn ext_toggle(&self) -> bool {
        let mut st = self.lock();
        let Some(e) = &mut st.ext else { return false };
        let (on, pos, token) = (!e.playing, e.position(), e.token);
        e.set(on, pos);
        drop(st);
        self.job(if on { "resume" } else { "pause" }, token, "", 0.0);
        true
    }

    pub(super) fn ext_seek(&self, secs: f64) -> bool {
        let mut st = self.lock();
        let Some(e) = &mut st.ext else { return false };
        let (on, token) = (e.playing, e.token);
        e.set(on, secs.max(0.0));
        drop(st);
        self.job("seek", token, "", secs.max(0.0));
        true
    }

    /// Adds a Spotify song to this JukeBox's queue, or plays it now.
    pub(super) fn ext_add(&self, t: ExtTrack, add: bool) -> Result<(), String> {
        let e = self.engine()?;
        let item = QItem::plain(self.keep_song(t));
        if add {
            let idle = self.idle();
            self.lock().queue.push_back(item);
            if idle {
                e.set_paused(!self.may_play());
                e.next();
            }
        } else {
            self.ext_stop();
            // Songs decoded ahead go back to the front of the queue.
            e.stop();
            self.ext_start(item, 0.0);
        }
        Ok(())
    }
}
