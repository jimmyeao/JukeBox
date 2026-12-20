use super::*;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

pub(super) fn open_output(sh: Arc<Shared>) -> Result<(cpal::Stream, Producer, u32, usize)> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| anyhow!("no audio output device"))?;
    let cfg = device.default_output_config()?;
    let rate = cfg.sample_rate().0;
    let dev_ch = cfg.channels() as usize;
    let config: cpal::StreamConfig = cfg.into();
    // ~1s of buffered stereo audio: enough to ride out NAS hiccups.
    let (producer, mut consumer) = rtrb::RingBuffer::<f32>::new(rate as usize * OUT_CH);
    // Visualiser tap: ~170 ms of mono audio. Written only when there's room,
    // so a slow reader can never hold up playback.
    let (mut tap, tap_rx) = rtrb::RingBuffer::<f32>::new(8192);
    *sh.tap.lock().unwrap() = Some(tap_rx);
    let stream = device.build_output_stream(
        &config,
        move |data: &mut [f32], _| {
            let req = sh.flush_req.load(Ordering::Acquire);
            if req != sh.flush_ack.load(Ordering::Relaxed) {
                let n = consumer.slots();
                if let Ok(c) = consumer.read_chunk(n) {
                    c.commit_all();
                }
                sh.flush_ack.store(req, Ordering::Release);
            }
            data.fill(0.0);
            if sh.paused.load(Ordering::Relaxed) {
                return;
            }
            let v = f32::from_bits(sh.volume.load(Ordering::Relaxed));
            let gain = v * v; // rough perceptual curve
            let frames_wanted = data.len() / dev_ch;
            let frames = (consumer.slots() / OUT_CH).min(frames_wanted);
            if frames == 0 {
                return;
            }
            if let Ok(chunk) = consumer.read_chunk(frames * OUT_CH) {
                let (a, b) = chunk.as_slices();
                if sh.tap_on.load(Ordering::Relaxed) && tap.slots() >= frames {
                    let mut it = a.iter().chain(b.iter());
                    for _ in 0..frames {
                        let l = it.next().copied().unwrap_or(0.0);
                        let r = it.next().copied().unwrap_or(0.0);
                        let _ = tap.push((l + r) * 0.5);
                    }
                }
                for (i, s) in a.iter().chain(b.iter()).enumerate() {
                    let f = i / OUT_CH;
                    let ch = i % OUT_CH;
                    if dev_ch == 1 {
                        data[f] += s * gain * 0.5;
                    } else {
                        data[f * dev_ch + ch] = s * gain;
                    }
                }
                chunk.commit_all();
            }
            sh.played.fetch_add(frames as u64, Ordering::AcqRel);
        },
        |e| log::error!("audio stream error: {e}"),
        None,
    )?;
    stream.play()?;
    Ok((stream, producer, rate, dev_ch))
}
