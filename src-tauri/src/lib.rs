mod art;
mod commands;
mod db;
mod engine;
mod library;
mod metadata;
mod party;
mod player;
mod remote;

use std::sync::Arc;
use tauri::http::{Response, StatusCode};
use tauri::{Listener, Manager};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        // art://localhost/<hash>.jpg (http://art.localhost/... on Windows)
        .register_asynchronous_uri_scheme_protocol("art", |ctx, request, responder| {
            let name = request.uri().path().trim_start_matches('/').to_string();
            let lib = ctx.app_handle().state::<Arc<library::Library>>().inner().clone();
            std::thread::spawn(move || {
                let hash = name.trim_end_matches(".jpg");
                let valid = !hash.is_empty() && hash.chars().all(|c| c.is_ascii_hexdigit());
                let resp = match valid.then(|| std::fs::read(lib.art.path_for(hash))) {
                    Some(Ok(bytes)) => Response::builder()
                        .header("Content-Type", "image/jpeg")
                        .header("Cache-Control", "max-age=31536000, immutable")
                        .body(bytes),
                    _ => Response::builder().status(StatusCode::NOT_FOUND).body(Vec::new()),
                };
                responder.respond(resp.unwrap());
            });
        })
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(dir.join("art"))?;
            let db = Arc::new(db::Db::open(&dir.join("library.db"))?);
            if let Err(e) = db.normalise_genres(library::normalise_genre) {
                log::warn!("genre clean-up failed: {e:#}");
            }
            let art = Arc::new(art::ArtCache::new(dir.join("art")));
            let lib = Arc::new(library::Library::new(db.clone(), art));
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
            let player = player::Player::start(app.handle().clone(), db);
            // Pick up changes made while we were closed.
            lib.scan(app.handle().clone());
            if party.active() {
                // Restarted mid-party: bring the phone remote back.
                remote::ensure_started(remote::Ctx { player: player.clone(), lib: lib.clone(), party: party.clone() });
            }
            app.manage(lib);
            app.manage(player);
            app.manage(party);
            app.manage(lookup);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::library_snapshot,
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
