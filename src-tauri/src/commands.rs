use crate::db::{AlbumDto, PlaylistDto, SourceDto, TrackDto};
use crate::library::{Library, ScanStatus};
use crate::metadata::{Lookup, LookupStatus};
use crate::party::{Party, PartyState};
use crate::player::{Guest, Player, PlayerState};
use crate::remote;
use crate::spotify::{Page, SpDevice, SpPlayback, SpPlaylist, SpTrack, Spotify, SpotifyStatus};
use serde::Serialize;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};

type Lib<'a> = State<'a, Arc<Library>>;
type Pl<'a> = State<'a, Arc<Player>>;
type Pa<'a> = State<'a, Arc<Party>>;

fn err(e: anyhow::Error) -> String {
    format!("{e:#}")
}

#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Serialize)]
pub struct Snapshot {
    albums: Vec<AlbumDto>,
    tracks: Vec<TrackDto>,
}

#[tauri::command]
pub async fn library_snapshot(lib: Lib<'_>, after: Option<i64>) -> Result<Snapshot, String> {
    let db = lib.db.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (albums, tracks) = db.snapshot(after).map_err(err)?;
        Ok(Snapshot { albums, tracks })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn browse_folder(lib: Lib, path: String) -> Result<crate::db::FolderListing, String> {
    lib.db.browse_folder(&path).map_err(err)
}

#[tauri::command]
pub fn list_sources(lib: Lib) -> Result<Vec<SourceDto>, String> {
    lib.db.sources().map_err(err)
}

#[tauri::command]
pub fn add_source(app: AppHandle, lib: Lib, party: Pa, path: String) -> Result<(), String> {
    party.require_host()?;
    let path = path.trim().trim_end_matches(['\\', '/']).to_string();
    let p = std::path::Path::new(&path);
    if !p.is_dir() {
        return Err(format!(
            "Can't open {path}. Check that the folder exists and, for a network path, that you're signed in to the share."
        ));
    }
    lib.db.add_source(&path).map_err(err)?;
    lib.scan(app);
    Ok(())
}

#[tauri::command]
pub fn remove_source(app: AppHandle, lib: Lib, party: Pa, id: i64) -> Result<(), String> {
    party.require_host()?;
    lib.db.remove_source(id).map_err(err)?;
    use tauri::Emitter;
    let _ = app.emit("library://changed", ());
    Ok(())
}

#[tauri::command]
pub fn rescan(app: AppHandle, lib: Lib, party: Pa) -> Result<(), String> {
    party.require_host()?;
    lib.scan(app);
    Ok(())
}

#[tauri::command]
pub fn scan_status(lib: Lib) -> ScanStatus {
    lib.status()
}

#[tauri::command]
pub async fn get_lyrics(
    app: AppHandle,
    lib: Lib<'_>,
    track_id: i64,
) -> Result<Option<String>, String> {
    let Some((path, _, _)) = lib.db.track_file(track_id).map_err(err)? else {
        return Ok(None);
    };
    let online = lib.db.setting("lyrics_online").as_deref() == Some("1");
    let info = lib.db.track_info(track_id);
    let cache = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("lyrics");
    let found = tauri::async_runtime::spawn_blocking(move || {
        // Lyrics embedded in the long mix are timed against the whole file,
        // not against an individual cue track, so don't reuse them there.
        let own = if crate::cue::split_virtual(&path).1.is_some() {
            None
        } else {
            crate::library::lyrics(crate::cue::source_path(&path))
        };
        if own.as_deref().is_some_and(crate::lyrics_online::is_timed) || !online {
            return own;
        }
        // No timed lyrics in the file: try LRCLIB, else fall back to the plain ones.
        info.and_then(|t| crate::lyrics_online::timed_lyrics(&cache, &t))
            .or(own)
    });
    Ok(found.await.ok().flatten())
}

/// Beat grid and sections for a track: cached, else analysed now (under a
/// second for a song). JSON as stored, so the cache path costs nothing.
#[tauri::command]
pub async fn track_analysis(lib: Lib<'_>, track_id: i64) -> Result<Option<String>, String> {
    use crate::analysis;
    if let Some(j) = lib.db.analysis(track_id, analysis::VERSION) {
        return Ok(Some(j));
    }
    let Some(file) = lib.db.analysis_file(track_id) else {
        return Ok(None);
    };
    let path = file.path.clone();
    let found = tauri::async_runtime::spawn_blocking(move || {
        analysis::analyse_file(std::path::Path::new(&path)).ok()
    })
    .await
    .ok()
    .flatten();
    let Some(a) = found else { return Ok(None) };
    let json = serde_json::to_string(&a).map_err(|e| e.to_string())?;
    if !lib
        .db
        .save_analysis(&file, analysis::VERSION, &json)
        .map_err(err)?
    {
        return Ok(None);
    }
    Ok(Some(json))
}

#[tauri::command]
pub fn lyrics_online(lib: Lib<'_>) -> bool {
    lib.db.setting("lyrics_online").as_deref() == Some("1")
}
#[tauri::command]
pub fn set_lyrics_online(lib: Lib<'_>, party: Pa, on: bool) -> Result<(), String> {
    party.require_host()?;
    lib.db
        .set_setting("lyrics_online", if on { "1" } else { "0" });
    Ok(())
}

#[tauri::command]
pub fn player_state(p: Pl) -> PlayerState {
    p.state()
}
#[tauri::command]
pub fn player_play(p: Pl, party: Pa, ids: Vec<i64>) -> Result<(), String> {
    party.require_host()?;
    p.play_now(ids)
}
#[tauri::command]
pub fn player_enqueue(p: Pl, party: Pa, ids: Vec<i64>, next: bool) -> Result<(), String> {
    if party.host_ok() {
        return p.enqueue(ids, next);
    }
    // Guests at the touchscreen: one song at a time, to the end of the queue.
    if next || ids.len() != 1 {
        return Err(crate::party::HOST_ONLY.into());
    }
    p.enqueue_guest(
        ids[0],
        Guest {
            id: "kiosk".into(),
            name: None,
            limit: None,
        },
    )
}
#[tauri::command]
pub fn player_remove(p: Pl, party: Pa, index: usize) -> Result<(), String> {
    party.require_host()?;
    p.remove(index)
}
#[tauri::command]
pub fn player_move(p: Pl, party: Pa, from: usize, to: usize) -> Result<(), String> {
    party.require_host()?;
    p.move_item(from, to)
}
#[tauri::command]
pub fn player_next(p: Pl, party: Pa) -> Result<(), String> {
    party.require_host()?;
    p.next()
}
#[tauri::command]
pub fn player_prev(p: Pl, party: Pa) -> Result<(), String> {
    party.require_host()?;
    p.prev()
}
#[tauri::command]
pub fn player_toggle(p: Pl, party: Pa) -> Result<(), String> {
    party.require_host()?;
    p.toggle()
}
#[tauri::command]
pub fn player_seek(p: Pl, party: Pa, secs: f64) -> Result<(), String> {
    party.require_host()?;
    p.seek(secs)
}
#[tauri::command]
pub fn player_volume(p: Pl, party: Pa, volume: f32) -> Result<(), String> {
    party.require_host()?;
    p.set_volume(volume)
}
#[tauri::command]
pub fn player_mix(p: Pl, party: Pa, on: bool, style: String, bpm: u32) -> Result<(), String> {
    party.require_host()?;
    p.set_mix(on, crate::mix::MixStyle::parse(&style), bpm);
    Ok(())
}
#[tauri::command]
pub fn player_save_tempo(p: Pl, party: Pa, on: bool) -> Result<(), String> {
    party.require_host()?;
    p.set_save_tempo(on);
    Ok(())
}
#[tauri::command]
pub fn player_level(p: Pl, party: Pa, on: bool) -> Result<(), String> {
    party.require_host()?;
    p.set_level(on);
    Ok(())
}
#[tauri::command]
pub fn player_shuffle(p: Pl, party: Pa, ids: Vec<i64>, limit: Option<usize>) -> Result<(), String> {
    party.require_host()?;
    p.shuffle_play(ids, limit)
}
#[tauri::command]
pub fn player_auto_dj(p: Pl, party: Pa, on: bool) -> Result<(), String> {
    party.require_host()?;
    p.set_auto_dj(on);
    Ok(())
}

// ---------- online look-up ----------

#[tauri::command]
pub fn lookup_status(l: State<Arc<Lookup>>) -> LookupStatus {
    l.status()
}
#[tauri::command]
pub fn lookup_enable(
    app: AppHandle,
    l: State<Arc<Lookup>>,
    party: Pa,
    on: bool,
) -> Result<(), String> {
    party.require_host()?;
    l.set_enabled(app, on);
    Ok(())
}
#[tauri::command]
pub fn lookup_run(app: AppHandle, l: State<Arc<Lookup>>, party: Pa) -> Result<(), String> {
    party.require_host()?;
    l.start(app);
    Ok(())
}

// ---------- party ----------

#[tauri::command]
pub fn party_state(party: Pa) -> PartyState {
    party.state()
}
#[tauri::command]
pub fn party_start(party: Pa, p: Pl, lib: Lib, pin: Option<String>) -> Result<(), String> {
    party.start(pin)?;
    remote::ensure_started(remote::Ctx {
        player: p.inner().clone(),
        lib: lib.inner().clone(),
        party: party.inner().clone(),
    });
    Ok(())
}
#[tauri::command]
pub fn party_stop(party: Pa, pin: String) -> Result<(), String> {
    party.stop(&pin)
}
#[tauri::command]
pub fn party_unlock(party: Pa, pin: String) -> Result<(), String> {
    party.unlock(&pin)
}
#[tauri::command]
pub fn party_lock(party: Pa) {
    party.lock()
}
#[tauri::command]
pub fn party_options(party: Pa, guest_limit: u32, idle_secs: u32) -> Result<(), String> {
    party.set_options(guest_limit, idle_secs)
}
#[tauri::command]
pub fn party_change_pin(party: Pa, pin: String) -> Result<(), String> {
    party.change_pin(&pin)
}

// ---------- updates ----------

#[tauri::command]
pub fn update_status(u: State<crate::updates::Updates>) -> crate::updates::UpdateStatus {
    u.status()
}
#[tauri::command]
pub async fn update_check(app: AppHandle, party: Pa<'_>) -> Result<(), String> {
    party.require_host()?;
    crate::updates::check(&app).await
}
#[tauri::command]
pub async fn update_install(app: AppHandle, party: Pa<'_>) -> Result<(), String> {
    party.require_host()?;
    if party.active() {
        return Err(
            "End the party before updating: installing restarts JukeBox and stops the music."
                .into(),
        );
    }
    crate::updates::install(&app).await
}

#[tauri::command]
pub fn viz_enable(p: Pl, on: bool) {
    p.set_viz(on);
}
/// Visuals from everything the computer plays (for Spotify songs; see loopback.rs).
#[tauri::command]
pub fn viz_system_audio(app: AppHandle, l: State<crate::loopback::Loopback>, on: bool) {
    l.set(app, on);
}

// ---------- playlists ----------

fn playlists_changed(app: &AppHandle) {
    let _ = app.emit("playlists://changed", ());
}

fn playlist_name(name: &str) -> Result<String, String> {
    let n = name.trim();
    if n.is_empty() {
        return Err("Give the playlist a name.".into());
    }
    Ok(n.chars().take(100).collect())
}

#[tauri::command]
pub fn playlists(lib: Lib) -> Result<Vec<PlaylistDto>, String> {
    lib.db.playlists().map_err(err)
}
#[tauri::command]
pub fn playlist_create(
    app: AppHandle,
    lib: Lib,
    party: Pa,
    name: String,
    ids: Vec<i64>,
) -> Result<i64, String> {
    party.require_host()?;
    let id = lib
        .db
        .create_playlist(&playlist_name(&name)?)
        .map_err(err)?;
    lib.db.add_to_playlist(id, &ids).map_err(err)?;
    playlists_changed(&app);
    Ok(id)
}
#[tauri::command]
pub fn playlist_rename(
    app: AppHandle,
    lib: Lib,
    party: Pa,
    id: i64,
    name: String,
) -> Result<(), String> {
    party.require_host()?;
    lib.db
        .rename_playlist(id, &playlist_name(&name)?)
        .map_err(err)?;
    playlists_changed(&app);
    Ok(())
}
#[tauri::command]
pub fn playlist_delete(app: AppHandle, lib: Lib, party: Pa, id: i64) -> Result<(), String> {
    party.require_host()?;
    lib.db.delete_playlist(id).map_err(err)?;
    playlists_changed(&app);
    Ok(())
}
#[tauri::command]
pub fn playlist_add(
    app: AppHandle,
    lib: Lib,
    party: Pa,
    id: i64,
    ids: Vec<i64>,
) -> Result<usize, String> {
    party.require_host()?;
    let n = lib.db.add_to_playlist(id, &ids).map_err(err)?;
    playlists_changed(&app);
    Ok(n)
}
#[tauri::command]
pub fn playlist_set(
    app: AppHandle,
    lib: Lib,
    party: Pa,
    id: i64,
    ids: Vec<i64>,
) -> Result<(), String> {
    party.require_host()?;
    lib.db.set_playlist(id, &ids).map_err(err)?;
    playlists_changed(&app);
    Ok(())
}

/// Saves a playlist as an extended M3U file (UTF-8), which most players open.
#[tauri::command]
pub fn playlist_export(lib: Lib, party: Pa, id: i64, path: String) -> Result<(), String> {
    party.require_host()?;
    let mut out = String::from("#EXTM3U\n");
    for (file, artist, title, secs) in lib.db.playlist_paths(id).map_err(err)? {
        if !title.is_empty() {
            out += &format!("#EXTINF:{},{} - {}\n", secs.round() as i64, artist, title);
        }
        out += &file;
        out += "\n";
    }
    std::fs::write(&path, out).map_err(|e| format!("Couldn't save the playlist: {e}"))
}

/// Makes a playlist from an M3U file. Songs must already be in the library.
/// Returns the new playlist's id and how many entries weren't found.
#[tauri::command]
pub fn playlist_import(
    app: AppHandle,
    lib: Lib,
    party: Pa,
    path: String,
) -> Result<(i64, usize), String> {
    party.require_host()?;
    let bytes = std::fs::read(&path).map_err(|e| format!("Couldn't open the playlist: {e}"))?;
    let text = String::from_utf8_lossy(&bytes);
    let file = std::path::Path::new(&path);
    let dir = file.parent().unwrap_or(std::path::Path::new(""));
    let (mut ids, mut missing) = (Vec::new(), 0);
    for line in text
        .lines()
        .map(|l| l.trim().trim_start_matches('\u{feff}'))
    {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let p = std::path::Path::new(line);
        let full = if p.is_absolute() || line.starts_with("\\\\") {
            p.to_path_buf()
        } else {
            dir.join(p)
        };
        match lib.db.track_by_path(&full.to_string_lossy()) {
            Some(id) => ids.push(id),
            None => missing += 1,
        }
    }
    let name = file
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Imported".into());
    let id = lib
        .db
        .create_playlist(&playlist_name(&name)?)
        .map_err(err)?;
    lib.db.add_to_playlist(id, &ids).map_err(err)?;
    playlists_changed(&app);
    Ok((id, missing))
}

// ---------- Spotify (a separate source; see spotify.rs) ----------

type Sp<'a> = State<'a, Arc<Spotify>>;

/// Spotify calls block on the network: keep them off the main thread.
async fn sp<T: Send + 'static>(
    s: &Arc<Spotify>,
    f: impl FnOnce(&Spotify) -> anyhow::Result<T> + Send + 'static,
) -> Result<T, String> {
    let s = s.clone();
    tauri::async_runtime::spawn_blocking(move || f(&s))
        .await
        .map_err(|e| e.to_string())?
        .map_err(err)
}

#[tauri::command]
pub async fn spotify_status(s: Sp<'_>) -> Result<SpotifyStatus, String> {
    sp(&s, |s| Ok(s.status())).await
}
#[tauri::command]
pub async fn spotify_connect(
    app: AppHandle,
    s: Sp<'_>,
    party: Pa<'_>,
    client_id: String,
) -> Result<SpotifyStatus, String> {
    party.require_host()?;
    sp(&s, move |s| {
        s.connect(&client_id, |url| {
            use tauri_plugin_opener::OpenerExt;
            app.opener()
                .open_url(url, None::<&str>)
                .map_err(|e| anyhow::anyhow!("Couldn't open the browser: {e}"))
        })?;
        Ok(s.status())
    })
    .await
}
#[tauri::command]
pub async fn spotify_token(s: Sp<'_>) -> Result<String, String> {
    sp(&s, |s| s.token()).await
}
#[tauri::command]
pub async fn spotify_disconnect(s: Sp<'_>, party: Pa<'_>) -> Result<(), String> {
    party.require_host()?;
    sp(&s, |s| {
        s.disconnect();
        Ok(())
    })
    .await
}
#[tauri::command]
pub async fn spotify_search(s: Sp<'_>, q: String, offset: u64) -> Result<Page<SpTrack>, String> {
    sp(&s, move |s| s.search(&q, offset)).await
}
#[tauri::command]
pub async fn spotify_playlists(s: Sp<'_>) -> Result<Vec<SpPlaylist>, String> {
    sp(&s, |s| s.playlists()).await
}
#[tauri::command]
pub async fn spotify_playlist_items(
    s: Sp<'_>,
    id: String,
    offset: u64,
) -> Result<Page<SpTrack>, String> {
    sp(&s, move |s| s.playlist_items(&id, offset)).await
}
#[tauri::command]
pub async fn spotify_playlist_create(
    s: Sp<'_>,
    party: Pa<'_>,
    name: String,
    uris: Vec<String>,
) -> Result<SpPlaylist, String> {
    party.require_host()?;
    let name = playlist_name(&name)?;
    sp(&s, move |s| {
        let p = s.create_playlist(&name)?;
        s.add_to_playlist(&p.id, &uris)?;
        Ok(p)
    })
    .await
}
#[tauri::command]
pub async fn spotify_playlist_add(
    s: Sp<'_>,
    party: Pa<'_>,
    id: String,
    uris: Vec<String>,
) -> Result<(), String> {
    party.require_host()?;
    sp(&s, move |s| s.add_to_playlist(&id, &uris)).await
}
#[tauri::command]
pub async fn spotify_devices(s: Sp<'_>) -> Result<Vec<SpDevice>, String> {
    sp(&s, |s| s.devices()).await
}
/// Plays on the user's Spotify app. JukeBox's own playback pauses first:
/// the two never play over each other.
#[tauri::command]
pub async fn spotify_play(
    s: Sp<'_>,
    p: Pl<'_>,
    party: Pa<'_>,
    device: Option<String>,
    uris: Vec<String>,
    context: Option<String>,
    position: Option<u64>,
) -> Result<(), String> {
    party.require_host()?;
    p.ext_forget();
    sp(&s, move |s| {
        s.play(
            device.as_deref(),
            uris,
            context.map(|c| (c, position.unwrap_or(0))),
        )
    })
    .await?;
    if p.state().playing {
        p.toggle()?;
    }
    Ok(())
}
/// Plays one song of JukeBox's own queue in the page's Spotify player.
#[tauri::command]
pub async fn spotify_job_play(s: Sp<'_>, device: String, uri: String) -> Result<(), String> {
    sp(&s, move |s| s.play(Some(&device), vec![uri], None)).await
}
#[tauri::command]
pub fn spotify_job_ready(p: Pl) {
    p.ext_ready();
}
#[tauri::command]
pub fn spotify_job_report(p: Pl, report: crate::player::SpotifyReport) {
    p.ext_report(report);
}
/// Moves Spotify's music to another device. JukeBox's own playback pauses if
/// Spotify is playing there, as in `spotify_play`.
#[tauri::command]
pub async fn spotify_transfer(
    s: Sp<'_>,
    p: Pl<'_>,
    party: Pa<'_>,
    device: String,
    playing: bool,
) -> Result<bool, String> {
    party.require_host()?;
    let playing = sp(&s, move |s| s.transfer(&device, playing)).await?;
    if playing && p.state().playing {
        p.toggle()?;
    }
    Ok(playing)
}
#[tauri::command]
pub async fn spotify_control(s: Sp<'_>, party: Pa<'_>, action: String) -> Result<(), String> {
    party.require_host()?;
    sp(&s, move |s| match action.as_str() {
        "pause" => s.pause(),
        "resume" => s.resume(),
        "next" => s.skip(true),
        "previous" => s.skip(false),
        _ => anyhow::bail!("unknown action"),
    })
    .await
}
#[tauri::command]
pub async fn spotify_seek(s: Sp<'_>, party: Pa<'_>, position: f64) -> Result<(), String> {
    party.require_host()?;
    sp(&s, move |s| s.seek(position)).await
}
#[tauri::command]
pub async fn spotify_volume(s: Sp<'_>, party: Pa<'_>, volume: f64) -> Result<(), String> {
    party.require_host()?;
    sp(&s, move |s| s.volume(volume)).await
}
#[tauri::command]
pub async fn spotify_queue(s: Sp<'_>) -> Result<Vec<SpTrack>, String> {
    sp(&s, |s| s.queue()).await
}
#[tauri::command]
pub async fn spotify_queue_add(s: Sp<'_>, party: Pa<'_>, uri: String) -> Result<(), String> {
    party.require_host()?;
    sp(&s, move |s| s.queue_add(&uri)).await
}
#[tauri::command]
pub async fn spotify_playback(s: Sp<'_>) -> Result<Option<SpPlayback>, String> {
    sp(&s, |s| s.playback()).await
}

// ---------- Music Assistant and choosing the device ----------

async fn pl<T: Send + 'static>(
    p: &Arc<Player>,
    f: impl FnOnce(&Arc<Player>) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let p = p.clone();
    tauri::async_runtime::spawn_blocking(move || f(&p))
        .await
        .map_err(|e| e.to_string())?
}
#[tauri::command]
pub fn ma_status(p: Pl) -> crate::ma::MaStatus {
    p.ma().status()
}
/// The address of a Music Assistant server on this network, if one answers.
#[tauri::command]
pub async fn ma_find(p: Pl<'_>) -> Result<Option<String>, String> {
    pl(&p, |p| Ok(p.ma().find())).await
}
#[tauri::command]
pub async fn ma_connect(
    p: Pl<'_>,
    party: Pa<'_>,
    url: String,
    token: String,
) -> Result<crate::ma::MaStatus, String> {
    party.require_host()?;
    pl(&p, move |p| {
        p.ma().connect(&url, &token).map_err(err)?;
        Ok(p.ma().status())
    })
    .await
}
#[tauri::command]
pub async fn ma_disconnect(p: Pl<'_>, party: Pa<'_>) -> Result<(), String> {
    party.require_host()?;
    pl(&p, |p| {
        p.ma_disconnect();
        Ok(())
    })
    .await
}
#[tauri::command]
pub async fn ma_players(p: Pl<'_>) -> Result<Vec<crate::ma::MaPlayer>, String> {
    pl(&p, |p| p.ma().players().map_err(err)).await
}
#[tauri::command]
pub fn ma_spotify(p: Pl, party: Pa, on: bool) -> Result<(), String> {
    party.require_host()?;
    p.ma().allow_spotify(on);
    Ok(())
}
/// Moves the music to a Music Assistant player, or back here (None).
/// Returns how many queued songs couldn't move.
#[tauri::command]
pub async fn output_select(
    p: Pl<'_>,
    party: Pa<'_>,
    device: Option<crate::player::Device>,
) -> Result<usize, String> {
    party.require_host()?;
    pl(&p, move |p| p.select_output(device)).await
}
/// What to show for a Spotify song while it's being added.
#[derive(serde::Deserialize)]
pub struct ShowSong {
    uri: String,
    name: String,
    artists: String,
    image: Option<String>,
    duration: f64,
}
#[tauri::command]
pub async fn output_spotify(
    p: Pl<'_>,
    party: Pa<'_>,
    uris: Vec<String>,
    playlist: Option<String>,
    add: bool,
    show: Option<ShowSong>,
) -> Result<(), String> {
    party.require_host()?;
    let show =
        show.map(|s| crate::ma::spotify_song(&s.uri, &s.name, &s.artists, s.image, s.duration));
    pl(&p, move |p| p.out_spotify(uris, playlist, add, show)).await
}

/// Empties the selected device's queue; the playing song carries on.
#[tauri::command]
pub fn output_clear(p: Pl, party: Pa) -> Result<(), String> {
    party.require_host()?;
    p.out_clear()
}

// ---------- Plex ----------

async fn px<T: Send + 'static>(
    f: impl FnOnce(&crate::plex::Plex) -> anyhow::Result<T> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let p = crate::plex::get().ok_or_else(|| anyhow::anyhow!("Plex isn't set up"))?;
        f(p)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(err)
}

#[tauri::command]
pub async fn plex_status() -> Result<crate::plex::PlexStatus, String> {
    px(|p| Ok(p.status())).await
}

/// Opens Plex's sign-in page and waits for the user to approve JukeBox.
#[tauri::command]
pub async fn plex_connect(
    app: AppHandle,
    party: Pa<'_>,
) -> Result<crate::plex::PlexStatus, String> {
    party.require_host()?;
    px(move |p| {
        p.connect(|url| {
            use tauri_plugin_opener::OpenerExt;
            app.opener()
                .open_url(url, None::<&str>)
                .map_err(|e| anyhow::anyhow!("Couldn't open the browser: {e}"))
        })?;
        Ok(p.status())
    })
    .await
}

#[tauri::command]
pub async fn plex_disconnect(party: Pa<'_>) -> Result<(), String> {
    party.require_host()?;
    px(|p| {
        p.disconnect();
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn plex_libraries() -> Result<Vec<crate::plex::PlexLibrary>, String> {
    px(|p| p.libraries()).await
}

/// Adds a Plex music library as a source and syncs it.
#[tauri::command]
pub fn plex_add_library(
    app: AppHandle,
    lib: Lib,
    party: Pa,
    path: String,
    label: String,
) -> Result<(), String> {
    party.require_host()?;
    if !crate::plex::is_plex(&path) {
        return Err("That isn't a Plex library.".into());
    }
    lib.db.set_setting(&format!("label:{path}"), &label);
    lib.db.add_source(&path).map_err(err)?;
    lib.scan(app);
    Ok(())
}
