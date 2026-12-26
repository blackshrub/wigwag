//! The OpenAPI 3.1 description of every operation.

use schemars::generate::SchemaSettings;
use serde_json::{Map, Value, json};

use super::{Registry, Verb};

fn path_fields(path: &str) -> Vec<&str> {
    path.split('{').skip(1).filter_map(|part| part.split('}').next()).collect()
}

pub fn document(registry: &Registry, base: &str) -> Value {
    let mut generator =
        SchemaSettings::draft2020_12().with(|s| s.definitions_path = "/components/schemas".into()).into_generator();
    let mut paths: Map<String, Value> = Map::new();
    let mut areas: Vec<&str> = Vec::new();
    for op in registry.ops() {
        if !areas.contains(&op.area()) {
            areas.push(op.area());
        }
        let mut whole = SchemaSettings::draft2020_12().with(|s| s.inline_subschemas = true).into_generator();
        let input = (op.input)(&mut whole).to_value();
        let required: Vec<&str> =
            input.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
        let empty = Map::new();
        let fields = input.get("properties").and_then(Value::as_object).unwrap_or(&empty);
        let in_path = path_fields(op.path);

        let mut parameters: Vec<Value> = in_path
            .iter()
            .map(|name| {
                let device = json!({
                    "type": "string",
                    "description": "The id of a device, or `default` for the only one there is.",
                });
                let schema = if *name == "device" { &device } else { fields.get(*name).unwrap_or(&Value::Null) };
                let schema = if schema.is_null() { json!({ "type": "string" }) } else { schema.clone() };
                json!({ "name": name, "in": "path", "required": true, "schema": schema })
            })
            .collect();
        let mut operation = json!({
            "operationId": op.name.replace('.', "_"),
            "summary": op.summary,
            "tags": [op.area()],
            "x-permission": op.scope.name(),
        });
        let rest = || fields.iter().filter(|(name, _)| !in_path.contains(&name.as_str()));
        if matches!(op.verb, Verb::Get | Verb::Delete) {
            for (name, schema) in rest() {
                let needed = required.contains(&name.as_str());
                parameters.push(json!({ "name": name, "in": "query", "required": needed, "schema": schema }));
            }
        } else if rest().next().is_some() || input.get("oneOf").is_some() {
            let body = if in_path.iter().all(|p| !fields.contains_key(*p)) {
                (op.input)(&mut generator).to_value()
            } else {
                let kept: Map<String, Value> = rest().map(|(k, v)| (k.clone(), v.clone())).collect();
                let needed: Vec<&&str> = required.iter().filter(|r| !in_path.contains(r)).collect();
                json!({ "type": "object", "properties": kept, "required": needed })
            };
            operation["requestBody"] =
                json!({ "required": true, "content": { "application/json": { "schema": body } } });
        }
        if !matches!(op.verb, Verb::Get) {
            parameters.push(json!({ "$ref": "#/components/parameters/IdempotencyKey" }));
        }
        operation["parameters"] = parameters.into();
        let good = if op.is_file {
            json!({ "*/*": { "schema": { "type": "string", "format": "binary" } } })
        } else {
            json!({ "application/json": { "schema": (op.output)(&mut generator).to_value() } })
        };
        operation["responses"] = json!({
            op.status.to_string(): {
                "description": "Success",
                "content": good,
            },
            "default": { "$ref": "#/components/responses/Error" },
        });
        let path = paths.entry(format!("/v1{}", op.path)).or_insert_with(|| json!({}));
        path[op.verb.name()] = operation;
    }
    json!({
        "openapi": "3.1.0",
        "info": {
            "title": "Wigwag",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "WhatsApp gateway. Every operation here is also an MCP tool with the same name.",
        },
        "servers": [{ "url": format!("{base}/") }],
        "security": [{ "key": [] }, { "login": [] }],
        "tags": areas.iter().map(|a| json!({ "name": a })).collect::<Vec<_>>(),
        "paths": paths,
        "components": {
            "schemas": generator.take_definitions(true),
            "securitySchemes": {
                "key": { "type": "http", "scheme": "bearer" },
                "login": { "type": "http", "scheme": "basic" },
            },
            "parameters": {
                "IdempotencyKey": {
                    "name": "Idempotency-Key",
                    "in": "header",
                    "description": "Repeat a request with the same key and it happens once.",
                    "schema": { "type": "string", "maxLength": 255 },
                },
            },
            "responses": {
                "Error": {
                    "description": "The request was refused or failed.",
                    "content": { "application/json": { "schema": {
                        "type": "object",
                        "required": ["error"],
                        "properties": { "error": {
                            "type": "object",
                            "required": ["code", "message"],
                            "properties": { "code": { "type": "string" }, "message": { "type": "string" } },
                        } },
                    } } },
                },
            },
        },
    })
}
