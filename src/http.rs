//! The HTTP API: GOWA's routes for existing clients, and `/v1` for new ones.

use std::collections::HashSet;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{FromRequest, Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast::error::RecvError;

use crate::core::{ApiError, Core, Device, Login, NewDevice, NewMessage};

/// Hashes of everything that opens the API. Looking up a hash does not leak the secret through timing.
pub struct Access(HashSet<[u8; 32]>);

impl Access {
    pub fn new(keys: impl IntoIterator<Item = String>) -> Self {
        Self(keys.into_iter().map(|k| Sha256::digest(k).into()).collect())
    }

    fn opens(&self, secret: &str) -> bool {
        self.0.contains(&<[u8; 32]>::from(Sha256::digest(secret)))
    }

    /// Takes `Bearer key`, or Basic with `user:password` as configured, or any user with an API key as password.
    fn allows(&self, headers: &HeaderMap) -> bool {
        let Some(value) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) else { return false };
        if let Some(key) = value.strip_prefix("Bearer ") {
            return self.opens(key.trim());
        }
        let decoded = value.strip_prefix("Basic ").and_then(|v| base64::prelude::BASE64_STANDARD.decode(v.trim()).ok());
        let Some(pair) = decoded.and_then(|v| String::from_utf8(v).ok()) else { return false };
        self.opens(&pair) || pair.split_once(':').is_some_and(|(_, password)| self.opens(password))
    }
}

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

pub fn router(core: Arc<Core>, access: Access) -> Router {
    let access = Arc::new(access);
    let private = Router::new()
        .route("/devices", get(list_devices).post(add_device))
        .route("/devices/{id}", get(get_device).delete(remove_device))
        .route("/devices/{id}/login", get(login))
        .route("/devices/{id}/login/code", post(login_code))
        .route("/devices/{id}/logout", post(logout))
        .route("/devices/{id}/status", get(status))
        .route("/send/message", post(send_message))
        .route("/v1/messages", get(list_messages).post(create_message))
        .route("/v1/messages/{id}", get(get_message))
        .route("/v1/events", get(events))
        .route_layer(middleware::from_fn(move |request: Request, next: Next| {
            let access = access.clone();
            async move {
                if access.allows(request.headers()) {
                    return next.run(request).await;
                }
                let error = ApiError::new(401, "UNAUTHORIZED", "Send your API key as \"Authorization: Bearer <key>\".");
                ([(header::WWW_AUTHENTICATE, "Basic realm=\"Kabar\"")], error).into_response()
            }
        }));
    Router::new()
        .merge(private)
        .route("/health", get(async || "OK"))
        .route("/statics/qrcode/{file}", get(qr_picture))
        .with_state(core)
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
    let new = NewDevice {
        id: b.device_id,
        webhook_url: b.webhook_url,
        webhook_secret: b.webhook_secret,
        webhook_events: b.webhook_events,
    };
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
            text: b.message,
            reply_to: b.reply_message_id.filter(|r| !r.is_empty()),
            idempotency_key: key_of(&headers),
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
struct CreateMessage {
    device: Option<String>,
    to: String,
    text: String,
    reply_to: Option<String>,
}

/// Answers as soon as the message is on disk. Follow it with `GET /v1/messages/{id}`, the event stream or a webhook.
async fn create_message(
    State(core): App,
    headers: HeaderMap,
    Body(b): Body<CreateMessage>,
) -> Result<Response, ApiError> {
    let device = device_of(&core, &headers, b.device)?;
    let new = NewMessage { device, chat: b.to, text: b.text, reply_to: b.reply_to, idempotency_key: key_of(&headers) };
    Ok((StatusCode::ACCEPTED, Json(core.send(new).await?)).into_response())
}

async fn get_message(
    State(core): App,
    Path(id): Path<String>,
    Query(q): Query<Selector>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let device = device_of(&core, &headers, q.device_id)?;
    Ok(Json(core.message(&device, &id).await?).into_response())
}

#[derive(Deserialize)]
struct Page {
    device_id: Option<String>,
    chat: Option<String>,
    before: Option<i64>,
    limit: Option<i64>,
}

async fn list_messages(State(core): App, Query(q): Query<Page>, headers: HeaderMap) -> Answer {
    let device = device_of(&core, &headers, q.device_id)?;
    let (data, next) = core.messages(&device, q.chat, q.before, q.limit.unwrap_or(50)).await?;
    Ok(Json(json!({ "data": data, "next_before": next })))
}

/// Everything that happens, live. After a gap the stream sends `resync`: read the current state again.
async fn events(State(core): App) -> impl IntoResponse {
    let stream = futures_util::stream::unfold(core.subscribe(), |mut notices| async {
        let event = match notices.recv().await {
            Ok(n) => Event::default().event(n.event).json_data(&*n).unwrap_or_default(),
            Err(RecvError::Lagged(_)) => Event::default().event("resync").data("{}"),
            Err(RecvError::Closed) => return None,
        };
        Some((Ok::<_, Infallible>(event), notices))
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}
