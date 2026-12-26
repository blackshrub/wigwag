//! The operations as REST routes below `/v1`.

use std::sync::{Arc, OnceLock};

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, FromRequest, Multipart, RawPathParams, Request};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodFilter, on};
use axum::{Extension, Json, Router};
use futures_util::StreamExt;
use schemars::generate::SchemaSettings;
use serde_json::{Map, Value, json};
use tower::ServiceExt;
use tower_http::services::ServeFile;

use super::{Caller, Op, Registry, Verb};
use crate::core::{ApiError, Core};

const JSON_LIMIT: usize = 64 * 1024 * 1024;

/// The kind of value each field takes, so `?limit=20` arrives as a number and `?archived=true` as a boolean.
struct Fields(Map<String, Value>);

impl Fields {
    fn of(op: &Op) -> Self {
        let mut generator = SchemaSettings::draft2020_12().with(|s| s.inline_subschemas = true).into_generator();
        let schema = (op.input)(&mut generator).to_value();
        let mut fields = schema.get("properties").and_then(Value::as_object).cloned().unwrap_or_default();
        // An input with several forms has the fields of all of them.
        for form in schema.get("oneOf").and_then(Value::as_array).into_iter().flatten() {
            for (name, field) in form.get("properties").and_then(Value::as_object).into_iter().flatten() {
                fields.entry(name).or_insert_with(|| field.clone());
            }
        }
        Self(fields)
    }

    fn is(&self, name: &str, kind: &str) -> bool {
        match self.0.get(name).and_then(|f| f.get("type")) {
            Some(Value::String(one)) => one == kind,
            Some(Value::Array(many)) => many.iter().any(|k| k == kind),
            _ => false,
        }
    }

    fn read(&self, name: &str, text: &str) -> Value {
        if self.is(name, "integer") || self.is(name, "number") {
            if let Ok(number) = serde_json::from_str::<serde_json::Number>(text) {
                return Value::Number(number);
            }
        } else if self.is(name, "boolean") {
            match text {
                "true" | "1" => return Value::Bool(true),
                "false" | "0" => return Value::Bool(false),
                _ => {}
            }
        } else if text.starts_with(['[', '{']) && !self.is(name, "string") {
            if let Ok(value) = serde_json::from_str(text) {
                return value;
            }
        } else if self.is(name, "array") {
            return text.split(',').filter(|v| !v.is_empty()).map(|v| Value::String(v.trim().into())).collect();
        }
        Value::String(text.into())
    }
}

pub fn failure(e: &ApiError) -> Response {
    let status = StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(json!({ "error": { "code": e.code, "message": e.message } }))).into_response()
}

fn invalid(why: impl std::fmt::Display) -> ApiError {
    ApiError::new(400, "VALIDATION_ERROR", format!("The request is not valid: {why}"))
}

/// JSON, or a form whose files go to disk while they arrive.
async fn body(fields: &Fields, core: &Core, request: Request) -> Result<Map<String, Value>, ApiError> {
    let kind = request.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default();
    if kind.starts_with("multipart/form-data") {
        let mut input = Map::new();
        let mut form = Multipart::from_request(request, &()).await.map_err(|e| invalid(e.body_text()))?;
        while let Some(field) = form.next_field().await.map_err(|e| invalid(e.body_text()))? {
            let name = field.name().unwrap_or("file").to_owned();
            let value = if let Some(file) = field.file_name().map(str::to_owned) {
                let id = core.media.receive(field.map(|piece| piece.map_err(|e| invalid(e.body_text())))).await?;
                let file = json!({ "id": id, "name": file });
                if fields.is(&name, "array") {
                    // Several files under one name are the items of an album.
                    if let Value::Array(items) = input.entry(name).or_insert_with(|| json!([])) {
                        items.push(json!({ "file": file }));
                    }
                    continue;
                }
                file
            } else {
                fields.read(&name, &field.text().await.map_err(|e| invalid(e.body_text()))?)
            };
            input.insert(name, value);
        }
        return Ok(input);
    }
    let too_large = |_| {
        ApiError::new(413, "BODY_TOO_LARGE", "The body is larger than 64 MB. Send the file as multipart/form-data.")
    };
    let bytes = axum::body::to_bytes(request.into_body(), JSON_LIMIT).await.map_err(too_large)?;
    if bytes.is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_slice(&bytes).map_err(|e| invalid(super::json_fault(&e)))? {
        Value::Object(object) => Ok(object),
        Value::Null => Ok(Map::new()),
        _ => Err(invalid("the body must be a JSON object")),
    }
}

/// Path, query and body are one set of fields. The path wins, because it chose the operation.
async fn gather(
    fields: &Fields,
    core: &Core,
    path: &RawPathParams,
    request: Request,
) -> Result<Map<String, Value>, ApiError> {
    let query = request.uri().query().unwrap_or_default();
    let query: Vec<(String, String)> = serde_urlencoded::from_str(query).map_err(invalid)?;
    let mut input = body(fields, core, request).await?;
    for (name, text) in query {
        let value = fields.read(&name, &text);
        input.insert(name, value);
    }
    for (name, text) in path {
        input.insert(name.into(), fields.read(name, text));
    }
    Ok(input)
}

/// The bytes of a stored file, whole or the part that was asked for.
pub(crate) async fn file(core: &Core, about: &Value, asked: &HeaderMap) -> Response {
    let text = |name: &str| about.get(name).and_then(Value::as_str);
    let path = match core.media.here(text("id").unwrap_or_default()).await {
        Ok(Some(path)) => path,
        Ok(None) => return failure(&ApiError::new(404, "MEDIA_NOT_FOUND", "There is no such file.")),
        Err(e) => return failure(&e),
    };
    let mime = text("mime").unwrap_or("application/octet-stream");
    let mut request = Request::new(Body::empty());
    for name in [header::RANGE, header::IF_RANGE, header::IF_MODIFIED_SINCE, header::IF_UNMODIFIED_SINCE] {
        if let Some(value) = asked.get(&name) {
            request.headers_mut().insert(name, value.clone());
        }
    }
    let Ok(answer) = ServeFile::new(path).oneshot(request).await;
    let mut answer = answer.map(Body::new);
    // Strangers choose these files, and a browser must never run one of them as a page of the gateway.
    let kind = mime.split(';').next().unwrap_or_default();
    let shown = ["image/", "video/", "audio/"].iter().any(|k| kind.starts_with(k)) && !kind.contains("svg");
    let mut place = if shown { "inline" } else { "attachment" }.to_owned();
    if let Some(name) = text("name") {
        let safe = |b: u8| b.is_ascii_alphanumeric() || b"-._".contains(&b);
        let name: String =
            name.bytes().map(|b| if safe(b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect();
        place = format!("{place}; filename*=UTF-8''{name}");
    }
    let headers = answer.headers_mut();
    let plain = HeaderValue::from_static("application/octet-stream");
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_str(mime).unwrap_or(plain));
    if let Ok(place) = HeaderValue::from_str(&place) {
        headers.insert(header::CONTENT_DISPOSITION, place);
    }
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox; default-src 'none'"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=86400"));
    answer
}

fn filter(verb: Verb) -> MethodFilter {
    match verb {
        Verb::Get => MethodFilter::GET,
        Verb::Post => MethodFilter::POST,
        Verb::Put => MethodFilter::PUT,
        Verb::Patch => MethodFilter::PATCH,
        Verb::Delete => MethodFilter::DELETE,
    }
}

/// Expects a `Caller` in the request, put there by the access check.
pub fn router(registry: Arc<Registry>, core: Arc<Core>) -> Router {
    let mut router = Router::new();
    for (index, op) in registry.ops().iter().enumerate() {
        let (registry, core, fields) = (registry.clone(), core.clone(), Arc::new(OnceLock::new()));
        let answer = move |Extension(caller): Extension<Caller>, path: RawPathParams, request: Request| {
            let (registry, core, fields) = (registry.clone(), core.clone(), fields.clone());
            async move {
                let op = &registry.ops()[index];
                let key =
                    request.headers().get("idempotency-key").and_then(|v| v.to_str().ok()).filter(|k| !k.is_empty());
                let key = key.map(str::to_owned);
                let asked = if op.is_file { request.headers().clone() } else { HeaderMap::new() };
                let kept = core.clone();
                let result = match gather(fields.get_or_init(|| Fields::of(op)), &core, &path, request).await {
                    Ok(input) => registry.call(op, core, caller, key, input).await,
                    Err(e) => Err(e),
                };
                match result {
                    Ok(about) if op.is_file => file(&kept, &about, &asked).await,
                    Ok(value) => {
                        (StatusCode::from_u16(op.status).unwrap_or(StatusCode::OK), Json(value)).into_response()
                    }
                    Err(e) => failure(&e),
                }
            }
        };
        router = router.route(op.path, on(filter(op.verb), answer));
    }
    // Files have their own limit in the media store.
    router.layer(DefaultBodyLimit::disable())
}
