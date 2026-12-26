//! What is in a received message, under the names GOWA's webhooks use. Our own `content` is next to it.

use serde_json::{Map, Value, json};

use crate::content::{Button, Content};
use crate::engine::Inbound;
use crate::ops::types::{Media, Origin};

use super::known;

/// Where a client fetches the file. It is taken from WhatsApp the first time somebody asks for it.
pub fn file_path(device: &str, id: &str, mime: Option<&str>) -> String {
    let ending = crate::convert::extension(mime.unwrap_or_default());
    // The sender chooses the id, so it may hold anything.
    let safe = |b: u8| b.is_ascii_alphanumeric() || b"-_".contains(&b);
    let id: String =
        id.bytes().map(|b| if safe(b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect();
    format!("statics/media/{device}/{id}.{ending}")
}

fn hashed(option: &str) -> Value {
    json!({ "name": option, "hash": hash(option) })
}

fn hash(option: &str) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(option.as_bytes()))
}

fn media_info(m: &Media, voice: bool, gif: bool) -> Value {
    let facts = m.facts.as_ref();
    let shown = |size: Option<u32>| size.filter(|s| *s > 0);
    json!({
        "mime_type": m.mime, "file_name": m.name, "file_length": facts.map(|f| f.size).filter(|s| *s > 0),
        "width": shown(facts.and_then(|f| f.width)), "height": shown(facts.and_then(|f| f.height)),
        "seconds": shown(facts.and_then(|f| f.seconds)), "ptt": voice.then_some(true),
        "is_animated": facts.is_some_and(|f| f.animated).then_some(true), "gif_playback": gif.then_some(true),
        "file_sha256": facts.and_then(|f| f.sha256.as_ref()),
    })
}

fn button(b: &Button) -> Value {
    match b {
        Button::Reply { id, text } => json!({ "type": "quick_reply", "text": text, "id": id }),
        Button::Url { text, url } => json!({ "type": "url", "text": text, "url": url }),
        Button::Call { text, phone } => json!({ "type": "call", "text": text, "phone_number": phone }),
        Button::Copy { text, code } => json!({ "type": "copy", "text": text, "code": code }),
    }
}

/// The parts of a payload that say what is in the message. Nothing is null.
pub fn parts(device: &str, m: &Inbound) -> Map<String, Value> {
    let mut out = Map::new();
    let mut put = |name: &str, value: Value| {
        out.insert(name.into(), value);
    };
    let file = |media: &Media, caption: Option<&String>| {
        let path = file_path(device, &m.id, media.mime.as_deref());
        caption.filter(|c| !c.is_empty()).map_or_else(|| json!(path), |c| json!({ "path": path, "caption": c }))
    };
    let mut once = false;
    match &m.content {
        Content::Image { file: f, caption, view_once, .. } => {
            put("image", file(f, caption.as_ref()));
            once = *view_once;
        }
        Content::Video { file: f, caption, view_once, .. } => {
            put("video", file(f, caption.as_ref()));
            once = *view_once;
        }
        Content::Gif { file: f, caption, .. } => put("video", file(f, caption.as_ref())),
        Content::VideoNote { file: f } => put("video_note", file(f, None)),
        Content::Voice { file: f, view_once } => {
            put("audio", file(f, None));
            once = *view_once;
        }
        Content::Audio { file: f } => put("audio", file(f, None)),
        Content::Document { file: f, caption, .. } => put("document", file(f, caption.as_ref())),
        Content::Sticker { file: f } => put("sticker", file(f, None)),
        Content::Location { latitude, longitude, name, address, url, .. } => put(
            "location",
            known(
                json!({ "latitude": latitude, "longitude": longitude, "name": name, "address": address, "url": url }),
            ),
        ),
        Content::LiveLocation { latitude, longitude, caption, .. } => {
            put("live_location", known(json!({ "latitude": latitude, "longitude": longitude, "caption": caption })));
        }
        Content::Contacts { contacts } => {
            let mut cards: Vec<Value> = contacts
                .iter()
                .map(|c| {
                    known(json!({
                        "display_name": c.name, "vcard": c.vcard(),
                        "phone_number": c.phone.as_ref().map(|p| format!("+{}", p.trim_start_matches('+'))),
                    }))
                })
                .collect();
            if let [_] = &cards[..] {
                put("contact", cards.remove(0));
            } else {
                put("contacts_array", cards.into());
            }
        }
        Content::Poll { question, options, choices } => {
            put(
                "poll",
                json!({
                    "type": "creation", "poll_id": m.id, "question": question, "selectable_options_count": choices,
                    "options": options.iter().map(|o| hashed(o)).collect::<Vec<_>>(),
                }),
            );
        }
        Content::List { text, button, sections, title, footer } => put(
            "list",
            known(json!({
                "title": title.as_ref().unwrap_or(text), "description": text, "button_text": button,
                "footer_text": footer, "list_type": 1, "sections": sections,
            })),
        ),
        Content::Buttons { text, buttons, title, footer, .. } => {
            let all: Vec<Value> = buttons.iter().map(button).collect();
            put("buttons", known(json!({ "title": title, "body": text, "footer": footer, "buttons": all })));
        }
        Content::Product { owner, product_id, title, description, currency, price, url, .. } => put(
            "product",
            known(json!({
                "product_id": product_id, "title": title, "description": description, "currency_code": currency,
                "price_amount_1000": price.map(|p| (p * 1000.0).round() as i64), "url": url,
                "business_owner_jid": owner,
            })),
        ),
        Content::Choice { id, text, description, from } => {
            let kind = if from == "list" { "list" } else { "button" };
            let about = json!({ "kind": from, "text": text, "description": description, "selected_id": id });
            put("selection", known(about));
            put(
                "interactive_reply",
                known(json!({ "kind": kind, "id": id, "title": text, "description": description })),
            );
        }
        Content::Order { order, token, title, text, items, total_1000, currency, seller } => put(
            "order",
            known(json!({
                "order_id": order, "token": token, "title": title, "message": text, "item_count": items,
                "total_amount_1000": total_1000, "currency": currency, "seller_jid": seller,
            })),
        ),
        _ => {}
    }
    if let Some(media) = m.content.file() {
        let (voice, gif) = (matches!(m.content, Content::Voice { .. }), matches!(m.content, Content::Gif { .. }));
        if !matches!(m.content, Content::Link { .. } | Content::Buttons { .. } | Content::Product { .. }) {
            put("media_info", known(media_info(media, voice, gif)));
        }
    }
    if once {
        put("view_once", true.into());
    }
    if let Some(origin) = &m.origin
        && let Ok(Value::Object(origin)) = serde_json::to_value(Origin::clone(origin))
    {
        out.extend(origin);
    }
    out
}

/// What was picked in a poll, as GOWA tells it.
pub fn vote(poll: &str, question: Option<&str>, options: &[String], picked: &[String]) -> (String, Value) {
    let text =
        if picked.is_empty() { "Poll vote cleared".to_owned() } else { format!("Poll vote: {}", picked.join(", ")) };
    let about = json!({
        "type": "vote", "poll_id": poll, "question": question, "selected_options": picked,
        "options": options.iter().map(|o| hashed(o)).collect::<Vec<_>>(),
        "selected_option_hashes": picked.iter().map(|o| hash(o)).collect::<Vec<_>>(), "resolution_status": "resolved",
    });
    (text, known(about))
}
