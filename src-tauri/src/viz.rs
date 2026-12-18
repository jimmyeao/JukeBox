//! Audio analysis for the visualiser. Reads the engine's tap (exactly what's
//! being heard), runs an FFT about 60 times a second and sends the levels to
//! the UI as `viz://frame`. Runs only while the visualiser is showing.

use rustfft::{FftPlanner, num_complex::Complex};
use serde::Serialize;
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

const N: usize = 2048;
pub const BANDS: usize = 32;
const FRAME: Duration = Duration::from_millis(16);

#[derive(Serialize, Clone, Default)]
pub struct Frame {
    /// 0..1, each scaled to its own recent loudness.
    pub bass: f32,
    pub mid: f32,
    pub high: f32,
    /// Overall loudness, 0..1.
    pub energy: f32,
    /// 1 on a kick drum, decaying to 0.
    pub kick: f32,
    pub beat: f32,
    pub bar: f32,
    pub bpm: f32,
    /// Log-spaced spectrum, 40 Hz to 16 kHz, 0..1.
    pub bands: Vec<f32>,
}

/// Follows a level and scales it to its recent peak.
struct Norm {
    peak: f32,
    smooth: f32,
}
impl Norm {
    fn new() -> Self {
        Self {
            peak: 1e-4,
            smooth: 0.0,
        }
    }
    /// `attack`/`release`: how fast the output rises and falls (0..1 per frame).
    fn step(&mut self, x: f32, attack: f32, release: f32) -> f32 {
        // Peak falls slowly (about 4 s to halve), so loud passages read as loud.
        self.peak = (self.peak * 0.997).max(x).max(1e-4);
        let v = (x / self.peak).clamp(0.0, 1.0);
        let k = if v > self.smooth { attack } else { release };
        self.smooth += (v - self.smooth) * k;
        self.smooth
    }
}

struct BeatTracker {
    onsets: VecDeque<(f64, f32)>,
    period: f64,
    zero: f64,
    confidence: f32,
}

impl BeatTracker {
    fn new() -> Self {
        Self {
            onsets: VecDeque::new(),
            period: 0.5,
            zero: 0.0,
            confidence: 0.0,
        }
    }

    fn onset(&mut self, t: f64, strength: f32) {
        self.onsets.push_back((t, strength));
        while self.onsets.front().is_some_and(|&(at, _)| at < t - 8.0) {
            self.onsets.pop_front();
        }
        self.update();
    }

    fn add(hist: &mut [f32], lag: f64, weight: f32) {
        const MIN: f64 = 0.32;
        const BIN: f64 = 0.01;
        if !(MIN..=0.86).contains(&lag) {
            return;
        }
        let i = ((lag - MIN) / BIN).round() as usize;
        if i >= hist.len() {
            return;
        }
        hist[i] += weight;
        if i > 0 {
            hist[i - 1] += weight * 0.35;
        }
        if i + 1 < hist.len() {
            hist[i + 1] += weight * 0.35;
        }
    }

    fn update(&mut self) {
        if self.onsets.len() < 6 {
            return;
        }
        const MIN: f64 = 0.32;
        const BIN: f64 = 0.01;
        let mut hist = vec![0.0f32; ((0.86 - MIN) / BIN).round() as usize + 1];
        let xs: Vec<_> = self.onsets.iter().copied().collect();
        for (i, &(ta, sa)) in xs.iter().enumerate() {
            for &(tb, sb) in &xs[i + 1..] {
                let dt = tb - ta;
                let w = (sa * sb).sqrt().clamp(0.05, 2.0);
                for (div, mul) in [(1.0, 1.0), (2.0, 0.7), (4.0, 0.45)] {
                    Self::add(&mut hist, dt / div, w * mul);
                }
                Self::add(&mut hist, dt * 2.0, w * 0.35);
            }
        }
        let total: f32 = hist.iter().sum();
        let Some((peak, &peak_w)) = hist
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.total_cmp(b))
        else {
            return;
        };
        if total <= 0.0 || peak_w / total < 0.11 {
            return;
        }
        let lo = peak.saturating_sub(1);
        let hi = (peak + 1).min(hist.len() - 1);
        let mut weighted = 0.0f64;
        let mut weights = 0.0f32;
        for (i, w) in hist.iter().enumerate().take(hi + 1).skip(lo) {
            weighted += (MIN + i as f64 * BIN) * f64::from(*w);
            weights += w;
        }
        if weights <= 0.0 {
            return;
        }
        let period = weighted / f64::from(weights);
        let tau = std::f64::consts::TAU;
        let (mut sin, mut cos, mut wsum) = (0.0f64, 0.0f64, 0.0f64);
        for &(t, strength) in &xs {
            let a = tau * t / period;
            let w = f64::from(strength);
            sin += w * a.sin();
            cos += w * a.cos();
            wsum += w;
        }
        let coherence = ((sin * sin + cos * cos).sqrt() / wsum) as f32;
        if coherence < 0.24 {
            return;
        }
        let share = peak_w / total;
        let confidence = coherence * (0.5 + share);
        let reference = (sin.atan2(cos) / tau * period).rem_euclid(period);
        if self.confidence == 0.0 {
            self.period = period;
            self.zero = reference;
            self.confidence = confidence;
            return;
        }
        let alpha = 0.22;
        self.period += (period - self.period) * 0.16;
        let current = self.zero.rem_euclid(period);
        let diff = (reference - current).rem_euclid(period);
        let signed = if diff > period / 2.0 {
            diff - period
        } else {
            diff
        };
        self.zero += signed * alpha;
        self.confidence += (confidence - self.confidence) * alpha as f32;
    }

    fn frame(&mut self, t: f64) -> (f32, f32, f32) {
        while self.onsets.front().is_some_and(|&(at, _)| at < t - 8.0) {
            self.onsets.pop_front();
        }
        if self.onsets.len() < 3 {
            self.confidence = 0.0;
        }
        if self.confidence < 0.22 || self.onsets.len() < 6 {
            return (0.0, 0.0, 0.0);
        }
        let beats = (t - self.zero) / self.period;
        (
            beats.rem_euclid(1.0) as f32,
            (beats / 4.0).rem_euclid(1.0) as f32,
            (60.0 / self.period) as f32,
        )
    }
}

pub struct Analyser {
    rate: f32,
    hist: Vec<f32>,
    window: Vec<f32>,
    fft: std::sync::Arc<dyn rustfft::Fft<f32>>,
    buf: Vec<Complex<f32>>,
    bass: Norm,
    mid: Norm,
    high: Norm,
    energy: Norm,
    bands: Vec<Norm>,
    band_edges: Vec<(usize, usize)>,
    bass_prev: Option<f32>,
    flux_hist: VecDeque<f32>,
    beats: BeatTracker,
    quiet: u32,
    started: Instant,
    kick: f32,
    since_kick: u32,
}

impl Analyser {
    pub fn new(rate: u32) -> Self {
        let rate = rate as f32;
        let window = (0..N)
            .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (N - 1) as f32).cos())
            .collect();
        let bin = |hz: f32| ((hz / rate * N as f32) as usize).clamp(1, N / 2 - 1);
        let (lo, hi) = (40f32, 16000f32);
        let band_edges = (0..BANDS)
            .map(|b| {
                let f0 = lo * (hi / lo).powf(b as f32 / BANDS as f32);
                let f1 = lo * (hi / lo).powf((b + 1) as f32 / BANDS as f32);
                let (a, z) = (bin(f0), bin(f1));
                (a, z.max(a + 1))
            })
            .collect();
        Self {
            rate,
            hist: vec![0.0; N],
            window,
            fft: FftPlanner::new().plan_fft_forward(N),
            buf: vec![Complex::default(); N],
            bass: Norm::new(),
            mid: Norm::new(),
            high: Norm::new(),
            energy: Norm::new(),
            bands: (0..BANDS).map(|_| Norm::new()).collect(),
            band_edges,
            bass_prev: None,
            flux_hist: VecDeque::new(),
            beats: BeatTracker::new(),
            quiet: 0,
            started: Instant::now(),
            kick: 0.0,
            since_kick: 100,
        }
    }

    /// Add newly heard samples (mono).
    pub fn push(&mut self, s: &[f32]) {
        if s.len() >= N {
            self.hist.copy_from_slice(&s[s.len() - N..]);
        } else {
            self.hist.rotate_left(s.len());
            let start = N - s.len();
            self.hist[start..].copy_from_slice(s);
        }
    }

    /// Fade everything out (nothing playing).
    pub fn silence(&mut self) {
        self.hist.iter_mut().for_each(|x| *x = 0.0);
    }

    pub fn frame(&mut self) -> Frame {
        for (i, c) in self.buf.iter_mut().enumerate() {
            *c = Complex::new(self.hist[i] * self.window[i], 0.0);
        }
        self.fft.process(&mut self.buf);
        let mag: Vec<f32> = self.buf[..N / 2]
            .iter()
            .map(|c| c.norm() / N as f32)
            .collect();
        let hz = |f: f32| ((f / self.rate * N as f32) as usize).clamp(1, N / 2 - 1);
        let sum = |a: f32, b: f32| -> f32 {
            let (i, j) = (hz(a), hz(b));
            mag[i..j.max(i + 1)]
                .iter()
                .map(|m| m * m)
                .sum::<f32>()
                .sqrt()
        };
        let (b_raw, m_raw, h_raw) = (sum(30.0, 150.0), sum(150.0, 2000.0), sum(2000.0, 12000.0));
        let e_raw = (b_raw * b_raw + m_raw * m_raw + h_raw * h_raw).sqrt();

        if e_raw < 1e-5 {
            self.quiet += 1;
            if self.quiet == 45 {
                self.beats = BeatTracker::new();
            }
        } else {
            self.quiet = 0;
        }

        // Kick: a positive bass transient well above recent noise, at most ~4 per second.
        let now = self.started.elapsed().as_secs_f64();
        let jump = self.bass_prev.map(|p| (b_raw - p).max(0.0)).unwrap_or(0.0);
        self.bass_prev = Some(b_raw);
        self.flux_hist.push_back(jump);
        if self.flux_hist.len() > 64 {
            self.flux_hist.pop_front();
        }
        let mut recent: Vec<f32> = self.flux_hist.iter().copied().collect();
        recent.sort_by(f32::total_cmp);
        let noise = recent.get(recent.len() / 2).copied().unwrap_or(0.0);
        self.since_kick += 1;
        let floor = noise * 3.0 + (self.bass.peak * 0.002).max(2e-5);
        let kicked = jump > floor && self.since_kick > 14;
        if kicked {
            self.kick = 1.0;
            self.since_kick = 0;
            let strength = (jump / (noise + (self.bass.peak * 0.002).max(2e-5))).clamp(0.2, 4.0);
            self.beats.onset(now, strength);
        } else {
            self.kick *= 0.86;
        }
        let (beat, bar, bpm) = self.beats.frame(now);

        let bands = self
            .band_edges
            .iter()
            .zip(self.bands.iter_mut())
            .map(|(&(a, z), n)| {
                let v = mag[a..z].iter().copied().fold(0.0f32, f32::max);
                n.step(v, 0.6, 0.12)
            })
            .collect();
        Frame {
            bass: self.bass.step(b_raw, 0.7, 0.15),
            mid: self.mid.step(m_raw, 0.5, 0.1),
            high: self.high.step(h_raw, 0.6, 0.15),
            energy: self.energy.step(e_raw, 0.3, 0.05),
            kick: self.kick,
            beat,
            bar,
            bpm,
            bands,
        }
    }
}

/// Analyse the tap and emit frames while samples arrive; stop emitting once
/// the levels have faded after audio stops.
/// `stop`: return when set (the system-audio feed); the engine's runs for good.
pub fn run(
    app: AppHandle,
    mut tap: rtrb::Consumer<f32>,
    rate: u32,
    stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) {
    let mut a = Analyser::new(rate);
    let mut scratch = Vec::with_capacity(8192);
    let mut quiet_frames = 0u32;
    loop {
        if stop
            .as_ref()
            .is_some_and(|s| s.load(std::sync::atomic::Ordering::Relaxed))
        {
            return;
        }
        let t0 = Instant::now();
        let n = tap.slots();
        if n > 0 {
            if let Ok(chunk) = tap.read_chunk(n) {
                scratch.clear();
                let (x, y) = chunk.as_slices();
                scratch.extend_from_slice(x);
                scratch.extend_from_slice(y);
                chunk.commit_all();
                a.push(&scratch);
                quiet_frames = 0;
            }
        } else {
            quiet_frames = quiet_frames.saturating_add(1);
            if quiet_frames == 6 {
                a.silence(); // paused or visualiser off: let the levels fall
            }
        }
        // About two seconds of fading after the audio stops, then go idle.
        if quiet_frames < 120 {
            let _ = app.emit("viz://frame", a.frame());
        }
        std::thread::sleep(FRAME.saturating_sub(t0.elapsed()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, hz: f32, secs: f32, amp: f32) -> Vec<f32> {
        (0..(rate as f32 * secs) as usize)
            .map(|i| amp * (2.0 * std::f32::consts::PI * hz * i as f32 / rate as f32).sin())
            .collect()
    }

    #[test]
    fn bass_tone_reads_as_bass() {
        let mut a = Analyser::new(48000);
        let mut f = Frame::default();
        for chunk in tone(48000, 60.0, 1.0, 0.5).chunks(800) {
            a.push(chunk);
            f = a.frame();
        }
        assert!(f.bass > 0.8, "bass {}", f.bass);
        // The loudest of the 32 bands is one of the low ones.
        let top = f
            .bands
            .iter()
            .enumerate()
            .max_by(|x, y| x.1.total_cmp(y.1))
            .unwrap()
            .0;
        assert!(top < 6, "loudest band {top}");
    }

    #[test]
    fn beat_tracker_locks_to_a_regular_pulse() {
        let mut b = BeatTracker::new();
        for n in 0..=16 {
            b.onset(n as f64 * 0.5, 1.0);
        }
        let (beat, _, bpm) = b.frame(8.1);
        assert!((118.0..=122.0).contains(&bpm), "bpm {bpm}");
        assert!((beat - 0.2).abs() < 0.08, "beat {beat}");
    }

    #[test]
    fn beat_tracker_tolerates_jitter_and_syncopation() {
        let mut b = BeatTracker::new();
        let p = 60.0 / 128.0;
        let jitter = [0.0, 0.008, -0.006, 0.01, -0.004];
        for n in 0..=20 {
            let t = n as f64 * p + jitter[n % jitter.len()];
            b.onset(t, 1.0);
            if n % 4 == 2 {
                b.onset(t + p * 0.5, 0.3);
            }
        }
        let t = 20.0 * p + 0.1;
        let (beat, _, bpm) = b.frame(t);
        assert!((124.0..=132.0).contains(&bpm), "bpm {bpm}");
        assert!((f64::from(beat) - 0.1 / p).abs() < 0.15, "beat {beat}");
    }

    #[test]
    fn kick_fires_on_a_bass_hit() {
        let mut a = Analyser::new(48000);
        // Quiet bass, then a hit.
        for chunk in tone(48000, 55.0, 0.6, 0.02).chunks(800) {
            a.push(chunk);
            a.frame();
        }
        let mut peak = 0.0f32;
        for chunk in tone(48000, 55.0, 0.2, 0.8).chunks(800) {
            a.push(chunk);
            peak = peak.max(a.frame().kick);
        }
        assert!(peak > 0.9, "kick {peak}");
    }
}
