//! Visuals for Spotify songs: captures what this computer is playing and feeds
//! the visualiser's analyser. Off by default; the user turns it on knowing
//! Spotify's Developer Policy (III.13) forbids analysing Spotify audio. It
//! hears everything the computer plays, not only Spotify.
//!
//! Windows uses WASAPI output loopback. macOS uses ScreenCaptureKit, which
//! needs the Screen Recording/System Audio permission once.
#[cfg(not(target_os = "macos"))]
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
#[cfg(not(target_os = "macos"))]
use cpal::{FromSample, SizedSample};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};

#[derive(Default)]
pub struct Loopback {
    stop: Mutex<Option<Arc<AtomicBool>>>,
}

impl Loopback {
    pub fn set(&self, app: AppHandle, on: bool) {
        let mut cur = self.stop.lock().unwrap();
        if let Some(s) = cur.take() {
            s.store(true, Ordering::Relaxed);
        }
        if !on {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        *cur = Some(stop.clone());
        std::thread::Builder::new()
            .name("loopback".into())
            .spawn(move || {
                if let Err(e) = capture(app.clone(), stop) {
                    log::warn!("system audio capture failed: {e:#}");
                    let _ = app.emit("viz://system-audio-error", format!("{e:#}"));
                }
            })
            .ok();
    }
}

#[cfg(not(target_os = "macos"))]
fn capture(app: AppHandle, stop: Arc<AtomicBool>) -> anyhow::Result<()> {
    let dev = cpal::default_host()
        .default_output_device()
        .ok_or_else(|| anyhow::anyhow!("no output device"))?;
    let cfg = dev.default_output_config()?;
    let rate = cfg.sample_rate().0;
    let (prod, cons) = rtrb::RingBuffer::<f32>::new(rate as usize);
    // On Windows, an input stream on an output device records what it plays.
    let stream = match cfg.sample_format() {
        cpal::SampleFormat::F32 => build::<f32>(&dev, &cfg.into(), prod)?,
        cpal::SampleFormat::I16 => build::<i16>(&dev, &cfg.into(), prod)?,
        cpal::SampleFormat::I32 => build::<i32>(&dev, &cfg.into(), prod)?,
        cpal::SampleFormat::U16 => build::<u16>(&dev, &cfg.into(), prod)?,
        f => anyhow::bail!("unsupported sample format {f:?}"),
    };
    stream.play()?;
    crate::viz::run(app, cons, rate, Some(stop));
    drop(stream);
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn build<T>(
    dev: &cpal::Device,
    cfg: &cpal::StreamConfig,
    mut prod: rtrb::Producer<f32>,
) -> anyhow::Result<cpal::Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let ch = cfg.channels as usize;
    Ok(dev.build_input_stream(
        cfg,
        move |data: &[T], _| {
            for frame in data.chunks(ch) {
                let m = frame.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() / ch as f32;
                let _ = prod.push(m);
            }
        },
        |e| log::warn!("system audio capture: {e}"),
        None,
    )?)
}

#[cfg(target_os = "macos")]
fn capture(app: AppHandle, stop: Arc<AtomicBool>) -> anyhow::Result<()> {
    macos::capture(app, stop)
}

#[cfg(target_os = "macos")]
mod macos {
    use anyhow::anyhow;
    use screencapturekit::prelude::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};
    use tauri::AppHandle;

    struct Audio {
        prod: Mutex<rtrb::Producer<f32>>,
    }

    impl Audio {
        fn add(sums: &mut Vec<f32>, counts: &mut Vec<u16>, frame: usize, x: f32) {
            if frame >= sums.len() {
                sums.resize(frame + 1, 0.0);
                counts.resize(frame + 1, 0);
            }
            sums[frame] += x;
            counts[frame] += 1;
        }
    }

    impl SCStreamOutputTrait for Audio {
        fn did_output_sample_buffer(
            &self,
            sample: CMSampleBuffer,
            output_type: SCStreamOutputType,
        ) {
            if output_type != SCStreamOutputType::Audio || !sample.data_is_ready() {
                return;
            }
            let Ok(list) = sample.audio_buffer_list() else {
                return;
            };
            let mut sums = Vec::<f32>::new();
            let mut counts = Vec::<u16>::new();
            for buffer in list.iter() {
                let channels = buffer.number_channels.max(1) as usize;
                let samples: Vec<f32> = buffer
                    .data()
                    .chunks_exact(4)
                    .map(|x| f32::from_ne_bytes([x[0], x[1], x[2], x[3]]))
                    .collect();
                if channels == 1 {
                    for (frame, x) in samples.into_iter().enumerate() {
                        Self::add(&mut sums, &mut counts, frame, x);
                    }
                } else {
                    for (frame, xs) in samples.chunks(channels).enumerate() {
                        for &x in xs {
                            Self::add(&mut sums, &mut counts, frame, x);
                        }
                    }
                }
            }
            let mut prod = self.prod.lock().unwrap_or_else(|e| e.into_inner());
            for (frame, sum) in sums.into_iter().enumerate() {
                let n = counts[frame];
                if n > 0 {
                    let _ = prod.push(sum / f32::from(n));
                }
            }
        }
    }

    pub fn capture(app: AppHandle, stop: Arc<AtomicBool>) -> anyhow::Result<()> {
        let content = SCShareableContent::get().map_err(|e| {
            anyhow!("ScreenCaptureKit is unavailable. Allow JukeBox in System Settings → Privacy & Security → Screen Recording/System Audio, then reopen visuals: {e}")
        })?;
        let display = content
            .displays()
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("no display for system audio capture"))?;
        let filter = SCContentFilter::create()
            .with_display(&display)
            .with_excluding_windows(&[])
            .build()?;
        let config = SCStreamConfiguration::new()
            .with_width(2)
            .with_height(2)
            .with_captures_audio(true)
            .with_sample_rate(48_000)
            .with_channel_count(2)
            .with_excludes_current_process_audio(false);
        let (prod, cons) = rtrb::RingBuffer::<f32>::new(48_000);
        let mut stream = SCStream::new(&filter, &config)?;
        stream.add_output_handler(
            Audio {
                prod: Mutex::new(prod),
            },
            SCStreamOutputType::Audio,
        )?;
        stream.start_capture().map_err(|e| {
            anyhow!("could not start system audio capture. Allow JukeBox in System Settings → Privacy & Security → Screen Recording/System Audio, then reopen visuals: {e}")
        })?;
        crate::viz::run(app, cons, 48_000, Some(stop));
        let _ = stream.stop_capture();
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn add_mixes_channels_by_frame() {
            let mut sums = Vec::new();
            let mut counts = Vec::new();
            Audio::add(&mut sums, &mut counts, 0, 0.5);
            Audio::add(&mut sums, &mut counts, 0, -0.25);
            Audio::add(&mut sums, &mut counts, 1, 1.0);
            assert_eq!(sums, vec![0.25, 1.0]);
            assert_eq!(counts, vec![2, 1]);
        }
    }
}
