//! Loudness levelling: each song's integrated loudness (EBU R128 / ITU-R
//! BS.1770: K-weighted, 400 ms blocks, absolute and relative gates) and
//! sample peak, measured once and stored, so every song can be played at
//! the same perceived level without clipping.

use anyhow::Result;
use std::path::Path;

/// The level songs are brought to (LUFS). Below streaming's -14 so quiet,
/// older masters (peaks already near full scale) can be met without clipping.
pub const TARGET_LUFS: f32 = -16.0;
/// Most a song is turned up or down (dB).
const MAX_BOOST_DB: f32 = 10.0;
const MAX_CUT_DB: f32 = 15.0;
/// Room left under full scale after a boost (dB).
const PEAK_ROOM_DB: f32 = 0.5;

/// One second-order filter section (direct form I).
#[derive(Clone, Copy, Default)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    x: [f64; 2],
    y: [f64; 2],
}

impl Biquad {
    fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.b[1] * self.x[0] + self.b[2] * self.x[1]
            - self.a[0] * self.y[0]
            - self.a[1] * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

/// The K-weighting curve (a high shelf, then a high-pass) at any sample
/// rate, from the BS.1770 filter's analogue prototype.
fn k_weighting(rate: u32) -> [Biquad; 2] {
    let fs = rate as f64;
    let shelf = {
        let (f0, g, q) = (1681.974450955533, 3.999843853973347, 0.7071752369554196);
        let k = (std::f64::consts::PI * f0 / fs).tan();
        let vh = 10f64.powf(g / 20.0);
        let vb = vh.powf(0.4996667741545416);
        let a0 = 1.0 + k / q + k * k;
        Biquad {
            b: [
                (vh + vb * k / q + k * k) / a0,
                2.0 * (k * k - vh) / a0,
                (vh - vb * k / q + k * k) / a0,
            ],
            a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
            ..Default::default()
        }
    };
    let high_pass = {
        let (f0, q) = (38.13547087602444, 0.5003270373238773);
        let k = (std::f64::consts::PI * f0 / fs).tan();
        let a0 = 1.0 + k / q + k * k;
        Biquad {
            b: [1.0, -2.0, 1.0],
            a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
            ..Default::default()
        }
    };
    [shelf, high_pass]
}

/// Measures one song, fed interleaved blocks as they're decoded.
pub struct Meter {
    filters: Vec<[Biquad; 2]>,
    /// K-weighted energy (summed over channels) of each 100 ms step.
    steps: Vec<f64>,
    acc: f64,
    in_step: usize,
    step_len: usize,
    peak: f32,
}

impl Meter {
    pub fn new(rate: u32, channels: usize) -> Self {
        Meter {
            filters: vec![k_weighting(rate); channels],
            steps: Vec::new(),
            acc: 0.0,
            in_step: 0,
            step_len: (rate as usize / 10).max(1),
            peak: 0.0,
        }
    }

    pub fn push(&mut self, samples: &[f32]) {
        let ch = self.filters.len();
        for frame in samples.chunks_exact(ch) {
            for (x, f) in frame.iter().zip(self.filters.iter_mut()) {
                self.peak = self.peak.max(x.abs());
                let shelved = f[0].run(*x as f64);
                let y = f[1].run(shelved);
                self.acc += y * y; // surround channels would be weighted; stereo is 1.0
            }
            self.in_step += 1;
            if self.in_step == self.step_len {
                self.steps.push(self.acc / self.step_len as f64);
                self.acc = 0.0;
                self.in_step = 0;
            }
        }
    }

    /// Integrated loudness (LUFS) and sample peak (linear); None for silence
    /// or a song shorter than one 400 ms block.
    pub fn finish(&self) -> Option<(f32, f32)> {
        let lufs = |e: f64| -0.691 + 10.0 * e.log10();
        // 400 ms blocks overlapping by 75%: four 100 ms steps each.
        let blocks: Vec<f64> = self
            .steps
            .windows(4)
            .map(|w| w.iter().sum::<f64>() / 4.0)
            .collect();
        let loud: Vec<f64> = blocks
            .iter()
            .copied()
            .filter(|&e| e > 0.0 && lufs(e) > -70.0)
            .collect();
        if loud.is_empty() {
            return None;
        }
        let relative = lufs(loud.iter().sum::<f64>() / loud.len() as f64) - 10.0;
        let gated: Vec<f64> = loud.into_iter().filter(|&e| lufs(e) > relative).collect();
        let mean = gated.iter().sum::<f64>() / gated.len().max(1) as f64;
        Some((lufs(mean) as f32, self.peak))
    }
}

/// Measure a song's loudness and peak by decoding it.
pub fn measure(path: &Path) -> Result<Option<(f32, f32)>> {
    let mut meter: Option<Meter> = None;
    crate::analysis::for_each_block(path, |rate, ch, samples| {
        meter
            .get_or_insert_with(|| Meter::new(rate, ch))
            .push(samples);
    })?;
    Ok(meter.and_then(|m| m.finish()))
}

/// The gain (linear) that brings a song to the target level, held back so
/// its peaks stay under full scale.
pub fn gain_for(lufs: f32, peak: f32) -> f32 {
    let mut db = (TARGET_LUFS - lufs).clamp(-MAX_CUT_DB, MAX_BOOST_DB);
    if peak > 0.0 {
        let room = -20.0 * peak.log10() - PEAK_ROOM_DB;
        db = db.min(room.max(0.0));
    }
    10f32.powf(db / 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, secs: f32, amp: f32, hz: f32) -> Vec<f32> {
        let n = (rate as f32 * secs) as usize;
        (0..n)
            .flat_map(|i| {
                let v = amp * (2.0 * std::f32::consts::PI * hz * i as f32 / rate as f32).sin();
                [v, v]
            })
            .collect()
    }

    /// EBU Tech 3341, case 1: a stereo 1 kHz sine at -23 dBFS reads -23 LUFS.
    #[test]
    fn reference_tone_reads_minus_23() {
        for rate in [44_100, 48_000] {
            let mut m = Meter::new(rate, 2);
            m.push(&sine(rate, 20.0, 10f32.powf(-23.0 / 20.0), 1000.0));
            let (l, p) = m.finish().unwrap();
            assert!((l + 23.0).abs() < 0.1, "{rate} Hz: {l} LUFS");
            assert!((p - 10f32.powf(-23.0 / 20.0)).abs() < 1e-3);
        }
    }

    /// EBU Tech 3341, case 3: -36, -23, -36 dBFS for 10, 60, 10 s reads -23
    /// (the quiet stretches fall under the relative gate).
    #[test]
    fn quiet_stretches_are_gated_out() {
        let rate = 48_000;
        let a = |db: f32| 10f32.powf(db / 20.0);
        let mut m = Meter::new(rate, 2);
        m.push(&sine(rate, 10.0, a(-36.0), 1000.0));
        m.push(&sine(rate, 60.0, a(-23.0), 1000.0));
        m.push(&sine(rate, 10.0, a(-36.0), 1000.0));
        let (l, _) = m.finish().unwrap();
        assert!((l + 23.0).abs() < 0.1, "{l} LUFS");
    }

    #[test]
    fn silence_has_no_loudness() {
        let mut m = Meter::new(44_100, 2);
        m.push(&vec![0.0; 44_100 * 4]);
        assert!(m.finish().is_none());
    }

    #[test]
    fn gain_meets_the_target_without_clipping() {
        // A loud master is turned down to the target.
        assert!((20.0 * gain_for(-8.0, 1.0).log10() + 8.0).abs() < 0.01);
        // A quiet one with headroom is turned up to the target...
        assert!((20.0 * gain_for(-22.0, 0.25).log10() - 6.0).abs() < 0.01);
        // ...but not past full scale.
        let g = gain_for(-22.0, 0.9);
        assert!(g * 0.9 <= 10f32.powf(-PEAK_ROOM_DB / 20.0) + 1e-4);
        // Never turned down for lack of headroom.
        assert!(gain_for(-17.0, 1.0) >= 1.0 - 1e-6);
    }
}
