//! How long things stay, and what is left of a person who asked to be forgotten.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use wigwag::core::now;
use wigwag::engine::{Inbound, fake::Fake};
use wigwag::keep::Keep;

use crate::common::Api;
use crate::content::{received, words};

const DAY: i64 = 86_400;
const FRIEND: &str = "6281234567890";
const OTHER: &str = "6281200000031";

async fn sent(api: &mut Api, to: &str, text: &str) -> Value {
    let id = api.call("messages.send_text", json!({ "to": to, "text": text })).await["id"].clone();
    for _ in 0..500 {
        if api.call("messages.get", json!({ "id": id })).await["state"] == "read" {
            return id;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the message was never read");
}

async fn count(api: &Api, sql: &'static str) -> i64 {
    api.core.store.read(move |c| c.query_row(sql, [], |r| r.get(0))).await.unwrap()
}

/// The words of a message in any file of the gateway.
fn on_disk(api: &Api, text: &str) -> bool {
    let files = std::fs::read_dir(&api.core.store.folder).unwrap().map(|f| f.unwrap().path());
    files.filter(|f| f.is_file()).any(|f| {
        let bytes = std::fs::read(f).unwrap();
        bytes.windows(text.len()).any(|w| w.eq_ignore_ascii_case(text.as_bytes()))
    })
}

#[tokio::test]
async fn old_things_go_and_what_is_planned_stays() {
    let keep = Keep::days(30, 90, None, false);
    let mut api = Api::set(Arc::<Fake>::default(), |s| s.keep = keep).await.link().await;
    sent(&mut api, FRIEND, "old").await;
    let planned = json!({ "to": FRIEND, "text": "later", "send_at": now() + 200 * DAY });
    let planned = api.call("messages.send_text", planned).await["id"].clone();
    let path = api.core.media.path(&api.core.media.put(b"unused").await.unwrap()).unwrap();
    let wanted = api.core.media.put(b"in a template").await.unwrap();
    let content = json!({ "type": "document", "file": { "id": wanted } });
    api.call("templates.save", json!({ "id": "price", "content": content })).await;
    let wanted = api.core.media.path(&wanted).unwrap();
    for file in [&path, &wanted] {
        let old = SystemTime::now() - Duration::from_secs(91 * DAY as u64);
        std::fs::File::open(file).unwrap().set_modified(old).unwrap();
    }

    let swept = api.core.sweep(now() + 29 * DAY).await.unwrap();
    assert_eq!((swept.events, swept.messages, swept.files), (0, 0, 1));
    assert!(!path.exists() && wanted.exists());
    assert!(api.core.sweep(now() + 31 * DAY).await.unwrap().events > 0);
    assert_eq!(count(&api, "SELECT count(*) FROM events").await, 0);
    assert_eq!(api.core.sweep(now() + 91 * DAY).await.unwrap().messages, 1);
    assert_eq!(count(&api, "SELECT count(*) FROM messages").await, 1);
    assert_eq!(api.call("messages.get", json!({ "id": planned })).await["state"], "queued");
}

#[tokio::test]
async fn nothing_is_removed_unless_somebody_asked_for_it() {
    let mut api = Api::linked().await;
    sent(&mut api, FRIEND, "old").await;
    let swept = api.core.sweep(now() + 9000 * DAY).await.unwrap();
    assert_eq!(swept, wigwag::keep::Swept::default());
}

#[tokio::test]
async fn without_content_only_the_state_of_a_message_stays() {
    let keep = Keep::days(30, 0, None, true);
    let mut api = Api::set(Arc::<Fake>::default(), |s| s.keep = keep).await.link().await;
    let id = sent(&mut api, FRIEND, "Xylophone tomorrow").await;
    api.whatsapp.deliver("shop", received("IN1", words("Marmalade please"), None)).await.unwrap();
    assert!(on_disk(&api, "Xylophone") && on_disk(&api, "Marmalade"));
    assert_eq!(api.core.sweep(now() + 500).await.unwrap().contents, 0, "a lost answer can still be repeated");
    assert_eq!(api.core.sweep(now() + 700).await.unwrap().contents, 2);
    let left = api.call("messages.get", json!({ "id": id })).await;
    assert_eq!((&left["state"], &left["text"], &left["content"]), (&json!("read"), &Value::Null, &Value::Null));
    assert!(!on_disk(&api, "Xylophone"), "sent");
    assert!(!on_disk(&api, "Marmalade"), "received");
}

#[tokio::test]
async fn a_person_can_have_their_data_and_be_forgotten() {
    let mut api = Api::linked().await;
    api.call("webhooks.create", json!({ "url": "http://127.0.0.1:9/", "events": ["message"] })).await;
    api.call("contacts.set_note", json!({ "contact": FRIEND, "note": "Likes Quinces" })).await;
    sent(&mut api, FRIEND, "Your Zucchini is here").await;
    let other = sent(&mut api, OTHER, "Not about them").await;
    let group = Inbound { chat: "120363000000000001@g.us".into(), ..received("G1", words("Persimmon for me"), None) };
    api.whatsapp.deliver("shop", group).await.unwrap();
    api.whatsapp.deliver("shop", received("P1", words("Thanks"), None)).await.unwrap();
    api.call("opt_outs.add", json!({ "contact": FRIEND })).await;

    let first = api.call("contacts.export", json!({ "contact": FRIEND, "limit": 2 })).await;
    assert_eq!((&first["contact"]["note"], &first["opted_out"]), (&json!("Likes Quinces"), &json!(true)));
    let rest = json!({ "contact": FRIEND, "limit": 2, "before": first["next"] });
    let rest = api.call("contacts.export", rest).await;
    let texts = |page: &Value| -> Vec<String> {
        page["messages"].as_array().unwrap().iter().map(|m| m["text"].as_str().unwrap().to_owned()).collect()
    };
    assert_eq!(texts(&first), ["Thanks", "Persimmon for me"]);
    assert_eq!((texts(&rest), &rest["next"]), (vec!["Your Zucchini is here".to_owned()], &Value::Null));

    let gone = api.call("contacts.erase", json!({ "contact": FRIEND })).await;
    assert_eq!(gone["messages"], 3, "{gone}");
    for word in ["Zucchini", "Persimmon", "Quinces"] {
        assert!(!on_disk(&api, word), "{word}");
    }
    let after = api.call("contacts.export", json!({ "contact": FRIEND })).await;
    assert_eq!((&after["messages"], &after["contact"], &after["opted_out"]), (&json!([]), &Value::Null, &json!(true)));
    assert_eq!(api.call("messages.get", json!({ "id": other })).await["text"], "Not about them");
}
