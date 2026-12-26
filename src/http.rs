//! The HTTP API: GOWA's routes for existing clients, and `/v1` for new ones.

use std::io::Write;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocketUpgrade};
use axum::extract::{Extension, Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;

use crate::core::{ApiError, Core};
use crate::events::Filter;
use crate::guard;
use crate::ops::{Caller, Scope};
use crate::talk::Kind;

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let body = json!({ "status": self.status, "code": self.code, "message": self.message, "results": null });
        (status, Json(body)).into_response()
    }
}

type App = State<Arc<Core>>;

pub fn router(core: Arc<Core>) -> Router {
    let base = core.settings.base_path.clone();
    let all = routes(core).layer(middleware::from_fn(careful));
    // A proxy or a container asks for the state without knowing the path.
    if base.is_empty() { all } else { Router::new().route("/health", get(async || "OK")).nest(&base, all) }
}

/// A fault in one request is an answer to that request.
async fn careful(request: Request, next: Next) -> Response {
    let own = request.uri().path().contains("/v1/");
    let done = guard::task(next.run(request)).await;
    done.unwrap_or_else(|broken| {
        let error = ApiError::new(500, "FAULT", broken.to_string());
        if own { crate::ops::rest::failure(&error) } else { error.into_response() }
    })
}

fn routes(core: Arc<Core>) -> Router {
    let registry = Arc::new(crate::ops::all());
    let (described, base) = (registry.clone(), core.settings.base_path.clone());
    // Half a megabyte that is a tenth of that when packed. Made at the first request, because most starts are never asked for it.
    let description = Arc::new(LazyLock::new(move || {
        let text = crate::ops::openapi::document(&described, &base).to_string();
        let mut packed = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        packed
            .write_all(text.as_bytes())
            .and_then(|()| packed.finish())
            .map(|packed| (Bytes::from(text), Bytes::from(packed)))
    }));
    let (guarded, site) = (core.clone(), core.settings.base_path.clone());
    let private = Router::new()
        .route("/v1/events", get(events))
        .route("/v1/session", get(crate::session::look).delete(crate::session::leave))
        .route("/statics/media/{device}/{file}", get(message_file))
        .route("/call/audio", get(gowa_sound))
        .route("/call/video", get(gowa_pictures))
        .with_state(core.clone())
        .nest("/v1", crate::ops::rest::router(registry.clone(), core.clone()))
        .merge(crate::mcp::router(registry.clone(), core.clone()))
        .merge(crate::gowa::router(registry, core.clone()))
        .route_layer(middleware::from_fn(move |mut request: Request, next: Next| {
            let core = guarded.clone();
            async move {
                let known = core.access.caller(request.headers()).or_else(|| core.access.visitor(&request));
                if let Some(caller) = known {
                    request.extensions_mut().insert(caller);
                    return next.run(request).await;
                }
                // A browser would open its own login window, over the one of the dashboard.
                if request.uri().path().starts_with("/v1/") {
                    // Tells the dashboard that it can offer a number to somebody without a key.
                    let open = (core.settings.guests > 0).then_some([("x-wigwag-playground", "1")]);
                    return (open, locked()).into_response();
                }
                ([(header::WWW_AUTHENTICATE, "Basic realm=\"Wigwag\"")], locked()).into_response()
            }
        }));
    Router::new()
        .route("/health", get(async || "OK"))
        .route("/statics/qrcode/{file}", get(qr_picture))
        .route("/v1/guests", post(welcome))
        .route("/chatwoot/webhook", post(crate::chatwoot::knock))
        .route("/chatwoot/webhook/{device}", post(crate::chatwoot::knock))
        .route("/v1/session", post(crate::session::enter))
        .route("/link/now", post(crate::link_page::look))
        .route("/link/begin", post(crate::link_page::begin))
        .route("/v1/devices/{device}/calls/{call}/audio", get(call_sound))
        .route("/v1/devices/{device}/calls/{call}/video", get(call_pictures))
        .with_state(core)
        .route(
            "/v1/openapi.json",
            get(async move |asked: HeaderMap| -> Result<Response, ApiError> {
                let (text, packed) = description.as_ref().as_ref().map_err(|e| anyhow::anyhow!("{e}"))?;
                let kind = [(header::CONTENT_TYPE, "application/json"), (header::VARY, "accept-encoding")];
                if !crate::web::takes(&asked, "gzip") {
                    return Ok((kind, text.clone()).into_response());
                }
                Ok((kind, [(header::CONTENT_ENCODING, "gzip")], packed.clone()).into_response())
            }),
        )
        .merge(crate::web::router(&site))
        .merge(private)
}

/// No key is asked for here, because this is where a visitor gets one.
async fn welcome(State(core): App) -> Result<Response, ApiError> {
    Ok((StatusCode::CREATED, Json(core.welcome().await?)).into_response())
}

async fn qr_picture(State(core): App, Path(file): Path<String>) -> Result<Response, ApiError> {
    let gone = || ApiError::new(404, "QR_EXPIRED", "This code has expired. Ask for a new one.");
    let qr = core.qr_by_token(file.trim_end_matches(".png")).ok_or_else(gone)?;
    let code = qrcode::QrCode::new(&qr.code).map_err(anyhow::Error::from)?;
    let picture = code.render::<image::Luma<u8>>().min_dimensions(512, 512).build();
    let mut png = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut png, image::ImageFormat::Png).map_err(anyhow::Error::from)?;
    Ok(([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "no-store")], png.into_inner()).into_response())
}

/// The address a webhook gives for the file of a message. The file comes from WhatsApp the first time.
async fn message_file(
    State(core): App,
    Extension(caller): Extension<Caller>,
    Path((device, file)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    caller.may(Scope::Read)?;
    caller.may_use(&device)?;
    let id = file.rsplit_once('.').map_or(file.as_str(), |(id, _)| id);
    let media = core.message_file(&device, id).await?;
    let about = serde_json::to_value(media).map_err(anyhow::Error::from)?;
    Ok(crate::ops::rest::file(&core, &about, &headers).await)
}

#[derive(Deserialize)]
struct Carry {
    /// How much sound may wait for its turn, 300 when left out. A program that speaks faster than real time needs more.
    buffer_ms: Option<usize>,
}

fn locked() -> ApiError {
    ApiError::new(401, "UNAUTHORIZED", "Send your API key as \"Authorization: Bearer <key>\".")
}

/// The largest message is one picture. Sound comes in pieces far smaller.
const LARGEST_FRAME: usize = 200 * 1024;

/// An API key opens the socket at once. A browser cannot send one, and its first message is the token of the call.
fn call_socket(
    core: &Core,
    (device, call): &(String, String),
    headers: &HeaderMap,
    socket: WebSocketUpgrade,
    kind: Kind,
    buffer_ms: Option<usize>,
) -> Result<Response, ApiError> {
    let caller = core.access.caller(headers);
    if let Some(caller) = &caller {
        caller.may(Scope::Send)?;
        caller.is_free()?;
        caller.may_use(device)?;
    }
    let trusted = caller.is_some();
    // Without a key nobody learns which devices and calls exist.
    let live = core.talk(device, call).map_err(|e| if trusted { e } else { locked() })?;
    Ok(socket.max_message_size(LARGEST_FRAME).on_upgrade(move |s| live.attach(kind, s, trusted, buffer_ms)))
}

async fn call_sound(
    State(core): App,
    Path(call): Path<(String, String)>,
    Query(q): Query<Carry>,
    headers: HeaderMap,
    socket: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    call_socket(&core, &call, &headers, socket, Kind::Sound, q.buffer_ms)
}

async fn call_pictures(
    State(core): App,
    Path(call): Path<(String, String)>,
    headers: HeaderMap,
    socket: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    call_socket(&core, &call, &headers, socket, Kind::Pictures, None)
}

#[derive(Deserialize)]
struct GowaCall {
    #[serde(default)]
    device_id: String,
    call_id: String,
}

/// GOWA asks for the token of the call next to the login.
async fn gowa_sound(
    State(core): App,
    Extension(caller): Extension<Caller>,
    Query(q): Query<GowaCall>,
    socket: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let live = crate::gowa::calls::socket(&core, &caller, &q.device_id, &q.call_id)?;
    Ok(socket.max_message_size(LARGEST_FRAME).on_upgrade(move |s| live.attach(Kind::Sound, s, false, None)))
}

async fn gowa_pictures(
    State(core): App,
    Extension(caller): Extension<Caller>,
    Query(q): Query<GowaCall>,
    socket: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let live = crate::gowa::calls::socket(&core, &caller, &q.device_id, &q.call_id)?;
    Ok(socket.max_message_size(LARGEST_FRAME).on_upgrade(move |s| live.attach(Kind::Pictures, s, false, None)))
}

#[derive(Deserialize)]
struct Follow {
    /// The number of the last event the client has.
    after: Option<i64>,
    device: Option<String>,
    /// Comma separated, `message.*` for a group.
    events: Option<String>,
}

/// Everything that happens, live. A WebSocket when the client asks for one, otherwise server-sent events. Both start
/// after the last event the client names, so a lost connection loses nothing.
async fn events(
    State(core): App,
    Extension(caller): Extension<Caller>,
    Query(q): Query<Follow>,
    headers: HeaderMap,
    socket: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    caller.may(Scope::Read)?;
    if let Some(device) = &q.device {
        caller.may_use(device)?;
        core.line(device)?;
    }
    let last = headers.get("last-event-id").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok());
    let names = q.events.as_deref().unwrap_or_default().split(',').map(str::trim).filter(|e| !e.is_empty());
    let filter = Filter { events: names.map(str::to_owned).collect(), device: q.device };
    let stream = core.events(caller, filter, last.or(q.after));
    let Ok(socket) = socket else {
        let stream = stream.map(|e| {
            let event = Event::default().event(&e.event);
            let event = if let Some(id) = e.id { event.id(id.to_string()) } else { event };
            event.json_data(&e).map_err(std::io::Error::other)
        });
        // Said at once, because many proxies hold back the answer until its first bytes.
        let hello = futures_util::stream::once(async { Ok(Event::default().comment("ready")) });
        let sse = Sse::new(hello.chain(stream)).keep_alive(KeepAlive::default());
        // Proxies such as nginx would otherwise collect events before passing them on.
        return Ok(([("x-accel-buffering", "no")], sse).into_response());
    };
    Ok(socket.on_upgrade(async move |socket| {
        let (mut to, mut from) = socket.split();
        let mut stream = std::pin::pin!(stream);
        let mut beat = tokio::time::interval(Duration::from_secs(25));
        loop {
            let message = tokio::select! {
                Some(event) = stream.next() => match serde_json::to_string(&event) {
                    Ok(text) => Message::text(text),
                    Err(_) => continue,
                },
                _ = beat.tick() => Message::Ping(Vec::new().into()),
                // Read only to notice that the client is gone.
                read = from.next() => match read {
                    Some(Ok(_)) => continue,
                    _ => return,
                },
            };
            if to.send(message).await.is_err() {
                return;
            }
        }
    }))
}
