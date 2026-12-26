//! How a number is doing, in words, and a connection that looks alive and is dead.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{Value, json};
use wigwag::core::now;
use wigwag::engine::LinkEvent;
use wigwag::engine::fake::Fake;
use wigwag::ops::types::{NewChatLimit, NewChatWarning};

use crate::common::Api;
use crate::content::{received, words};
use crate::people;

fn about<'a>(health: &'a Value, what: &str) -> &'a Value {
    health["facts"].as_array().unwrap().iter().find(|f| f["about"] == what).unwrap_or(&Value::Null)
}

/// Waits until an event was told this many times.
async fn until_told(api: &mut Api, event: &str, times: usize) {
    for _ in 0..300 {
        if people::told(api, event).await.len() >= times {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{event} was not told {times} times");
}

/// Answers have a second to come instead of thirty.
async fn quick() -> Api {
    Api::set(Arc::new(Fake::default()), |s| s.answer_within = 1).await.link().await
}

/// One call to every operation of this area.
pub async fn every_operation(api: &mut Api) {
    let test = api.call("devices.test", json!({})).await;
    assert_eq!((&test["ok"], &test["reconnected"]), (&json!(true), &json!(false)));
    let health = api.call("devices.health", json!({})).await;
    assert_eq!(about(&health, "self_test")["state"], "good", "{health}");
}

#[tokio::test]
async fn a_number_says_how_it_is_doing() {
    let mut api = Api::start().await;
    api.call("devices.create", json!({ "id": "shop" })).await;
    let new = api.call("devices.health", json!({})).await;
    assert_eq!((&new["state"], &new["summary"]), (&json!("stopped"), &json!("No phone is linked yet.")));

    let mut api = Api::linked().await;
    // The number is online a moment before the event of it is stored.
    let mut good = api.call("devices.health", json!({})).await;
    while about(&good, "connection")["at"].is_null() {
        tokio::time::sleep(Duration::from_millis(10)).await;
        good = api.call("devices.health", json!({})).await;
    }
    assert_eq!((&good["state"], &good["summary"]), (&json!("good"), &json!("Works. Nothing needs you.")), "{good}");

    // Twelve people are written to, one writes back. One more is refused, and that restricts the number.
    for n in 10..22 {
        let to = json!({ "to": format!("62812000010{n}"), "text": "Hello", "wait_seconds": 5 });
        assert_ne!(api.call("messages.send_text", to).await["state"], "failed");
    }
    api.whatsapp.deliver("shop", received("W1", words("hello"), None)).await.unwrap();
    api.call("messages.send_text", json!({ "to": "6281200000463", "text": "Hello", "wait_seconds": 5 })).await;
    let health = api.call("devices.health", json!({})).await;
    let says = |what: &str| about(&health, what)["text"].as_str().unwrap_or_default().to_owned();
    assert_eq!(health["state"], "attention", "{health}");
    assert_eq!(says("restriction"), "WhatsApp does not let this number start new chats. Chats that exist still work.");
    assert!(about(&health, "restriction")["at"].as_i64().unwrap() > now());
    assert_eq!((&health["summary"], health["next"].is_string()), (&json!(says("restriction")), true));
    assert_eq!(says("answers"), "0 of 12 people this number first wrote to in the last week have written back.");
    assert_eq!(about(&health, "answers")["state"], "attention");
    assert!(says("messages").starts_with("12 messages sent in the last day, 1 failed. Mostly: WhatsApp is not"));
    assert_eq!(says("new_chats"), "12 of 20 new chats used today.");

    // WhatsApp says itself until when, and that counts more than our guess of an hour.
    until_told(&mut api, "device.reachout_timelock", 2).await;
    let limit = api.call("devices.new_chat_limit", json!({})).await;
    let health = api.call("devices.health", json!({})).await;
    assert_eq!((&limit["held_back"], &limit["held_back_until"]), (&json!(true), &about(&health, "restriction")["at"]));
    // Another account has a number of new chats, and WhatsApp has warned about it.
    {
        let known = &mut api.whatsapp.world.lock().new_chats;
        *known = NewChatLimit {
            counted: true,
            allowed: Some(100),
            used: Some(88),
            left: Some(12),
            renews_at: Some(now() + 86_400),
            warning: Some(NewChatWarning::First),
            ..NewChatLimit::default()
        };
    }
    api.call("devices.new_chat_limit", json!({})).await;
    let health = api.call("devices.health", json!({})).await;
    let fact = about(&health, "whatsapp_limit");
    assert_eq!(fact["text"], "WhatsApp lets this number start 12 more new chats, of 100.", "{health}");
    assert_eq!((&fact["state"], about(&health, "restriction")), (&json!("attention"), &Value::Null));

    // The phone removes this device.
    let out = LinkEvent::LoggedOut { reason: "logged out from another device".into(), code: 401, on_connect: false };
    api.whatsapp.tell("shop", out).await;
    let gone = api.call("devices.health", json!({})).await;
    assert_eq!(gone["state"], "stopped");
    assert!(
        gone["summary"].as_str().unwrap().starts_with("The link with the phone ended. The phone removed this device")
    );
}

#[tokio::test]
async fn a_dead_connection_is_found_and_replaced() {
    let mut api = quick().await;
    // WhatsApp takes everything and says nothing, over the first connection and over the next one.
    let dead = api.whatsapp.lose_answers.clone();
    dead.store(true, Ordering::Relaxed);
    let test = api.call("devices.test", json!({})).await;
    assert_eq!((&test["ok"], &test["reconnected"]), (&json!(false), &json!(true)));
    let health = api.call("devices.health", json!({})).await;
    assert_eq!((&health["state"], &about(&health, "self_test")["state"]), (&json!("attention"), &json!("attention")));

    // It comes back with the new connection.
    let healed = dead.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        healed.store(false, Ordering::Relaxed);
    });
    let test = api.call("devices.test", json!({})).await;
    assert_eq!((&test["ok"], &test["reconnected"]), (&json!(true), &json!(true)));
    let log = api.call("events.list", json!({ "after": 0, "limit": 500 })).await;
    let told = |event: &str, key: &str, value: Value| {
        log.as_array().unwrap().iter().filter(|e| e["event"] == event && e["data"][key] == value).count()
    };
    assert_eq!(told("device.disconnected", "reason", json!("no_answer")), 2);
    assert_eq!((told("device.self_test", "ok", json!(true)), told("device.self_test", "ok", json!(false))), (1, 1));
    // The test never shows up as a message, and it was taken off the phone again.
    assert_eq!(api.call("messages.list", json!({})).await["messages"], json!([]));
    assert_eq!(api.whatsapp.world.lock().deleted.len(), 1);
}

#[tokio::test]
async fn the_timer_tests_and_a_queue_without_answers_gets_a_new_connection() {
    let mut api = quick().await;
    api.core.look_after().await.unwrap();
    assert_eq!(about(&api.call("devices.health", json!({})).await, "self_test"), &Value::Null, "it is off at first");
    api.call("devices.change_settings", json!({ "self_test_hours": 6 })).await;
    api.core.look_after().await.unwrap();
    let tested = async |api: &mut Api| about(&api.call("devices.health", json!({})).await, "self_test")["at"].clone();
    for _ in 0..100 {
        if tested(&mut api).await.is_i64() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(tested(&mut api).await.is_i64(), "the timer started a test");

    // A message goes out again and again and nothing comes back.
    let dead = api.whatsapp.lose_answers.clone();
    dead.store(true, Ordering::Relaxed);
    let id = api.call("messages.send_text", json!({ "to": "6281200000001", "text": "Hello" })).await["id"].clone();
    let lost = async |api: &mut Api| {
        let log = api.call("events.list", json!({ "after": 0, "limit": 500 })).await;
        log.as_array().unwrap().iter().filter(|e| e["data"]["reason"] == "no_answer").count()
    };
    for _ in 0..200 {
        api.core.look_after().await.unwrap();
        if lost(&mut api).await == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(lost(&mut api).await, 1);
    dead.store(false, Ordering::Relaxed);
    let mut state = Value::Null;
    for _ in 0..200 {
        state = api.call("messages.get", json!({ "id": id })).await["state"].clone();
        if state != "sending" && state != "queued" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(state == "accepted" || state == "delivered" || state == "read", "{state}");
    api.core.look_after().await.unwrap();
    assert_eq!(lost(&mut api).await, 1, "one new connection is enough");
}

/// The last thing told under this name.
async fn told(api: &mut Api, event: &str) -> Value {
    let log = api.call("events.list", json!({ "after": 0, "limit": 500 })).await;
    log.as_array().unwrap().iter().rev().find(|e| e["event"] == event).map(|e| e["data"].clone()).unwrap_or_default()
}

#[tokio::test]
async fn another_number_does_not_take_over_the_chats_of_a_device() {
    let mut api = Api::linked().await;
    let own = api.call("devices.get", json!({})).await["jid"].clone();
    let out = LinkEvent::LoggedOut { reason: "logged out".into(), code: 401, on_connect: false };
    api.whatsapp.tell("shop", out).await;

    // The same number may come back as often as it likes.
    api.call("devices.qr", json!({})).await;
    while !api.core.is_online("shop") {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(api.call("devices.get", json!({})).await["jid"], own);

    // Then somebody scans the code with another phone.
    let other = "6289999999999@s.whatsapp.net";
    api.call("devices.logout", json!({})).await;
    api.whatsapp.hand_over("shop", other);
    api.call("devices.qr", json!({})).await;
    let mut failed = Value::Null;
    while failed.is_null() {
        tokio::time::sleep(Duration::from_millis(10)).await;
        failed = told(&mut api, "device.link_failed").await;
    }
    assert_eq!(failed["reason"], "other_number", "{failed}");
    assert!(failed["todo"].as_str().unwrap().contains("allow_other_number"));
    assert_ne!(api.call("devices.get", json!({})).await["jid"], other);

    // Unless the owner of the device wants it.
    api.call("devices.change_settings", json!({ "allow_other_number": true })).await;
    api.call("devices.qr", json!({})).await;
    while !api.core.is_online("shop") {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(api.call("devices.get", json!({})).await["jid"], other);
}

#[tokio::test]
async fn a_link_that_fails_says_why() {
    let mut api = Api::linked().await;
    let failed = LinkEvent::LinkFailed { reason: "old_whatsapp", message: "Too old.".into(), todo: "Update it." };
    api.whatsapp.tell("shop", failed).await;
    let failed = told(&mut api, "device.link_failed").await;
    assert_eq!(failed, json!({ "reason": "old_whatsapp", "message": "Too old.", "todo": "Update it." }));
}

#[tokio::test]
async fn phones_list_the_name_that_was_chosen() {
    let mut api = Api::set(Arc::default(), |s| s.name_on_phone = Some("Our office".into())).await;
    let shown = |api: &Api, device: &str| api.whatsapp.shown.lock()[device].clone();
    api.call("devices.create", json!({ "id": "shop" })).await;
    api.call("devices.qr", json!({})).await;
    assert_eq!(shown(&api, "shop"), "Our office");
    api.call("devices.change_settings", json!({ "name_on_phone": "Front desk" })).await;
    api.call("devices.reconnect", json!({})).await;
    assert_eq!(shown(&api, "shop"), "Front desk");
    let (status, _) = api.ask("owner", "PATCH", "/v1/devices/shop/settings", json!({ "name_on_phone": "  " })).await;
    assert_eq!(status, 400);
}

#[tokio::test]
async fn logging_out_says_when_the_phone_did_not_hear_it() {
    let mut api = Api::linked().await;
    api.whatsapp.lose_answers.store(true, Ordering::Relaxed);
    let left = api.call("devices.logout", json!({})).await;
    assert_eq!((&left["ok"], &left["still_on_phone"]), (&json!(true), &json!(true)), "{left}");
    assert!(left["todo"].as_str().unwrap().contains("Linked devices"));
    // Nothing is linked any more, so there is nothing left on the phone to warn about.
    let again = api.call("devices.logout", json!({})).await;
    assert_eq!(again, json!({ "ok": true, "still_on_phone": false }));
}

#[tokio::test]
async fn logging_out_unlinks_on_the_phone() {
    let mut api = Api::linked().await;
    assert_eq!(api.call("devices.logout", json!({})).await["still_on_phone"], false);
}
