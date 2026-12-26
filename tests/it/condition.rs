//! How a number is doing, in words, and a connection that looks alive and is dead.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{Value, json};
use wigwag::core::now;
use wigwag::engine::LinkEvent;
use wigwag::engine::fake::Fake;

use crate::common::Api;
use crate::content::{received, words};

fn about<'a>(health: &'a Value, what: &str) -> &'a Value {
    health["facts"].as_array().unwrap().iter().find(|f| f["about"] == what).unwrap_or(&Value::Null)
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

    // The phone removes this device.
    let out = LinkEvent::LoggedOut { reason: "logged out from another device".into(), code: 401, on_connect: false };
    api.whatsapp.tell("shop", out).await;
    let gone = api.call("devices.health", json!({})).await;
    assert_eq!(gone["state"], "stopped");
    assert_eq!(gone["summary"], "WhatsApp ended the link with the phone: logged out from another device.");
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
    assert_eq!(api.whatsapp.world.lock().unwrap().deleted.len(), 1);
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
