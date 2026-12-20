//! Tempo change without pitch change (the DJ mixer's key lock), by
//! Signalsmith Stretch, vendored under vendor/signalsmith and built by build.rs.

use std::os::raw::c_int;

#[repr(C)]
struct Raw {
    _p: [u8; 0],
}

unsafe extern "C" {
    fn jb_stretch_new(channels: c_int, rate: f32) -> *mut Raw;
    fn jb_stretch_free(s: *mut Raw);
    fn jb_stretch_input_latency(s: *const Raw) -> c_int;
    fn jb_stretch_output_latency(s: *const Raw) -> c_int;
    fn jb_stretch_process(
        s: *mut Raw,
        inp: *const *const f32,
        in_len: c_int,
        out: *const *mut f32,
        out_len: c_int,
    );
    fn jb_stretch_flush(s: *mut Raw, out: *const *mut f32, out_len: c_int);
}

/// A stereo time-stretcher.
pub struct Stretch {
    s: *mut Raw,
}

// The C++ object is only ever used from one thread at a time (owned by the decoder).
unsafe impl Send for Stretch {}

impl Stretch {
    pub fn new(rate: u32) -> Self {
        Self {
            s: unsafe { jb_stretch_new(2, rate as f32) },
        }
    }

    /// Frames held back at the input and at the output.
    pub fn latency(&self) -> (usize, usize) {
        unsafe {
            (
                jb_stretch_input_latency(self.s).max(0) as usize,
                jb_stretch_output_latency(self.s).max(0) as usize,
            )
        }
    }

    /// Stretch `l`/`r` into exactly `out_len` frames, appended to `out`.
    pub fn process(&mut self, l: &[f32], r: &[f32], out_len: usize, out: &mut [Vec<f32>; 2]) {
        let n = l.len().min(r.len());
        let (a, b) = (out[0].len(), out[1].len());
        out[0].resize(a + out_len, 0.0);
        out[1].resize(b + out_len, 0.0);
        let inp = [l.as_ptr(), r.as_ptr()];
        let o = [out[0][a..].as_mut_ptr(), out[1][b..].as_mut_ptr()];
        unsafe {
            jb_stretch_process(
                self.s,
                inp.as_ptr(),
                n as c_int,
                o.as_ptr(),
                out_len as c_int,
            )
        };
    }

    /// The tail still inside (the input has ended), appended to `out`.
    pub fn flush(&mut self, out: &mut [Vec<f32>; 2]) {
        let n = self.latency().1;
        let (a, b) = (out[0].len(), out[1].len());
        out[0].resize(a + n, 0.0);
        out[1].resize(b + n, 0.0);
        let o = [out[0][a..].as_mut_ptr(), out[1][b..].as_mut_ptr()];
        unsafe { jb_stretch_flush(self.s, o.as_ptr(), n as c_int) };
    }
}

impl Drop for Stretch {
    fn drop(&mut self) {
        unsafe { jb_stretch_free(self.s) }
    }
}
