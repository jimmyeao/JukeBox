//! Gapless audio engine.
//!
//! One decoder thread runs symphonia, then a continuous rubato resampler,
//! and writes into a lock-free ring buffer. cpal's output callback drains
//! that buffer at the device rate. When a track hits end-of-stream the
//! decoder asks the queue owner for the next track and keeps writing into
//! the same buffer, so there is no gap and no device re-open. Encoder
//! delay/padding is trimmed by symphonia (`enable_gapless`).
//!
//! The callback counts frames actually played. The decoder records a
//! "boundary" (output frame where each track starts), so the UI knows exactly
//! which track is audible and its position.

use crate::mix::{Lane, MixPlan, Mixer};
use crate::queue::QItem;
use anyhow::{Result, anyhow};
use crossbeam_channel::{Receiver, Sender};
use rubato::{FftFixedIn, Resampler};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_MP3, CODEC_TYPE_NULL, Decoder, DecoderOptions};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

#[derive(Clone, Debug)]
pub struct TrackRef {
    pub item: QItem,
    pub path: PathBuf,
}

#[derive(Clone, Debug)]
pub struct Boundary {
    /// Output frame at which this track becomes audible.
    pub at: u64,
    pub item: QItem,
    /// Position within the track at `at` (non-zero after a seek).
    pub offset: f64,
    /// Only corrects the position of the same song (after a speed change): not
    /// a song of its own, so never "upcoming" and never re-queued.
    pub resync: bool,
}

/// Callbacks into the queue owner. All are invoked on the decoder thread.
pub struct Hooks {
    /// Next track to play gaplessly, or None to stop at end of stream.
    pub next: Box<dyn Fn() -> Option<TrackRef> + Send>,
    /// Tracks that were decoded ahead but never became audible (flushed by
    /// skip/seek/load). They go back to the front of the queue, in order.
    pub requeue: Box<dyn Fn(Vec<QItem>) + Send>,
    pub error: Box<dyn Fn(i64, String) + Send>,
}

#[allow(dead_code)]
enum Cmd {
    Load {
        track: TrackRef,
        start: f64,
        play: bool,
        requeue_current: bool,
    },
    Next,
    Seek {
        track: TrackRef,
        secs: f64,
    },
    Stop,
}

struct Shared {
    played: AtomicU64,
    paused: AtomicBool,
    volume: AtomicU32,
    flush_req: AtomicU64,
    flush_ack: AtomicU64,
    boundaries: Mutex<VecDeque<Boundary>>,
    /// Output frame where the stream ends (no next track). u64::MAX = not ended.
    end_at: AtomicU64,
    /// Copy of what's heard (mono, before volume) for the visualiser, while it's on.
    tap_on: AtomicBool,
    tap: Mutex<Option<rtrb::Consumer<f32>>>,
    /// How to mix out of the song being decoded into the next (None: gapless).
    mix_plan: Mutex<Option<MixPlan>>,
    /// The incoming song during the first half of a mix (it has no boundary yet).
    pending: Mutex<Option<QItem>>,
    /// Loudness levelling: each song's gain (1.0 if not measured yet).
    gains: Mutex<HashMap<i64, f32>>,
    level: AtomicBool,
}

impl Shared {
    /// The gain a song plays at.
    fn gain(&self, id: i64) -> f32 {
        if !self.level.load(Ordering::Relaxed) {
            return 1.0;
        }
        self.gains.lock().unwrap().get(&id).copied().unwrap_or(1.0)
    }
}

pub struct Engine {
    tx: Sender<Cmd>,
    shared: Arc<Shared>,
    pub rate: u32,
}

pub struct Status {
    pub current: Option<i64>,
    pub position: f64,
    /// Tracks already decoded ahead (will play next, in order).
    pub upcoming: Vec<QItem>,
}

const OUT_CH: usize = 2; // we always mix to stereo; extra device channels get silence

impl Engine {
    pub fn start(hooks: Hooks, volume: f32) -> Result<Self> {
        let shared = Arc::new(Shared {
            played: AtomicU64::new(0),
            paused: AtomicBool::new(true),
            volume: AtomicU32::new(volume.to_bits()),
            flush_req: AtomicU64::new(0),
            flush_ack: AtomicU64::new(0),
            boundaries: Mutex::new(VecDeque::new()),
            end_at: AtomicU64::new(u64::MAX),
            tap_on: AtomicBool::new(false),
            tap: Mutex::new(None),
            mix_plan: Mutex::new(None),
            pending: Mutex::new(None),
            gains: Default::default(),
            level: AtomicBool::new(true),
        });
        let (tx, rx) = crossbeam_channel::unbounded();
        let (rate_tx, rate_rx) = crossbeam_channel::bounded(1);
        let sh = shared.clone();
        std::thread::Builder::new()
            .name("jukebox-audio".into())
            .spawn(move || {
                // The cpal stream is !Send on some platforms; it lives on this thread.
                match open_output(sh.clone()) {
                    Ok((stream, producer, rate, dev_ch)) => {
                        let _ = rate_tx.send(Ok(rate));
                        let mut d = DecoderThread::new(sh, producer, rate, dev_ch, hooks);
                        d.run(rx);
                        drop(stream);
                    }
                    Err(e) => {
                        let _ = rate_tx.send(Err(e));
                    }
                }
            })?;
        let rate = rate_rx.recv()??;
        Ok(Self { tx, shared, rate })
    }

    pub fn load(&self, track: TrackRef, start: f64, play: bool, requeue_current: bool) {
        let _ = self.tx.send(Cmd::Load {
            track,
            start,
            play,
            requeue_current,
        });
    }
    pub fn next(&self) {
        let _ = self.tx.send(Cmd::Next);
    }
    /// Seek within `track`, the currently audible one.
    pub fn seek(&self, track: TrackRef, secs: f64) {
        let _ = self.tx.send(Cmd::Seek { track, secs });
    }
    #[allow(dead_code)] // used by the LAN remote / HA later
    pub fn stop(&self) {
        let _ = self.tx.send(Cmd::Stop);
    }
    pub fn set_paused(&self, p: bool) {
        self.shared.paused.store(p, Ordering::SeqCst);
    }
    /// A song's levelling gain; a song already playing eases to it.
    pub fn set_gain(&self, id: i64, gain: f32) {
        let mut g = self.shared.gains.lock().unwrap();
        if g.len() > 5000 {
            g.clear(); // only a handful are ever playing; the player resends
        }
        g.insert(id, gain);
    }
    /// Levelling on or off (songs ease to their new level).
    pub fn set_levelling(&self, on: bool) {
        self.shared.level.store(on, Ordering::Relaxed);
    }
    pub fn paused(&self) -> bool {
        self.shared.paused.load(Ordering::SeqCst)
    }
    /// Start or stop copying audio to the visualiser.
    pub fn set_tap(&self, on: bool) {
        self.shared.tap_on.store(on, Ordering::Relaxed);
    }

    /// The visualiser's end of the tap (once).
    pub fn take_tap(&self) -> Option<rtrb::Consumer<f32>> {
        // The output thread fills this in as it starts; give it a moment.
        for _ in 0..50 {
            if let Some(t) = self.shared.tap.lock().unwrap().take() {
                return Some(t);
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        None
    }

    /// How to mix out of the current song into the next; None plays gaplessly.
    pub fn set_mix(&self, plan: Option<MixPlan>) {
        *self.shared.mix_plan.lock().unwrap() = plan;
    }
    pub fn has_mix(&self) -> bool {
        self.shared.mix_plan.lock().unwrap().is_some()
    }

    pub fn set_volume(&self, v: f32) {
        self.shared
            .volume
            .store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn status(&self) -> Status {
        let played = self.shared.played.load(Ordering::Acquire);
        let mut b = self.shared.boundaries.lock().unwrap();
        while b.len() > 1 && b[1].at <= played {
            b.pop_front();
        }
        let ended = played >= self.shared.end_at.load(Ordering::Acquire);
        let cur = b.front().filter(|x| x.at <= played && !ended);
        let mut upcoming: Vec<QItem> = b
            .iter()
            .filter(|x| x.at > played && !x.resync)
            .map(|x| x.item.clone())
            .collect();
        upcoming.extend(self.shared.pending.lock().unwrap().clone());
        Status {
            current: cur.map(|c| c.item.id),
            position: cur
                .map(|c| c.offset + (played - c.at) as f64 / self.rate as f64)
                .unwrap_or(0.0),
            upcoming,
        }
    }
}

type Producer = rtrb::Producer<f32>;

mod output;
mod transitions;
use output::open_output;

struct Active {
    item: QItem,
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track: u32,
    rate: u32,
    skip_frames: u64,
    /// Absolute start within the source file; zero for ordinary tracks.
    seg_start: f64,
    /// Frames already emitted for this library track, after accurate-seek trimming.
    out_frames: u64,
    /// Total length of a cue segment in source-rate frames.
    segment_frames: Option<u64>,
    /// Frames remaining before the cue segment end, measured from the current seek position.
    limit_frames: Option<u64>,
    /// Position in the song where `out_frames` started counting.
    pos0: f64,
    /// An MP3: symphonia seeks some of these 26-80 ms away from where they
    /// play from the start.
    mp3: bool,
    /// A local file (not a Plex stream), so decoding from the start is cheap.
    local: bool,
    /// The position is known to the sample: false after a seek that may be
    /// off (an MP3 seeked rather than decoded to), so beats can't be matched.
    exact: bool,
    /// Levelling gain being applied (NaN until the first audio).
    gain_now: f32,
}

impl Active {
    /// Position in the song of the next frame to decode.
    fn pos(&self) -> f64 {
        self.pos0 + self.out_frames as f64 / self.rate as f64
    }
}

/// One packet's worth of audio from a song.
enum Got {
    /// Source rate, left, right, and whether the song ends here.
    Audio(u32, Vec<f32>, Vec<f32>, bool),
    Nothing,
    End,
}

/// Read and decode the next packet (cue limits and seek trimming applied).
fn read(cur: &mut Active) -> Got {
    let packet = match cur.format.next_packet() {
        Ok(p) => p,
        Err(SymError::IoError(_)) | Err(SymError::ResetRequired) => return Got::End,
        Err(e) => {
            log::warn!("read error: {e}");
            return Got::End;
        }
    };
    if packet.track_id() != cur.track {
        return Got::Nothing;
    }
    let decoded = match cur.decoder.decode(&packet) {
        Ok(d) => d,
        Err(SymError::DecodeError(e)) => {
            log::debug!("decode error (skipped packet): {e}");
            return Got::Nothing;
        }
        Err(e) => {
            log::warn!("decoder failed: {e}");
            return Got::End;
        }
    };
    let spec = *decoded.spec();
    let ch = spec.channels.count();
    let mut sb = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
    sb.copy_interleaved_ref(decoded);
    let s = sb.samples();
    let mut frames = s.len() / ch.max(1);
    let mut start = 0usize;
    if cur.skip_frames > 0 {
        let k = (cur.skip_frames as usize).min(frames);
        start = k;
        frames -= k;
        cur.skip_frames -= k as u64;
    }
    let mut at_end = false;
    if let Some(limit) = cur.limit_frames {
        let left = limit.saturating_sub(cur.out_frames) as usize;
        if frames > left {
            frames = left;
            at_end = true;
        }
    }
    if frames == 0 {
        if at_end || cur.limit_frames.is_some_and(|l| cur.out_frames >= l) {
            return Got::End;
        }
        return Got::Nothing;
    }
    cur.out_frames += frames as u64;
    at_end = at_end || cur.limit_frames.is_some_and(|l| cur.out_frames >= l);
    let (mut l, mut r) = (Vec::with_capacity(frames), Vec::with_capacity(frames));
    for f in start..start + frames {
        let a = s[f * ch];
        let b = if ch > 1 { s[f * ch + 1] } else { a };
        l.push(a);
        r.push(b);
    }
    Got::Audio(cur.rate, l, r, at_end)
}

/// Furthest into a song (seconds) an MP3 is decoded to rather than seeked:
/// about 0.7 s of decoding, there.
const EXACT_SEEK_MAX: f64 = 600.0;

/// Seek a freshly opened song to `start` seconds; returns where it landed.
/// A local MP3 is decoded to the point instead (exact); where it has to be
/// seeked, its position is marked as not exact.
fn seek_to(a: &mut Active, start: f64) -> f64 {
    if a.mp3 && a.local && a.seg_start <= 0.0 && start > 0.0 && start <= EXACT_SEEK_MAX {
        return skip_to(a, start);
    }
    let mut offset = 0.0;
    let target = a.seg_start + start;
    if target > 0.0
        && let Ok(s) = a.format.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time: Time::from(target),
                track_id: Some(a.track),
            },
        )
    {
        a.decoder.reset();
        a.skip_frames = s.required_ts.saturating_sub(s.actual_ts);
        offset = start;
        a.exact = !a.mp3;
    }
    a.limit_frames = cue_limit_from_position(a.segment_frames, a.rate, offset);
    a.pos0 = offset;
    offset
}

/// Move a freshly opened song to `start` by decoding from its beginning and
/// dropping what comes before, rather than seeking. Slower, but exact: some
/// MP3s seek a frame or three (26-80 ms) away from where they play from the
/// start, which is where every beat grid was measured. Cue-sheet segments
/// still seek to their own start.
fn skip_to(a: &mut Active, start: f64) -> f64 {
    if a.seg_start > 0.0 || start <= 0.0 {
        return seek_to(a, start);
    }
    a.skip_frames = (start * a.rate as f64).round() as u64;
    a.limit_frames = cue_limit_from_position(a.segment_frames, a.rate, start);
    a.pos0 = start;
    start
}

/// `secs` of a song from `start`, as mono at its own rate (for lining up kicks).
pub fn decode_clip(path: &std::path::Path, start: f64, secs: f64) -> Option<(u32, Vec<f32>)> {
    let mut a = open_track(&TrackRef {
        item: QItem::plain(0),
        path: path.to_path_buf(),
    })
    .ok()?;
    let from = start.max(0.0);
    skip_to(&mut a, from);
    let rate = a.rate;
    // Before the start of the song: silence.
    let mut mono = vec![0.0f32; ((from - start) * rate as f64) as usize];
    let want = (secs * rate as f64) as usize;
    let mut misses = 0;
    while mono.len() < want && misses < 50 {
        match read(&mut a) {
            Got::Audio(_, l, r, end) => {
                mono.extend(l.iter().zip(&r).map(|(x, y)| 0.5 * (x + y)));
                if end {
                    break;
                }
            }
            // (Packets dropped on the way to `start` aren't misses.)
            Got::Nothing if a.skip_frames == 0 => misses += 1,
            Got::Nothing => {}
            Got::End => break,
        }
    }
    mono.truncate(want);
    Some((rate, mono))
}

/// A transition in progress: both songs decode, the mixer joins them.
struct MixState {
    inc: Active,
    lane: Lane,
    /// Output-rate frames waiting: outgoing (a) and incoming (b).
    a: [VecDeque<f32>; 2],
    b: [VecDeque<f32>; 2],
    mixer: Mixer,
    out_ended: bool,
    in_ended: bool,
    /// The incoming song is now the audible one (boundary pushed).
    switched: bool,
    /// Incoming output frames still to drop (the resampler's start-up delay).
    skip_b: usize,
}

fn open_track(t: &TrackRef) -> Result<Active> {
    let raw_path = t.path.to_string_lossy().to_string();
    let (source, segment) = crate::cue::split_virtual(&raw_path);
    let mss = MediaSourceStream::new(
        crate::stream::open(std::path::Path::new(source))?,
        Default::default(),
    );
    let mut hint = Hint::new();
    if let Some(ext) = std::path::Path::new(source)
        .extension()
        .and_then(|e| e.to_str())
    {
        hint.with_extension(ext);
    }
    let fmt_opts = FormatOptions {
        enable_gapless: true,
        ..Default::default()
    };
    let probed = symphonia::default::get_probe().format(
        &hint,
        mss,
        &fmt_opts,
        &MetadataOptions::default(),
    )?;
    let format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| anyhow!("no audio track"))?;
    let rate = track
        .codec_params
        .sample_rate
        .ok_or_else(|| anyhow!("unknown sample rate"))?;
    let mp3 = track.codec_params.codec == CODEC_TYPE_MP3;
    let decoder =
        symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default())?;
    let (seg_start, limit_frames) = segment
        .map(|(start, end)| {
            (
                start as f64 / 1000.0,
                (end - start) * u64::from(rate) / 1000,
            )
        })
        .map(|(start, frames)| (start, Some(frames)))
        .unwrap_or((0.0, None));
    Ok(Active {
        item: t.item.clone(),
        track: track.id,
        format,
        decoder,
        rate,
        skip_frames: 0,
        seg_start,
        out_frames: 0,
        segment_frames: limit_frames,
        limit_frames,
        pos0: 0.0,
        mp3,
        local: !crate::plex::is_plex(source),
        exact: true,
        gain_now: f32::NAN,
    })
}

/// Apply a song's levelling gain, easing towards a new value (0.4 s time
/// constant) so a measurement that arrives mid-song doesn't jump.
fn level(a: &mut Active, target: f32, l: &mut [f32], r: &mut [f32]) {
    if a.gain_now.is_nan() {
        a.gain_now = target; // a song starts at its level
    }
    if (a.gain_now - target).abs() < 1e-4 {
        a.gain_now = target;
        if target != 1.0 {
            l.iter_mut().chain(r.iter_mut()).for_each(|x| *x *= target);
        }
        return;
    }
    let k = 1.0 - (-1.0 / (a.rate as f32 * 0.4)).exp();
    for (x, y) in l.iter_mut().zip(r.iter_mut()) {
        a.gain_now += (target - a.gain_now) * k;
        *x *= a.gain_now;
        *y *= a.gain_now;
    }
}

fn cue_limit_from_position(total: Option<u64>, rate: u32, position: f64) -> Option<u64> {
    total.map(|frames| {
        let at = (position.max(0.0) * f64::from(rate)).round() as u64;
        frames.saturating_sub(at)
    })
}

struct DecoderThread {
    sh: Arc<Shared>,
    out: Producer,
    out_rate: u32,
    hooks: Hooks,
    cur: Option<Active>,
    /// Frames written to the ring buffer (output timeline).
    written: u64,
    rs: Option<(u32, FftFixedIn<f32>)>,
    rs_in: [Vec<f32>; 2],
    /// Frames into and out of the current resampler. It holds back part of
    /// each chunk internally (up to ~13 ms at 44.1 to 48 kHz) without saying
    /// so; these say exactly how much of the song it still holds.
    rs_fed: u64,
    rs_made: u64,
    scratch: Vec<f32>,
    /// After a mix, the song keeps playing through its variable-speed lane.
    lane: Option<Lane>,
    mix: Option<MixState>,
    /// Output frame of the last position re-sync while the speed is off 1.
    resync_at: u64,
}

const RS_CHUNK: usize = 1024;

impl DecoderThread {
    fn new(sh: Arc<Shared>, out: Producer, out_rate: u32, _dev_ch: usize, hooks: Hooks) -> Self {
        Self {
            sh,
            out,
            out_rate,
            hooks,
            cur: None,
            written: 0,
            rs: None,
            rs_in: [Vec::new(), Vec::new()],
            rs_fed: 0,
            rs_made: 0,
            scratch: Vec::new(),
            lane: None,
            mix: None,
            resync_at: 0,
        }
    }

    fn run(&mut self, rx: Receiver<Cmd>) {
        loop {
            // Idle: block. Busy: poll commands between packets.
            let cmd = if self.cur.is_none() {
                match rx.recv() {
                    Ok(c) => Some(c),
                    Err(_) => return,
                }
            } else {
                match rx.try_recv() {
                    Ok(c) => Some(c),
                    Err(crossbeam_channel::TryRecvError::Empty) => None,
                    Err(_) => return,
                }
            };
            if let Some(c) = cmd {
                self.handle(c);
                continue;
            }
            // Keep ~250ms headroom free so a packet never blocks the loop.
            if self.out.slots() < (self.out_rate as usize / 4) * OUT_CH {
                std::thread::sleep(Duration::from_millis(8));
                continue;
            }
            self.decode_step();
        }
    }

    fn handle(&mut self, c: Cmd) {
        match c {
            Cmd::Load {
                track,
                start,
                play,
                requeue_current,
            } => {
                self.flush(requeue_current);
                self.cur = None;
                self.sh.paused.store(!play, Ordering::SeqCst);
                self.start_track(track, start);
            }
            Cmd::Next => {
                self.flush(false);
                self.cur = None;
                self.advance();
            }
            Cmd::Seek { track, secs } => {
                let secs = secs.max(0.0);
                let upcoming = {
                    let played = self.sh.played.load(Ordering::Acquire);
                    self.sh
                        .boundaries
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|b| b.at > played && !b.resync)
                };
                // A local MP3 is reopened and decoded to the point (exact)
                // rather than seeked in place.
                let in_place = !upcoming
                    && self.cur.as_ref().is_some_and(|c| {
                        c.item.id == track.item.id
                            && !(c.mp3 && c.local && c.seg_start <= 0.0 && secs <= EXACT_SEEK_MAX)
                    });
                self.flush(false);
                if !in_place {
                    // The decoder had already moved on (or stopped): reopen the audible track.
                    self.cur = None;
                    self.start_track(track, secs);
                    return;
                }
                if let Some(cur) = self.cur.as_mut() {
                    let id = cur.item.clone();
                    let res = cur.format.seek(
                        SeekMode::Accurate,
                        SeekTo::Time {
                            time: Time::from(cur.seg_start + secs),
                            track_id: Some(cur.track),
                        },
                    );
                    cur.decoder.reset();
                    cur.out_frames = 0;
                    cur.exact = !cur.mp3 || secs <= 0.0;
                    cur.limit_frames = cue_limit_from_position(cur.segment_frames, cur.rate, secs);
                    let offset = match res {
                        Ok(s) => {
                            cur.skip_frames = s.required_ts.saturating_sub(s.actual_ts);
                            secs
                        }
                        Err(e) => {
                            log::warn!("seek failed: {e}");
                            0.0
                        }
                    };
                    cur.pos0 = offset;
                    self.push_boundary(id, offset);
                }
            }
            Cmd::Stop => {
                self.flush(false);
                self.cur = None;
            }
        }
    }

    /// Throw away buffered audio. Tracks decoded ahead go back to the queue.
    fn flush(&mut self, requeue_current: bool) {
        let incoming = self.cancel_mix();
        let played_before = self.sh.played.load(Ordering::Acquire);
        let req = self.sh.flush_req.fetch_add(1, Ordering::AcqRel) + 1;
        // Wait for the callback to drain (it runs every few ms, even when paused).
        for _ in 0..200 {
            if self.sh.flush_ack.load(Ordering::Acquire) >= req {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let played = self.sh.played.load(Ordering::Acquire).max(played_before);
        let mut dropped = Vec::new();
        {
            let mut b = self.sh.boundaries.lock().unwrap();
            let audible = b
                .iter()
                .rev()
                .find(|x| x.at <= played)
                .map(|x| x.item.clone());
            if requeue_current {
                dropped.extend(audible);
            }
            dropped.extend(
                b.iter()
                    .filter(|x| x.at > played && !x.resync)
                    .map(|x| x.item.clone()),
            );
            b.clear();
        }
        dropped.extend(incoming);
        self.lane = None;
        self.written = played;
        self.sh.end_at.store(u64::MAX, Ordering::Release);
        self.rs = None;
        self.rs_in = [Vec::new(), Vec::new()];
        if !dropped.is_empty() {
            (self.hooks.requeue)(dropped);
        }
    }

    fn push_boundary(&mut self, id: QItem, offset: f64) {
        self.push_mark(id, offset, false);
    }

    fn push_mark(&mut self, id: QItem, offset: f64, resync: bool) {
        self.sh.end_at.store(u64::MAX, Ordering::Release);
        self.sh.boundaries.lock().unwrap().push_back(Boundary {
            at: self.written,
            item: id,
            offset,
            resync,
        });
    }

    fn start_track(&mut self, t: TrackRef, start: f64) -> bool {
        match open_track(&t) {
            Ok(mut a) => {
                let offset = seek_to(&mut a, start);
                self.cur = Some(a);
                self.push_boundary(t.item, offset);
                true
            }
            Err(e) => {
                log::warn!("cannot play {}: {e:#}", t.path.display());
                (self.hooks.error)(t.item.id, format!("{e:#}"));
                false
            }
        }
    }

    /// Move to the next track from the queue owner (skipping unplayable ones).
    fn advance(&mut self) {
        // A song that came in on a mix has its own resampler; finish it off.
        if let Some(mut lane) = self.lane.take() {
            let mut o = [Vec::new(), Vec::new()];
            lane.drain(&mut o);
            self.write(&o[0], &o[1]);
        }
        for _ in 0..20 {
            match (self.hooks.next)() {
                Some(t) => {
                    if self.start_track(t, 0.0) {
                        return;
                    }
                }
                None => break,
            }
        }
        // Nothing more: drain the resampler tail and mark the end.
        self.cur = None;
        self.drain_resampler();
        self.sh.end_at.store(self.written, Ordering::Release);
    }

    fn decode_step(&mut self) {
        if self.mix.is_some() {
            return self.mix_step();
        }
        self.maybe_start_mix();
        if self.mix.is_some() {
            return;
        }
        let Some(cur) = self.cur.as_mut() else { return };
        match read(cur) {
            Got::Nothing => {}
            Got::End => self.advance(),
            Got::Audio(rate, mut l, mut r, end) => {
                level(cur, self.sh.gain(cur.item.id), &mut l, &mut r);
                self.play_cur(rate, l, r);
                if end {
                    self.advance();
                }
            }
        }
    }

    /// The current song's audio, through its lane if it came in on a mix.
    fn play_cur(&mut self, rate: u32, l: Vec<f32>, r: Vec<f32>) {
        if let Some(lane) = self.lane.as_mut() {
            let mut o = [Vec::new(), Vec::new()];
            lane.push(&l, &r, &mut o);
            let off_speed = lane.gliding();
            self.write(&o[0], &o[1]);
            // Positions assume normal speed: re-sync every half second until it is.
            if self.mix.is_none()
                && (off_speed || self.resync_at > 0)
                && (self.written >= self.resync_at + u64::from(self.out_rate / 2) || !off_speed)
            {
                if let (Some(cur), Some(lane)) = (self.cur.as_ref(), self.lane.as_ref()) {
                    let (id, pos) = (cur.item.clone(), cur.pos() - lane.lag());
                    self.push_mark(id, pos.max(0.0), true);
                }
                self.resync_at = if off_speed { self.written.max(1) } else { 0 };
            }
            return;
        }
        self.feed(rate, l, r);
    }

    /// Seconds of the current song decoded but not yet written out.
    fn cur_lag(&self) -> f64 {
        if let Some(lane) = &self.lane {
            return lane.lag();
        }
        match (&self.rs, &self.cur) {
            (Some((rate, rs)), _) => {
                let fed = self.rs_fed as f64 / *rate as f64;
                let out = (self.rs_made as f64 - rs.output_delay() as f64) / self.out_rate as f64;
                self.rs_in[0].len() as f64 / *rate as f64 + fed - out
            }
            _ => 0.0,
        }
    }

    /// Resample (if needed) and write to the ring buffer.
    fn feed(&mut self, rate: u32, l: Vec<f32>, r: Vec<f32>) {
        if rate == self.out_rate {
            if self.rs.is_some() {
                self.drain_resampler();
            }
            self.write(&l, &r);
            return;
        }
        if self.rs.as_ref().map(|(r, _)| *r) != Some(rate) {
            self.drain_resampler();
            match FftFixedIn::<f32>::new(rate as usize, self.out_rate as usize, RS_CHUNK, 2, 2) {
                Ok(rs) => {
                    self.rs = Some((rate, rs));
                    (self.rs_fed, self.rs_made) = (0, 0);
                }
                Err(e) => {
                    log::error!("resampler: {e}");
                    return;
                }
            }
        }
        self.rs_in[0].extend_from_slice(&l);
        self.rs_in[1].extend_from_slice(&r);
        while self.rs_in[0].len() >= RS_CHUNK {
            let a: Vec<f32> = self.rs_in[0].drain(..RS_CHUNK).collect();
            let b: Vec<f32> = self.rs_in[1].drain(..RS_CHUNK).collect();
            let out = match self.rs.as_mut() {
                Some((_, rs)) => rs.process(&[a, b], None),
                None => return,
            };
            self.rs_fed += RS_CHUNK as u64;
            if let Ok(o) = out {
                self.rs_made += o[0].len() as u64;
                self.write(&o[0], &o[1]);
            }
        }
    }

    fn drain_resampler(&mut self) {
        if let Some((_, mut rs)) = self.rs.take() {
            let a = std::mem::take(&mut self.rs_in[0]);
            let b = std::mem::take(&mut self.rs_in[1]);
            if !a.is_empty()
                && let Ok(o) = rs.process_partial(Some(&[a, b]), None)
            {
                self.write(&o[0], &o[1]);
            }
        }
    }

    /// Outgoing audio: into the mix while one is running, else straight out.
    fn write(&mut self, l: &[f32], r: &[f32]) {
        if let Some(m) = self.mix.as_mut() {
            m.a[0].extend(l);
            m.a[1].extend(r);
            return;
        }
        self.ring_write(l, r);
    }

    fn ring_write(&mut self, l: &[f32], r: &[f32]) {
        self.scratch.clear();
        for (a, b) in l.iter().zip(r) {
            self.scratch.push(*a);
            self.scratch.push(*b);
        }
        let mut off = 0;
        while off < self.scratch.len() {
            let free = self.out.slots();
            if free < OUT_CH {
                std::thread::sleep(Duration::from_millis(4));
                // A flush may have been requested meanwhile; it's handled by the caller.
                continue;
            }
            let n = (free / OUT_CH * OUT_CH).min(self.scratch.len() - off);
            if let Ok(mut chunk) = self.out.write_chunk(n) {
                let (a, b) = chunk.as_mut_slices();
                let (x, y) = self.scratch[off..off + n].split_at(a.len());
                a.copy_from_slice(x);
                b.copy_from_slice(y);
                chunk.commit_all();
            }
            off += n;
        }
        self.written += (self.scratch.len() / OUT_CH) as u64;
    }
}

#[cfg(test)]
mod tests;
