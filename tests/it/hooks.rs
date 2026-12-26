//! What receivers of webhooks asked for most: files inside the event, a choice of events, and nothing left untold.

use std::sync::Arc;

use axum::routing::post;
use parking_lot::Mutex;
use serde_json::{Value, json};
use wigwag::content::Content;
use wigwag::engine::{ChatChange, Inbound, LinkEvent};

use crate::automation::until;
use crate::common::Api;
use crate::content::{received, sample, words};
use crate::payloads::media;

const FRIEND_JID: &str = "6281234567890@s.whatsapp.net";
const GROUP: &str = "120363000000000001@g.us";

pub type Heard = Arc<Mutex<Vec<Value>>>;

/// A receiver that takes everything, and its address.
pub async fn receiver() -> (Heard, String) {
    let heard = Heard::default();
    let record = heard.clone();
    let app = axum::Router::new().route("/", post(async move |body: axum::Json<Value>| record.lock().push(body.0)));
    let app = app.layer(axum::extract::DefaultBodyLimit::disable());
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", socket.local_addr().unwrap());
    tokio::spawn(async { axum::serve(socket, app).await });
    (heard, url)
}

fn ids(heard: &Heard) -> Vec<String> {
    heard.lock().iter().map(|b| b["payload"]["id"].as_str().unwrap_or_default().to_owned()).collect()
}

fn photo(id: &str) -> Inbound {
    let content =
        Content::Image { file: media("image/jpeg"), caption: Some("Here".into()), view_once: false, compress: false };
    Inbound { raw: Some(sample("photo.jpg")), ..received(id, content, None) }
}

#[tokio::test]
async fn a_webhook_holds_the_file_when_asked() {
    use base64::Engine;
    let mut api = Api::linked().await;
    let ((with, url), (without, plain)) = (receiver().await, receiver().await);
    api.call("webhooks.create", json!({ "url": url, "events": ["message"], "embed_files_mb": 5 })).await;
    api.call("webhooks.create", json!({ "url": plain, "events": ["message"] })).await;
    api.whatsapp.deliver("shop", photo("P1")).await.unwrap();
    api.whatsapp.deliver("shop", received("T1", words("Hello"), None)).await.unwrap();
    until("both receivers hear both", async || with.lock().len() == 2 && without.lock().len() == 2).await;

    let (with, without) = (with.lock().clone(), without.lock().clone());
    let file = &with[0]["payload"]["file"];
    let bytes = base64::prelude::BASE64_STANDARD.decode(file["base64"].as_str().unwrap()).unwrap();
    assert_eq!((bytes, &file["mime"]), (sample("photo.jpg"), &json!("image/jpeg")));
    assert_eq!((&with[0]["payload"]["body"], &with[1]["payload"]["file"]), (&json!("Here"), &Value::Null));
    assert!(without[0]["payload"]["file"].is_null() && without[0]["payload"]["image"].is_object());
}

#[tokio::test]
async fn a_webhook_takes_only_the_chats_and_kinds_it_wants() {
    let mut api = Api::linked().await;
    let ((groups, a), (people, b), (texts, c)) = (receiver().await, receiver().await, receiver().await);
    let nowhere = json!({ "skip_direct": true, "skip_channels": true, "skip_statuses": true });
    let mut wish = nowhere;
    (wish["url"], wish["events"]) = (json!(a), json!(["message"]));
    api.call("webhooks.create", wish).await;
    api.call("webhooks.create", json!({ "url": b, "events": ["message"], "skip_groups": true, "skip_statuses": true }))
        .await;
    api.call("webhooks.create", json!({ "url": c, "events": ["message"], "kinds": ["text"] })).await;
    let at = |id: &str, chat: &str| Inbound { chat: chat.into(), ..received(id, words("Hello"), None) };
    for message in [at("GROUP", GROUP), at("STATUS", "status@broadcast"), photo("PHOTO"), at("TEXT", FRIEND_JID)] {
        api.whatsapp.deliver("shop", message).await.unwrap();
    }
    until("each hears its own", async || ids(&texts).len() == 3 && ids(&people).len() == 2 && !ids(&groups).is_empty())
        .await;
    assert_eq!(ids(&groups), ["GROUP"]);
    assert_eq!(ids(&people), ["PHOTO", "TEXT"]);
    assert_eq!(ids(&texts), ["GROUP", "STATUS", "TEXT"]);
}

#[tokio::test]
async fn own_messages_are_told_with_where_they_were_written() {
    let mut api = Api::linked().await;
    let ((heard, url), (every, all)) = (receiver().await, receiver().await);
    api.call("webhooks.create", json!({ "url": url, "events": ["message", "message.sent"] })).await;
    // A bot that answers everything it hears must not hear its own answers.
    api.call("webhooks.create", json!({ "url": all })).await;
    let sent = json!({ "to": FRIEND_JID, "text": "By a program", "metadata": { "order": 7 } });
    let sent = api.call("messages.send_text", sent).await;
    until("the program's message", async || heard.lock().len() == 1).await;
    let by_hand = Inbound { from_me: true, ..received("HAND", words("By hand"), None) };
    api.whatsapp.deliver("shop", by_hand).await.unwrap();
    api.whatsapp.deliver("shop", received("THEIRS", words("Thanks"), None)).await.unwrap();
    until("all three", async || heard.lock().len() == 3 && ids(&every).contains(&"THEIRS".to_owned())).await;
    assert!(every.lock().iter().all(|b| b["event"] != "message.sent"));

    let heard = heard.lock().clone();
    let said = |n: usize, field: &str| heard[n]["payload"][field].clone();
    assert_eq!(
        (&heard[0]["event"], said(0, "id"), said(0, "source")),
        (&json!("message.sent"), sent["id"].clone(), json!("api"))
    );
    assert_eq!((said(0, "body"), said(0, "metadata")), (json!("By a program"), json!({ "order": 7 })));
    assert_eq!((said(1, "source"), said(1, "is_from_me")), (json!("phone"), json!(true)));
    assert_eq!((said(2, "source"), said(2, "is_from_me")), (Value::Null, json!(false)));
    assert!(heard.iter().all(|b| b["device_id"] == "shop" && b["device_jid"].is_string()), "{heard:?}");
}

#[tokio::test]
async fn a_new_chat_and_every_change_of_it_are_told() {
    let mut api = Api::linked().await;
    let (heard, url) = receiver().await;
    api.call("webhooks.create", json!({ "url": url, "events": ["message", "chat.*", "contact.*"] })).await;
    api.whatsapp.deliver("shop", received("M1", words("Hello"), None)).await.unwrap();
    api.whatsapp.deliver("shop", received("M2", words("Anyone?"), None)).await.unwrap();
    let phone = |change, old| LinkEvent::Chat { chat: FRIEND_JID.into(), change, old };
    // The phone lists what is archived after linking. Nobody archived anything then.
    api.whatsapp.tell("shop", phone(ChatChange::Archived(true), true)).await;
    api.whatsapp.tell("shop", phone(ChatChange::Archived(false), false)).await;
    api.call("chats.archive", json!({ "chat": FRIEND_JID })).await;
    let data = json!({ "id": FRIEND_JID, "old_id": "6281000000000@s.whatsapp.net" });
    api.whatsapp.tell("shop", LinkEvent::Person { event: "contact.number_changed", data }).await;
    until("five events", async || heard.lock().len() == 5).await;

    let heard = heard.lock().clone();
    assert_eq!((&heard[0]["payload"]["new_chat"], &heard[1]["payload"]["new_chat"]), (&json!(true), &Value::Null));
    assert_eq!((&heard[2]["event"], &heard[2]["payload"]["archived"]), (&json!("chat.changed"), &json!(false)));
    assert_eq!((&heard[3]["payload"]["chat_id"], &heard[3]["payload"]["archived"]), (&json!(FRIEND_JID), &json!(true)));
    assert_eq!(heard[4]["event"], "contact.number_changed");
}

#[tokio::test]
async fn labels_set_here_and_new_devices_are_told() {
    let mut api = Api::linked().await;
    let (heard, url) = receiver().await;
    api.call("webhooks.create", json!({ "url": url, "events": ["label.*", "device.created"] })).await;
    api.call("labels.save", json!({ "label": "3", "name": "Paid", "color": 2 })).await;
    api.call("labels.add", json!({ "label": "3", "chat": FRIEND_JID })).await;
    api.call("devices.create", json!({ "id": "second" })).await;
    until("three events", async || heard.lock().len() == 3).await;
    let mut heard = heard.lock().clone();
    heard.sort_by_key(|b| b["event"].to_string());
    assert_eq!((&heard[0]["event"], &heard[0]["device_id"]), (&json!("device.created"), &json!("second")));
    assert_eq!((&heard[2]["event"], &heard[2]["payload"]["name"]), (&json!("label.edit"), &json!("Paid")));
    let label = &heard[1]["payload"];
    assert_eq!(
        (&label["label_id"], &label["chat_id"], &label["labeled"]),
        (&json!("3"), &json!(FRIEND_JID), &json!(true))
    );
}
