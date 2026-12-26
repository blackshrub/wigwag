//! What happened to one message, and what to do about it.

use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{Value, json};

use crate::common::Api;

const FRIEND: &str = "6281200000031";

async fn story(api: &mut Api, id: &Value, wanted: &str) -> Value {
    for _ in 0..500 {
        let story = api.call("messages.story", json!({ "id": id })).await;
        if story["message"]["state"] == wanted {
            return story;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the message never became {wanted}");
}

fn states(story: &Value) -> Vec<&str> {
    story["steps"].as_array().unwrap().iter().map(|s| s["state"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn every_step_of_a_message_is_told_with_its_time() {
    let mut api = Api::linked().await;
    // Nobody listens there, so the deliveries stay on the list.
    api.call("webhooks.create", json!({ "url": "http://127.0.0.1:9/", "events": ["message.ack"] })).await;
    let sent = api.call("messages.send_text", json!({ "to": FRIEND, "text": "hi" })).await;
    let read = story(&mut api, &sent["id"], "read").await;
    assert_eq!(states(&read), ["queued", "sending", "accepted", "delivered", "read"]);
    let times: Vec<_> = read["steps"].as_array().unwrap().iter().map(|s| s["after_ms"].as_i64().unwrap()).collect();
    assert!(times.is_sorted() && times[4] < 60_000, "{times:?}");
    // Counted from the moment it was stored, not from the start of that second.
    let sql = "SELECT max(at_ms) - min(at_ms) FROM steps";
    let whole: i64 = api.core.store.read(|c| c.query_row(sql, [], |r| r.get(0))).await.unwrap();
    assert_eq!((times[0], times[4]), (0, whole));
    let told = read["webhooks"].as_array().unwrap();
    assert!(!told.is_empty() && told.iter().all(|d| d["event"] == "message.ack"), "{told:?}");
    assert_eq!(read["next"], "Nothing. They opened it.");
}

#[tokio::test]
async fn a_message_that_waits_or_failed_says_what_to_do() {
    let mut api = Api::linked().await;
    let later = wigwag::core::now() + 3600;
    let sent = api.call("messages.send_text", json!({ "to": FRIEND, "text": "hi", "send_at": later })).await;
    let planned = story(&mut api, &sent["id"], "queued").await;
    assert_eq!(planned["next"], "Nothing. It goes out at the time you chose.");
    api.call("messages.cancel", json!({ "id": sent["id"] })).await;
    let cancelled = story(&mut api, &sent["id"], "failed").await;
    assert_eq!(states(&cancelled), ["queued", "failed"]);
    assert_eq!(cancelled["steps"][1]["why"], "Cancelled before it was sent.");
    assert_eq!(cancelled["next"], "Nothing. Somebody cancelled it.");
    let of = |state: &str| json!({ "state": state });
    assert_eq!(api.call("messages.list", of("failed")).await["messages"][0]["id"], sent["id"]);
    assert_eq!(api.call("messages.list", of("queued")).await["messages"], json!([]));

    api.whatsapp.lose_answers.store(true, Ordering::Relaxed);
    let sent = api.call("messages.send_text", json!({ "to": FRIEND, "text": "hi" })).await;
    let open = story(&mut api, &sent["id"], "sending").await;
    assert!(open["next"].as_str().unwrap().contains("the same id"), "{open}");
    let (status, _) = api.ask("owner", "GET", "/v1/devices/shop/messages/none/story", Value::Null).await;
    assert_eq!(status, 404);
}
