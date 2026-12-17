//! Visuals for Spotify songs: captures what this PC is playing (WASAPI
//! loopback) and feeds the visualiser's analyser. Off by default; the user
//! turns it on knowing Spotify's Developer Policy (III.13) forbids analysing
//! Spotify audio. It hears everything the PC plays, not only Spotify.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::AppHandle;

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
                if let Err(e) = capture(app, stop) {
                    log::warn!("system audio capture failed: {e:#}");
                }
            })
            .ok();
    }
}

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
