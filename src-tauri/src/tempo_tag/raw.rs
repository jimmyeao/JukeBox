use super::{KEY, Overlay};
use anyhow::{Result, bail};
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
        [
            (n >> 21) as u8 & 0x7f,
            (n >> 14) as u8 & 0x7f,
            (n >> 7) as u8 & 0x7f,
            n as u8 & 0x7f,
        ]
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
        if !id
            .iter()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        {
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
    let Some((old, pad_at)) = frames(&tag, v4) else {
        return Ok(Outcome::NoRoom);
    };

    let is_ours = |f: &Frame| {
        &f.id == b"TXXX"
            && txxx(&tag[f.start + 10..f.end]).is_some_and(|(d, _)| d == KEY.as_bytes())
    };
    let mine: Vec<&Frame> = old.iter().filter(|f| is_ours(f)).collect();
    // A BPM frame JukeBox wrote with an earlier entry, now to be corrected.
    let old_std: Vec<String> = mine
        .first()
        .and_then(|f| txxx(&tag[f.start + 10..f.end]))
        .map_or(Vec::new(), |(_, v)| {
            super::ours_std(&String::from_utf8_lossy(v), false)
        });
    let new_std = super::std_text(bpm, false);
    let stale = |f: &Frame| {
        standard
            && &f.id == b"TBPM"
            && txxx_text(&tag[f.start + 10..f.end]).is_some_and(|t| {
                t != new_std.as_bytes() && old_std.iter().any(|o| o.as_bytes() == t)
            })
    };
    let is_ours = |f: &Frame| is_ours(f) || stale(f);
    let has_bpm = old.iter().any(|f| {
        !stale(f) && &f.id == b"TBPM" && tag[f.start + 10..f.end].iter().skip(1).any(|&b| b != 0)
    });
    let want_bpm = standard && !has_bpm;
    if mine.len() == 1
        && txxx(&tag[mine[0].start + 10..mine[0].end]).is_some_and(|(_, v)| v == ours.as_bytes())
        && !want_bpm
    {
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
    let Some((after, _)) = frames(&new, v4) else {
        bail!("the new tag doesn't read back")
    };
    let kept: Vec<&[u8]> = after
        .iter()
        .filter(|f| !is_ours_in(&new, f))
        .map(|f| &new[f.start..f.end])
        .collect();
    let want: Vec<&[u8]> = old
        .iter()
        .filter(|f| !is_ours(f))
        .map(|f| &tag[f.start..f.end])
        .collect();
    let kept_n = if want_bpm { kept.len() - 1 } else { kept.len() };
    if kept[..kept_n] != want[..] {
        bail!(crate::tempo_tag::UnsafeEdit("a tag entry would be lost"));
    }
    let read: Vec<&[u8]> = after
        .iter()
        .filter(|f| is_ours_in(&new, f))
        .filter_map(|f| txxx(&new[f.start + 10..f.end]).map(|(_, v)| v))
        .collect();
    if read != [ours.as_bytes()] {
        bail!(crate::tempo_tag::UnsafeEdit("our entry did not read back"));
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
            let geob = frame(
                b"GEOB",
                b"\x00application/octet-stream\x00\x00Serato\x00\x01\x02",
                v == 4,
            );
            let file = tag(v, &[tsop.clone(), geob.clone()], 200);
            let (new, how) = run(&file, true);
            assert_eq!(how, "staged");
            let new = new.unwrap();
            assert_eq!(new.len(), file.len());
            assert!(new.ends_with(b"\xff\xfbAUDIO"));
            assert_eq!(&new[10..10 + tsop.len()], &tsop[..]);
            assert_eq!(
                &new[10 + tsop.len()..10 + tsop.len() + geob.len()],
                &geob[..]
            );
            let (fs, _) = frames(&new[..new.len() - 7], v == 4).unwrap();
            assert_eq!(
                fs.iter().map(|f| f.id).collect::<Vec<_>>(),
                vec![*b"TSOP", *b"GEOB", *b"TXXX", *b"TBPM"]
            );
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
        let bpms: Vec<&[u8]> = fs
            .iter()
            .filter(|f| &f.id == b"TBPM")
            .map(|f| &fixed[f.start + 11..f.end])
            .collect();
        assert_eq!(bpms, vec![&b"128"[..]]);
        assert!(
            edit_with(b"\x00125").is_none(),
            "a BPM someone else wrote stays"
        );
    }

    #[test]
    fn an_existing_bpm_is_left_and_a_full_tag_falls_back() {
        let bpm = frame(b"TBPM", b"\x00125", false);
        let file = tag(3, std::slice::from_ref(&bpm), 60);
        let (new, _) = run(&file, true);
        let new = new.unwrap();
        let (fs, _) = frames(&new[..new.len() - 7], false).unwrap();
        assert_eq!(
            fs.iter().map(|f| f.id).collect::<Vec<_>>(),
            vec![*b"TBPM", *b"TXXX"]
        );
        assert_eq!(&new[10..10 + bpm.len()], &bpm[..]);
        assert_eq!(run(&tag(3, &[bpm], 5), true).1, "noroom");
        assert_eq!(run(b"\xff\xfbAUDIO only", true).1, "noroom");
    }
}
