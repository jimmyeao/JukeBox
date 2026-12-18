//! DJ-style transitions between library songs.
//!
//! The planner reads both songs' beat grids (analysis.rs) and picks where the
//! outgoing song starts to mix out (a downbeat, ideally where its outro
//! starts), where the incoming song comes in (its first downbeat) and how fast
//! it must play for the beats to line up (like a vinyl pitch fader; it glides
//! back to normal speed after the mix). Without a usable beat grid on both
//! sides, it plans a short filter fade instead.
//!
//! The engine decodes both songs during the overlap and hands frame pairs to
//! [`Mixer`], which applies the gain curves, the bass swap and (in the Filter
//! style) a resonant high-pass sweep on the outgoing song. The bass swap uses
//! a crossover that sums back to the input exactly, so when the incoming song's
//! bass is fully back the mixer's output is its untouched signal, and the
//! hand-over at the end of the mix is seamless.

use crate::analysis::Analysis;
use rubato::{Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MixStyle {
    /// Incoming fades in with its bass cut, the basses swap on the beat, outgoing fades.
    Blend,
    /// Outgoing is thinned out by a rising high-pass sweep while incoming comes in.
    Filter,
}

impl MixStyle {
    pub fn parse(s: &str) -> Self {
        if s == "filter" { Self::Filter } else { Self::Blend }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Blend => "blend",
            Self::Filter => "filter",
        }
    }
}

/// How to get from one song into the next.
#[derive(Clone, Debug)]
pub struct MixPlan {
    pub from: i64,
    pub to: i64,
    /// Seconds into the outgoing song where the overlap starts.
    pub out_at: f64,
    /// Length of the overlap, in seconds of output.
    pub len: f64,
    /// Where the incoming song starts.
    pub in_at: f64,
    /// Incoming playback speed during the overlap (1 = natural).
    pub speed: f64,
    pub style: MixStyle,
    /// One beat, in seconds of output: how long the bass swap takes.
    pub beat: f64,
    /// Beat grids to stay locked to during the overlap (beat-matched mixes).
    pub lock: Option<BeatLock>,
}

/// Keeps the incoming song on the outgoing song's beat: the engine compares
/// where each song is in its own beat grid and nudges the incoming speed, as
/// a DJ rides the pitch fader. Without it, a tempo estimate that's off by a
/// fraction of a percent drifts audibly over eight bars.
#[derive(Clone, Debug)]
pub struct BeatLock {
    pub out_beats: Vec<f64>,
    pub in_beats: Vec<f64>,
    /// Where the two grids line up: the mix-out and mix-in downbeats.
    pub out_anchor: f64,
    pub in_anchor: f64,
    /// Outgoing beats per incoming beat (2 when the incoming song is counted in half time).
    pub in_scale: f64,
    /// One outgoing beat, in seconds.
    pub period: f64,
}

impl BeatLock {
    /// How far the incoming song is behind the beat, in seconds (negative: ahead).
    pub fn error(&self, out_pos: f64, in_pos: f64) -> f64 {
        let o = phase(&self.out_beats, out_pos) - phase(&self.out_beats, self.out_anchor);
        let i = phase(&self.in_beats, in_pos) - phase(&self.in_beats, self.in_anchor);
        (o - i * self.in_scale) * self.period
    }
}

/// Position as a fractional beat number in a grid (extrapolated past its ends).
fn phase(beats: &[f64], t: f64) -> f64 {
    let n = beats.len();
    if n < 2 {
        return 0.0;
    }
    let k = beats.partition_point(|&b| b <= t).clamp(1, n - 1);
    let (a, b) = (beats[k - 1], beats[k]);
    (k - 1) as f64 + (t - a) / (b - a).max(1e-6)
}

/// The beat period around [from, to], by a straight-line fit through the beats
/// there (steadier than the song-wide tempo estimate).
fn local_period(beats: &[f32], from: f64, to: f64) -> Option<f64> {
    let xs: Vec<f64> = beats.iter().map(|&b| b as f64).filter(|&b| b >= from && b <= to).collect();
    if xs.len() < 8 {
        return None;
    }
    let n = xs.len() as f64;
    let mi = (n - 1.0) / 2.0;
    let mt = xs.iter().sum::<f64>() / n;
    let (mut num, mut den) = (0.0, 0.0);
    for (i, t) in xs.iter().enumerate() {
        let di = i as f64 - mi;
        num += di * (t - mt);
        den += di * di;
    }
    Some(num / den).filter(|p| *p > 0.2 && *p < 2.0)
}

// ---------- planning ----------

/// Below this, analysis.rs says the beat grid is a guess.
const MIN_CONFIDENCE: f32 = 1.5;
/// Furthest we'll pitch a song to match tempos.
const MAX_SPEED_CHANGE: f64 = 0.08;

fn first_downbeat(a: &Analysis) -> Option<f64> {
    a.downbeats.first().map(|&d| d as f64).filter(|&d| d < 30.0)
}

/// Where the music stops (the last beat, plus one), ignoring a silent tail.
fn music_end(a: Option<&Analysis>, dur: f64) -> f64 {
    let end = a
        .filter(|a| a.bpm > 0.0)
        .and_then(|a| a.beats.last().map(|&b| b as f64 + 60.0 / a.bpm as f64));
    match end {
        Some(e) if e > dur * 0.7 => e.min(dur),
        _ => dur - 0.5,
    }
}

/// (speed, outgoing beats per incoming beat) that line the beats up, if the
/// tempos are close enough, counting double and half time.
fn tempo_match(out: &Analysis, inn: &Analysis) -> Option<(f64, f64)> {
    if out.confidence < MIN_CONFIDENCE || inn.confidence < MIN_CONFIDENCE || out.bpm <= 0.0 || inn.bpm <= 0.0 {
        return None;
    }
    let r = out.bpm as f64 / inn.bpm as f64;
    [(r, 1.0), (r * 2.0, 0.5), (r / 2.0, 2.0)]
        .into_iter()
        .min_by(|a, b| (a.0 - 1.0).abs().total_cmp(&(b.0 - 1.0).abs()))
        .filter(|(s, _)| (s - 1.0).abs() <= MAX_SPEED_CHANGE)
}

/// How far apart two songs' tempos are (0 = the same), counting double and
/// half time; None when either beat is unclear. For Auto-DJ's picks.
pub fn tempo_gap(a: &Analysis, b: &Analysis) -> Option<f64> {
    if a.confidence < MIN_CONFIDENCE || b.confidence < MIN_CONFIDENCE || a.bpm <= 0.0 || b.bpm <= 0.0 {
        return None;
    }
    let r = a.bpm as f64 / b.bpm as f64;
    [r, r * 2.0, r / 2.0].into_iter().map(|s| (s - 1.0).abs()).min_by(f64::total_cmp)
}

/// Plan the transition from `from` into `to`. None: too short to mix, play gaplessly.
pub fn plan(
    (from, out, dur_out): (i64, Option<&Analysis>, f64),
    (to, inn, dur_in): (i64, Option<&Analysis>, f64),
    style: MixStyle,
) -> Option<MixPlan> {
    if dur_out < 30.0 || dur_in < 30.0 {
        return None;
    }
    let end = music_end(out, dur_out);
    let in_at = inn.and_then(first_downbeat).unwrap_or(0.0);

    if let (Some(o), Some(i)) = (out, inn) {
        if let Some((rough, in_scale)) = tempo_match(o, i) {
            let beat = 60.0 / o.bpm as f64;
            let mut bars = 8.0;
            while bars > 2.0 && (bars * 4.0 * beat > 32.0 || bars * 4.0 * beat > dur_out * 0.3 || bars * 4.0 * beat > dur_in * 0.4) {
                bars /= 2.0;
            }
            let len = bars * 4.0 * beat;
            let fits = |d: f64| d + len <= end + beat * 0.25 && d >= dur_out * 0.4;
            // Best: a section start (where the outro begins); else the last bar that fits.
            let section = o.sections.iter().rev().map(|s| s.start as f64).find(|&d| fits(d));
            let bar = o.downbeats.iter().rev().map(|&d| d as f64).find(|&d| fits(d));
            if let Some(out_at) = section.or(bar) {
                // Refine the speed from the beats right where the songs overlap.
                let p_out = local_period(&o.beats, out_at - beat, out_at + len + beat).unwrap_or(beat);
                let in_len = len * rough / in_scale.max(1.0);
                let p_in = local_period(&i.beats, in_at - 1.0, in_at + in_len + 2.0);
                let speed = p_in
                    .map(|p| p * in_scale / p_out)
                    .filter(|s| (s - 1.0).abs() <= MAX_SPEED_CHANGE + 0.01)
                    .unwrap_or(rough);
                let lock = BeatLock {
                    out_beats: o.beats.iter().map(|&b| b as f64).collect(),
                    in_beats: i.beats.iter().map(|&b| b as f64).collect(),
                    out_anchor: out_at,
                    in_anchor: in_at,
                    in_scale,
                    period: p_out,
                };
                return Some(MixPlan { from, to, out_at, len, in_at, speed, style, beat, lock: Some(lock) });
            }
        }
    }
    // No shared beat: a short filter fade off the end of the music.
    let len = 8.0f64.min(dur_out * 0.2);
    Some(MixPlan {
        from,
        to,
        out_at: (end - len).max(0.0),
        len,
        in_at,
        speed: 1.0,
        style,
        beat: 0.5,
        lock: None,
    })
}

// ---------- a variable-speed deck ----------

const LANE_CHUNK: usize = 512;

/// A resampler whose speed can change while it plays (sinc interpolation, so
/// quality matches normal playback).
pub struct Lane {
    rs: SincFixedIn<f32>,
    pub src_rate: u32,
    out_rate: u32,
    inp: [Vec<f32>; 2],
    speed: f64,
    target: f64,
    /// Speed change per input frame while gliding.
    step: f64,
}

impl Lane {
    pub fn new(src_rate: u32, out_rate: u32, speed: f64) -> Option<Self> {
        let params = SincInterpolationParameters {
            sinc_len: 128,
            f_cutoff: 0.95,
            oversampling_factor: 128,
            interpolation: SincInterpolationType::Cubic,
            window: WindowFunction::BlackmanHarris2,
        };
        let mut rs =
            SincFixedIn::<f32>::new(out_rate as f64 / src_rate as f64, 1.25, params, LANE_CHUNK, 2).ok()?;
        rs.set_resample_ratio_relative(1.0 / speed, false).ok()?;
        Some(Self {
            rs,
            src_rate,
            out_rate,
            inp: [Vec::new(), Vec::new()],
            speed,
            target: speed,
            step: 0.0,
        })
    }

    /// Output frames the resampler holds back at the start.
    pub fn delay(&self) -> usize {
        self.rs.output_delay()
    }

    pub fn push(&mut self, l: &[f32], r: &[f32], out: &mut [Vec<f32>; 2]) {
        self.inp[0].extend_from_slice(l);
        self.inp[1].extend_from_slice(r);
        while self.inp[0].len() >= LANE_CHUNK {
            let a: Vec<f32> = self.inp[0].drain(..LANE_CHUNK).collect();
            let b: Vec<f32> = self.inp[1].drain(..LANE_CHUNK).collect();
            if let Ok(o) = self.rs.process(&[a, b], None) {
                out[0].extend_from_slice(&o[0]);
                out[1].extend_from_slice(&o[1]);
            }
            self.glide(LANE_CHUNK);
        }
    }

    /// Flush what's held (the song has ended).
    pub fn drain(&mut self, out: &mut [Vec<f32>; 2]) {
        let a = std::mem::take(&mut self.inp[0]);
        let b = std::mem::take(&mut self.inp[1]);
        if let Ok(o) = self.rs.process_partial(Some(&[a, b]), None) {
            out[0].extend_from_slice(&o[0]);
            out[1].extend_from_slice(&o[1]);
        }
    }

    pub fn glide_to(&mut self, target: f64, secs: f64) {
        self.target = target;
        self.step = (target - self.speed) / (secs * self.src_rate as f64).max(1.0);
    }

    pub fn speed_now(&self) -> f64 {
        self.speed
    }

    /// Change speed now (smoothly, within one chunk): for riding the beat.
    pub fn set_speed(&mut self, speed: f64) {
        self.speed = speed;
        self.target = speed;
        let _ = self.rs.set_resample_ratio_relative(1.0 / speed, true);
    }

    pub fn gliding(&self) -> bool {
        self.speed != self.target
    }

    fn glide(&mut self, frames: usize) {
        if !self.gliding() {
            return;
        }
        let next = self.speed + self.step * frames as f64;
        self.speed = if (self.step > 0.0 && next >= self.target) || (self.step < 0.0 && next <= self.target) {
            self.target
        } else {
            next
        };
        let _ = self.rs.set_resample_ratio_relative(1.0 / self.speed, true);
    }

    /// Seconds of the song taken in but not yet heard.
    pub fn lag(&self) -> f64 {
        self.inp[0].len() as f64 / self.src_rate as f64 + self.delay() as f64 * self.speed / self.out_rate as f64
    }
}

// ---------- the mixer ----------

/// RBJ biquad, transposed direct form II.
#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    fn set(&mut self, fs: f32, f: f32, q: f32, high: bool) {
        let w = std::f32::consts::TAU * (f / fs).min(0.45);
        let (s, c) = w.sin_cos();
        let alpha = s / (2.0 * q);
        let a0 = 1.0 + alpha;
        let (b0, b1) = if high { ((1.0 + c) / 2.0, -(1.0 + c)) } else { ((1.0 - c) / 2.0, 1.0 - c) };
        self.b0 = b0 / a0;
        self.b1 = b1 / a0;
        self.b2 = b0 / a0;
        self.a1 = -2.0 * c / a0;
        self.a2 = (1.0 - alpha) / a0;
    }
    fn run(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// Splits off the bass (two cascaded low-passes); `x - low` is everything
/// else, so `high + low` is exactly `x`.
#[derive(Clone, Copy)]
struct Split([Biquad; 2]);

impl Split {
    fn new(fs: f32) -> Self {
        let mut b = Biquad::default();
        b.set(fs, 180.0, std::f32::consts::FRAC_1_SQRT_2, false);
        Self([b, b])
    }
    /// The signal with its bass scaled by `g`.
    fn bass(&mut self, x: f32, g: f32) -> f32 {
        let mid = self.0[0].run(x);
        let low = self.0[1].run(mid);
        x - low + g * low
    }
}

fn smooth(x: f64) -> f32 {
    let t = x.clamp(0.0, 1.0);
    (t * t * (3.0 - 2.0 * t)) as f32
}

/// Gentle limiter for the overlap, where two full songs add up.
fn soft(x: f32) -> f32 {
    let a = x.abs();
    if a <= 0.85 { x } else { x.signum() * (0.85 + 0.15 * ((a - 0.85) / 0.15).tanh()) }
}

pub struct Mixer {
    total: u64,
    done: u64,
    style: MixStyle,
    /// Bass swap length, as a fraction of the mix.
    swap: f64,
    fs: f32,
    split_out: [Split; 2],
    split_in: [Split; 2],
    hp: [Biquad; 2],
}

impl Mixer {
    pub fn new(total: u64, beat_frames: u64, style: MixStyle, fs: u32) -> Self {
        let fs = fs as f32;
        let mut hp = Biquad::default();
        hp.set(fs, 20.0, 1.6, true);
        Self {
            total: total.max(1),
            done: 0,
            style,
            swap: (beat_frames as f64 / total.max(1) as f64).max(0.005),
            fs,
            split_out: [Split::new(fs), Split::new(fs)],
            split_in: [Split::new(fs), Split::new(fs)],
            hp: [hp; 2],
        }
    }

    pub fn done(&self) -> u64 {
        self.done
    }
    pub fn finished(&self) -> bool {
        self.done >= self.total
    }
    /// Halfway: where the basses swap and the incoming song takes over.
    pub fn past_half(&self) -> bool {
        self.done * 2 >= self.total
    }

    pub fn frame(&mut self, a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
        let t = self.done as f64 / self.total as f64;
        self.done += 1;
        let swap = smooth((t - 0.5) / self.swap);
        let (g_in, g_out) = match self.style {
            MixStyle::Blend => (smooth(t / 0.35), 1.0 - smooth((t - 0.6) / 0.4)),
            MixStyle::Filter => (smooth(t / 0.5), 1.0 - smooth((t - 0.7) / 0.3)),
        };
        let (mut ol, mut or) = (
            self.split_out[0].bass(a.0, 1.0 - swap),
            self.split_out[1].bass(a.1, 1.0 - swap),
        );
        if self.style == MixStyle::Filter {
            if self.done % 32 == 1 {
                // 20 Hz to 2.5 kHz, exponentially, a little resonant.
                let f = 20.0 * 125f32.powf(smooth((t - 0.2) / 0.8));
                for h in &mut self.hp {
                    let (z1, z2) = (h.z1, h.z2);
                    h.set(self.fs, f, 1.6, true);
                    (h.z1, h.z2) = (z1, z2);
                }
            }
            ol = self.hp[0].run(ol);
            or = self.hp[1].run(or);
        }
        let il = self.split_in[0].bass(b.0, swap);
        let ir = self.split_in[1].bass(b.1, swap);
        (soft(ol * g_out + il * g_in), soft(or * g_out + ir * g_in))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Section;

    fn grid(bpm: f32, len: f32, conf: f32) -> Analysis {
        let beat = 60.0 / bpm;
        let beats: Vec<f32> = (0..).map(|i| 0.5 + i as f32 * beat).take_while(|&t| t < len - 1.0).collect();
        let downbeats = beats.iter().step_by(4).copied().collect::<Vec<_>>();
        let outro = downbeats[downbeats.len() * 3 / 4];
        Analysis {
            version: 2,
            bpm,
            confidence: conf,
            beats,
            downbeats,
            sections: vec![Section { start: 0.5, energy: 0.5 }, Section { start: outro, energy: 0.3 }],
        }
    }

    #[test]
    fn beat_matched_mix_lands_on_bars() {
        let (a, b) = (grid(124.0, 240.0, 3.0), grid(120.0, 200.0, 3.0));
        let p = plan((1, Some(&a), 240.0), (2, Some(&b), 200.0), MixStyle::Blend).unwrap();
        assert!((p.speed - 124.0 / 120.0).abs() < 1e-4, "incoming sped up to match: {}", p.speed);
        assert!(p.lock.is_some());
        let beat = 60.0 / 124.0;
        assert!((p.len - 32.0 * beat).abs() < 1e-6, "8 bars");
        assert!(a.downbeats.iter().any(|&d| (d as f64 - p.out_at).abs() < 1e-6), "starts on a bar");
        assert!(p.out_at + p.len <= 240.0, "ends before the song does");
        assert_eq!(p.in_at, b.downbeats[0] as f64);
    }

    #[test]
    fn double_time_counts_and_far_tempos_fade() {
        let (a, b) = (grid(128.0, 240.0, 3.0), grid(65.0, 240.0, 3.0));
        let p = plan((1, Some(&a), 240.0), (2, Some(&b), 240.0), MixStyle::Blend).unwrap();
        assert!((p.speed - 128.0 / 130.0).abs() < 1e-3, "{}", p.speed);
        let c = grid(90.0, 240.0, 3.0);
        let p = plan((1, Some(&a), 240.0), (2, Some(&c), 240.0), MixStyle::Filter).unwrap();
        assert_eq!((p.speed, p.len), (1.0, 8.0), "no match: a short filter fade");
        assert!(plan((1, None, 20.0), (2, None, 200.0), MixStyle::Blend).is_none(), "too short to mix");
    }

    #[test]
    fn beat_lock_measures_drift() {
        let (a, b) = (grid(120.0, 240.0, 3.0), grid(120.0, 240.0, 3.0));
        let p = plan((1, Some(&a), 240.0), (2, Some(&b), 240.0), MixStyle::Blend).unwrap();
        let l = p.lock.unwrap();
        // In step: no error. Incoming 50 ms late: +50 ms.
        assert!(l.error(p.out_at + 3.0, p.in_at + 3.0).abs() < 1e-6);
        assert!((l.error(p.out_at + 3.0, p.in_at + 2.95) - 0.05).abs() < 1e-6);
    }

    #[test]
    fn mixer_ends_on_the_untouched_incoming_song() {
        let mut m = Mixer::new(48000, 12000, MixStyle::Filter, 48000);
        let sig = |i: u64| ((i as f32 * 0.013).sin() * 0.5, (i as f32 * 0.021).cos() * 0.5);
        let mut last = (0.0, 0.0);
        for i in 0..48000 {
            last = m.frame((0.3, -0.3), sig(i));
        }
        assert!(m.finished());
        // Past the end: outgoing silent, incoming exactly itself.
        let want = sig(48000);
        let got = m.frame((0.3, -0.3), want);
        assert!((got.0 - want.0).abs() < 1e-4 && (got.1 - want.1).abs() < 1e-4, "{got:?} vs {want:?}");
        assert!(last.0.abs() <= 1.0);
    }

    #[test]
    fn lane_plays_faster_when_sped_up() {
        let mut lane = Lane::new(44100, 48000, 1.05).unwrap();
        let mut out = [Vec::new(), Vec::new()];
        let x = vec![0.1f32; 44100];
        lane.push(&x, &x, &mut out);
        let expect = 44100.0 * 48000.0 / 44100.0 / 1.05;
        assert!((out[0].len() as f64 - expect).abs() < 1200.0, "{} vs {expect}", out[0].len());
    }
}
