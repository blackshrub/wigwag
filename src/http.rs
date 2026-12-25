//! The HTTP API: GOWA's routes for existing clients, and `/v1` for new ones.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocketUpgrade};
use axum::extract::{Extension, FromRequest, Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::content::{Content, Extras};
use crate::core::{ApiError, Core, Device, Login, NewDevice, NewMessage};
use crate::events::Filter;
use crate::ops::{Caller, Scope};
use crate::webhook::Wish;

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let body = json!({ "status": self.status, "code": self.code, "message": self.message, "results": null });
        (status, Json(body)).into_response()
    }
}

type Answer = Result<Json<Value>, ApiError>;
type App = State<Arc<Core>>;

fn done(message: &str, results: Value) -> Answer {
    Ok(Json(json!({ "status": 200, "code": "SUCCESS", "message": message, "results": results })))
}

/// JSON or a form, like GOWA, with one readable error for both.
struct Body<T>(T);

impl<T: serde::de::DeserializeOwned, S: Send + Sync> FromRequest<S> for Body<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, ApiError> {
        let kind = request.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default();
        let form = kind.starts_with("application/x-www-form-urlencoded");
        let bytes = axum::body::Bytes::from_request(request, state)
            .await
            .map_err(|e| ApiError::new(413, "BODY_TOO_LARGE", e.body_text()))?;
        let bytes = if bytes.is_empty() && !form { "{}".as_bytes().into() } else { bytes };
        let parsed = if form {
            serde_urlencoded::from_bytes(&bytes).map_err(|e| e.to_string())
        } else {
            serde_json::from_slice(&bytes).map_err(|e| e.to_string())
        };
        parsed
            .map(Body)
            .map_err(|e| ApiError::new(400, "VALIDATION_ERROR", format!("The request body is not valid: {e}")))
    }
}

pub fn router(core: Arc<Core>) -> Router {
    let registry = Arc::new(crate::ops::all());
    let description = Json(crate::ops::openapi::document(&registry));
    let guarded = core.clone();
    let private = Router::new()
        .route("/devices", get(list_devices).post(add_device))
        .route("/devices/{id}", get(get_device).delete(remove_device))
        .route("/devices/{id}/login", get(login))
        .route("/devices/{id}/login/code", post(login_code))
        .route("/devices/{id}/logout", post(logout))
        .route("/devices/{id}/status", get(status))
        .route("/send/message", post(send_message))
        .route("/v1/events", get(events))
        .with_state(core.clone())
        .nest("/v1", crate::ops::rest::router(registry.clone(), core.clone()))
        .merge(crate::mcp::router(registry, core.clone()))
        .route_layer(middleware::from_fn(move |mut request: Request, next: Next| {
            let core = guarded.clone();
            async move {
                if let Some(caller) = core.access.caller(request.headers()) {
                    // The routes below know nothing about permissions yet, so they stay with the owner.
                    let path = request.uri().path();
                    let knows = path == "/mcp" || path.starts_with("/v1/");
                    if !knows && let Err(e) = caller.may(Scope::Admin) {
                        return e.into_response();
                    }
                    request.extensions_mut().insert(caller);
                    return next.run(request).await;
                }
                let error = ApiError::new(401, "UNAUTHORIZED", "Send your API key as \"Authorization: Bearer <key>\".");
                ([(header::WWW_AUTHENTICATE, "Basic realm=\"Kabar\"")], error).into_response()
            }
        }));
    Router::new()
        .route("/health", get(async || "OK"))
        .route("/statics/qrcode/{file}", get(qr_picture))
        .with_state(core)
        .route("/v1/openapi.json", get(async move || description.clone()))
        .merge(private)
}

fn as_gowa(d: &Device) -> Value {
    json!({
        "id": d.id,
        "phone_number": d.jid.as_deref().and_then(|j| j.split('@').next()).unwrap_or_default(),
        "display_name": d.name.as_deref().unwrap_or_default(),
        "state": d.state,
        "jid": d.jid.as_deref().unwrap_or_default(),
        "created_at": crate::webhook::rfc3339(d.created_at),
        "restricted_until": d.restricted_until.map(crate::webhook::rfc3339),
        "restricted_reason": d.restricted_reason,
        "waiting": d.waiting,
    })
}

async fn list_devices(State(core): App) -> Answer {
    let all: Vec<Value> = core.devices().await?.iter().map(as_gowa).collect();
    let total = all.len();
    done("List devices", json!({ "data": all, "pagination": { "limit": total, "offset": 0, "total": total } }))
}

#[derive(Deserialize)]
struct AddDevice {
    device_id: Option<String>,
    webhook_url: Option<String>,
    webhook_secret: Option<String>,
    webhook_events: Option<String>,
}

async fn add_device(State(core): App, Body(b): Body<AddDevice>) -> Answer {
    let events = b.webhook_events.unwrap_or_default();
    let webhook = b.webhook_url.filter(|u| !u.is_empty()).map(|url| Wish {
        url,
        secret: b.webhook_secret.filter(|s| !s.is_empty()),
        events: events.split(',').map(|e| e.trim().to_owned()).filter(|e| !e.is_empty()).collect(),
        ..Wish::default()
    });
    let new = NewDevice { id: b.device_id, webhook };
    done("Device added", as_gowa(&core.add_device(new).await?))
}

async fn get_device(State(core): App, Path(id): Path<String>) -> Answer {
    done("Device info", as_gowa(&core.device(&id).await?))
}

async fn remove_device(State(core): App, Path(id): Path<String>) -> Answer {
    core.remove_device(&id).await?;
    done("Device removed", Value::Null)
}

async fn login(State(core): App, Path(id): Path<String>, headers: HeaderMap) -> Answer {
    let Login::Scan(qr) = core.login(&id).await? else {
        return Err(ApiError::new(409, "ALREADY_LOGGED_IN", "This device is already linked."));
    };
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let scheme = header("x-forwarded-proto").unwrap_or("http");
    let host = header("x-forwarded-host").or(header("host")).unwrap_or("localhost");
    let left = (qr.expires_at - crate::core::now()).max(1);
    let link = format!("{scheme}://{host}/statics/qrcode/{}.png", qr.token);
    done("Login success", json!({ "device_id": id, "qr_link": link, "qr_code": qr.code, "qr_duration": left }))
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

#[derive(Deserialize)]
struct Phone {
    phone: String,
}

async fn login_code(State(core): App, Path(id): Path<String>, Query(q): Query<Phone>) -> Answer {
    let code = core.pair_code(&id, &q.phone).await?;
    done("Login code generated", json!({ "device_id": id, "pair_code": code }))
}

async fn logout(State(core): App, Path(id): Path<String>) -> Answer {
    core.logout(&id).await?;
    done("Device logged out", Value::Null)
}

async fn status(State(core): App, Path(id): Path<String>) -> Answer {
    let d = core.device(&id).await?;
    let online = d.state == "logged_in";
    let results = json!({
        "device_id": d.id, "is_connected": online, "is_logged_in": d.jid.is_some(), "jid": d.jid.unwrap_or_default(),
    });
    done("Device status", results)
}

#[derive(Deserialize)]
struct Selector {
    device_id: Option<String>,
}

fn device_of(core: &Core, headers: &HeaderMap, query: Option<String>) -> Result<String, ApiError> {
    let named = headers.get("x-device-id").and_then(|v| v.to_str().ok()).map(str::to_owned).or(query);
    core.pick_device(named.as_deref())
}

fn key_of(headers: &HeaderMap) -> Option<String> {
    headers.get("idempotency-key").and_then(|v| v.to_str().ok()).filter(|k| !k.is_empty()).map(str::to_owned)
}

#[derive(Deserialize)]
struct SendMessage {
    #[serde(default)]
    phone: String,
    #[serde(default)]
    message: String,
    reply_message_id: Option<String>,
}

/// GOWA answers after WhatsApp did, so this waits too. A linked number that is offline gets GOWA's 409, and nothing is
/// queued, because GOWA clients send again when they see it.
async fn send_message(
    State(core): App,
    Query(q): Query<Selector>,
    headers: HeaderMap,
    Body(b): Body<SendMessage>,
) -> Answer {
    let device = device_of(&core, &headers, q.device_id)?;
    if !core.is_online(&device) {
        return Err(ApiError::new(409, "DEVICE_NOT_READY", "WhatsApp is disconnected, please reconnect"));
    }
    let sent = core
        .send(NewMessage {
            device: device.clone(),
            chat: b.phone,
            content: Content::Text { text: b.message, link_preview: false },
            extras: Extras::default(),
            reply_to: b.reply_message_id.filter(|r| !r.is_empty()),
            idempotency_key: key_of(&headers),
            send_at: None,
            metadata: None,
        })
        .await?;
    let m = core.settle(&device, &sent.id, Duration::from_secs(20)).await?;
    if m.state == "failed" {
        let limited = m.error_code.as_deref() == Some("WA_REACHOUT_TIMELOCK");
        let (status, code) = if limited { (429, "WA_REACHOUT_TIMELOCK") } else { (500, "SEND_FAILED") };
        return Err(ApiError::new(status, code, m.error.unwrap_or_default()));
    }
    let text = match m.state {
        "queued" => format!("Message to {} is queued. WhatsApp has not received it yet", m.chat),
        "sending" => format!("Message to {} was handed to WhatsApp, which has not confirmed it yet", m.chat),
        _ => format!("Message sent to {}", m.chat),
    };
    done("Success", json!({ "message_id": m.id, "status": text, "state": m.state }))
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
        let sse = Sse::new(stream).keep_alive(KeepAlive::default());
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
