//! Album art cache: 512px JPEG thumbnails named by content hash, plus the two
//! "stage lighting" colours extracted from each cover. Served to the WebView
//! through the `art://` URI scheme so no image bytes cross the IPC bridge.

use anyhow::Result;
use image::{DynamicImage, GenericImageView, imageops::FilterType};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub type Colors = [String; 2];

/// FNV-1a 64: stable across builds, so cache file names survive upgrades.
pub fn hash(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}{:08x}", bytes.len() as u32)
}

pub struct ArtCache {
    dir: PathBuf,
    // hash -> colours; avoids re-decoding the same cover for every track of an album
    seen: Mutex<HashMap<String, Option<Colors>>>,
}

impl ArtCache {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            seen: Mutex::new(HashMap::new()),
        }
    }

    pub fn path_for(&self, hash: &str) -> PathBuf {
        self.dir.join(format!("{hash}.jpg"))
    }

    /// Make sure the thumbnail for these cover bytes exists; return (hash, colours).
    pub fn ensure(&self, bytes: &[u8]) -> Option<(String, Colors)> {
        let h = hash(bytes);
        if let Some(c) = self.seen.lock().unwrap().get(&h) {
            return c.clone().map(|c| (h, c));
        }
        let res = self.build(&h, bytes).ok();
        self.seen.lock().unwrap().insert(h.clone(), res.clone());
        res.map(|c| (h, c))
    }

    fn build(&self, h: &str, bytes: &[u8]) -> Result<Colors> {
        let out = self.path_for(h);
        let thumb = if out.exists() {
            let t = image::open(&out)?;
            if looks_truncated(&t) {
                let _ = std::fs::remove_file(&out);
                anyhow::bail!("damaged image");
            }
            t
        } else {
            let img = image::load_from_memory(bytes)?;
            if looks_truncated(&img) {
                anyhow::bail!("damaged image");
            }
            let t = img.resize(512, 512, FilterType::Triangle);
            let tmp = out.with_extension("tmp");
            t.to_rgb8()
                .save_with_format(&tmp, image::ImageFormat::Jpeg)?;
            std::fs::rename(&tmp, &out)?;
            t
        };
        Ok(colors(&thumb))
    }
}

/// A JPEG that was cut off decodes with the missing part filled in flat
/// mid-grey (128,128,128). Treat a cover whose bottom quarter is entirely
/// that grey as damaged.
pub fn looks_truncated(img: &DynamicImage) -> bool {
    let (w, h) = img.dimensions();
    if w < 8 || h < 8 {
        return false;
    }
    (h - h / 4..h).all(|y| {
        (0..w).all(|x| {
            img.get_pixel(x, y).0[..3]
                .iter()
                .all(|&c| c.abs_diff(128) <= 2)
        })
    })
}

/// Cached covers that are damaged (see `looks_truncated`). Deletes them and
/// returns their hashes.
pub fn sweep_damaged(dir: &std::path::Path) -> Vec<String> {
    let mut bad = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("jpg") {
            continue;
        }
        if image::open(&p).is_ok_and(|img| looks_truncated(&img)) {
            if let Some(h) = p.file_stem().and_then(|s| s.to_str()) {
                bad.push(h.to_string());
            }
            let _ = std::fs::remove_file(&p);
        }
    }
    bad
}

/// Pick the two most vivid, distinct hues in the cover.
fn colors(img: &DynamicImage) -> Colors {
    let small = img.resize_exact(24, 24, FilterType::Triangle);
    // 12 hue buckets weighted by saturation * value
    let mut w = [0f32; 12];
    let mut acc = [[0f32; 3]; 12];
    for (_, _, p) in small.pixels() {
        let [r, g, b, _] = p.0;
        let (h, s, v) = hsv(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
        let weight = s * v * v;
        if weight < 0.02 {
            continue;
        }
        let i = ((h / 30.0) as usize).min(11);
        w[i] += weight;
        acc[i][0] += r as f32 * weight;
        acc[i][1] += g as f32 * weight;
        acc[i][2] += b as f32 * weight;
    }
    let mut order: Vec<usize> = (0..12).collect();
    order.sort_by(|a, b| w[*b].total_cmp(&w[*a]));
    let pick = |i: usize| -> [f32; 3] {
        if w[i] <= 0.0 {
            return [139.0, 92.0, 246.0]; // violet fallback for greyscale covers
        }
        [acc[i][0] / w[i], acc[i][1] / w[i], acc[i][2] / w[i]]
    };
    let first = order[0];
    let second = order[1..]
        .iter()
        .copied()
        .find(|i| w[*i] > w[first] * 0.08 && hue_dist(*i, first) >= 2);
    let a = vivid(pick(first));
    let b = match second {
        Some(i) => vivid(pick(i)),
        None => shift(a, 0.55),
    };
    [hex(a), hex(b)]
}

fn hue_dist(a: usize, b: usize) -> usize {
    let d = a.abs_diff(b);
    d.min(12 - d)
}

fn hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let s = if max == 0.0 { 0.0 } else { d / max };
    (h, s, max)
}

/// Lift dull/dark colours so they read as light on the indigo background.
fn vivid(c: [f32; 3]) -> [f32; 3] {
    let max = c[0].max(c[1]).max(c[2]).max(1.0);
    let k = (235.0 / max).max(1.0);
    [c[0] * k, c[1] * k, c[2] * k].map(|x| x.min(255.0))
}

fn shift(c: [f32; 3], k: f32) -> [f32; 3] {
    [c[2] * k + 40.0, c[0] * k, c[1] * k + 60.0].map(|x| x.min(255.0))
}

fn hex(c: [f32; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0] as u8, c[1] as u8, c[2] as u8)
}

/// Look for a cover image next to the audio files (cover.jpg, folder.jpg, …).
pub fn folder_cover(dir: &Path) -> Option<PathBuf> {
    const NAMES: [&str; 5] = ["cover", "folder", "front", "album", "albumart"];
    let entries = std::fs::read_dir(dir).ok()?;
    let mut best: Option<(usize, PathBuf)> = None;
    for e in entries.flatten() {
        let p = e.path();
        let ext = p
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or("")
            .to_lowercase();
        if !matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp") {
            continue;
        }
        let stem = p
            .file_stem()
            .and_then(|x| x.to_str())
            .unwrap_or("")
            .to_lowercase();
        if let Some(rank) = NAMES.iter().position(|n| stem == *n) {
            if best.as_ref().is_none_or(|(r, _)| rank < *r) {
                best = Some((rank, p));
            }
        }
    }
    best.map(|(_, p)| p)
}
