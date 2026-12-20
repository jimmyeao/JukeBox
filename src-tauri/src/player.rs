//! Queue owner. The engine asks it for the next track (gapless hand-off); the
//! UI, and later the LAN remote and Home Assistant, drive it with commands.
//! The full state is broadcast as `player://state` 4× a second.

use crate::db::Db;
use crate::engine::{Engine, Hooks, Status, TrackRef};
use crate::mix::MixStyle;
use serde::Serialize;
use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tauri::{AppHandle, Emitter};

/// A queued song and who asked for it (guests only).
#[derive(Clone)]
struct QItem {
    id: i64,
    guest: Option<String>,
    name: Option<String>,
}

impl QItem {
    fn plain(id: i64) -> Self {
        Self {
            id,
            guest: None,
            name: None,
        }
    }
}

/// Who is adding a song, when it isn't the host.
pub struct Guest {
    /// Stable per-device id (phone localStorage), or "kiosk".
    pub id: String,
    pub name: Option<String>,
    /// Max songs this guest may have waiting; None = no limit.
    pub limit: Option<u32>,
}

#[derive(Default)]
struct PState {
    current: Option<i64>,
    queue: VecDeque<QItem>,
    history: Vec<i64>,
    /// Last track handed to the engine (Auto-DJ follows its genre).
    tail: Option<i64>,
    skip_history_once: bool,
    volume: f32,
    auto_dj: bool,
    /// DJ-style transitions between songs.
    mix_on: bool,
    mix_style: Option<MixStyle>,
    /// Songs further apart than this (BPM) fade instead of beat-matching.
    mix_bpm: u32,
    /// The transition last planned (from, to, style, BPM limit), and whether a plan was set.
    mix_key: Option<(i64, i64, MixStyle, u32)>,
    mix_set: bool,
    /// Auto-DJ is choosing a tempo match in the background.
    picking: bool,
    /// Bumped by each BPM-ordered shuffle; older background sorters stop.
    shuffle_gen: u64,
    /// Songs still to be measured for tempo by the background pass.
    tempo_left: usize,
    /// A library scan is running: playback waits for it (on Wi-Fi the scan
    /// and the stream can't both keep up).
    scanning: bool,
    /// Play when the scan finishes (it paused a song, or someone pressed play).
    resume: bool,
    /// Even out loudness between songs.
    level_on: bool,
    /// Save measured tempos into the music files.
    save_tempo: bool,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PlayerState {
    pub current: Option<i64>,
    /// Decoded-ahead tracks first (`locked` of them), then the queue.
    pub queue: Vec<i64>,
    /// Guest name per queue entry (None for host picks and Auto-DJ).
    pub queued_by: Vec<Option<String>>,
    pub locked: usize,
    pub playing: bool,
    pub volume: f32,
    pub position: f64,
    pub auto_dj: bool,
    pub audio_ok: bool,
    pub mix: bool,
    pub mix_style: MixStyle,
    pub mix_bpm: u32,
    /// Songs whose tempo hasn't been measured yet (counted while mixing is on).
    pub tempo_left: usize,
    /// Playback is held while the library is scanned.
    pub scanning: bool,
    /// Loudness levelling is on.
    pub level: bool,
    /// Measured tempos are saved into the music files.
    pub save_tempo: bool,
}

pub struct Player {
    engine: Option<Engine>,
    st: Mutex<PState>,
    db: Arc<Db>,
    app: AppHandle,
}

/// A song's saved beat analysis, if it's current (used by the mix tests).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn cached_analysis(db: &Db, id: i64) -> Option<crate::analysis::Analysis> {
    db.analysis(id, crate::analysis::VERSION).and_then(|j| serde_json::from_str(&j).ok())
}

/// Auto-DJ's tempo match: of `cands`, the song closest in tempo to `base`,
/// with the gap in BPM. Songs already measured are tried first; then up to 8
/// more are measured with `fresh`, unless one within 1 BPM has turned up.
pub(crate) fn choose_match<T: crate::mix::HasTempo>(
    base: &T,
    cands: &[i64],
    cached: impl Fn(i64) -> Option<T>,
    fresh: impl Fn(i64) -> Option<T>,
) -> Option<(f64, i64)> {
    let good = 1.0; // BPM
    let mut best: Option<(f64, i64)> = None;
    let consider = |id: i64, a: &T, best: &mut Option<(f64, i64)>| {
        if let Some(g) = crate::mix::bpm_gap(base, a) {
            if best.is_none_or(|(bg, _)| g < bg) {
                *best = Some((g, id));
            }
        }
    };
    let mut unmeasured = Vec::new();
    for &id in cands {
        match cached(id) {
            Some(a) => consider(id, &a, &mut best),
            None => unmeasured.push(id),
        }
    }
    for id in unmeasured.into_iter().take(8) {
        if best.is_some_and(|(g, _)| g <= good) {
            break;
        }
        if let Some(a) = fresh(id) {
            consider(id, &a, &mut best);
        }
    }
    best
}

impl Player {
    pub fn start(app: AppHandle, db: Arc<Db>) -> Arc<Self> {
        let volume = db
            .setting("volume")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0.7f32);
        let auto_dj = db.setting("auto_dj").map(|v| v != "0").unwrap_or(true);
        let mix_on = db.setting("dj_mix").is_some_and(|v| v == "1");
        let level_on = db.setting("level").map(|v| v != "0").unwrap_or(true);
        let save_tempo = db.setting("save_tempo").map(|v| v != "0").unwrap_or(true);
        let mix_style = MixStyle::parse(&db.setting("dj_mix_style").unwrap_or_default());
        let mix_bpm = db
            .setting("dj_mix_bpm")
            .and_then(|v| v.parse().ok())
            .unwrap_or(crate::mix::DEFAULT_MAX_BPM as u32);
        let player = Arc::new_cyclic(|weak: &Weak<Player>| {
            let (w1, w2, w3) = (weak.clone(), weak.clone(), weak.clone());
            let hooks = Hooks {
                next: Box::new(move || w1.upgrade()?.provide_next()),
                requeue: Box::new(move |ids| {
                    if let Some(p) = w2.upgrade() {
                        let mut st = p.lock();
                        for id in ids.into_iter().rev() {
                            st.queue.push_front(QItem::plain(id));
                        }
                    }
                }),
                error: Box::new(move |id, msg| {
                    if let Some(p) = w3.upgrade() {
                        let _ = p.app.emit(
                            "player://error",
                            serde_json::json!({ "trackId": id, "message": msg }),
                        );
                    }
                }),
            };
            let engine = match Engine::start(hooks, volume) {
                Ok(e) => {
                    if let Some(tap) = e.take_tap() {
                        let (a, rate) = (app.clone(), e.rate);
                        std::thread::Builder::new()
                            .name("visualiser".into())
                            .spawn(move || crate::viz::run(a, tap, rate, None))
                            .ok();
                    }
                    Some(e)
                }
                Err(e) => {
                    log::error!("audio output unavailable: {e:#}");
                    None
                }
            };
            Player {
                engine,
                st: Mutex::new(PState {
                    volume,
                    auto_dj,
                    mix_on,
                    mix_style: Some(mix_style),
                    mix_bpm,
                    level_on,
                    save_tempo,
                    ..Default::default()
                }),
                db: db.clone(),
                app: app.clone(),
            }
        });
        let w = Arc::downgrade(&player);
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(250));
                let Some(p) = w.upgrade() else { return };
                p.tick();
            }
        });
        let w = Arc::downgrade(&player);
        std::thread::Builder::new()
            .name("tempo-scan".into())
            .spawn(move || Self::tempo_scan(w))
            .ok();
        if let Some(e) = &player.engine {
            e.set_levelling(level_on);
        }
        let w = Arc::downgrade(&player);
        std::thread::Builder::new()
            .name("tempo-save".into())
            .spawn(move || Self::tempo_save(w))
            .ok();
        let w = Arc::downgrade(&player);
        std::thread::Builder::new()
            .name("loudness".into())
            .spawn(move || Self::level_scan(w))
            .ok();
        player
    }

    /// Save measured tempos into the music files (see tempo_tag.rs), so
    /// other JukeBox copies and DJ apps needn't measure them. Only while
    /// nothing is playing and no library scan is running (a file that must
    /// grow is copied whole, which a party on Wi-Fi can do without), and
    /// never a song that's playing or queued.
    fn tempo_save(w: Weak<Self>) {
        let mut later: HashSet<i64> = HashSet::new();
        let v = crate::analysis::VERSION;
        loop {
            std::thread::sleep(Duration::from_secs(10));
            let Some(p) = w.upgrade() else { return };
            let Some(e) = &p.engine else { return };
            let busy = |p: &Player| {
                let st = p.lock();
                !st.save_tempo || st.scanning || (!e.paused() && e.status().current.is_some())
            };
            if busy(&p) {
                continue;
            }
            let skip: Vec<i64> = later.iter().copied().collect();
            let todo = p.db.tempos_to_save(&skip, 20);
            for (id, path, tempo) in todo {
                if busy(&p) {
                    break;
                }
                let in_use = {
                    let s = e.status();
                    let st = p.lock();
                    s.current == Some(id) || s.upcoming.contains(&id) || st.queue.iter().any(|q| q.id == id)
                };
                if in_use || !crate::tempo_tag::writable(&path) {
                    later.insert(id);
                    continue;
                }
                let standard = crate::mix::sort_bpm(&tempo).map(|_| crate::tempo_tag::dj_bpm(tempo.bpm));
                let file = std::path::Path::new(&path);
                match crate::tempo_tag::write(file, tempo.bpm, tempo.confidence, v, standard) {
                    Ok(stamp) => {
                        let (mtime, size) = stamp.or_else(|| crate::library::file_stamp(file)).unwrap_or((0, 0));
                        p.db.saved_tempo(id, &crate::tempo_tag::format(tempo.bpm, tempo.confidence, v), v as i64, mtime, size);
                    }
                    Err(err) => {
                        let msg = format!("{err:#}");
                        // A check that failed won't pass next time; a file
                        // that's busy or offline might.
                        let lasting = ["survive", "read tags", "write tags", "re-read", "read back", "audio would", "pictures would", "format"]
                            .iter()
                            .any(|k| msg.contains(k));
                        log::info!("tempo not saved to {path}: {msg}");
                        if lasting {
                            p.db.saved_tempo_failed(id, v as i64);
                        } else {
                            later.insert(id);
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }

    /// Saving tempos into music files on or off.
    pub fn set_save_tempo(&self, on: bool) {
        self.lock().save_tempo = on;
        self.db.set_setting("save_tempo", if on { "1" } else { "0" });
    }

    /// Loudness levelling: give the engine the gain of the song playing and
    /// the next few queued, measuring (once, then stored) any not yet
    /// measured. Songs are measured before they play where possible; one
    /// measured late eases to its level in its first seconds.
    fn level_scan(w: Weak<Self>) {
        let mut sent: HashSet<i64> = HashSet::new();
        let mut failed: HashSet<i64> = HashSet::new();
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let Some(p) = w.upgrade() else { return };
            let Some(e) = &p.engine else { return };
            let ids: Vec<i64> = {
                let status = e.status();
                let st = p.lock();
                if !st.level_on {
                    continue;
                }
                status.current.into_iter().chain(status.upcoming).chain(st.queue.iter().take(4).map(|q| q.id)).collect()
            };
            for id in ids {
                if sent.contains(&id) || failed.contains(&id) {
                    continue;
                }
                let found = p.db.loudness(id).or_else(|| {
                    // Leave the network to the library scan.
                    if p.lock().scanning {
                        return None;
                    }
                    let path = p.db.track_file(id).ok()??.0;
                    let t = std::time::Instant::now();
                    match crate::loudness::measure(std::path::Path::new(&path)) {
                        Ok(Some((lufs, peak))) => {
                            p.db.set_loudness(id, lufs, peak);
                            log::info!("loudness {id}: {lufs:.1} LUFS, peak {peak:.2} ({} ms)", t.elapsed().as_millis());
                            Some((lufs, peak))
                        }
                        Ok(None) => {
                            failed.insert(id);
                            None
                        }
                        Err(err) => {
                            log::warn!("loudness {id}: {err:#}");
                            failed.insert(id);
                            None
                        }
                    }
                });
                if let Some((lufs, peak)) = found {
                    e.set_gain(id, crate::loudness::gain_for(lufs, peak));
                    sent.insert(id);
                }
                break; // one song per pass: the list may have changed
            }
            if sent.len() > 2000 {
                sent.clear(); // the engine forgets old songs too
            }
        }
    }

    /// While DJ mixing is on, measure every song's tempo in the background,
    /// one at a time, so BPM shuffle and Auto-DJ know them up front.
    fn tempo_scan(w: Weak<Self>) {
        let mut failed: Vec<i64> = Vec::new();
        loop {
            let Some(p) = w.upgrade() else { return };
            if !p.lock().mix_on {
                p.lock().tempo_left = 0;
                drop(p);
                std::thread::sleep(Duration::from_secs(5));
                continue;
            }
            let (ids, left) = p.db.unanalysed_tracks(&failed, 20);
            p.lock().tempo_left = left;
            if ids.is_empty() {
                drop(p);
                std::thread::sleep(Duration::from_secs(60)); // wait for new songs
                continue;
            }
            for id in ids {
                if !p.lock().mix_on {
                    break;
                }
                if p.analysis_of(id).is_none() {
                    failed.push(id);
                }
                let mut st = p.lock();
                st.tempo_left = st.tempo_left.saturating_sub(1);
                drop(st);
                // Leave the disk / NAS to playback between songs.
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, PState> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn track_ref(&self, id: i64) -> Option<TrackRef> {
        // A copy that's hidden now (its NAS went offline, or a better copy
        // turned up) plays as the copy that's listed.
        let id = self.db.listed_copy(id);
        let (path, _, _) = self.db.track_file(id).ok()??;
        Some(TrackRef {
            id,
            path: PathBuf::from(path),
        })
    }

    /// Called by the engine when the decoder needs the next track.
    fn provide_next(&self) -> Option<TrackRef> {
        let mut st = self.lock();
        let id = match st.queue.pop_front() {
            Some(item) => item.id,
            None if st.auto_dj => self.auto_pick(&st)?,
            None => return None,
        };
        st.tail = Some(id);
        drop(st);
        self.track_ref(id)
    }

    /// The genre Auto-DJ follows, and songs it shouldn't pick.
    fn pick_context(&self, st: &PState) -> (Option<String>, Vec<i64>) {
        let genre = st
            .tail
            .or(st.current)
            .and_then(|t| self.db.track_file(t).ok().flatten())
            .map(|x| x.2);
        let mut avoid: Vec<i64> = st.history.iter().rev().take(50).copied().collect();
        avoid.extend(st.current);
        avoid.extend(st.tail);
        avoid.extend(st.queue.iter().map(|q| q.id));
        (genre, avoid)
    }

    /// Auto-DJ's next song: same genre as the last one, not played lately.
    fn auto_pick(&self, st: &PState) -> Option<i64> {
        let (genre, avoid) = self.pick_context(st);
        self.db.random_track(genre.as_deref(), &avoid).ok().flatten()
    }

    /// A song's tempo: saved (from an analysis or the file), else measured now.
    fn tempo_of(&self, id: i64) -> Option<crate::mix::Tempo> {
        use crate::mix::HasTempo;
        self.db.tempo(id).or_else(|| self.analysis_of(id).map(|a| a.tempo()))
    }

    /// A song's beat grid: cached, else analysed now (under a second).
    fn analysis_of(&self, id: i64) -> Option<crate::analysis::Analysis> {
        use crate::analysis;
        if let Some(a) = self.db.analysis(id, analysis::VERSION).and_then(|j| serde_json::from_str(&j).ok()) {
            return Some(a);
        }
        let (path, _, _) = self.db.track_file(id).ok()??;
        let a = analysis::analyse_file(std::path::Path::new(&path)).ok()?;
        if let Ok(j) = serde_json::to_string(&a) {
            let _ = self.db.save_analysis(id, analysis::VERSION, &j);
        }
        Some(a)
    }

    /// For mixing: from a batch of same-genre songs, the one whose tempo is
    /// closest to `after` (songs already analysed first; a few more analysed
    /// if none of those fit). Falls back to the first of the batch.
    fn pick_matching(&self, after: i64, genre: Option<String>, avoid: Vec<i64>, max_bpm: f64) -> Option<i64> {
        let cands = self.db.random_tracks(genre.as_deref(), &avoid, 40).ok()?;
        let first = *cands.first()?;
        let Some(base) = self.tempo_of(after) else { return Some(first) };
        let best = choose_match(&base, &cands, |id| self.db.tempo(id), |id| self.tempo_of(id));
        Some(best.filter(|(g, _)| *g <= max_bpm).map(|(_, id)| id).unwrap_or(first))
    }

    /// Keep the engine's mix plan in step with what's playing and what's next.
    fn plan_mix(self: &Arc<Self>, status: &Status) {
        let Some(e) = &self.engine else { return };
        let key = {
            let mut st = self.lock();
            let clear = |st: &mut PState| {
                if st.mix_key.take().is_some() {
                    e.set_mix(None);
                }
            };
            if !st.mix_on {
                return clear(&mut st);
            }
            // The song being decoded now: the last one ahead, else the audible one.
            let Some(from) = status.upcoming.last().copied().or(status.current) else {
                return clear(&mut st);
            };
            // With an empty queue, Auto-DJ picks its next song now, at a
            // tempo that will mix, so it can be planned (in the background).
            if st.queue.is_empty() && st.auto_dj {
                if !st.picking {
                    st.picking = true;
                    let (genre, avoid) = self.pick_context(&st);
                    let max_bpm = st.mix_bpm as f64;
                    let p = self.clone();
                    std::thread::spawn(move || {
                        let id = p.pick_matching(from, genre, avoid, max_bpm);
                        let mut st = p.lock();
                        st.picking = false;
                        if let Some(id) = id.filter(|_| st.queue.is_empty()) {
                            st.queue.push_back(QItem::plain(id));
                        }
                    });
                }
                return;
            }
            let Some(to) = st.queue.front().map(|q| q.id) else {
                return clear(&mut st);
            };
            let style = st.mix_style.unwrap_or(MixStyle::Blend);
            let key = (from, to, style, st.mix_bpm);
            // Re-plan when the pair changes, or a plan was used up (a mix that was cancelled).
            if st.mix_key == Some(key) && (!st.mix_set || e.has_mix()) {
                return;
            }
            st.mix_key = Some(key);
            st.mix_set = false;
            key
        };
        let p = self.clone();
        std::thread::spawn(move || {
            let install = |plan: Option<crate::mix::MixPlan>| {
                let mut st = p.lock();
                if st.mix_key == Some(key) {
                    st.mix_set = plan.is_some();
                    if let Some(e) = &p.engine {
                        e.set_mix(plan);
                    }
                }
            };
            // First a plain fade, ready in a moment, so a skip to the end of the
            // song while the full plan is worked out still mixes; then the
            // checked beat-match (a few seconds) takes its place.
            install(p.make_plan(key.0, key.1, key.2, -1.0, false));
            install(p.make_plan(key.0, key.1, key.2, key.3 as f64, true));
        });
    }

    /// Beat grids for both songs (cached, else analysed now), then the plan.
    /// `checked`: verify a beat-match against the kicks and Beat This! (seconds
    /// of work); else just the plan from the saved grids.
    fn make_plan(&self, from: i64, to: i64, style: MixStyle, max_bpm: f64, checked: bool) -> Option<crate::mix::MixPlan> {
        use crate::mix;
        let info = |id: i64| -> Option<(Option<crate::analysis::Analysis>, f64, String)> {
            let (path, dur, _) = self.db.track_file(id).ok()??;
            if self.db.track_is_video(id) {
                return None; // music videos keep their hard cuts
            }
            Some((self.analysis_of(id), dur, path))
        };
        let (a, da, pa) = info(from)?;
        let (b, db, pb) = info(to)?;
        let (pa, pb) = (std::path::Path::new(&pa), std::path::Path::new(&pb));
        if !checked {
            return mix::plan((from, a.as_ref(), da), (to, b.as_ref(), db), style, max_bpm);
        }
        mix::plan_checked((from, a.as_ref(), da, pa), (to, b.as_ref(), db, pb), style, max_bpm).map(|p| p.0)
    }

    /// Shuffle-play `ids` (at most `limit`). With DJ mixing on, the songs go in
    /// BPM order, slowest first, so each mixes into the next. Songs not yet
    /// analysed are held back while a background pass measures them, then all
    /// go into their places at once, so the queue never shuffles about.
    pub fn shuffle_play(self: &Arc<Self>, mut ids: Vec<i64>, limit: Option<usize>) -> Result<(), String> {
        fastrand::shuffle(&mut ids);
        let limit = limit.unwrap_or(usize::MAX);
        if !self.lock().mix_on {
            ids.truncate(limit);
            return self.play_now(ids);
        }
        let bpms = self.db.analysed_bpms();
        // Prefer songs whose tempo is known, when only some can be played.
        if ids.len() > limit {
            ids.sort_by_key(|id| !bpms.contains_key(id));
            ids.truncate(limit);
            fastrand::shuffle(&mut ids);
        }
        let key = |id: &i64| bpms.get(id).copied().flatten();
        let (mut known, unknown): (Vec<i64>, Vec<i64>) = ids.into_iter().partition(|id| key(id).is_some());
        known.sort_by(|a, b| key(a).unwrap().total_cmp(&key(b).unwrap()));
        // Analysed but beatless songs (no usable tempo) go last.
        let (mut pending, beatless): (Vec<i64>, Vec<i64>) =
            unknown.into_iter().partition(|id| !bpms.contains_key(id));
        let mut order: Vec<i64> = known.iter().chain(&beatless).copied().collect();
        if order.is_empty() {
            if pending.is_empty() {
                return Ok(()); // nothing to play
            }
            order.push(pending.remove(0)); // nothing measured yet: start anywhere
        }
        let round = {
            let mut st = self.lock();
            st.shuffle_gen += 1;
            st.shuffle_gen
        };
        self.play_now(order)?;
        if pending.is_empty() {
            return Ok(());
        }
        let mut tempos: std::collections::HashMap<i64, f64> =
            known.iter().map(|id| (*id, key(id).unwrap())).collect();
        let p = self.clone();
        std::thread::spawn(move || {
            // Measure the held-back songs, a few at a time.
            let next = std::sync::atomic::AtomicUsize::new(0);
            let found = Mutex::new(Vec::new());
            std::thread::scope(|s| {
                for _ in 0..4 {
                    s.spawn(|| loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(&id) = pending.get(i) else { return };
                        if p.lock().shuffle_gen != round {
                            return;
                        }
                        let bpm = p.tempo_of(id).as_ref().and_then(crate::mix::sort_bpm);
                        found.lock().unwrap().push((id, bpm));
                    });
                }
            });
            let mut found = found.into_inner().unwrap();
            found.sort_by(|a, b| match (a.1, b.1) {
                (Some(x), Some(y)) => x.total_cmp(&y),
                (x, y) => y.is_some().cmp(&x.is_some()),
            });
            // Then all into place in one go: each among the tempos already
            // queued (never into the next two, which may already be planned);
            // songs with no usable tempo at the end.
            let mut st = p.lock();
            if st.shuffle_gen != round {
                return;
            }
            for (id, bpm) in found {
                let at = match bpm {
                    Some(bpm) => {
                        tempos.insert(id, bpm);
                        st.queue
                            .iter()
                            .position(|q| tempos.get(&q.id).is_none_or(|&t| t > bpm))
                            .unwrap_or(st.queue.len())
                            .max(2.min(st.queue.len()))
                    }
                    None => st.queue.len(),
                };
                st.queue.insert(at, QItem::plain(id));
            }
        });
        Ok(())
    }

    /// Track the audible track, keep history and play counts, broadcast state.
    fn tick(self: &Arc<Self>) {
        let Some(e) = &self.engine else { return };
        let status = e.status();
        {
            let mut st = self.lock();
            if status.current != st.current {
                if let Some(prev) = st.current {
                    if !st.skip_history_once {
                        st.history.push(prev);
                        if st.history.len() > 200 {
                            st.history.remove(0);
                        }
                    }
                }
                st.skip_history_once = false;
                st.current = status.current;
                if let Some(id) = status.current {
                    let _ = self.db.mark_played(id);
                }
            }
        }
        self.plan_mix(&status);
        {
            // Auto-DJ picks its next song ahead (mixing does this itself) so
            // its loudness can be measured before it plays.
            let mut st = self.lock();
            if !st.mix_on && st.auto_dj && st.level_on && st.queue.is_empty() && status.current.is_some() {
                if let Some(id) = self.auto_pick(&st) {
                    st.queue.push_back(QItem::plain(id));
                }
            }
        }
        let _ = self.app.emit("player://state", self.state());
    }

    pub fn state(&self) -> PlayerState {
        let st = self.lock();
        let (status, paused, ok) = match &self.engine {
            Some(e) => (Some(e.status()), e.paused(), true),
            None => (None, true, false),
        };
        let upcoming = status
            .as_ref()
            .map(|s| s.upcoming.clone())
            .unwrap_or_default();
        let locked = upcoming.len();
        let mut queued_by: Vec<Option<String>> = vec![None; upcoming.len()];
        let mut queue = upcoming;
        queue.extend(st.queue.iter().map(|q| q.id));
        queued_by.extend(st.queue.iter().map(|q| q.name.clone()));
        PlayerState {
            current: status.as_ref().and_then(|s| s.current),
            queue,
            queued_by,
            locked,
            playing: !paused && status.as_ref().is_some_and(|s| s.current.is_some()),
            volume: st.volume,
            position: status.map(|s| s.position).unwrap_or(0.0),
            auto_dj: st.auto_dj,
            audio_ok: ok,
            mix: st.mix_on,
            mix_style: st.mix_style.unwrap_or(MixStyle::Blend),
            mix_bpm: st.mix_bpm,
            tempo_left: st.tempo_left,
            scanning: st.scanning,
            level: st.level_on,
            save_tempo: st.save_tempo,
        }
    }

    fn engine(&self) -> Result<&Engine, String> {
        self.engine
            .as_ref()
            .ok_or_else(|| "No audio output device is available.".to_string())
    }

    fn idle(&self) -> bool {
        self.engine.as_ref().is_some_and(|e| {
            let s = e.status();
            s.current.is_none() && s.upcoming.is_empty()
        })
    }

    // ---------- commands ----------

    /// Play the first id now; the rest go to the front of the queue.
    pub fn play_now(&self, ids: Vec<i64>) -> Result<(), String> {
        let e = self.engine()?;
        let Some((&first, rest)) = ids.split_first() else {
            return Ok(());
        };
        let t = self
            .track_ref(first)
            .ok_or("That song is no longer in the library.")?;
        {
            let mut st = self.lock();
            for id in rest.iter().rev() {
                st.queue.push_front(QItem::plain(*id));
            }
            st.tail = Some(first);
        }
        let play = self.may_play();
        e.load(t, 0.0, play, false);
        Ok(())
    }

    pub fn enqueue(&self, ids: Vec<i64>, next: bool) -> Result<(), String> {
        let e = self.engine()?;
        {
            let mut st = self.lock();
            if next {
                for id in ids.iter().rev() {
                    st.queue.push_front(QItem::plain(*id));
                }
            } else {
                st.queue.extend(ids.into_iter().map(QItem::plain));
            }
        }
        // A jukebox that's gone quiet starts again when someone queues a song.
        if self.idle() {
            e.set_paused(!self.may_play());
            e.next();
        }
        Ok(())
    }

    /// Guest id per queue entry, aligned with `state().queue`.
    pub fn queue_owners(&self) -> Vec<Option<String>> {
        let locked = self
            .engine
            .as_ref()
            .map(|e| e.status().upcoming.len())
            .unwrap_or(0);
        let st = self.lock();
        let mut v = vec![None; locked];
        v.extend(st.queue.iter().map(|q| q.guest.clone()));
        v
    }

    /// A guest adds one song to the end of the queue, within the party rules.
    pub fn enqueue_guest(&self, id: i64, guest: Guest) -> Result<(), String> {
        let e = self.engine()?;
        if self.db.track_file(id).ok().flatten().is_none() {
            return Err("That song is no longer in the library.".into());
        }
        let status = e.status();
        {
            let mut st = self.lock();
            if status.current == Some(id) {
                return Err("That song is playing right now.".into());
            }
            if status.upcoming.contains(&id) || st.queue.iter().any(|q| q.id == id) {
                return Err("That song is already in the queue.".into());
            }
            if let Some(limit) = guest.limit {
                let mine = st
                    .queue
                    .iter()
                    .filter(|q| q.guest.as_deref() == Some(&guest.id))
                    .count();
                if mine as u32 >= limit {
                    return Err(format!(
                        "You've got {mine} songs waiting. Add another when one of yours has played."
                    ));
                }
            }
            st.queue.push_back(QItem {
                id,
                guest: Some(guest.id),
                name: guest.name,
            });
        }
        if self.idle() {
            e.set_paused(!self.may_play());
            e.next();
        }
        Ok(())
    }

    pub fn remove(&self, index: usize) -> Result<(), String> {
        let e = self.engine()?;
        let locked = e.status().upcoming.len();
        if index < locked {
            return Err("That song is already starting and can't be removed.".into());
        }
        self.lock().queue.remove(index - locked);
        Ok(())
    }

    pub fn move_item(&self, from: usize, to: usize) -> Result<(), String> {
        let e = self.engine()?;
        let locked = e.status().upcoming.len();
        if from < locked || to < locked {
            return Err("That song is already starting and can't be moved.".into());
        }
        let mut st = self.lock();
        if let Some(item) = st.queue.remove(from - locked) {
            let to = (to - locked).min(st.queue.len());
            st.queue.insert(to, item);
        }
        Ok(())
    }

    /// Feed the visualiser (only while it's on screen).
    pub fn set_viz(&self, on: bool) {
        if let Some(e) = &self.engine {
            e.set_tap(on);
        }
    }

    pub fn next(&self) -> Result<(), String> {
        self.engine()?.next();
        Ok(())
    }

    pub fn prev(&self) -> Result<(), String> {
        let e = self.engine()?;
        let s = e.status();
        let mut st = self.lock();
        if s.position > 3.0 || st.history.is_empty() {
            if let Some(cur) = s.current {
                drop(st);
                if let Some(t) = self.track_ref(cur) {
                    e.seek(t, 0.0);
                }
            }
            return Ok(());
        }
        let prev = st.history.pop().unwrap();
        st.skip_history_once = true;
        st.tail = Some(prev);
        drop(st);
        let t = self
            .track_ref(prev)
            .ok_or("That song is no longer in the library.")?;
        let play = !e.paused() || self.lock().resume;
        e.load(t, 0.0, play && self.may_play(), true);
        Ok(())
    }

    pub fn toggle(&self) -> Result<(), String> {
        let e = self.engine()?;
        {
            // While scanning, play/pause only says whether to play afterwards.
            let mut st = self.lock();
            if st.scanning {
                st.resume = !st.resume;
                drop(st);
                if self.idle() {
                    e.next(); // load the next song, still paused
                }
                return Ok(());
            }
        }
        if self.idle() {
            e.set_paused(false);
            e.next();
        } else {
            e.set_paused(!e.paused());
        }
        Ok(())
    }

    /// Whether a song may start now. While a library scan runs it may not:
    /// the request is remembered and it plays when the scan finishes.
    fn may_play(&self) -> bool {
        let mut st = self.lock();
        if st.scanning {
            st.resume = true;
            false
        } else {
            true
        }
    }

    /// Hold playback for a library scan (pausing what's playing), or carry
    /// on afterwards if something was playing or asked for.
    pub fn set_scanning(&self, on: bool) {
        let Some(e) = self.engine.as_ref() else { return };
        let mut st = self.lock();
        if on == st.scanning {
            return;
        }
        st.scanning = on;
        if on {
            st.resume = !e.paused() && e.status().current.is_some();
            e.set_paused(true);
            log::info!("library scan: playback held");
        } else {
            let resume = std::mem::take(&mut st.resume);
            drop(st);
            if resume {
                if self.idle() {
                    e.set_paused(false);
                    e.next();
                } else {
                    e.set_paused(false);
                }
            }
            log::info!("library scan done: playback {}", if resume { "resumed" } else { "stays paused" });
        }
        // The state goes out with the next 250 ms broadcast.
    }

    pub fn seek(&self, secs: f64) -> Result<(), String> {
        let e = self.engine()?;
        if let Some(t) = e.status().current.and_then(|id| self.track_ref(id)) {
            e.seek(t, secs);
        }
        Ok(())
    }

    pub fn set_volume(&self, v: f32) -> Result<(), String> {
        let v = v.clamp(0.0, 1.0);
        self.engine()?.set_volume(v);
        self.lock().volume = v;
        self.db.set_setting("volume", &format!("{v:.3}"));
        Ok(())
    }

    /// Loudness levelling on or off.
    pub fn set_level(&self, on: bool) {
        self.lock().level_on = on;
        if let Some(e) = &self.engine {
            e.set_levelling(on);
        }
        self.db.set_setting("level", if on { "1" } else { "0" });
    }

    pub fn set_mix(&self, on: bool, style: MixStyle, bpm: u32) {
        let mut st = self.lock();
        st.mix_on = on;
        st.mix_style = Some(style);
        st.mix_bpm = bpm.clamp(1, 20);
        self.db.set_setting("dj_mix", if on { "1" } else { "0" });
        self.db.set_setting("dj_mix_style", style.as_str());
        self.db.set_setting("dj_mix_bpm", &st.mix_bpm.to_string());
    }

    pub fn set_auto_dj(&self, on: bool) {
        self.lock().auto_dj = on;
        self.db.set_setting("auto_dj", if on { "1" } else { "0" });
    }
}
