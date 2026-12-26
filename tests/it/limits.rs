//! Keys that may not send everything, and the messages that wait for a person.

use std::time::Duration;

use serde_json::{Value, json};

use crate::common::Api;

const TEXT: &str = "/v1/devices/shop/messages/text";
const ANA: &str = "6281200000041";
const BEN: &str = "6281200000042";

/// For the test that calls every operation once.
pub async fn every_operation(api: &mut Api) {
    let agent = key(api, json!({ "approval": true })).await;
    for name in ["messages.approve", "messages.refuse"] {
        let (_, message) = api.ask(&agent, "POST", TEXT, json!({ "to": ANA, "text": name })).await;
        assert_eq!(api.call("messages.waiting", json!({})).await[0]["message"]["id"], message["id"]);
        api.call(name, json!({ "id": message["id"] })).await;
    }
}

async fn key(api: &mut Api, limits: Value) -> String {
    let new = json!({ "name": "Agent", "permissions": ["read", "send"], "limits": limits });
    api.call("keys.create", new).await["secret"].as_str().unwrap().to_owned()
}

fn code((status, answer): (u16, Value)) -> (u16, String) {
    (status, answer["error"]["code"].as_str().unwrap_or_default().to_owned())
}

async fn ends(api: &mut Api, id: &Value, state: &str) -> Value {
    for _ in 0..500 {
        let message = api.call("messages.get", json!({ "id": id })).await;
        if message["state"] == state {
            return message;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the message never became {state}");
}

#[tokio::test]
async fn a_person_approves_what_a_key_sends() {
    let mut api = Api::linked().await;
    api.call("webhooks.create", json!({ "url": "http://127.0.0.1:9/", "events": ["message.needs_approval"] })).await;
    let agent = key(&mut api, json!({ "approval": true })).await;
    let mut asked = Vec::new();
    for text in ["one", "two"] {
        let (status, message) = api.ask(&agent, "POST", TEXT, json!({ "to": ANA, "text": text })).await;
        assert_eq!((status, &message["state"]), (202, &json!("queued")), "{message}");
        assert_eq!(message["error_code"], "WAITS_FOR_APPROVAL");
        asked.push(message["id"].clone());
    }
    // What the owner sends goes past them.
    let own = api.call("messages.send_text", json!({ "to": ANA, "text": "mine" })).await;
    ends(&mut api, &own["id"], "read").await;
    assert_eq!(api.whatsapp.sent.lock().len(), 1);

    let waiting = api.call("messages.waiting", json!({})).await;
    let seen: Vec<_> = waiting.as_array().unwrap().iter().map(|w| (&w["key"], &w["message"]["text"])).collect();
    assert_eq!(seen, [(&json!("Agent"), &json!("one")), (&json!("Agent"), &json!("two"))]);
    let story = api.call("messages.story", json!({ "id": asked[0] })).await;
    assert!(story["next"].as_str().unwrap().contains("messages.approve"), "{story}");
    assert_eq!(story["webhooks"][0]["event"], "message.needs_approval");

    // The key cannot do it itself.
    let path = |id: &Value, what: &str| format!("/v1/devices/shop/messages/{}/{what}", id.as_str().unwrap());
    let own = api.ask(&agent, "POST", &path(&asked[0], "approve"), Value::Null).await;
    assert_eq!(code(own), (403, "MISSING_PERMISSION".into()));

    api.call("messages.approve", json!({ "id": asked[0] })).await;
    let sent = ends(&mut api, &asked[0], "read").await;
    assert_eq!(sent["error_code"], Value::Null);
    let refused = api.call("messages.refuse", json!({ "id": asked[1], "reason": "wrong price" })).await;
    assert_eq!((&refused["state"], &refused["error_code"]), (&json!("failed"), &json!("REFUSED")));
    assert_eq!(refused["error"], "A person refused it: wrong price");
    assert_eq!(api.call("messages.waiting", json!({})).await, json!([]));
    for (id, what) in [(&asked[0], "approve"), (&asked[1], "approve"), (&asked[1], "refuse")] {
        assert_eq!(code(api.ask("owner", "POST", &path(id, what), Value::Null).await), (409, "NOT_WAITING".into()));
    }
}

#[tokio::test]
async fn a_key_writes_only_to_whom_when_and_as_much_as_it_may() {
    let mut api = Api::linked().await;
    let agent = key(&mut api, json!({ "only_to": [format!("+{ANA}")], "messages_per_day": 2 })).await;
    let to = |who: &str| json!({ "to": who, "text": "hi" });
    assert_eq!(code(api.ask(&agent, "POST", TEXT, to(BEN)).await), (403, "CHAT_NOT_ALLOWED".into()));
    // The routes of GOWA end in the same place.
    let gowa = api.ask(&agent, "POST", "/send/message", json!({ "phone": BEN, "message": "hi" })).await;
    assert_eq!(gowa.0, 403, "{}", gowa.1);
    assert_eq!(api.ask(&agent, "POST", TEXT, to(ANA)).await.0, 202);
    // Two pictures and the album around them are three messages.
    let picture = json!({ "type": "image", "file": { "base64": crate::ops::PNG } });
    let album = json!({ "to": ANA, "items": [picture, picture] });
    let too_many = api.ask(&agent, "POST", "/v1/devices/shop/messages/album", album).await;
    assert!(matches!(too_many.0, 400 | 429), "{}", too_many.1);
    assert_eq!(api.ask(&agent, "POST", TEXT, to(ANA)).await.0, 202);
    assert_eq!(code(api.ask(&agent, "POST", TEXT, to(ANA)).await), (429, "KEY_LIMIT_REACHED".into()));

    // Everything that would lead around the limits is closed.
    let blast = json!({ "name": "x", "content": { "type": "text", "text": "x" }, "recipients": [{ "to": BEN }] });
    for (path, body) in [("blasts", blast), ("calls", json!({ "to": BEN }))] {
        let closed = api.ask(&agent, "POST", &format!("/v1/devices/shop/{path}"), body).await;
        assert_eq!(code(closed), (403, "KEY_HAS_LIMITS".into()), "{path}");
    }
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let (_, tools) = api.ask(&agent, "POST", "/mcp", list).await;
    let names = tools.to_string();
    assert!(names.contains("messages_send_text") && !names.contains("blasts_create"), "{names}");

    // Every hour but this day's: closed at any moment the test runs.
    let never = json!({ "timezone": "Asia/Jakarta", "from": "00:00", "until": "00:00", "outside": false, "days": [] });
    let open = key(&mut api, json!({ "hours": never })).await;
    assert_eq!(api.ask(&open, "POST", TEXT, to(ANA)).await.0, 202);

    // Never in these hours, and they are all hours there are.
    let always = json!({ "timezone": "Asia/Jakarta", "from": "00:00", "until": "00:00", "outside": true });
    let closed = key(&mut api, json!({ "hours": always })).await;
    assert_eq!(api.ask(&closed, "POST", TEXT, to(ANA)).await.0, 403);

    for (limits, permissions) in [
        (json!({ "messages_per_day": 0 }), json!(["send"])),
        (json!({ "hours": { "timezone": "Mars", "from": "08:00", "until": "17:00" } }), json!(["send"])),
        (json!({ "approval": true }), json!(["send", "manage"])),
    ] {
        let new = json!({ "name": "Bad", "permissions": permissions, "limits": limits });
        assert_eq!(code(api.ask("owner", "POST", "/v1/keys", new).await), (400, "VALIDATION_ERROR".into()));
    }
}
