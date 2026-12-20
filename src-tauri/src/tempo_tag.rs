//! Tempos saved into music files, so other JukeBox copies (and DJ apps) can
//! skip measuring them.
//!
//! Two entries: our own `JUKEBOX_BPM` ("126.82 c5.25 v3": BPM, confidence and
//! analysis version), which is what JukeBox trusts when it reads a file, and
//! the standard BPM tag, written only where the file has none. MP3 (ID3v2,
//! kept at the version it was) and FLAC (Vorbis comments) only.
//!
//! Music files are precious, so a write is staged in memory first and only
//! committed if the audio is byte-for-byte unchanged and every tag entry and
//! picture the file had is still there. If the new tag fits where the old one
//! was, only the changed bytes are written; if the file has to grow, the new
//! file is written beside the old one and renamed over it, so an interrupted
//! write (a dropped Wi-Fi link to a NAS) leaves the original as it was.

use anyhow::{Context, Result, anyhow, bail};
use lofty::config::{ParseOptions, ParsingMode, WriteOptions};
use lofty::file::AudioFile;
use lofty::flac::FlacFile;
use lofty::id3::v2::{ExtendedTextFrame, Frame, FrameId, Id3v2Tag, Id3v2Version, TextInformationFrame};
use lofty::io::{Length, Truncate};
use lofty::mpeg::MpegFile;
use lofty::ogg::{OggPictureStorage, VorbisComments};
use lofty::tag::TagExt;
use lofty::TextEncoding;
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Our entry's name (an ID3v2 TXXX description, or a Vorbis comment key).
pub const KEY: &str = "JUKEBOX_BPM";

/// Formats tempos are saved to.
pub fn writable(path: &str) -> bool {
    if crate::plex::is_plex(path) || path.contains("#cue=") {
        return false;
    }
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    matches!(ext.as_str(), "mp3" | "flac")
}

/// Our entry's text.
pub fn format(bpm: f32, confidence: f32, version: u32) -> String {
    format!("{bpm:.2} c{confidence:.2} v{version}")
}

/// BPM, confidence and analysis version from our entry's text.
/// The tempo for the standard BPM tag: a half- or double-time reading folded
/// into 75-180 (a 64 is a 128 track; an 82 hip-hop song or a 174 drum & bass
/// track stays as it is).
pub fn dj_bpm(mut bpm: f32) -> f32 {
    if bpm <= 0.0 {
        return bpm;
    }
    while bpm < 75.0 {
        bpm *= 2.0;
    }
    while bpm >= 180.0 {
        bpm /= 2.0;
    }
    bpm
}

/// The standard BPM text as written for MP3 (whole numbers) or FLAC.
fn std_text(bpm: f32, flac: bool) -> String {
    if flac { format!("{bpm:.2}") } else { format!("{}", bpm.round() as u32) }
}

/// Standard BPM texts JukeBox may have written along with an earlier entry:
/// a BPM tag holding one of these is ours to correct.
fn ours_std(entry: &str, flac: bool) -> Vec<String> {
    parse(entry).map_or(Vec::new(), |(b, _, _)| vec![std_text(b, flac), std_text(dj_bpm(b), flac)])
}

pub fn parse(s: &str) -> Option<(f32, f32, u32)> {
    let mut it = s.split_whitespace();
    let bpm = it.next()?.parse().ok()?;
    let conf = it.next()?.strip_prefix('c')?.parse().ok()?;
    let ver = it.next()?.strip_prefix('v')?.parse().ok()?;
    Some((bpm, conf, ver))
}

/// Save a tempo into the file. `standard` also fills in the standard BPM tag
/// if the file has none (left out for an unsure measurement). Returns false if
/// the file already held exactly this.
///
/// Returns the file's new modified time (seconds) and size if it was written,
/// None if it already held exactly this.
/// `standard` is the tempo for the standard BPM tag (filled in only if the
/// file has none; None for an unsure measurement): the DJ-range tempo, where
/// `bpm` may be the half or double time the beat grid uses.
pub fn write(path: &Path, bpm: f32, confidence: f32, version: u32, standard: Option<f32>) -> Result<Option<(i64, i64)>> {
    let file = OpenOptions::new().read(true).write(true).open(path).with_context(|| format!("open {}", path.display()))?;
    // Every handle on the file is closed before it's replaced (a NAS refuses
    // to rename over an open file).
    match prepare(file, path, bpm, confidence, version, standard)? {
        None => Ok(None),
        Some(ov) => ov.commit(path).map(Some),
    }
}

/// What saving a tempo would do, without writing (the file is opened read-only).
#[cfg(test)]
fn trial(path: &Path, bpm: f32, confidence: f32, version: u32, standard: Option<f32>) -> Result<Outcome> {
    let file = File::open(path)?;
    Ok(match prepare(file, path, bpm, confidence, version, standard)? {
        None => Outcome::Same,
        Some(mut ov) => {
            if ov.in_place() {
                Outcome::InPlace
            } else {
                Outcome::Rewritten
            }
        }
    })
}

/// What a write did (or, in a trial, would do).
#[cfg(test)]
#[derive(Debug, PartialEq)]
enum Outcome {
    Same,
    InPlace,
    Rewritten,
}

/// The checked new file, staged in memory: None if nothing needs changing.
/// Takes the file so that only the returned overlay's handle stays open.
fn prepare(file: File, path: &Path, bpm: f32, confidence: f32, version: u32, standard: Option<f32>) -> Result<Option<Overlay>> {
    let ours = format(bpm, confidence, version);
    // From here `bpm` is only the standard tag's.
    let (bpm, standard) = (standard.unwrap_or(bpm), standard.is_some());
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    let done = |ov: Overlay| -> Result<Option<Overlay>> { Ok(Some(ov)) };
    if ext == "mp3" {
        // Best: our frames put into the tag's spare space, every other frame
        // left byte for byte as it was.
        let mut ov = Overlay::new(file.try_clone()?)?;
        match raw::edit(&mut ov, &ours, bpm, standard)? {
            raw::Outcome::Same => return Ok(None),
            raw::Outcome::Staged => return done(ov),
            raw::Outcome::NoRoom => {}
        }
    }
    let edit = match ext.as_str() {
        "mp3" => Edit::mp3(&mut Overlay::new(file.try_clone()?)?, &ours, bpm, standard)?,
        "flac" => Edit::flac(&mut Overlay::new(file.try_clone()?)?, &ours, bpm, standard)?,
        _ => bail!("not a format tempos are saved to"),
    };
    let Some(edit) = edit else { return Ok(None) };
    // Fit the new tag into the old one's space where possible (only the
    // changed bytes are then written): measure it with no padding, then pad it
    // out to the original length.
    let orig_len = Overlay::new(file.try_clone()?)?.orig_len;
    let mut ov = Overlay::new(file.try_clone()?)?;
    edit.apply(&mut ov, Some(0))?;
    let spare = orig_len as i64 - ov.len as i64;
    for pad in [spare, spare - 4] {
        if pad < 0 || pad > 1 << 20 {
            continue;
        }
        let mut ov = Overlay::new(file.try_clone()?)?;
        edit.apply(&mut ov, Some(pad as u32))?;
        if ov.len == orig_len {
            edit.check(&mut ov, &ours)?;
            return done(ov);
        }
    }
    // FLAC: lofty keeps the old padding block whole; take what the tag grew
    // by out of it instead.
    let mut ov = Overlay::new(file.try_clone()?)?;
    edit.apply(&mut ov, None)?;
    if matches!(edit, Edit::Flac { .. }) && ov.len > orig_len {
        let mut bytes = ov.contents()?;
        if shrink_flac_padding(&mut bytes, (ov.len - orig_len) as usize) {
            let mut fit = Overlay::new(file.try_clone()?)?;
            fit.write_all(&bytes)?;
            fit.truncate(bytes.len() as u64)?;
            edit.check(&mut fit, &ours)?;
            return done(fit);
        }
    }
    // It has to grow: written beside the old file and renamed over it.
    edit.check(&mut ov, &ours)?;
    done(ov)
}

/// Take `by` bytes out of a FLAC's trailing padding block, if it has room.
fn shrink_flac_padding(b: &mut Vec<u8>, by: usize) -> bool {
    if Vec::len(b) < 4 || b[..4] != *b"fLaC" {
        return false; // (a leading ID3v2 tag: leave it to the slow path)
    }
    let mut at = 4;
    loop {
        if at + 4 > Vec::len(b) {
            return false;
        }
        let (last, kind) = (b[at] & 0x80 != 0, b[at] & 0x7f);
        let len = ((b[at + 1] as usize) << 16) | ((b[at + 2] as usize) << 8) | b[at + 3] as usize;
        if last {
            if kind != 1 || len < by {
                return false;
            }
            let n = len - by;
            b[at + 1..at + 4].copy_from_slice(&(n as u32).to_be_bytes()[1..]);
            let body = at + 4;
            b.drain(body + n..body + len);
            return true;
        }
        at += 4 + len;
    }
}

/// The tag a file will have, and what it had (to check nothing is lost).
enum Edit {
    /// `fixed`: a BPM tag JukeBox wrote earlier is corrected.
    Mp3 { before: Option<Id3v2Tag>, tag: Id3v2Tag, v23: bool, fixed: bool },
    Flac { before: Option<VorbisComments>, pics_before: usize, file: Box<FlacFile>, fixed: bool },
}

/// Strict: a frame lofty can't read would be dropped on writing.
fn parse_opts() -> ParseOptions {
    ParseOptions::new().parsing_mode(ParsingMode::Strict).read_properties(false).read_cover_art(true)
}

impl Edit {
    fn mp3(ov: &mut Overlay, ours: &str, bpm: f32, standard: bool) -> Result<Option<Edit>> {
        let mf = MpegFile::read_from(ov, parse_opts()).context("read tags")?;
        let before = mf.id3v2().cloned();
        let mut tag = before.clone().unwrap_or_default();
        let tbpm = FrameId::Valid("TBPM".into());
        let fixed = standard
            && tag.get_user_text(KEY).is_some_and(|old| {
                tag.get_text(&tbpm).is_some_and(|t| t != std_text(bpm, false) && ours_std(old, false).iter().any(|o| o == t))
            });
        if fixed {
            let _ = tag.remove(&tbpm).count();
        }
        if tag.get_user_text(KEY) == Some(ours) && (!standard || has_bpm_id3(&tag)) {
            return Ok(None);
        }
        // Latin-1: plain digits, and ID3v2.3 has no UTF-8.
        tag.insert(Frame::UserText(ExtendedTextFrame::new(TextEncoding::Latin1, KEY.into(), ours.into())));
        if standard && !has_bpm_id3(&tag) {
            tag.insert(Frame::Text(TextInformationFrame::new(
                FrameId::Valid("TBPM".into()),
                TextEncoding::Latin1,
                std_text(bpm, false),
            )));
        }
        let v23 = before.as_ref().is_some_and(|t| t.original_version() == Id3v2Version::V3);
        if v23 {
            // lofty writes an empty UTF-16 picture description back to ID3v2.3
            // without its byte-order mark, which no reader accepts: store such
            // a description (it's empty) as Latin-1 instead.
            let fix: Vec<Frame<'static>> = tag
                .clone()
                .into_iter()
                .filter_map(|f| match f {
                    Frame::Picture(mut p) if p.encoding != TextEncoding::Latin1 && p.picture.description().is_none_or(str::is_empty) => {
                        p.encoding = TextEncoding::Latin1;
                        Some(Frame::Picture(p))
                    }
                    _ => None,
                })
                .collect();
            if !fix.is_empty() {
                tag.retain(|f| !matches!(f, Frame::Picture(p) if p.encoding != TextEncoding::Latin1 && p.picture.description().is_none_or(str::is_empty)));
                for f in fix {
                    tag.insert(f);
                }
            }
        }
        Ok(Some(Edit::Mp3 { before, tag, v23, fixed }))
    }

    fn flac(ov: &mut Overlay, ours: &str, bpm: f32, standard: bool) -> Result<Option<Edit>> {
        let mut ff = FlacFile::read_from(ov, parse_opts()).context("read tags")?;
        let before: Option<VorbisComments> = ff.vorbis_comments().cloned();
        let pics_before = ff.pictures().len() + before.as_ref().map_or(0, |v| v.pictures().len());
        let mut vc = before.clone().unwrap_or_default();
        let fixed = standard
            && vc.get(KEY).is_some_and(|old| {
                vc.get("BPM").is_some_and(|t| t != std_text(bpm, true) && ours_std(old, true).iter().any(|o| o == t))
            });
        if fixed {
            let _ = vc.remove("BPM").count();
        }
        if vc.get(KEY) == Some(ours) && (!standard || vc.get("BPM").is_some()) {
            return Ok(None);
        }
        vc.insert(KEY.into(), ours.into());
        if standard && vc.get("BPM").is_none() {
            vc.insert("BPM".into(), std_text(bpm, true));
        }
        ff.set_vorbis_comments(vc);
        Ok(Some(Edit::Flac { before, pics_before, file: Box::new(ff), fixed }))
    }

    /// Write the new tag into the overlay.
    fn apply(&self, ov: &mut Overlay, padding: Option<u32>) -> Result<()> {
        let mut opts = WriteOptions::new();
        if let Some(p) = padding {
            opts = opts.preferred_padding(p);
        }
        ov.rewind()?;
        match self {
            Edit::Mp3 { tag, v23, .. } => tag.save_to(ov, opts.use_id3v23(*v23)).context("write tags")?,
            Edit::Flac { file, .. } => file.save_to(ov, opts).context("write tags")?,
        }
        Ok(())
    }

    /// The written file: our entry reads back, nothing else was lost, the
    /// audio is byte-for-byte the same.
    fn check(&self, ov: &mut Overlay, ours: &str) -> Result<()> {
        ov.rewind()?;
        match self {
            Edit::Mp3 { before, fixed, .. } => {
                let after = MpegFile::read_from(ov, parse_opts()).context("re-read tags")?;
                let new = after.id3v2().ok_or_else(|| anyhow!("tag missing after writing"))?;
                if new.get_user_text(KEY) != Some(ours) {
                    bail!("our entry didn't read back");
                }
                if let Some(old) = before {
                    let have: Vec<Frame<'static>> = new.clone().into_iter().collect();
                    for f in old.clone() {
                        let keep = match &f {
                            Frame::UserText(u) => u.description == KEY || new.get_user_text(&u.description) == Some(u.content.as_str()),
                            Frame::Text(_) if *fixed && f.id().as_str() == "TBPM" => true,
                            // The same picture, whatever its description's encoding.
                            Frame::Picture(p) => have.iter().any(|g| matches!(g, Frame::Picture(q) if q.picture == p.picture)),
                            _ => have.contains(&f),
                        };
                        if !keep {
                            bail!("a tag entry ({:?}) wouldn't survive", f.id());
                        }
                    }
                }
                if mp3_audio(&ov.original()?)? != mp3_audio(&ov.contents()?)? {
                    bail!("the audio would change");
                }
            }
            Edit::Flac { before, pics_before, fixed, .. } => {
                let after = FlacFile::read_from(ov, parse_opts()).context("re-read tags")?;
                let new = after.vorbis_comments().ok_or_else(|| anyhow!("tag missing after writing"))?;
                if new.get(KEY) != Some(ours) {
                    bail!("our entry didn't read back");
                }
                if let Some(old) = before {
                    let have: HashSet<(String, String)> = new.items().map(|(k, v)| (k.to_uppercase(), v.to_string())).collect();
                    for (k, v) in old.items() {
                        let ours = k.eq_ignore_ascii_case(KEY) || (*fixed && k.eq_ignore_ascii_case("BPM"));
                        if !ours && !have.contains(&(k.to_uppercase(), v.to_string())) {
                            bail!("a tag entry ({k}) wouldn't survive");
                        }
                    }
                }
                let pics_after = after.pictures().len() + new.pictures().len();
                if pics_after != *pics_before {
                    bail!("pictures would change ({pics_before} -> {pics_after})");
                }
                if flac_audio(&ov.original()?)? != flac_audio(&ov.contents()?)? {
                    bail!("the audio would change");
                }
            }
        }
        Ok(())
    }
}

fn has_bpm_id3(tag: &Id3v2Tag) -> bool {
    tag.get_text(&FrameId::Valid("TBPM".into())).is_some_and(|s| !s.trim().is_empty())
}

/// An MP3's bytes after its ID3v2 tag (the audio, and any ID3v1/APE at the end).
fn mp3_audio(b: &[u8]) -> Result<&[u8]> {
    if b.len() >= 10 && &b[..3] == b"ID3" {
        let size = b[6..10].iter().fold(0usize, |n, &x| (n << 7) | (x & 0x7f) as usize);
        let footer = if b[5] & 0x10 != 0 { 10 } else { 0 };
        let end = 10 + size + footer;
        // Some writers pad past the tag with zeros: skip them too.
        let mut start = end.min(b.len());
        while start < b.len() && b[start] == 0 {
            start += 1;
        }
        return Ok(&b[start..]);
    }
    Ok(b)
}

/// A FLAC's audio frames: everything after its metadata blocks.
fn flac_audio(b: &[u8]) -> Result<&[u8]> {
    // A leading ID3v2 tag (rare) first.
    let b = mp3_audio(b)?;
    if b.len() < 4 || &b[..4] != b"fLaC" {
        bail!("not a FLAC stream");
    }
    let mut at = 4;
    loop {
        if at + 4 > b.len() {
            bail!("metadata runs past the end");
        }
        let last = b[at] & 0x80 != 0;
        let len = ((b[at + 1] as usize) << 16) | ((b[at + 2] as usize) << 8) | b[at + 3] as usize;
        at += 4 + len;
        if last {
            return Ok(&b[at.min(b.len())..]);
        }
    }
}

const PAGE: u64 = 64 * 1024;

/// A file seen through an in-memory layer: lofty reads and writes it as if
/// it were the file, but nothing reaches the disk until `commit`.
struct Overlay {
    f: File,
    orig_len: u64,
    len: u64,
    pos: u64,
    pages: HashMap<u64, Vec<u8>>,
    dirty: HashSet<u64>,
}

impl Overlay {
    fn new(mut f: File) -> Result<Self> {
        let orig_len = f.seek(SeekFrom::End(0))?;
        Ok(Overlay { f, orig_len, len: orig_len, pos: 0, pages: HashMap::new(), dirty: HashSet::new() })
    }

    /// The original bytes of a page (zeros past the end of the file).
    fn read_original(&mut self, page: u64) -> std::io::Result<Vec<u8>> {
        let mut buf = vec![0u8; PAGE as usize];
        let start = page * PAGE;
        if start < self.orig_len {
            let n = (self.orig_len - start).min(PAGE) as usize;
            self.f.seek(SeekFrom::Start(start))?;
            self.f.read_exact(&mut buf[..n])?;
        }
        Ok(buf)
    }

    fn page(&mut self, page: u64) -> std::io::Result<&mut Vec<u8>> {
        if !self.pages.contains_key(&page) {
            let p = self.read_original(page)?;
            self.pages.insert(page, p);
        }
        Ok(self.pages.get_mut(&page).unwrap())
    }

    fn original(&mut self) -> std::io::Result<Vec<u8>> {
        let mut out = vec![0u8; self.orig_len as usize];
        self.f.seek(SeekFrom::Start(0))?;
        self.f.read_exact(&mut out)?;
        Ok(out)
    }

    fn contents(&mut self) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(self.len as usize);
        let pages = self.len.div_ceil(PAGE);
        for i in 0..pages {
            let len = self.len;
            let p = self.page(i)?;
            let n = (len - i * PAGE).min(PAGE) as usize;
            out.extend_from_slice(&p[..n]);
        }
        Ok(out)
    }

    /// Written in place: the same length, and only a small change (a tag's
    /// few bytes). A big rewrite in place could be cut off half done.
    fn in_place(&mut self) -> bool {
        if self.len != self.orig_len {
            return false;
        }
        // lofty rewrites everything after the tag, so compare with the
        // original to find what really changed.
        match self.changed_span() {
            Ok(Some((a, z))) => z - a <= 2 * PAGE,
            Ok(None) => true,
            Err(_) => false,
        }
    }

    /// First and last byte that differ from the original file.
    fn changed_span(&mut self) -> std::io::Result<Option<(u64, u64)>> {
        let mut pages: Vec<u64> = self.dirty.iter().copied().collect();
        pages.sort_unstable();
        let mut span: Option<(u64, u64)> = None;
        for i in pages {
            let orig = self.read_original(i)?;
            let new = &self.pages[&i];
            let n = (self.len.saturating_sub(i * PAGE)).min(PAGE) as usize;
            if let Some(a) = (0..n).find(|&k| orig[k] != new[k]) {
                let z = (0..n).rev().find(|&k| orig[k] != new[k]).unwrap();
                let (a, z) = (i * PAGE + a as u64, i * PAGE + z as u64);
                span = Some(span.map_or((a, z), |(s, e)| (s.min(a), e.max(z))));
            }
        }
        Ok(span)
    }

    /// Put the staged changes on disk.
    /// Returns the file's new modified time (seconds, set here rather than
    /// read back: Windows caches a network file's details for a few
    /// seconds) and its size.
    fn commit(mut self, path: &Path) -> Result<(i64, i64)> {
        let now = std::time::SystemTime::now();
        let secs = now.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        let len = self.len as i64;
        if self.in_place() {
            // Same length: write only the byte ranges that changed.
            let mut dirty: Vec<u64> = self.dirty.iter().copied().collect();
            dirty.sort_unstable();
            for i in dirty {
                let orig = self.read_original(i)?;
                let new = self.pages[&i].clone();
                let n = (self.len - i * PAGE).min(PAGE) as usize;
                let first = (0..n).find(|&k| orig[k] != new[k]);
                let last = (0..n).rev().find(|&k| orig[k] != new[k]);
                if let (Some(a), Some(z)) = (first, last) {
                    self.f.seek(SeekFrom::Start(i * PAGE + a as u64))?;
                    self.f.write_all(&new[a..=z])?;
                }
            }
            self.f.set_modified(now)?;
            self.f.sync_all()?;
            return Ok((secs, len));
        }
        // A different length: a new file beside the old one, then renamed over it.
        let name = path.file_name().ok_or_else(|| anyhow!("no file name"))?.to_string_lossy();
        let tmp = path.with_file_name(format!("{name}.jukebox-tmp"));
        let data = self.contents()?;
        drop(self);
        let done = (|| -> Result<()> {
            let mut t = File::create(&tmp)?;
            t.write_all(&data)?;
            t.set_modified(now)?;
            t.sync_all()?;
            drop(t);
            if std::fs::metadata(&tmp)?.len() != data.len() as u64 {
                bail!("the new file came out the wrong size");
            }
            std::fs::rename(&tmp, path)?;
            Ok(())
        })();
        if done.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        done.map(|_| (secs, len))
    }
}

impl Read for Overlay {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.len || out.is_empty() {
            return Ok(0);
        }
        let (page, off) = (self.pos / PAGE, (self.pos % PAGE) as usize);
        let n = out.len().min(PAGE as usize - off).min((self.len - self.pos) as usize);
        let p = self.page(page)?;
        out[..n].copy_from_slice(&p[off..off + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Write for Overlay {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        let (page, off) = (self.pos / PAGE, (self.pos % PAGE) as usize);
        let n = data.len().min(PAGE as usize - off);
        let p = self.page(page)?;
        p[off..off + n].copy_from_slice(&data[..n]);
        self.dirty.insert(page);
        self.pos += n as u64;
        self.len = self.len.max(self.pos);
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Seek for Overlay {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let p = match to {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::End(d) => self.len as i64 + d,
            SeekFrom::Current(d) => self.pos as i64 + d,
        };
        if p < 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek before start"));
        }
        self.pos = p as u64;
        Ok(self.pos)
    }
}

impl Truncate for Overlay {
    type Error = std::io::Error;
    fn truncate(&mut self, new_len: u64) -> std::io::Result<()> {
        if new_len < self.len {
            // Bytes past the new end read as zeros if the file grows again.
            let first = new_len / PAGE;
            let last = self.len.div_ceil(PAGE);
            for i in first..last {
                let start = (new_len.saturating_sub(i * PAGE)).min(PAGE) as usize;
                let p = self.page(i)?;
                p[start..].fill(0);
                self.dirty.insert(i);
            }
        }
        self.len = new_len;
        Ok(())
    }
}

impl Length for Overlay {
    type Error = std::io::Error;
    fn len(&self) -> std::io::Result<u64> {
        Ok(self.len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What saving a tempo would do to a sample of real files, without
    /// writing anything (opened read-only): JB_DB=library.db JB_N=300.
    #[test]
    #[ignore]
    fn trial_on_library_sample() {
        let db = rusqlite::Connection::open(std::env::var("JB_DB").expect("JB_DB")).unwrap();
        let n: usize = std::env::var("JB_N").ok().and_then(|v| v.parse().ok()).unwrap_or(300);
        let paths: Vec<String> = db
            .prepare(&format!("SELECT path FROM tracks WHERE path NOT LIKE 'plex%' AND path NOT LIKE '%#cue=%' AND (lower(path) LIKE '%.mp3' OR lower(path) LIKE '%.flac') ORDER BY RANDOM() LIMIT {n}"))
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .filter_map(|x| x.ok())
            .collect();
        let mut tally: std::collections::BTreeMap<String, usize> = Default::default();
        let t = std::time::Instant::now();
        for p in &paths {
            let k = match trial(Path::new(p), 126.8234, 5.25, 3, Some(126.8234)) {
                Ok(o) => format!("{o:?}"),
                Err(e) => {
                    let m = format!("{e:#}");
                    format!("skipped: {}", m.split(": ").take(2).collect::<Vec<_>>().join(": ").chars().take(70).collect::<String>())
                }
            };
            *tally.entry(k).or_default() += 1;
        }
        println!("{} files in {} s", paths.len(), t.elapsed().as_secs());
        for (k, v) in tally {
            println!("{v:5}  {k}");
        }
    }

    #[test]
    fn entry_round_trips() {
        let s = format(126.8234, 5.2476, 3);
        assert_eq!(s, "126.82 c5.25 v3");
        assert_eq!(parse(&s), Some((126.82, 5.25, 3)));
        assert_eq!(parse("128"), None);
    }

    #[test]
    fn only_mp3_and_flac_files_are_written() {
        assert!(writable(r"\\nas\music\a.MP3"));
        assert!(writable("C:/m/b.flac"));
        assert!(!writable("C:/m/c.m4a"));
        assert!(!writable("C:/m/set.flac#cue=1-0-1000"));
        assert!(!writable("plex://abc/library/parts/1/file.mp3"));
    }

    /// Run on copies of real files: JB_FILE="a.mp3|b.flac" (they're copied to
    /// a scratch folder first; the originals are never touched).
    #[test]
    #[ignore]
    fn real_files_keep_their_audio_and_tags() {
        let dir = std::env::temp_dir().join("jukebox-tempo-tag-test");
        let _ = std::fs::create_dir_all(&dir);
        for src in std::env::var("JB_FILE").expect("JB_FILE").split('|') {
            let src = Path::new(src);
            let copy = dir.join(src.file_name().unwrap());
            std::fs::copy(src, &copy).unwrap();
            let before = std::fs::read(&copy).unwrap();
            let t = std::time::Instant::now();
            let wrote = write(&copy, 126.8234, 5.25, 3, Some(126.8234));
            let after = std::fs::read(&copy).unwrap();
            println!(
                "{}: {:?} in {} ms, {} -> {} bytes, {} bytes differ{}",
                src.display(),
                wrote.as_ref().map_err(|e| format!("{e:#}")),
                t.elapsed().as_millis(),
                before.len(),
                after.len(),
                before.iter().zip(&after).filter(|(a, b)| a != b).count(),
                if std::fs::read_dir(&dir).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().ends_with(".jukebox-tmp")) { " (temp file left!)" } else { "" }
            );
            if wrote.is_ok() {
                // Written again: nothing to do.
                assert_eq!(write(&copy, 126.8234, 5.25, 3, Some(126.8234)).unwrap(), None);
                let tagged = lofty::read_from_path(&copy).unwrap();
                let tag = lofty::file::TaggedFileExt::primary_tag(&tagged).unwrap();
                println!("  reads back: {:?} = {:?}", KEY, tag.get_string(&lofty::tag::ItemKey::Unknown(KEY.into())));
            }
        }
    }
}

/// Editing an ID3v2 tag's bytes directly: our frames go into the tag's padding
/// and every other frame is copied byte for byte (lofty re-encodes them all
/// when it writes, and drops ID3v2.4 frames from an ID3v2.3 tag).
mod raw {
    use super::{Overlay, KEY};
    use anyhow::{bail, Result};
    use std::io::{Read, Seek, SeekFrom, Write};

    pub enum Outcome {
        /// The tag already holds exactly this.
        Same,
        /// The new tag is written into the overlay, the same size as before.
        Staged,
        /// No tag, one this can't edit safely, or too little spare space.
        NoRoom,
    }

    struct Frame {
        id: [u8; 4],
        start: usize,
        end: usize,
    }

    fn size(b: &[u8], syncsafe: bool) -> usize {
        if syncsafe {
            b.iter().fold(0, |a, &x| (a << 7) | (x & 0x7f) as usize)
        } else {
            b.iter().fold(0, |a, &x| (a << 8) | x as usize)
        }
    }

    fn put_size(n: usize, syncsafe: bool) -> [u8; 4] {
        if syncsafe {
            [(n >> 21) as u8 & 0x7f, (n >> 14) as u8 & 0x7f, (n >> 7) as u8 & 0x7f, n as u8 & 0x7f]
        } else {
            (n as u32).to_be_bytes()
        }
    }

    /// The frames of a whole tag (header included), and where the padding
    /// starts; None if the frames don't walk cleanly to padding or the end.
    fn frames(tag: &[u8], v4: bool) -> Option<(Vec<Frame>, usize)> {
        let mut out = Vec::new();
        let mut at = 10;
        while at + 10 <= tag.len() && tag[at] != 0 {
            let id: [u8; 4] = tag[at..at + 4].try_into().ok()?;
            if !id.iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) {
                return None;
            }
            let n = size(&tag[at + 4..at + 8], v4);
            let end = at + 10 + n;
            if end > tag.len() {
                return None;
            }
            out.push(Frame { id, start: at, end });
            at = end;
        }
        // The rest must be padding.
        tag[at..].iter().all(|&b| b == 0).then_some((out, at))
    }

    /// A Latin-1 frame's text: TXXX's (description, value), or a text frame's value.
    fn txxx(body: &[u8]) -> Option<(&[u8], &[u8])> {
        if body.first() != Some(&0) {
            return None;
        }
        let rest = &body[1..];
        let nul = rest.iter().position(|&b| b == 0)?;
        let val = &rest[nul + 1..];
        let val = &val[..val.iter().position(|&b| b == 0).unwrap_or(val.len())];
        Some((&rest[..nul], val))
    }

    fn frame(id: &[u8; 4], body: &[u8], v4: bool) -> Vec<u8> {
        let mut f = Vec::with_capacity(10 + body.len());
        f.extend_from_slice(id);
        f.extend_from_slice(&put_size(body.len(), v4));
        f.extend_from_slice(&[0, 0]);
        f.extend_from_slice(body);
        f
    }

    pub fn edit(ov: &mut Overlay, ours: &str, bpm: f32, standard: bool) -> Result<Outcome> {
        let mut head = [0u8; 10];
        ov.seek(SeekFrom::Start(0))?;
        if ov.read_exact(&mut head).is_err() || &head[..3] != b"ID3" {
            return Ok(Outcome::NoRoom);
        }
        let (ver, flags) = (head[3], head[5]);
        // v2.3/v2.4 only; no whole-tag unsynchronisation, extended header or footer.
        if !(ver == 3 || ver == 4) || flags & 0xd0 != 0 || flags & 0x0f != 0 {
            return Ok(Outcome::NoRoom);
        }
        let v4 = ver == 4;
        let total = 10 + size(&head[6..10], true);
        let mut tag = vec![0u8; total];
        ov.seek(SeekFrom::Start(0))?;
        ov.read_exact(&mut tag)?;
        let Some((old, pad_at)) = frames(&tag, v4) else { return Ok(Outcome::NoRoom) };

        let is_ours = |f: &Frame| &f.id == b"TXXX" && txxx(&tag[f.start + 10..f.end]).is_some_and(|(d, _)| d == KEY.as_bytes());
        let mine: Vec<&Frame> = old.iter().filter(|f| is_ours(f)).collect();
        // A BPM frame JukeBox wrote with an earlier entry, now to be corrected.
        let old_std: Vec<String> = mine
            .first()
            .and_then(|f| txxx(&tag[f.start + 10..f.end]))
            .map_or(Vec::new(), |(_, v)| super::ours_std(&String::from_utf8_lossy(v), false));
        let new_std = super::std_text(bpm, false);
        let stale = |f: &Frame| {
            standard
                && &f.id == b"TBPM"
                && txxx_text(&tag[f.start + 10..f.end]).is_some_and(|t| t != new_std.as_bytes() && old_std.iter().any(|o| o.as_bytes() == t))
        };
        let is_ours = |f: &Frame| is_ours(f) || stale(f);
        let has_bpm = old.iter().any(|f| !stale(f) && &f.id == b"TBPM" && tag[f.start + 10..f.end].iter().skip(1).any(|&b| b != 0));
        let want_bpm = standard && !has_bpm;
        if mine.len() == 1 && txxx(&tag[mine[0].start + 10..mine[0].end]).is_some_and(|(_, v)| v == ours.as_bytes()) && !want_bpm {
            return Ok(Outcome::Same);
        }
        // Everything but our old entry, verbatim, then our frames, then padding.
        let mut body: Vec<u8> = Vec::with_capacity(total);
        for f in old.iter().filter(|f| !is_ours(f)) {
            body.extend_from_slice(&tag[f.start..f.end]);
        }
        let mut t = vec![0u8];
        t.extend_from_slice(KEY.as_bytes());
        t.push(0);
        t.extend_from_slice(ours.as_bytes());
        body.extend(frame(b"TXXX", &t, v4));
        if want_bpm {
            let mut b = vec![0u8];
            b.extend_from_slice(new_std.as_bytes());
            body.extend(frame(b"TBPM", &b, v4));
        }
        if 10 + body.len() > total {
            return Ok(Outcome::NoRoom);
        }
        let mut new = tag[..10].to_vec();
        new.extend_from_slice(&body);
        new.resize(total, 0);

        // Check: the same frames in the same order, plus ours; nothing after the tag touched.
        let Some((after, _)) = frames(&new, v4) else { bail!("the new tag doesn't read back") };
        let kept: Vec<&[u8]> = after.iter().filter(|f| !is_ours_in(&new, f)).map(|f| &new[f.start..f.end]).collect();
        let want: Vec<&[u8]> = old.iter().filter(|f| !is_ours(f)).map(|f| &tag[f.start..f.end]).collect();
        let kept_n = if want_bpm { kept.len() - 1 } else { kept.len() };
        if kept[..kept_n] != want[..] {
            bail!("a tag entry wouldn't survive");
        }
        let read: Vec<&[u8]> = after.iter().filter(|f| is_ours_in(&new, f)).filter_map(|f| txxx(&new[f.start + 10..f.end]).map(|(_, v)| v)).collect();
        if read != [ours.as_bytes()] {
            bail!("our entry didn't read back");
        }
        let _ = pad_at;
        ov.seek(SeekFrom::Start(0))?;
        ov.write_all(&new)?;
        Ok(Outcome::Staged)
    }

    /// A Latin-1 text frame's value.
    fn txxx_text(body: &[u8]) -> Option<&[u8]> {
        if body.first() != Some(&0) {
            return None;
        }
        let v = &body[1..];
        Some(&v[..v.iter().position(|&b| b == 0).unwrap_or(v.len())])
    }

    fn is_ours_in(tag: &[u8], f: &Frame) -> bool {
        &f.id == b"TXXX" && txxx(&tag[f.start + 10..f.end]).is_some_and(|(d, _)| d == KEY.as_bytes())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn tag(v: u8, frames: &[Vec<u8>], pad: usize) -> Vec<u8> {
            let body: Vec<u8> = frames.concat();
            let n = body.len() + pad;
            let mut t = b"ID3".to_vec();
            t.extend_from_slice(&[v, 0, 0]);
            t.extend_from_slice(&put_size(n, true));
            t.extend(body);
            t.resize(10 + n, 0);
            t.extend_from_slice(b"\xff\xfbAUDIO");
            t
        }

        fn run(file: &[u8], standard: bool) -> (Option<Vec<u8>>, &'static str) {
            let dir = std::env::temp_dir().join(format!("jb-raw-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let p = dir.join(format!("{}.mp3", file.len() * 7 + standard as usize));
            std::fs::write(&p, file).unwrap();
            let mut ov = Overlay::new(std::fs::File::open(&p).unwrap()).unwrap();
            let r = match edit(&mut ov, "128.00 c4.00 v3", 128.0, standard).unwrap() {
                Outcome::Same => (None, "same"),
                Outcome::NoRoom => (None, "noroom"),
                Outcome::Staged => (Some(ov.contents().unwrap()), "staged"),
            };
            let _ = std::fs::remove_file(&p);
            r
        }

        #[test]
        fn frames_are_kept_verbatim_and_ours_goes_in_the_padding() {
            for v in [3u8, 4] {
                // A v2.4-only frame in a v2.3 tag, and a UTF-16 frame: copied as they are.
                let tsop = frame(b"TSOP", b"\x01\xff\xfeA\x00", v == 4);
                let geob = frame(b"GEOB", b"\x00application/octet-stream\x00\x00Serato\x00\x01\x02", v == 4);
                let file = tag(v, &[tsop.clone(), geob.clone()], 200);
                let (new, how) = run(&file, true);
                assert_eq!(how, "staged");
                let new = new.unwrap();
                assert_eq!(new.len(), file.len());
                assert!(new.ends_with(b"\xff\xfbAUDIO"));
                assert_eq!(&new[10..10 + tsop.len()], &tsop[..]);
                assert_eq!(&new[10 + tsop.len()..10 + tsop.len() + geob.len()], &geob[..]);
                let (fs, _) = frames(&new[..new.len() - 7], v == 4).unwrap();
                assert_eq!(fs.iter().map(|f| f.id).collect::<Vec<_>>(), vec![*b"TSOP", *b"GEOB", *b"TXXX", *b"TBPM"]);
                // Saving again changes nothing.
                assert_eq!(run(&new, true).1, "same");
            }
        }

        #[test]
        fn a_half_time_bpm_jukebox_wrote_is_corrected_but_not_someone_elses() {
            let ours = frame(b"TXXX", b"\x00JUKEBOX_BPM\x0064.00 c4.00 v3", false);
            let edit_with = |tbpm: &[u8]| {
                let file = tag(3, &[ours.clone(), frame(b"TBPM", tbpm, false)], 100);
                let dir = std::env::temp_dir().join(format!("jb-raw2-{}", std::process::id()));
                std::fs::create_dir_all(&dir).unwrap();
                let p = dir.join(format!("{}.mp3", tbpm.len()));
                std::fs::write(&p, &file).unwrap();
                let mut ov = Overlay::new(std::fs::File::open(&p).unwrap()).unwrap();
                let r = edit(&mut ov, "64.00 c4.00 v3", super::super::dj_bpm(64.0), true).unwrap();
                let out = matches!(r, Outcome::Staged).then(|| ov.contents().unwrap());
                let _ = std::fs::remove_file(&p);
                out
            };
            let fixed = edit_with(b"\x0064").expect("our 64 is corrected");
            let (fs, _) = frames(&fixed[..fixed.len() - 7], false).unwrap();
            let bpms: Vec<&[u8]> = fs.iter().filter(|f| &f.id == b"TBPM").map(|f| &fixed[f.start + 11..f.end]).collect();
            assert_eq!(bpms, vec![&b"128"[..]]);
            assert!(edit_with(b"\x00125").is_none(), "a BPM someone else wrote stays");
        }

        #[test]
        fn an_existing_bpm_is_left_and_a_full_tag_falls_back() {
            let bpm = frame(b"TBPM", b"\x00125", false);
            let file = tag(3, &[bpm.clone()], 60);
            let (new, _) = run(&file, true);
            let new = new.unwrap();
            let (fs, _) = frames(&new[..new.len() - 7], false).unwrap();
            assert_eq!(fs.iter().map(|f| f.id).collect::<Vec<_>>(), vec![*b"TBPM", *b"TXXX"]);
            assert_eq!(&new[10..10 + bpm.len()], &bpm[..]);
            assert_eq!(run(&tag(3, &[bpm], 5), true).1, "noroom");
            assert_eq!(run(b"\xff\xfbAUDIO only", true).1, "noroom");
        }
    }
}
