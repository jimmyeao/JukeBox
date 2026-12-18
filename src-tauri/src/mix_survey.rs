//! How well Auto-DJ's mixing does on a real library: for random songs from
//! each genre, Auto-DJ picks the next song the way the app does, the mix is
//! planned, and the kicks are measured through the overlap.
//!
//! cargo test --release --lib mix_survey -- --ignored --nocapture
//! with JB_DB (library.db), JB_GENRES ("Pop;House;..."), JB_PAIRS (per genre, default 3).

use crate::analysis::{self, Analysis};
use crate::db::Db;
use crate::mix::{self, MixStyle};
use crate::player::{cached_analysis, choose_match};
use std::path::Path;

const MAX_BPM: f64 = mix::DEFAULT_MAX_BPM;

fn name(path: &str) -> String {
    let n = Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    n.chars().take(44).collect()
}

#[test]
#[ignore = "needs JB_DB and JB_GENRES"]
fn mix_survey() {
    let db = Db::open(Path::new(&std::env::var("JB_DB").expect("JB_DB"))).unwrap();
    let genres = std::env::var("JB_GENRES").expect("JB_GENRES");
    let per: usize = std::env::var("JB_PAIRS").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
    let measure = |id: i64| -> Option<Analysis> {
        // With JB_NO_AI, always the old analyser (the cache may hold AI grids).
        let cached = if std::env::var_os("JB_NO_AI").is_some() { None } else { cached_analysis(&db, id) };
        cached.or_else(|| {
            let (p, _, _) = db.track_file(id).ok()??;
            analysis::analyse_file(Path::new(&p)).ok()
        })
    };
    // Tallies: beat-matched and tight, matched but slipping, faded (too far
    // apart / unsteady or unsure / no beat), not measurable.
    let (mut tight, mut slip, mut far, mut unsure, mut beatless, mut other) = (0, 0, 0, 0, 0, 0);
    let mut gaps = Vec::new();
    // JB_REPLAY: a file of "genre<TAB>from<TAB>to" pairs from an earlier run
    // (JB_SAVE writes one), so two analysers can be judged on the same songs.
    let replay: Option<Vec<(String, i64, i64)>> = std::env::var("JB_REPLAY").ok().map(|f| {
        std::fs::read_to_string(f).unwrap().lines().filter_map(|l| {
            let mut it = l.split('\t');
            Some((it.next()?.to_string(), it.next()?.parse().ok()?, it.next()?.parse().ok()?))
        }).collect()
    });
    let mut saved = String::new();
    let genre_list: Vec<String> = match &replay {
        Some(r) => { let mut g: Vec<String> = r.iter().map(|x| x.0.clone()).collect(); g.dedup(); g }
        None => genres.split(';').map(String::from).collect(),
    };
    for genre in genre_list.iter().map(String::as_str) {
        println!("\n== {genre}");
        let fixed: Vec<(i64, i64)> = replay.iter().flatten().filter(|x| x.0 == genre).map(|x| (x.1, x.2)).collect();
        let rounds = if replay.is_some() { fixed.len() } else { per };
        for round in 0..rounds {
            // Local files only: this test has no Plex connection.
            let local = |id: &i64| db.track_file(*id).ok().flatten().is_some_and(|f| !crate::plex::is_plex(&f.0));
            let pinned = fixed.get(round).copied();
            let from = match pinned {
                Some((f, _)) => f,
                None => match db.random_tracks(Some(genre), &[], 20).unwrap().into_iter().find(|id| local(id)) {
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
                let cands: Vec<i64> = db.random_tracks(Some(genre), &[from], 80).unwrap().into_iter().filter(|id| local(id)).take(40).collect();
                if cands.is_empty() {
                    break;
                }
                let cache = |id| if std::env::var_os("JB_NO_AI").is_some() { None } else { cached_analysis(&db, id) };
                match choose_match(&a, &cands, cache, &measure) {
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
                b.as_ref().map(|b| format!("{:.0}", b.bpm)).unwrap_or("?".into())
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
                        format!("{g:.1} BPM apart, but {} (confidence {:.1} / {})", plan.why, a.confidence,
                            b.as_ref().map(|b| format!("{:.1}", b.confidence)).unwrap_or_default())
                    }
                };
                println!("{head}\n      fade: {why}");
                continue;
            }
            let shifts = mix::kick_offsets(&plan, Path::new(&pa), Path::new(&pb)).unwrap_or_default();
            let off = shifts.iter().flatten().filter(|s| s.abs() > 15.0).count();
            let ok = off <= 1 && !shifts.is_empty();
            if ok { tight += 1 } else { slip += 1 }
            println!(
                "{head}\n      beat-matched {}: speed {:+.1}%, {:.0}s overlap, kick fix {}, kicks apart (ms) start/mid/end {:?}",
                if ok { "OK" } else { "SLIPPING" },
                (plan.speed - 1.0) * 100.0,
                plan.len,
                match check {
                    Some(mix::KickCheck::Locked { moved, speed_fix }) =>
                        format!("{:+.0} ms, speed {:+.2}%", moved * 1000.0, speed_fix * 100.0),
                    _ => "none (no clear kicks; beat grid only)".into(),
                },
                shifts.iter().map(|s| s.map(|v| v as i32)).collect::<Vec<_>>()
            );
        }
    }
    if let Ok(f) = std::env::var("JB_SAVE") {
        std::fs::write(f, &saved).unwrap();
    }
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
        let Some(old) = db.analysis(id, 2).and_then(|j| serde_json::from_str::<Analysis>(&j).ok()) else { continue };
        let (p, _, _) = db.track_file(id).unwrap().unwrap();
        if crate::plex::is_plex(&p) || old.beats.len() < 32 {
            continue;
        }
        let new = analysis::analyse_file(Path::new(&p)).unwrap();
        let mut d: Vec<f32> = old.beats.iter().filter_map(|&b| {
            new.beats.iter().map(|&x| x - b).min_by(|x, y| x.abs().total_cmp(&y.abs()))
        }).collect();
        d.sort_by(f32::total_cmp);
        println!("{:>5} ms  {}", (d[d.len() / 2] * 1000.0).round(), name(&p));
        n += 1;
        if n == 12 {
            break;
        }
    }
}

/// The old onset analyser against Beat This!, song by song, with timings.
#[test]
#[ignore = "needs JB_DB"]
fn beat_ai_compare() {
    let db = Db::open(Path::new(&std::env::var("JB_DB").expect("JB_DB"))).unwrap();
    let n: usize = std::env::var("JB_N").ok().and_then(|v| v.parse().ok()).unwrap_or(12);
    let mut done = 0;
    for id in db.random_tracks(None, &[], 200).unwrap() {
        let (p, _, _) = db.track_file(id).unwrap().unwrap();
        if crate::plex::is_plex(&p) {
            continue;
        }
        let path = Path::new(&p);
        // SAFETY: tests here run one at a time (--test-threads=1).
        unsafe { std::env::set_var("JB_NO_AI", "1") };
        let t = std::time::Instant::now();
        let Ok(old) = analysis::analyse_file(path) else { continue };
        let t_old = t.elapsed();
        unsafe { std::env::remove_var("JB_NO_AI") };
        let t = std::time::Instant::now();
        let Ok(new) = analysis::analyse_file(path) else { continue };
        let t_new = t.elapsed();
        let jitter = |a: &Analysis| -> f64 {
            // Spread of beat times about a line fitted over each 16 beats (ms).
            let b: Vec<f64> = a.beats.iter().map(|&x| x as f64).collect();
            let mut e = Vec::new();
            for w in b.windows(16).step_by(16) {
                let n = w.len() as f64;
                let mk = (n - 1.0) / 2.0;
                let mt = w.iter().sum::<f64>() / n;
                let p = w.iter().enumerate().map(|(k, t)| (k as f64 - mk) * (t - mt)).sum::<f64>()
                    / w.iter().enumerate().map(|(k, _)| (k as f64 - mk).powi(2)).sum::<f64>();
                e.extend(w.iter().enumerate().map(|(k, t)| (t - (mt + p * (k as f64 - mk))).abs()));
            }
            e.sort_by(f64::total_cmp);
            e.get(e.len() / 2).copied().unwrap_or(f64::NAN) * 1000.0
        };
        println!(
            "{:<44} old {:>5.1} BPM c{:>4.1} jitter {:>4.1} ms ({:>4.1}s) | AI {:>5.1} BPM c{:>4.1} jitter {:>4.1} ms, {} bars ({:>4.1}s)",
            name(&p), old.bpm, old.confidence, jitter(&old), t_old.as_secs_f32(),
            new.bpm, new.confidence, jitter(&new), new.downbeats.len(), t_new.as_secs_f32()
        );
        done += 1;
        if done == n {
            break;
        }
    }
}
