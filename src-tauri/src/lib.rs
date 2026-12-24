mod analysis;
mod art;
mod castsrv;
mod commands;
mod cue;
mod db;
mod engine;
mod library;
mod logfile;
mod loopback;
mod loudness;
mod lyrics_online;
mod ma;
mod media;
mod mediasrv;
mod metadata;
mod mix;
#[cfg(test)]
mod mix_survey;
mod party;
mod player;
mod plex;
mod queue;
mod remote;
mod spotify;
mod stream;
mod stretch;
mod tempo_tag;
mod updates;
mod viz;

use std::sync::Arc;
use tauri::http::{Response, StatusCode};
use tauri::{Listener, Manager};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        // art://localhost/<hash>.jpg (http://art.localhost/... on Windows)
        .register_asynchronous_uri_scheme_protocol("art", |ctx, request, responder| {
            let name = request.uri().path().trim_start_matches('/').to_string();
            let lib = ctx
                .app_handle()
                .state::<Arc<library::Library>>()
                .inner()
                .clone();
            std::thread::spawn(move || {
                let hash = name.trim_end_matches(".jpg");
                let valid = !hash.is_empty() && hash.chars().all(|c| c.is_ascii_hexdigit());
                let resp = match valid.then(|| std::fs::read(lib.art.path_for(hash))) {
                    Some(Ok(bytes)) => Response::builder()
                        .header("Content-Type", "image/jpeg")
                        .header("Cache-Control", "max-age=31536000, immutable")
                        // Album covers are used as WebGL textures by the visualiser.
                        .header("Access-Control-Allow-Origin", "*")
                        .body(bytes),
                    _ => Response::builder()
                        .status(StatusCode::NOT_FOUND)
                        .body(Vec::new()),
                };
                responder.respond(resp.unwrap());
            });
        })
        .register_asynchronous_uri_scheme_protocol("media", |ctx, request, responder| {
            let lib = ctx
                .app_handle()
                .state::<Arc<library::Library>>()
                .inner()
                .clone();
            std::thread::spawn(move || responder.respond(mediasrv::serve(&lib.db, &request)));
        })
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(dir.join("art"))?;
            logfile::start(&dir);
            let db = Arc::new(db::Db::open(&dir.join("library.db"))?);
            if let Err(e) = db.normalise_genres(library::normalise_genre) {
                log::warn!("genre clean-up failed: {e:#}");
            }
            // File-name rules changed: re-read untagged songs on this start's scan.
            if let Err(e) = db.reread_untagged_once("3") {
                log::warn!("couldn't queue untagged songs for re-reading: {e:#}");
            }
            let art = Arc::new(art::ArtCache::new(dir.join("art")));
            let lib = Arc::new(library::Library::new(db.clone(), art));
            plex::Plex::init(db.clone());
            lib.watch_folders(app.handle().clone());
            let party = party::Party::new(db.clone(), app.handle().clone());
            let lookup = metadata::Lookup::new(lib.clone());
            {
                // After each scan, fill gaps online if the host opted in.
                let (lookup, handle) = (lookup.clone(), app.handle().clone());
                app.listen("library://scan-done", move |_| {
                    if lookup.enabled() {
                        lookup.start(handle.clone());
                    }
                });
            }
            let player = player::Player::start(app.handle().clone(), db.clone());
            {
                // Media keys, the Windows media flyout and the lock screen.
                #[cfg(windows)]
                let hwnd = app
                    .get_webview_window("main")
                    .and_then(|w| w.hwnd().ok())
                    .map(|h| h.0 as usize);
                #[cfg(not(windows))]
                let hwnd = None;
                media::start(
                    player.clone(),
                    party.clone(),
                    db.clone(),
                    dir.join("art"),
                    hwnd,
                );
            }
            // Picks up changes made while we were closed; started below, once
            // the player is registered so the scan can hold playback.
            let startup_scan = lib.clone();
            if db.setting("art_checked").as_deref() != Some("1") {
                // One-off: find covers cached before damaged images were detected.
                let (db, lib, handle, dir) = (
                    db.clone(),
                    lib.clone(),
                    app.handle().clone(),
                    dir.join("art"),
                );
                std::thread::spawn(move || {
                    let bad = art::sweep_damaged(&dir);
                    if !bad.is_empty() {
                        match db.drop_art(&bad) {
                            Ok(n) => {
                                log::info!("{} damaged covers removed from {n} albums", bad.len())
                            }
                            Err(e) => log::warn!("couldn't clear damaged covers: {e:#}"),
                        }
                        lib.scan(handle);
                    }
                    db.set_setting("art_checked", "1");
                });
            }
            if party.active() {
                // Restarted mid-party: bring the phone remote back.
                remote::ensure_started(remote::Ctx {
                    player: player.clone(),
                    lib: lib.clone(),
                    party: party.clone(),
                });
            }
            app.manage(lib);
            app.manage(player);
            app.manage(party);
            startup_scan.scan(app.handle().clone());
            app.manage(updates::Updates::new(app.handle()));
            updates::Updates::start(app.handle().clone());
            app.manage(lookup);
            app.manage(loopback::Loopback::default());
            app.manage(Arc::new(spotify::Spotify::new(db.clone())));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::library_snapshot,
            commands::browse_folder,
            commands::list_sources,
            commands::add_source,
            commands::remove_source,
            commands::rescan,
            commands::scan_status,
            commands::get_lyrics,
            commands::player_state,
            commands::player_play,
            commands::player_enqueue,
            commands::player_remove,
            commands::player_move,
            commands::player_next,
            commands::player_prev,
            commands::player_toggle,
            commands::player_seek,
            commands::player_volume,
            commands::player_auto_dj,
            commands::player_mix,
            commands::player_level,
            commands::player_save_tempo,
            commands::player_shuffle,
            commands::viz_enable,
            commands::viz_system_audio,
            commands::ma_status,
            commands::ma_find,
            commands::ma_connect,
            commands::ma_disconnect,
            commands::ma_players,
            commands::ma_spotify,
            commands::output_select,
            commands::output_spotify,
            commands::output_clear,
            commands::plex_status,
            commands::plex_connect,
            commands::plex_disconnect,
            commands::plex_libraries,
            commands::plex_add_library,
            commands::update_status,
            commands::update_check,
            commands::update_install,
            commands::lyrics_online,
            commands::track_analysis,
            commands::set_lyrics_online,
            commands::lookup_status,
            commands::lookup_enable,
            commands::lookup_run,
            commands::party_state,
            commands::party_start,
            commands::party_stop,
            commands::party_unlock,
            commands::party_lock,
            commands::party_options,
            commands::party_change_pin,
            commands::playlists,
            commands::playlist_create,
            commands::playlist_rename,
            commands::playlist_delete,
            commands::playlist_add,
            commands::playlist_set,
            commands::playlist_export,
            commands::playlist_import,
            commands::spotify_status,
            commands::spotify_connect,
            commands::spotify_disconnect,
            commands::spotify_token,
            commands::spotify_search,
            commands::spotify_playlists,
            commands::spotify_playlist_items,
            commands::spotify_playlist_create,
            commands::spotify_playlist_add,
            commands::spotify_devices,
            commands::spotify_play,
            commands::spotify_job_play,
            commands::spotify_job_ready,
            commands::spotify_job_report,
            commands::spotify_transfer,
            commands::spotify_control,
            commands::spotify_seek,
            commands::spotify_volume,
            commands::spotify_queue,
            commands::spotify_queue_add,
            commands::spotify_playback,
        ])
        .build(tauri::generate_context!())
        .expect("error while running tauri application")
        .run(|_, event| match event {
            tauri::RunEvent::ExitRequested { code, .. } => {
                log::info!("exit requested (code {code:?})")
            }
            tauri::RunEvent::Exit => log::info!("JukeBox closed normally"),
            tauri::RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::Destroyed,
                ..
            } => {
                log::info!("window '{label}' closed")
            }
            _ => {}
        });
}

#[cfg(test)]
mod bindings;

#[cfg(test)]
fn fixture(name: &str) -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    assert!(
        path.is_file(),
        "Missing {name}. Run bash scripts/make-fixtures.sh before testing."
    );
    path
}
