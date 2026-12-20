//! A plain log file (jukebox.log in the app's data folder), so a song that
//! won't play, or the app closing, leaves a record of why. JukeBox's own
//! messages from info up; other crates' warnings and errors. Panics are
//! logged too. The previous run's log is kept as jukebox.old.log.
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

struct FileLog(Mutex<File>);

impl log::Log for FileLog {
    fn enabled(&self, m: &log::Metadata) -> bool {
        let t = m.target();
        let level = if t.starts_with("jukebox") {
            log::Level::Info
        } else if t.starts_with("symphonia") {
            log::Level::Error // it warns about every damaged MP3 frame
        } else {
            log::Level::Warn
        };
        m.level() <= level
    }

    fn log(&self, r: &log::Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let (h, m, s) = (secs / 3600 % 24, secs / 60 % 60, secs % 60);
        if let Ok(mut f) = self.0.lock() {
            let _ = writeln!(
                f,
                "{h:02}:{m:02}:{s:02} UTC {:5} {}: {}",
                r.level(),
                r.target(),
                r.args()
            );
            let _ = f.flush();
        }
    }

    fn flush(&self) {
        if let Ok(mut f) = self.0.lock() {
            let _ = f.flush();
        }
    }
}

/// Start logging to `dir`/jukebox.log. Does nothing if the file can't be opened.
pub fn start(dir: &Path) {
    let path = dir.join("jukebox.log");
    let _ = std::fs::rename(&path, dir.join("jukebox.old.log"));
    let Ok(file) = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&path)
    else {
        return;
    };
    let logger: &'static FileLog = Box::leak(Box::new(FileLog(Mutex::new(file))));
    if log::set_logger(logger).is_err() {
        return;
    }
    log::set_max_level(log::LevelFilter::Info);
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_string();
        log::error!("panic in thread '{thread}': {info}");
        default(info);
    }));
    log::info!("JukeBox {} started", env!("CARGO_PKG_VERSION"));
}
