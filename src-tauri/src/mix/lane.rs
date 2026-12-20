use crate::stretch::Stretch;
use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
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
            Some(
                SincFixedIn::<f32>::new(
                    out_rate as f64 / src_rate as f64,
                    1.0,
                    params,
                    RS_CHUNK,
                    2,
                )
                .ok()?,
            )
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
        self.speed = if (self.step > 0.0 && next >= self.target)
            || (self.step < 0.0 && next <= self.target)
        {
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
