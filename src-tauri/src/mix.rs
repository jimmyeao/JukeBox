//! DJ-style transitions between library songs.
//!
//! The planner reads both songs' beat grids (analysis.rs) and picks where the
//! outgoing song starts to mix out (a downbeat, ideally where its outro
//! starts), where the incoming song comes in (its first downbeat) and how fast
//! it must play for the beats to line up. Tempos come from a straight line
//! fitted through each grid (a beat tracker's individual beats jitter by
//! 5-20 ms; dance music's tempo doesn't), and the phase is then fine-tuned by
//! lining up the two songs' kick drums ([`align_kicks`]), so a grid that
//! locked onto the off-beat can't put the kicks half a beat apart. Songs
//! further apart in tempo than the user's limit get a short fade instead.
//!
//! The incoming song plays at one fixed speed through the overlap, through a
//! time-stretcher, so its key doesn't change; afterwards it glides back to
//! its own tempo.
//!
//! The engine decodes both songs during the overlap and hands frame pairs to
//! [`Mixer`], which applies the gain curves, the bass swap and (in the Filter
//! style) a resonant high-pass sweep on the outgoing song. The bass swap uses
//! a crossover that sums back to the input exactly, so when the incoming song's
//! bass is fully back the mixer's output is its untouched signal, and the
//! hand-over at the end of the mix is seamless.

use crate::analysis::Analysis;
use crate::stretch::Stretch;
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
    /// The beats are matched (else it's a plain fade).
    pub matched: bool,
    /// Why it fades, when it does (for logs and tests).
    pub why: &'static str,
    /// Where the outgoing song's music ends (seconds): a mix started late, after
    /// a skip, must be over by then.
    pub end: f64,
    /// Gain the outgoing song eases to as the incoming one comes in, so the
    /// level moves smoothly from one song's to the other's (1: no change).
    pub trim: f32,
}

// ---------- planning ----------

/// Below this, analysis.rs says the beat grid is a guess.
const MIN_CONFIDENCE: f32 = 1.5;
/// Never stretch a song further than this, whatever the BPM limit.
const MAX_SPEED_CHANGE: f64 = 0.1;
/// The default limit on how far apart two songs' tempos may be to beat-match.
pub const DEFAULT_MAX_BPM: f64 = 6.0;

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

fn usable(a: &impl HasTempo) -> bool {
    let t = a.tempo();
    t.confidence >= MIN_CONFIDENCE && t.bpm > 0.0
}

/// A song's tempo and how clear its beat is: all Auto-DJ and BPM-ordered
/// shuffles need (from a full analysis, or saved in the file).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tempo {
    pub bpm: f32,
    pub confidence: f32,
}

pub trait HasTempo {
    fn tempo(&self) -> Tempo;
}

impl HasTempo for Tempo {
    fn tempo(&self) -> Tempo {
        *self
    }
}

impl<T: HasTempo> HasTempo for &T {
    fn tempo(&self) -> Tempo {
        (*self).tempo()
    }
}

impl HasTempo for Analysis {
    fn tempo(&self) -> Tempo {
        Tempo { bpm: self.bpm, confidence: self.confidence }
    }
}

/// How the incoming song's beat relates to the outgoing one's: outgoing beats
/// per incoming beat (1, or 2 / 0.5 for half and double time), and the BPM gap
/// at that reading.
fn tempo_relation(out_bpm: f64, in_bpm: f64) -> (f64, f64) {
    [1.0, 2.0, 0.5]
        .into_iter()
        .map(|k| (k, (out_bpm - in_bpm * k).abs()))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap()
}

/// How many BPM apart two songs are (counting double and half time), or None
/// when either beat is unclear. For Auto-DJ and BPM-ordered shuffles.
pub fn bpm_gap(a: &impl HasTempo, b: &impl HasTempo) -> Option<f64> {
    (usable(a) && usable(b)).then(|| tempo_relation(a.tempo().bpm as f64, b.tempo().bpm as f64).1)
}

/// A tempo for sorting by: BPM folded into one octave (85-170), so a 70 BPM
/// half-time track sits beside the 140s it mixes with.
pub fn sort_bpm(a: &impl HasTempo) -> Option<f64> {
    if !usable(a) {
        return None;
    }
    let mut b = a.tempo().bpm as f64;
    while b < 85.0 {
        b *= 2.0;
    }
    while b >= 170.0 {
        b /= 2.0;
    }
    Some(b)
}

/// The beat period through [from, to], from a straight line fitted to the beats
/// there. Copes with a tracker that skipped or doubled a beat, and ignores beats
/// that are far off the line.
pub fn fit_period(beats: &[f32], from: f64, to: f64) -> Option<f64> {
    let ts: Vec<f64> = beats.iter().map(|&b| b as f64).filter(|&b| b >= from && b <= to).collect();
    if ts.len() < 8 {
        return None;
    }
    let mut d: Vec<f64> = ts.windows(2).map(|w| w[1] - w[0]).collect();
    d.sort_by(f64::total_cmp);
    let p0 = d[d.len() / 2];
    if p0 <= 0.0 {
        return None;
    }
    // Number each beat on the grid (a gap of two periods is a skipped beat).
    let mut k = vec![0.0f64];
    for w in ts.windows(2) {
        let step = ((w[1] - w[0]) / p0).round().max(1.0);
        k.push(k.last().unwrap() + step);
    }
    let fit = |keep: &dyn Fn(usize) -> bool| -> Option<(f64, f64)> {
        let idx: Vec<usize> = (0..ts.len()).filter(|&i| keep(i)).collect();
        if idx.len() < 8 {
            return None;
        }
        let n = idx.len() as f64;
        let mk = idx.iter().map(|&i| k[i]).sum::<f64>() / n;
        let mt = idx.iter().map(|&i| ts[i]).sum::<f64>() / n;
        let (mut num, mut den) = (0.0, 0.0);
        for &i in &idx {
            num += (k[i] - mk) * (ts[i] - mt);
            den += (k[i] - mk) * (k[i] - mk);
        }
        let p = num / den.max(1e-9);
        Some((p, mt - p * mk))
    };
    let (p, c) = fit(&|_| true)?;
    let (p, _) = fit(&|i| (ts[i] - (c + p * k[i])).abs() < 0.2 * p0).unwrap_or((p, c));
    Some(p).filter(|p| *p > 0.2 && *p < 2.0)
}

/// Where in the outgoing song to start an overlap of `len` seconds: on a
/// phrase (a section start, or 8 bars on from one), between `lo` and the end
/// of the music. Late is better, so a song isn't cut short; so is quiet (an
/// outro or a breakdown); a louder section (a chorus, a drop) starting during
/// the overlap is worse. Without a phrase that fits, the last bar that does.
fn choose_out_point(o: &Analysis, len: f64, beat: f64, lo: f64, end: f64) -> Option<f64> {
    let fits = |d: f64| d + len <= end + beat * 0.25 && d >= lo;
    let bars: Vec<f64> = o.downbeats.iter().map(|&d| d as f64).collect();
    let bar_of = |t: f64| bars.iter().position(|&d| (d - t).abs() < beat * 0.5);
    let hi = (end - len).max(lo + 1.0);
    let section_at = |t: f64| o.sections.iter().rev().find(|s| s.start as f64 <= t + beat * 0.5);
    let mut best: Option<(f64, f64)> = None;
    for (k, &d) in bars.iter().enumerate() {
        if !fits(d) {
            continue;
        }
        let Some(sec) = section_at(d) else { continue };
        let starts = (sec.start as f64 - d).abs() < beat * 0.5;
        let on_phrase = starts || bar_of(sec.start as f64).is_some_and(|b| k >= b && (k - b) % 8 == 0);
        if !on_phrase {
            continue;
        }
        let late = ((d - lo) / (hi - lo)).clamp(0.0, 1.0);
        let rise = o
            .sections
            .iter()
            .filter(|s| (s.start as f64) > d + beat && (s.start as f64) < d + len - beat)
            .map(|s| (s.energy - sec.energy).max(0.0) as f64)
            .fold(0.0, f64::max);
        let score = 1.5 * late + (1.0 - sec.energy as f64) + if starts { 0.3 } else { 0.0 } - 2.0 * rise;
        if best.is_none_or(|b| score > b.1) {
            best = Some((d, score));
        }
    }
    best.map(|b| b.0).or_else(|| bars.iter().rev().copied().find(|&d| fits(d)))
}

/// Plan the transition from `from` into `to`; songs more than `max_bpm` apart
/// fade rather than beat-match. None: too short to mix, play gaplessly.
pub fn plan(
    (from, out, dur_out): (i64, Option<&Analysis>, f64),
    (to, inn, dur_in): (i64, Option<&Analysis>, f64),
    style: MixStyle,
    max_bpm: f64,
) -> Option<MixPlan> {
    if dur_out < 30.0 || dur_in < 30.0 {
        return None;
    }
    let end = music_end(out, dur_out);
    let in_at = inn.and_then(first_downbeat).unwrap_or(0.0);

    let mut why = "beat unclear";
    if let (Some(o), Some(i)) = (out.filter(|a| usable(a)), inn.filter(|a| usable(a))) {
        let (in_scale, gap) = tempo_relation(o.bpm as f64, i.bpm as f64);
        why = "tempos too far apart";
        if gap <= max_bpm {
            why = "no bar to mix from";
            let beat = 60.0 / o.bpm as f64;
            let ib = 60.0 / i.bpm as f64;
            // Seconds of the incoming song that `bars` of overlap cover.
            let in_secs = |bars: f64| bars * 4.0 * ib / in_scale;
            let mut bars = 8.0;
            while bars > 2.0
                && (bars * 4.0 * beat > 32.0 || bars * 4.0 * beat > dur_out * 0.3 || bars * 4.0 * beat > dur_in * 0.4)
            {
                bars /= 2.0;
            }
            // Mix over the incoming song's intro, as a DJ would: no longer
            // than the intro, and with a long intro, come in late enough that
            // the song proper starts as the outgoing one leaves. A song with
            // no intro gets a short overlap.
            let mut in_at = in_at;
            if let Some(ie) = i.sections.iter().map(|s| s.start as f64).find(|&s| s > in_at + ib) {
                let intro = ie - in_at;
                while bars > 2.0 && in_secs(bars) > intro + 0.25 * ib {
                    bars /= 2.0;
                }
                if in_secs(bars) < intro - 0.5 * ib {
                    let want = ie - in_secs(bars);
                    if let Some(d) = i.downbeats.iter().map(|&d| d as f64).filter(|&d| d >= in_at)
                        .min_by(|a, b| (a - want).abs().total_cmp(&(b - want).abs()))
                    {
                        in_at = d;
                    }
                }
            }
            let len = bars * 4.0 * beat;
            if let Some(out_at) = choose_out_point(o, len, beat, dur_out * 0.4, end) {
                // Each song's tempo through the overlap and 16 beats either side:
                // enough beats to average out the tracker's jitter, local enough
                // to catch a live drummer's tempo at that point.
                let in_len = len * o.bpm as f64 / (i.bpm as f64 * in_scale);
                let p_out = fit_period(&o.beats, out_at - 16.0 * beat, out_at + len + 16.0 * beat).unwrap_or(beat);
                let p_in = fit_period(&i.beats, in_at - 16.0 * ib, in_at + in_len + 16.0 * ib).unwrap_or(ib);
                let speed = p_in / (in_scale * p_out);
                why = "speed change too big";
                if (speed - 1.0).abs() <= MAX_SPEED_CHANGE {
                    return Some(MixPlan { from, to, out_at, len, in_at, speed, style, beat, matched: true, why: "", end, trim: 1.0 });
                }
            }
        }
    }
    // No shared beat: a short fade off the end of the music.
    let len = FADE_SECS.min(dur_out * 0.2);
    Some(MixPlan {
        from,
        to,
        out_at: (end - len).max(0.0),
        len,
        in_at,
        speed: 1.0,
        style,
        beat: 0.5,
        matched: false,
        why,
        end,
        trim: 1.0,
    })
}

/// Length of a plain fade (no shared beat): short, since two unrelated
/// rhythms sound like a clash for as long as they overlap.
pub const FADE_SECS: f64 = 5.0;

// ---------- lining up the kicks ----------

/// Frames per second of the kick-drum curve.
pub const KICK_RATE: f64 = 200.0;

/// How hard the kick drum hits, moment to moment: the rise in energy below
/// about 120 Hz, at [`KICK_RATE`] frames a second.
pub fn kick_curve(mono: &[f32], rate: u32) -> Vec<f32> {
    let mut lp = [Biquad::default(); 2];
    for b in &mut lp {
        b.set(rate as f32, 120.0, std::f32::consts::FRAC_1_SQRT_2, false);
    }
    // Frame k covers samples round(k * rate / KICK_RATE) onwards: exactly
    // KICK_RATE frames a second at any sample rate (a whole-sample hop runs
    // 0.2% slow at 44.1 kHz, ~36 ms over a mix against a 48 kHz song).
    let edge = |k: usize| ((k as f64 * rate as f64 / KICK_RATE).round() as usize).min(mono.len());
    let mut raw = Vec::with_capacity((mono.len() as f64 * KICK_RATE / rate as f64) as usize + 1);
    let mut k = 0;
    while edge(k) < mono.len() {
        let c = &mono[edge(k)..edge(k + 1)];
        k += 1;
        let mut e = 0.0f32;
        for &x in c {
            let m = lp[0].run(x);
            let y = lp[1].run(m);
            e += y * y;
        }
        raw.push(e / c.len() as f32);
    }
    // Over 20 ms (a whole cycle of a bass note), so the curve follows notes and
    // kicks rather than the ripple within each cycle.
    let span = 4;
    let energy: Vec<f32> = (0..raw.len())
        .map(|i| raw[i.saturating_sub(span - 1)..=i].iter().sum::<f32>() / span as f32)
        .collect();
    let mean = energy.iter().sum::<f32>() / energy.len().max(1) as f32;
    let floor = mean * 0.01 + 1e-9;
    let mut out = vec![0.0; energy.len()];
    for i in 1..energy.len() {
        out[i] = ((energy[i] + floor).ln() - (energy[i - 1] + floor).ln()).max(0.0);
    }
    out
}

/// How far to move the incoming song (seconds; positive: start it later in
/// the song) so its kicks land on the outgoing song's. `out` covers the overlap
/// from its start; `inn` starts `pre` seconds before the incoming entry point.
/// Looks up to `reach` seconds either way; None when neither song has a clear
/// enough kick to tell.
pub fn align_kicks(out: &[f32], inn: &[f32], pre: f64, speed: f64, reach: f64) -> Option<f64> {
    let at = |t: f64| -> f32 {
        let x = t * KICK_RATE;
        let i = x.floor();
        if i < 0.0 || i as usize + 1 >= inn.len() {
            return 0.0;
        }
        let f = (x - i) as f32;
        inn[i as usize] * (1.0 - f) + inn[i as usize + 1] * f
    };
    let steps = (reach * KICK_RATE).round() as i64;
    let scores: Vec<(f64, f32)> = (-steps..=steps)
        .map(|s| {
            let shift = s as f64 / KICK_RATE;
            let sum: f32 = out
                .iter()
                .enumerate()
                .map(|(k, &o)| o * at(pre + shift + k as f64 / KICK_RATE * speed))
                .sum();
            (shift, sum)
        })
        .collect();
    let peak = scores.iter().map(|s| s.1).fold(f32::MIN, f32::max);
    // Kicks repeat every beat, so several shifts line them up: take the smallest
    // move among peaks within 20% of the best.
    let best = (0..scores.len())
        .filter(|&i| {
            let v = scores[i].1;
            v >= peak * 0.8
                && (i == 0 || scores[i - 1].1 <= v)
                && (i + 1 == scores.len() || scores[i + 1].1 <= v)
        })
        .map(|i| scores[i].0)
        .min_by(|a, b| a.abs().total_cmp(&b.abs()))?;
    let mut sorted: Vec<f32> = scores.iter().map(|s| s.1).collect();
    sorted.sort_by(f32::total_cmp);
    let median = sorted[sorted.len() / 2];
    (peak > 0.0 && peak > median * 1.4).then_some(best)
}

/// What the kick drums said about a beat-matched plan.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KickCheck {
    /// Locked on: the entry point moved by `moved` seconds and the speed by
    /// `speed_fix`, so the kicks stay together right through the overlap.
    Locked { moved: f64, speed_fix: f64 },
    /// Kicks clear enough to line up the start, too few to check the tempo.
    Partial { moved: f64 },
    /// Too few clear kicks to tell; the beat grid is all there is.
    Unclear,
    /// The kicks wander apart however the songs are lined up (a live drummer,
    /// or a tempo misread): fade instead.
    Drifts,
    /// The kicks hold together, but `by` seconds away from where Beat This!
    /// put the beat: more than a nudge, so one of them is wrong. Fade.
    Misplaced { by: f64 },
}

/// The most the kicks may move a plan Beat This! placed (seconds).
const NUDGE: f64 = 0.025;
/// The most the kicks may drift apart over an overlap (seconds).
const MAX_DRIFT: f64 = 0.020;

/// Line the kick drums up through the whole overlap: the entry point, and the
/// speed, from where the kicks actually fall rather than the beat grid.
///
/// Matches the kicks in 4-second windows along the overlap and fits a straight
/// line through how far each window is off: the line's start is the move, its
/// slope the speed error. Windows still off that line after the fix mean the
/// tempo really wanders.
///
/// With `keep_speed` (Beat This! has set the speed), the speed stays; the
/// kicks must stay within [`MAX_DRIFT`] of each other across the overlap, and
/// may nudge the entry by up to [`NUDGE`] when enough windows agree. Further
/// off than that, the kicks and Beat This! disagree, and the mix fades.
pub fn refine(plan: &mut MixPlan, out_path: &std::path::Path, in_path: &std::path::Path, keep_speed: bool) -> KickCheck {
    use crate::engine::decode_clip;
    let in_beat = plan.beat * plan.speed;
    let secs = plan.len;
    let pre = in_beat;
    let a = decode_clip(out_path, plan.out_at, secs);
    let b = decode_clip(in_path, plan.in_at - pre, secs * plan.speed * 1.02 + 2.0 * pre);
    let (Some((ra, ca)), Some((rb, cb))) = (a, b) else { return KickCheck::Unclear };
    let (ka, kb) = (kick_curve(&ca, ra), kick_curve(&cb, rb));
    let Some(shift) = align_kicks(&ka, &kb, pre, plan.speed, in_beat * 0.55) else {
        log::info!("mix {}->{}: x{:.4}, no clear kick; using the beat grid", plan.from, plan.to, plan.speed);
        return KickCheck::Unclear;
    };
    // How far off each window is, after that overall move.
    let w = (4.0 * KICK_RATE) as usize;
    let step = (2.0 * KICK_RATE) as usize;
    let mut pts: Vec<(f64, f64)> = Vec::new();
    let mut start = 0;
    while start + w <= ka.len() {
        let t0 = start as f64 / KICK_RATE;
        if let Some(s) = align_kicks(&ka[start..start + w], &kb, pre + shift + t0 * plan.speed, plan.speed, in_beat * 0.3) {
            pts.push((t0 + 2.0, s));
        }
        start += step;
    }
    let fit = |pts: &[(f64, f64)]| -> (f64, f64) {
        let n = pts.len() as f64;
        let (mt, ms) = (pts.iter().map(|p| p.0).sum::<f64>() / n, pts.iter().map(|p| p.1).sum::<f64>() / n);
        let den: f64 = pts.iter().map(|p| (p.0 - mt).powi(2)).sum();
        let r = if den > 0.0 { pts.iter().map(|p| (p.0 - mt) * (p.1 - ms)).sum::<f64>() / den } else { 0.0 };
        (ms - r * mt, r)
    };
    if pts.len() < 3 {
        log::info!("mix {}->{}: x{:.4}, kicks moved {:+.0} ms (too few to check the tempo)", plan.from, plan.to, plan.speed, shift * 1000.0);
        if keep_speed {
            // Too few windows to trust a move, but enough to veto one.
            return if shift.abs() > NUDGE { KickCheck::Misplaced { by: shift } } else { KickCheck::Partial { moved: 0.0 } };
        }
        plan.in_at = (plan.in_at + shift).max(0.0);
        return KickCheck::Partial { moved: shift };
    }
    // Fit, drop a window that's far off (a fill, a break), fit again.
    let (a0, r0) = fit(&pts);
    let kept: Vec<(f64, f64)> = pts.iter().copied().filter(|p| (p.1 - (a0 + r0 * p.0)).abs() < 0.03).collect();
    let (a1, r1) = if kept.len() >= 3 { fit(&kept) } else { (a0, r0) };
    let off = pts.iter().filter(|p| (p.1 - (a1 + r1 * p.0)).abs() > 0.02).count();
    let speed = plan.speed + r1;
    let drifts = off * 4 > pts.len() || r1.abs() > 0.015 || (speed - 1.0).abs() > MAX_SPEED_CHANGE;
    log::info!(
        "mix {}->{}: x{:.4} -> x{:.4}, kicks moved {:+.0} ms, {} of {} windows off{}",
        plan.from, plan.to, plan.speed, speed, (shift + a1) * 1000.0, off, pts.len(),
        if drifts { ": the tempo wanders, fading instead" } else { "" }
    );
    if drifts {
        return KickCheck::Drifts;
    }
    if keep_speed {
        // As planned, the kicks sit shift + a1 + r1*t apart at t seconds in.
        let mid = shift + a1 + r1 * secs / 2.0;
        if (r1 * secs).abs() > MAX_DRIFT {
            return KickCheck::Drifts;
        }
        if mid.abs() > NUDGE {
            return KickCheck::Misplaced { by: mid };
        }
        plan.in_at = (plan.in_at + mid).max(0.0);
        return KickCheck::Locked { moved: mid, speed_fix: 0.0 };
    }
    plan.in_at = (plan.in_at + shift + a1).max(0.0);
    plan.speed = speed;
    KickCheck::Locked { moved: shift + a1, speed_fix: r1 }
}

/// What Beat This! made of the overlap, as a second opinion on the beat grid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AiCheck {
    /// Its tempo matches the plan's and holds steady; the plan now uses its
    /// (more precise) speed and beat positions.
    Agrees,
    /// Its tempo differs from the plan's, or wanders.
    Disagrees,
    /// No models, or the audio couldn't be read.
    Unavailable,
}

/// The AI beat nearest `t`, if within `reach`; a downbeat if one is within a
/// half bar either way of `t`, so a mix starts on the one.
fn snap(t: f64, beats: &[f32], downbeats: &[f32], beat: f64) -> Option<f64> {
    let near = |v: &[f32], reach: f64| {
        v.iter().map(|&x| x as f64).filter(|x| (x - t).abs() <= reach).min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs()))
    };
    near(downbeats, beat * 2.0).or_else(|| near(beats, beat * 0.3))
}

/// Run Beat This! on just the stretches of the two songs that will overlap,
/// and check its beat against the plan's.
pub fn ai_check(plan: &mut MixPlan, out_path: &std::path::Path, in_path: &std::path::Path) -> AiCheck {
    use crate::analysis::beat_ai;
    let in_len = plan.len * plan.speed;
    let pad = 8.0;
    let (Some((ob, od)), Some((ib, id))) = (
        beat_ai::track_clip(out_path, plan.out_at - pad, plan.len + 2.0 * pad),
        beat_ai::track_clip(in_path, plan.in_at - pad, in_len + 2.0 * pad),
    ) else {
        return AiCheck::Unavailable;
    };
    let (o0, o1) = (plan.out_at - pad, plan.out_at + plan.len + pad);
    let (i0, i1) = ((plan.in_at - pad).max(0.0), plan.in_at + in_len + pad);
    let (Some(po), Some(pi)) = (fit_period(&ob, o0, o1), fit_period(&ib, i0, i1)) else {
        return AiCheck::Disagrees;
    };
    let (in_scale, _) = tempo_relation(60.0 / po, 60.0 / pi);
    let speed = pi / (in_scale * po);
    // Steady: each song's tempo the same in both halves of its stretch.
    let (om, im) = ((o0 + o1) / 2.0, (i0 + i1) / 2.0);
    let halves = (fit_period(&ob, o0, om), fit_period(&ob, om, o1), fit_period(&ib, i0, im), fit_period(&ib, im, i1));
    let steady = matches!(halves, (Some(a), Some(b), Some(c), Some(d)) if (a / b - 1.0).abs() < 0.005 && (c / d - 1.0).abs() < 0.005);
    let agrees = steady && (speed / plan.speed - 1.0).abs() < 0.004;
    if cfg!(test) {
        println!("      [Beat This! x{speed:.4} vs grid x{:.4}; halves {halves:.4?}]", plan.speed);
    }
    log::info!(
        "mix {}->{}: Beat This! x{speed:.4} (grid x{:.4}){}",
        plan.from, plan.to, plan.speed,
        if agrees { ", agrees" } else if steady { ", disagrees" } else { ", tempo wanders" }
    );
    if !agrees {
        return AiCheck::Disagrees;
    }
    plan.speed = speed;
    plan.beat = po;
    if let Some(t) = snap(plan.out_at, &ob, &od, po) {
        if t + plan.len <= plan.end + po * 0.25 {
            plan.out_at = t;
        }
    }
    if let Some(t) = snap(plan.in_at, &ib, &id, pi) {
        plan.in_at = t;
    }
    AiCheck::Agrees
}

/// The whole plan for a pair of songs, as the player makes it: from the beat
/// grids, then a beat-match only if a second source backs it, else a fade.
///
/// Beat This! has to agree with the beat grid's tempo (its grid then sets
/// the speed and the entry), and the kick drums, matched through the
/// overlap, must not show the songs drifting apart. Kicks alone don't
/// approve a beat-match: heard through the real engine, the mixes they
/// approved on their own were the ones that slipped, or sat half a beat out.
pub fn plan_checked(
    out: (i64, Option<&Analysis>, f64, &std::path::Path),
    inn: (i64, Option<&Analysis>, f64, &std::path::Path),
    style: MixStyle,
    max_bpm: f64,
) -> Option<(MixPlan, Option<KickCheck>)> {
    let mut p = plan((out.0, out.1, out.2), (inn.0, inn.1, inn.2), style, max_bpm)?;
    if !p.matched {
        p.trim = level_match(&p, out.3, inn.3);
        return Some((p, None));
    }
    let ai = ai_check(&mut p, out.3, inn.3);
    let check = refine(&mut p, out.3, inn.3, ai == AiCheck::Agrees);
    let hold = ai == AiCheck::Agrees && !matches!(check, KickCheck::Drifts | KickCheck::Misplaced { .. });
    if !hold {
        let mut f = plan((out.0, out.1, out.2), (inn.0, inn.1, inn.2), style, -1.0)?;
        f.why = match (check, ai) {
            (KickCheck::Drifts, _) => "kicks drift apart",
            (KickCheck::Misplaced { .. }, _) => "the kicks and Beat This! disagree on where the beat is",
            (_, AiCheck::Unavailable) => "Beat This! isn't available to check the beat",
            _ => "Beat This! disagrees with the beat grid",
        };
        f.trim = level_match(&f, out.3, inn.3);
        return Some((f, Some(check)));
    }
    p.trim = level_match(&p, out.3, inn.3);
    Some((p, Some(check)))
}

/// How loud a stretch of music is: RMS above the deep bass (a high-pass at
/// 100 Hz, so a heavy kick doesn't count for more than it sounds).
fn loudness(mono: &[f32], rate: u32) -> f32 {
    let mut hp = [Biquad::default(); 2];
    for b in &mut hp {
        b.set(rate as f32, 100.0, std::f32::consts::FRAC_1_SQRT_2, true);
    }
    let sum: f64 = mono.iter().map(|&x| {
        let m = hp[0].run(x);
        let y = hp[1].run(m) as f64;
        y * y
    }).sum();
    (sum / mono.len().max(1) as f64).sqrt() as f32
}

/// The outgoing song's gain by the time the incoming one is fully in: its
/// level (the 15 s before the mix and the overlap) eased to the incoming
/// song's (the overlap and 15 s after), at most 6 dB either way.
pub fn level_match(p: &MixPlan, out_path: &std::path::Path, in_path: &std::path::Path) -> f32 {
    use crate::engine::decode_clip;
    let from = (p.out_at - 15.0).max(0.0);
    let (Some((ra, a)), Some((rb, b))) = (
        decode_clip(out_path, from, p.out_at + p.len - from),
        decode_clip(in_path, p.in_at, p.len * p.speed + 15.0),
    ) else {
        return 1.0;
    };
    let (la, lb) = (loudness(&a, ra), loudness(&b, rb));
    if la < 1e-4 || lb < 1e-4 {
        return 1.0;
    }
    (lb / la).clamp(0.5, 2.0)
}

// ---------- a variable-speed deck ----------

const RS_CHUNK: usize = 1024;
const ST_CHUNK: usize = 512;

/// Plays a song at a chosen speed without changing its key: resample to the
/// output rate, then time-stretch.
pub struct Lane {
    /// Source rate to output rate (None when they match).
    rs: Option<SincFixedIn<f32>>,
    rs_in: [Vec<f32>; 2],
    st: Stretch,
    st_in: [Vec<f32>; 2],
    /// Fraction of an output frame owed from the last block.
    carry: f64,
    pub src_rate: u32,
    out_rate: u32,
    speed: f64,
    target: f64,
    /// Speed change per output-rate input frame while gliding.
    step: f64,
}

impl Lane {
    pub fn new(src_rate: u32, out_rate: u32, speed: f64) -> Option<Self> {
        let rs = if src_rate == out_rate {
            None
        } else {
            let params = SincInterpolationParameters {
                sinc_len: 128,
                f_cutoff: 0.95,
                oversampling_factor: 128,
                interpolation: SincInterpolationType::Cubic,
                window: WindowFunction::BlackmanHarris2,
            };
            Some(SincFixedIn::<f32>::new(out_rate as f64 / src_rate as f64, 1.0, params, RS_CHUNK, 2).ok()?)
        };
        Some(Self {
            rs,
            rs_in: [Vec::new(), Vec::new()],
            st: Stretch::new(out_rate),
            st_in: [Vec::new(), Vec::new()],
            carry: 0.0,
            src_rate,
            out_rate,
            speed,
            target: speed,
            step: 0.0,
        })
    }

    /// Output frames that come out before the song's first frame does.
    pub fn delay(&self) -> usize {
        let (i, o) = self.st.latency();
        let rs = self.rs.as_ref().map_or(0, |r| r.output_delay());
        ((rs + i) as f64 / self.speed) as usize + o
    }

    pub fn push(&mut self, l: &[f32], r: &[f32], out: &mut [Vec<f32>; 2]) {
        match self.rs.as_mut() {
            None => {
                self.st_in[0].extend_from_slice(l);
                self.st_in[1].extend_from_slice(r);
            }
            Some(rs) => {
                self.rs_in[0].extend_from_slice(l);
                self.rs_in[1].extend_from_slice(r);
                while self.rs_in[0].len() >= RS_CHUNK {
                    let a: Vec<f32> = self.rs_in[0].drain(..RS_CHUNK).collect();
                    let b: Vec<f32> = self.rs_in[1].drain(..RS_CHUNK).collect();
                    if let Ok(o) = rs.process(&[a, b], None) {
                        self.st_in[0].extend_from_slice(&o[0]);
                        self.st_in[1].extend_from_slice(&o[1]);
                    }
                }
            }
        }
        self.stretch(out, false);
    }

    fn stretch(&mut self, out: &mut [Vec<f32>; 2], all: bool) {
        while self.st_in[0].len() >= ST_CHUNK || (all && !self.st_in[0].is_empty()) {
            let n = self.st_in[0].len().min(ST_CHUNK);
            let want = n as f64 / self.speed + self.carry;
            let m = want.floor() as usize;
            self.carry = want - m as f64;
            let a: Vec<f32> = self.st_in[0].drain(..n).collect();
            let b: Vec<f32> = self.st_in[1].drain(..n).collect();
            self.st.process(&a, &b, m, out);
            self.glide(n);
        }
    }

    /// Flush what's held (the song has ended).
    pub fn drain(&mut self, out: &mut [Vec<f32>; 2]) {
        if let Some(rs) = self.rs.as_mut() {
            let a = std::mem::take(&mut self.rs_in[0]);
            let b = std::mem::take(&mut self.rs_in[1]);
            if let Ok(o) = rs.process_partial(Some(&[a, b]), None) {
                self.st_in[0].extend_from_slice(&o[0]);
                self.st_in[1].extend_from_slice(&o[1]);
            }
        }
        // Push the stretcher's input latency through with silence, then its tail.
        let pad = self.st.latency().0;
        self.st_in[0].extend(std::iter::repeat_n(0.0, pad));
        self.st_in[1].extend(std::iter::repeat_n(0.0, pad));
        self.stretch(out, true);
        self.st.flush(out);
    }

    pub fn glide_to(&mut self, target: f64, secs: f64) {
        self.target = target;
        self.step = (target - self.speed) / (secs * self.out_rate as f64).max(1.0);
    }

    pub fn speed_now(&self) -> f64 {
        self.speed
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
    }

    /// Seconds of the song taken in but not yet heard.
    pub fn lag(&self) -> f64 {
        let (i, o) = self.st.latency();
        let rs = self.rs.as_ref().map_or(0, |r| r.output_delay());
        let out_rate = self.out_rate as f64;
        self.rs_in[0].len() as f64 / self.src_rate as f64
            + (rs + self.st_in[0].len() + i) as f64 / out_rate
            + o as f64 * self.speed / out_rate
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

/// Takes the bass out of a song: a 4th-order (Linkwitz-Riley) high-pass at
/// 180 Hz, blended with the untouched signal. Fully cut, a 60 Hz kick is
/// ~38 dB down; with the bass all there it's the song itself, untouched (a
/// subtract-the-low-pass split, as before, left the kick in and boosted
/// 80-180 Hz by up to 4 dB).
#[derive(Clone, Copy)]
struct Cut([Biquad; 2]);

impl Cut {
    fn new(fs: f32) -> Self {
        let mut b = Biquad::default();
        b.set(fs, 180.0, std::f32::consts::FRAC_1_SQRT_2, true);
        Self([b, b])
    }
    /// The signal with `g` of its bass (1: untouched, 0: bass gone).
    fn bass(&mut self, x: f32, g: f32) -> f32 {
        let first = self.0[0].run(x);
        let high = self.0[1].run(first);
        g * x + (1.0 - g) * high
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
    /// A plain equal-power fade: no shared beat, so no bass swap or filter.
    plain: bool,
    /// The outgoing song's gain once the incoming one is in (see MixPlan::trim).
    trim: f32,
    cut_out: [Cut; 2],
    cut_in: [Cut; 2],
    hp: [Biquad; 2],
}

impl Mixer {
    pub fn new(total: u64, beat_frames: u64, style: MixStyle, fs: u32, plain: bool, trim: f32) -> Self {
        let fs = fs as f32;
        let mut hp = Biquad::default();
        hp.set(fs, 20.0, 1.6, true);
        Self {
            total: total.max(1),
            done: 0,
            style,
            swap: (beat_frames as f64 / total.max(1) as f64).max(0.005),
            fs,
            plain,
            trim,
            cut_out: [Cut::new(fs), Cut::new(fs)],
            cut_in: [Cut::new(fs), Cut::new(fs)],
            hp: [hp; 2],
        }
    }

    #[cfg(test)]
    pub fn total_frames(&self) -> u64 {
        self.total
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
        // The outgoing song eases to the incoming song's level as it comes in.
        let trim = 1.0 + (self.trim - 1.0) * smooth(t / 0.35);
        if self.plain {
            // Equal power: each at -3 dB halfway, never both at full.
            let (g_out, g_in) = ((t * std::f64::consts::FRAC_PI_2).cos() as f32 * trim, (t * std::f64::consts::FRAC_PI_2).sin() as f32);
            return (soft(a.0 * g_out + b.0 * g_in), soft(a.1 * g_out + b.1 * g_in));
        }
        let swap = smooth((t - 0.5) / self.swap);
        let (g_in, g_out) = match self.style {
            MixStyle::Blend => (smooth(t / 0.35), 1.0 - smooth((t - 0.6) / 0.4)),
            MixStyle::Filter => (smooth(t / 0.5), 1.0 - smooth((t - 0.7) / 0.3)),
        };
        let (mut ol, mut or) = (
            self.cut_out[0].bass(a.0, 1.0 - swap),
            self.cut_out[1].bass(a.1, 1.0 - swap),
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
        let il = self.cut_in[0].bass(b.0, swap);
        let ir = self.cut_in[1].bass(b.1, swap);
        let g_out = g_out * trim;
        (soft(ol * g_out + il * g_in), soft(or * g_out + ir * g_in))
    }
}

/// Test aid: the beat offsets Beat This! hears between the two rendered songs
/// (ms; start / middle / end thirds), set by [`kick_offsets`] when asked for.
#[cfg(test)]
pub(crate) static AI_OFFSETS: std::sync::OnceLock<std::sync::Mutex<Option<Vec<f64>>>> = std::sync::OnceLock::new();

/// Test aid: for every beat Beat This! hears in `out`, how far the nearest
/// beat it hears in `inn` is (ms; positive: incoming late).
#[cfg(test)]
pub(crate) fn ai_beat_errors(out: &[f32], inn: &[f32], rate: u32) -> Option<Vec<f64>> {
    let n = out.len().min(inn.len());
    let (ob, _) = crate::analysis::beat_ai::track(&out[..n], rate)?;
    let (ib, _) = crate::analysis::beat_ai::track(&inn[..n], rate)?;
    Some(
        ob.iter()
            .filter_map(|&b| ib.iter().map(|&x| (x - b) as f64 * 1000.0).min_by(|x, y| x.abs().total_cmp(&y.abs())))
            .collect(),
    )
}

#[cfg(test)]
pub(crate) fn ai_offsets(out: &[f32], inn: &[f32], rate: u32) -> Option<Vec<f64>> {
    let n = out.len().min(inn.len());
    let (ob, _) = crate::analysis::beat_ai::track(&out[..n], rate)?;
    let (ib, _) = crate::analysis::beat_ai::track(&inn[..n], rate)?;
    let secs = n as f64 / rate as f64;
    Some(
        (0..3)
            .map(|k| {
                let (a, z) = (secs * k as f64 / 3.0, secs * (k + 1) as f64 / 3.0);
                let mut d: Vec<f64> = ob
                    .iter()
                    .map(|&b| b as f64)
                    .filter(|b| *b >= a && *b < z)
                    .filter_map(|b| ib.iter().map(|&x| x as f64 - b).min_by(|x, y| x.abs().total_cmp(&y.abs())))
                    .collect();
                d.sort_by(f64::total_cmp);
                d.get(d.len() / 2).map(|v| (v * 1000.0).round()).unwrap_or(f64::NAN)
            })
            .collect(),
    )
}

/// Test aid: renders the incoming song through the lane as the engine would
/// and measures how far its kicks sit from the outgoing song's (ms; positive:
/// incoming late) over 4-second windows at the start, middle and end of the
/// overlap. None where a window has no clear kicks.
#[cfg(test)]
pub(crate) fn kick_offsets(plan: &MixPlan, pa: &std::path::Path, pb: &std::path::Path) -> Option<Vec<Option<f64>>> {
    use crate::engine::decode_clip;
    let (ra, ca) = decode_clip(pa, plan.out_at, plan.len)?;
    let (rb, cb) = decode_clip(pb, plan.in_at, plan.len * plan.speed + 1.0)?;
    let mut lane = Lane::new(rb, ra, plan.speed)?;
    let mut o = [Vec::new(), Vec::new()];
    for c in cb.chunks(4096) {
        lane.push(c, c, &mut o);
    }
    let inn: Vec<f32> = o[0][lane.delay().min(o[0].len())..].to_vec();
    if let Some(cell) = AI_OFFSETS.get() {
        *cell.lock().unwrap() = ai_offsets(&ca, &inn, ra);
    }
    let (ka, kb) = (kick_curve(&ca, ra), kick_curve(&inn, ra));
    let w = (4.0 * KICK_RATE) as usize;
    if ka.len() < w + 10 {
        return Some(vec![]);
    }
    let mut shifts = Vec::new();
    for start in [0, ka.len() / 2 - w / 2, ka.len().saturating_sub(w + 10)] {
        let seg = &ka[start..start + w];
        let pre = 0.3;
        let from = (start as f64 / KICK_RATE - pre) * KICK_RATE;
        let mut padded = vec![0.0; (-from).max(0.0) as usize];
        padded.extend_from_slice(&kb[from.max(0.0) as usize..((from + w as f64 + 2.0 * pre * KICK_RATE) as usize).min(kb.len())]);
        shifts.push(align_kicks(seg, &padded, pre, 1.0, plan.beat * 0.55).map(|s| (s * 1000.0).round()));
    }
    Some(shifts)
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
        let p = plan((1, Some(&a), 240.0), (2, Some(&b), 200.0), MixStyle::Blend, 6.0).unwrap();
        assert!(p.matched);
        assert!((p.speed - 124.0 / 120.0).abs() < 1e-4, "incoming sped up to match: {}", p.speed);
        let beat = 60.0 / 124.0;
        assert!((p.len - 32.0 * beat).abs() < 1e-6, "8 bars");
        assert!(a.downbeats.iter().any(|&d| (d as f64 - p.out_at).abs() < 1e-6), "starts on a bar");
        assert!(p.out_at + p.len <= 240.0, "ends before the song does");
        // Over the end of the incoming intro: in on a downbeat, the next
        // section starting just as the overlap ends.
        assert!(b.downbeats.iter().any(|&d| (d as f64 - p.in_at).abs() < 1e-6), "in on a bar");
        let next = b.sections[1].start as f64;
        let in_len = p.len * p.speed;
        assert!((p.in_at + in_len - next).abs() < 60.0 / 120.0, "{} + {in_len} vs {next}", p.in_at);
    }

    /// A song that starts straight in (no intro) gets a short overlap; one
    /// with a 4-bar intro, 4 bars.
    #[test]
    fn overlap_fits_the_incoming_intro() {
        let a = grid(124.0, 240.0, 3.0);
        let mut b = grid(124.0, 240.0, 3.0);
        b.sections = vec![Section { start: b.downbeats[0], energy: 0.3 }, Section { start: b.downbeats[4], energy: 0.8 }];
        let p = plan((1, Some(&a), 240.0), (2, Some(&b), 240.0), MixStyle::Blend, 6.0).unwrap();
        let bar = 4.0 * 60.0 / 124.0;
        assert!((p.len - 4.0 * bar).abs() < 1e-6, "4 bars: {}", p.len / bar);
        assert_eq!(p.in_at, b.downbeats[0] as f64);
        b.sections = vec![Section { start: b.downbeats[0], energy: 0.9 }, Section { start: b.downbeats[1], energy: 0.9 }];
        let p = plan((1, Some(&a), 240.0), (2, Some(&b), 240.0), MixStyle::Blend, 6.0).unwrap();
        assert!((p.len - 2.0 * bar).abs() < 1e-6, "no intro, 2 bars: {}", p.len / bar);
    }

    /// The outgoing song leaves on a phrase, not into a louder section: with
    /// a chorus starting late in the song, the mix starts after it, or well
    /// before so the overlap is over by then.
    #[test]
    fn mix_out_avoids_a_rising_section() {
        let mut a = grid(124.0, 240.0, 3.0);
        let d = &a.downbeats;
        let n = d.len();
        // Verse, quiet breakdown, then a loud last chorus right up to the end.
        a.sections = vec![
            Section { start: d[0], energy: 0.5 },
            Section { start: d[n - 24], energy: 0.2 },
            Section { start: d[n - 12], energy: 0.9 },
        ];
        let b = grid(124.0, 240.0, 3.0);
        let p = plan((1, Some(&a), 240.0), (2, Some(&b), 240.0), MixStyle::Blend, 6.0).unwrap();
        let chorus = d[n - 12] as f64;
        assert!(
            p.out_at >= chorus - 0.01 || p.out_at + p.len <= chorus + 0.01,
            "overlap {:.1}..{:.1} straddles the chorus at {chorus:.1}",
            p.out_at,
            p.out_at + p.len
        );
    }

    #[test]
    fn bpm_limit_and_half_time() {
        let a = grid(128.0, 240.0, 3.0);
        // 65 BPM counts as 130: two outgoing beats to each incoming one.
        let p = plan((1, Some(&a), 240.0), (2, Some(&grid(65.0, 240.0, 3.0)), 240.0), MixStyle::Blend, 6.0).unwrap();
        assert!(p.matched);
        assert!((p.speed - 128.0 / 130.0).abs() < 1e-3, "slowed from 130 to 128: {}", p.speed);
        // 8 BPM apart: over a 6 BPM limit (a plain fade), within a 10 BPM one.
        let c = grid(120.0, 240.0, 3.0);
        let p = plan((1, Some(&a), 240.0), (2, Some(&c), 240.0), MixStyle::Filter, 6.0).unwrap();
        assert!(!p.matched);
        assert_eq!((p.speed, p.len), (1.0, FADE_SECS));
        assert!(plan((1, Some(&a), 240.0), (2, Some(&c), 240.0), MixStyle::Filter, 10.0).unwrap().matched);
        assert!(plan((1, None, 20.0), (2, None, 200.0), MixStyle::Blend, 6.0).is_none(), "too short to mix");
    }

    #[test]
    fn period_fit_ignores_jitter_and_skips() {
        // 128 BPM with +-15 ms jitter and two missed beats.
        let p = 60.0 / 128.0;
        let beats: Vec<f32> = (0..200)
            .filter(|&i| i != 50 && i != 120)
            .map(|i| (1.0 + i as f64 * p + 0.015 * ((i * 7919) % 13) as f64 / 6.0 - 0.015) as f32)
            .collect();
        let got = fit_period(&beats, 0.0, 200.0).unwrap();
        assert!((got - p).abs() < 2e-4, "{got} vs {p}");
    }

    #[test]
    fn kicks_line_up() {
        // A kick every 0.5 s; the incoming one's grid is off by 0.23 s.
        let rate = 22050u32;
        let kicks = |offset: f64, secs: f64| -> Vec<f32> {
            let n = (secs * rate as f64) as usize;
            (0..n)
                .map(|i| {
                    let t = i as f64 / rate as f64 - offset;
                    let ph = t.rem_euclid(0.5);
                    ((ph * 60.0 * std::f64::consts::TAU).sin() * (-ph * 30.0).exp()) as f32
                })
                .collect()
        };
        let out = kick_curve(&kicks(0.0, 8.0), rate);
        let inn = kick_curve(&kicks(0.23, 10.0), rate);
        // `inn` starts 1 s before the entry point; kicks at 1.23, 1.73, ... in its time.
        let shift = align_kicks(&out, &inn, 1.0, 1.0, 0.3).unwrap();
        assert!((shift - 0.23).abs() < 0.011, "{shift}");
    }

    /// The bass cut really cuts the bass, and leaves the song untouched when
    /// the bass is all there.
    #[test]
    fn bass_cut_removes_the_kick() {
        let fs = 48000.0f32;
        let gain = |f: f32, g: f32| -> f32 {
            let mut c = Cut::new(fs);
            let (mut peak_in, mut peak_out) = (0.0f32, 0.0f32);
            for i in 0..(fs as usize) {
                let x = (std::f32::consts::TAU * f * i as f32 / fs).sin();
                let y = c.bass(x, g);
                if i > fs as usize / 2 {
                    peak_in = peak_in.max(x.abs());
                    peak_out = peak_out.max(y.abs());
                }
            }
            20.0 * (peak_out / peak_in).log10()
        };
        for f in [50.0, 60.0, 100.0, 1000.0, 5000.0] {
            println!("{f} Hz: cut {:+.1} dB, half {:+.1} dB, full {:+.1} dB", gain(f, 0.0), gain(f, 0.5), gain(f, 1.0));
        }
        assert!(gain(60.0, 0.0) < -30.0, "a 60 Hz kick is gone");
        assert!(gain(100.0, 0.0) < -10.0);
        assert!(gain(120.0, 0.0) < 0.0, "nothing in the bass is boosted");
        assert!(gain(1000.0, 0.0).abs() < 0.5, "the rest is untouched");
        for f in [50.0, 120.0, 1000.0] {
            assert!(gain(f, 1.0).abs() < 0.01, "with the bass all there, the song itself");
        }
    }

    /// A plain fade is equal-power: never both songs at full.
    #[test]
    fn plain_fade_never_stacks_both_songs() {
        let mut m = Mixer::new(1000, 250, MixStyle::Blend, 48000, true, 1.0);
        for i in 0..1000 {
            let (l, _) = m.frame((0.5, 0.5), (0.0, 0.0));
            let (r, _) = {
                let t = i as f64 / 1000.0;
                (((t * std::f64::consts::FRAC_PI_2).sin() * 0.5) as f32, 0.0)
            };
            let g_out = l / 0.5;
            let g_in = r / 0.5;
            assert!((g_out * g_out + g_in * g_in - 1.0).abs() < 1e-3, "equal power at {i}");
            assert!(!(g_out > 0.8 && g_in > 0.8));
        }
    }

    #[test]
    fn mixer_ends_on_the_untouched_incoming_song() {
        let mut m = Mixer::new(48000, 12000, MixStyle::Filter, 48000, false, 1.0);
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

    /// Real songs: JB_MIX="out|in" (more pairs separated by ;). Plans the mix,
    /// renders the incoming song through the lane as the engine would, and checks
    /// the kicks stay together from the start of the overlap to its end.
    #[test]
    #[ignore = "set JB_MIX to out|in[;out|in...]"]
    fn real_mix_stays_on_the_beat() {
        use std::path::Path;
        let pairs = std::env::var("JB_MIX").expect("JB_MIX");
        for pair in pairs.split(';') {
            let (pa, pb) = pair.split_once('|').unwrap();
            let (pa, pb) = (Path::new(pa), Path::new(pb));
            let (a, b) = (crate::analysis::analyse_file(pa).unwrap(), crate::analysis::analyse_file(pb).unwrap());
            let dur = |a: &Analysis| a.beats.last().copied().unwrap_or(0.0) as f64 + 2.0;
            let Some((plan, check)) =
                plan_checked((1, Some(&a), dur(&a), pa), (2, Some(&b), dur(&b), pb), MixStyle::Blend, 6.0)
            else {
                continue;
            };
            println!(
                "{} BPM -> {} BPM: speed {:.4}, out at {:.2}s, in at {:.3}s ({check:?}), {:.1}s overlap, matched {} {}",
                a.bpm, b.bpm, plan.speed, plan.out_at, plan.in_at, plan.len, plan.matched, plan.why
            );
            if !plan.matched {
                continue;
            }
            let shifts = kick_offsets(&plan, pa, pb).expect("decode");
            println!("   kick offset (ms) at start / middle / end of the overlap: {shifts:?}");
            // Drift grows steadily; one odd window is a fill or a break.
            let off = shifts.iter().flatten().filter(|s| s.abs() > 15.0).count();
            assert!(off <= 1, "kicks apart: {shifts:?}");
        }
    }

    #[test]
    /// A real song through the lane at normal speed against the same audio
    /// plainly resampled: how far apart are they, overall and in the bass?
    /// JB_FILE: a song. cargo test --release --lib lane_vs_plain -- --ignored --nocapture
    #[ignore = "needs JB_FILE"]
    fn lane_vs_plain() {
        use rubato::FftFixedIn;
        for path in std::env::var("JB_FILE").expect("JB_FILE").split('|') {
        let (src, x) = crate::engine::decode_clip(std::path::Path::new(&path), 60.0, 20.0).unwrap();
        println!("{}", std::path::Path::new(path).file_name().unwrap().to_string_lossy());
        for orate in [48000u32] {
            for speed in [1.0f64, 0.99, 1.01, 1.03, 0.97] {
                // Plain: the engine's resampler, delay removed.
                let plain: Vec<f32> = if src == orate {
                    x.clone()
                } else {
                    let mut rs = FftFixedIn::<f32>::new(src as usize, orate as usize, 1024, 2, 1).unwrap();
                    let mut o = Vec::new();
                    for c in x.chunks(1024).filter(|c| c.len() == 1024) {
                        o.extend(rs.process(&[c.to_vec()], None).unwrap()[0].clone());
                    }
                    o[rs.output_delay()..].to_vec()
                };
                let mut lane = Lane::new(src, orate, speed).unwrap();
                let mut o = [Vec::new(), Vec::new()];
                for c in x.chunks(1000) {
                    lane.push(c, c, &mut o);
                }
                let laned: Vec<f32> = o[0][lane.delay()..].to_vec();
                // Compare on the plain timeline: lane sample k is song time k*speed.
                let lag_of = |f: &dyn Fn(&[f32]) -> Vec<f32>| -> f64 {
                    let (p, l) = (f(&plain), f(&laned));
                    let mut best = (f64::MIN, 0i64);
                    let r = (orate / 50) as i64;
                    for lag in -r..=r {
                        let mut s = 0.0;
                        for k in (orate as usize..p.len().min(orate as usize * 15)).step_by(3) {
                            let j = (k as f64 / speed) as i64 + lag;
                            if j >= 0 && (j as usize) < l.len() {
                                s += p[k] as f64 * l[j as usize] as f64;
                            }
                        }
                        if s > best.0 {
                            best = (s, lag);
                        }
                    }
                    best.1 as f64 * 1000.0 / orate as f64
                };
                let low = |v: &[f32]| -> Vec<f32> {
                    let mut b = Biquad::default();
                    b.set(orate as f32, 120.0, 0.707, false);
                    let mut c = b;
                    v.iter().map(|&s| { let y = b.run(s); c.run(y) }).collect()
                };
                // The kick envelope: bass loudness, smoothed (phase-blind).
                let env = |v: &[f32]| -> Vec<f32> {
                    let b = low(v);
                    let a = 1.0 - (-std::f32::consts::TAU * 30.0 / orate as f32).exp();
                    let mut y = 0.0f32;
                    let e: Vec<f32> = b.iter().map(|&s| { y += a * (s.abs() - y); y }).collect();
                    // Rises only: where kicks start.
                    let mut prev = 0.0f32;
                    e.iter().map(|&x| { let d = (x - prev).max(0.0); prev = x; d }).collect()
                };
                // The filters delay both the same, so their lag cancels.
                println!(
                    "{src}->{orate} x{speed}: lane vs plain {:+.2} ms waveform, {:+.2} ms kick envelope (positive: lane late)",
                    lag_of(&|v: &[f32]| v.to_vec()),
                    lag_of(&env)
                );
            }
        }
        }
    }

    #[test]
    fn lane_keeps_time_and_reports_its_delay() {
        for (src, orate, speed) in [
            (44100u32, 48000u32, 1.05f64),
            (48000, 48000, 0.95),
            (44100, 44100, 1.0),
            (44100, 44100, 0.98),
            (48000, 44100, 1.02),
            (96000, 44100, 1.0),
            (44100, 96000, 0.97),
        ] {
            let mut lane = Lane::new(src, orate, speed).unwrap();
            // A click at 1 s into 3 s of silence.
            let mut x = vec![0.0f32; src as usize * 3];
            x[src as usize] = 1.0;
            let mut out = [Vec::new(), Vec::new()];
            for c in x.chunks(1000) {
                lane.push(c, c, &mut out);
            }
            let expect = 3.0 * orate as f64 / speed;
            let got = out[0].len() as f64;
            assert!((got - expect).abs() < orate as f64 * 0.2, "{got} vs {expect}");
            // The click comes out 1/speed seconds after the delay.
            let peak = out[0].iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
            let want = lane.delay() as f64 + orate as f64 / speed;
            println!("{src}->{orate} x{speed}: click {:+.2} ms from the reported delay", (peak as f64 - want) * 1000.0 / orate as f64);
            assert!((peak as f64 - want).abs() < orate as f64 * 0.004, "click at {peak}, expected {want} ({src}->{orate}, speed {speed})");
        }
    }
}
