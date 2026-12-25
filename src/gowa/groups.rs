//! `/group/*` and `/newsletter/*`.

use axum::http::header;
use axum::response::IntoResponse;
use serde_json::{Map, Value, json};

use super::{Answer, Ask, Reply, Route, done, routes, rows, time, word, wrong};
use crate::core::ApiError;

pub(super) fn routes() -> Vec<Route> {
    routes! {
        GET "/group/info" info;
        POST "/group" create;
        GET "/group/participants" participants;
        POST "/group/participants" add;
        GET "/group/participants/export" export;
        POST "/group/participants/remove" remove;
        POST "/group/participants/promote" promote;
        POST "/group/participants/demote" demote;
        POST "/group/join-with-link" join;
        GET "/group/info-from-link" preview;
        GET "/group/participant-requests" requests;
        POST "/group/participant-requests/approve" approve;
        POST "/group/participant-requests/reject" reject;
        POST "/group/leave" leave;
        POST "/group/photo" photo;
        POST "/group/name" rename;
        POST "/group/locked" locked;
        POST "/group/member-add-mode" member_add_mode;
        POST "/group/join-approval" join_approval;
        POST "/group/announce" announce;
        POST "/group/topic" topic;
        GET "/group/invite-link" invite;
        POST "/newsletter/follow" follow;
        POST "/newsletter/unfollow" unfollow;
        POST "/newsletter/create" create_channel;
        POST "/newsletter/mute" mute;
        POST "/newsletter/unmute" unmute;
        GET "/newsletter/info" channel_info;
        GET "/newsletter/directory" directory;
        GET "/newsletter/messages" channel_messages;
        GET "/newsletter/message-updates" channel_counts;
        GET "/newsletter/live-updates" live;
        POST "/newsletter/live-updates" follow_live;
        DELETE "/newsletter/live-updates" stop_live;
        GET "/newsletter/messages/{server_id}/download" channel_file;
    }
}

fn group(ask: &Ask) -> Result<Value, ApiError> {
    Ok(json!({ "group": ask.need("group_id")? }))
}

fn with(mut input: Value, name: &str, value: impl Into<Value>) -> Value {
    input[name] = value.into();
    input
}

fn boss(role: &Value) -> bool {
    matches!(word(role), "admin" | "owner")
}

fn person(ask: &Ask, device: &str, p: &Value) -> Value {
    let id = word(&p["id"]);
    let known = |id: &str| ask.core.name_of(device, id);
    let name = p["phone"].as_str().and_then(known).or_else(|| known(id)).unwrap_or_default();
    json!({
        "jid": id, "phone_number": word(&p["phone"]), "lid": word(&p["lid"]), "display_name": name,
        "is_admin": boss(&p["role"]), "is_super_admin": p["role"] == "owner",
    })
}

fn people(ask: &Ask, group: &Value) -> Result<Vec<Value>, ApiError> {
    let device = ask.device()?;
    Ok(group["participants"].as_array().into_iter().flatten().map(|p| person(ask, &device, p)).collect())
}

async fn info(ask: Ask) -> Answer {
    let g = ask.call("groups.get", group(&ask)?).await?;
    let all = g["participants"].as_array().map_or(&[][..], Vec::as_slice);
    let (s, timer) = (&g["settings"], g["settings"]["disappearing_seconds"].as_i64().unwrap_or(0));
    let owner = all.iter().find(|p| p["id"] == g["owner"]).map(|p| p["phone"].clone());
    let results = json!({
        "jid": g["id"], "name": word(&g["name"]), "topic": word(&g["description"]),
        "topic_deleted": !g["description"].is_string(), "owner_jid": word(&g["owner"]), "owner_pn": owner,
        "created_at": time(&g["created_at"]).as_str().unwrap_or_default(),
        "participant_count": g["participant_count"].as_u64().unwrap_or(all.len() as u64),
        "admin_count": all.iter().filter(|p| boss(&p["role"])).count(),
        "is_locked": s["only_admins_edit"], "is_announce": s["only_admins_send"], "is_ephemeral": timer > 0,
        "disappearing_timer": timer, "is_join_approval_required": s["approve_members"],
        "member_add_mode": s["members_can_add"].as_bool().map(|on| if on { "all_member_add" } else { "admin_add" }),
        "is_parent": g["is_community"], "linked_parent_jid": word(&g["community"]), "is_incognito": false,
        "name_set_at": time(&g["named_at"]), "topic_set_at": time(&g["described_at"]),
        "creator_country_code": g["creator_country"], "is_default_sub_group": g["is_announcement_group"] == true,
        "is_suspended": g["suspended"] == true, "addressing_mode": if g["hides_numbers"] == true { "lid" } else { "pn" },
    });
    done("Success get group info", results)
}

async fn create(ask: Ask) -> Answer {
    let input = json!({ "name": ask.need("title")?, "participants": ask.list("participants") });
    let made = ask.call("groups.create", input).await?;
    let id = word(&made["id"]);
    done(format!("Success created group with id {id}"), json!({ "group_id": id }))
}

async fn participants(ask: Ask) -> Answer {
    let g = ask.call("groups.get", group(&ask)?).await?;
    let mut results = ask.page(people(&ask, &g)?)?;
    (results["group_id"], results["name"]) = (g["id"].clone(), word(&g["name"]).into());
    done("Success getting group participants", results)
}

/// One line of a CSV file. A cell that a spreadsheet would run as a formula is made plain text.
fn csv(cells: [&str; 5]) -> String {
    let cell = |c: &str| {
        let guarded = if c.starts_with(['=', '+', '-', '@', '\t']) { format!("'{c}") } else { c.to_owned() };
        if guarded.contains([',', '"', '\n', '\r']) {
            return format!("\"{}\"", guarded.replace('"', "\"\""));
        }
        guarded
    };
    cells.map(cell).join(",") + "\n"
}

async fn export(ask: Ask) -> Answer {
    let g = ask.call("groups.get", group(&ask)?).await?;
    let mut text = csv(["participant_jid", "phone_number", "lid", "display_name", "role"]);
    for p in people(&ask, &g)? {
        let role = match (p["is_super_admin"] == true, p["is_admin"] == true) {
            (true, _) => "super_admin",
            (_, true) => "admin",
            _ => "member",
        };
        let cells = ["jid", "phone_number", "lid", "display_name"].map(|field| word(&p[field]));
        text.push_str(&csv([cells[0], cells[1], cells[2], cells[3], role]));
    }
    let name = format!("attachment; filename=\"group-{}-participants.csv\"", word(&g["id"]).replace('@', "_"));
    let headers = [(header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()), (header::CONTENT_DISPOSITION, name)];
    Ok(Reply::Raw((headers, text).into_response()))
}

/// Changes the participants and tells about each one what happened.
async fn change(ask: &Ask, op: &str, what: &str) -> Result<(Vec<Value>, Vec<Value>), ApiError> {
    let people = ask.list("participants");
    if people.is_empty() {
        return Err(wrong("participants: cannot be blank."));
    }
    let changes = rows(ask.call(op, with(group(ask)?, "participants", people)).await?);
    let one = |c: &Value| {
        let ok = c["ok"] == true;
        let text = if ok { format!("Participant {what}") } else { word(&c["error"]).to_owned() };
        json!({ "participant": c["id"], "status": if ok { "success" } else { "error" }, "message": text })
    };
    let told = changes.iter().map(one).collect();
    Ok((changes, told))
}

async fn add(ask: Ask) -> Answer {
    let (changes, mut told) = change(&ask, "groups.add", "added").await?;
    let invited = changes.iter().any(|c| c["invite_code"].is_string()) && ask.is("send_invite");
    let name =
        if invited { word(&ask.call("groups.get", group(&ask)?).await?["name"]).to_owned() } else { String::new() };
    for (change, told) in changes.iter().zip(&mut told) {
        // Someone who lets only contacts add them can still be sent an invitation.
        let Some(code) = change["invite_code"].as_str() else { continue };
        if !ask.is("send_invite") {
            told["add_request"] = json!({ "invite_sent": false });
            continue;
        }
        let input = json!({
            "type": "group_invite", "to": change["id"], "group": ask.need("group_id")?, "code": code, "name": name,
            "expires_at": change["invite_expires_at"], "caption": ask.text("invite_caption"), "wait_seconds": 20,
        });
        told["add_request"] = match ask.call("messages.send", input).await {
            Ok(m) if m["state"] == "failed" => json!({ "invite_sent": false, "invite_error": m["error"] }),
            Ok(m) => json!({ "invite_sent": true, "invite_message_id": m["id"] }),
            Err(e) => json!({ "invite_sent": false, "invite_error": e.message }),
        };
    }
    done("Success add participants", told.into())
}

async fn remove(ask: Ask) -> Answer {
    done("Success delete participants", change(&ask, "groups.remove", "removed").await?.1.into())
}

async fn promote(ask: Ask) -> Answer {
    done("Success promote participants", change(&ask, "groups.promote", "promoted").await?.1.into())
}

async fn demote(ask: Ask) -> Answer {
    done("Success demote participants", change(&ask, "groups.demote", "demoted").await?.1.into())
}

async fn approve(ask: Ask) -> Answer {
    done("Success approve requested participants", change(&ask, "groups.approve", "approved").await?.1.into())
}

async fn reject(ask: Ask) -> Answer {
    done("Success reject requested participants", change(&ask, "groups.reject", "rejected").await?.1.into())
}

async fn requests(ask: Ask) -> Answer {
    let device = ask.device()?;
    let one = |r: &Value| {
        let id = word(&r["id"]);
        let phone = if id.ends_with("@s.whatsapp.net") { id } else { "" };
        let name = ask.core.name_of(&device, id).unwrap_or_default();
        json!({ "jid": id, "phone_number": phone, "display_name": name, "requested_at": time(&r["requested_at"]) })
    };
    let all = rows(ask.call("groups.requests", group(&ask)?).await?).iter().map(one).collect();
    done("Success getting list requested participants", ask.page(all)?)
}

async fn join(ask: Ask) -> Answer {
    let joined = ask.call("groups.join", json!({ "invite": ask.need("link")? })).await?;
    done("Success joined group", json!({ "group_id": joined["group"], "waiting": joined["waiting"] }))
}

async fn preview(ask: Ask) -> Answer {
    let g = ask.call("groups.preview", json!({ "invite": ask.need("link")? })).await?;
    let (s, about) = (&g["settings"], word(&g["description"]));
    let results = json!({
        "group_id": g["id"], "name": word(&g["name"]), "topic": about, "description": about,
        "created_at": time(&g["created_at"]), "participant_count": g["participant_count"],
        "is_locked": s["only_admins_edit"], "is_announce": s["only_admins_send"],
        "is_ephemeral": s["disappearing_seconds"].as_i64().unwrap_or(0) > 0,
    });
    done("Success get group info from link", results)
}

async fn leave(ask: Ask) -> Answer {
    ask.call("groups.leave", group(&ask)?).await?;
    done("Success leave group", Value::Null)
}

/// Without a photo the picture goes away, as in GOWA.
async fn photo(ask: Ask) -> Answer {
    let input = group(&ask)?;
    let Some(picture) = ask.file("photo") else {
        ask.call("groups.remove_picture", input).await?;
        let text = "Group photo removed";
        return done(text, json!({ "picture_id": "", "message": text }));
    };
    ask.call("groups.set_picture", with(input.clone(), "picture", picture)).await?;
    let now = ask.call("groups.picture", input).await?;
    let text = "Group photo updated";
    done(text, json!({ "picture_id": word(&now["id"]), "message": text }))
}

async fn rename(ask: Ask) -> Answer {
    ask.call("groups.rename", with(group(&ask)?, "name", ask.need("name")?)).await?;
    done("Success update group name", Value::Null)
}

async fn topic(ask: Ask) -> Answer {
    let text = ask.text("topic").unwrap_or_default();
    ask.call("groups.describe", with(group(&ask)?, "description", text)).await?;
    done("Success update group topic", Value::Null)
}

async fn set(ask: &Ask, setting: &str, value: bool) -> Result<(), ApiError> {
    ask.call("groups.settings", with(group(ask)?, setting, value)).await.map(drop)
}

fn on(ask: &Ask, name: &str) -> Result<bool, ApiError> {
    ask.flag(name).ok_or_else(|| wrong(format!("{name}: cannot be blank.")))
}

async fn locked(ask: Ask) -> Answer {
    set(&ask, "only_admins_edit", on(&ask, "locked")?).await?;
    done("Group locked status updated", Value::Null)
}

async fn announce(ask: Ask) -> Answer {
    set(&ask, "only_admins_send", on(&ask, "announce")?).await?;
    done("Group announce status updated", Value::Null)
}

async fn join_approval(ask: Ask) -> Answer {
    set(&ask, "approve_members", on(&ask, "join_approval")?).await?;
    done("Group join approval updated", Value::Null)
}

async fn member_add_mode(ask: Ask) -> Answer {
    let everyone = match ask.need("member_add_mode")?.as_str() {
        "all_member_add" => true,
        "admin_add" => false,
        _ => return Err(wrong("member_add_mode: must be one of admin_add, all_member_add.")),
    };
    set(&ask, "members_can_add", everyone).await?;
    done("Group member add mode updated", Value::Null)
}

async fn invite(ask: Ask) -> Answer {
    let op = if ask.is("reset") { "groups.reset_invite" } else { "groups.invite" };
    let made = ask.call(op, group(&ask)?).await?;
    let results = json!({ "invite_link": made["link"], "group_id": ask.need("group_id")? });
    done("Success get group invite link", results)
}

pub(super) async fn mine(ask: Ask) -> Answer {
    let mut all = rows(ask.call("groups.list", json!({ "details": true })).await?);
    if let Some(words) = ask.text("search").map(|s| s.to_lowercase()) {
        all.retain(|g| word(&g["name"]).to_lowercase().contains(&words));
    }
    let with_people = ask.is("participants");
    let mut data = Vec::new();
    for g in &all {
        let count = g["participants"].as_array().map_or(0, Vec::len);
        data.push(json!({
            "jid": g["id"], "name": word(&g["name"]), "created_at": time(&g["created_at"]).as_str().unwrap_or_default(),
            "participant_count": g["participant_count"].as_u64().unwrap_or(count as u64),
            "participants": if with_people { people(&ask, g)?.into() } else { Value::Null },
        }));
    }
    done("Success get list groups", ask.page(data)?)
}

/// A channel the way WhatsApp's own answer has it, which is what GOWA passes on.
fn as_channel(c: &Value) -> Value {
    let part = |text: &Value| json!({ "text": word(text), "id": "", "update_time": "" });
    let picture = json!({ "url": word(&c["picture_url"]), "id": "", "type": "IMAGE", "direct_path": "", "hash": "" });
    let invite = word(&c["link"]).rsplit('/').next().unwrap_or_default();
    json!({
        "id": c["id"], "state": { "type": c["state"] },
        "thread_metadata": {
            "creation_time": c["created_at"].as_u64().unwrap_or(0).to_string(), "invite": invite,
            "name": part(&c["name"]), "description": part(&c["description"]),
            "subscribers_count": c["followers"].as_u64().unwrap_or(0).to_string(),
            "verification": if c["verified"] == true { "verified" } else { "unverified" },
            "picture": picture, "preview": picture, "settings": { "reaction_codes": { "value": "all" } },
        },
        "viewer_metadata": {
            "mute": if c["muted"] == true { "on" } else { "off" }, "role": c["role"].as_str().unwrap_or("guest"),
        },
    })
}

fn channel(ask: &Ask) -> Result<Value, ApiError> {
    Ok(json!({ "channel": ask.need("newsletter_id")? }))
}

pub(super) async fn channels(ask: Ask) -> Answer {
    let all = rows(ask.call("channels.list", json!({})).await?).iter().map(as_channel).collect();
    done("Success get list newsletter", ask.page(all)?)
}

async fn follow(ask: Ask) -> Answer {
    ask.call("channels.follow", channel(&ask)?).await?;
    done("Success follow newsletter", Value::Null)
}

async fn unfollow(ask: Ask) -> Answer {
    ask.call("channels.unfollow", channel(&ask)?).await?;
    done("Success unfollow newsletter", Value::Null)
}

async fn create_channel(ask: Ask) -> Answer {
    let input = json!({ "name": ask.need("name")?, "description": ask.text("description") });
    done("Success create newsletter", as_channel(&ask.call("channels.create", input).await?))
}

async fn mute(ask: Ask) -> Answer {
    ask.call("channels.mute", channel(&ask)?).await?;
    done("Success mute newsletter", Value::Null)
}

async fn unmute(ask: Ask) -> Answer {
    ask.call("channels.unmute", channel(&ask)?).await?;
    done("Success unmute newsletter", Value::Null)
}

async fn channel_info(ask: Ask) -> Answer {
    let found = match ask.text("invite") {
        Some(invite) => ask.call("channels.preview", json!({ "invite": invite })).await?,
        None => ask.call("channels.get", channel(&ask)?).await?,
    };
    done("Success get newsletter info", as_channel(&found))
}

async fn directory(ask: Ask) -> Answer {
    let lower = |list: Vec<String>| list.iter().map(|c| c.to_lowercase()).collect::<Vec<_>>();
    let input = json!({
        "query": ask.text("search_text"), "view": ask.text("view").map(|v| v.to_lowercase()),
        "countries": ask.list("country_codes"), "categories": lower(ask.list("categories")),
        "limit": ask.number("limit")?, "after": ask.text("cursor"),
    });
    let found = ask.call("channels.directory", input).await?;
    let data: Vec<Value> = found["channels"].as_array().into_iter().flatten().map(as_channel).collect();
    let results = json!({ "data": data, "next_cursor": found["next"], "has_more": found["next"].is_string() });
    done("Success search newsletter directory", results)
}

fn as_messages(list: Value) -> Vec<Value> {
    let one = |m: Value| {
        let counts: Map<String, Value> = m["reactions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| (word(&r["name"]).to_owned(), r["count"].clone()))
            .collect();
        json!({
            "server_id": m["server_id"], "message_id": m["id"], "type": m["kind"], "timestamp": time(&m["timestamp"]),
            "views_count": m["views"], "forwards_count": m["forwards"], "reaction_counts": counts, "text": m["text"],
        })
    };
    rows(list).into_iter().map(one).collect()
}

fn server_id(m: &Value) -> Option<u64> {
    m["server_id"].as_u64()
}

async fn channel_messages(ask: Ask) -> Answer {
    let count = ask.number("count")?.unwrap_or(50).clamp(1, 100);
    let input = with(with(channel(&ask)?, "limit", count), "before", ask.number("before")?);
    let data = as_messages(ask.call("channels.messages", input).await?);
    let next = (data.len() as i64 >= count).then(|| data.iter().filter_map(server_id).min()).flatten();
    done("Success get newsletter messages", json!({ "data": data, "next_before": next }))
}

async fn channel_counts(ask: Ask) -> Answer {
    let after = ask.number("after")?.ok_or_else(|| wrong("after: cannot be blank."))?;
    let count = ask.number("count")?.unwrap_or(50).clamp(1, 100);
    let input = with(with(channel(&ask)?, "after", after), "limit", count);
    let data = as_messages(ask.call("channels.counts", with(input, "since", ask.number("since")?)).await?);
    let next = (data.len() as i64 >= count).then(|| data.iter().filter_map(server_id).max()).flatten();
    done("Success get newsletter message updates", json!({ "data": data, "next_after": next }))
}

fn as_live(l: &Value) -> Value {
    let (renewed, next) = (l["renewed_at"].as_i64(), l["renews_at"].as_i64().unwrap_or(0));
    json!({
        "newsletter_id": l["channel"], "duration_seconds": renewed.map(|at| (next - at).max(0)),
        "expires_at": time(&l["renews_at"]), "renewed_at": time(&l["renewed_at"]), "last_error": l["error"],
    })
}

async fn live(ask: Ask) -> Answer {
    let all = rows(ask.call("channels.live_list", json!({})).await?).iter().map(as_live).collect();
    done("Success list newsletter live updates", ask.page(all)?)
}

async fn follow_live(ask: Ask) -> Answer {
    let made = ask.call("channels.live", channel(&ask)?).await?;
    done("Success subscribe newsletter live updates", as_live(&made))
}

async fn stop_live(ask: Ask) -> Answer {
    ask.call("channels.live_stop", channel(&ask)?).await?;
    done("Success unsubscribe newsletter live updates", Value::Null)
}

async fn channel_file(ask: Ask) -> Answer {
    let id = ask.number("server_id")?.ok_or_else(|| wrong("server_id: cannot be blank."))?;
    let file = ask.call("channels.file", with(channel(&ask)?, "server_id", id)).await?;
    let (path, mime) = (word(&file["url"]), word(&file["mime"]));
    let kind = match mime.split('/').next().unwrap_or_default() {
        "image" if mime == "image/webp" => "sticker",
        kind @ ("image" | "video" | "audio") => kind,
        _ => "document",
    };
    let results = json!({
        "server_id": id, "message_id": "", "status": "Media downloaded", "media_type": kind, "mime_type": mime,
        "filename": file["name"].as_str().unwrap_or(word(&file["id"])), "file_path": path.trim_start_matches('/'),
        "file_url": format!("{}{path}", ask.base), "file_size": file["size"],
    });
    done("Success download newsletter media", results)
}
