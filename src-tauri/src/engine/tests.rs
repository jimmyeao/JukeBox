//! Offline tests of the decode path (no audio device). Fixtures come from
//! scripts/make-fixtures.sh.
use super::*;

/// Test aid: during a mix, output only the outgoing (1) or incoming (2)
/// side, untouched, so the two can be compared beat for beat.
pub(super) static SOLO: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// Test aid: where the engine believed each song was as a mix began
/// (outgoing heard, incoming start, incoming speed).
static POS: Mutex<Vec<(f64, f64, f64)>> = Mutex::new(Vec::new());

/// How far `out` (engine output at `rate`) sits from `song` played from
/// `t` at `speed` (ms; positive: the engine is late), by cross-correlation
/// over five seconds, broadband and in the bass.
fn lag_vs_file(
    out: &[f32],
    song: &std::path::Path,
    t: f64,
    speed: f64,
    rate: u32,
) -> Option<(f64, f64)> {
    let (src, x) = decode_clip(song, t - 0.1, 7.0 * speed + 0.2)?;
    let n = (rate as usize * 5).min(out.len());
    // The song resampled onto the output timeline, by linear interpolation.
    let at = |k: f64| -> f32 {
        let pos = (0.1 + k * speed / rate as f64) * src as f64;
        let i = pos.floor() as usize;
        let f = (pos - i as f64) as f32;
        match (x.get(i), x.get(i + 1)) {
            (Some(a), Some(b)) => a + (b - a) * f,
            _ => 0.0,
        }
    };
    let r = (rate / 25) as i64; // +-40 ms
    let reference: Vec<f32> = (-r..n as i64 + r).map(|k| at(k as f64)).collect();
    let lowpass = |v: &[f32]| -> Vec<f32> {
        let mut y = 0.0f32;
        let a = 1.0 - (-std::f32::consts::TAU * 120.0 / rate as f32).exp();
        v.iter()
            .map(|&s| {
                y += a * (s - y);
                y
            })
            .collect()
    };
    let best = |o: &[f32], refr: &[f32]| -> f64 {
        let mut b = (f64::MIN, 0i64);
        for lag in -r..=r {
            // Engine frame k holds the song's frame k - lag.
            let s: f64 = (0..n)
                .step_by(2)
                .map(|k| o[k] as f64 * refr[(k as i64 - lag + r) as usize] as f64)
                .sum();
            if s > b.0 {
                b = (s, lag);
            }
        }
        b.1 as f64 * 1000.0 / rate as f64
    };
    let (lo, lr) = (lowpass(&out[..n]), lowpass(&reference));
    Some((best(&out[..n], &reference), best(&lo, &lr)))
}

/// Auto-DJ chains through the real engine: A -> B -> C, as the app plays
/// them (the second mix leaves a song that itself came in on a mix). Each
/// chain is rendered twice, once with only the outgoing side audible
/// during the mixes and once with only the incoming; Beat This! compares
/// the two over each overlap (ms apart at start / middle / end; positive:
/// incoming late).
///
/// JB_DB, JB_REPLAY (genre/from/to pairs from mix_survey), JB_CHAINS (how many).
/// cargo test --release --lib engine_mix_chain -- --ignored --nocapture --test-threads=1
#[test]
#[ignore = "needs JB_DB and JB_REPLAY"]
fn engine_mix_chain() {
    use crate::db::Db;
    use crate::mix::{self, MixStyle};
    use crate::player::{cached_analysis, choose_match};
    use std::path::Path;
    let db = Db::open(Path::new(&std::env::var("JB_DB").expect("JB_DB"))).unwrap();
    let pairs: Vec<(String, i64, i64)> =
        std::fs::read_to_string(std::env::var("JB_REPLAY").expect("JB_REPLAY"))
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
            .collect();
    let want: usize = std::env::var("JB_CHAINS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(6);
    let measure = |id: i64| {
        cached_analysis(&db, id).or_else(|| {
            let (p, _, _) = db.track_file(id).ok()??;
            crate::analysis::analyse_file(Path::new(&p)).ok()
        })
    };
    let local = |id: &i64| {
        db.track_file(*id)
            .ok()
            .flatten()
            .is_some_and(|f| !crate::plex::is_plex(&f.0))
    };
    let rate = 48000u32;
    let mut done = 0;
    for (genre, a, b) in pairs {
        if done == want {
            break;
        }
        let (Some(an_a), Some(an_b)) = (measure(a), measure(b)) else {
            continue;
        };
        let cands: Vec<i64> = db
            .random_tracks(Some(&genre), &[a, b], 80)
            .unwrap()
            .into_iter()
            .filter(|id| local(id))
            .take(30)
            .collect();
        let Some((gap, c)) = choose_match(&an_b, &cands, |id| cached_analysis(&db, id), measure)
        else {
            continue;
        };
        if gap > mix::DEFAULT_MAX_BPM {
            continue;
        }
        let an_c = measure(c);
        let file = |id: i64| db.track_file(id).unwrap().unwrap();
        let ((pa, da, _), (pb, dbur, _), (pc, dc, _)) = (file(a), file(b), file(c));
        let Some((p1, c1)) = mix::plan_checked(
            (a, Some(&an_a), da, Path::new(&pa)),
            (b, Some(&an_b), dbur, Path::new(&pb)),
            MixStyle::Blend,
            mix::DEFAULT_MAX_BPM,
        ) else {
            continue;
        };
        let Some((p2, c2)) = mix::plan_checked(
            (b, Some(&an_b), dbur, Path::new(&pb)),
            (c, an_c.as_ref(), dc, Path::new(&pc)),
            MixStyle::Blend,
            mix::DEFAULT_MAX_BPM,
        ) else {
            continue;
        };
        if !p1.matched && !p2.matched {
            continue;
        }
        done += 1;
        let name = |p: &str| {
            Path::new(p)
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .chars()
                .take(40)
                .collect::<String>()
        };
        println!("\n{genre}: {} -> {} -> {}", name(&pa), name(&pb), name(&pc));
        // Render both ways; note where each mix starts on the output timeline.
        let mut renders = Vec::new();
        let mut starts = Vec::new();
        let mut mixed: Vec<f32> = Vec::new();
        for solo in [1u8, 2, 0] {
            SOLO.store(solo, Ordering::Relaxed);
            let (prod, mut cons) = rtrb::RingBuffer::<f32>::new(rate as usize * OUT_CH * 4);
            let sh = Arc::new(Shared {
                played: AtomicU64::new(0),
                paused: AtomicBool::new(false),
                volume: AtomicU32::new(1f32.to_bits()),
                flush_req: AtomicU64::new(0),
                flush_ack: AtomicU64::new(0),
                boundaries: Mutex::new(VecDeque::new()),
                end_at: AtomicU64::new(u64::MAX),
                tap_on: AtomicBool::new(false),
                tap: Mutex::new(None),
                mix_plan: Mutex::new(Some(p1.clone())),
                pending: Mutex::new(None),
                gains: Default::default(),
                level: AtomicBool::new(true),
            });
            // Plan B -> C once B is the incoming song, as the app does when it starts.
            let queue = Mutex::new(VecDeque::from([
                TrackRef {
                    item: QItem::plain(b),
                    path: pb.clone().into(),
                },
                TrackRef {
                    item: QItem::plain(c),
                    path: pc.clone().into(),
                },
            ]));
            let (sh2, p2c) = (sh.clone(), p2.clone());
            let hooks = Hooks {
                next: Box::new(move || {
                    let t = queue.lock().unwrap().pop_front()?;
                    if t.item.id == p2c.from {
                        *sh2.mix_plan.lock().unwrap() = Some(p2c.clone());
                    }
                    Some(t)
                }),
                requeue: Box::new(|_| {}),
                error: Box::new(|_, m| panic!("decode error: {m}")),
            };
            let mut d = DecoderThread::new(sh.clone(), prod, rate, 2, hooks);
            d.handle(Cmd::Load {
                track: TrackRef {
                    item: QItem::plain(a),
                    path: pa.clone().into(),
                },
                start: 0.0,
                play: true,
                requeue_current: false,
            });
            let mut out: Vec<f32> = Vec::new();
            let mut st = Vec::new();
            let mut was = false;
            while d.cur.is_some() || d.mix.is_some() {
                d.decode_step();
                let now = d.mix.is_some();
                if now && !was {
                    let m = d.mix.as_ref().unwrap();
                    let heard = d.cur.as_ref().unwrap().pos() - d.cur_lag();
                    let in_pos = m.inc.pos(); // nothing decoded yet: where it starts
                    st.push((d.written, m.mixer.total_frames()));
                    if solo == 1 {
                        POS.lock()
                            .unwrap()
                            .push((heard, in_pos, m.lane.speed_now()));
                    }
                }
                was = now;
                let n = cons.slots();
                if n > 0 {
                    let ch = cons.read_chunk(n).unwrap();
                    let (x, y) = ch.as_slices();
                    let v: Vec<f32> = x.iter().chain(y).copied().collect();
                    if solo == 0 {
                        mixed.extend(&v);
                    } else {
                        out.extend(v.chunks(OUT_CH).map(|f| 0.5 * (f[0] + f[1])));
                    }
                    ch.commit_all();
                }
            }
            if solo == 0 {
                break;
            }
            renders.push(out);
            starts = st;
        }
        SOLO.store(0, Ordering::Relaxed);
        let pos = std::mem::take(&mut *POS.lock().unwrap());
        for (k, &(heard, in_pos, speed)) in pos.iter().enumerate() {
            let (Some(&(at, _)), from, to) = (starts.get(k), [&pa, &pb][k], [&pb, &pc][k]) else {
                continue;
            };
            let at = at as usize;
            let o = lag_vs_file(&renders[0][at..], Path::new(from), heard, 1.0, rate);
            let i = lag_vs_file(&renders[1][at..], Path::new(to), in_pos, speed, rate);
            println!(
                "  mix {}: engine vs file (ms, broadband/bass): outgoing {o:?}, incoming {i:?}",
                k + 1
            );
        }
        for (k, (plan, &(at, total))) in [&p1, &p2].into_iter().zip(&starts).enumerate() {
            let label = if k == 0 {
                "mix 1 (from a song that started normally)"
            } else {
                "mix 2 (from a song that came in on a mix)"
            };
            if !plan.matched {
                println!("  {label}: fade ({})", plan.why);
                continue;
            }
            let (s, e) = (at as usize, (at + total) as usize);
            let e = e.min(renders[0].len()).min(renders[1].len());
            let heard = mix::ai_offsets(&renders[0][s..e], &renders[1][s..e], rate);
            // Every beat, not just the medians: how bad the worst ones get.
            if let Some(mut errs) = mix::ai_beat_errors(&renders[0][s..e], &renders[1][s..e], rate)
            {
                errs.iter_mut().for_each(|x| *x = x.abs());
                errs.sort_by(f64::total_cmp);
                let q = |f: f64| {
                    errs.get(((errs.len() as f64 - 1.0) * f).round() as usize)
                        .copied()
                        .unwrap_or(f64::NAN)
                };
                println!(
                    "      every beat (ms, absolute): median {:.0}, 90% {:.0}, worst {:.0} of {}",
                    q(0.5),
                    q(0.9),
                    q(1.0),
                    errs.len()
                );
            }
            // The mix as heard, 4 s either side, for listening.
            if let Ok(dir) = std::env::var("JB_WAV") {
                let (a, z) = (
                    s.saturating_sub(4 * rate as usize) * OUT_CH,
                    ((e + 4 * rate as usize) * OUT_CH).min(mixed.len()),
                );
                let file = format!(
                    "{dir}/{:02}-mix{}-{}.wav",
                    done,
                    k + 1,
                    name(if k == 0 { &pb } else { &pc })
                        .replace(|c: char| !c.is_alphanumeric() && c != ' ', "")
                );
                write_wav(Path::new(&file), rate, &mixed[a..z]);
            }
            // The same plan rendered offline, as mix_survey does.
            let (pf, pt) = if k == 0 { (&pa, &pb) } else { (&pb, &pc) };
            let cell = mix::AI_OFFSETS.get_or_init(Default::default);
            *cell.lock().unwrap() = None;
            let kicks = mix::kick_offsets(plan, Path::new(pf), Path::new(pt)).unwrap_or_default();
            let offline = cell.lock().unwrap().clone();
            println!(
                "  {label}: speed {:+.1}%, {:.0}s, check {:?}\n      engine: Beat This! apart (ms) {heard:?}\n      offline: Beat This! {offline:?}, kicks {:?}",
                (plan.speed - 1.0) * 100.0,
                plan.len,
                if k == 0 { &c1 } else { &c2 },
                kicks
                    .iter()
                    .map(|s| s.map(|v| v as i32))
                    .collect::<Vec<_>>()
            );
        }
    }
}

/// Where an impulse comes out of the engine's resampler, against where its
/// reported delay says it should.
#[test]
fn resampler_delay_is_what_it_reports() {
    for (from, to) in [(44100usize, 48000usize), (48000, 44100), (96000, 48000)] {
        let mut rs = FftFixedIn::<f32>::new(from, to, RS_CHUNK, 2, 2).unwrap();
        println!(
            "{from}->{to}: wants {} in, gives {} out per call",
            rs.input_frames_next(),
            rs.output_frames_next()
        );
        let at = 5000usize;
        let mut x = vec![0.0f32; from];
        x[at] = 1.0;
        let mut out = Vec::new();
        for c in x.chunks(RS_CHUNK) {
            if c.len() == RS_CHUNK {
                out.extend(rs.process(&[c.to_vec(), c.to_vec()], None).unwrap()[0].clone());
            }
        }
        let peak = out
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .unwrap()
            .0;
        let want = at as f64 * to as f64 / from as f64 + rs.output_delay() as f64;
        println!(
            "{from}->{to}: peak at {peak}, expected {want:.1} (reported delay {}), off by {:.2} ms",
            rs.output_delay(),
            (peak as f64 - want) * 1000.0 / to as f64
        );
    }
}

/// One song alone through the engine: does its output sit where the
/// engine's positions say? (ms late at a few points, net of the resampler
/// delay, which positions allow for.) JB_FILES: paths separated by '|'.
#[test]
#[ignore = "needs JB_FILES"]
fn engine_position_check() {
    let rate = 48000u32;
    for (f, start) in std::env::var("JB_FILES")
        .expect("JB_FILES")
        .split('|')
        .flat_map(|f| [(f, 0.0), (f, 95.55)])
    {
        let path = PathBuf::from(f);
        let (prod, mut cons) = rtrb::RingBuffer::<f32>::new(rate as usize * OUT_CH * 4);
        let sh = Arc::new(Shared {
            played: AtomicU64::new(0),
            paused: AtomicBool::new(false),
            volume: AtomicU32::new(1f32.to_bits()),
            flush_req: AtomicU64::new(0),
            flush_ack: AtomicU64::new(0),
            boundaries: Mutex::new(VecDeque::new()),
            end_at: AtomicU64::new(u64::MAX),
            tap_on: AtomicBool::new(false),
            tap: Mutex::new(None),
            mix_plan: Mutex::new(None),
            pending: Mutex::new(None),
            gains: Default::default(),
            level: AtomicBool::new(true),
        });
        let hooks = Hooks {
            next: Box::new(|| None),
            requeue: Box::new(|_| {}),
            error: Box::new(|_, m| panic!("{m}")),
        };
        let mut d = DecoderThread::new(sh, prod, rate, 2, hooks);
        d.handle(Cmd::Load {
            track: TrackRef {
                item: QItem::plain(1),
                path: path.clone(),
            },
            start,
            play: true,
            requeue_current: false,
        });
        let mut out = Vec::new();
        // (output frame, believed position) every so often.
        let mut marks = Vec::new();
        let mut next_mark = start + 10.0;
        let mut src_rate = 0;
        while d.cur.is_some() {
            d.decode_step();
            if let Some(c) = d.cur.as_ref() {
                src_rate = c.rate;
                let heard = c.pos() - d.cur_lag();
                if heard >= next_mark {
                    marks.push((d.written as usize, heard));
                    next_mark += 30.0;
                }
            }
            let n = cons.slots();
            if n > 0 {
                let ch = cons.read_chunk(n).unwrap();
                let (x, y) = ch.as_slices();
                let v: Vec<f32> = x.iter().chain(y).copied().collect();
                out.extend(v.chunks(OUT_CH).map(|f| 0.5 * (f[0] + f[1])));
                ch.commit_all();
            }
        }
        let lags: Vec<String> = marks
            .iter()
            .take(5)
            .filter_map(|&(at, t)| lag_vs_file(&out[at..], &path, t, 1.0, rate))
            .map(|(l, _)| format!("{l:+.2}"))
            .collect();
        println!(
            "{} Hz from {start:>5}s  {lags:?}  {}",
            src_rate,
            path.file_name().unwrap().to_string_lossy()
        );
    }
}

/// How long decoding from the start takes, to reach a point 3 minutes in.
#[test]
#[ignore = "needs JB_FILE"]
fn exact_seek_cost() {
    let p = PathBuf::from(std::env::var("JB_FILE").unwrap());
    let t = std::time::Instant::now();
    decode_clip(&p, 180.0, 0.5).unwrap();
    println!("decode to 3:00: {:?}", t.elapsed());
}

use crate::fixture;

/// Decode `files` back to back through the real pipeline; return the left channel.
fn render(files: &[&str], out_rate: u32) -> Option<Vec<f32>> {
    let mut refs: VecDeque<TrackRef> = VecDeque::new();
    for (i, f) in files.iter().enumerate() {
        refs.push_back(TrackRef {
            item: QItem::plain(i as i64),
            path: fixture(f),
        });
    }
    render_refs(refs, out_rate)
}

fn render_refs(mut refs: VecDeque<TrackRef>, out_rate: u32) -> Option<Vec<f32>> {
    let count = refs.len();
    let first = refs.pop_front()?;
    let rest = Mutex::new(refs);
    let (prod, mut cons) = rtrb::RingBuffer::<f32>::new(out_rate as usize * OUT_CH * 30);
    let sh = Arc::new(Shared {
        played: AtomicU64::new(0),
        paused: AtomicBool::new(false),
        volume: AtomicU32::new(1f32.to_bits()),
        flush_req: AtomicU64::new(0),
        flush_ack: AtomicU64::new(0),
        boundaries: Mutex::new(VecDeque::new()),
        end_at: AtomicU64::new(u64::MAX),
        tap_on: AtomicBool::new(false),
        tap: Mutex::new(None),
        mix_plan: Mutex::new(None),
        pending: Mutex::new(None),
        gains: Default::default(),
        level: AtomicBool::new(true),
    });
    let hooks = Hooks {
        next: Box::new(move || rest.lock().unwrap().pop_front()),
        requeue: Box::new(|_| {}),
        error: Box::new(|_, m| panic!("decode error: {m}")),
    };
    let mut d = DecoderThread::new(sh.clone(), prod, out_rate, 2, hooks);
    d.handle(Cmd::Load {
        track: first,
        start: 0.0,
        play: true,
        requeue_current: false,
    });
    while d.cur.is_some() {
        d.decode_step();
    }
    let n = cons.slots();
    let chunk = cons.read_chunk(n).ok()?;
    let (a, b) = chunk.as_slices();
    let left: Vec<f32> = a.iter().chain(b).step_by(OUT_CH).copied().collect();
    // One boundary per track, at the exact frame where the previous one ended.
    assert_eq!(sh.boundaries.lock().unwrap().len(), count);
    Some(left)
}

/// Two songs through a planned mix: the incoming song starts at the planned
/// point, takes over halfway, and plays out to its end.
#[test]
fn mix_overlaps_two_songs() {
    let (a, b) = (fixture("a.flac"), fixture("b.flac"));
    let rate = 44100u32;
    let len_a = render(&["a.flac"], rate).unwrap().len() as f64 / rate as f64;
    let len_b = render(&["b.flac"], rate).unwrap().len() as f64 / rate as f64;
    let out_at = len_a * 0.5;
    let overlap = (len_a * 0.3).min(len_b * 0.3);
    let (prod, mut cons) = rtrb::RingBuffer::<f32>::new(rate as usize * OUT_CH * 60);
    let sh = Arc::new(Shared {
        played: AtomicU64::new(0),
        paused: AtomicBool::new(false),
        volume: AtomicU32::new(1f32.to_bits()),
        flush_req: AtomicU64::new(0),
        flush_ack: AtomicU64::new(0),
        boundaries: Mutex::new(VecDeque::new()),
        end_at: AtomicU64::new(u64::MAX),
        tap_on: AtomicBool::new(false),
        tap: Mutex::new(None),
        mix_plan: Mutex::new(Some(MixPlan {
            from: 0,
            to: 1,
            out_at,
            len: overlap,
            in_at: 0.0,
            speed: 1.03,
            style: crate::mix::MixStyle::Filter,
            beat: 0.1,
            matched: true,
            why: "",
            end: 100.0,
            trim: 1.0,
        })),
        pending: Mutex::new(None),
        gains: Default::default(),
        level: AtomicBool::new(true),
    });
    let next = Mutex::new(Some(TrackRef {
        item: QItem {
            id: 1,
            guest: Some("phone".into()),
            name: Some("Sam".into()),
        },
        path: b,
    }));
    let hooks = Hooks {
        next: Box::new(move || next.lock().unwrap().take()),
        requeue: Box::new(|_| {}),
        error: Box::new(|_, m| panic!("decode error: {m}")),
    };
    let mut d = DecoderThread::new(sh.clone(), prod, rate, 2, hooks);
    d.handle(Cmd::Load {
        track: TrackRef {
            item: QItem::plain(0),
            path: a,
        },
        start: 0.0,
        play: true,
        requeue_current: false,
    });
    let mut guard = 0;
    while d.cur.is_some() || d.mix.is_some() {
        d.decode_step();
        guard += 1;
        assert!(guard < 1_000_000, "decoder never finished");
    }
    let n = cons.slots();
    let chunk = cons.read_chunk(n).unwrap();
    let (x, y) = chunk.as_slices();
    let out: Vec<f32> = x.iter().chain(y).step_by(OUT_CH).copied().collect();
    let secs = out.len() as f64 / rate as f64;
    // Song A up to the mix, then all of B (a little shorter: it ran 3% fast at first).
    let want = out_at + len_b;
    assert!(
        (secs - want).abs() < 0.5,
        "{secs:.2}s, expected about {want:.2}s"
    );
    assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
    let b = sh.boundaries.lock().unwrap();
    let first_b = b.iter().find(|x| x.item.id == 1).expect("B became audible");
    assert_eq!(first_b.item.name.as_deref(), Some("Sam"));
    let at = first_b.at as f64 / rate as f64;
    assert!(
        (at - (out_at + overlap / 2.0)).abs() < 0.1,
        "B took over at {at:.2}s"
    );
    assert!(sh.pending.lock().unwrap().is_none());
}

/// A skip past the mix point: the beat-match moves on to the next bar line;
/// skipped to the last second, the song plays straight on into the next.
#[test]
fn a_skip_past_the_mix_point_still_mixes_on_the_bar() {
    let (a, b) = (fixture("a.flac"), fixture("b.flac"));
    let rate = 44100u32;
    let len_a = render(&["a.flac"], rate).unwrap().len() as f64 / rate as f64;
    let (out_at, beat) = (len_a * 0.3, 0.05);
    let bar = 4.0 * beat;
    let overlap = 8.0 * bar;
    // Returns when B became audible, in seconds of output.
    let run = |start: f64| -> f64 {
        let (prod, _cons) = rtrb::RingBuffer::<f32>::new(rate as usize * OUT_CH * 60);
        let sh = Arc::new(Shared {
            played: AtomicU64::new(0),
            paused: AtomicBool::new(false),
            volume: AtomicU32::new(1f32.to_bits()),
            flush_req: AtomicU64::new(0),
            flush_ack: AtomicU64::new(0),
            boundaries: Mutex::new(VecDeque::new()),
            end_at: AtomicU64::new(u64::MAX),
            tap_on: AtomicBool::new(false),
            tap: Mutex::new(None),
            mix_plan: Mutex::new(Some(MixPlan {
                from: 0,
                to: 1,
                out_at,
                len: overlap,
                in_at: 0.0,
                speed: 1.0,
                style: crate::mix::MixStyle::Blend,
                beat,
                matched: true,
                why: "",
                end: len_a,
                trim: 1.0,
            })),
            pending: Mutex::new(None),
            gains: Default::default(),
            level: AtomicBool::new(true),
        });
        let next = Mutex::new(Some(TrackRef {
            item: QItem::plain(1),
            path: b.clone(),
        }));
        let hooks = Hooks {
            next: Box::new(move || next.lock().unwrap().take()),
            requeue: Box::new(|_| {}),
            error: Box::new(|_, m| panic!("decode error: {m}")),
        };
        let mut d = DecoderThread::new(sh.clone(), prod, rate, 2, hooks);
        d.handle(Cmd::Load {
            track: TrackRef {
                item: QItem::plain(0),
                path: a.clone(),
            },
            start,
            play: true,
            requeue_current: false,
        });
        let mut guard = 0;
        while d.cur.is_some() || d.mix.is_some() {
            d.decode_step();
            guard += 1;
            assert!(guard < 1_000_000, "decoder never finished");
        }
        let bs = sh.boundaries.lock().unwrap();
        bs.iter()
            .find(|x| x.item.id == 1)
            .expect("B became audible")
            .at as f64
            / rate as f64
    };
    // Half a second late: the mix starts 3 bars on (the next bar line),
    // over as many whole bars as fit before A's end; B takes over halfway.
    let start = out_at + 0.5;
    let at = out_at + 3.0 * bar;
    let len = overlap.min(((len_a - at) / bar).floor() * bar);
    assert!(
        len >= 2.0 * bar,
        "fixture too short ({len_a:.2}s) for this test"
    );
    let want = (at - start) + len / 2.0;
    let got = run(start);
    assert!(
        (got - want).abs() < 0.05,
        "B took over at {got:.2}s, expected {want:.2}s"
    );
    // Under two bars and two seconds of music left: no mix, B follows A's end.
    let left = 1.5 * bar;
    let got = run(len_a - left);
    assert!(
        (got - left).abs() < 0.05,
        "B came in at {got:.2}s, expected at A's end ({left:.2}s)"
    );
}

#[test]
fn music_video_sound_plays() {
    let out = render(&["video.mp4"], 44100).expect("render audio");
    // render() returns one channel. 4 s of 44.1 kHz from the MP4's AAC track
    // (AAC's encoder delay and padding allow a little slack).
    let frames = out.len();
    assert!((frames as i64 - 176400).abs() < 4096, "{frames} frames");
    assert!(out.iter().any(|s| s.abs() > 0.1), "silent");
}

#[test]
fn flac_split_is_sample_exact() {
    let whole = render(&["whole.flac"], 44100).unwrap();
    let split = render(&["a.flac", "b.flac"], 44100).unwrap();
    assert_eq!(whole.len(), 264_600, "whole file length");
    assert_eq!(split.len(), whole.len(), "gap or overlap between tracks");
    let max = whole
        .iter()
        .zip(&split)
        .map(|(a, b)| (a - b).abs())
        .fold(0f32, f32::max);
    assert!(max < 1e-6, "split playback differs from original by {max}");
}

#[test]
fn mp3_split_is_gapless() {
    let whole = render(&["whole.mp3"], 44100).unwrap();
    let split = render(&["a.mp3", "b.mp3"], 44100).unwrap();
    eprintln!("mp3 whole={} split={}", whole.len(), split.len());
    // Encoder delay/padding must be trimmed: same length as the source signal.
    assert_eq!(split.len(), 264_600, "split length");
    assert_eq!(whole.len(), 264_600, "whole length");
    // No click or silence at the join (3s = sample 132300).
    let j = 132_300usize;
    let max_step = split[j - 200..j + 200]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0f32, f32::max);
    assert!(max_step < 0.03, "discontinuity at join: {max_step}");
}

#[test]
fn resampled_join_is_continuous() {
    let out = render(&["a.flac", "b.flac"], 48000).expect("render audio");
    let expected = 6 * 48000;
    assert!(
        (out.len() as i64 - expected).abs() < 2048,
        "length {} vs {expected}",
        out.len()
    );
    // 441 Hz at amplitude 1/8 moves at most ~0.0072 per sample at 48 kHz.
    let max_step = out[2048..out.len() - 2048]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0f32, f32::max);
    assert!(
        max_step < 0.012,
        "discontinuity in resampled stream: {max_step}"
    );
}

#[test]
fn seek_lands_on_the_right_sample() {
    let path = fixture("whole.flac");
    let mut a = open_track(&TrackRef {
        item: QItem::plain(1),
        path,
    })
    .unwrap();
    let s = a
        .format
        .seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time: Time::from(2.5),
                track_id: Some(a.track),
            },
        )
        .unwrap();
    assert_eq!(s.required_ts, 110_250);
    assert!(s.actual_ts <= s.required_ts);
}

/// 16-bit stereo WAV from interleaved samples.
fn write_wav(path: &std::path::Path, rate: u32, lr: &[f32]) {
    let data: Vec<u8> = lr
        .iter()
        .flat_map(|&x| ((x.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())
        .collect();
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    std::fs::write(path, out).unwrap();
}

fn write_test_wav(path: &std::path::Path, rate: u32, secs: f32) {
    let frames = (rate as f32 * secs) as usize;
    let mut data = Vec::new();
    for i in 0..frames {
        let v = ((i as f32 / rate as f32 * 441.0 * std::f32::consts::TAU).sin() * 12000.0) as i16;
        data.extend_from_slice(&v.to_le_bytes());
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    std::fs::write(path, out).unwrap();
}

#[test]
fn cue_segments_are_sample_exact() {
    let dir = std::env::temp_dir().join(format!("jukebox-engine-cue-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let audio = dir.join("mix.wav");
    write_test_wav(&audio, 44100, 3.0);
    let base = audio.to_string_lossy();
    let mut refs = VecDeque::new();
    for (id, n, start, end) in [(0, 1, 0, 1000), (1, 2, 1000, 2000), (2, 3, 2000, 3000)] {
        refs.push_back(TrackRef {
            item: QItem::plain(id),
            path: PathBuf::from(format!("{base}#cue={n}-{start}-{end}")),
        });
    }
    let split = render_refs(refs, 44100).expect("cue segments render");
    let mut whole_refs = VecDeque::new();
    whole_refs.push_back(TrackRef {
        item: QItem::plain(9),
        path: audio.clone(),
    });
    let whole = render_refs(whole_refs, 44100).expect("whole renders");
    assert_eq!(split.len(), 132_300, "split length");
    assert_eq!(whole.len(), split.len(), "whole length");
    let max = whole
        .iter()
        .zip(&split)
        .map(|(a, b)| (a - b).abs())
        .fold(0f32, f32::max);
    assert!(max < 1e-6, "cue playback differs from source by {max}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn seeking_a_cue_segment_restarts_its_end_counter() {
    let dir = std::env::temp_dir().join(format!("jukebox-seek-cue-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let audio = dir.join("mix.wav");
    write_test_wav(&audio, 44100, 3.0);
    let track = TrackRef {
        item: QItem::plain(1),
        path: PathBuf::from(format!("{}#cue=1-1000-3000", audio.to_string_lossy())),
    };
    let (prod, _cons) = rtrb::RingBuffer::<f32>::new(44100 * OUT_CH * 4);
    let sh = Arc::new(Shared {
        played: AtomicU64::new(0),
        paused: AtomicBool::new(false),
        volume: AtomicU32::new(1f32.to_bits()),
        flush_req: AtomicU64::new(0),
        flush_ack: AtomicU64::new(0),
        boundaries: Mutex::new(VecDeque::new()),
        end_at: AtomicU64::new(u64::MAX),
        tap_on: AtomicBool::new(false),
        tap: Mutex::new(None),
        mix_plan: Mutex::new(None),
        pending: Mutex::new(None),
        gains: Default::default(),
        level: AtomicBool::new(true),
    });
    let hooks = Hooks {
        next: Box::new(|| None),
        requeue: Box::new(|_| {}),
        error: Box::new(|_, m| panic!("decode error: {m}")),
    };
    let mut d = DecoderThread::new(sh, prod, 44100, 2, hooks);
    d.handle(Cmd::Load {
        track: track.clone(),
        start: 0.0,
        play: true,
        requeue_current: false,
    });
    while d.cur.as_ref().is_some_and(|c| c.out_frames == 0) {
        d.decode_step();
    }
    assert!(d.cur.as_ref().unwrap().out_frames > 0);
    d.handle(Cmd::Seek { track, secs: 0.5 });
    assert_eq!(d.cur.as_ref().unwrap().out_frames, 0);
    assert_eq!(d.cur.as_ref().unwrap().limit_frames, Some(66_150));
    let _ = std::fs::remove_dir_all(dir);
}

/// Runs against the real output device at zero volume (silent).
/// `cargo test live_device -- --ignored --nocapture`
#[test]
#[ignore]
fn live_device_plays_through_queue() {
    let (a, b) = (fixture("a.flac"), fixture("b.flac"));
    let next = Mutex::new(Some(TrackRef {
        item: QItem::plain(2),
        path: b,
    }));
    let hooks = Hooks {
        next: Box::new(move || next.lock().unwrap().take()),
        requeue: Box::new(|_| {}),
        error: Box::new(|_, m| panic!("{m}")),
    };
    let e = Engine::start(hooks, 0.0).expect("audio device");
    eprintln!("device rate {}", e.rate);
    e.load(
        TrackRef {
            item: QItem::plain(1),
            path: a,
        },
        0.0,
        true,
        false,
    );
    let t0 = std::time::Instant::now();
    let mut seen = Vec::new();
    let mut last_pos = -1.0;
    while t0.elapsed() < Duration::from_secs(9) {
        let s = e.status();
        if seen.last() != Some(&s.current) {
            eprintln!(
                "{:>5.2}s: now {:?} at {:.2}s, upcoming {:?}",
                t0.elapsed().as_secs_f64(),
                s.current,
                s.position,
                s.upcoming
            );
            seen.push(s.current);
            last_pos = -1.0;
        }
        if s.current.is_some() {
            assert!(s.position + 0.05 >= last_pos, "position went backwards");
            last_pos = s.position;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(seen, vec![None, Some(1), Some(2), None], "track sequence");
}
