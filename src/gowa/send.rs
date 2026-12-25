//! `/send/*` and `/message/*`: sending, planning, blasts and what can be done with a message.

use serde_json::{Map, Value, json};

use super::{Answer, Ask, Reply, Route, done, routes, rows, time, word, wrong};
use crate::core::{ApiError, STATUS, now};
use crate::schedule::moment;

pub(super) fn routes() -> Vec<Route> {
    routes! {
        POST "/send/message" text;
        POST "/send/image" image;
        POST "/send/file" document;
        POST "/send/video" video;
        POST "/send/audio" audio;
        POST "/send/sticker" sticker;
        POST "/send/contact" contact;
        POST "/send/link" link;
        POST "/send/location" location;
        POST "/send/poll" poll;
        POST "/send/interactive" interactive;
        POST "/send/presence" presence;
        POST "/send/chat-presence" chat_presence;
        GET "/send/schedules" schedules;
        GET "/send/schedules/{schedule_id}" schedule;
        POST "/send/schedules/{schedule_id}/pause" pause_schedule;
        POST "/send/schedules/{schedule_id}/resume" resume_schedule;
        POST "/send/schedules/{schedule_id}/cancel" cancel_schedule;
        POST "/send/blasts/preview" preview_blast;
        POST "/send/blasts" add_blast;
        GET "/send/blasts" blasts;
        GET "/send/blasts/{id}" blast;
        GET "/send/blasts/{id}/recipients" recipients;
        POST "/send/blasts/{id}/pause" pause_blast;
        POST "/send/blasts/{id}/resume" resume_blast;
        POST "/send/blasts/{id}/cancel" cancel_blast;
        POST "/message/{message_id}/revoke" revoke;
        POST "/message/{message_id}/delete" delete;
        POST "/message/{message_id}/poll-vote" vote;
        POST "/message/{message_id}/reaction" react;
        POST "/message/{message_id}/update" update;
        POST "/message/{message_id}/read" read;
        POST "/message/{message_id}/played" played;
        POST "/message/{message_id}/star" star;
        POST "/message/{message_id}/unstar" unstar;
        POST "/message/{message_id}/pin" pin;
        POST "/message/{message_id}/unpin" unpin;
        POST "/message/{message_id}/forward" forward;
        GET "/message/{message_id}/download" download;
    }
}

fn merged(mut into: Value, from: Value) -> Value {
    if let (Value::Object(into), Value::Object(from)) = (&mut into, from) {
        into.extend(from);
    }
    into
}

fn extras(ask: &Ask) -> Result<Value, ApiError> {
    let mut mentions = ask.list("mentions");
    let everyone = mentions.iter().any(|m| m == "@everyone");
    mentions.retain(|m| m != "@everyone");
    Ok(json!({
        "mentions": mentions,
        "mention_all": everyone,
        "forwarded": ask.is("is_forwarded"),
        "disappearing_seconds": ask.number("duration")?.filter(|d| *d > 0),
    }))
}

/// Sends now, or later when the request says when.
async fn deliver(ask: &Ask, content: Value) -> Answer {
    let to = ask.need("phone")?;
    if ask.text("scheduled_at").is_some() || ask.text("recurrence").is_some_and(|r| r != "once") {
        return plan(ask, &to, content).await;
    }
    online(ask)?;
    let waits = json!({ "to": to, "wait_seconds": 60, "reply_to": ask.text("reply_message_id") });
    sent(ask.call("messages.send", merged(merged(content, extras(ask)?), waits)).await?)
}

/// Whether this is a status update to post now. A planned one takes the same way as a planned message.
fn posts(ask: &Ask) -> bool {
    ask.text("phone").as_deref() == Some(STATUS) && ask.text("scheduled_at").is_none()
}

async fn post(ask: &Ask, op: &str, content: Value) -> Answer {
    online(ask)?;
    let more = json!({ "reshare": ask.is("allow_reshare"), "wait_seconds": 60 });
    sent(ask.call(op, merged(content, more)).await?)
}

/// GOWA refuses at once when WhatsApp is away, and its clients send again when they see that. So nothing is queued here.
fn online(ask: &Ask) -> Result<(), ApiError> {
    if ask.core.is_online(&ask.device()?) {
        return Ok(());
    }
    Err(ApiError::new(409, "DEVICE_NOT_READY", "WhatsApp is disconnected, please reconnect"))
}

/// GOWA answers after WhatsApp did, so the status of the answer is the result of the send.
fn sent(m: Value) -> Answer {
    if m["state"] == "failed" {
        let limited = m["error_code"] == "WA_REACHOUT_TIMELOCK";
        let (status, code) = if limited { (429, "WA_REACHOUT_TIMELOCK") } else { (500, "SEND_FAILED") };
        return Err(ApiError::new(status, code, word(&m["error"])));
    }
    let to = word(&m["chat"]);
    let text = match word(&m["state"]) {
        "queued" => format!("Message to {to} is queued. WhatsApp has not received it yet"),
        "sending" => format!("Message to {to} was handed to WhatsApp, which has not confirmed it yet"),
        _ => format!("Message sent to {to} (server timestamp: {})", word(&time(&m["updated_at"]))),
    };
    done(text.clone(), json!({ "message_id": m["id"], "status": text }))
}

async fn plan(ask: &Ask, to: &str, content: Value) -> Answer {
    let zone = ask.text("timezone");
    let at = |name: &str| ask.text(name).map(|t| moment(&t, zone.as_deref())).transpose();
    let weekdays: Vec<i64> = ask.list("weekdays").iter().filter_map(|d| d.parse().ok()).collect();
    let mut extras = extras(ask)?;
    extras["reshare"] = (to == STATUS && ask.is("allow_reshare")).into();
    if let Some(fields) = extras.as_object_mut() {
        fields.retain(|_, v| !v.is_null());
    }
    let made = ask
        .call(
            "schedules.create",
            json!({
                "to": to, "content": content, "extras": extras, "reply_to": ask.text("reply_message_id"),
                "first_at": at("scheduled_at")?.unwrap_or_else(now), "repeat": ask.text("recurrence"), "timezone": zone,
                "weekdays": weekdays, "day_of_month": ask.number("day_of_month")?, "ends_at": at("end_at")?,
                "most": ask.number("occurrence_limit")?,
            }),
        )
        .await?;
    let text = "Message scheduled";
    let results = json!({
        "message_id": "", "status": text, "schedule_id": made["id"], "scheduled_at": time(&made["first_at"]),
        "next_run_at": time(&made["next_run_at"]),
    });
    done(text, results)
}

async fn text(ask: Ask) -> Answer {
    let styled = ["background_color", "text_color", "font"].iter().any(|f| ask.text(f).is_some());
    let to_status = ask.need("phone")? == STATUS;
    if styled && !to_status {
        return Err(wrong("text styling requires phone status@broadcast"));
    }
    let message = ask.need("message")?;
    if posts(&ask) {
        let font = match ask.text("font").as_deref() {
            None | Some("system" | "system_text") => "system",
            Some("system_bold") => "bold",
            Some("fb_script") => "script",
            Some("morningbreeze_regular") => "handwritten",
            Some("calistoga_regular") => "serif",
            Some("exo2_extrabold") => "heavy",
            Some("courierprime_bold") => "typewriter",
            Some(_) => return Err(wrong("font: must be a valid value.")),
        };
        let content = json!({
            "text": message, "background": ask.text("background_color"), "color": ask.text("text_color"), "font": font,
        });
        return post(&ask, "status.post_text", content).await;
    }
    deliver(&ask, json!({ "type": "text", "text": message })).await
}

fn needed(ask: &Ask, name: &str) -> Result<Value, ApiError> {
    ask.file(name).ok_or_else(|| wrong(format!("{name}: either a file or {name}_url must be provided.")))
}

async fn image(ask: Ask) -> Answer {
    if posts(&ask) {
        let content = json!({ "file": needed(&ask, "image")?, "caption": ask.text("caption") });
        return post(&ask, "status.post_image", content).await;
    }
    let compress = ask.flag("compress").unwrap_or(true) && !ask.is("hd");
    let content = json!({
        "type": "image", "file": needed(&ask, "image")?, "caption": ask.text("caption"),
        "view_once": ask.is("view_once"), "compress": compress,
    });
    deliver(&ask, content).await
}

async fn document(ask: Ask) -> Answer {
    let content = json!({ "type": "document", "file": needed(&ask, "file")?, "caption": ask.text("caption") });
    deliver(&ask, content).await
}

async fn video(ask: Ask) -> Answer {
    let (file, caption) = (needed(&ask, "video")?, ask.text("caption"));
    if posts(&ask) {
        return post(&ask, "status.post_video", json!({ "file": file, "caption": caption })).await;
    }
    let content = if ask.is("as_note") {
        json!({ "type": "video_note", "file": file })
    } else if ask.is("gif_playback") {
        json!({ "type": "gif", "file": file, "caption": caption })
    } else {
        let compress = ask.is("compress") && !ask.is("hd");
        json!({
            "type": "video", "file": file, "caption": caption, "view_once": ask.is("view_once"), "compress": compress,
        })
    };
    deliver(&ask, content).await
}

async fn audio(ask: Ask) -> Answer {
    let kind = if ask.is("ptt") { "voice" } else { "audio" };
    deliver(&ask, json!({ "type": kind, "file": needed(&ask, "audio")? })).await
}

async fn sticker(ask: Ask) -> Answer {
    deliver(&ask, json!({ "type": "sticker", "file": needed(&ask, "sticker")? })).await
}

async fn contact(ask: Ask) -> Answer {
    let card = json!({ "name": ask.need("contact_name")?, "phone": ask.need("contact_phone")? });
    deliver(&ask, json!({ "type": "contacts", "contacts": [card] })).await
}

async fn link(ask: Ask) -> Answer {
    let picture = ask.text("preview_thumbnail_url").map(|url| json!({ "url": url }));
    let content = json!({
        "type": "link", "url": ask.need("link")?, "text": ask.text("caption"), "title": ask.text("preview_title"),
        "description": ask.text("preview_description"), "picture": picture,
    });
    deliver(&ask, content).await
}

async fn location(ask: Ask) -> Answer {
    let degrees = |name: &str| -> Result<f64, ApiError> {
        ask.need(name)?.parse().map_err(|_| wrong(format!("{name}: must be a number.")))
    };
    let content = json!({
        "type": "location", "latitude": degrees("latitude")?, "longitude": degrees("longitude")?,
        "name": ask.text("name"), "address": ask.text("address"),
    });
    deliver(&ask, content).await
}

async fn poll(ask: Ask) -> Answer {
    let choices = ask.number("max_answer")?.unwrap_or(1);
    let content = json!({
        "type": "poll", "question": ask.need("question")?, "options": ask.list("options"), "choices": choices,
    });
    deliver(&ask, content).await
}

/// GOWA passes WhatsApp's own names for buttons, with their settings as an object or as JSON text.
fn button(raw: &Value) -> Result<(String, Value), ApiError> {
    let params = match &raw["params"] {
        Value::String(text) => serde_json::from_str(text).map_err(|e| wrong(format!("params: {e}")))?,
        other => other.clone(),
    };
    Ok((word(&raw["name"]).to_owned(), params))
}

fn simple(raw: &Value) -> Result<Value, ApiError> {
    let (name, p) = button(raw)?;
    let text = &p["display_text"];
    Ok(match name.as_str() {
        "quick_reply" => json!({ "type": "reply", "id": p["id"], "text": text }),
        "cta_url" => json!({ "type": "url", "text": text, "url": p["url"] }),
        "cta_copy" => json!({ "type": "copy", "text": text, "code": p["copy_code"] }),
        "cta_call" => json!({ "type": "call", "text": text, "phone": p["phone_number"] }),
        other => return Err(wrong(format!("buttons: \"{other}\" cannot stand next to other buttons."))),
    })
}

async fn interactive(ask: Ask) -> Answer {
    let (body, footer) = (ask.need("body")?, ask.text("footer"));
    let part = |name: &str| ask.fields.get(name).cloned().map(rows).unwrap_or_default();
    let (buttons, cards) = (part("buttons"), part("cards"));
    if !cards.is_empty() {
        let mut out = Vec::new();
        for card in cards {
            let buttons = rows(card["buttons"].clone()).iter().map(simple).collect::<Result<Vec<_>, _>>()?;
            let picture = word(&card["image_base64"]);
            let picture = picture.split_once(";base64,").map_or(picture, |(_, bytes)| bytes);
            out.push(json!({
                "file": { "base64": picture }, "title": word(&card["title"]), "text": word(&card["body"]),
                "footer": card["footer"], "buttons": buttons,
            }));
        }
        return deliver(&ask, json!({ "type": "carousel", "text": body, "cards": out, "footer": footer })).await;
    }
    if let [only] = &buttons[..] {
        let (name, p) = button(only)?;
        if name == "single_select" {
            let sections: Vec<Value> = rows(p["sections"].clone())
                .iter()
                .map(|s| {
                    let row = |r: &Value| {
                        let mut row = Map::from_iter([("id".into(), r["id"].clone()), ("title".into(), r["title"].clone())]);
                        if let Some(about) = r["description"].as_str().filter(|d| !d.is_empty()) {
                            row.insert("description".into(), about.into());
                        }
                        Value::Object(row)
                    };
                    json!({ "title": word(&s["title"]), "rows": rows(s["rows"].clone()).iter().map(row).collect::<Vec<_>>() })
                })
                .collect();
            let list = json!({
                "type": "list", "text": body, "button": p["title"], "sections": sections, "footer": footer,
            });
            return deliver(&ask, list).await;
        }
        if name == "send_location" {
            return deliver(&ask, json!({ "type": "location_request", "text": body, "footer": footer })).await;
        }
    }
    let buttons = buttons.iter().map(simple).collect::<Result<Vec<_>, _>>()?;
    deliver(&ask, json!({ "type": "buttons", "text": body, "buttons": buttons, "footer": footer })).await
}

async fn presence(ask: Ask) -> Answer {
    let state = match ask.need("type")?.as_str() {
        "available" => "online",
        "unavailable" => "offline",
        _ => return Err(wrong("type: must be available or unavailable.")),
    };
    ask.call("profile.presence", json!({ "presence": state })).await?;
    let text = format!("Presence updated: {state}");
    done(text.clone(), json!({ "message_id": "presence", "status": text }))
}

async fn chat_presence(ask: Ask) -> Answer {
    let state = match ask.need("action")?.as_str() {
        "start" => "typing",
        "recording" => "recording",
        "stop" => "stopped",
        _ => return Err(wrong("action: must be start, recording or stop.")),
    };
    ask.call("chats.typing", json!({ "chat": ask.need("phone")?, "state": state })).await?;
    let text = format!("Send chat presence {state} success");
    done(text.clone(), json!({ "message_id": "chat-presence", "status": text }))
}

/// Our kinds of message in GOWA's words.
pub(super) fn kind(content: &Value) -> &str {
    match word(&content["type"]) {
        "document" => "file",
        "gif" | "video_note" => "video",
        "voice" => "audio",
        "contacts" => "contact",
        other => other,
    }
}

fn summary(content: &Value) -> Value {
    ["text", "caption", "question", "name", "url"]
        .iter()
        .find_map(|f| content[*f].as_str())
        .or_else(|| content["file"]["name"].as_str())
        .or_else(|| content["contacts"][0]["name"].as_str())
        .unwrap_or_default()
        .chars()
        .take(120)
        .collect::<String>()
        .into()
}

fn as_schedule(s: &Value) -> Value {
    let kind = if s["extras"]["forwarded"] == true { "forward" } else { kind(&s["content"]) };
    json!({
        "id": s["id"], "message_type": kind, "phone": s["to"], "summary": summary(&s["content"]), "status": s["status"],
        "scheduled_at": time(&s["first_at"]), "next_run_at": time(&s["next_run_at"]),
        "timezone": s["timezone"].as_str().unwrap_or("UTC"), "recurrence": s["repeat"], "weekdays": s["weekdays"],
        "day_of_month": s["day_of_month"], "end_at": time(&s["ends_at"]), "occurrence_limit": s["most"],
        "occurrence_count": s["runs"], "attempts": s["runs"], "last_run_at": time(&s["last_run_at"]),
        "last_message_id": s["last_message_id"], "last_error": s["last_error"], "created_at": time(&s["created_at"]),
        "updated_at": time(&s["updated_at"]),
    })
}

async fn schedules(ask: Ask) -> Answer {
    let found = rows(ask.call("schedules.list", json!({ "status": ask.text("status") })).await?);
    let (search, wanted) = (ask.text("search").map(|s| s.to_lowercase()), ask.text("message_type"));
    let fits = |s: &Value| {
        let text = format!("{} {}", word(&s["summary"]), word(&s["phone"])).to_lowercase();
        search.as_ref().is_none_or(|q| text.contains(q)) && wanted.as_ref().is_none_or(|w| s["message_type"] == **w)
    };
    done("Schedules fetched", ask.page(found.iter().map(as_schedule).filter(fits).collect())?)
}

async fn schedule(ask: Ask) -> Answer {
    let found = ask.call("schedules.get", json!({ "id": ask.need("schedule_id")? })).await?;
    done("Schedule fetched", as_schedule(&found))
}

async fn set_schedule(ask: Ask, op: &str, text: &str) -> Answer {
    ask.call(op, json!({ "id": ask.need("schedule_id")? })).await?;
    done(text, Value::Null)
}

async fn pause_schedule(ask: Ask) -> Answer {
    set_schedule(ask, "schedules.pause", "Schedule paused").await
}

async fn resume_schedule(ask: Ask) -> Answer {
    set_schedule(ask, "schedules.resume", "Schedule resumed").await
}

async fn cancel_schedule(ask: Ask) -> Answer {
    set_schedule(ask, "schedules.cancel", "Schedule cancelled").await
}

async fn new_blast(ask: &Ask) -> Result<Value, ApiError> {
    let csv = match ask.fields.get("recipients_csv") {
        Some(Value::Object(file)) => {
            let path = file.get("id").and_then(Value::as_str).and_then(|id| ask.core.media.path(id));
            let path = path.ok_or_else(|| wrong("recipients_csv: the file did not arrive."))?;
            tokio::fs::read_to_string(path).await.map_err(|_| wrong("recipients_csv: must be a UTF-8 text file."))?
        }
        _ => ask.need("recipients_csv")?,
    };
    let kind = ask.text("message_type").unwrap_or_else(|| "text".into());
    let template = ask.text("template");
    let content = match kind.as_str() {
        "text" => json!({ "type": "text", "text": template.ok_or_else(|| wrong("template: cannot be blank."))? }),
        "image" | "video" => json!({ "type": kind, "file": needed(ask, &kind)?, "caption": template }),
        "file" => json!({ "type": "document", "file": needed(ask, "file")?, "caption": template }),
        _ => return Err(wrong("message_type: must be text, image, video or file.")),
    };
    let zone = ask.text("timezone");
    Ok(json!({
        "name": ask.text("name").unwrap_or_else(|| "Blast".into()), "csv": csv, "content": content,
        "interval_seconds": ask.number("interval_seconds")?,
        "starts_at": ask.text("scheduled_at").map(|t| moment(&t, zone.as_deref())).transpose()?,
    }))
}

async fn preview_blast(ask: Ask) -> Answer {
    let seen = ask.call("blasts.preview", new_blast(&ask).await?).await?;
    let from = super::sender_ref(&ask.call("devices.get", json!({})).await?);
    let text =
        |content: &Value| content["text"].as_str().or(content["caption"].as_str()).unwrap_or_default().to_owned();
    let samples: Vec<Value> = rows(seen["samples"].clone())
        .iter()
        .map(|s| json!({ "phone": s["to"], "message": text(&s["content"]) }))
        .collect();
    let errors: Vec<Value> =
        rows(seen["errors"].clone()).iter().map(|e| json!({ "row": e["row"], "message": e["error"] })).collect();
    let results = json!({
        "total": seen["total"], "valid": seen["valid"], "invalid": seen["invalid"],
        "estimated_duration_seconds": seen["estimated_seconds"], "variables": seen["variables"], "previews": samples,
        "errors": errors, "sender_ref": from,
    });
    done("Blast preview generated", results)
}

fn as_blast(b: &Value) -> Value {
    let status = if b["status"] == "waiting" { "queued" } else { word(&b["status"]) };
    let c = &b["counts"];
    // GOWA has no word for people who opted out before their turn.
    let cancelled = c["cancelled"].as_u64().unwrap_or(0) + c["skipped"].as_u64().unwrap_or(0);
    json!({
        "id": b["id"], "name": b["name"], "message_type": kind(&b["content"]), "interval_seconds": b["interval_seconds"],
        "scheduled_at": time(&b["starts_at"]), "created_at": time(&b["created_at"]), "updated_at": time(&b["updated_at"]),
        "status": status, "total": c["total"], "pending": c["pending"], "sending": c["sending"], "sent": c["sent"],
        "failed": c["failed"], "unknown": 0, "cancelled": cancelled,
        "last_error": b["last_error"],
    })
}

async fn add_blast(ask: Ask) -> Answer {
    if let Some(seen) = ask.text("sender_ref")
        && super::sender_ref(&ask.call("devices.get", json!({})).await?).as_ref() != Some(&seen)
    {
        return Err(ApiError::new(409, "DEVICE_NOT_READY", "Another number is linked now. Preview the blast again."));
    }
    let made = ask.call("blasts.create", new_blast(&ask).await?).await;
    // GOWA has one status for everything that is wrong with the request.
    let made = made.map_err(|e| if e.status == 422 { wrong(e.message) } else { e })?;
    done("Blast created", as_blast(&made))
}

async fn blasts(ask: Ask) -> Answer {
    let status = ask.text("status").map(|s| if s == "queued" { "waiting".into() } else { s });
    let found = rows(ask.call("blasts.list", json!({ "status": status })).await?);
    done("Blasts fetched", ask.page(found.iter().map(as_blast).collect())?)
}

async fn blast(ask: Ask) -> Answer {
    done("Blast fetched", as_blast(&ask.call("blasts.get", json!({ "id": ask.need("id")? })).await?))
}

async fn recipients(ask: Ask) -> Answer {
    let id = ask.need("id")?;
    let blast = ask.call("blasts.get", json!({ "id": id })).await?;
    let (limit, offset, wanted) = (ask.limit(100)?, ask.offset()?, ask.text("status"));
    let (mut found, mut after) = (Vec::new(), 0);
    loop {
        let page = rows(ask.call("blasts.recipients", json!({ "id": id, "after": after, "limit": 1000 })).await?);
        let Some(last) = page.last().and_then(|p| p["n"].as_i64()) else { break };
        after = last;
        found.extend(page);
    }
    let words = |r: &Value| match word(&r["status"]) {
        "delivered" | "read" => "sent",
        "skipped" => "cancelled",
        "pending" => "pending",
        "sending" => "sending",
        "sent" => "sent",
        "cancelled" => "cancelled",
        _ => "failed",
    };
    found.retain(|r| wanted.as_deref().is_none_or(|w| words(r) == w));
    let total = found.len();
    let mut data = Vec::new();
    for r in found.iter().skip(offset as usize).take(limit as usize) {
        let filled = |text: &Value| crate::template::fill_text(word(text), &r["variables"], word(&r["to"]));
        let content = &blast["content"];
        let message = if content["text"].is_string() { filled(&content["text"]) } else { filled(&content["caption"]) };
        data.push(json!({
            "row": r["n"], "phone": r["to"], "message": message, "status": words(r), "message_id": r["message_id"],
            "last_error": r["error"], "sent_at": time(&r["sent_at"]),
        }));
    }
    let pages = json!({ "limit": limit, "offset": offset, "total": total });
    done("Blast recipients fetched", json!({ "data": data, "pagination": pages }))
}

async fn pause_blast(ask: Ask) -> Answer {
    done("Blast updated", as_blast(&ask.call("blasts.pause", json!({ "id": ask.need("id")? })).await?))
}

async fn resume_blast(ask: Ask) -> Answer {
    done("Blast updated", as_blast(&ask.call("blasts.resume", json!({ "id": ask.need("id")? })).await?))
}

async fn cancel_blast(ask: Ask) -> Answer {
    done("Blast updated", as_blast(&ask.call("blasts.cancel", json!({ "id": ask.need("id")? })).await?))
}

/// Something done to one message. The answer names the message GOWA's client asked about.
async fn on_message(ask: &Ask, op: &str, more: Value, text: &str) -> Answer {
    let id = ask.need("message_id")?;
    ask.call(op, merged(json!({ "id": id }), more)).await?;
    done(text, json!({ "message_id": id, "status": text }))
}

/// For the operations whose answer in GOWA is only a sentence.
async fn quietly(ask: &Ask, op: &str, text: &str) -> Answer {
    match on_message(ask, op, json!({}), text).await? {
        Reply::Done(text, _) => done(text, Value::Null),
        raw => Ok(raw),
    }
}

async fn revoke(ask: Ask) -> Answer {
    on_message(&ask, "messages.revoke", json!({}), "Message revoked").await
}

async fn delete(ask: Ask) -> Answer {
    quietly(&ask, "messages.delete_for_me", "Message deleted successfully").await
}

async fn vote(ask: Ask) -> Answer {
    on_message(&ask, "messages.vote", json!({ "options": ask.list("options") }), "Vote sent").await
}

async fn react(ask: Ask) -> Answer {
    match ask.text("emoji") {
        Some(emoji) => on_message(&ask, "messages.react", json!({ "emoji": emoji }), "Reaction sent").await,
        None => on_message(&ask, "messages.unreact", json!({}), "Reaction removed").await,
    }
}

async fn update(ask: Ask) -> Answer {
    on_message(&ask, "messages.edit", json!({ "text": ask.need("message")? }), "Message updated").await
}

async fn read(ask: Ask) -> Answer {
    on_message(&ask, "messages.read", json!({}), "Message marked as read").await
}

async fn played(ask: Ask) -> Answer {
    on_message(&ask, "messages.played", json!({}), "Message marked as played").await
}

async fn star(ask: Ask) -> Answer {
    quietly(&ask, "messages.star", "Starred message successfully").await
}

async fn unstar(ask: Ask) -> Answer {
    quietly(&ask, "messages.unstar", "Unstarred message successfully").await
}

async fn pin(ask: Ask) -> Answer {
    on_message(&ask, "messages.pin", json!({ "seconds": ask.number("duration")? }), "Message pinned").await
}

async fn unpin(ask: Ask) -> Answer {
    on_message(&ask, "messages.unpin", json!({}), "Message unpinned").await
}

async fn forward(ask: Ask) -> Answer {
    let (id, to) = (ask.need("message_id")?, ask.need("phone")?);
    if ask.text("scheduled_at").is_some() {
        let m = ask.call("messages.get", json!({ "id": id })).await?;
        let mut ask = ask;
        ask.fields.insert("is_forwarded".into(), true.into());
        let mut content = m["content"].clone();
        if content["file"].is_object() {
            // The file is fetched now, because WhatsApp may have deleted it by then.
            let file = ask.call("messages.file", json!({ "id": id })).await?;
            content["file"] = json!({ "id": file["id"], "name": file["name"], "mime": file["mime"] });
        }
        return plan(&ask, &to, content).await;
    }
    online(&ask)?;
    sent(ask.call("messages.forward", json!({ "id": id, "to": to, "wait_seconds": 60 })).await?)
}

pub(super) async fn download(ask: Ask) -> Answer {
    let id = ask.need("message_id")?;
    let m = ask.call("messages.get", json!({ "id": id })).await?;
    let file = ask.call("messages.file", json!({ "id": id })).await?;
    let url = format!("{}{}", ask.base, word(&file["url"]));
    let name = file["name"].as_str().map_or_else(|| word(&file["id"]).to_owned(), str::to_owned);
    let results = json!({
        "status": "Media downloaded", "message_id": id, "media_type": super::people::media_type(word(&m["kind"])),
        "filename": name, "file_path": word(&file["url"]).trim_start_matches('/'), "file_url": url,
        "file_size": file["size"],
    });
    done("Media downloaded", results)
}
