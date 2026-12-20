//! How well Auto-DJ's mixing does on a real library: for random songs from
//! each genre, Auto-DJ picks the next song the way the app does, the mix is
//! planned, and the kicks are measured through the overlap.
//!
//! cargo test --release --lib mix_survey -- --ignored --nocapture
//! with JB_DB (library.db), JB_GENRES ("Pop;House;..."), JB_PAIRS (per genre, default 3);
//! JB_SAVE / JB_REPLAY keep and reuse the pairs; JB_NO_AI plans without Beat This!.

use crate::analysis::{self, Analysis};
use crate::db::Db;
use crate::mix::{self, MixStyle};
use crate::player::{cached_analysis, choose_match};
use std::path::Path;

const MAX_BPM: f64 = mix::DEFAULT_MAX_BPM;

fn name(path: &str) -> String {
    let n = Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    n.chars().take(44).collect()
}

#[test]
#[ignore = "needs JB_DB and JB_GENRES"]
fn mix_survey() {
    let db = Db::open(Path::new(&std::env::var("JB_DB").expect("JB_DB"))).unwrap();
    let genres = std::env::var("JB_GENRES").expect("JB_GENRES");
    let per: usize = std::env::var("JB_PAIRS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);
    let measure = |id: i64| -> Option<Analysis> {
        cached_analysis(&db, id).or_else(|| {
            let (p, _, _) = db.track_file(id).ok()??;
            analysis::analyse_file(Path::new(&p)).ok()
        })
    };
    // Tallies: beat-matched and tight, matched but slipping, faded (too far
    // apart / unsteady or unsure / no beat), not measurable.
    let (mut tight, mut slip, mut far, mut unsure, mut beatless, mut other) = (0, 0, 0, 0, 0, 0);
    // The same, judged by Beat This! listening to the rendered mix.
    let (mut heard_tight, mut heard_slip) = (0, 0);
    let mut gaps = Vec::new();
    // JB_REPLAY: a file of "genre<TAB>from<TAB>to" pairs from an earlier run
    // (JB_SAVE writes one), so two analysers can be judged on the same songs.
    let replay: Option<Vec<(String, i64, i64)>> = std::env::var("JB_REPLAY").ok().map(|f| {
        std::fs::read_to_string(f)
            .unwrap()
            .lines()
            .filter_map(|l| {
                let mut it = l.split('\t');
                Some((
                    it.next()?.to_string(),
                    it.next()?.parse().ok()?,
                    it.next()?.parse().ok()?,
                ))
            })
            .collect()
    });
    let mut saved = String::new();
    let genre_list: Vec<String> = match &replay {
        Some(r) => {
            let mut g: Vec<String> = r.iter().map(|x| x.0.clone()).collect();
            g.dedup();
            g
        }
        None => genres.split(';').map(String::from).collect(),
    };
    for genre in genre_list.iter().map(String::as_str) {
        println!("\n== {genre}");
        let fixed: Vec<(i64, i64)> = replay
            .iter()
            .flatten()
            .filter(|x| x.0 == genre)
            .map(|x| (x.1, x.2))
            .collect();
        let rounds = if replay.is_some() { fixed.len() } else { per };
        for round in 0..rounds {
            // Local files only: this test has no Plex connection.
            let local = |id: &i64| {
                db.track_file(*id)
                    .ok()
                    .flatten()
                    .is_some_and(|f| !crate::plex::is_plex(&f.0))
            };
            let pinned = fixed.get(round).copied();
            let from = match pinned {
                Some((f, _)) => f,
                None => match db
                    .random_tracks(Some(genre), &[], 20)
                    .unwrap()
                    .into_iter()
                    .find(|id| local(id))
                {
                    Some(f) => f,
                    None => break,
                },
            };
            let (pa, da, _) = db.track_file(from).unwrap().unwrap();
            let Some(a) = measure(from) else {
                println!("  {}: couldn't be read", name(&pa));
                other += 1;
                continue;
            };
            let (to, gap) = if let Some((_, to)) = pinned {
                (to, measure(to).and_then(|b| mix::bpm_gap(&a, &b)))
            } else {
                let cands: Vec<i64> = db
                    .random_tracks(Some(genre), &[from], 80)
                    .unwrap()
                    .into_iter()
                    .filter(|id| local(id))
                    .take(40)
                    .collect();
                if cands.is_empty() {
                    break;
                }
                match choose_match(&a, &cands, |id| cached_analysis(&db, id), measure) {
                    Some((g, id)) if g <= MAX_BPM => (id, Some(g)),
                    p => (cands[0], p.map(|x| x.0)), // Auto-DJ falls back to the first
                }
            };
            saved += &format!("{genre}\t{from}\t{to}\n");
            let (pb, dbur, _) = db.track_file(to).unwrap().unwrap();
            let b = measure(to);
            let head = format!(
                "  {} ({:.0}) -> {} ({})",
                name(&pa),
                a.bpm,
                name(&pb),
                b.as_ref()
                    .map(|b| format!("{:.0}", b.bpm))
                    .unwrap_or("?".into())
            );
            if let Some(g) = gap {
                gaps.push(g);
            }
            let Some((plan, check)) = mix::plan_checked(
                (from, Some(&a), da, Path::new(&pa)),
                (to, b.as_ref(), dbur, Path::new(&pb)),
                MixStyle::Blend,
                MAX_BPM,
            ) else {
                println!("{head}\n      no mix planned (song too short?)");
                other += 1;
                continue;
            };
            if !plan.matched {
                let why = match gap {
                    _ if a.beats.len() < 32 || b.as_ref().is_none_or(|b| b.beats.len() < 32) => {
                        beatless += 1;
                        "no steady beat found".to_string()
                    }
                    None => {
                        far += 1;
                        "nothing in the genre within 6 BPM (closest unknown)".to_string()
                    }
                    Some(g) if g > MAX_BPM => {
                        far += 1;
                        format!("nothing in the genre within 6 BPM (closest {g:.1})")
                    }
                    Some(g) => {
                        unsure += 1;
                        format!(
                            "{g:.1} BPM apart, but {} (confidence {:.1} / {})",
                            plan.why,
                            a.confidence,
                            b.as_ref()
                                .map(|b| format!("{:.1}", b.confidence))
                                .unwrap_or_default()
                        )
                    }
                };
                println!("{head}\n      fade: {why}");
                continue;
            }
            let cell = mix::AI_OFFSETS.get_or_init(Default::default);
            *cell.lock().unwrap() = None;
            let shifts =
                mix::kick_offsets(&plan, Path::new(&pa), Path::new(&pb)).unwrap_or_default();
            let heard = cell.lock().unwrap().clone();
            println!(
                "      Beat This! on the rendered mix: beats apart (ms) start/mid/end {heard:?}"
            );
            if let Some(h) = &heard {
                if h.iter().all(|v| v.abs() <= 20.0) {
                    heard_tight += 1
                } else {
                    heard_slip += 1
                }
            }
            let off = shifts.iter().flatten().filter(|s| s.abs() > 15.0).count();
            let ok = off <= 1 && !shifts.is_empty();
            if ok {
                tight += 1
            } else {
                slip += 1
            }
            println!(
                "{head}\n      beat-matched {}: speed {:+.1}%, {:.0}s overlap, kick fix {}, kicks apart (ms) start/mid/end {:?}",
                if ok { "OK" } else { "SLIPPING" },
                (plan.speed - 1.0) * 100.0,
                plan.len,
                match check {
                    Some(mix::KickCheck::Locked { moved, speed_fix }) => format!(
                        "{:+.0} ms, speed {:+.2}%",
                        moved * 1000.0,
                        speed_fix * 100.0
                    ),
                    _ => "none (no clear kicks; beat grid only)".into(),
                },
                shifts
                    .iter()
                    .map(|s| s.map(|v| v as i32))
                    .collect::<Vec<_>>()
            );
        }
    }
    if let Ok(f) = std::env::var("JB_SAVE") {
        std::fs::write(f, &saved).unwrap();
    }
    println!(
        "By Beat This! on the rendered audio: {heard_tight} tight, {heard_slip} off by over 20 ms somewhere."
    );
    let n = tight + slip + far + unsure + beatless + other;
    gaps.sort_by(f64::total_cmp);
    println!(
        "\n{n} transitions: {tight} beat-matched and tight, {slip} beat-matched but slipping, \
         {far} faded (no song close enough in tempo), {unsure} faded (tempo unsteady/unsure), \
         {beatless} faded (no beat), {other} not measurable. Median tempo gap to Auto-DJ's pick: {:.1} BPM",
        gaps.get(gaps.len() / 2).copied().unwrap_or(f64::NAN)
    );
}

/// Old (non-gapless) saved analyses against a fresh one: MP3 beats should move
/// earlier by the encoder delay, other formats not at all.
#[test]
#[ignore = "needs JB_DB"]
fn gapless_shift() {
    let db = Db::open(Path::new(&std::env::var("JB_DB").expect("JB_DB"))).unwrap();
    let mut n = 0;
    for id in db.random_tracks(None, &[], 400).unwrap() {
        let Some(old) = db
            .analysis(id, 2)
            .and_then(|j| serde_json::from_str::<Analysis>(&j).ok())
        else {
            continue;
        };
        let (p, _, _) = db.track_file(id).unwrap().unwrap();
        if crate::plex::is_plex(&p) || old.beats.len() < 32 {
            continue;
        }
        let new = analysis::analyse_file(Path::new(&p)).unwrap();
        let mut d: Vec<f32> = old
            .beats
            .iter()
            .filter_map(|&b| {
                new.beats
                    .iter()
                    .map(|&x| x - b)
                    .min_by(|x, y| x.abs().total_cmp(&y.abs()))
            })
            .collect();
        d.sort_by(f32::total_cmp);
        println!("{:>5} ms  {}", (d[d.len() / 2] * 1000.0).round(), name(&p));
        n += 1;
        if n == 12 {
            break;
        }
    }
}

/// Does a clip decoded from a seek line up with the same moment decoded from
/// the start? Offset (ms; positive: the seek lands late) per song and point.
#[test]
#[ignore = "needs JB_DB"]
fn seek_accuracy() {
    let db = Db::open(Path::new(&std::env::var("JB_DB").expect("JB_DB"))).unwrap();
    let mut n = 0;
    // JB_IDS: these songs (comma-separated), else random ones.
    let ids: Vec<i64> = match std::env::var("JB_IDS") {
        Ok(v) => v.split(',').filter_map(|x| x.trim().parse().ok()).collect(),
        Err(_) => db.random_tracks(None, &[], 300).unwrap(),
    };
    let limit = if std::env::var("JB_IDS").is_ok() {
        usize::MAX
    } else {
        10
    };
    for id in ids {
        let (p, dur, _) = db.track_file(id).unwrap().unwrap();
        if crate::plex::is_plex(&p) || dur < 120.0 {
            continue;
        }
        let path = Path::new(&p);
        let Some((rate, whole)) = crate::engine::decode_clip(path, 0.0, dur) else {
            continue;
        };
        let mut offs = Vec::new();
        for t in [37.3, 61.0, 95.55] {
            let Some((_, clip)) = crate::engine::decode_clip(path, t, 2.0) else {
                continue;
            };
            let at = (t * rate as f64) as i64;
            let (mut best, mut lag) = (f64::MIN, 0i64);
            for l in -4000i64..=4000 {
                let s: f64 = (0..clip.len().min(20000))
                    .step_by(2)
                    .map(|k| {
                        clip[k] as f64
                            * *whole.get((at + l + k as i64) as usize).unwrap_or(&0.0) as f64
                    })
                    .sum();
                if s > best {
                    (best, lag) = (s, l);
                }
            }
            offs.push((lag as f64 * 1000.0 / rate as f64).round());
        }
        println!(
            "{:>30?} ms  {}  [{}]",
            offs,
            name(&p),
            Path::new(&p)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
        );
        n += 1;
        if n == limit {
            break;
        }
    }
}
