//! `/user/*`, `/chat/*`, `/labels` and the call log.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use super::{Answer, Ask, Route, done, routes, rows, time, word, wrong};
use crate::core::ApiError;
use crate::schedule::moment;

pub(super) fn routes() -> Vec<Route> {
    routes! {
        POST "/user/presence/subscribe" watch;
        GET "/user/info" info;
        GET "/user/avatar" avatar;
        POST "/user/avatar" set_avatar;
        DELETE "/user/avatar" remove_avatar;
        POST "/user/about" about;
        POST "/user/pushname" name;
        GET "/user/my/privacy" privacy;
        POST "/user/my/privacy" change_privacy;
        GET "/user/my/groups" super::groups::mine;
        GET "/user/my/newsletters" super::groups::channels;
        GET "/user/my/contacts" contacts;
        GET "/user/my/contacts/detailed" detailed_contacts;
        GET "/user/my/blocklist" blocked;
        POST "/user/block" block;
        POST "/user/unblock" unblock;
        GET "/user/check" check;
        GET "/user/lid" lid;
        GET "/user/business-profile" business;
        POST "/call/reject" reject_call;
        GET "/call/logs" calls;
        GET "/chats" chats;
        GET "/chat/{chat_jid}/messages" messages;
        POST "/chat/{chat_jid}/history" history;
        POST "/chat/{chat_jid}/pin" pin;
        POST "/chat/{chat_jid}/disappearing" disappearing;
        POST "/chat/{chat_jid}/archive" archive;
        POST "/chat/{chat_jid}/delete" delete;
        POST "/chat/{chat_jid}/read" read;
        POST "/chat/{chat_jid}/label" label;
        POST "/chat/{chat_jid}/mute" mute;
        GET "/labels" labels;
        POST "/labels" add_label;
        PATCH "/labels/{label_id}" change_label;
        DELETE "/labels/{label_id}" remove_label;
    }
}

/// The kinds of files in GOWA's words. Nothing for a message without a file.
pub(super) fn media_type(kind: &str) -> &str {
    match kind {
        "voice" => "audio",
        "gif" => "video",
        "image" | "video" | "video_note" | "audio" | "document" | "sticker" => kind,
        _ => "",
    }
}

async fn watch(ask: Ask) -> Answer {
    let who = crate::core::address(&ask.need("phone")?)?;
    ask.call("contacts.watch", json!({ "contact": who })).await?;
    done("Success subscribe to user presence", json!({ "subscribed": true, "jid": who }))
}

async fn info(ask: Ask) -> Answer {
    let p = ask.call("contacts.info", json!({ "contact": ask.need("phone")? })).await?;
    let id = word(&p["id"]).to_owned();
    let user = id.split('@').next().unwrap_or_default();
    let devices: Vec<Value> = p["device_numbers"].as_array().into_iter().flatten().map(|n| {
        let ad = format!("{user}.0:{n}@s.whatsapp.net");
        json!({ "user": user, "agent": 0, "device": if n == 0 { "UNKNOWN" } else { "WEB" }, "server": "s.whatsapp.net", "ad": ad })
    }).collect();
    let name = ask.core.name_of(&ask.device()?, &id).unwrap_or_default();
    let person = json!({
        "name": name, "verified_name": word(&p["business_name"]), "status": word(&p["about"]),
        "picture_id": word(&p["picture_id"]), "devices": devices,
    });
    done("Success get user info", json!({ "resolved_phone": p["phone"], "resolved_lid": p["lid"], "data": [person] }))
}

async fn avatar(ask: Ask) -> Answer {
    let (who, small) = (ask.need("phone")?, ask.is("is_preview"));
    let found = if who.ends_with("@g.us") {
        ask.call("groups.picture", json!({ "group": who, "small": small, "community": ask.is("is_community") })).await?
    } else {
        ask.call("contacts.picture", json!({ "contact": who, "small": small })).await?
    };
    let kind = if small { "preview" } else { "image" };
    done("Success get avatar", json!({ "url": word(&found["url"]), "id": word(&found["id"]), "type": kind }))
}

async fn set_avatar(ask: Ask) -> Answer {
    let picture = ask.file("avatar").ok_or_else(|| wrong("avatar: cannot be blank."))?;
    ask.call("profile.set_picture", json!({ "picture": picture })).await?;
    done("Success change avatar", Value::Null)
}

async fn remove_avatar(ask: Ask) -> Answer {
    ask.call("profile.remove_picture", json!({})).await?;
    done("Success remove avatar", Value::Null)
}

async fn about(ask: Ask) -> Answer {
    ask.call("profile.set_about", json!({ "about": ask.text("about").unwrap_or_default() })).await?;
    done("Profile About updated", Value::Null)
}

async fn name(ask: Ask) -> Answer {
    ask.call("profile.set_name", json!({ "name": ask.need("push_name")? })).await?;
    done("Success change push name", Value::Null)
}

/// GOWA's names of the settings and ours.
const SETTINGS: [(&str, &str); 10] = [
    ("group_add", "group_add"),
    ("last_seen", "last_seen"),
    ("status", "about"),
    ("profile", "picture"),
    ("read_receipts", "read_receipts"),
    ("online", "online"),
    ("call_add", "calls"),
    ("messages", "messages"),
    ("defense", "defense"),
    ("stickers", "stickers"),
];

const CHOICES: [(&str, &str); 9] = [
    ("all", "everyone"),
    ("contacts", "contacts"),
    ("contact_allowlist", "chosen_contacts"),
    ("contact_blacklist", "contacts_except"),
    ("match_last_seen", "same_as_last_seen"),
    ("known", "known"),
    ("none", "nobody"),
    ("on_standard", "on"),
    ("off", "off"),
];

fn ours(words: &[(&'static str, &'static str)], field: &str, theirs: &str) -> Result<&'static str, ApiError> {
    let found = words.iter().find(|(t, _)| *t == theirs).map(|(_, ours)| *ours);
    found.ok_or_else(|| {
        let all: Vec<&str> = words.iter().map(|(t, _)| *t).collect();
        wrong(format!("{field}: must be one of {}.", all.join(", ")))
    })
}

async fn privacy_now(ask: &Ask) -> Result<Value, ApiError> {
    let now = ask.call("privacy.get", json!({})).await?;
    let one = |(theirs, ours): &(&str, &str)| {
        let choice = CHOICES.iter().find(|(_, c)| now[*ours] == *c).map(|(t, _)| *t);
        Some(((*theirs).to_owned(), Value::from(choice?)))
    };
    Ok(SETTINGS.iter().filter_map(one).collect::<Map<_, _>>().into())
}

async fn privacy(ask: Ask) -> Answer {
    done("Success get privacy", privacy_now(&ask).await?)
}

async fn change_privacy(ask: Ask) -> Answer {
    let setting = ours(&SETTINGS, "setting", &ask.need("setting")?)?;
    let value = ours(&CHOICES, "value", &ask.need("value")?)?;
    ask.call("privacy.change", json!({ "setting": setting, "value": value })).await?;
    done("Success change privacy", privacy_now(&ask).await?)
}

/// Everything when no limit was asked for, as GOWA does.
async fn known_contacts(ask: &Ask) -> Result<(Vec<Value>, Value), ApiError> {
    let (limit, mut offset) = (ask.number("limit")?.filter(|l| *l > 0), ask.offset()?);
    let (start, mut all) = (offset, Vec::new());
    loop {
        let left = limit.map_or(500, |l| (l - all.len() as i64).min(500));
        let page = ask.call("contacts.list", json!({ "limit": left.max(1), "offset": offset })).await?;
        let (found, total) = (rows(page["contacts"].clone()), page["total"].as_i64().unwrap_or(0));
        offset += found.len() as i64;
        let last = found.is_empty() || offset >= total;
        all.extend(found);
        if last || limit.is_some_and(|l| all.len() as i64 >= l) {
            let limit = limit.unwrap_or(all.len() as i64);
            return Ok((all, json!({ "limit": limit, "offset": start, "total": total })));
        }
    }
}

async fn contacts(ask: Ask) -> Answer {
    let (all, pagination) = known_contacts(&ask).await?;
    let one = |c: &Value| json!({ "jid": c["id"], "name": word(&c["name"]) });
    let data: Vec<Value> = all.iter().map(one).collect();
    done("Success get list contacts", json!({ "data": data, "pagination": pagination }))
}

async fn detailed_contacts(ask: Ask) -> Answer {
    let (all, pagination) = known_contacts(&ask).await?;
    let one = |c: &Value| {
        let saved = word(&c["saved_name"]);
        json!({
            "jid": c["id"], "lid": c["lid"], "full_name": saved, "first_name": saved.split(' ').next(),
            "push_name": word(&c["own_name"]),
        })
    };
    let data: Vec<Value> = all.iter().map(one).collect();
    done("Success get detailed contacts", json!({ "data": data, "pagination": pagination }))
}

async fn blocklist(ask: &Ask) -> Result<Vec<Value>, ApiError> {
    let one = |b: &Value| {
        let id = word(&b["id"]);
        // WhatsApp names a blocked person by phone number or by hidden id, and GOWA has a field for each.
        let phone = (!id.ends_with("@lid")).then_some(id);
        json!({ "lid": if phone.is_none() { id } else { "" }, "pn": phone, "active": true })
    };
    Ok(rows(ask.call("contacts.blocked", json!({})).await?).iter().map(one).collect())
}

async fn blocked(ask: Ask) -> Answer {
    let all = blocklist(&ask).await?;
    done("Success get blocklist", ask.page(all)?)
}

async fn block(ask: Ask) -> Answer {
    ask.call("contacts.block", json!({ "contact": ask.need("phone")? })).await?;
    done("Success block user", json!({ "data": blocklist(&ask).await? }))
}

async fn unblock(ask: Ask) -> Answer {
    ask.call("contacts.unblock", json!({ "contact": ask.need("phone")? })).await?;
    done("Success unblock user", json!({ "data": blocklist(&ask).await? }))
}

async fn check(ask: Ask) -> Answer {
    let found = ask.call("contacts.check", json!({ "phones": [ask.need("phone")?] })).await?;
    done("Success check user", json!({ "is_on_whatsapp": found[0]["on_whatsapp"] == true }))
}

async fn lid(ask: Ask) -> Answer {
    let p = ask.call("contacts.info", json!({ "contact": ask.need("phone")? })).await?;
    done("Success get LID", json!({ "lid": word(&p["lid"]), "pn": word(&p["phone"]) }))
}

async fn business(ask: Ask) -> Answer {
    let b = ask.call("business.get", json!({ "business": ask.need("phone")? })).await?;
    // Minutes after midnight, written the way GOWA passes them on.
    let minutes = |v: &Value| v.as_u64().map(|m| m.to_string()).unwrap_or_default();
    let hours: Vec<Value> = b["hours"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|h| {
            let (open, close) = (minutes(&h["opens"]), minutes(&h["closes"]));
            json!({ "day_of_week": h["day"], "mode": h["mode"], "open_time": open, "close_time": close })
        })
        .collect();
    let websites = b["websites"].clone();
    let results = json!({
        "jid": b["id"], "email": word(&b["email"]), "address": word(&b["address"]), "categories": b["categories"],
        "profile_options": {}, "business_hours_timezone": word(&b["timezone"]), "business_hours": hours,
        "description": b["description"], "websites": websites,
    });
    done("Success get business profile", results)
}

async fn reject_call(ask: Ask) -> Answer {
    ask.need("caller_jid")?;
    ask.call("calls.reject", json!({ "call": ask.need("call_id")? })).await?;
    done("Call rejected successfully", Value::Null)
}

async fn calls(ask: Ask) -> Answer {
    let (limit, offset) = (ask.limit(50)?, ask.offset()?);
    let input = json!({ "limit": limit, "offset": offset, "chat": ask.text("chat_jid") });
    let found = ask.call("calls.list", input).await?;
    let one = |c: &Value| {
        let chat = if c["group"].is_string() { &c["group"] } else { &c["from"] };
        json!({
            "id": c["id"], "chat_jid": chat, "sender_jid": c["from"], "timestamp": time(&c["started_at"]),
            "is_from_me": false,
            "call_metadata": {
                "call_id": c["id"], "auto_rejected": c["auto_rejected"], "remote_platform": c["platform"],
                "remote_version": c["version"], "group_jid": c["group"],
            },
        })
    };
    let data: Vec<Value> = found["calls"].as_array().into_iter().flatten().map(one).collect();
    let pagination = json!({ "limit": limit, "offset": offset, "total": found["total"] });
    done("Success get call logs", json!({ "data": data, "pagination": pagination }))
}

/// The labels of each chat.
async fn labels_by_chat(ask: &Ask) -> Result<BTreeMap<String, Vec<Value>>, ApiError> {
    let mut by_chat: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for label in rows(ask.call("labels.list", json!({})).await?) {
        for chat in label["chats"].as_array().into_iter().flatten() {
            by_chat.entry(word(chat).to_owned()).or_default().push(label["id"].clone());
        }
    }
    Ok(by_chat)
}

fn as_chat(c: &Value, labels: Option<&BTreeMap<String, Vec<Value>>>) -> Value {
    let at = time(&c["last_at"]);
    json!({
        "jid": c["id"], "name": word(&c["name"]), "last_message_time": at, "created_at": at, "updated_at": at,
        "ephemeral_expiration": c["disappearing_seconds"], "archived": c["archived"], "unread_count": c["unread"],
        "labels": labels.map(|l| l.get(word(&c["id"])).cloned().unwrap_or_default()),
    })
}

async fn chats(ask: Ask) -> Answer {
    let (limit, offset) = (ask.limit(25)?, ask.offset()?);
    let labels = match (ask.is("include_labels"), ask.text("label_id")) {
        (false, None) => None,
        _ => Some(labels_by_chat(&ask).await?),
    };
    let filter = |limit: i64, offset: i64| {
        json!({
            "query": ask.text("search"), "archived": ask.flag("archived"), "with_files": ask.flag("has_media"),
            "limit": limit, "offset": offset,
        })
    };
    let shown = labels.as_ref().filter(|_| ask.is("include_labels"));
    let Some(wanted) = ask.text("label_id") else {
        let found = ask.call("chats.list", filter(limit, offset)).await?;
        let data: Vec<Value> = found["chats"].as_array().into_iter().flatten().map(|c| as_chat(c, shown)).collect();
        let pagination = json!({ "limit": limit, "offset": offset, "total": found["total"] });
        return done("Success get chat list", json!({ "data": data, "pagination": pagination }));
    };
    // The labels live in the app state and not in the table of chats, so the pages are cut here.
    let has = |id: &str| labels.as_ref().and_then(|l| l.get(id)).is_some_and(|l| l.iter().any(|x| *x == *wanted));
    let (mut fitting, mut from) = (Vec::new(), 0);
    loop {
        let page = rows(ask.call("chats.list", filter(500, from)).await?["chats"].take());
        from += page.len() as i64;
        let full = page.len() == 500;
        fitting.extend(page.iter().filter(|c| has(word(&c["id"]))).map(|c| as_chat(c, shown)));
        if !full {
            break;
        }
    }
    let total = fitting.len();
    let data: Vec<Value> = fitting.into_iter().skip(offset as usize).take(limit as usize).collect();
    let pagination = json!({ "limit": limit, "offset": offset, "total": total });
    done("Success get chat list", json!({ "data": data, "pagination": pagination }))
}

async fn messages(ask: Ask) -> Answer {
    let device = ask.device()?;
    let chat = crate::core::address(&ask.need("chat_jid")?)?;
    let (limit, offset) = (ask.limit(50)?, ask.offset()?);
    let at = |name: &str| ask.text(name).map(|t| moment(&t, None)).transpose();
    let input = json!({
        "chat": chat, "limit": limit, "offset": offset, "since": at("start_time")?, "until": at("end_time")?,
        "with_files": ask.flag("media_only"), "from_me": ask.flag("is_from_me"), "query": ask.text("search"),
        "count": true,
    });
    let found = ask.call("messages.list", input).await?;
    let info = ask.call("chats.get", json!({ "chat": chat })).await?;
    let labels = if ask.is("include_labels") { Some(labels_by_chat(&ask).await?) } else { None };
    let own = word(&ask.call("devices.get", json!({})).await?["jid"]).to_owned();
    let name = |id: &str| ask.core.name_of(&device, id).unwrap_or_default();
    let mut data = Vec::new();
    for m in found["messages"].as_array().into_iter().flatten() {
        let id = word(&m["id"]);
        let kind = media_type(word(&m["kind"]));
        let sender = if m["from_me"] == true { own.as_str() } else { word(&m["sender"]) };
        let reactions: Vec<Value> = ask
            .core
            .reactions(&device, id)?
            .iter()
            .map(|r| {
                json!({
                    "emoji": r.emoji, "sender_jid": r.sender, "sender_display_name": name(&r.sender),
                    "is_from_me": r.sender == own, "timestamp": crate::webhook::rfc3339(r.at),
                })
            })
            .collect();
        let file = &m["content"]["file"];
        // GOWA keeps both as text that holds JSON.
        let ad = m["origin"]["referral"].as_object().map(|_| m["origin"]["referral"].to_string());
        let answered = m["reply_to"].as_str().map(|to| {
            let about = json!({ "replied_to_id": to, "replied_to_sender": m["origin"]["replied_to_sender"] });
            super::known(about).to_string()
        });
        let url = (!kind.is_empty()).then(|| format!("{}/message/{id}/download?phone={chat}", ask.base));
        data.push(json!({
            "id": id, "chat_jid": m["chat"], "sender_jid": sender, "sender_display_name": name(sender),
            "content": word(&m["text"]), "timestamp": time(&m["created_at"]), "is_from_me": m["from_me"],
            "media_type": Some(kind).filter(|k| !k.is_empty()), "reactions": reactions, "filename": file["name"],
            "url": url, "file_length": file["facts"]["size"], "created_at": time(&m["created_at"]),
            "updated_at": time(&m["updated_at"]), "referral_metadata": ad, "context_metadata": answered,
        }));
    }
    let results = json!({
        "data": data, "pagination": { "limit": limit, "offset": offset, "total": found["total"] },
        "chat_info": as_chat(&info, labels.as_ref()),
    });
    done("Success get chat messages", results)
}

fn chat(ask: &Ask) -> Result<String, ApiError> {
    crate::core::address(&ask.need("chat_jid")?)
}

fn choice(ask: &Ask, name: &str) -> Result<bool, ApiError> {
    ask.flag(name).ok_or_else(|| wrong(format!("{name}: cannot be blank.")))
}

fn changed(text: &str, chat: String, name: &str, value: Value) -> Answer {
    done(text, json!({ "status": "success", "message": text, "chat_jid": chat, name: value }))
}

async fn history(ask: Ask) -> Answer {
    let (chat, count) = (chat(&ask)?, ask.number("count")?.unwrap_or(50));
    let device = ask.device()?;
    let anchor = ask.core.oldest(&device, &chat)?;
    ask.call("chats.load_history", json!({ "chat": chat, "count": count })).await?;
    let (id, at) = anchor.map(|(id, _, at)| (id, at)).unwrap_or_default();
    let results = json!({
        "status": "requested", "chat_jid": chat, "requested_count": count, "anchor_message_id": id,
        "anchor_timestamp": crate::webhook::rfc3339(at),
    });
    done("History sync requested successfully", results)
}

async fn pin(ask: Ask) -> Answer {
    let (chat, on) = (chat(&ask)?, choice(&ask, "pinned")?);
    ask.call(if on { "chats.pin" } else { "chats.unpin" }, json!({ "chat": chat })).await?;
    changed(if on { "Chat pinned" } else { "Chat unpinned" }, chat, "pinned", on.into())
}

async fn archive(ask: Ask) -> Answer {
    let (chat, on) = (chat(&ask)?, choice(&ask, "archived")?);
    ask.call(if on { "chats.archive" } else { "chats.unarchive" }, json!({ "chat": chat })).await?;
    changed(if on { "Chat archived" } else { "Chat unarchived" }, chat, "archived", on.into())
}

async fn read(ask: Ask) -> Answer {
    let (chat, on) = (chat(&ask)?, choice(&ask, "read")?);
    ask.call(if on { "chats.read" } else { "chats.unread" }, json!({ "chat": chat })).await?;
    changed(if on { "Chat marked as read" } else { "Chat marked as unread" }, chat, "read", on.into())
}

async fn disappearing(ask: Ask) -> Answer {
    let chat = chat(&ask)?;
    let seconds = ask.number("timer_seconds")?.ok_or_else(|| wrong("timer_seconds: cannot be blank."))?;
    ask.call("chats.disappearing", json!({ "chat": chat, "seconds": seconds })).await?;
    changed("Disappearing messages updated", chat, "timer_seconds", seconds.into())
}

async fn mute(ask: Ask) -> Answer {
    let (chat, on) = (chat(&ask)?, choice(&ask, "muted")?);
    let seconds = ask.number("duration_seconds")?.filter(|s| *s > 0);
    let input = json!({ "chat": chat, "seconds": seconds.filter(|_| on) });
    ask.call(if on { "chats.mute" } else { "chats.unmute" }, input).await?;
    let text = if on { "Chat muted" } else { "Chat unmuted" };
    let until = seconds.filter(|_| on).map(|s| crate::webhook::rfc3339(crate::core::now() + s));
    let results = json!({
        "status": "success", "message": text, "chat_jid": chat, "muted": on, "duration_seconds": seconds,
        "muted_until": until,
    });
    done(text, results)
}

async fn delete(ask: Ask) -> Answer {
    ask.call("chats.delete", json!({ "chat": chat(&ask)? })).await?;
    done("Chat deleted", Value::Null)
}

async fn label(ask: Ask) -> Answer {
    let (chat, label, on) = (chat(&ask)?, ask.need("label_id")?, choice(&ask, "labeled")?);
    ask.call(if on { "labels.add" } else { "labels.take" }, json!({ "label": label, "chat": chat })).await?;
    let text = if on { "Label added to chat" } else { "Label removed from chat" };
    done(text, json!({ "chat_jid": chat, "label_id": label, "labeled": on }))
}

fn as_label(l: &Value) -> Value {
    json!({ "id": l["id"], "name": l["name"], "color": l["color"].as_i64().unwrap_or(0), "type": "CUSTOM" })
}

async fn labels(ask: Ask) -> Answer {
    let all = rows(ask.call("labels.list", json!({})).await?).iter().map(as_label).collect();
    done("Success get labels", ask.page(all)?)
}

async fn save_label(ask: &Ask, id: &str, name: String, color: i64) -> Result<Value, ApiError> {
    ask.call("labels.save", json!({ "label": id, "name": name, "color": color })).await?;
    Ok(json!({ "id": id, "name": name, "color": color, "type": "CUSTOM" }))
}

async fn add_label(ask: Ask) -> Answer {
    let name = ask.need("name")?;
    // WhatsApp numbers its labels, and a new one takes the next number.
    let all = rows(ask.call("labels.list", json!({})).await?);
    let last = all.iter().filter_map(|l| word(&l["id"]).parse::<u64>().ok()).max().unwrap_or(0);
    let color = ask.number("color")?.unwrap_or(0);
    done("Label created", save_label(&ask, &(last + 1).to_string(), name, color).await?)
}

async fn change_label(ask: Ask) -> Answer {
    let id = ask.need("label_id")?;
    let all = rows(ask.call("labels.list", json!({})).await?);
    let none = || ApiError::new(404, "LABEL_NOT_FOUND", "There is no such label.");
    let old = all.iter().find(|l| l["id"] == *id).ok_or_else(none)?;
    let name = ask.text("name").unwrap_or_else(|| word(&old["name"]).to_owned());
    let color = ask.number("color")?.or(old["color"].as_i64()).unwrap_or(0);
    done("Label updated", save_label(&ask, &id, name, color).await?)
}

async fn remove_label(ask: Ask) -> Answer {
    ask.call("labels.delete", json!({ "label": ask.need("label_id")? })).await?;
    done("Label deleted", Value::Null)
}
