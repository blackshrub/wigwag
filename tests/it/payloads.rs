//! What the webhooks carry, compared with the fields GOWA documents for each event.
//! gowa/events.json was made from docs/webhook-payload.md of go-whatsapp-web-multidevice at commit 88ccf69
//! (MIT, copyright 2022 Aldino Kemal).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use wigwag::content::{Button, ContactCard, Content};
use wigwag::engine::{Change, Inbound, LinkEvent};
use wigwag::ops::types::{Address, AlbumSize, Facts, Media, Origin};

use crate::common::Api;
use crate::content::{received, sample, words};
use crate::people::{ring, told};

const FRIEND_JID: &str = "6281234567890@s.whatsapp.net";

/// Documented fields that our payloads do not have, each with the reason.
const NOT_OURS: [(&str, &str); 14] = [
    ("message", "poll.resolution_status"), // Votes come as `message.poll_vote`, so a bot does not take one for a text.
    ("message", "poll.selected_option_hashes"),
    ("message", "poll.selected_options"),
    ("message", "poll.version"),      // A number inside GOWA's own reader.
    ("message", "document.filename"), // `media_info.file_name` has it.
    ("message", "document.url"),      // Files have a `path` here, which downloads them.
    ("message", "image.url"),
    ("message", "template"),   // Told as `buttons`.
    ("newsletter.joined", ""), // WhatsApp Web's own list tells this, and the library does not pass it on.
    ("newsletter.left", ""),
    ("newsletter.mute", ""),
    ("device.qr", ""),  // A code links a new device. It is only given to who asks for it.
    ("label.edit", ""), // Built from WhatsApp's own events, which a simulation does not have.
    ("group.info", ""),
];

fn walk(value: &Value, at: &str, out: &mut BTreeSet<String>) {
    match value {
        Value::Object(fields) => {
            for (name, value) in fields.iter().filter(|(_, v)| !v.is_null()) {
                let path = if at.is_empty() { name.clone() } else { format!("{at}.{name}") };
                walk(value, &path, out);
                out.insert(path);
            }
        }
        Value::Array(items) => items.iter().for_each(|v| walk(v, at, out)),
        _ => {}
    }
}

fn text(value: &str) -> Option<String> {
    Some(value.into())
}

fn object(value: Value) -> serde_json::Map<String, Value> {
    value.as_object().unwrap().clone()
}

pub fn media(mime: &str) -> Media {
    let facts = Facts {
        size: 1200,
        width: Some(640),
        height: Some(480),
        sha256: text("n4bQgYhMfWWaL+qgxVrQFaO/TxsrC4Is0V1sFbDwCgg="),
        ..Facts::default()
    };
    Media { mime: text(mime), name: text("a file"), facts: Some(facts), ..Media::default() }
}

fn everything() -> Vec<Content> {
    let (caption, card) = (text("Look"), |name: &str| ContactCard {
        name: name.into(),
        phone: text("6281234567890"),
        organization: None,
        email: None,
        url: None,
        vcard: None,
    });
    vec![
        Content::Image { file: media("image/jpeg"), caption: caption.clone(), view_once: true, compress: false },
        Content::Video { file: media("video/mp4"), caption, view_once: false, compress: false },
        Content::Voice { file: media("audio/ogg"), view_once: false },
        Content::Sticker { file: media("image/webp") },
        Content::VideoNote { file: media("video/mp4") },
        serde_json::from_value(json!({ "type": "document", "file": media("application/pdf"), "caption": "Read" }))
            .unwrap(),
        Content::Contacts { contacts: vec![card("Ana")] },
        Content::Contacts { contacts: vec![card("Ana"), card("Budi")] },
        Content::Location {
            latitude: 1.5,
            longitude: 2.5,
            name: text("Shop"),
            address: text("Here"),
            url: None,
            picture: None,
        },
        serde_json::from_value(json!({ "type": "live_location", "latitude": 1.5, "longitude": 2.5 })).unwrap(),
        Content::Poll { question: "Tea?".into(), options: vec!["Yes".into(), "No".into()], choices: 1 },
        Content::Choice { id: "a".into(), text: "Tea".into(), description: text("Hot"), from: "list".into() },
        Content::Order {
            order: "77".into(),
            token: "secret".into(),
            title: text("Order"),
            text: text("Please"),
            items: Some(2),
            total_1000: Some(1_500_000),
            currency: text("IDR"),
            seller: None,
        },
        Content::Buttons {
            text: "Pick".into(),
            buttons: vec![Button::Reply { id: "a".into(), text: "A".into() }],
            title: None,
            footer: None,
            file: None,
        },
    ]
}

fn from_an_ad() -> Origin {
    Origin {
        referral: object(json!({
            "ctwa_clid": "clid", "source_url": "https://fb.me/a", "source_id": "1", "ref": "r", "source_app": "instagram",
            "source_type": "ad", "ad_title": "Tea", "ad_body": "Hot", "ad_type": "CTWA", "media_type": "IMAGE",
            "thumbnail_url": "https://a", "original_image_url": "https://b", "show_ad_attribution": true,
            "contains_auto_reply": true, "automated_greeting_message_shown": true, "greeting_message_body": "Hi",
            "click_to_whatsapp_call": true,
        })),
        conversion: object(json!({
            "conversion_source": "ctwa_ad", "conversion_data": "e30=", "entry_point_conversion_source": "ctwa_ad",
            "entry_point_conversion_app": "instagram", "entry_point_conversion_delay_seconds": 3,
        })),
        forwarded: true,
        forwarding_score: Some(2),
        expiration: Some(86_400),
        album_id: text("ALBUM"),
        album: Some(AlbumSize { expected_image_count: 2, expected_video_count: 1 }),
        quoted_body: text("Before"),
        replied_to_sender: text(FRIEND_JID),
    }
}

#[tokio::test]
async fn webhooks_carry_the_fields_gowa_documents() {
    let mut api = Api::linked().await;
    let ad = Inbound {
        origin: Some(from_an_ad()),
        reply_to: text("BEFORE"),
        mentions: vec![Address(FRIEND_JID.into()), Address("99@lid".into())],
        sender_lid: text("77@lid"),
        ..received("AD", words("Hello"), None)
    };
    api.whatsapp.deliver("shop", ad).await.unwrap();
    for (n, content) in everything().into_iter().enumerate() {
        api.whatsapp.deliver("shop", received(&format!("KIND{n}"), content, None)).await.unwrap();
    }
    let edit = Change::Edit { target: "AD".into(), content: Box::new(words("Hello again")) };
    for (id, change) in [
        ("C1", Change::Reaction { target: "AD".into(), emoji: "👍".into() }),
        ("C2", edit),
        ("C3", Change::Revoke { target: "AD".into(), by_admin: false }),
    ] {
        api.whatsapp.deliver("shop", received(id, words(""), Some(change))).await.unwrap();
    }
    api.whatsapp.tell("shop", LinkEvent::Removed { id: "KIND0".into() }).await;
    api.whatsapp.tell("shop", LinkEvent::Removed { id: "KIND0".into() }).await;

    let sent = api.call("messages.send_text", json!({ "to": "6281234567890", "text": "Hi", "wait_seconds": 5 })).await;
    let who = || FRIEND_JID.to_owned();
    let lid = || text("77@lid");
    let ids = vec![sent["id"].as_str().unwrap().to_owned()];
    for event in [
        LinkEvent::Receipt { ids, chat: who(), from: who(), lid: lid(), read: true, at: 1_700_000_000 },
        LinkEvent::Typing { chat: who(), who: who(), lid: lid(), state: "composing" },
        LinkEvent::Presence { who: who(), online: false, last_seen: Some(1_700_000_000) },
        LinkEvent::Group {
            event: "group.participants",
            data: json!({ "chat_id": "1@g.us", "type": "join", "jids": [FRIEND_JID] }),
        },
        LinkEvent::Label {
            event: "label.association",
            data: json!({ "label_id": "1", "labeled": true, "chat_id": FRIEND_JID }),
        },
        LinkEvent::Channel {
            event: "newsletter.message",
            data: json!({ "newsletter_id": "1@newsletter", "messages": [{ "server_id": 1, "forwards_count": 2 }] }),
        },
        LinkEvent::Call(wigwag::engine::CallNews { group: text("1@g.us"), ..ring("CALL", "offer") }),
        LinkEvent::Call(wigwag::engine::CallNews { reason: text("timeout"), ..ring("CALL", "terminate") }),
        LinkEvent::Restricted { until: Some(wigwag::core::now() + 60), reason: text("463") },
        LinkEvent::Offline { reason: "network".into() },
        LinkEvent::Banned { code: 101, reason: "too many people".into(), seconds: 1 },
    ] {
        api.whatsapp.tell("shop", event).await;
    }
    // The ban is over after a second, and the number comes back by itself.
    let mut back = false;
    for _ in 0..500 {
        back = api.call("devices.get", json!({})).await["state"] == "logged_in";
        if back {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(back, "the device did not connect again after the ban");
    api.whatsapp.tell("shop", LinkEvent::LoggedOut { reason: "LoggedOut".into(), code: 401, on_connect: false }).await;

    let wanted: BTreeMap<String, BTreeSet<String>> = serde_json::from_str(include_str!("gowa/events.json")).unwrap();
    let mut missing = Vec::new();
    for (event, fields) in &wanted {
        let mut had = BTreeSet::new();
        told(&mut api, event).await.iter().for_each(|payload| walk(payload, "", &mut had));
        let ours = |field: &str| {
            !NOT_OURS
                .iter()
                .any(|(e, f)| e == event && (f.is_empty() || field == *f || field.starts_with(&format!("{f}."))))
        };
        missing.extend(fields.difference(&had).filter(|f| ours(f)).map(|f| format!("{event}: {f}")));
    }
    assert!(missing.is_empty(), "fields GOWA documents and we never sent:\n{}", missing.join("\n"));
    assert_eq!(told(&mut api, "message.deleted").await.len(), 1);
}

#[tokio::test]
async fn the_path_in_a_webhook_opens_the_file() {
    let mut api = Api::linked().await;
    let photo = sample("photo.jpg");
    let content = Content::Image { file: media("image/jpeg"), caption: None, view_once: false, compress: false };
    // The writer of a message chooses its id.
    for id in ["ABC1", "../../a b"] {
        let message = Inbound { raw: Some(photo.clone()), ..received(id, content.clone(), None) };
        api.whatsapp.deliver("shop", message).await.unwrap();
    }
    let paths: Vec<Value> = told(&mut api, "message").await.iter().map(|m| m["image"].clone()).collect();
    assert_eq!(paths, ["statics/media/shop/ABC1.jpg", "statics/media/shop/%2E%2E%2F%2E%2E%2Fa%20b.jpg"]);
    for path in paths {
        let request = api.http.get(format!("{}/{}", api.base, path.as_str().unwrap()));
        let closed = request.try_clone().unwrap().send().await.unwrap();
        assert_eq!(closed.status(), 401);
        let open = request.bearer_auth("owner").send().await.unwrap();
        assert_eq!(open.status(), 200, "{path}");
        assert_eq!(open.bytes().await.unwrap(), photo);
    }
}
