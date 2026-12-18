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
use rubato::{FftFixedIn, Resampler};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, Decoder, DecoderOptions};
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
        let upcoming = b
            .iter()
            .filter(|x| x.at > played)
            .map(|x| x.track_id)
            .collect();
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
    })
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
    scratch: Vec<f32>,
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
            scratch: Vec::new(),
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
                        .any(|b| b.at > played)
                };
                let in_place = !upcoming && self.cur.as_ref().is_some_and(|c| c.id == track.id);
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
            dropped.extend(b.iter().filter(|x| x.at > played).map(|x| x.track_id));
            b.clear();
        }
        self.written = played;
        self.sh.end_at.store(u64::MAX, Ordering::Release);
        self.rs = None;
        self.rs_in = [Vec::new(), Vec::new()];
        if !dropped.is_empty() {
            (self.hooks.requeue)(dropped);
        }
    }

    fn push_boundary(&mut self, id: i64, offset: f64) {
        self.sh.end_at.store(u64::MAX, Ordering::Release);
        self.sh.boundaries.lock().unwrap().push_back(Boundary {
            at: self.written,
            track_id: id,
            offset,
        });
    }

    fn start_track(&mut self, t: TrackRef, start: f64) -> bool {
        match open_track(&t) {
            Ok(mut a) => {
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
                    }
                }
                a.limit_frames = cue_limit_from_position(a.segment_frames, a.rate, start);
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
        let Some(cur) = self.cur.as_mut() else { return };
        let packet = match cur.format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(_)) | Err(SymError::ResetRequired) => {
                return self.advance();
            }
            Err(e) => {
                log::warn!("read error: {e}");
                return self.advance();
            }
        };
        if packet.track_id() != cur.track {
            return;
        }
        let decoded = match cur.decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymError::DecodeError(e)) => {
                log::debug!("decode error (skipped packet): {e}");
                return;
            }
            Err(e) => {
                log::warn!("decoder failed: {e}");
                return self.advance();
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
                self.advance();
            }
            return;
        }
        cur.out_frames += frames as u64;
        at_end = at_end || cur.limit_frames.is_some_and(|l| cur.out_frames >= l);
        let rate = cur.rate;
        let (mut l, mut r) = (Vec::with_capacity(frames), Vec::with_capacity(frames));
        for f in start..start + frames {
            let a = s[f * ch];
            let b = if ch > 1 { s[f * ch + 1] } else { a };
            l.push(a);
            r.push(b);
        }
        self.feed(rate, l, r);
        if at_end {
            self.advance();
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
                Ok(rs) => self.rs = Some((rate, rs)),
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
            if let Ok(o) = out {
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

    fn write(&mut self, l: &[f32], r: &[f32]) {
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
