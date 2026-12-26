//! What goes wrong with one message, one number or one request stays there.

use std::time::Duration;

use serde_json::{Value, json};
use wigwag::content::Content;
use wigwag::engine::{Change, Inbound, LinkEvent};

use crate::common::Api;

const FRIEND: &str = "6289876543210@s.whatsapp.net";

fn letter(id: &str, text: &str) -> Inbound {
    Inbound {
        id: id.into(),
        chat: FRIEND.into(),
        sender: FRIEND.into(),
        from_me: false,
        name: "Ayu".into(),
        content: Content::Text { text: text.into(), link_preview: false },
        change: None,
        reply_to: None,
        mentions: Vec::new(),
        sender_lid: None,
        origin: None,
        raw: None,
        at: wigwag::core::now(),
    }
}

fn events(api: &Api, name: &str) -> Vec<Value> {
    let all = api.core.events_after(0, 1000).unwrap();
    all.into_iter().filter(|e| e.event == name).map(|e| e.data).collect()
}

async fn until(api: &mut Api, id: &str, state: &str) -> Value {
    for _ in 0..500 {
        let message = api.call("messages.get", json!({ "id": id })).await;
        if message["state"] == state {
            return message;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{id} never became {state}");
}

#[tokio::test]
async fn a_message_that_breaks_the_reader_holds_up_nobody() {
    let mut api = Api::linked().await;
    let whatsapp = api.whatsapp.clone();
    whatsapp.breaks.lock().insert("POLL".into());
    let vote = Change::Vote { target: "POLL".into(), sealed: vec![0], nonce: Vec::new() };
    whatsapp.deliver("shop", letter("POLL", "Lunch?")).await.unwrap();
    // WhatsApp counts it as delivered. Otherwise it would come again with every new connection.
    whatsapp.deliver("shop", Inbound { change: Some(vote), ..letter("BAD", "") }).await.unwrap();
    whatsapp.deliver("shop", letter("GOOD", "Still there?")).await.unwrap();

    let bad = api.call("messages.get", json!({ "id": "BAD" })).await;
    assert_eq!((&bad["kind"], &bad["content"]["reason"]), (&json!("unreadable"), &json!("fault")), "{bad}");
    assert_eq!(api.call("messages.get", json!({ "id": "GOOD" })).await["text"], "Still there?");
    let sent = api.call("messages.send_text", json!({ "to": "6289876543210", "text": "Yes" })).await;
    until(&mut api, sent["id"].as_str().unwrap(), "delivered").await;
}

#[tokio::test]
async fn a_message_that_cannot_be_sent_does_not_stop_the_queue() {
    let mut api = Api::linked().await;
    api.whatsapp.breaks.lock().insert(FRIEND.into());
    let bad = api.call("messages.send_text", json!({ "to": "6289876543210", "text": "One" })).await;
    let bad = until(&mut api, bad["id"].as_str().unwrap(), "failed").await;
    assert_eq!(bad["error_code"], "FAULT", "{bad}");
    api.whatsapp.breaks.lock().clear();
    let good = api.call("messages.send_text", json!({ "to": "6289876543210", "text": "Two" })).await;
    until(&mut api, good["id"].as_str().unwrap(), "delivered").await;
}

#[tokio::test]
async fn a_request_that_breaks_gets_an_answer() {
    let api = Api::linked().await;
    api.whatsapp.breaks.lock().insert("act".into());
    let (status, answer) = api
        .ask("owner", "POST", "/v1/devices/shop/groups", json!({ "name": "A", "participants": ["6281234567"] }))
        .await;
    assert_eq!((status, &answer["error"]["code"]), (500, &json!("FAULT")), "{answer}");
    assert_eq!(api.ask("owner", "GET", "/v1/devices", Value::Null).await.0, 200);
}

#[tokio::test]
async fn a_broken_connection_is_made_anew_and_the_other_number_never_notices() {
    let mut api = Api::linked().await;
    api.whatsapp.tell("shop", LinkEvent::Broken).await;
    api.whatsapp.tell("shop", LinkEvent::Broken).await;
    let mut left = Vec::new();
    for _ in 0..800 {
        left = events(&api, "device.disconnected");
        if !left.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(left.first().map(|e| e["reason"].clone()), Some(json!("fault")));
    for _ in 0..500 {
        if api.call("devices.get", json!({})).await["state"] == "logged_in" {
            assert_eq!(events(&api, "device.disconnected").len(), 1);
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the device did not come back");
}

#[tokio::test]
async fn words_that_come_later_take_their_place() {
    let mut api = Api::linked().await;
    let whatsapp = api.whatsapp.clone();
    whatsapp.deliver("shop", letter("A", "Hello")).await.unwrap();
    let lost = letter("B", "").unreadable("waiting");
    whatsapp.deliver("shop", lost.clone()).await.unwrap();
    whatsapp.deliver("shop", lost).await.unwrap();
    whatsapp.deliver("shop", letter("C", "Are you there?")).await.unwrap();

    let told = events(&api, "message.unreadable");
    assert_eq!((told.len(), &told[0]["reason"], &told[0]["id"]), (1, &json!("waiting"), &json!("B")));
    assert_eq!(told[0]["chat_id"], FRIEND);
    let metrics = api.ask("owner", "GET", "/v1/server/metrics", Value::Null).await.1;
    assert_eq!((&metrics["devices"][0]["unreadable"], &metrics["devices"][0]["received"]), (&json!(1), &json!(2)));
    let refused = api.ask("owner", "POST", "/v1/devices/shop/messages/B/forward", json!({ "to": ["6281234"] })).await;
    assert!(refused.0 >= 400, "{refused:?}");

    whatsapp.deliver("shop", letter("B", "I need help")).await.unwrap();
    let all = api.call("messages.list", json!({})).await;
    let texts: Vec<_> = all["messages"].as_array().unwrap().iter().map(|m| m["text"].as_str().unwrap()).collect();
    assert!(
        texts == ["Hello", "I need help", "Are you there?"] || texts == ["Are you there?", "I need help", "Hello"],
        "{texts:?}"
    );
    assert_eq!(events(&api, "message").len(), 3);
    let chats = api.call("chats.list", json!({})).await;
    let chat = chats["chats"].as_array().or(chats.as_array()).unwrap()[0].clone();
    assert_eq!(chat["unread"], 3, "{chat}");

    // Words that are here are never replaced by nothing.
    whatsapp.deliver("shop", letter("C", "").unreadable("waiting")).await.unwrap();
    assert_eq!(api.call("messages.get", json!({ "id": "C" })).await["text"], "Are you there?");
}
