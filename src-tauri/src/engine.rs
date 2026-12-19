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

use anyhow::{Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use crossbeam_channel::{Receiver, Sender};
use crate::mix::{Lane, MixPlan, Mixer};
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
    pub id: i64,
    pub path: PathBuf,
}

#[derive(Clone, Copy, Debug)]
pub struct Boundary {
    /// Output frame at which this track becomes audible.
    pub at: u64,
    pub track_id: i64,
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
    pub requeue: Box<dyn Fn(Vec<i64>) + Send>,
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
    pending: Mutex<Option<i64>>,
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
    pub upcoming: Vec<i64>,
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
        let cur = b.front().filter(|x| x.at <= played && !ended).copied();
        let mut upcoming: Vec<i64> = b
            .iter()
            .filter(|x| x.at > played && !x.resync)
            .map(|x| x.track_id)
            .collect();
        upcoming.extend(*self.shared.pending.lock().unwrap());
        Status {
            current: cur.map(|c| c.track_id),
            position: cur
                .map(|c| c.offset + (played - c.at) as f64 / self.rate as f64)
                .unwrap_or(0.0),
            upcoming,
        }
    }
}

type Producer = rtrb::Producer<f32>;

fn open_output(sh: Arc<Shared>) -> Result<(cpal::Stream, Producer, u32, usize)> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| anyhow!("no audio output device"))?;
    let cfg = device.default_output_config()?;
    let rate = cfg.sample_rate().0;
    let dev_ch = cfg.channels() as usize;
    let config: cpal::StreamConfig = cfg.into();
    // ~1s of buffered stereo audio: enough to ride out NAS hiccups.
    let (producer, mut consumer) = rtrb::RingBuffer::<f32>::new(rate as usize * OUT_CH);
    // Visualiser tap: ~170 ms of mono audio. Written only when there's room,
    // so a slow reader can never hold up playback.
    let (mut tap, tap_rx) = rtrb::RingBuffer::<f32>::new(8192);
    *sh.tap.lock().unwrap() = Some(tap_rx);
    let stream = device.build_output_stream(
        &config,
        move |data: &mut [f32], _| {
            let req = sh.flush_req.load(Ordering::Acquire);
            if req != sh.flush_ack.load(Ordering::Relaxed) {
                let n = consumer.slots();
                if let Ok(c) = consumer.read_chunk(n) {
                    c.commit_all();
                }
                sh.flush_ack.store(req, Ordering::Release);
            }
            data.fill(0.0);
            if sh.paused.load(Ordering::Relaxed) {
                return;
            }
            let v = f32::from_bits(sh.volume.load(Ordering::Relaxed));
            let gain = v * v; // rough perceptual curve
            let frames_wanted = data.len() / dev_ch;
            let frames = (consumer.slots() / OUT_CH).min(frames_wanted);
            if frames == 0 {
                return;
            }
            if let Ok(chunk) = consumer.read_chunk(frames * OUT_CH) {
                let (a, b) = chunk.as_slices();
                if sh.tap_on.load(Ordering::Relaxed) && tap.slots() >= frames {
                    let mut it = a.iter().chain(b.iter());
                    for _ in 0..frames {
                        let l = it.next().copied().unwrap_or(0.0);
                        let r = it.next().copied().unwrap_or(0.0);
                        let _ = tap.push((l + r) * 0.5);
                    }
                }
                for (i, s) in a.iter().chain(b.iter()).enumerate() {
                    let f = i / OUT_CH;
                    let ch = i % OUT_CH;
                    if dev_ch == 1 {
                        data[f] += s * gain * 0.5;
                    } else {
                        data[f * dev_ch + ch] = s * gain;
                    }
                }
                chunk.commit_all();
            }
            sh.played.fetch_add(frames as u64, Ordering::AcqRel);
        },
        |e| log::error!("audio stream error: {e}"),
        None,
    )?;
    stream.play()?;
    Ok((stream, producer, rate, dev_ch))
}

struct Active {
    id: i64,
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
    if target > 0.0 {
        if let Ok(s) = a.format.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time: Time::from(target),
                track_id: Some(a.track),
            },
        ) {
            a.decoder.reset();
            a.skip_frames = s.required_ts.saturating_sub(s.actual_ts);
            offset = start;
            a.exact = !a.mp3;
        }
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
    let mut a = open_track(&TrackRef { id: 0, path: path.to_path_buf() }).ok()?;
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
        id: t.id,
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
                    && self.cur.as_ref().is_some_and(|c| c.id == track.id && !(c.mp3 && c.local && c.seg_start <= 0.0 && secs <= EXACT_SEEK_MAX));
                self.flush(false);
                if !in_place {
                    // The decoder had already moved on (or stopped): reopen the audible track.
                    self.cur = None;
                    self.start_track(track, secs);
                    return;
                }
                if let Some(cur) = self.cur.as_mut() {
                    let id = cur.id;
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
            let audible = b.iter().rev().find(|x| x.at <= played).map(|x| x.track_id);
            if requeue_current {
                dropped.extend(audible);
            }
            dropped.extend(b.iter().filter(|x| x.at > played && !x.resync).map(|x| x.track_id));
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

    fn push_boundary(&mut self, id: i64, offset: f64) {
        self.push_mark(id, offset, false);
    }

    fn push_mark(&mut self, id: i64, offset: f64, resync: bool) {
        self.sh.end_at.store(u64::MAX, Ordering::Release);
        self.sh.boundaries.lock().unwrap().push_back(Boundary {
            at: self.written,
            track_id: id,
            offset,
            resync,
        });
    }

    fn start_track(&mut self, t: TrackRef, start: f64) -> bool {
        match open_track(&t) {
            Ok(mut a) => {
                let offset = seek_to(&mut a, start);
                self.cur = Some(a);
                self.push_boundary(t.id, offset);
                true
            }
            Err(e) => {
                log::warn!("cannot play {}: {e:#}", t.path.display());
                (self.hooks.error)(t.id, format!("{e:#}"));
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
                level(cur, self.sh.gain(cur.id), &mut l, &mut r);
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
            if self.mix.is_none() && (off_speed || self.resync_at > 0) {
                if self.written >= self.resync_at + u64::from(self.out_rate / 2) || !off_speed {
                    if let (Some(cur), Some(lane)) = (self.cur.as_ref(), self.lane.as_ref()) {
                        let (id, pos) = (cur.id, cur.pos() - lane.lag());
                        self.push_mark(id, pos.max(0.0), true);
                    }
                    self.resync_at = if off_speed { self.written.max(1) } else { 0 };
                }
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

    /// At the planned point in the outgoing song, bring the next one in.
    fn maybe_start_mix(&mut self) {
        let plan = {
            let p = self.sh.mix_plan.lock().unwrap();
            match (p.as_ref(), self.cur.as_ref()) {
                (Some(p), Some(c)) if p.from == c.id => p.clone(),
                _ => return,
            }
        };
        let heard = self.cur.as_ref().map(|c| c.pos()).unwrap_or(0.0) - self.cur_lag();
        if heard < plan.out_at {
            return;
        }
        let late = heard - plan.out_at;
        let left = plan.end - heard;
        // Well past the mix point (a skip, or a plan that came late): a beat-match
        // moves on to the next bar line still ahead, the incoming song as many
        // bars on, so it stays on the beat; with too little music left for two
        // bars, a short fade over what remains; under two seconds, none at all.
        let mut fade_now = false;
        if late > 0.25 {
            let bar = plan.beat * 4.0;
            if plan.matched {
                let k = (late / bar).ceil();
                let at = plan.out_at + k * bar;
                let len = plan.len.min(((plan.end - at) / bar).floor() * bar);
                if len >= 2.0 * bar {
                    let mut p = plan.clone();
                    (p.out_at, p.in_at, p.len) = (at, plan.in_at + k * bar * plan.speed, len);
                    log::info!("mix {}->{}: skipped past it, now from {at:.1}s over {len:.1}s", plan.from, plan.to);
                    *self.sh.mix_plan.lock().unwrap() = Some(p);
                    return;
                }
            }
            if left < 2.0 {
                *self.sh.mix_plan.lock().unwrap() = None;
                return; // plays straight on into the next song
            }
            fade_now = true;
        }
        // A song that came in on a mix is still easing back to normal speed:
        // the plan assumed it already had, so its beats won't line up. Fade.
        if plan.matched && !self.cur.as_ref().is_some_and(|c| c.exact) {
            log::info!("mix {}->{}: outgoing position uncertain after a seek, fading instead", plan.from, plan.to);
            fade_now = true;
        }
        if plan.matched && self.lane.as_ref().is_some_and(|l| l.gliding()) {
            log::info!("mix {}->{}: outgoing song still changing speed, fading instead", plan.from, plan.to);
            fade_now = true;
        }
        *self.sh.mix_plan.lock().unwrap() = None;
        let Some(t) = (self.hooks.next)() else { return };
        let mut plain = t.id != plan.to || fade_now || !plan.matched;
        let fade = crate::mix::FADE_SECS;
        let (in_at, mut speed, mut len, mut beat) = if t.id != plan.to {
            // The queue changed since planning: still mix, but plainly.
            (0.0, 1.0, plan.len.min(fade).min(left.max(0.5)), 0.5)
        } else if fade_now {
            (plan.in_at, 1.0, left.min(fade), 0.5)
        } else {
            (plan.in_at + late * plan.speed, plan.speed, plan.len - late, plan.beat)
        };
        let mut inc = match open_track(&t) {
            Ok(a) => a,
            Err(e) => {
                log::warn!("cannot mix into {}: {e:#}", t.path.display());
                (self.hooks.error)(t.id, format!("{e:#}"));
                return;
            }
        };
        // Exact, as the plan was measured; an entry point is rarely far in.
        if in_at < 120.0 {
            skip_to(&mut inc, in_at);
        } else {
            seek_to(&mut inc, in_at);
        }
        if !plain && !inc.exact {
            log::info!("mix {}->{}: incoming position uncertain after a seek, fading instead", plan.from, plan.to);
            (plain, speed, len, beat) = (true, 1.0, len.min(fade), 0.5);
        }
        let Some(lane) = Lane::new(inc.rate, self.out_rate, speed) else {
            (self.hooks.requeue)(vec![t.id]);
            return;
        };
        let rate = self.out_rate as f64;
        // The trim matches the incoming song to the outgoing one as recorded;
        // levelling already moves each, so allow for their gains.
        let trim = if t.id == plan.to {
            (plan.trim * self.sh.gain(plan.from) / self.sh.gain(plan.to)).clamp(0.5, 2.0)
        } else {
            1.0
        };
        let mixer = Mixer::new((len * rate) as u64, (beat * rate) as u64, plan.style, self.out_rate, plain, trim);
        *self.sh.pending.lock().unwrap() = Some(t.id);
        let skip_b = lane.delay();
        self.mix = Some(MixState {
            inc,
            lane,
            a: Default::default(),
            b: Default::default(),
            mixer,
            out_ended: false,
            in_ended: false,
            switched: false,
            skip_b,
        });
    }

    fn mix_step(&mut self) {
        let (need_a, out_ended) = {
            let m = self.mix.as_ref().unwrap();
            (m.a[0].len() <= m.b[0].len() || m.in_ended, m.out_ended)
        };
        if need_a && !out_ended {
            let got = match self.cur.as_mut() {
                Some(c) => match read(c) {
                    Got::Audio(rate, mut l, mut r, end) => {
                        level(c, self.sh.gain(c.id), &mut l, &mut r);
                        Got::Audio(rate, l, r, end)
                    }
                    other => other,
                },
                None => Got::End,
            };
            match got {
                Got::Nothing => {}
                Got::End => self.end_outgoing(),
                Got::Audio(rate, l, r, end) => {
                    self.play_cur(rate, l, r);
                    if end {
                        self.end_outgoing();
                    }
                }
            }
        } else {
            let m = self.mix.as_mut().unwrap();
            if !m.in_ended {
                let mut o = [Vec::new(), Vec::new()];
                match read(&mut m.inc) {
                    Got::Nothing => {}
                    Got::End => {
                        m.in_ended = true;
                        m.lane.drain(&mut o);
                    }
                    Got::Audio(_, mut l, mut r, end) => {
                        let g = self.sh.gain(m.inc.id);
                        level(&mut m.inc, g, &mut l, &mut r);
                        m.lane.push(&l, &r, &mut o);
                        if end {
                            m.in_ended = true;
                            m.lane.drain(&mut o);
                        }
                    }
                }
                let skip = m.skip_b.min(o[0].len());
                m.skip_b -= skip;
                m.b[0].extend(&o[0][skip..]);
                m.b[1].extend(&o[1][skip..]);
            }
        }
        self.mix_emit();
    }

    /// The outgoing song ran out during the mix: flush what its resampler holds.
    fn end_outgoing(&mut self) {
        if let Some(mut lane) = self.lane.take() {
            let mut o = [Vec::new(), Vec::new()];
            lane.drain(&mut o);
            self.write(&o[0], &o[1]);
        } else {
            self.drain_resampler();
        }
        if let Some(m) = self.mix.as_mut() {
            m.out_ended = true;
        }
    }

    /// Mix the frames both sides have ready and write them out.
    fn mix_emit(&mut self) {
        let Some(m) = self.mix.as_mut() else { return };
        // A side that has ended contributes silence.
        if m.out_ended && m.a[0].len() < m.b[0].len() {
            let n = m.b[0].len() - m.a[0].len();
            m.a[0].extend(std::iter::repeat_n(0.0, n));
            m.a[1].extend(std::iter::repeat_n(0.0, n));
        }
        if m.in_ended && m.b[0].len() < m.a[0].len() {
            let n = m.a[0].len() - m.b[0].len();
            m.b[0].extend(std::iter::repeat_n(0.0, n));
            m.b[1].extend(std::iter::repeat_n(0.0, n));
        }
        if m.out_ended && m.in_ended && m.a[0].is_empty() {
            return self.finish_mix();
        }
        let n = m.a[0].len().min(m.b[0].len());
        let (mut l, mut r) = (Vec::with_capacity(n), Vec::with_capacity(n));
        let mut switch_at = None;
        for _ in 0..n {
            if m.mixer.finished() {
                break;
            }
            let a = (m.a[0].pop_front().unwrap(), m.a[1].pop_front().unwrap());
            let b = (m.b[0].pop_front().unwrap(), m.b[1].pop_front().unwrap());
            #[allow(unused_mut)]
            let (mut x, mut y) = m.mixer.frame(a, b);
            #[cfg(test)]
            match tests::SOLO.load(Ordering::Relaxed) {
                1 => (x, y) = a,
                2 => (x, y) = b,
                _ => {}
            }
            l.push(x);
            r.push(y);
            if !m.switched && switch_at.is_none() && m.mixer.past_half() {
                switch_at = Some(l.len());
            }
        }
        let finished = m.mixer.finished();
        match switch_at {
            Some(k) => {
                self.ring_write(&l[..k], &r[..k]);
                self.switch_to_incoming();
                self.ring_write(&l[k..], &r[k..]);
            }
            None => self.ring_write(&l, &r),
        }
        if finished {
            self.finish_mix();
        }
    }

    /// Halfway through a mix: the incoming song is now the one playing.
    fn switch_to_incoming(&mut self) {
        let Some(m) = self.mix.as_mut() else { return };
        m.switched = true;
        let buffered = m.b[0].len() as f64 * m.lane.speed_now() / self.out_rate as f64;
        let pos = (m.inc.pos() - m.lane.lag() - buffered).max(0.0);
        let id = m.inc.id;
        *self.sh.pending.lock().unwrap() = None;
        self.push_boundary(id, pos);
    }

    /// The mix is over: the incoming song carries on alone, gliding back to normal speed.
    fn finish_mix(&mut self) {
        let Some(mut m) = self.mix.take() else { return };
        if !m.switched {
            *self.sh.pending.lock().unwrap() = None;
            let pos = (m.inc.pos() - m.lane.lag()).max(0.0);
            self.push_boundary(m.inc.id, pos);
        }
        // Whatever the outgoing side had left goes; so does its resampler state.
        self.rs = None;
        self.rs_in = [Vec::new(), Vec::new()];
        // The incoming frames already decoded, untouched now the mix is done.
        let l: Vec<f32> = m.b[0].drain(..).collect();
        let r: Vec<f32> = m.b[1].drain(..).collect();
        self.ring_write(&l, &r);
        m.lane.glide_to(1.0, 16.0);
        self.resync_at = self.written.max(1);
        let ended = m.in_ended;
        self.cur = Some(m.inc);
        self.lane = Some(m.lane);
        if ended {
            self.cur = None;
            self.lane = None;
            self.advance();
        }
    }

    /// Stop a mix early (skip, seek, load). Returns the incoming song if it
    /// never became audible, so it can go back to the queue.
    fn cancel_mix(&mut self) -> Option<i64> {
        let m = self.mix.take()?;
        *self.sh.pending.lock().unwrap() = None;
        if m.switched {
            self.cur = Some(m.inc);
            self.lane = Some(m.lane);
            None
        } else {
            Some(m.inc.id)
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
            if !a.is_empty() {
                if let Ok(o) = rs.process_partial(Some(&[a, b]), None) {
                    self.write(&o[0], &o[1]);
                }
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
mod tests {
    //! Offline tests of the decode path (no audio device). Fixtures come from
    //! scripts/make-fixtures.sh; tests skip if they haven't been generated.
    use super::*;

    /// Test aid: during a mix, output only the outgoing (1) or incoming (2)
    /// side, untouched, so the two can be compared beat for beat.
    pub(super) static SOLO: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
    /// Test aid: where the engine believed each song was as a mix began
    /// (outgoing heard, incoming start, incoming speed).
    static POS: Mutex<Vec<(f64, f64, f64)>> = Mutex::new(Vec::new());

    /// How far `out` (engine output at `rate`) sits from `song` played from
    /// `t` at `speed` (ms; positive: the engine is late), by cross-correlation
    /// over five seconds, broadband and in the bass.
    fn lag_vs_file(out: &[f32], song: &std::path::Path, t: f64, speed: f64, rate: u32) -> Option<(f64, f64)> {
        let (src, x) = decode_clip(song, t - 0.1, 7.0 * speed + 0.2)?;
        let n = (rate as usize * 5).min(out.len());
        // The song resampled onto the output timeline, by linear interpolation.
        let at = |k: f64| -> f32 {
            let pos = (0.1 + k * speed / rate as f64) * src as f64;
            let i = pos.floor() as usize;
            let f = (pos - i as f64) as f32;
            match (x.get(i), x.get(i + 1)) {
                (Some(a), Some(b)) => a + (b - a) * f,
                _ => 0.0,
            }
        };
        let r = (rate / 25) as i64; // +-40 ms
        let reference: Vec<f32> = (-r..n as i64 + r).map(|k| at(k as f64)).collect();
        let lowpass = |v: &[f32]| -> Vec<f32> {
            let mut y = 0.0f32;
            let a = 1.0 - (-std::f32::consts::TAU * 120.0 / rate as f32).exp();
            v.iter().map(|&s| { y += a * (s - y); y }).collect()
        };
        let best = |o: &[f32], refr: &[f32]| -> f64 {
            let mut b = (f64::MIN, 0i64);
            for lag in -r..=r {
                // Engine frame k holds the song's frame k - lag.
                let s: f64 = (0..n).step_by(2).map(|k| o[k] as f64 * refr[(k as i64 - lag + r) as usize] as f64).sum();
                if s > b.0 {
                    b = (s, lag);
                }
            }
            b.1 as f64 * 1000.0 / rate as f64
        };
        let (lo, lr) = (lowpass(&out[..n]), lowpass(&reference));
        Some((best(&out[..n], &reference), best(&lo, &lr)))
    }

    /// Auto-DJ chains through the real engine: A -> B -> C, as the app plays
    /// them (the second mix leaves a song that itself came in on a mix). Each
    /// chain is rendered twice, once with only the outgoing side audible
    /// during the mixes and once with only the incoming; Beat This! compares
    /// the two over each overlap (ms apart at start / middle / end; positive:
    /// incoming late).
    ///
    /// JB_DB, JB_REPLAY (genre/from/to pairs from mix_survey), JB_CHAINS (how many).
    /// cargo test --release --lib engine_mix_chain -- --ignored --nocapture --test-threads=1
    #[test]
    #[ignore = "needs JB_DB and JB_REPLAY"]
    fn engine_mix_chain() {
        use crate::db::Db;
        use crate::mix::{self, MixStyle};
        use crate::player::{cached_analysis, choose_match};
        use std::path::Path;
        let db = Db::open(Path::new(&std::env::var("JB_DB").expect("JB_DB"))).unwrap();
        let pairs: Vec<(String, i64, i64)> = std::fs::read_to_string(std::env::var("JB_REPLAY").expect("JB_REPLAY"))
            .unwrap()
            .lines()
            .filter_map(|l| {
                let mut it = l.split('\t');
                Some((it.next()?.to_string(), it.next()?.parse().ok()?, it.next()?.parse().ok()?))
            })
            .collect();
        let want: usize = std::env::var("JB_CHAINS").ok().and_then(|v| v.parse().ok()).unwrap_or(6);
        let measure = |id: i64| {
            cached_analysis(&db, id).or_else(|| {
                let (p, _, _) = db.track_file(id).ok()??;
                crate::analysis::analyse_file(Path::new(&p)).ok()
            })
        };
        let local = |id: &i64| db.track_file(*id).ok().flatten().is_some_and(|f| !crate::plex::is_plex(&f.0));
        let rate = 48000u32;
        let mut done = 0;
        for (genre, a, b) in pairs {
            if done == want {
                break;
            }
            let (Some(an_a), Some(an_b)) = (measure(a), measure(b)) else { continue };
            let cands: Vec<i64> = db.random_tracks(Some(&genre), &[a, b], 80).unwrap().into_iter().filter(|id| local(id)).take(30).collect();
            let Some((gap, c)) = choose_match(&an_b, &cands, |id| cached_analysis(&db, id), &measure) else { continue };
            if gap > mix::DEFAULT_MAX_BPM {
                continue;
            }
            let an_c = measure(c);
            let file = |id: i64| db.track_file(id).unwrap().unwrap();
            let ((pa, da, _), (pb, dbur, _), (pc, dc, _)) = (file(a), file(b), file(c));
            let Some((p1, c1)) = mix::plan_checked((a, Some(&an_a), da, Path::new(&pa)), (b, Some(&an_b), dbur, Path::new(&pb)), MixStyle::Blend, mix::DEFAULT_MAX_BPM) else { continue };
            let Some((p2, c2)) = mix::plan_checked((b, Some(&an_b), dbur, Path::new(&pb)), (c, an_c.as_ref(), dc, Path::new(&pc)), MixStyle::Blend, mix::DEFAULT_MAX_BPM) else { continue };
            if !p1.matched && !p2.matched {
                continue;
            }
            done += 1;
            let name = |p: &str| Path::new(p).file_stem().unwrap().to_string_lossy().chars().take(40).collect::<String>();
            println!("\n{genre}: {} -> {} -> {}", name(&pa), name(&pb), name(&pc));
            // Render both ways; note where each mix starts on the output timeline.
            let mut renders = Vec::new();
            let mut starts = Vec::new();
            let mut mixed: Vec<f32> = Vec::new();
            for solo in [1u8, 2, 0] {
                SOLO.store(solo, Ordering::Relaxed);
                let (prod, mut cons) = rtrb::RingBuffer::<f32>::new(rate as usize * OUT_CH * 4);
                let sh = Arc::new(Shared {
                    played: AtomicU64::new(0),
                    paused: AtomicBool::new(false),
                    volume: AtomicU32::new(1f32.to_bits()),
                    flush_req: AtomicU64::new(0),
                    flush_ack: AtomicU64::new(0),
                    boundaries: Mutex::new(VecDeque::new()),
                    end_at: AtomicU64::new(u64::MAX),
                    tap_on: AtomicBool::new(false),
                    tap: Mutex::new(None),
                    mix_plan: Mutex::new(Some(p1.clone())),
                    pending: Mutex::new(None),
                    gains: Default::default(),
                    level: AtomicBool::new(true),
                });
                // Plan B -> C once B is the incoming song, as the app does when it starts.
                let queue = Mutex::new(VecDeque::from([
                    TrackRef { id: b, path: pb.clone().into() },
                    TrackRef { id: c, path: pc.clone().into() },
                ]));
                let (sh2, p2c) = (sh.clone(), p2.clone());
                let hooks = Hooks {
                    next: Box::new(move || {
                        let t = queue.lock().unwrap().pop_front()?;
                        if t.id == p2c.from {
                            *sh2.mix_plan.lock().unwrap() = Some(p2c.clone());
                        }
                        Some(t)
                    }),
                    requeue: Box::new(|_| {}),
                    error: Box::new(|_, m| panic!("decode error: {m}")),
                };
                let mut d = DecoderThread::new(sh.clone(), prod, rate, 2, hooks);
                d.handle(Cmd::Load { track: TrackRef { id: a, path: pa.clone().into() }, start: 0.0, play: true, requeue_current: false });
                let mut out: Vec<f32> = Vec::new();
                let mut st = Vec::new();
                let mut was = false;
                while d.cur.is_some() || d.mix.is_some() {
                    d.decode_step();
                    let now = d.mix.is_some();
                    if now && !was {
                        let m = d.mix.as_ref().unwrap();
                        let heard = d.cur.as_ref().unwrap().pos() - d.cur_lag();
                        let in_pos = m.inc.pos(); // nothing decoded yet: where it starts
                        st.push((d.written, m.mixer.total_frames()));
                        if solo == 1 {
                            POS.lock().unwrap().push((heard, in_pos, m.lane.speed_now()));
                        }
                    }
                    was = now;
                    let n = cons.slots();
                    if n > 0 {
                        let ch = cons.read_chunk(n).unwrap();
                        let (x, y) = ch.as_slices();
                        let v: Vec<f32> = x.iter().chain(y).copied().collect();
                        if solo == 0 {
                            mixed.extend(&v);
                        } else {
                            out.extend(v.chunks(OUT_CH).map(|f| 0.5 * (f[0] + f[1])));
                        }
                        ch.commit_all();
                    }
                }
                if solo == 0 {
                    break;
                }
                renders.push(out);
                starts = st;
            }
            SOLO.store(0, Ordering::Relaxed);
            let pos = std::mem::take(&mut *POS.lock().unwrap());
            for (k, &(heard, in_pos, speed)) in pos.iter().enumerate() {
                let (Some(&(at, _)), from, to) = (starts.get(k), [&pa, &pb][k], [&pb, &pc][k]) else { continue };
                let at = at as usize;
                let o = lag_vs_file(&renders[0][at..], Path::new(from), heard, 1.0, rate);
                let i = lag_vs_file(&renders[1][at..], Path::new(to), in_pos, speed, rate);
                println!("  mix {}: engine vs file (ms, broadband/bass): outgoing {o:?}, incoming {i:?}", k + 1);
            }
            for (k, (plan, &(at, total))) in [&p1, &p2].into_iter().zip(&starts).enumerate() {
                let label = if k == 0 { "mix 1 (from a song that started normally)" } else { "mix 2 (from a song that came in on a mix)" };
                if !plan.matched {
                    println!("  {label}: fade ({})", plan.why);
                    continue;
                }
                let (s, e) = (at as usize, (at + total) as usize);
                let e = e.min(renders[0].len()).min(renders[1].len());
                let heard = mix::ai_offsets(&renders[0][s..e], &renders[1][s..e], rate);
                // Every beat, not just the medians: how bad the worst ones get.
                if let Some(mut errs) = mix::ai_beat_errors(&renders[0][s..e], &renders[1][s..e], rate) {
                    errs.iter_mut().for_each(|x| *x = x.abs());
                    errs.sort_by(f64::total_cmp);
                    let q = |f: f64| errs.get(((errs.len() as f64 - 1.0) * f).round() as usize).copied().unwrap_or(f64::NAN);
                    println!("      every beat (ms, absolute): median {:.0}, 90% {:.0}, worst {:.0} of {}", q(0.5), q(0.9), q(1.0), errs.len());
                }
                // The mix as heard, 4 s either side, for listening.
                if let Ok(dir) = std::env::var("JB_WAV") {
                    let (a, z) = (s.saturating_sub(4 * rate as usize) * OUT_CH, ((e + 4 * rate as usize) * OUT_CH).min(mixed.len()));
                    let file = format!("{dir}/{:02}-mix{}-{}.wav", done, k + 1, name(if k == 0 { &pb } else { &pc }).replace(|c: char| !c.is_alphanumeric() && c != ' ', ""));
                    write_wav(Path::new(&file), rate, &mixed[a..z]);
                }
                // The same plan rendered offline, as mix_survey does.
                let (pf, pt) = if k == 0 { (&pa, &pb) } else { (&pb, &pc) };
                let cell = mix::AI_OFFSETS.get_or_init(Default::default);
                *cell.lock().unwrap() = None;
                let kicks = mix::kick_offsets(plan, Path::new(pf), Path::new(pt)).unwrap_or_default();
                let offline = cell.lock().unwrap().clone();
                println!(
                    "  {label}: speed {:+.1}%, {:.0}s, check {:?}\n      engine: Beat This! apart (ms) {heard:?}\n      offline: Beat This! {offline:?}, kicks {:?}",
                    (plan.speed - 1.0) * 100.0,
                    plan.len,
                    if k == 0 { &c1 } else { &c2 },
                    kicks.iter().map(|s| s.map(|v| v as i32)).collect::<Vec<_>>()
                );
            }
        }
    }

    /// Where an impulse comes out of the engine's resampler, against where its
    /// reported delay says it should.
    #[test]
    fn resampler_delay_is_what_it_reports() {
        for (from, to) in [(44100usize, 48000usize), (48000, 44100), (96000, 48000)] {
            let mut rs = FftFixedIn::<f32>::new(from, to, RS_CHUNK, 2, 2).unwrap();
            println!("{from}->{to}: wants {} in, gives {} out per call", rs.input_frames_next(), rs.output_frames_next());
            let at = 5000usize;
            let mut x = vec![0.0f32; from];
            x[at] = 1.0;
            let mut out = Vec::new();
            for c in x.chunks(RS_CHUNK) {
                if c.len() == RS_CHUNK {
                    out.extend(rs.process(&[c.to_vec(), c.to_vec()], None).unwrap()[0].clone());
                }
            }
            let peak = out.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
            let want = at as f64 * to as f64 / from as f64 + rs.output_delay() as f64;
            println!("{from}->{to}: peak at {peak}, expected {want:.1} (reported delay {}), off by {:.2} ms", rs.output_delay(), (peak as f64 - want) * 1000.0 / to as f64);
        }
    }

    /// One song alone through the engine: does its output sit where the
    /// engine's positions say? (ms late at a few points, net of the resampler
    /// delay, which positions allow for.) JB_FILES: paths separated by '|'.
    #[test]
    #[ignore = "needs JB_FILES"]
    fn engine_position_check() {
        let rate = 48000u32;
        for (f, start) in std::env::var("JB_FILES").expect("JB_FILES").split('|').flat_map(|f| [(f, 0.0), (f, 95.55)]) {
            let path = PathBuf::from(f);
            let (prod, mut cons) = rtrb::RingBuffer::<f32>::new(rate as usize * OUT_CH * 4);
            let sh = Arc::new(Shared {
                played: AtomicU64::new(0),
                paused: AtomicBool::new(false),
                volume: AtomicU32::new(1f32.to_bits()),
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
            let hooks = Hooks { next: Box::new(|| None), requeue: Box::new(|_| {}), error: Box::new(|_, m| panic!("{m}")) };
            let mut d = DecoderThread::new(sh, prod, rate, 2, hooks);
            d.handle(Cmd::Load { track: TrackRef { id: 1, path: path.clone() }, start, play: true, requeue_current: false });
            let mut out = Vec::new();
            // (output frame, believed position) every so often.
            let mut marks = Vec::new();
            let mut next_mark = start + 10.0;
            let mut src_rate = 0;
            while d.cur.is_some() {
                d.decode_step();
                if let Some(c) = d.cur.as_ref() {
                    src_rate = c.rate;
                    let heard = c.pos() - d.cur_lag();
                    if heard >= next_mark {
                        marks.push((d.written as usize, heard));
                        next_mark += 30.0;
                    }
                }
                let n = cons.slots();
                if n > 0 {
                    let ch = cons.read_chunk(n).unwrap();
                    let (x, y) = ch.as_slices();
                    let v: Vec<f32> = x.iter().chain(y).copied().collect();
                    out.extend(v.chunks(OUT_CH).map(|f| 0.5 * (f[0] + f[1])));
                    ch.commit_all();
                }
            }
            let lags: Vec<String> = marks
                .iter()
                .take(5)
                .filter_map(|&(at, t)| lag_vs_file(&out[at..], &path, t, 1.0, rate))
                .map(|(l, _)| format!("{l:+.2}"))
                .collect();
            println!("{} Hz from {start:>5}s  {lags:?}  {}", src_rate, path.file_name().unwrap().to_string_lossy());
        }
    }

    /// How long decoding from the start takes, to reach a point 3 minutes in.
    #[test]
    #[ignore = "needs JB_FILE"]
    fn exact_seek_cost() {
        let p = PathBuf::from(std::env::var("JB_FILE").unwrap());
        let t = std::time::Instant::now();
        decode_clip(&p, 180.0, 0.5).unwrap();
        println!("decode to 3:00: {:?}", t.elapsed());
    }

    fn fixture(name: &str) -> Option<PathBuf> {
        let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        p.exists().then_some(p)
    }

    /// Decode `files` back to back through the real pipeline; return the left channel.
    fn render(files: &[&str], out_rate: u32) -> Option<Vec<f32>> {
        let mut refs: VecDeque<TrackRef> = VecDeque::new();
        for (i, f) in files.iter().enumerate() {
            refs.push_back(TrackRef {
                id: i as i64,
                path: fixture(f)?,
            });
        }
        render_refs(refs, out_rate)
    }

    fn render_refs(mut refs: VecDeque<TrackRef>, out_rate: u32) -> Option<Vec<f32>> {
        let count = refs.len();
        let first = refs.pop_front()?;
        let rest = Mutex::new(refs);
        let (prod, mut cons) = rtrb::RingBuffer::<f32>::new(out_rate as usize * OUT_CH * 30);
        let sh = Arc::new(Shared {
            played: AtomicU64::new(0),
            paused: AtomicBool::new(false),
            volume: AtomicU32::new(1f32.to_bits()),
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
        let hooks = Hooks {
            next: Box::new(move || rest.lock().unwrap().pop_front()),
            requeue: Box::new(|_| {}),
            error: Box::new(|_, m| panic!("decode error: {m}")),
        };
        let mut d = DecoderThread::new(sh.clone(), prod, out_rate, 2, hooks);
        d.handle(Cmd::Load {
            track: first,
            start: 0.0,
            play: true,
            requeue_current: false,
        });
        while d.cur.is_some() {
            d.decode_step();
        }
        let n = cons.slots();
        let chunk = cons.read_chunk(n).ok()?;
        let (a, b) = chunk.as_slices();
        let left: Vec<f32> = a.iter().chain(b).step_by(OUT_CH).copied().collect();
        // One boundary per track, at the exact frame where the previous one ended.
        assert_eq!(sh.boundaries.lock().unwrap().len(), count);
        Some(left)
    }

    /// Two songs through a planned mix: the incoming song starts at the planned
    /// point, takes over halfway, and plays out to its end.
    #[test]
    fn mix_overlaps_two_songs() {
        let (Some(a), Some(b)) = (fixture("a.flac"), fixture("b.flac")) else {
            return;
        };
        let rate = 44100u32;
        let len_a = render(&["a.flac"], rate).unwrap().len() as f64 / rate as f64;
        let len_b = render(&["b.flac"], rate).unwrap().len() as f64 / rate as f64;
        let out_at = len_a * 0.5;
        let overlap = (len_a * 0.3).min(len_b * 0.3);
        let (prod, mut cons) = rtrb::RingBuffer::<f32>::new(rate as usize * OUT_CH * 60);
        let sh = Arc::new(Shared {
            played: AtomicU64::new(0),
            paused: AtomicBool::new(false),
            volume: AtomicU32::new(1f32.to_bits()),
            flush_req: AtomicU64::new(0),
            flush_ack: AtomicU64::new(0),
            boundaries: Mutex::new(VecDeque::new()),
            end_at: AtomicU64::new(u64::MAX),
            tap_on: AtomicBool::new(false),
            tap: Mutex::new(None),
            mix_plan: Mutex::new(Some(MixPlan {
                from: 0,
                to: 1,
                out_at,
                len: overlap,
                in_at: 0.0,
                speed: 1.03,
                style: crate::mix::MixStyle::Filter,
                beat: 0.1,
                matched: true,
                why: "",
                end: 100.0,
                trim: 1.0,
            })),
            pending: Mutex::new(None),
            gains: Default::default(),
            level: AtomicBool::new(true),
        });
        let next = Mutex::new(Some(TrackRef { id: 1, path: b }));
        let hooks = Hooks {
            next: Box::new(move || next.lock().unwrap().take()),
            requeue: Box::new(|_| {}),
            error: Box::new(|_, m| panic!("decode error: {m}")),
        };
        let mut d = DecoderThread::new(sh.clone(), prod, rate, 2, hooks);
        d.handle(Cmd::Load {
            track: TrackRef { id: 0, path: a },
            start: 0.0,
            play: true,
            requeue_current: false,
        });
        let mut guard = 0;
        while d.cur.is_some() || d.mix.is_some() {
            d.decode_step();
            guard += 1;
            assert!(guard < 1_000_000, "decoder never finished");
        }
        let n = cons.slots();
        let chunk = cons.read_chunk(n).unwrap();
        let (x, y) = chunk.as_slices();
        let out: Vec<f32> = x.iter().chain(y).step_by(OUT_CH).copied().collect();
        let secs = out.len() as f64 / rate as f64;
        // Song A up to the mix, then all of B (a little shorter: it ran 3% fast at first).
        let want = out_at + len_b;
        assert!((secs - want).abs() < 0.5, "{secs:.2}s, expected about {want:.2}s");
        assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
        let b = sh.boundaries.lock().unwrap();
        let first_b = b.iter().find(|x| x.track_id == 1).expect("B became audible");
        let at = first_b.at as f64 / rate as f64;
        assert!((at - (out_at + overlap / 2.0)).abs() < 0.1, "B took over at {at:.2}s");
        assert!(sh.pending.lock().unwrap().is_none());
    }

    /// A skip past the mix point: the beat-match moves on to the next bar line;
    /// skipped to the last second, the song plays straight on into the next.
    #[test]
    fn a_skip_past_the_mix_point_still_mixes_on_the_bar() {
        let (Some(a), Some(b)) = (fixture("a.flac"), fixture("b.flac")) else {
            return;
        };
        let rate = 44100u32;
        let len_a = render(&["a.flac"], rate).unwrap().len() as f64 / rate as f64;
        let (out_at, beat) = (len_a * 0.3, 0.05);
        let bar = 4.0 * beat;
        let overlap = 8.0 * bar;
        // Returns when B became audible, in seconds of output.
        let run = |start: f64| -> f64 {
            let (prod, _cons) = rtrb::RingBuffer::<f32>::new(rate as usize * OUT_CH * 60);
            let sh = Arc::new(Shared {
                played: AtomicU64::new(0),
                paused: AtomicBool::new(false),
                volume: AtomicU32::new(1f32.to_bits()),
                flush_req: AtomicU64::new(0),
                flush_ack: AtomicU64::new(0),
                boundaries: Mutex::new(VecDeque::new()),
                end_at: AtomicU64::new(u64::MAX),
                tap_on: AtomicBool::new(false),
                tap: Mutex::new(None),
                mix_plan: Mutex::new(Some(MixPlan {
                    from: 0,
                    to: 1,
                    out_at,
                    len: overlap,
                    in_at: 0.0,
                    speed: 1.0,
                    style: crate::mix::MixStyle::Blend,
                    beat,
                    matched: true,
                    why: "",
                    end: len_a,
                    trim: 1.0,
                })),
                pending: Mutex::new(None),
                gains: Default::default(),
                level: AtomicBool::new(true),
            });
            let next = Mutex::new(Some(TrackRef { id: 1, path: b.clone() }));
            let hooks = Hooks {
                next: Box::new(move || next.lock().unwrap().take()),
                requeue: Box::new(|_| {}),
                error: Box::new(|_, m| panic!("decode error: {m}")),
            };
            let mut d = DecoderThread::new(sh.clone(), prod, rate, 2, hooks);
            d.handle(Cmd::Load { track: TrackRef { id: 0, path: a.clone() }, start, play: true, requeue_current: false });
            let mut guard = 0;
            while d.cur.is_some() || d.mix.is_some() {
                d.decode_step();
                guard += 1;
                assert!(guard < 1_000_000, "decoder never finished");
            }
            let bs = sh.boundaries.lock().unwrap();
            bs.iter().find(|x| x.track_id == 1).expect("B became audible").at as f64 / rate as f64
        };
        // Half a second late: the mix starts 3 bars on (the next bar line),
        // over as many whole bars as fit before A's end; B takes over halfway.
        let start = out_at + 0.5;
        let at = out_at + 3.0 * bar;
        let len = overlap.min(((len_a - at) / bar).floor() * bar);
        assert!(len >= 2.0 * bar, "fixture too short ({len_a:.2}s) for this test");
        let want = (at - start) + len / 2.0;
        let got = run(start);
        assert!((got - want).abs() < 0.05, "B took over at {got:.2}s, expected {want:.2}s");
        // Under two bars and two seconds of music left: no mix, B follows A's end.
        let left = 1.5 * bar;
        let got = run(len_a - left);
        assert!((got - left).abs() < 0.05, "B came in at {got:.2}s, expected at A's end ({left:.2}s)");
    }

    #[test]
    fn music_video_sound_plays() {
        let Some(out) = render(&["video.mp4"], 44100) else {
            return;
        };
        // render() returns one channel. 4 s of 44.1 kHz from the MP4's AAC track
        // (AAC's encoder delay and padding allow a little slack).
        let frames = out.len();
        assert!((frames as i64 - 176400).abs() < 4096, "{frames} frames");
        assert!(out.iter().any(|s| s.abs() > 0.1), "silent");
    }

    #[test]
    fn flac_split_is_sample_exact() {
        let (Some(whole), Some(split)) = (
            render(&["whole.flac"], 44100),
            render(&["a.flac", "b.flac"], 44100),
        ) else {
            eprintln!("fixtures missing; run scripts/make-fixtures.sh");
            return;
        };
        assert_eq!(whole.len(), 264_600, "whole file length");
        assert_eq!(split.len(), whole.len(), "gap or overlap between tracks");
        let max = whole
            .iter()
            .zip(&split)
            .map(|(a, b)| (a - b).abs())
            .fold(0f32, f32::max);
        assert!(max < 1e-6, "split playback differs from original by {max}");
    }

    #[test]
    fn mp3_split_is_gapless() {
        let (Some(whole), Some(split)) = (
            render(&["whole.mp3"], 44100),
            render(&["a.mp3", "b.mp3"], 44100),
        ) else {
            return;
        };
        eprintln!("mp3 whole={} split={}", whole.len(), split.len());
        // Encoder delay/padding must be trimmed: same length as the source signal.
        assert_eq!(split.len(), 264_600, "split length");
        assert_eq!(whole.len(), 264_600, "whole length");
        // No click or silence at the join (3s = sample 132300).
        let j = 132_300usize;
        let max_step = split[j - 200..j + 200]
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0f32, f32::max);
        assert!(max_step < 0.03, "discontinuity at join: {max_step}");
    }

    #[test]
    fn resampled_join_is_continuous() {
        let Some(out) = render(&["a.flac", "b.flac"], 48000) else {
            return;
        };
        let expected = 6 * 48000;
        assert!(
            (out.len() as i64 - expected).abs() < 2048,
            "length {} vs {expected}",
            out.len()
        );
        // 441 Hz at amplitude 1/8 moves at most ~0.0072 per sample at 48 kHz.
        let max_step = out[2048..out.len() - 2048]
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0f32, f32::max);
        assert!(
            max_step < 0.012,
            "discontinuity in resampled stream: {max_step}"
        );
    }

    #[test]
    fn seek_lands_on_the_right_sample() {
        let Some(path) = fixture("whole.flac") else {
            return;
        };
        let mut a = open_track(&TrackRef { id: 1, path }).unwrap();
        let s = a
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time: Time::from(2.5),
                    track_id: Some(a.track),
                },
            )
            .unwrap();
        assert_eq!(s.required_ts, 110_250);
        assert!(s.actual_ts <= s.required_ts);
    }

    /// 16-bit stereo WAV from interleaved samples.
    fn write_wav(path: &std::path::Path, rate: u32, lr: &[f32]) {
        let data: Vec<u8> = lr.iter().flat_map(|&x| ((x.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * 4).to_le_bytes());
        out.extend_from_slice(&4u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&data);
        std::fs::write(path, out).unwrap();
    }

    fn write_test_wav(path: &std::path::Path, rate: u32, secs: f32) {
        let frames = (rate as f32 * secs) as usize;
        let mut data = Vec::new();
        for i in 0..frames {
            let v =
                ((i as f32 / rate as f32 * 441.0 * std::f32::consts::TAU).sin() * 12000.0) as i16;
            data.extend_from_slice(&v.to_le_bytes());
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&data);
        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn cue_segments_are_sample_exact() {
        let dir = std::env::temp_dir().join(format!("jukebox-engine-cue-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let audio = dir.join("mix.wav");
        write_test_wav(&audio, 44100, 3.0);
        let base = audio.to_string_lossy();
        let mut refs = VecDeque::new();
        for (id, n, start, end) in [(0, 1, 0, 1000), (1, 2, 1000, 2000), (2, 3, 2000, 3000)] {
            refs.push_back(TrackRef {
                id,
                path: PathBuf::from(format!("{base}#cue={n}-{start}-{end}")),
            });
        }
        let split = render_refs(refs, 44100).expect("cue segments render");
        let mut whole_refs = VecDeque::new();
        whole_refs.push_back(TrackRef {
            id: 9,
            path: audio.clone(),
        });
        let whole = render_refs(whole_refs, 44100).expect("whole renders");
        assert_eq!(split.len(), 132_300, "split length");
        assert_eq!(whole.len(), split.len(), "whole length");
        let max = whole
            .iter()
            .zip(&split)
            .map(|(a, b)| (a - b).abs())
            .fold(0f32, f32::max);
        assert!(max < 1e-6, "cue playback differs from source by {max}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn seeking_a_cue_segment_restarts_its_end_counter() {
        let dir = std::env::temp_dir().join(format!("jukebox-seek-cue-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let audio = dir.join("mix.wav");
        write_test_wav(&audio, 44100, 3.0);
        let track = TrackRef {
            id: 1,
            path: PathBuf::from(format!("{}#cue=1-1000-3000", audio.to_string_lossy())),
        };
        let (prod, _cons) = rtrb::RingBuffer::<f32>::new(44100 * OUT_CH * 4);
        let sh = Arc::new(Shared {
            played: AtomicU64::new(0),
            paused: AtomicBool::new(false),
            volume: AtomicU32::new(1f32.to_bits()),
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
        let hooks = Hooks {
            next: Box::new(|| None),
            requeue: Box::new(|_| {}),
            error: Box::new(|_, m| panic!("decode error: {m}")),
        };
        let mut d = DecoderThread::new(sh, prod, 44100, 2, hooks);
        d.handle(Cmd::Load {
            track: track.clone(),
            start: 0.0,
            play: true,
            requeue_current: false,
        });
        while d.cur.as_ref().is_some_and(|c| c.out_frames == 0) {
            d.decode_step();
        }
        assert!(d.cur.as_ref().unwrap().out_frames > 0);
        d.handle(Cmd::Seek { track, secs: 0.5 });
        assert_eq!(d.cur.as_ref().unwrap().out_frames, 0);
        assert_eq!(d.cur.as_ref().unwrap().limit_frames, Some(66_150));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Runs against the real output device at zero volume (silent).
    /// `cargo test live_device -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_device_plays_through_queue() {
        let (Some(a), Some(b)) = (fixture("a.flac"), fixture("b.flac")) else {
            return;
        };
        let next = Mutex::new(Some(TrackRef { id: 2, path: b }));
        let hooks = Hooks {
            next: Box::new(move || next.lock().unwrap().take()),
            requeue: Box::new(|_| {}),
            error: Box::new(|_, m| panic!("{m}")),
        };
        let e = Engine::start(hooks, 0.0).expect("audio device");
        eprintln!("device rate {}", e.rate);
        e.load(TrackRef { id: 1, path: a }, 0.0, true, false);
        let t0 = std::time::Instant::now();
        let mut seen = Vec::new();
        let mut last_pos = -1.0;
        while t0.elapsed() < Duration::from_secs(9) {
            let s = e.status();
            if seen.last() != Some(&s.current) {
                eprintln!(
                    "{:>5.2}s: now {:?} at {:.2}s, upcoming {:?}",
                    t0.elapsed().as_secs_f64(),
                    s.current,
                    s.position,
                    s.upcoming
                );
                seen.push(s.current);
                last_pos = -1.0;
            }
            if s.current.is_some() {
                assert!(s.position + 0.05 >= last_pos, "position went backwards");
                last_pos = s.position;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(seen, vec![None, Some(1), Some(2), None], "track sequence");
    }
}
