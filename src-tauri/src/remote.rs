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
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::Mutex;

#[derive(Clone)]
pub struct Ctx {
    pub player: Arc<Player>,
    pub lib: Arc<Library>,
    pub party: Arc<Party>,
}

static PORT: Mutex<Option<u16>> = Mutex::new(None);
const PORTS: std::ops::Range<u16> = 47800..47810;

/// Start the server once (idempotent). Publishes the URL and QR code to the party.
pub fn ensure_started(ctx: Ctx) {
    let mut port_guard = PORT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(port) = *port_guard {
        publish(&ctx.party, port);
        return;
    }
    let Some(listener) = PORTS
        .clone()
        .find_map(|p| std::net::TcpListener::bind(("0.0.0.0", p)).ok())
    else {
        log::error!("remote: no free port in {PORTS:?}");
        return;
    };
    let port = listener
        .local_addr()
        .map(|a| a.port())
        .unwrap_or(PORTS.start);
    let _ = listener.set_nonblocking(true);
    *port_guard = Some(port);
    drop(port_guard);
    publish(&ctx.party, port);
    let app = Router::new()
        .route("/:session/", get(index))
        .route("/:session/api/state", get(state))
        .route("/:session/api/search", get(search))
        .route("/:session/api/queue", post(queue))
        .route("/:session/art/:hash", get(art))
        .route_layer(axum::middleware::from_fn_with_state(
            ctx.party.clone(),
            check_session,
        ))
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
        *PORT.lock().unwrap_or_else(|e| e.into_inner()) = None;
    });
}

fn publish(party: &Party, port: u16) {
    let mut nonce = [0u8; 16];
    if getrandom::getrandom(&mut nonce).is_err() {
        log::error!("cannot create a guest session");
        return;
    }
    let session = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(nonce);
    let ip = local_ip_address::local_ip()
        .map(|i| i.to_string())
        .unwrap_or_else(|_| "localhost".into());
    let url = format!("http://{ip}:{port}/{session}/");
    party.set_remote(session, url.clone(), qr_svg(&url));
    log::info!("remote listening on port {port}");
}

async fn check_session(
    State(party): State<Arc<Party>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let token = req.uri().path().split('/').nth(1).unwrap_or_default();
    if !party.accepts(token) {
        return StatusCode::GONE.into_response();
    }
    let mut response = next.run(req).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        axum::http::HeaderValue::from_static("no-referrer"),
    );
    response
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
    mine: usize,
    playing: bool,
    position: f64,
    current: Option<TrackInfo>,
    queue: Vec<QueueEntry>,
}

async fn state(State(c): State<Ctx>, Query(q): Query<GuestQ>) -> Response {
    let (ps, owners) = c.player.remote_state();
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
        mine: owners.iter().filter(|o| me.is_some() && **o == me).count(),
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

async fn queue(
    State(c): State<Ctx>,
    Path(session): Path<String>,
    Json(r): Json<QueueReq>,
) -> Response {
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
    match c.party.with_guest_session(&session, |limit| {
        c.player.enqueue_guest(
            r.id,
            Guest {
                id: format!("phone-{guest}"),
                name,
                limit: Some(limit),
            },
        )
    }) {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => bad(e),
    }
}

async fn art(State(c): State<Ctx>, Path((_, hash)): Path<(String, String)>) -> Response {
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
