//! System media controls: keyboard media keys, the Windows media flyout and
//! lock screen (SMTC), and later macOS Now Playing / Linux MPRIS, via souvlaki.
//! During a party the controls only work while host controls are unlocked.

use crate::db::Db;
use crate::party::Party;
use crate::player::Player;
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Start the media controls on their own thread. `hwnd` is the main window
/// handle (required on Windows; ignored elsewhere).
pub fn start(
    player: Arc<Player>,
    party: Arc<Party>,
    db: Arc<Db>,
    art_dir: PathBuf,
    hwnd: Option<usize>,
) {
    std::thread::Builder::new()
        .name("media-controls".into())
        .spawn(move || {
            if let Err(e) = run(player, party, db, art_dir, hwnd) {
                log::warn!("system media controls unavailable: {e}");
            }
        })
        .ok();
}

fn run(
    player: Arc<Player>,
    party: Arc<Party>,
    db: Arc<Db>,
    art_dir: PathBuf,
    hwnd: Option<usize>,
) -> Result<(), String> {
    let config = PlatformConfig {
        dbus_name: "jukebox",
        display_name: "JukeBox",
        hwnd: hwnd.map(|h| h as *mut std::ffi::c_void),
    };
    let mut controls = MediaControls::new(config).map_err(|e| format!("{e:?}"))?;

    let (p, pa) = (player.clone(), party.clone());
    controls
        .attach(move |ev: MediaControlEvent| {
            if !pa.host_ok() {
                return; // party mode: host controls are locked
            }
            let r = match ev {
                MediaControlEvent::Toggle => p.toggle(),
                MediaControlEvent::Play if !p.state().playing => p.toggle(),
                MediaControlEvent::Pause | MediaControlEvent::Stop if p.state().playing => {
                    p.toggle()
                }
                MediaControlEvent::Next => p.next(),
                MediaControlEvent::Previous => p.prev(),
                MediaControlEvent::SetPosition(MediaPosition(d)) => p.seek(d.as_secs_f64()),
                MediaControlEvent::SeekBy(dir, d) => {
                    let s = d.as_secs_f64();
                    let delta = if matches!(dir, souvlaki::SeekDirection::Forward) {
                        s
                    } else {
                        -s
                    };
                    p.seek((p.state().position + delta).max(0.0))
                }
                _ => Ok(()),
            };
            if let Err(e) = r {
                log::warn!("media key: {e}");
            }
        })
        .map_err(|e| format!("{e:?}"))?;

    // Mirror the player: metadata when the song changes, state when it
    // plays/pauses, and the position every few seconds (Windows interpolates).
    let mut shown: Option<i64> = None;
    let mut was_playing = None;
    let mut last_pos_sent = 0.0f64;
    loop {
        let s = player.state();
        if s.current != shown {
            shown = s.current;
            let info = s.current.and_then(|id| s.track_info(&db, id));
            let cover = info
                .as_ref()
                .and_then(|t| t.art.as_ref())
                .map(|h| art_dir.join(format!("{h}.jpg")))
                .filter(|p| p.exists())
                // souvlaki strips "file://" and hands the rest to Windows'
                // StorageFile, which needs a plain native path ("file:///C:/…"
                // left "/C:/…", failed, and no song details were sent at all).
                .map(|p| format!("file://{}", p.to_string_lossy()));
            let md = match &info {
                Some(t) => MediaMetadata {
                    title: Some(&t.title),
                    artist: Some(&t.artist),
                    album: Some(&t.album),
                    cover_url: cover.as_deref(),
                    duration: Some(Duration::from_secs_f64(t.duration.max(0.0))),
                },
                None => MediaMetadata::default(),
            };
            if let Err(e) = controls.set_metadata(md.clone()) {
                log::warn!("now playing: {e:?}; sending it without the cover");
                let md = MediaMetadata {
                    cover_url: None,
                    ..md
                };
                if let Err(e) = controls.set_metadata(md) {
                    log::warn!("now playing: {e:?}");
                }
            }
            was_playing = None; // force a state update for the new song
        }
        let moved = (s.position - last_pos_sent).abs() > 3.0;
        if was_playing != Some(s.playing) || moved {
            let progress = Some(MediaPosition(Duration::from_secs_f64(s.position.max(0.0))));
            let pb = match (s.current, s.playing) {
                (None, _) => MediaPlayback::Stopped,
                (Some(_), true) => MediaPlayback::Playing { progress },
                (Some(_), false) => MediaPlayback::Paused { progress },
            };
            let _ = controls.set_playback(pb);
            was_playing = Some(s.playing);
            last_pos_sent = s.position;
        }
        std::thread::sleep(Duration::from_millis(500));
        // Keep the expected position in step while playing so `moved` only fires on seeks.
        if s.playing {
            last_pos_sent += 0.5;
        }
    }
}
