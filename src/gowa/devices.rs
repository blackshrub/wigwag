//! `/devices/*` and `/app/*`: numbers, how they connect, and the server.

use axum::http::header;
use axum::response::IntoResponse;
use serde_json::{Map, Value, json};

use super::{Answer, Ask, Reply, Route, done, owner, routes, rows, time, word, wrong};
use crate::core::{ApiError, now};

pub(super) fn routes() -> Vec<Route> {
    routes! {
        GET "/app/info" info;
        GET "/app/metrics" metrics;
        GET "/metrics" prometheus;
        GET "/devices" list;
        POST "/devices" add;
        GET "/devices/{device_id}" get;
        DELETE "/devices/{device_id}" remove;
        GET "/devices/{device_id}/login" login;
        POST "/devices/{device_id}/login/code" login_code;
        POST "/devices/{device_id}/logout" logout;
        POST "/devices/{device_id}/reconnect" reconnect;
        GET "/devices/{device_id}/status" status;
        GET "/devices/{device_id}/passkey" passkey;
        POST "/devices/{device_id}/passkey/response" answer_passkey;
        POST "/devices/{device_id}/passkey/confirm" confirm_passkey;
        GET "/devices/{device_id}/proxy" proxy;
        PUT "/devices/{device_id}/proxy" set_proxy;
        POST "/devices/{device_id}/proxy/check" check_proxy;
        GET "/devices/{device_id}/webhook" webhook;
        PATCH "/devices/{device_id}/webhook" set_webhook;
    }
}

async fn info(ask: Ask) -> Answer {
    let server = ask.call("server.info", json!({})).await?;
    let largest = &server["max_file_bytes"];
    let results = json!({
        "version": server["version"], "os": server["os"], "base_path": "", "statics_require_auth": true,
        "max_file_size": largest, "max_video_size": largest, "max_image_size": largest,
        "chatwoot_enabled": true, "remove_avatar": true, "newsletter_management": true, "profile_about": true,
        "group_membership_settings": true, "poll_vote": true, "chat_mute": true, "delete_chat": true,
        "privacy_update": true, "video_note": true, "status_styling": true, "custom_link_preview": true,
        "blast_sends": true, "scheduled_sends": true, "device_proxy": true, "login_code_body": true,
        "ws_events": false, "chatwoot_device_auto_create": true, "labels": true, "webhook_headers": true,
        "voip": { "enabled": true, "available": true, "state": "available", "version": env!("CARGO_PKG_VERSION") },
        "voice_calls": true, "video_calls": true, "call_media": true,
    });
    done("Fetch app info success", results)
}

async fn metrics(ask: Ask) -> Answer {
    owner(&ask)?;
    let m = ask.core.metrics().await?;
    let s = &m.system;
    let count = |fits: fn(&crate::health::DeviceMetrics) -> bool| m.devices.iter().filter(|d| fits(d)).count();
    let results = json!({
        "version": m.version, "session_store": "sqlite",
        "devices": { "total": m.devices.len(), "logged_in": count(|d| d.linked), "connected": count(|d| d.online) },
        "system": {
            "started_at": time(&m.started_at.into()), "uptime_seconds": m.uptime_seconds, "cpu_seconds": s.cpu_seconds,
            "memory": {
                "process_rss_bytes": s.memory_bytes, "container_bytes": s.container_memory_bytes,
                "container_limit_bytes": s.container_memory_limit_bytes,
            },
            "folders": s.folders,
            "filesystem": { "total_bytes": s.disk_total_bytes, "free_bytes": s.disk_free_bytes },
        },
    });
    done("Fetch app metrics success", results)
}

async fn prometheus(ask: Ask) -> Answer {
    owner(&ask)?;
    let text = ask.core.metrics().await?.prometheus();
    let kind = [(header::CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8")];
    Ok(Reply::Raw((kind, text).into_response()))
}

fn as_gowa(d: &Value) -> Value {
    let jid = word(&d["jid"]);
    let state = if d["state"] == "stopped" { "disconnected" } else { word(&d["state"]) };
    json!({
        "id": d["id"], "phone_number": jid.split('@').next(), "display_name": word(&d["name"]), "state": state,
        "jid": jid, "created_at": time(&d["created_at"]), "sender_ref": super::sender_ref(d),
    })
}

async fn list(ask: Ask) -> Answer {
    let mut all: Vec<Value> = rows(ask.call("devices.list", json!({})).await?).iter().map(as_gowa).collect();
    if !ask.is("include_sender_ref") {
        all.iter_mut().for_each(|d| d["sender_ref"] = Value::Null);
    }
    done("List devices", ask.page(all)?)
}

/// The webhook fields that were sent, in the words of our own webhooks. An empty text counts, because it clears.
fn wish(ask: &Ask) -> Map<String, Value> {
    let mut wish = Map::new();
    let names = [
        ("webhook_url", "url"),
        ("webhook_secret", "secret"),
        ("webhook_headers", "headers"),
        ("webhook_insecure_skip_verify", "accept_invalid_certificate"),
    ];
    for (theirs, ours) in names {
        if let Some(value) = ask.fields.get(theirs).filter(|v| !v.is_null()) {
            wish.insert(ours.into(), value.clone());
        }
    }
    if ask.fields.get("webhook_events").is_some_and(|v| !v.is_null()) {
        wish.insert("events".into(), ask.list("webhook_events").into());
    }
    wish
}

fn webhook_fields(webhook: &Value) -> Map<String, Value> {
    let events: Vec<&str> = webhook["events"].as_array().into_iter().flatten().map(word).collect();
    let fields = json!({
        "webhook_url": word(&webhook["url"]),
        "webhook_secret_set": webhook["has_secret"],
        "webhook_headers_set": webhook["headers"].as_object().is_some_and(|h| !h.is_empty()),
        "webhook_events": events.join(","),
        "webhook_insecure_skip_verify": webhook["accept_invalid_certificate"],
    });
    if let Value::Object(fields) = fields { fields } else { Map::new() }
}

async fn add(mut ask: Ask) -> Answer {
    let wish = Some(wish(&ask)).filter(|w| w.get("url").is_some_and(|u| !word(u).trim().is_empty()));
    let input = json!({ "id": ask.text("device_id"), "webhook": wish, "proxy": ask.text("proxy_url") });
    let made = ask.call("devices.create", input).await?;
    let mut results = as_gowa(&made);
    results["phone_number"] = Value::Null;
    ask.device = made["id"].as_str().map(str::to_owned);
    // A key that may add devices need not be allowed to read their webhook.
    if let Some(fields) = results.as_object_mut() {
        fields.extend(webhook_fields(&json!(wish)));
        fields.insert("webhook_secret_set".into(), ask.text("webhook_secret").is_some().into());
        let proxy = ask.core.own_proxy(word(&made["id"]))?.map(|p| p.shown());
        fields.insert("proxy_url".into(), proxy.into());
        fields.entry("webhook_insecure_skip_verify").and_modify(|v| *v = v.as_bool().unwrap_or(false).into());
    }
    done("Device added", results)
}

async fn get(ask: Ask) -> Answer {
    done("Device info", as_gowa(&ask.call("devices.get", json!({})).await?))
}

async fn remove(ask: Ask) -> Answer {
    ask.call("devices.delete", json!({})).await?;
    done("Device removed", Value::Null)
}

async fn login(ask: Ask) -> Answer {
    let device = ask.device()?;
    let scan = ask.call("devices.qr", json!({})).await?;
    if scan["linked"] == true {
        return Err(ApiError::new(409, "ALREADY_LOGGED_IN", "This device is already linked."));
    }
    let left = (scan["expires_at"].as_i64().unwrap_or(0) - now()).max(1);
    let link = format!("{}{}", ask.base, word(&scan["picture"]));
    let results = json!({ "device_id": device, "qr_link": link, "qr_duration": left });
    done("Login success", results)
}

async fn login_code(ask: Ask) -> Answer {
    let made = ask.call("devices.pair_code", json!({ "phone": ask.need("phone")? })).await?;
    done("Login with code started", json!({ "device_id": ask.device()?, "pair_code": made["code"] }))
}

async fn logout(ask: Ask) -> Answer {
    ask.call("devices.logout", json!({})).await?;
    done("Logout requested", json!({ "device_id": ask.device()? }))
}

async fn reconnect(ask: Ask) -> Answer {
    ask.call("devices.reconnect", json!({})).await?;
    done("Reconnect requested", json!({ "device_id": ask.device()? }))
}

async fn status(ask: Ask) -> Answer {
    let d = ask.call("devices.get", json!({})).await?;
    let results = json!({
        "device_id": d["id"], "is_connected": d["state"] == "logged_in", "is_logged_in": d["jid"].is_string(),
        "jid": word(&d["jid"]), "is_business": d["is_business"],
    });
    done("Device status", results)
}

async fn passkey(ask: Ask) -> Answer {
    let step = ask.call("devices.passkey", json!({})).await?;
    let results = json!({
        "device_id": ask.device()?, "status": step["status"], "challenge": step["challenge"], "code": step["code"],
        "skip_handoff_ux": step["skip_code"], "error": step["error"],
    });
    done("Passkey pairing status", results)
}

async fn answer_passkey(ask: Ask) -> Answer {
    let field = |name: &str| ask.fields.get(name).cloned();
    let input = json!({
        "id": field("id"), "rawId": field("rawId"), "type": field("type"), "response": field("response"),
    });
    ask.call("devices.answer_passkey", input).await?;
    done("Passkey response sent", json!({ "device_id": ask.device()? }))
}

async fn confirm_passkey(ask: Ask) -> Answer {
    ask.call("devices.confirm_passkey", json!({})).await?;
    done("Passkey pairing confirmed", json!({ "device_id": ask.device()? }))
}

fn proxy_fields(device: String, info: &Value, reconnected: bool) -> Value {
    let (own, used) = (word(&info["proxy"]), word(&info["in_use"]));
    json!({ "device_id": device, "proxy_url": own, "effective_proxy_url": used, "reconnected": reconnected })
}

async fn proxy(ask: Ask) -> Answer {
    let info = ask.call("devices.proxy", json!({})).await?;
    done("Device proxy retrieved", proxy_fields(ask.device()?, &info, false))
}

async fn set_proxy(ask: Ask) -> Answer {
    let info = ask.call("devices.set_proxy", json!({ "proxy": ask.text("proxy_url") })).await?;
    let reconnected = info["reconnected"] == true;
    done("Device proxy updated", proxy_fields(ask.device()?, &info, reconnected))
}

async fn check_proxy(ask: Ask) -> Answer {
    let given = ask.text("proxy_url");
    let found = ask.call("devices.check_proxy", json!({ "proxy": given })).await?;
    let results = json!({
        "proxy_url": word(&found["through"]), "reachable": found["reachable"], "status_code": found["status"],
        "latency_ms": found["took_ms"], "error": found["error"],
    });
    let text = if found["reachable"] == true { "Proxy reaches WhatsApp" } else { "Proxy cannot reach WhatsApp" };
    done(text, results)
}

fn with_device(ask: &Ask, webhook: &Value) -> Result<Value, ApiError> {
    let mut fields = webhook_fields(webhook);
    fields.insert("device_id".into(), ask.device()?.into());
    Ok(fields.into())
}

async fn webhook(ask: Ask) -> Answer {
    let found = ask.call("devices.webhook", json!({})).await?;
    done("Device webhook retrieved", with_device(&ask, &found)?)
}

async fn set_webhook(ask: Ask) -> Answer {
    let wish = wish(&ask);
    if wish.is_empty() {
        return Err(wrong("at least one webhook field is required"));
    }
    let saved = ask.call("devices.set_webhook", Value::Object(wish)).await?;
    done("Device webhook updated", with_device(&ask, &saved)?)
}
