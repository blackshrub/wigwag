//! The operations as REST routes below `/v1`.

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, FromRequest, Multipart, RawPathParams, Request};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodFilter, on};
use axum::{Extension, Json, Router};
use futures_util::StreamExt;
use schemars::generate::SchemaSettings;
use serde_json::{Map, Value, json};

use super::{Caller, Op, Registry, Verb};
use crate::core::{ApiError, Core};

const JSON_LIMIT: usize = 64 * 1024 * 1024;

/// The kind of value each field takes, so `?limit=20` arrives as a number and `?archived=true` as a boolean.
struct Fields(Map<String, Value>);

impl Fields {
    fn of(op: &Op) -> Self {
        let mut generator = SchemaSettings::draft2020_12().with(|s| s.inline_subschemas = true).into_generator();
        let schema = (op.input)(&mut generator).to_value();
        Self(schema.get("properties").and_then(Value::as_object).cloned().unwrap_or_default())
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
                json!({ "id": id, "name": file })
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
    match serde_json::from_slice(&bytes).map_err(invalid)? {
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
        let (registry, core, fields) = (registry.clone(), core.clone(), Arc::new(Fields::of(op)));
        let answer = move |Extension(caller): Extension<Caller>, path: RawPathParams, request: Request| {
            let (registry, core, fields) = (registry.clone(), core.clone(), fields.clone());
            async move {
                let op = &registry.ops()[index];
                let key =
                    request.headers().get("idempotency-key").and_then(|v| v.to_str().ok()).filter(|k| !k.is_empty());
                let key = key.map(str::to_owned);
                let result = match gather(&fields, &core, &path, request).await {
                    Ok(input) => registry.call(op, core, caller, key, input).await,
                    Err(e) => Err(e),
                };
                match result {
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
