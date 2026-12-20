//! Self-update via tauri-plugin-updater: signed MSI updates from the
//! release feed. Checks quietly in the background; installs only when the
//! host asks, and never during a party (installing restarts the app).

use serde::Serialize;
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

const FIRST_CHECK: Duration = Duration::from_secs(30);
const EVERY: Duration = Duration::from_secs(6 * 3600);

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    /// This build has a signing key and a release feed.
    pub configured: bool,
    pub current: String,
    pub checking: bool,
    pub available: Option<String>,
    pub notes: Option<String>,
    pub installing: bool,
    /// 0..1 while downloading.
    pub progress: f32,
    pub error: Option<String>,
    pub last_checked: Option<i64>,
}

pub struct Updates {
    status: Mutex<UpdateStatus>,
    pending: Mutex<Option<Update>>,
}

impl Updates {
    pub fn new(app: &AppHandle) -> Self {
        let cfg = app.config().plugins.0.get("updater");
        let has = |k: &str| {
            cfg.and_then(|c| c.get(k)).is_some_and(|v| match v {
                serde_json::Value::String(s) => !s.is_empty(),
                serde_json::Value::Array(a) => !a.is_empty(),
                _ => false,
            })
        };
        Self {
            status: Mutex::new(UpdateStatus {
                configured: has("pubkey") && has("endpoints"),
                current: app.package_info().version.to_string(),
                ..Default::default()
            }),
            pending: Mutex::new(None),
        }
    }

    pub fn status(&self) -> UpdateStatus {
        self.status.lock().unwrap().clone()
    }

    fn set(&self, app: &AppHandle, f: impl FnOnce(&mut UpdateStatus)) {
        let s = {
            let mut s = self.status.lock().unwrap();
            f(&mut s);
            s.clone()
        };
        let _ = app.emit("update://status", s);
    }

    /// Background checks for the life of the app.
    pub fn start(app: AppHandle) {
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(FIRST_CHECK).await;
            loop {
                let _ = check(&app).await;
                tokio::time::sleep(EVERY).await;
            }
        });
    }
}

pub async fn check(app: &AppHandle) -> Result<(), String> {
    let me = app.state::<Updates>();
    if !me.status().configured {
        return Err("Updates aren't set up in this build.".into());
    }
    if me.status().checking || me.status().installing {
        return Ok(());
    }
    me.set(app, |s| {
        s.checking = true;
        s.error = None;
    });
    let res = async {
        app.updater()
            .map_err(|e| e.to_string())?
            .check()
            .await
            .map_err(|e| e.to_string())
    }
    .await;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .ok();
    match res {
        Ok(found) => {
            let (v, notes) = found
                .as_ref()
                .map(|u| (Some(u.version.clone()), u.body.clone()))
                .unwrap_or((None, None));
            *me.pending.lock().unwrap() = found;
            me.set(app, |s| {
                s.checking = false;
                s.available = v;
                s.notes = notes;
                s.last_checked = now;
            });
            Ok(())
        }
        Err(e) => {
            log::warn!("update check failed: {e}");
            me.set(app, |s| {
                s.checking = false;
                s.error = Some("Couldn't check for updates. Check the internet connection.".into());
                s.last_checked = now;
            });
            Err(e)
        }
    }
}

/// Download, install and restart. The caller has checked host access.
pub async fn install(app: &AppHandle) -> Result<(), String> {
    let me = app.state::<Updates>();
    let Some(update) = me.pending.lock().unwrap().take() else {
        return Err("There's no update to install. Check for updates first.".into());
    };
    me.set(app, |s| {
        s.installing = true;
        s.progress = 0.0;
        s.error = None;
    });
    let mut got = 0usize;
    let progress_app = app.clone();
    let res = update
        .download_and_install(
            move |chunk, total| {
                got += chunk;
                if let Some(t) = total.filter(|t| *t > 0) {
                    let p = got as f32 / t as f32;
                    progress_app
                        .state::<Updates>()
                        .set(&progress_app, |s| s.progress = p.min(1.0));
                }
            },
            || {},
        )
        .await;
    match res {
        Ok(()) => app.restart(),
        Err(e) => {
            log::warn!("update install failed: {e}");
            // Leave the same download available to the retry button.
            *me.pending.lock().unwrap() = Some(update);
            me.set(app, |s| {
                s.installing = false;
                s.error = Some(format!("The update couldn't be installed: {e}"));
            });
            Err(e.to_string())
        }
    }
}
