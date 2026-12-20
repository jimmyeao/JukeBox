//! Whole-track rhythm and structure analysis, so visuals can change with the
//! music's phrasing: on the bar line, at the start of a new section (the
//! drop, the breakdown), rather than at arbitrary times.
//!
//! The file is decoded once (much faster than real time) to a low sample
//! rate and reduced to per-frame features. From those:
//! - tempo: autocorrelation of the onset envelope, weighted towards 120 BPM;
//! - beats: dynamic-programming beat tracking (Ellis, 2007);
//! - downbeats: the beat phase where the bass hits and the harmony changes;
//! - sections: novelty peaks in the bar-by-bar self-similarity matrix
//!   (Foote, 2000), each with a 0..1 energy level.
//!
//! Results are cached in the library database (see `Db::analysis`).

use anyhow::{Result, anyhow};
use rustfft::{Fft, FftPlanner, num_complex::Complex};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::{FormatOptions, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

/// Bump when the algorithm changes, so cached results are redone.
pub const VERSION: u32 = 3;

const TARGET_RATE: u32 = 11025;
const N: usize = 1024;
const HOP: usize = 128;
const BANDS: usize = 12;
/// Log-spaced bands for onset detection: each octave counts equally, so
/// hi-hats (many bins, little weight) can't outvote the kick and bass.
const ONSET_BANDS: usize = 36;
/// Half-width of the novelty kernel, in bars.
const KERNEL: isize = 8;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Section {
    /// Start, in seconds (always on a downbeat).
    pub start: f32,
    /// Loudness relative to the rest of the song, 0 (quietest) to 1.
    pub energy: f32,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Analysis {
    pub version: u32,
    pub bpm: f32,
    /// How clearly periodic the beat is; below ~1.5 the beat grid is a guess.
    pub confidence: f32,
    pub beats: Vec<f32>,
    pub downbeats: Vec<f32>,
    pub sections: Vec<Section>,
}

/// Turns a stream of samples into per-frame features, keeping only those
/// (an hour-long mix needs about 20 MB, not the decoded audio).
pub struct Features {
    factor: usize,
    acc: f32,
    acc_n: usize,
    buf: Vec<f32>,
    window: Vec<f32>,
    fft: Arc<dyn Fft<f32>>,
    scratch: Vec<Complex<f32>>,
    prev: [f32; ONSET_BANDS],
    edges: [usize; BANDS + 1],
    onset_edges: [usize; ONSET_BANDS + 1],
    low_bins: usize,
    sr: f32,
    flux: Vec<f32>,
    low: Vec<f32>,
    bands: Vec<[f32; BANDS]>,
    rms: Vec<f32>,
}

impl Features {
    pub fn new(rate: u32) -> Self {
        let factor = ((rate as f32 / TARGET_RATE as f32).round() as usize).max(1);
        let sr = rate as f32 / factor as f32;
        let window = (0..N)
            .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / N as f32).cos())
            .collect();
        let bin = |hz: f32| ((hz * N as f32 / sr).round() as usize).clamp(1, N / 2);
        let mut edges = [0; BANDS + 1];
        for (i, e) in edges.iter_mut().enumerate() {
            *e = bin(50.0 * (5000.0f32 / 50.0).powf(i as f32 / BANDS as f32));
        }
        for i in 1..=BANDS {
            edges[i] = edges[i].max(edges[i - 1] + 1);
        }
        let mut onset_edges = [0; ONSET_BANDS + 1];
        for (i, e) in onset_edges.iter_mut().enumerate() {
            *e = bin(30.0 * (5000.0f32 / 30.0).powf(i as f32 / ONSET_BANDS as f32));
        }
        for i in 1..=ONSET_BANDS {
            onset_edges[i] = onset_edges[i].max(onset_edges[i - 1] + 1);
        }
        Self {
            factor,
            acc: 0.0,
            acc_n: 0,
            buf: Vec::with_capacity(N + HOP),
            window,
            fft: FftPlanner::new().plan_fft_forward(N),
            scratch: vec![Complex::new(0.0, 0.0); N],
            prev: [0.0; ONSET_BANDS],
            edges,
            onset_edges,
            low_bins: bin(150.0),
            sr,
            flux: vec![],
            low: vec![],
            bands: vec![],
            rms: vec![],
        }
    }

    pub fn push(&mut self, s: f32) {
        // Box-filter decimation: crude, but plenty for rhythm.
        self.acc += s;
        self.acc_n += 1;
        if self.acc_n < self.factor {
            return;
        }
        self.buf.push(self.acc / self.factor as f32);
        self.acc = 0.0;
        self.acc_n = 0;
        if self.buf.len() == N {
            self.frame();
            self.buf.drain(..HOP);
        }
    }

    fn frame(&mut self) {
        for (i, c) in self.scratch.iter_mut().enumerate() {
            *c = Complex::new(self.buf[i] * self.window[i], 0.0);
        }
        self.fft.process(&mut self.scratch);
        let mut mags = [0f32; N / 2];
        for (k, m) in mags.iter_mut().enumerate().skip(1) {
            *m = (1.0 + 200.0 * self.scratch[k].norm() / N as f32).ln();
        }
        let (mut flux, mut low) = (0.0, 0.0);
        let mut ob = [0f32; ONSET_BANDS];
        for (b, v) in ob.iter_mut().enumerate() {
            let (a, z) = (self.onset_edges[b], self.onset_edges[b + 1].min(N / 2));
            *v = mags[a..z.max(a + 1)].iter().sum::<f32>() / (z.max(a + 1) - a) as f32;
            let d = (*v - self.prev[b]).max(0.0);
            flux += d;
            if self.onset_edges[b + 1] <= self.low_bins {
                low += d;
            }
        }
        let mut bands = [0f32; BANDS];
        for (b, v) in bands.iter_mut().enumerate() {
            let (a, z) = (self.edges[b], self.edges[b + 1]);
            *v = mags[a..z].iter().sum::<f32>() / (z - a) as f32;
        }
        let rms = (self.buf.iter().map(|x| x * x).sum::<f32>() / N as f32).sqrt();
        self.prev = ob;
        self.flux.push(flux);
        self.low.push(low);
        self.bands.push(bands);
        self.rms.push(rms);
    }

    fn fps(&self) -> f32 {
        self.sr / HOP as f32
    }

    /// Seconds for frame `f`. Flux peaks once an onset is about three quarters
    /// of the way into the (Hann-windowed) frame, not at its middle.
    fn secs(&self, f: usize) -> f32 {
        (f * HOP + N * 3 / 4) as f32 / self.sr
    }

    pub fn finish(self) -> Analysis {
        let fps = self.fps();
        let n = self.flux.len();
        if n < (fps * 4.0) as usize {
            return Analysis {
                version: VERSION,
                bpm: 0.0,
                confidence: 0.0,
                beats: vec![],
                downbeats: vec![],
                sections: vec![],
            };
        }
        let onset = normalise_onsets(&self.flux, fps);
        let (period, confidence) = tempo(&onset, fps);
        let beats = track_beats(&onset, period);
        let downbeats = pick_downbeats(&beats, &self.low, &self.bands);
        let sections = find_sections(&downbeats, n, &self);
        Analysis {
            version: VERSION,
            bpm: 60.0 * fps / period,
            confidence,
            beats: beats.iter().map(|&b| self.secs(b)).collect(),
            downbeats: downbeats.iter().map(|&b| self.secs(b)).collect(),
            sections,
        }
    }
}

/// Onset strength with the slow trend removed, scaled to unit spread.
fn normalise_onsets(flux: &[f32], fps: f32) -> Vec<f32> {
    let n = flux.len();
    let w = (fps * 0.25) as usize;
    let mut pre = vec![0f64; n + 1];
    for i in 0..n {
        pre[i + 1] = pre[i] + flux[i] as f64;
    }
    let mut o: Vec<f32> = (0..n)
        .map(|i| {
            let (a, z) = (i.saturating_sub(w), (i + w + 1).min(n));
            let mean = (pre[z] - pre[a]) / (z - a) as f64;
            (flux[i] - mean as f32).max(0.0)
        })
        .collect();
    let sd = (o.iter().map(|x| x * x).sum::<f32>() / n as f32)
        .sqrt()
        .max(1e-6);
    o.iter_mut().for_each(|x| *x /= sd);
    o
}

/// Mean product of the signal with itself `lag` frames later.
fn autocorr(o: &[f32], lag: usize) -> f32 {
    if lag == 0 || lag >= o.len() {
        return 0.0;
    }
    (0..o.len() - lag).map(|t| o[t] * o[t + lag]).sum::<f32>() / (o.len() - lag) as f32
}

/// Beat period in frames (fractional) and a confidence score.
///
/// Busy hi-hats make every multiple of a sixteenth note repeat, including
/// three-sixteenth periods (a 4:3 tempo error). So each candidate is scored
/// with its harmonics: a true beat also repeats at half and twice its length.
fn tempo(o: &[f32], fps: f32) -> (f32, f32) {
    let n = o.len();
    let min_lag = (60.0 * fps / 200.0).floor() as usize;
    let max_lag = ((60.0 * fps / 60.0).ceil() as usize).min(n / 4);
    let ac: Vec<f32> = (0..=max_lag * 2).map(|lag| autocorr(o, lag)).collect();
    let half = |l: usize| {
        // ac at l/2, interpolated for odd lags.
        if l.is_multiple_of(2) {
            ac[l / 2]
        } else {
            0.5 * (ac[l / 2] + ac[l / 2 + 1])
        }
    };
    let weight = |lag: f32| {
        let bpm = 60.0 * fps / lag;
        (-0.5 * ((bpm / 120.0).log2() / 1.0).powi(2)).exp()
    };
    let scored: Vec<f32> = (0..=max_lag)
        .map(|l| {
            if l < min_lag {
                return 0.0;
            }
            (ac[l] + 0.5 * (ac[2 * l] + half(l))) * weight(l as f32)
        })
        .collect();
    let best = (min_lag..=max_lag)
        .max_by(|&a, &b| scored[a].total_cmp(&scored[b]))
        .unwrap_or(min_lag.max(1));
    // Parabolic interpolation for a fractional period: long songs drift otherwise.
    let mut period = best as f32;
    if best > min_lag && best < max_lag {
        let (a, b, c) = (scored[best - 1], scored[best], scored[best + 1]);
        let d = a - 2.0 * b + c;
        if d.abs() > 1e-9 {
            period += (0.5 * (a - c) / d).clamp(-0.5, 0.5);
        }
    }
    let mean = ac[min_lag..=max_lag].iter().sum::<f32>() / (max_lag - min_lag + 1) as f32;
    (period.max(1.0), ac[best] / mean.max(1e-6))
}

/// Dynamic-programming beat tracker: the chain of strong onsets whose
/// spacing stays closest to the period.
fn track_beats(o: &[f32], period: f32) -> Vec<usize> {
    let n = o.len();
    // Lightly smooth so a beat a frame early or late still scores.
    let sigma = (period / 32.0).max(0.5);
    let r = (sigma * 3.0).ceil() as isize;
    let k: Vec<f32> = (-r..=r)
        .map(|i| (-0.5 * (i as f32 / sigma).powi(2)).exp())
        .collect();
    let local: Vec<f32> = (0..n as isize)
        .map(|t| {
            (-r..=r)
                .filter_map(|i| o.get((t + i) as usize).map(|v| v * k[(i + r) as usize]))
                .sum()
        })
        .collect();
    const TIGHTNESS: f32 = 100.0;
    let lo = (period / 2.0).round() as usize;
    let hi = (period * 2.0).round() as usize;
    let mut score = vec![0f32; n];
    let mut back = vec![usize::MAX; n];
    for t in 0..n {
        let mut best = f32::MIN;
        let mut from = usize::MAX;
        if t >= lo {
            for (p, &previous) in score
                .iter()
                .enumerate()
                .take(t - lo + 1)
                .skip(t.saturating_sub(hi))
            {
                let d = ((t - p) as f32 / period).ln();
                let v = previous - TIGHTNESS * d * d;
                if v > best {
                    best = v;
                    from = p;
                }
            }
        }
        if from != usize::MAX && best > 0.0 {
            score[t] = local[t] + best;
            back[t] = from;
        } else {
            score[t] = local[t];
        }
    }
    let tail = n.saturating_sub(period.ceil() as usize);
    let mut t = (tail..n)
        .max_by(|&a, &b| score[a].total_cmp(&score[b]))
        .unwrap_or(0);
    let mut beats = vec![t];
    while back[t] != usize::MAX {
        t = back[t];
        beats.push(t);
    }
    beats.reverse();
    beats
}

fn zscore(v: &mut [f32]) {
    let n = v.len().max(1) as f32;
    let m = v.iter().sum::<f32>() / n;
    let sd = (v.iter().map(|x| (x - m).powi(2)).sum::<f32>() / n)
        .sqrt()
        .max(1e-6);
    v.iter_mut().for_each(|x| *x = (*x - m) / sd);
}

fn mean_bands(bands: &[[f32; BANDS]], a: usize, z: usize) -> [f32; BANDS] {
    let mut m = [0f32; BANDS];
    let (a, z) = (a.min(bands.len()), z.min(bands.len()));
    if z <= a {
        return m;
    }
    for f in &bands[a..z] {
        for (x, y) in m.iter_mut().zip(f) {
            *x += y;
        }
    }
    m.iter_mut().for_each(|x| *x /= (z - a) as f32);
    m
}

/// Every 4th beat, starting at the phase where the bass is strongest and
/// the sound changes most (chords and bass lines change on the bar).
fn pick_downbeats(beats: &[usize], low: &[f32], bands: &[[f32; BANDS]]) -> Vec<usize> {
    if beats.len() < 8 {
        return beats.to_vec();
    }
    let mut bass: Vec<f32> = beats
        .iter()
        .map(|&b| {
            let (a, z) = (b.saturating_sub(2), (b + 3).min(low.len()));
            low[a..z].iter().cloned().fold(0.0, f32::max)
        })
        .collect();
    let mut change: Vec<f32> = (0..beats.len())
        .map(|i| {
            if i == 0 || i + 1 >= beats.len() {
                return 0.0;
            }
            let before = mean_bands(bands, beats[i - 1], beats[i]);
            let after = mean_bands(bands, beats[i], beats[i + 1]);
            before
                .iter()
                .zip(&after)
                .map(|(x, y)| (x - y).powi(2))
                .sum::<f32>()
                .sqrt()
        })
        .collect();
    zscore(&mut bass);
    zscore(&mut change);
    let phase = (0..4)
        .max_by(|&a, &b| {
            let s = |k: usize| {
                let v: Vec<f32> = (k..beats.len())
                    .step_by(4)
                    .map(|i| bass[i] + change[i])
                    .collect();
                v.iter().sum::<f32>() / v.len().max(1) as f32
            };
            s(a).total_cmp(&s(b))
        })
        .unwrap_or(0);
    beats[phase..].iter().step_by(4).cloned().collect()
}

/// Section starts: where the bars before stop resembling the bars after.
fn find_sections(downbeats: &[usize], frames: usize, f: &Features) -> Vec<Section> {
    let nb = downbeats.len();
    if nb < 4 {
        return vec![Section {
            start: downbeats.first().map(|&d| f.secs(d)).unwrap_or(0.0),
            energy: 0.5,
        }];
    }
    let bar_len = (downbeats[nb - 1] - downbeats[0]) / (nb - 1).max(1);
    // Bar features: spectrum shape, loudness, busyness.
    let dims = BANDS + 2;
    let mut feats: Vec<Vec<f32>> = downbeats
        .iter()
        .enumerate()
        .map(|(j, &a)| {
            let z = downbeats
                .get(j + 1)
                .cloned()
                .unwrap_or(a + bar_len)
                .min(frames);
            let mut v = mean_bands(&f.bands, a, z).to_vec();
            let span = a.min(frames)..z.max(a.min(frames));
            let len = span.len().max(1) as f32;
            v.push(
                f.rms[span.clone()]
                    .iter()
                    .map(|r| 20.0 * r.max(1e-5).log10())
                    .sum::<f32>()
                    / len,
            );
            v.push(f.flux[span].iter().sum::<f32>() / len);
            v
        })
        .collect();
    for d in 0..dims {
        let mut col: Vec<f32> = feats.iter().map(|v| v[d]).collect();
        zscore(&mut col);
        for (v, c) in feats.iter_mut().zip(col) {
            v[d] = c;
        }
    }
    let sim = |i: usize, j: usize| {
        let d2: f32 = feats[i]
            .iter()
            .zip(&feats[j])
            .map(|(a, b)| (a - b).powi(2))
            .sum();
        (-d2 / dims as f32).exp()
    };
    let sig = KERNEL as f32 / 2.0;
    let novelty: Vec<f32> = (0..nb)
        .map(|i| {
            if i == 0 {
                return 0.0;
            }
            let (mut s, mut wsum) = (0.0, 0.0);
            for a in -KERNEL..KERNEL {
                for b in -KERNEL..KERNEL {
                    let (x, y) = (i as isize + a, i as isize + b);
                    if x < 0 || y < 0 || x >= nb as isize || y >= nb as isize {
                        continue;
                    }
                    let w = (-((a as f32 + 0.5).powi(2) + (b as f32 + 0.5).powi(2))
                        / (2.0 * sig * sig))
                        .exp();
                    let sign = if (a < 0) == (b < 0) { 1.0 } else { -1.0 };
                    s += sign * w * sim(x as usize, y as usize);
                    wsum += w;
                }
            }
            if wsum > 0.0 { s / wsum } else { 0.0 }
        })
        .collect();
    let m = novelty.iter().sum::<f32>() / nb as f32;
    let sd = (novelty.iter().map(|x| (x - m).powi(2)).sum::<f32>() / nb as f32).sqrt();
    let thresh = m + 0.5 * sd;
    // Not in the first or last 4 bars: those are count-ins and fade-outs.
    let mut peaks: Vec<usize> = (4..nb.saturating_sub(4))
        .filter(|&i| {
            novelty[i] > thresh
                && (i.saturating_sub(4)..(i + 5).min(nb)).all(|j| novelty[j] <= novelty[i])
        })
        .collect();
    // At least 4 bars apart: keep the stronger.
    peaks.sort_by(|&a, &b| novelty[b].total_cmp(&novelty[a]));
    let mut kept: Vec<usize> = vec![];
    for p in peaks {
        if kept.iter().all(|&k| k.abs_diff(p) >= 4) {
            kept.push(p);
        }
    }
    // Music is built in 8-bar phrases: find the song's own phrase grid (the
    // offset most boundaries agree on) and move near-misses onto it, when the
    // evidence there is nearly as strong.
    let grid = (0..8)
        .max_by(|&a, &b| {
            let s = |o: usize| {
                kept.iter()
                    .filter(|&&k| k % 8 == o)
                    .map(|&k| novelty[k])
                    .sum::<f32>()
            };
            s(a).total_cmp(&s(b))
        })
        .unwrap_or(0);
    for k in kept.iter_mut() {
        if *k % 8 == grid {
            continue;
        }
        for c in [k.wrapping_sub(1), *k + 1] {
            if c < nb && c % 8 == grid && novelty[c] >= 0.7 * novelty[*k] {
                *k = c;
                break;
            }
        }
    }
    kept.push(0);
    kept.sort();
    kept.dedup();

    // Energy: loudness against the song's own median (so a fade-out doesn't
    // squash the scale), plus a little for busyness.
    let db: Vec<f32> = downbeats
        .iter()
        .enumerate()
        .map(|(j, &a)| {
            let z = downbeats
                .get(j + 1)
                .cloned()
                .unwrap_or(a + bar_len)
                .min(frames);
            let span = a.min(frames)..z.max(a.min(frames));
            let ms =
                f.rms[span.clone()].iter().map(|r| r * r).sum::<f32>() / span.len().max(1) as f32;
            10.0 * ms.max(1e-10).log10()
        })
        .collect();
    let mut sorted = db.clone();
    sorted.sort_by(f32::total_cmp);
    let median = sorted[sorted.len() / 2];
    kept.iter()
        .enumerate()
        .map(|(s, &a)| {
            let z = kept.get(s + 1).cloned().unwrap_or(nb);
            let n = (z - a).max(1) as f32;
            let loud = db[a..z].iter().sum::<f32>() / n;
            let busy = feats[a..z].iter().map(|v| v[BANDS + 1]).sum::<f32>() / n;
            Section {
                start: f.secs(downbeats[a]),
                energy: (0.5 + (loud - median) / 8.0 + 0.12 * busy).clamp(0.0, 1.0),
            }
        })
        .collect()
}

/// Decodes and analyses a whole file. Takes well under a second for a song.
pub fn analyse_file(path: &Path) -> Result<Analysis> {
    let mut feats: Option<Features> = None;
    for_each_block(path, |rate, ch, samples| {
        let f = feats.get_or_insert_with(|| Features::new(rate));
        for frame in samples.chunks(ch) {
            f.push(frame.iter().sum::<f32>() / ch as f32);
        }
    })?;
    Ok(feats.unwrap_or_else(|| Features::new(44_100)).finish())
}

/// Decode a song (a file, a Plex stream or a cue-sheet track) from start to
/// end as playback does, gaplessly, handing each block of interleaved samples
/// to `f` with its sample rate and channel count.
pub(crate) fn for_each_block(path: &Path, mut f: impl FnMut(u32, usize, &[f32])) -> Result<()> {
    let raw = path.to_string_lossy().to_string();
    let (source, segment) = crate::cue::split_virtual(&raw);
    let source_path = Path::new(source);
    let mss = MediaSourceStream::new(crate::stream::open(source_path)?, Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = source_path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe().format(
        &hint,
        mss,
        // Gapless, as playback decodes: else an MP3's encoder delay (~25 ms)
        // puts every beat that much late against what's heard.
        &FormatOptions {
            enable_gapless: true,
            ..Default::default()
        },
        &MetadataOptions::default(),
    )?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| anyhow!("no audio track"))?;
    let id = track.id;
    let rate = track
        .codec_params
        .sample_rate
        .ok_or_else(|| anyhow!("unknown sample rate"))?;
    let mut decoder =
        symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default())?;
    let mut skip_frames = 0u64;
    let mut out_frames = 0u64;
    let limit_frames = segment.map(|(start, end)| (end - start) * u64::from(rate) / 1000);
    if let Some((start, _)) = segment.filter(|(start, _)| *start > 0)
        && let Ok(seeked) = format.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time: Time::from(start as f64 / 1000.0),
                track_id: Some(id),
            },
        )
    {
        decoder.reset();
        skip_frames = seeked.required_ts.saturating_sub(seeked.actual_ts);
    }
    'outer: loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(_)) => break,
            Err(SymError::ResetRequired) => break,
            Err(e) => return Err(e.into()),
        };
        if packet.track_id() != id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymError::DecodeError(_)) => continue,
            Err(e) => return Err(e.into()),
        };
        let spec = *decoded.spec();
        let ch = spec.channels.count().max(1);
        let mut sb = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        sb.copy_interleaved_ref(decoded);
        let total = sb.samples().len() / ch;
        let mut first = 0usize;
        if skip_frames > 0 {
            let n = (skip_frames as usize).min(total);
            first = n;
            skip_frames -= n as u64;
        }
        let mut count = total.saturating_sub(first);
        if let Some(limit) = limit_frames {
            count = count.min(limit.saturating_sub(out_frames) as usize);
        }
        if count > 0 {
            f(rate, ch, &sb.samples()[first * ch..(first + count) * ch]);
        }
        out_frames += count as u64;
        if limit_frames.is_some_and(|limit| out_frames >= limit) {
            break 'outer;
        }
    }
    Ok(())
}

/// Beat This! (Foscarin, Schlüter & Widmer, ISMIR 2024; MIT): a transformer
/// that marks beats and downbeats far more precisely than onset autocorrelation.
/// Too slow for a whole library (seconds a song), so the mixer runs it only on
/// the stretches of two songs that will overlap, as a second opinion on the
/// beat. Its two ONNX models live in a `models` folder beside the app.
pub mod beat_ai {
    use beat_this::{BeatThis, RtenRuntime};
    use std::path::PathBuf;
    use std::sync::{Mutex, OnceLock};

    type Tracker = BeatThis<<RtenRuntime as beat_this::Runtime>::Model>;

    fn models() -> Option<PathBuf> {
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(d) = std::env::var_os("JB_MODELS") {
            dirs.push(d.into());
        }
        if let Some(exe) = std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|p| p.to_path_buf()))
        {
            dirs.push(exe.join("models")); // Windows: installed beside the app
            dirs.push(exe.join("../Resources/models")); // macOS: JukeBox.app/Contents/Resources
        }
        if let Some(d) = option_env!("CARGO_MANIFEST_DIR") {
            dirs.push(PathBuf::from(d).join("models")); // dev builds
        }
        dirs.into_iter().find(|d| {
            d.join("beat_this.onnx").is_file() && d.join("mel_spectrogram.onnx").is_file()
        })
    }

    fn tracker() -> &'static Option<Mutex<Tracker>> {
        static T: OnceLock<Option<Mutex<Tracker>>> = OnceLock::new();
        T.get_or_init(|| {
            let dir = models()?;
            match BeatThis::new(
                &RtenRuntime,
                &dir.join("mel_spectrogram.onnx"),
                &dir.join("beat_this.onnx"),
            ) {
                Ok(t) => Some(Mutex::new(t)),
                Err(e) => {
                    log::warn!("beat tracker unavailable: {e:#}");
                    None
                }
            }
        })
    }

    /// The models are there (and JB_NO_AI, for tests, isn't set).
    pub fn available() -> bool {
        std::env::var_os("JB_NO_AI").is_none() && tracker().is_some()
    }

    /// Two threads, so a mix being planned never starves playback or visuals.
    fn pool() -> Option<&'static rayon::ThreadPool> {
        static P: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
        P.get_or_init(|| {
            rayon::ThreadPoolBuilder::new()
                .num_threads(2)
                .thread_name(|i| format!("beat-ai-{i}"))
                .build()
                .ok()
        })
        .as_ref()
    }

    /// Beats and downbeats (song seconds) in `secs` of a song from `start`.
    pub fn track_clip(
        path: &std::path::Path,
        start: f64,
        secs: f64,
    ) -> Option<(Vec<f32>, Vec<f32>)> {
        if !available() {
            return None;
        }
        let start = start.max(0.0);
        let (rate, mono) = crate::engine::decode_clip(path, start, secs)?;
        let (b, d) = pool()?.install(|| track(&mono, rate))?;
        let shift = |v: Vec<f32>| v.into_iter().map(|t| t + start as f32).collect();
        Some((shift(b), shift(d)))
    }

    /// Beats and downbeats (seconds) in mono audio, each placed between the
    /// model's 20 ms frames by fitting a parabola through its scores.
    pub fn track(mono: &[f32], rate: u32) -> Option<(Vec<f32>, Vec<f32>)> {
        let t = tracker().as_ref()?;
        let a = t
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .analyze_audio(mono, rate)
            .ok()?;
        let fine = |times: &[f32], logits: &[f32]| -> Vec<f32> {
            times
                .iter()
                .map(|&s| {
                    let i = (s * FPS).round() as usize;
                    if i == 0 || i + 1 >= logits.len() {
                        return s;
                    }
                    let (l, c, r) = (logits[i - 1], logits[i], logits[i + 1]);
                    let den = l - 2.0 * c + r;
                    let d = if den < 0.0 {
                        (0.5 * (l - r) / den).clamp(-0.5, 0.5)
                    } else {
                        0.0
                    };
                    (i as f32 + d) / FPS
                })
                .collect()
        };
        let beats = fine(&a.beats, &a.beat_logits);
        // Downbeats sit on beats: take the refined beat nearest each one.
        let downbeats = a
            .downbeats
            .iter()
            .filter_map(|&d| {
                let k = a.beats.iter().position(|&b| (b - d).abs() < 0.001)?;
                Some(beats[k])
            })
            .collect();
        Some((beats, downbeats))
    }

    /// The model's frame rate.
    const FPS: f32 = 50.0;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 128 BPM: a kick on every beat (louder on the one), a chord that
    /// changes every bar, and from bar 32 hi-hats and a brighter, louder lead.
    fn synth(bpm: f32, bars: usize, change: usize) -> Vec<f32> {
        let sr = 44100.0;
        let beat = 60.0 / bpm;
        let total = (bars as f32 * 4.0 * beat * sr) as usize;
        let mut seed: u32 = 1;
        let mut noise = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 9) as f32 / (1u32 << 23) as f32 * 2.0 - 1.0
        };
        let tau = 2.0 * std::f32::consts::PI;
        (0..total)
            .map(|n| {
                let t = n as f32 / sr;
                let b = (t / beat).floor();
                let ph = t - b * beat;
                let i = b as usize;
                let bar = i / 4;
                let kick = (-ph * 30.0).exp()
                    * (tau * 55.0 * ph).sin()
                    * if i.is_multiple_of(4) { 1.0 } else { 0.6 };
                let f = [220.0, 293.7, 246.9, 329.6][bar % 4];
                let mut x = 0.6 * kick + 0.12 * (tau * f * t).sin();
                if bar >= change {
                    let off = (t / beat + 0.5).fract() * beat;
                    x += 0.25 * noise() * (-off * 60.0).exp();
                    x += 0.15 * (tau * 2.0 * f * t).sin() + 0.1 * (tau * 3.0 * f * t).sin();
                }
                x
            })
            .collect()
    }

    #[test]
    fn finds_tempo_beats_bars_and_the_drop() {
        let (bpm, bars, change) = (128.0, 48, 32);
        let mut f = Features::new(44100);
        synth(bpm, bars, change).into_iter().for_each(|s| f.push(s));
        let a = f.finish();
        let beat = 60.0 / bpm;
        let bar = beat * 4.0;
        assert!((a.bpm - bpm).abs() < 1.0, "bpm {}", a.bpm);

        let off = |t: f32, grid: f32| {
            let r = t / grid - (t / grid).round();
            (r * grid).abs()
        };
        let mut errs: Vec<f32> = a.beats.iter().map(|&t| off(t, beat)).collect();
        errs.sort_by(f32::total_cmp);
        assert!(
            errs[errs.len() / 2] < 0.03,
            "median beat error {}",
            errs[errs.len() / 2]
        );
        assert!(
            a.beats.len() >= bars * 4 - 8,
            "only {} beats",
            a.beats.len()
        );

        let on_bar = a.downbeats.iter().filter(|&&t| off(t, bar) < 0.05).count();
        let bad: Vec<(f32, f32)> = a
            .downbeats
            .iter()
            .map(|&t| (t, t / bar))
            .filter(|&(t, _)| off(t, bar) >= 0.05)
            .collect();
        assert!(
            on_bar * 10 >= a.downbeats.len() * 8,
            "{} of {} on the bar; off: {:?}",
            on_bar,
            a.downbeats.len(),
            bad
        );

        let drop = change as f32 * bar;
        assert!(
            a.sections
                .iter()
                .any(|s| (s.start - drop).abs() < bar * 1.01),
            "sections {:?}",
            a.sections
        );
        let after = a
            .sections
            .iter()
            .rev()
            .find(|s| s.start <= drop + bar)
            .unwrap();
        assert!(
            after.energy > 0.7,
            "the drop should be the loud part: {:?}",
            a.sections
        );
    }

    /// Prints the analysis of real files: JB_ANALYSE="a.mp3|b.flac" cargo test --release analyses_files -- --ignored --nocapture
    #[test]
    #[ignore = "set JB_ANALYSE to one or more paths separated by |"]
    fn analyses_files() {
        for p in std::env::var("JB_ANALYSE")
            .unwrap_or_default()
            .split('|')
            .filter(|p| !p.is_empty())
        {
            let t0 = std::time::Instant::now();
            let a = analyse_file(Path::new(p)).unwrap();
            println!(
                "\n{p}\n  {:.1} BPM (confidence {:.1}), {} beats, {} bars, in {:?}",
                a.bpm,
                a.confidence,
                a.beats.len(),
                a.downbeats.len(),
                t0.elapsed()
            );
            for s in &a.sections {
                let bar = a
                    .downbeats
                    .iter()
                    .position(|&d| (d - s.start).abs() < 0.01)
                    .unwrap_or(0);
                println!(
                    "  {:>2}:{:05.2}  bar {:>3}  energy {:.2}",
                    (s.start / 60.0) as u32,
                    s.start % 60.0,
                    bar,
                    s.energy
                );
            }
        }
    }
}
