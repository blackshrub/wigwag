//! `/chatwoot/*` and `/devices/{device_id}/chatwoot/*`. The webhooks of Chatwoot itself come in without a key: see http.rs.

use axum::Json;
use axum::response::IntoResponse;
use serde_json::{Map, Value, json};

use super::{Answer, Ask, Reply, Route, done, routes, rows, time, word, wrong};
use crate::chatwoot::Wish;
use crate::core::ApiError;
use crate::ops::Scope;

pub(super) fn routes() -> Vec<Route> {
    routes! {
        GET "/chatwoot/configs" list;
        GET "/devices/{device_id}/chatwoot/config" get;
        PUT "/devices/{device_id}/chatwoot/config" set;
        DELETE "/devices/{device_id}/chatwoot/config" remove;
        POST "/chatwoot/sync" sync;
        GET "/chatwoot/sync/status" progress;
    }
}

fn as_gowa(e: ApiError) -> ApiError {
    match e.code {
        "CHATWOOT_NOT_CONNECTED" => ApiError::new(404, "CONFIG_NOT_FOUND", "no Chatwoot config for this device"),
        _ => e,
    }
}

async fn view(ask: &Ask, found: &Value) -> Value {
    let device = word(&found["device"]);
    let jid = ask.core.device(device).await.ok().and_then(|d| d.jid);
    let token = ask.core.chatwoot_wish(device).and_then(|w| w.token).unwrap_or_default();
    let end: String = token.chars().skip(token.chars().count().saturating_sub(4)).collect();
    let place = found["webhook_url"].as_str().map(str::to_owned);
    json!({
        "device_id": device, "device_jid": jid.unwrap_or_default(), "chatwoot_url": found["url"],
        "account_id": found["account_id"], "inbox_id": found["inbox_id"], "api_token": format!("****{end}"),
        "enabled": found["paused"] != true,
        "webhook_url": place.unwrap_or_else(|| format!("{}/chatwoot/webhook/{device}", ask.base)),
        "webhook_secret_set": found["has_secret"], "created_at": time(&found["created_at"]),
        "updated_at": time(&found["updated_at"]),
    })
}

async fn list(ask: Ask) -> Answer {
    let mut all = Vec::new();
    for one in rows(ask.call("chatwoot.list", json!({})).await?) {
        all.push(view(&ask, &one).await);
    }
    done("Chatwoot device configs", ask.page(all)?)
}

async fn get(ask: Ask) -> Answer {
    let found = ask.call("chatwoot.get", json!({})).await.map_err(as_gowa)?;
    done("Chatwoot device config", view(&ask, &found).await)
}

async fn set(ask: Ask) -> Answer {
    ask.caller.may(Scope::Admin)?;
    let device = ask.device()?;
    let known = ask.core.chatwoot_wish(&device);
    let url = ask
        .text("chatwoot_url")
        .ok_or_else(|| ApiError::new(400, "INVALID_CHATWOOT_URL", "chatwoot_url: write where your Chatwoot is."))?;
    let account_id = ask.number("account_id")?.ok_or_else(|| wrong("account_id: cannot be blank."))?;
    let inbox_id = ask.number("inbox_id")?.filter(|id| *id > 0);
    let automatic = ask.is("auto_create");
    if inbox_id.is_none() && !automatic {
        return Err(wrong("inbox_id: cannot be blank. Send auto_create to have an inbox made."));
    }
    let same = known.as_ref().is_some_and(|k| k.url == url.trim_end_matches('/'));
    let given = ask.text("api_token").filter(|t| !t.starts_with("****"));
    // A token for one server is not sent to another.
    let token = given.or_else(|| known.as_ref().filter(|_| same).and_then(|k| k.token.clone()));
    let secret = match ask.fields.get("webhook_secret") {
        None | Some(Value::Null) => known.as_ref().filter(|_| same).and_then(|k| k.secret.clone()),
        Some(_) => ask.text("webhook_secret"),
    };
    let wish = Wish {
        url,
        account_id,
        inbox_id,
        inbox_name: ask.text("inbox_name"),
        token,
        secret,
        gateway: Some(ask.base.clone()),
        paused: ask.flag("enabled") == Some(false),
        ..known.unwrap_or_default()
    };
    let saved = ask.core.connect_chatwoot(&device, wish, true).await?;
    let mut all = view(&ask, &json!(saved)).await;
    if automatic && inbox_id.is_none() {
        all["inbox_created"] = true.into();
    }
    done("Chatwoot device config saved", all)
}

async fn remove(ask: Ask) -> Answer {
    let device = ask.device()?;
    ask.call("chatwoot.disconnect", json!({})).await.map_err(as_gowa)?;
    done("Chatwoot device config deleted", json!({ "device_id": device }))
}

async fn sync(ask: Ask) -> Answer {
    let device = ask.device()?;
    let days = ask.number("days_limit")?.or(ask.number("days")?).filter(|d| *d > 0).unwrap_or(3);
    let (files, groups) = (ask.flag("include_media") != Some(false), ask.flag("include_groups") != Some(false));
    let wanted = json!({ "days": days, "skip_files": !files, "skip_groups": !groups });
    ask.call("chatwoot.bring_history", wanted).await.map_err(|e| match e.code {
        "CHATWOOT_NOT_CONNECTED" => {
            ApiError::new(400, "CHATWOOT_NOT_CONFIGURED", "Chatwoot is not configured for this device.")
        }
        _ => e,
    })?;
    let results = json!({ "device_id": device, "days_limit": days, "include_media": files, "include_groups": groups });
    let message = "History sync initiated in background";
    let body = json!({ "code": "SYNC_STARTED", "message": message, "results": results });
    Ok(Reply::Raw(Json(body).into_response()))
}

async fn progress(ask: Ask) -> Answer {
    let device = ask.device()?;
    let found = ask.call("chatwoot.history", json!({})).await?;
    let mut results = Map::new();
    let names = [
        ("status", "state"),
        ("total_chats", "chats"),
        ("synced_chats", "chats_done"),
        ("total_messages", "messages"),
        ("synced_messages", "messages_done"),
        ("failed_messages", "messages_failed"),
        ("current_chat", "current_chat"),
        ("error", "error"),
    ];
    results.insert("device_id".into(), device.into());
    results.extend(names.map(|(theirs, ours)| (theirs.to_owned(), found[ours].clone())));
    results.insert("started_at".into(), time(&found["started_at"]));
    results.insert("completed_at".into(), time(&found["ended_at"]));
    let message = if found["state"] == "idle" { "No sync in progress" } else { "Sync status" };
    done(message, results.into())
}
