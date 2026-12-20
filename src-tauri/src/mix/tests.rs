use super::*;
use crate::analysis::Section;
use rubato::Resampler;

fn grid(bpm: f32, len: f32, conf: f32) -> Analysis {
    let beat = 60.0 / bpm;
    let beats: Vec<f32> = (0..)
        .map(|i| 0.5 + i as f32 * beat)
        .take_while(|&t| t < len - 1.0)
        .collect();
    let downbeats = beats.iter().step_by(4).copied().collect::<Vec<_>>();
    let outro = downbeats[downbeats.len() * 3 / 4];
    Analysis {
        version: 2,
        bpm,
        confidence: conf,
        beats,
        downbeats,
        sections: vec![
            Section {
                start: 0.5,
                energy: 0.5,
            },
            Section {
                start: outro,
                energy: 0.3,
            },
        ],
    }
}

#[test]
fn beat_matched_mix_lands_on_bars() {
    let (a, b) = (grid(124.0, 240.0, 3.0), grid(120.0, 200.0, 3.0));
    let p = plan(
        (1, Some(&a), 240.0),
        (2, Some(&b), 200.0),
        MixStyle::Blend,
        6.0,
    )
    .unwrap();
    assert!(p.matched);
    assert!(
        (p.speed - 124.0 / 120.0).abs() < 1e-4,
        "incoming sped up to match: {}",
        p.speed
    );
    let beat = 60.0 / 124.0;
    assert!((p.len - 32.0 * beat).abs() < 1e-6, "8 bars");
    assert!(
        a.downbeats
            .iter()
            .any(|&d| (d as f64 - p.out_at).abs() < 1e-6),
        "starts on a bar"
    );
    assert!(p.out_at + p.len <= 240.0, "ends before the song does");
    // Over the end of the incoming intro: in on a downbeat, the next
    // section starting just as the overlap ends.
    assert!(
        b.downbeats
            .iter()
            .any(|&d| (d as f64 - p.in_at).abs() < 1e-6),
        "in on a bar"
    );
    let next = b.sections[1].start as f64;
    let in_len = p.len * p.speed;
    assert!(
        (p.in_at + in_len - next).abs() < 60.0 / 120.0,
        "{} + {in_len} vs {next}",
        p.in_at
    );
}

/// A song that starts straight in (no intro) gets a short overlap; one
/// with a 4-bar intro, 4 bars.
#[test]
fn overlap_fits_the_incoming_intro() {
    let a = grid(124.0, 240.0, 3.0);
    let mut b = grid(124.0, 240.0, 3.0);
    b.sections = vec![
        Section {
            start: b.downbeats[0],
            energy: 0.3,
        },
        Section {
            start: b.downbeats[4],
            energy: 0.8,
        },
    ];
    let p = plan(
        (1, Some(&a), 240.0),
        (2, Some(&b), 240.0),
        MixStyle::Blend,
        6.0,
    )
    .unwrap();
    let bar = 4.0 * 60.0 / 124.0;
    assert!((p.len - 4.0 * bar).abs() < 1e-6, "4 bars: {}", p.len / bar);
    assert_eq!(p.in_at, b.downbeats[0] as f64);
    b.sections = vec![
        Section {
            start: b.downbeats[0],
            energy: 0.9,
        },
        Section {
            start: b.downbeats[1],
            energy: 0.9,
        },
    ];
    let p = plan(
        (1, Some(&a), 240.0),
        (2, Some(&b), 240.0),
        MixStyle::Blend,
        6.0,
    )
    .unwrap();
    assert!(
        (p.len - 2.0 * bar).abs() < 1e-6,
        "no intro, 2 bars: {}",
        p.len / bar
    );
}

/// The outgoing song leaves on a phrase, not into a louder section: with
/// a chorus starting late in the song, the mix starts after it, or well
/// before so the overlap is over by then.
#[test]
fn mix_out_avoids_a_rising_section() {
    let mut a = grid(124.0, 240.0, 3.0);
    let d = &a.downbeats;
    let n = d.len();
    // Verse, quiet breakdown, then a loud last chorus right up to the end.
    a.sections = vec![
        Section {
            start: d[0],
            energy: 0.5,
        },
        Section {
            start: d[n - 24],
            energy: 0.2,
        },
        Section {
            start: d[n - 12],
            energy: 0.9,
        },
    ];
    let b = grid(124.0, 240.0, 3.0);
    let p = plan(
        (1, Some(&a), 240.0),
        (2, Some(&b), 240.0),
        MixStyle::Blend,
        6.0,
    )
    .unwrap();
    let chorus = d[n - 12] as f64;
    assert!(
        p.out_at >= chorus - 0.01 || p.out_at + p.len <= chorus + 0.01,
        "overlap {:.1}..{:.1} straddles the chorus at {chorus:.1}",
        p.out_at,
        p.out_at + p.len
    );
}

#[test]
fn bpm_limit_and_half_time() {
    let a = grid(128.0, 240.0, 3.0);
    // 65 BPM counts as 130: two outgoing beats to each incoming one.
    let p = plan(
        (1, Some(&a), 240.0),
        (2, Some(&grid(65.0, 240.0, 3.0)), 240.0),
        MixStyle::Blend,
        6.0,
    )
    .unwrap();
    assert!(p.matched);
    assert!(
        (p.speed - 128.0 / 130.0).abs() < 1e-3,
        "slowed from 130 to 128: {}",
        p.speed
    );
    // 8 BPM apart: over a 6 BPM limit (a plain fade), within a 10 BPM one.
    let c = grid(120.0, 240.0, 3.0);
    let p = plan(
        (1, Some(&a), 240.0),
        (2, Some(&c), 240.0),
        MixStyle::Filter,
        6.0,
    )
    .unwrap();
    assert!(!p.matched);
    assert_eq!((p.speed, p.len), (1.0, FADE_SECS));
    assert!(
        plan(
            (1, Some(&a), 240.0),
            (2, Some(&c), 240.0),
            MixStyle::Filter,
            10.0
        )
        .unwrap()
        .matched
    );
    assert!(
        plan((1, None, 20.0), (2, None, 200.0), MixStyle::Blend, 6.0).is_none(),
        "too short to mix"
    );
}

#[test]
fn period_fit_ignores_jitter_and_skips() {
    // 128 BPM with +-15 ms jitter and two missed beats.
    let p = 60.0 / 128.0;
    let beats: Vec<f32> = (0..200)
        .filter(|&i| i != 50 && i != 120)
        .map(|i| (1.0 + i as f64 * p + 0.015 * ((i * 7919) % 13) as f64 / 6.0 - 0.015) as f32)
        .collect();
    let got = fit_period(&beats, 0.0, 200.0).unwrap();
    assert!((got - p).abs() < 2e-4, "{got} vs {p}");
}

#[test]
fn kicks_line_up() {
    // A kick every 0.5 s; the incoming one's grid is off by 0.23 s.
    let rate = 22050u32;
    let kicks = |offset: f64, secs: f64| -> Vec<f32> {
        let n = (secs * rate as f64) as usize;
        (0..n)
            .map(|i| {
                let t = i as f64 / rate as f64 - offset;
                let ph = t.rem_euclid(0.5);
                ((ph * 60.0 * std::f64::consts::TAU).sin() * (-ph * 30.0).exp()) as f32
            })
            .collect()
    };
    let out = kick_curve(&kicks(0.0, 8.0), rate);
    let inn = kick_curve(&kicks(0.23, 10.0), rate);
    // `inn` starts 1 s before the entry point; kicks at 1.23, 1.73, ... in its time.
    let shift = align_kicks(&out, &inn, 1.0, 1.0, 0.3).unwrap();
    assert!((shift - 0.23).abs() < 0.011, "{shift}");
}

/// The bass cut really cuts the bass, and leaves the song untouched when
/// the bass is all there.
#[test]
fn bass_cut_removes_the_kick() {
    let fs = 48000.0f32;
    let gain = |f: f32, g: f32| -> f32 {
        let mut c = Cut::new(fs);
        let (mut peak_in, mut peak_out) = (0.0f32, 0.0f32);
        for i in 0..(fs as usize) {
            let x = (std::f32::consts::TAU * f * i as f32 / fs).sin();
            let y = c.bass(x, g);
            if i > fs as usize / 2 {
                peak_in = peak_in.max(x.abs());
                peak_out = peak_out.max(y.abs());
            }
        }
        20.0 * (peak_out / peak_in).log10()
    };
    for f in [50.0, 60.0, 100.0, 1000.0, 5000.0] {
        println!(
            "{f} Hz: cut {:+.1} dB, half {:+.1} dB, full {:+.1} dB",
            gain(f, 0.0),
            gain(f, 0.5),
            gain(f, 1.0)
        );
    }
    assert!(gain(60.0, 0.0) < -30.0, "a 60 Hz kick is gone");
    assert!(gain(100.0, 0.0) < -10.0);
    assert!(gain(120.0, 0.0) < 0.0, "nothing in the bass is boosted");
    assert!(gain(1000.0, 0.0).abs() < 0.5, "the rest is untouched");
    for f in [50.0, 120.0, 1000.0] {
        assert!(
            gain(f, 1.0).abs() < 0.01,
            "with the bass all there, the song itself"
        );
    }
}

/// A plain fade is equal-power: never both songs at full.
#[test]
fn plain_fade_never_stacks_both_songs() {
    let mut m = Mixer::new(1000, 250, MixStyle::Blend, 48000, true, 1.0);
    for i in 0..1000 {
        let (l, _) = m.frame((0.5, 0.5), (0.0, 0.0));
        let (r, _) = {
            let t = i as f64 / 1000.0;
            (((t * std::f64::consts::FRAC_PI_2).sin() * 0.5) as f32, 0.0)
        };
        let g_out = l / 0.5;
        let g_in = r / 0.5;
        assert!(
            (g_out * g_out + g_in * g_in - 1.0).abs() < 1e-3,
            "equal power at {i}"
        );
        assert!(!(g_out > 0.8 && g_in > 0.8));
    }
}

#[test]
fn mixer_ends_on_the_untouched_incoming_song() {
    let mut m = Mixer::new(48000, 12000, MixStyle::Filter, 48000, false, 1.0);
    let sig = |i: u64| {
        (
            (i as f32 * 0.013).sin() * 0.5,
            (i as f32 * 0.021).cos() * 0.5,
        )
    };
    let mut last = (0.0, 0.0);
    for i in 0..48000 {
        last = m.frame((0.3, -0.3), sig(i));
    }
    assert!(m.finished());
    // Past the end: outgoing silent, incoming exactly itself.
    let want = sig(48000);
    let got = m.frame((0.3, -0.3), want);
    assert!(
        (got.0 - want.0).abs() < 1e-4 && (got.1 - want.1).abs() < 1e-4,
        "{got:?} vs {want:?}"
    );
    assert!(last.0.abs() <= 1.0);
}

/// Real songs: JB_MIX="out|in" (more pairs separated by ;). Plans the mix,
/// renders the incoming song through the lane as the engine would, and checks
/// the kicks stay together from the start of the overlap to its end.
#[test]
#[ignore = "set JB_MIX to out|in[;out|in...]"]
fn real_mix_stays_on_the_beat() {
    use std::path::Path;
    let pairs = std::env::var("JB_MIX").expect("JB_MIX");
    for pair in pairs.split(';') {
        let (pa, pb) = pair.split_once('|').unwrap();
        let (pa, pb) = (Path::new(pa), Path::new(pb));
        let (a, b) = (
            crate::analysis::analyse_file(pa).unwrap(),
            crate::analysis::analyse_file(pb).unwrap(),
        );
        let dur = |a: &Analysis| a.beats.last().copied().unwrap_or(0.0) as f64 + 2.0;
        let Some((plan, check)) = plan_checked(
            (1, Some(&a), dur(&a), pa),
            (2, Some(&b), dur(&b), pb),
            MixStyle::Blend,
            6.0,
        ) else {
            continue;
        };
        println!(
            "{} BPM -> {} BPM: speed {:.4}, out at {:.2}s, in at {:.3}s ({check:?}), {:.1}s overlap, matched {} {}",
            a.bpm, b.bpm, plan.speed, plan.out_at, plan.in_at, plan.len, plan.matched, plan.why
        );
        if !plan.matched {
            continue;
        }
        let shifts = kick_offsets(&plan, pa, pb).expect("decode");
        println!("   kick offset (ms) at start / middle / end of the overlap: {shifts:?}");
        // Drift grows steadily; one odd window is a fill or a break.
        let off = shifts.iter().flatten().filter(|s| s.abs() > 15.0).count();
        assert!(off <= 1, "kicks apart: {shifts:?}");
    }
}

#[test]
/// A real song through the lane at normal speed against the same audio
/// plainly resampled: how far apart are they, overall and in the bass?
/// JB_FILE: a song. cargo test --release --lib lane_vs_plain -- --ignored --nocapture
#[ignore = "needs JB_FILE"]
fn lane_vs_plain() {
    use rubato::FftFixedIn;
    for path in std::env::var("JB_FILE").expect("JB_FILE").split('|') {
        let (src, x) = crate::engine::decode_clip(std::path::Path::new(&path), 60.0, 20.0).unwrap();
        println!(
            "{}",
            std::path::Path::new(path)
                .file_name()
                .unwrap()
                .to_string_lossy()
        );
        for orate in [48000u32] {
            for speed in [1.0f64, 0.99, 1.01, 1.03, 0.97] {
                // Plain: the engine's resampler, delay removed.
                let plain: Vec<f32> = if src == orate {
                    x.clone()
                } else {
                    let mut rs =
                        FftFixedIn::<f32>::new(src as usize, orate as usize, 1024, 2, 1).unwrap();
                    let mut o = Vec::new();
                    for c in x.chunks(1024).filter(|c| c.len() == 1024) {
                        o.extend(rs.process(&[c.to_vec()], None).unwrap()[0].clone());
                    }
                    o[rs.output_delay()..].to_vec()
                };
                let mut lane = Lane::new(src, orate, speed).unwrap();
                let mut o = [Vec::new(), Vec::new()];
                for c in x.chunks(1000) {
                    lane.push(c, c, &mut o);
                }
                let laned: Vec<f32> = o[0][lane.delay()..].to_vec();
                // Compare on the plain timeline: lane sample k is song time k*speed.
                let lag_of = |f: &dyn Fn(&[f32]) -> Vec<f32>| -> f64 {
                    let (p, l) = (f(&plain), f(&laned));
                    let mut best = (f64::MIN, 0i64);
                    let r = (orate / 50) as i64;
                    for lag in -r..=r {
                        let mut s = 0.0;
                        for k in (orate as usize..p.len().min(orate as usize * 15)).step_by(3) {
                            let j = (k as f64 / speed) as i64 + lag;
                            if j >= 0 && (j as usize) < l.len() {
                                s += p[k] as f64 * l[j as usize] as f64;
                            }
                        }
                        if s > best.0 {
                            best = (s, lag);
                        }
                    }
                    best.1 as f64 * 1000.0 / orate as f64
                };
                let low = |v: &[f32]| -> Vec<f32> {
                    let mut b = Biquad::default();
                    b.set(orate as f32, 120.0, 0.707, false);
                    let mut c = b;
                    v.iter()
                        .map(|&s| {
                            let y = b.run(s);
                            c.run(y)
                        })
                        .collect()
                };
                // The kick envelope: bass loudness, smoothed (phase-blind).
                let env = |v: &[f32]| -> Vec<f32> {
                    let b = low(v);
                    let a = 1.0 - (-std::f32::consts::TAU * 30.0 / orate as f32).exp();
                    let mut y = 0.0f32;
                    let e: Vec<f32> = b
                        .iter()
                        .map(|&s| {
                            y += a * (s.abs() - y);
                            y
                        })
                        .collect();
                    // Rises only: where kicks start.
                    let mut prev = 0.0f32;
                    e.iter()
                        .map(|&x| {
                            let d = (x - prev).max(0.0);
                            prev = x;
                            d
                        })
                        .collect()
                };
                // The filters delay both the same, so their lag cancels.
                println!(
                    "{src}->{orate} x{speed}: lane vs plain {:+.2} ms waveform, {:+.2} ms kick envelope (positive: lane late)",
                    lag_of(&|v: &[f32]| v.to_vec()),
                    lag_of(&env)
                );
            }
        }
    }
}

#[test]
fn lane_keeps_time_and_reports_its_delay() {
    for (src, orate, speed) in [
        (44100u32, 48000u32, 1.05f64),
        (48000, 48000, 0.95),
        (44100, 44100, 1.0),
        (44100, 44100, 0.98),
        (48000, 44100, 1.02),
        (96000, 44100, 1.0),
        (44100, 96000, 0.97),
    ] {
        let mut lane = Lane::new(src, orate, speed).unwrap();
        // A click at 1 s into 3 s of silence.
        let mut x = vec![0.0f32; src as usize * 3];
        x[src as usize] = 1.0;
        let mut out = [Vec::new(), Vec::new()];
        for c in x.chunks(1000) {
            lane.push(c, c, &mut out);
        }
        let expect = 3.0 * orate as f64 / speed;
        let got = out[0].len() as f64;
        assert!(
            (got - expect).abs() < orate as f64 * 0.2,
            "{got} vs {expect}"
        );
        // The click comes out 1/speed seconds after the delay.
        let peak = out[0]
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .unwrap()
            .0;
        let want = lane.delay() as f64 + orate as f64 / speed;
        println!(
            "{src}->{orate} x{speed}: click {:+.2} ms from the reported delay",
            (peak as f64 - want) * 1000.0 / orate as f64
        );
        assert!(
            (peak as f64 - want).abs() < orate as f64 * 0.004,
            "click at {peak}, expected {want} ({src}->{orate}, speed {speed})"
        );
    }
}
