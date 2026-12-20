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
use lofty::TextEncoding;
use lofty::config::{ParseOptions, ParsingMode, WriteOptions};
use lofty::file::AudioFile;
use lofty::flac::FlacFile;
use lofty::id3::v2::{
    ExtendedTextFrame, Frame, FrameId, Id3v2Tag, Id3v2Version, TextInformationFrame,
};
use lofty::io::{Length, Truncate};
use lofty::mpeg::MpegFile;
use lofty::ogg::{OggPictureStorage, VorbisComments};
use lofty::tag::TagExt;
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
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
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
    if flac {
        format!("{bpm:.2}")
    } else {
        format!("{}", bpm.round() as u32)
    }
}

/// Standard BPM texts JukeBox may have written along with an earlier entry:
/// a BPM tag holding one of these is ours to correct.
fn ours_std(entry: &str, flac: bool) -> Vec<String> {
    parse(entry).map_or(Vec::new(), |(b, _, _)| {
        vec![std_text(b, flac), std_text(dj_bpm(b), flac)]
    })
}

pub fn parse(s: &str) -> Option<(f32, f32, u32)> {
    let mut it = s.split_whitespace();
    let bpm = it.next()?.parse().ok()?;
    let conf = it.next()?.strip_prefix('c')?.parse().ok()?;
    let ver = it.next()?.strip_prefix('v')?.parse().ok()?;
    Some((bpm, conf, ver))
}

#[derive(Debug)]
pub struct UnsafeEdit(&'static str);
impl std::fmt::Display for UnsafeEdit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for UnsafeEdit {}

fn verify_source(path: &Path, expected: (i64, i64), modified: std::time::SystemTime) -> Result<()> {
    let md = std::fs::metadata(path)?;
    anyhow::ensure!(
        md.modified()? == modified
            && md.len() as i64 == expected.1
            && modified.duration_since(std::time::UNIX_EPOCH)?.as_secs() as i64 == expected.0,
        "track changed since it was indexed"
    );
    Ok(())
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
pub fn write(
    path: &Path,
    expected: (i64, i64),
    bpm: f32,
    confidence: f32,
    version: u32,
    standard: Option<f32>,
) -> Result<Option<(i64, i64)>> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    let modified = file.metadata()?.modified()?;
    verify_source(path, expected, modified)?;
    // Every handle on the file is closed before it's replaced (a NAS refuses
    // to rename over an open file).
    match prepare(file, path, bpm, confidence, version, standard)? {
        None => {
            verify_source(path, expected, modified)?;
            Ok(None)
        }
        Some(ov) => ov.commit(path, expected, modified).map(Some),
    }
}

/// What saving a tempo would do, without writing (the file is opened read-only).
#[cfg(test)]
fn trial(
    path: &Path,
    bpm: f32,
    confidence: f32,
    version: u32,
    standard: Option<f32>,
) -> Result<Outcome> {
    let file = File::open(path)?;
    Ok(
        match prepare(file, path, bpm, confidence, version, standard)? {
            None => Outcome::Same,
            Some(mut ov) => {
                if ov.in_place() {
                    Outcome::InPlace
                } else {
                    Outcome::Rewritten
                }
            }
        },
    )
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
fn prepare(
    file: File,
    path: &Path,
    bpm: f32,
    confidence: f32,
    version: u32,
    standard: Option<f32>,
) -> Result<Option<Overlay>> {
    let ours = format(bpm, confidence, version);
    // From here `bpm` is only the standard tag's.
    let (bpm, standard) = (standard.unwrap_or(bpm), standard.is_some());
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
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
        if !(0..=1 << 20).contains(&pad) {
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
    Mp3 {
        before: Option<Id3v2Tag>,
        tag: Id3v2Tag,
        v23: bool,
        fixed: bool,
    },
    Flac {
        before: Option<VorbisComments>,
        pics_before: usize,
        file: Box<FlacFile>,
        fixed: bool,
    },
}

/// Strict: a frame lofty can't read would be dropped on writing.
fn parse_opts() -> ParseOptions {
    ParseOptions::new()
        .parsing_mode(ParsingMode::Strict)
        .read_properties(false)
        .read_cover_art(true)
}

impl Edit {
    fn mp3(ov: &mut Overlay, ours: &str, bpm: f32, standard: bool) -> Result<Option<Edit>> {
        let mf = MpegFile::read_from(ov, parse_opts()).context("read tags")?;
        let before = mf.id3v2().cloned();
        let mut tag = before.clone().unwrap_or_default();
        let tbpm = FrameId::Valid("TBPM".into());
        let fixed = standard
            && tag.get_user_text(KEY).is_some_and(|old| {
                tag.get_text(&tbpm).is_some_and(|t| {
                    t != std_text(bpm, false) && ours_std(old, false).iter().any(|o| o == t)
                })
            });
        if fixed {
            let _ = tag.remove(&tbpm).count();
        }
        if tag.get_user_text(KEY) == Some(ours) && (!standard || has_bpm_id3(&tag)) {
            return Ok(None);
        }
        // Latin-1: plain digits, and ID3v2.3 has no UTF-8.
        tag.insert(Frame::UserText(ExtendedTextFrame::new(
            TextEncoding::Latin1,
            KEY.into(),
            ours.into(),
        )));
        if standard && !has_bpm_id3(&tag) {
            tag.insert(Frame::Text(TextInformationFrame::new(
                FrameId::Valid("TBPM".into()),
                TextEncoding::Latin1,
                std_text(bpm, false),
            )));
        }
        let v23 = before
            .as_ref()
            .is_some_and(|t| t.original_version() == Id3v2Version::V3);
        if v23 {
            // lofty writes an empty UTF-16 picture description back to ID3v2.3
            // without its byte-order mark, which no reader accepts: store such
            // a description (it's empty) as Latin-1 instead.
            let fix: Vec<Frame<'static>> = tag
                .clone()
                .into_iter()
                .filter_map(|f| match f {
                    Frame::Picture(mut p)
                        if p.encoding != TextEncoding::Latin1
                            && p.picture.description().is_none_or(str::is_empty) =>
                    {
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
        Ok(Some(Edit::Mp3 {
            before,
            tag,
            v23,
            fixed,
        }))
    }

    fn flac(ov: &mut Overlay, ours: &str, bpm: f32, standard: bool) -> Result<Option<Edit>> {
        let mut ff = FlacFile::read_from(ov, parse_opts()).context("read tags")?;
        let before: Option<VorbisComments> = ff.vorbis_comments().cloned();
        let pics_before = ff.pictures().len() + before.as_ref().map_or(0, |v| v.pictures().len());
        let mut vc = before.clone().unwrap_or_default();
        let fixed = standard
            && vc.get(KEY).is_some_and(|old| {
                vc.get("BPM").is_some_and(|t| {
                    t != std_text(bpm, true) && ours_std(old, true).iter().any(|o| o == t)
                })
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
        Ok(Some(Edit::Flac {
            before,
            pics_before,
            file: Box::new(ff),
            fixed,
        }))
    }

    /// Write the new tag into the overlay.
    fn apply(&self, ov: &mut Overlay, padding: Option<u32>) -> Result<()> {
        let mut opts = WriteOptions::new();
        if let Some(p) = padding {
            opts = opts.preferred_padding(p);
        }
        ov.rewind()?;
        match self {
            Edit::Mp3 { tag, v23, .. } => tag
                .save_to(ov, opts.use_id3v23(*v23))
                .context("write tags")?,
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
                let new = after
                    .id3v2()
                    .ok_or_else(|| anyhow!("tag missing after writing"))?;
                if new.get_user_text(KEY) != Some(ours) {
                    bail!(crate::tempo_tag::UnsafeEdit("our entry did not read back"));
                }
                if let Some(old) = before {
                    let have: Vec<Frame<'static>> = new.clone().into_iter().collect();
                    for f in old.clone() {
                        let keep = match &f {
                            Frame::UserText(u) => {
                                u.description == KEY
                                    || new.get_user_text(&u.description) == Some(u.content.as_str())
                            }
                            Frame::Text(_) if *fixed && f.id().as_str() == "TBPM" => true,
                            // The same picture, whatever its description's encoding.
                            Frame::Picture(p) => have
                                .iter()
                                .any(|g| matches!(g, Frame::Picture(q) if q.picture == p.picture)),
                            _ => have.contains(&f),
                        };
                        if !keep {
                            bail!("a tag entry ({:?}) wouldn't survive", f.id());
                        }
                    }
                }
                if mp3_audio(&ov.original()?)? != mp3_audio(&ov.contents()?)? {
                    bail!(UnsafeEdit("the audio would change"));
                }
            }
            Edit::Flac {
                before,
                pics_before,
                fixed,
                ..
            } => {
                let after = FlacFile::read_from(ov, parse_opts()).context("re-read tags")?;
                let new = after
                    .vorbis_comments()
                    .ok_or_else(|| anyhow!("tag missing after writing"))?;
                if new.get(KEY) != Some(ours) {
                    bail!(crate::tempo_tag::UnsafeEdit("our entry did not read back"));
                }
                if let Some(old) = before {
                    let have: HashSet<(String, String)> = new
                        .items()
                        .map(|(k, v)| (k.to_uppercase(), v.to_string()))
                        .collect();
                    for (k, v) in old.items() {
                        let ours = k.eq_ignore_ascii_case(KEY)
                            || (*fixed && k.eq_ignore_ascii_case("BPM"));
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
                    bail!(UnsafeEdit("the audio would change"));
                }
            }
        }
        Ok(())
    }
}

fn has_bpm_id3(tag: &Id3v2Tag) -> bool {
    tag.get_text(&FrameId::Valid("TBPM".into()))
        .is_some_and(|s| !s.trim().is_empty())
}

/// An MP3's bytes after its ID3v2 tag (the audio, and any ID3v1/APE at the end).
fn mp3_audio(b: &[u8]) -> Result<&[u8]> {
    if b.len() >= 10 && &b[..3] == b"ID3" {
        let size = b[6..10]
            .iter()
            .fold(0usize, |n, &x| (n << 7) | (x & 0x7f) as usize);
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
        Ok(Overlay {
            f,
            orig_len,
            len: orig_len,
            pos: 0,
            pages: HashMap::new(),
            dirty: HashSet::new(),
        })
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
    fn commit(
        mut self,
        path: &Path,
        expected: (i64, i64),
        modified: std::time::SystemTime,
    ) -> Result<(i64, i64)> {
        let now = std::time::SystemTime::now();
        let secs = now
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let len = self.len as i64;
        if self.in_place() {
            // Same length: write only the byte ranges that changed.
            let mut dirty: Vec<u64> = self.dirty.iter().copied().collect();
            dirty.sort_unstable();
            verify_source(path, expected, modified)?;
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
        let data = self.contents()?;
        let permissions = self.f.metadata()?.permissions();
        drop(self);
        let mut tmp = tempfile::Builder::new()
            .prefix(".jukebox-")
            .tempfile_in(path.parent().context("missing parent")?)?;
        tmp.write_all(&data)?;
        tmp.as_file().set_permissions(permissions)?;
        tmp.as_file().set_modified(now)?;
        tmp.as_file().sync_all()?;
        anyhow::ensure!(
            tmp.as_file().metadata()?.len() == data.len() as u64,
            "the new file came out the wrong size"
        );
        // Close before replacing on SMB. The guard only cleans up our own temp file.
        let staged = tmp.into_temp_path();
        verify_source(path, expected, modified)?;
        staged.persist(path)?;
        Ok((secs, len))
    }
}

impl Read for Overlay {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.len || out.is_empty() {
            return Ok(0);
        }
        let (page, off) = (self.pos / PAGE, (self.pos % PAGE) as usize);
        let n = out
            .len()
            .min(PAGE as usize - off)
            .min((self.len - self.pos) as usize);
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
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "seek before start",
            ));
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
mod tests;

/// Editing an ID3v2 tag's bytes directly: our frames go into the tag's padding
/// and every other frame is copied byte for byte (lofty re-encodes them all
/// when it writes, and drops ID3v2.4 frames from an ID3v2.3 tag).
mod raw;
