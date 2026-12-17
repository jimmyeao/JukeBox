//! LAN remote: a tiny web app that guests open by scanning the QR code.
//! Guest-only API: see what's playing, search, add a song. No host actions
//! are reachable from here.

use crate::db::TrackInfo;
use crate::library::Library;
use crate::party::Party;
use crate::player::{Guest, Player};
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone)]
pub struct Ctx {
    pub player: Arc<Player>,
    pub lib: Arc<Library>,
    pub party: Arc<Party>,
}

static STARTED: AtomicBool = AtomicBool::new(false);
const PORTS: std::ops::Range<u16> = 47800..47810;

/// Start the server once (idempotent). Publishes the URL and QR code to the party.
pub fn ensure_started(ctx: Ctx) {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let Some(listener) = PORTS
        .clone()
        .find_map(|p| std::net::TcpListener::bind(("0.0.0.0", p)).ok())
    else {
        log::error!("remote: no free port in {PORTS:?}");
        STARTED.store(false, Ordering::SeqCst);
        return;
    };
    let port = listener
        .local_addr()
        .map(|a| a.port())
        .unwrap_or(PORTS.start);
    let _ = listener.set_nonblocking(true);
    let ip = local_ip_address::local_ip()
        .map(|i| i.to_string())
        .unwrap_or_else(|_| "localhost".into());
    let url = format!("http://{ip}:{port}/");
    ctx.party.set_remote(url.clone(), qr_svg(&url));
    log::info!("remote listening on {url}");

    let app = Router::new()
        .route("/", get(index))
        .route("/api/state", get(state))
        .route("/api/search", get(search))
        .route("/api/queue", post(queue))
        .route("/art/:hash", get(art))
        .with_state(ctx);
    tauri::async_runtime::spawn(async move {
        match tokio::net::TcpListener::from_std(listener) {
            Ok(l) => {
                if let Err(e) = axum::serve(l, app).await {
                    log::error!("remote server stopped: {e}");
                }
            }
            Err(e) => log::error!("remote: {e}"),
        }
    });
}

fn qr_svg(url: &str) -> String {
    use qrcode::render::svg;
    match qrcode::QrCode::new(url.as_bytes()) {
        Ok(code) => code
            .render::<svg::Color>()
            .min_dimensions(240, 240)
            .quiet_zone(true)
            .dark_color(svg::Color("#14153a"))
            .light_color(svg::Color("#ffffff"))
            .build(),
        Err(_) => String::new(),
    }
}

fn bad(msg: impl Into<String>) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "error": msg.into() })),
    )
        .into_response()
}

async fn index() -> impl IntoResponse {
    (
        [(header::CACHE_CONTROL, "no-cache")],
        Html(include_str!("../remote/index.html")),
    )
}

#[derive(Deserialize)]
struct GuestQ {
    guest: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct QueueEntry {
    track: TrackInfo,
    by: Option<String>,
    mine: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RemoteState {
    party: bool,
    guest_limit: u32,
    playing: bool,
    position: f64,
    current: Option<TrackInfo>,
    queue: Vec<QueueEntry>,
}

async fn state(State(c): State<Ctx>, Query(q): Query<GuestQ>) -> Response {
    let ps = c.player.state();
    let owners = c.player.queue_owners();
    let me = q.guest.map(|g| format!("phone-{g}"));
    let db = &c.lib.db;
    let queue = ps
        .queue
        .iter()
        .zip(ps.queued_by.iter())
        .enumerate()
        .take(30)
        .filter_map(|(i, (id, by))| {
            let mine = me.is_some() && owners.get(i).cloned().flatten() == me;
            Some(QueueEntry {
                track: db.track_info(*id)?,
                by: by.clone(),
                mine,
            })
        })
        .collect();
    Json(RemoteState {
        party: c.party.active(),
        guest_limit: c.party.guest_limit(),
        playing: ps.playing,
        position: ps.position,
        current: ps.current.and_then(|id| db.track_info(id)),
        queue,
    })
    .into_response()
}

#[derive(Deserialize)]
struct SearchQ {
    q: Option<String>,
}

async fn search(State(c): State<Ctx>, Query(q): Query<SearchQ>) -> Response {
    let q = q.q.unwrap_or_default();
    let res = if q.trim().is_empty() {
        c.lib.db.suggest(24)
    } else {
        c.lib.db.search(&q, 60)
    };
    match res {
        Ok(list) => Json(list).into_response(),
        Err(e) => bad(format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct QueueReq {
    id: i64,
    guest: String,
    name: Option<String>,
}

async fn queue(State(c): State<Ctx>, Json(r): Json<QueueReq>) -> Response {
    if !c.party.active() {
        return bad("The party has ended. Thanks for coming!");
    }
    let guest = r
        .guest
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .take(40)
        .collect::<String>();
    if guest.is_empty() {
        return bad("Missing guest id.");
    }
    let name = r
        .name
        .map(|n| {
            n.trim()
                .chars()
                .filter(|ch| !ch.is_control())
                .take(24)
                .collect::<String>()
        })
        .filter(|n| !n.is_empty());
    let limit = Some(c.party.guest_limit());
    match c.player.enqueue_guest(
        r.id,
        Guest {
            id: format!("phone-{guest}"),
            name,
            limit,
        },
    ) {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => bad(e),
    }
}

async fn art(State(c): State<Ctx>, Path(hash): Path<String>) -> Response {
    let hash = hash.trim_end_matches(".jpg");
    if hash.is_empty() || !hash.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    match tokio::fs::read(c.lib.art.path_for(hash)).await {
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, "image/jpeg"),
                (header::CACHE_CONTROL, "max-age=31536000, immutable"),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}
