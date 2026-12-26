//! Every path of GOWA's REST contract, called the way its clients do, with the answer compared to the contract.
//! gowa/contract.json was made from docs/openapi.yaml of go-whatsapp-web-multidevice at commit 88ccf69
//! (MIT, copyright 2022 Aldino Kemal).

use std::collections::BTreeSet;
use std::time::Duration;

use base64::Engine as _;
use futures_util::SinkExt;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;
use wigwag::content::Content;
use wigwag::engine::{CallNews, Inbound, Known, LinkEvent, Passkey};
use wigwag::ops::types::{Facts, Media, Origin};

use crate::common::Api;
use crate::content::{received, sample, words};
use crate::people::ring;

const FRIEND: &str = "6281234567890";
const FRIEND_JID: &str = "6281234567890@s.whatsapp.net";
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

/// Chatwoot calls these itself, and the contract names no answer for them. chatwoot.rs has their tests.
const ELSEWHERE: [&str; 2] = ["POST /chatwoot/webhook", "POST /chatwoot/webhook/{device_id}"];

/// Fields of the answers that this test never sees, by the end of their path.
const NEVER: [&str; 30] = [
    // Only the answer that makes the inbox says so.
    "GET /chatwoot/configs.results.data.inbox_created",
    "GET /devices/{device_id}/chatwoot/config.results.inbox_created",
    // GOWA gives the tokens of a call only to who starts or answers it.
    "GET /call/status.results.audio_token",
    "GET /call/status.results.video_token",
    "GET /call/status.results.media_token",
    "POST /call/hangup.results.audio_token",
    "POST /call/hangup.results.video_token",
    "POST /call/hangup.results.media_token",
    "POST /call/media.results.audio_token",
    "POST /call/media.results.video_token",
    "POST /call/media.results.media_token",
    // Only for who asks with `include_sender_ref`, which the contract does not name. The plans below do ask.
    "GET /devices.results.data.sender_ref",
    // They describe a Go program.
    "go_version",
    "heap_alloc_bytes",
    "runtime_sys_bytes",
    "goroutines",
    "gc_cycles",
    // Only inside a container.
    "container_bytes",
    "container_limit_bytes",
    // Past calls are in /call/logs, not between the messages.
    "messages.results.data.call_metadata",
    // WhatsApp tells it only when asked about one person. /user/info has it.
    "contacts/detailed.results.data.business_name",
    // WhatsApp sends new counts without the message they belong to.
    "message-updates.results.data.message_id",
    "message-updates.results.data.text",
    // Every send can be planned and has these then. /send/message and /send/image show it.
    "results.schedule_id",
    "results.scheduled_at",
    "results.next_run_at",
    // Nothing fails or runs here. automation.rs has plans that do.
    "results.last_error",
    "results.data.last_error",
    "last_message_id",
    "last_run_at",
];

/// Compares an answer with its shape, and notes which fields it had.
fn compare(shape: &Value, value: &Value, at: &str, had: &mut BTreeSet<String>, wrong: &mut Vec<String>) {
    let mut must = |fits: bool| {
        if !fits {
            wrong.push(format!("{at} is {value}, expected {shape}"));
        }
    };
    match shape {
        Value::Object(fields) => {
            must(value.is_object());
            // GOWA's client for Go refuses an answer with a field it does not know.
            for name in value.as_object().into_iter().flat_map(|v| v.keys()).filter(|_| !fields.is_empty()) {
                if !fields.contains_key(name) && !fields.contains_key(&format!("{name}*")) {
                    wrong.push(format!("{at}.{name} is not in the contract"));
                }
            }
            for (name, shape) in fields {
                let (name, needed) = (name.trim_end_matches('*'), name.ends_with('*'));
                let at = format!("{at}.{name}");
                match value.get(name) {
                    Some(value) => {
                        had.insert(at.clone());
                        compare(shape, value, &at, had, wrong);
                    }
                    None if needed => wrong.push(format!("{at} is missing")),
                    None => {}
                }
            }
        }
        Value::Array(item) => {
            must(value.is_array());
            for value in value.as_array().into_iter().flatten() {
                compare(&item[0], value, at, had, wrong);
            }
        }
        Value::String(kind) => match kind.split_once(':') {
            Some((_, words)) => must(value.as_str().is_some_and(|v| words.split('|').any(|w| w == v))),
            None => must(match kind.as_str() {
                "s" => value.is_string(),
                "i" => value.is_i64() || value.is_u64(),
                "n" => value.is_number(),
                "b" => value.is_boolean(),
                _ => value.is_object(),
            }),
        },
        _ => {}
    }
}

/// Every field an answer can have.
fn fields_of(shape: &Value, at: &str, all: &mut BTreeSet<String>) {
    match shape {
        Value::Object(fields) => {
            for (name, shape) in fields {
                let at = format!("{at}.{}", name.trim_end_matches('*'));
                all.insert(at.clone());
                fields_of(shape, &at, all);
            }
        }
        Value::Array(item) => fields_of(&item[0], at, all),
        _ => {}
    }
}

struct Client {
    api: Api,
    contract: Vec<Value>,
    device: &'static str,
    /// Sent as X-Call-Token.
    call_token: Option<String>,
    called: BTreeSet<String>,
    /// The fields the answers had, with the path in front.
    had: BTreeSet<String>,
    sent: BTreeSet<String>,
    wrong: Vec<String>,
}

fn known(shape: &Value, name: &str) -> bool {
    shape.get(name).is_some() || shape.get(format!("{name}*")).is_some()
}

impl Client {
    /// `{ "file": base64, "name": .. }` is sent as a file.
    async fn call(&mut self, method: &str, path: &str, input: Value) -> Value {
        let (status, answer) = self.ask(method, path, input).await;
        let at = format!("{method} {path}");
        assert_eq!(status, 200, "{at}: {answer}");
        answer["results"].clone()
    }

    async fn ask(&mut self, method: &str, path: &str, input: Value) -> (u16, Value) {
        let at = format!("{method} {path}");
        let row = self.contract.iter().find(|r| r["method"] == method && r["path"] == path);
        let row = row.unwrap_or_else(|| panic!("GOWA has no {at}")).clone();
        let mut url = format!("{}{path}", self.api.base);
        let (mut query, mut fields) = (Vec::new(), Vec::new());
        for (name, value) in input.as_object().unwrap() {
            let text = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
            if url.contains(&format!("{{{name}}}")) {
                url = url.replace(&format!("{{{name}}}"), &text);
            } else if known(&row["query"], name) {
                match value.as_array() {
                    Some(many) => query.extend(many.iter().map(|v| (name.clone(), v.as_str().unwrap().to_owned()))),
                    None => query.push((name.clone(), text)),
                }
            } else {
                let bodies = row["body"].as_object().unwrap_or_else(|| panic!("{at} takes no {name}"));
                assert!(bodies.values().any(|b| known(b, name)), "{at} takes no {name}");
                fields.push((name.clone(), value.clone()));
            }
            self.sent.insert(format!("{at} {name}"));
        }
        if !query.is_empty() {
            url = format!("{url}?{}", serde_urlencoded::to_string(query).unwrap());
        }
        let mut request = self.api.http.request(method.parse().unwrap(), url).bearer_auth("owner");
        request = request.header("X-Device-Id", self.device);
        if let Some(token) = &self.call_token {
            request = request.header("X-Call-Token", token);
        }
        if row["body"].get("multipart/form-data").is_some() {
            let mut form = reqwest::multipart::Form::new();
            for (name, value) in fields {
                for value in value.as_array().cloned().unwrap_or_else(|| vec![value]) {
                    form = match value["file"].as_str() {
                        Some(file) => {
                            let bytes = base64::prelude::BASE64_STANDARD.decode(file).unwrap();
                            let part = reqwest::multipart::Part::bytes(bytes);
                            form.part(name.clone(), part.file_name(value["name"].as_str().unwrap().to_owned()))
                        }
                        None => {
                            form.text(name.clone(), value.as_str().map_or_else(|| value.to_string(), str::to_owned))
                        }
                    };
                }
            }
            request = request.multipart(form);
        } else if row["body"].is_object() {
            request = request.json(&Value::Object(fields.into_iter().collect()));
        }
        let answer = request.send().await.unwrap();
        let status = answer.status().as_u16();
        let kind = answer.headers()["content-type"].to_str().unwrap().split(';').next().unwrap().to_owned();
        let text = answer.text().await.unwrap();
        if status != 200 {
            return (status, serde_json::from_str(&text).unwrap_or_default());
        }
        self.called.insert(at.clone());
        let Some(shape) = row["answer"].get(&kind) else {
            self.wrong.push(format!("{at} answers with {kind}, expected {}", row["answer"]));
            return (status, Value::Null);
        };
        if kind != "application/json" {
            self.had.insert(at);
            return (status, text.into());
        }
        let answer: Value = serde_json::from_str(&text).unwrap();
        let mut shape = shape.clone();
        // Where the contract only says "text", GOWA sends nothing or an object.
        if shape["results"] == "s" {
            shape["results"] = Value::Null;
        }
        compare(&shape, &answer, &at, &mut self.had, &mut self.wrong);
        (status, answer)
    }
}

fn file(name: &str) -> Value {
    json!({ "file": PNG, "name": name })
}

#[tokio::test]
async fn every_path_answers_as_in_the_contract() {
    let contract: Vec<Value> = serde_json::from_str(include_str!("gowa/contract.json")).unwrap();
    let mut c = Client {
        api: Api::linked().await,
        contract,
        device: "shop",
        call_token: None,
        called: BTreeSet::new(),
        had: BTreeSet::new(),
        sent: BTreeSet::new(),
        wrong: Vec::new(),
    };
    server_and_devices(&mut c).await;
    sending(&mut c).await;
    plans(&mut c).await;
    messages(&mut c).await;
    people(&mut c).await;
    calls(&mut c).await;
    chats(&mut c).await;
    groups(&mut c).await;
    channels(&mut c).await;
    chatwoot(&mut c).await;
    // Last, because it stops messages to new people.
    let refused = c.ask("POST", "/send/message", json!({ "phone": "6281200000463", "message": "Hi" })).await;
    assert_eq!((refused.0, &refused.1["code"]), (429, &json!("WA_REACHOUT_TIMELOCK")), "{}", refused.1);
    c.call("POST", "/devices/{device_id}/logout", json!({ "device_id": "shop" })).await;
    c.call("DELETE", "/devices/{device_id}", json!({ "device_id": "shop" })).await;

    assert!(c.wrong.is_empty(), "answers that differ:\n{}", c.wrong.join("\n"));
    let (mut all, mut fields) = (BTreeSet::new(), BTreeSet::new());
    for row in &c.contract {
        let path = format!("{} {}", row["method"].as_str().unwrap(), row["path"].as_str().unwrap());
        if !ELSEWHERE.contains(&path.as_str()) {
            if row["answer"]["application/json"]["results"].is_object()
                || row["answer"]["application/json"]["results*"].is_object()
            {
                fields_of(&row["answer"]["application/json"], &path, &mut fields);
            }
            all.insert(path);
        }
    }
    let missing: Vec<_> = all.difference(&c.called).collect();
    assert!(missing.is_empty(), "never called: {missing:#?}");
    let empty: Vec<_> = fields.difference(&c.had).filter(|f| !NEVER.iter().any(|end| f.ends_with(end))).collect();
    assert!(empty.is_empty(), "fields no answer had: {empty:#?}");

    // docs/parity.md says the same as this test.
    let page = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/parity.md")).unwrap();
    let ticked: BTreeSet<String> =
        page.lines().filter_map(|l| l.strip_prefix("- [x] `")?.split('`').next().map(str::to_owned)).collect();
    c.called.extend(ELSEWHERE.map(str::to_owned));
    let differ: Vec<_> = ticked.symmetric_difference(&c.called).collect();
    assert!(differ.is_empty(), "docs/parity.md is not up to date about {differ:#?}");
}

async fn server_and_devices(c: &mut Client) {
    c.call("GET", "/health", json!({})).await;
    c.call("GET", "/app/info", json!({})).await;
    let metrics = c.call("GET", "/app/metrics", json!({})).await;
    assert_eq!(metrics["devices"], json!({ "total": 1, "logged_in": 1, "connected": 1 }));
    let (_, text) = c.ask("GET", "/metrics", json!({})).await;
    assert!(text.as_str().unwrap().contains("wigwag_"));

    let made = json!({
        "device_id": "second", "webhook_url": "http://127.0.0.1:9/hook", "webhook_secret": "s", "webhook_events": "message",
        "webhook_insecure_skip_verify": true, "webhook_headers": { "X-Team": "a" }, "proxy_url": "socks5://me:pass@127.0.0.1:9",
    });
    let made = c.call("POST", "/devices", made).await;
    assert_eq!((&made["webhook_secret_set"], &made["webhook_headers_set"]), (&json!(true), &json!(true)));
    assert!(!made["proxy_url"].as_str().unwrap().contains("pass"), "{made}");
    let all = c.call("GET", "/devices", json!({ "limit": 1, "offset": 1 })).await;
    assert_eq!((&all["data"].as_array().unwrap().len(), &all["pagination"]["total"]), (&1, &json!(2)));

    let second = json!({ "device_id": "second" });
    let login = c.call("GET", "/devices/{device_id}/login", second.clone()).await;
    let picture = c.api.http.get(login["qr_link"].as_str().unwrap()).bearer_auth("owner").send().await.unwrap();
    assert_eq!(picture.headers()["content-type"], "image/png");
    linked(c, "second").await;
    let (status, refused) = c.ask("GET", "/devices/{device_id}/login", second.clone()).await;
    assert_eq!((status, &refused["code"]), (409, &json!("ALREADY_LOGGED_IN")), "{refused}");

    c.call("POST", "/devices", json!({ "device_id": "third" })).await;
    let third = json!({ "device_id": "third" });
    let code = json!({ "device_id": "third", "phone": "6281200000003" });
    assert_eq!(c.call("POST", "/devices/{device_id}/login/code", code).await["pair_code"], "DEMO2345");
    linked(c, "third").await;
    assert_eq!(c.call("GET", "/devices/{device_id}/passkey", third.clone()).await["status"], "none");
    let challenge = json!({
        "challenge": "AAAA", "timeout": 60000, "rpId": "whatsapp.com", "userVerification": "required",
        "allowCredentials": [{ "id": "BBBB", "type": "public-key", "transports": ["internal"] }],
    });
    c.api.whatsapp.tell("third", LinkEvent::Passkey(Passkey::Asked(challenge.to_string()))).await;
    let asked = c.call("GET", "/devices/{device_id}/passkey", third.clone()).await;
    assert_eq!((&asked["status"], &asked["challenge"]["rpId"]), (&json!("awaiting_response"), &json!("whatsapp.com")));
    let answer = json!({
        "device_id": "third", "id": "BBBB", "rawId": "BBBB", "type": "public-key",
        "response": { "clientDataJSON": "AAAA", "authenticatorData": "AAAA", "signature": "AAAA" },
    });
    c.call("POST", "/devices/{device_id}/passkey/response", answer).await;
    for _ in 0..200 {
        if c.call("GET", "/devices/{device_id}/passkey", third.clone()).await["status"] == "awaiting_confirmation" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(c.call("GET", "/devices/{device_id}/passkey", third.clone()).await["code"], "DEMO-2345");
    c.call("POST", "/devices/{device_id}/passkey/confirm", third.clone()).await;
    linked(c, "third").await;

    c.call("POST", "/devices/{device_id}/reconnect", third.clone()).await;
    linked(c, "third").await;
    let set = json!({ "device_id": "third", "proxy_url": "http://me:pass@10.0.0.1:3128" });
    let set = c.call("PUT", "/devices/{device_id}/proxy", set).await;
    assert_eq!(set["reconnected"], true);
    let read = c.call("GET", "/devices/{device_id}/proxy", third.clone()).await;
    assert_eq!(read["proxy_url"], set["proxy_url"]);
    assert!(!read.to_string().contains("pass"), "{read}");
    c.call("POST", "/devices/{device_id}/proxy/check", third.clone()).await;
    let bad = json!({ "device_id": "third", "proxy_url": "http://unreachable:1" });
    assert_eq!(c.call("POST", "/devices/{device_id}/proxy/check", bad).await["reachable"], false);
    linked(c, "third").await;

    let hook = json!({
        "device_id": "third", "webhook_url": "http://127.0.0.1:9/a", "webhook_secret": "s", "webhook_events": "message, group.*",
        "webhook_insecure_skip_verify": true, "webhook_headers": { "X-Team": "a" },
    });
    let hook = c.call("PATCH", "/devices/{device_id}/webhook", hook).await;
    assert_eq!((&hook["webhook_events"], &hook["webhook_secret_set"]), (&json!("message,group.*"), &json!(true)));
    let less = json!({ "device_id": "third", "webhook_events": "", "webhook_secret": "" });
    let less = c.call("PATCH", "/devices/{device_id}/webhook", less).await;
    assert_eq!((&less["webhook_url"], &less["webhook_secret_set"]), (&json!("http://127.0.0.1:9/a"), &json!(false)));
    c.call("PATCH", "/devices/{device_id}/webhook", json!({ "device_id": "third", "webhook_url": "" })).await;
    assert_eq!(c.call("GET", "/devices/{device_id}/webhook", third.clone()).await["webhook_url"], "");

    assert_eq!(c.call("GET", "/devices/{device_id}", third.clone()).await["state"], "logged_in");
    for device in ["second", "third"] {
        c.call("DELETE", "/devices/{device_id}", json!({ "device_id": device })).await;
    }
}

async fn linked(c: &mut Client, device: &str) {
    for _ in 0..500 {
        let status = c.call("GET", "/devices/{device_id}/status", json!({ "device_id": device })).await;
        if status["is_connected"] == true && status["is_logged_in"] == true {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{device} did not come online");
}

async fn sending(c: &mut Client) {
    // A status update needs somebody who sees it.
    c.api.call("contacts.save", json!({ "contact": FRIEND, "name": "Rina Putri" })).await;
    let text = json!({
        "phone": FRIEND, "message": "Hello @6281200000001", "is_forwarded": true, "duration": 86400,
        "mentions": ["6281200000001"],
    });
    let sent = c.call("POST", "/send/message", text).await;
    let answer = json!({ "phone": FRIEND_JID, "message": "Again", "reply_message_id": sent["message_id"] });
    c.call("POST", "/send/message", answer).await;
    let status = json!({
        "phone": "status@broadcast", "message": "Open", "background_color": "#112233", "text_color": "#FFFFFF",
        "font": "calistoga_regular", "allow_reshare": true,
    });
    c.call("POST", "/send/message", status).await;
    let image = json!({
        "phone": FRIEND, "caption": "Look", "mentions": [], "view_once": true, "image": file("a.png"), "compress": false,
        "hd": true, "duration": 0, "is_forwarded": false,
    });
    c.call("POST", "/send/image", image).await;
    let image = json!({ "phone": "status@broadcast", "image": file("a.png"), "allow_reshare": true });
    c.call("POST", "/send/image", image).await;
    {
        let sent = c.api.whatsapp.sent.lock().unwrap();
        assert_eq!(sent.iter().map(|m| m.extras.reshare).collect::<Vec<_>>(), [false, false, true, false, true]);
        assert_eq!((sent[0].extras.forwarded, sent[0].extras.disappearing_seconds), (true, Some(86400)));
        assert!(sent[1].reply.is_some());
        assert!(matches!(sent[3].content, Content::Image { view_once: true, compress: false, .. }));
    }
    let paper =
        json!({ "phone": FRIEND, "caption": "Price", "file": { "file": "JVBERi0xLjcgdGVzdA==", "name": "p.pdf" } });
    c.call("POST", "/send/file", paper).await;
    c.call("POST", "/send/sticker", json!({ "phone": FRIEND, "sticker": file("s.png") })).await;
    for (path, field, name, more) in [
        (
            "/send/video",
            "video",
            "clip.mp4",
            json!({ "caption": "Clip", "view_once": false, "compress": true, "hd": false }),
        ),
        ("/send/video", "video", "clip.mp4", json!({ "gif_playback": true })),
        ("/send/video", "video", "clip.mp4", json!({ "as_note": true })),
        ("/send/audio", "audio", "song.mp3", json!({ "ptt": true })),
        ("/send/audio", "audio", "song.mp3", json!({ "ptt": false })),
    ] {
        let mut body = more;
        body["phone"] = FRIEND.into();
        body[field] = json!({ "file": base64::prelude::BASE64_STANDARD.encode(sample(name)), "name": name });
        c.call("POST", path, body).await;
    }
    let card = json!({ "phone": FRIEND, "contact_name": "Ana", "contact_phone": "6281200000001" });
    c.call("POST", "/send/contact", card).await;
    let link = json!({
        "phone": FRIEND, "link": "https://localhost/x", "caption": "See", "preview_title": "A", "preview_description": "B",
    });
    c.call("POST", "/send/link", link).await;
    let place =
        json!({ "phone": FRIEND, "latitude": "-6.2", "longitude": "106.8", "name": "Shop", "address": "Street 1" });
    c.call("POST", "/send/location", place).await;
    let poll = json!({ "phone": FRIEND, "question": "Tea?", "options": ["Yes, now", "No"], "max_answer": 1 });
    let poll = c.call("POST", "/send/poll", poll).await;
    let vote = json!({ "message_id": poll["message_id"], "phone": FRIEND, "options": ["Yes, now"] });
    c.call("POST", "/message/{message_id}/poll-vote", vote).await;
    let votes = c.api.call("messages.votes", json!({ "id": poll["message_id"] })).await;
    assert_eq!((&votes[0]["count"], &votes[1]["count"]), (&json!(1), &json!(0)));

    let reply = json!({ "name": "quick_reply", "params": { "display_text": "Yes", "id": "y" } });
    let url = json!({ "name": "cta_url", "params": { "display_text": "Open", "url": "https://localhost/x" } });
    let copy = json!({ "name": "cta_copy", "params": { "display_text": "Copy", "copy_code": "AB" } });
    let call = json!({ "name": "cta_call", "params": { "display_text": "Call", "phone_number": "+6281200000001" } });
    let list = json!({ "name": "single_select", "params": {
        "title": "Pick", "sections": [{ "title": "Tea", "rows": [{ "id": "1", "title": "Green", "description": "" }] }],
    } });
    let place = json!({ "name": "send_location", "params": {} });
    for buttons in [json!([reply, url, copy, call]), json!([list]), json!([place])] {
        let body = json!({ "phone": FRIEND, "body": "Choose", "footer": "Shop", "buttons": buttons });
        c.call("POST", "/send/interactive", body).await;
    }
    let card = json!({ "title": "One", "body": "First", "footer": "", "image_base64": PNG, "buttons": [reply] });
    let cards = json!({ "phone": FRIEND, "body": "Offers", "cards": [card, card] });
    c.call("POST", "/send/interactive", cards).await;

    for state in ["available", "unavailable"] {
        c.call("POST", "/send/presence", json!({ "type": state })).await;
    }
    for action in ["start", "recording", "stop"] {
        c.call("POST", "/send/chat-presence", json!({ "phone": FRIEND, "action": action })).await;
    }
}

async fn chatwoot(c: &mut Client) {
    let there = crate::chatwoot::Chatwoot::start().await;
    let config = "/devices/{device_id}/chatwoot/config";
    let none = c.ask("GET", config, json!({ "device_id": "shop" })).await;
    assert_eq!((none.0, &none.1["code"]), (404, &json!("CONFIG_NOT_FOUND")));
    let idle = c.call("GET", "/chatwoot/sync/status", json!({ "device_id": "shop" })).await;
    assert_eq!(idle["status"], "idle");
    let none = c.ask("POST", "/chatwoot/sync", json!({ "device_id": "shop" })).await;
    assert_eq!((none.0, &none.1["code"]), (400, &json!("CHATWOOT_NOT_CONFIGURED")));
    let wish = json!({
        "device_id": "shop", "chatwoot_url": there.url, "account_id": 4, "auto_create": true, "inbox_name": "Shop",
        "api_token": "token", "enabled": true,
    });
    let made = c.call("PUT", config, wish).await;
    assert_eq!(
        (&made["inbox_id"], &made["inbox_created"], &made["api_token"]),
        (&json!(7), &json!(true), &json!("****oken"))
    );
    assert_eq!(there.has.lock().unwrap().inboxes[0]["name"], "Shop");
    // The masked token keeps the one that is stored, and an empty secret takes it away.
    let same = json!({
        "device_id": "shop", "chatwoot_url": there.url, "account_id": 4, "inbox_id": 7, "api_token": "****oken",
        "webhook_secret": "mine",
    });
    assert_eq!(c.call("PUT", config, same).await["webhook_secret_set"], true);
    assert_eq!(c.call("GET", config, json!({ "device_id": "shop" })).await["account_id"], 4);
    let all = c.call("GET", "/chatwoot/configs", json!({ "limit": 5, "offset": 0 })).await;
    assert_eq!((&all["data"][0]["device_id"], &all["pagination"]["total"]), (&json!("shop"), &json!(1)));
    // First with a token that no longer works, and then again.
    for (broken, end) in [(Some(401), "failed"), (None, "completed")] {
        there.has.lock().unwrap().broken = broken;
        let sync = json!({ "device_id": "shop", "days_limit": 2, "include_media": false, "include_groups": true });
        c.call("POST", "/chatwoot/sync", sync).await;
        let mut state = json!(null);
        for _ in 0..1000 {
            state = c.call("GET", "/chatwoot/sync/status", json!({ "device_id": "shop" })).await;
            if state["status"] != "running" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(state["status"], end, "{state}");
    }
    c.call("DELETE", config, json!({ "device_id": "shop" })).await;
}

async fn plans(c: &mut Client) {
    let monthly = json!({
        "phone": FRIEND, "message": "Rent", "scheduled_at": "2027-01-31T09:00:00", "timezone": "Asia/Jakarta",
        "recurrence": "monthly", "day_of_month": 31, "end_at": "2027-12-31T00:00:00Z", "occurrence_limit": 5,
    });
    let made = c.call("POST", "/send/message", monthly).await;
    assert_eq!(made["scheduled_at"], "2027-01-31T02:00:00Z");
    let weekly = json!({
        "phone": FRIEND, "image": file("a.png"), "scheduled_at": "2027-01-04T09:00:00Z", "recurrence": "weekly",
        "weekdays": [1, 3],
    });
    c.call("POST", "/send/image", weekly).await;
    let id = json!({ "schedule_id": made["schedule_id"] });
    let found = json!({ "status": "active", "search": "rent", "message_type": "text", "limit": 5, "offset": 0 });
    let found = c.call("GET", "/send/schedules", found).await;
    assert_eq!((&found["pagination"]["total"], &found["data"][0]["id"]), (&json!(1), &made["schedule_id"]));
    let images = c.call("GET", "/send/schedules", json!({ "message_type": "image" })).await;
    assert_eq!(images["data"][0]["weekdays"], json!([1, 3]));
    c.call("POST", "/send/schedules/{schedule_id}/pause", id.clone()).await;
    assert_eq!(c.call("GET", "/send/schedules/{schedule_id}", id.clone()).await["status"], "paused");
    c.call("POST", "/send/schedules/{schedule_id}/resume", id.clone()).await;
    c.call("POST", "/send/schedules/{schedule_id}/cancel", id).await;

    let csv = |text: &str| json!({ "file": base64::prelude::BASE64_STANDARD.encode(text), "name": "people.csv" });
    let good = "phone,name\n6281200000011,Ana\n6281200000012,Budi\n";
    let mut blast = json!({
        "recipients_csv": csv(&format!("{good}wrong,Cici\n")), "name": "Promo", "message_type": "text", "template": "Hi {{name}}", "interval_seconds": 5,
        "scheduled_at": "2027-02-01T09:00:00", "timezone": "Asia/Jakarta",
    });
    let seen = c.call("POST", "/send/blasts/preview", blast.clone()).await;
    assert_eq!((&seen["valid"], &seen["invalid"]), (&json!(2), &json!(1)));
    assert_eq!(seen["previews"][0]["message"], "Hi Ana");
    let refused = c.ask("POST", "/send/blasts", blast.clone()).await;
    assert_eq!((refused.0, &refused.1["code"]), (400, &json!("VALIDATION_ERROR")));
    blast["recipients_csv"] = csv(good);
    let devices = format!("{}/devices?include_sender_ref=true", c.api.base);
    let devices = c.api.http.get(devices).bearer_auth("owner").send().await.unwrap().json::<Value>().await.unwrap();
    let shop = devices["results"]["data"].as_array().unwrap().iter().find(|d| d["id"] == "shop").unwrap();
    assert_eq!((shop["sender_ref"].is_string(), &shop["sender_ref"]), (true, &seen["sender_ref"]));
    blast["sender_ref"] = "another number".into();
    assert_eq!(c.ask("POST", "/send/blasts", blast.clone()).await.0, 409);
    blast["sender_ref"] = seen["sender_ref"].clone();
    let made = c.call("POST", "/send/blasts", blast).await;
    let id = json!({ "id": made["id"] });
    assert_eq!(c.call("GET", "/send/blasts/{id}", id.clone()).await["status"], "queued");
    let list = c.call("GET", "/send/blasts", json!({ "status": "queued", "limit": 10, "offset": 0 })).await;
    assert_eq!(list["pagination"]["total"], 1);
    let some = json!({ "id": made["id"], "status": "pending", "limit": 1, "offset": 1 });
    let people = c.call("GET", "/send/blasts/{id}/recipients", some).await;
    assert_eq!((&people["data"][0]["message"], &people["pagination"]["total"]), (&json!("Hi Budi"), &json!(2)));
    for action in ["pause", "resume", "cancel"] {
        c.call("POST", &format!("/send/blasts/{{id}}/{action}"), id.clone()).await;
    }
    let photo = json!({ "recipients_csv": "phone\n6281200000011\n", "name": "Photo", "message_type": "image", "image": file("a.png") });
    let photo = c.call("POST", "/send/blasts", photo).await;
    for _ in 0..500 {
        let now = c.call("GET", "/send/blasts/{id}", json!({ "id": photo["id"] })).await;
        if now["sent"] == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let done = c.call("GET", "/send/blasts/{id}/recipients", json!({ "id": photo["id"] })).await;
    assert_eq!(done["data"][0]["status"], "sent", "{done}");
}

async fn messages(c: &mut Client) {
    let photo = base64::prelude::BASE64_STANDARD.decode(PNG).unwrap();
    let facts = Some(Facts { size: photo.len() as u64, ..Facts::default() });
    let media = Media { mime: Some("image/png".into()), name: Some("in.png".into()), facts, ..Media::default() };
    let content = Content::Image { file: media, caption: Some("Look".into()), view_once: false, compress: false };
    let ad = json!({ "ctwa_clid": "clid_123", "source_app": "instagram" }).as_object().cloned().unwrap();
    let origin = Some(Origin { referral: ad, replied_to_sender: Some(FRIEND_JID.into()), ..Origin::default() });
    let reply_to = Some("BEFORE".into());
    let message = Inbound { raw: Some(photo), origin, reply_to, ..received("IN1", content, None) };
    c.api.whatsapp.deliver("shop", message).await.unwrap();
    let theirs = json!({ "message_id": "IN1", "phone": FRIEND });
    for name in ["read", "played", "star", "unstar", "pin", "unpin"] {
        c.call("POST", &format!("/message/{{message_id}}/{name}"), theirs.clone()).await;
    }
    c.call("POST", "/message/{message_id}/pin", json!({ "message_id": "IN1", "phone": FRIEND, "duration": 86400 }))
        .await;
    let react = json!({ "message_id": "IN1", "phone": FRIEND, "emoji": "👍" });
    c.call("POST", "/message/{message_id}/reaction", react).await;
    let file = c.call("GET", "/message/{message_id}/download", theirs.clone()).await;
    assert_eq!((&file["media_type"], &file["filename"]), (&json!("image"), &json!("in.png")));
    let got = c.api.http.get(file["file_url"].as_str().unwrap()).bearer_auth("owner").send().await.unwrap();
    assert_eq!(got.content_length(), file["file_size"].as_u64());
    let on = json!({ "message_id": "IN1", "phone": "6281200000001", "force_reupload": true, "duration": 0 });
    c.call("POST", "/message/{message_id}/forward", on).await;
    let later = json!({ "message_id": "IN1", "phone": "6281200000001", "scheduled_at": "2027-01-04T09:00:00Z" });
    c.call("POST", "/message/{message_id}/forward", later).await;
    assert_eq!(c.call("GET", "/send/schedules", json!({ "message_type": "forward" })).await["pagination"]["total"], 1);

    let own =
        c.call("POST", "/send/message", json!({ "phone": FRIEND, "message": "Helo" })).await["message_id"].clone();
    let edit = json!({ "message_id": own, "phone": FRIEND, "message": "Hello" });
    c.call("POST", "/message/{message_id}/update", edit).await;
    c.call("POST", "/message/{message_id}/revoke", json!({ "message_id": own, "phone": FRIEND })).await;
    let other =
        c.call("POST", "/send/message", json!({ "phone": FRIEND, "message": "Bye" })).await["message_id"].clone();
    c.call("POST", "/message/{message_id}/delete", json!({ "message_id": other, "phone": FRIEND })).await;
}

async fn people(c: &mut Client) {
    let friend = json!({ "phone": FRIEND });
    assert_eq!(c.call("POST", "/user/presence/subscribe", friend.clone()).await["jid"], FRIEND_JID);
    let info = c.call("GET", "/user/info", friend.clone()).await;
    assert_eq!(info["data"][0]["devices"][0]["user"], FRIEND);
    let small = json!({ "phone": FRIEND, "is_preview": true, "is_community": false });
    c.call("GET", "/user/avatar", small).await;
    c.call("POST", "/user/avatar", json!({ "avatar": file("me.png") })).await;
    c.call("DELETE", "/user/avatar", json!({})).await;
    c.call("POST", "/user/about", json!({ "about": "Open until five" })).await;
    c.call("POST", "/user/pushname", json!({ "push_name": "Shop" })).await;
    let values = json!({
        "group_add": "contact_blacklist", "last_seen": "contacts", "status": "none", "profile": "all", "online": "match_last_seen",
        "read_receipts": "none", "call_add": "known", "messages": "contacts", "defense": "on_standard",
        "stickers": "contact_allowlist",
    });
    for (setting, value) in values.as_object().unwrap() {
        let now = c.call("POST", "/user/my/privacy", json!({ "setting": setting, "value": value })).await;
        assert_eq!(&now[setting], value, "{setting}");
    }
    assert_eq!(c.call("GET", "/user/my/privacy", json!({})).await, values);
    let page = json!({ "limit": 1, "offset": 0 });
    let list = c.call("GET", "/user/my/contacts", page.clone()).await;
    assert_eq!(list["data"].as_array().unwrap().len(), 1);
    let friend_too = Known { id: FRIEND_JID.into(), lid: Some("77@lid".into()), ..Known::default() };
    c.api.whatsapp.tell("shop", LinkEvent::People(vec![friend_too])).await;
    let all = c.call("GET", "/user/my/contacts/detailed", json!({})).await;
    let rina = all["data"].as_array().unwrap().iter().find(|p| p["jid"] == FRIEND_JID).unwrap();
    assert_eq!((&rina["full_name"], &rina["first_name"]), (&json!("Rina Putri"), &json!("Rina")));
    assert_eq!(c.call("POST", "/user/block", friend.clone()).await["data"][0]["pn"], FRIEND_JID);
    assert_eq!(c.call("GET", "/user/my/blocklist", page).await["pagination"]["total"], 1);
    for hidden in ["6281200000021", "88@lid"] {
        c.call("POST", "/user/block", json!({ "phone": hidden })).await;
    }
    c.call("POST", "/user/unblock", friend.clone()).await;
    assert_eq!(c.call("GET", "/user/check", friend.clone()).await["is_on_whatsapp"], true);
    assert_eq!(c.call("GET", "/user/lid", friend.clone()).await["pn"], FRIEND_JID);
    c.call("GET", "/user/business-profile", friend).await;

    c.api
        .whatsapp
        .tell("shop", LinkEvent::Call(CallNews { group: Some("1@g.us".into()), ..ring("C1", "offer") }))
        .await;
    c.call("POST", "/call/reject", json!({ "caller_jid": FRIEND_JID, "call_id": "C1" })).await;
    let calls = c.call("GET", "/call/logs", json!({ "limit": 10, "offset": 0, "chat_jid": FRIEND_JID })).await;
    assert_eq!(calls["data"][0]["call_metadata"]["remote_platform"], "android");
    let none = c.call("GET", "/call/logs", json!({ "chat_jid": "6281200000009@s.whatsapp.net" })).await;
    assert_eq!(none["pagination"]["total"], 0);
}

async fn calls(c: &mut Client) {
    let status = async |c: &mut Client, state: &str| {
        for _ in 0..500 {
            let now = c.call("GET", "/call/status", json!({})).await;
            assert!(["audio_token", "video_token", "media_token"].iter().all(|t| now[t].is_null()), "{now}");
            if now["state"] == state {
                return now;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the call never became {state}");
    };
    status(c, "idle").await;
    let both = json!({ "target": FRIEND, "browser_audio": true, "test_tone": true });
    assert_eq!(c.ask("POST", "/call/start", both).await.0, 400);
    let wish =
        json!({ "target": FRIEND, "test_tone": false, "browser_audio": true, "video": true, "media_control": true });
    let call = c.call("POST", "/call/start", wish).await;
    let id = json!({ "call_id": call["call_id"] });
    let query = format!("device_id=shop&call_id={}", call["call_id"].as_str().unwrap());
    let mut sockets = Vec::new();
    for (path, token) in [("/call/audio", "audio_token"), ("/call/video", "video_token")] {
        let mut socket = crate::calls::socket(&c.api, &format!("{path}?{query}"), Some("owner")).await;
        socket.send(Message::text(call[token].as_str().unwrap())).await.unwrap();
        assert_eq!(crate::calls::next(&mut socket).await, Some(Message::text("ready")));
        c.called.insert(format!("GET {path}"));
        sockets.push(socket);
    }
    status(c, "active").await;

    let act = |action: &str| json!({ "call_id": call["call_id"], "action": action });
    assert_eq!(c.ask("POST", "/call/media", act("stop_playback")).await.0, 403);
    c.call_token = Some(call["media_token"].as_str().unwrap().into());
    let clip = crate::calls::tone(5000)["base64"].clone();
    let play = json!({ "call_id": call["call_id"], "action": "play", "audio": { "file": clip, "name": "a.wav" } });
    assert_eq!(c.call("POST", "/call/media", play).await["playing"], true);
    let mut record = act("start_recording");
    record["consent"] = true.into();
    assert_eq!(c.call("POST", "/call/media", record).await["recording"], true);
    c.call("POST", "/call/media", act("stop_playback")).await;
    c.call("POST", "/call/media", act("stop_recording")).await;
    while c.call("GET", "/call/status", json!({})).await["recording_ready"] != true {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let recording = c.ask("GET", "/call/recording", id.clone()).await;
    assert_eq!(recording.0, 200, "{}", recording.1);
    c.call("POST", "/call/media", act("discard_recording")).await;
    c.call_token = None;
    assert_eq!(c.call("POST", "/call/hangup", id).await["state"], "ended");
    status(c, "ended").await;

    c.api.whatsapp.tell("shop", LinkEvent::Call(CallNews { video: true, ..ring("C2", "offer") })).await;
    assert_eq!(status(c, "ringing").await["call_id"], "C2");
    let answer =
        json!({ "call_id": "C2", "test_tone": false, "browser_audio": true, "video": true, "media_control": true });
    let answered = c.call("POST", "/call/answer", answer).await;
    assert!(["audio_token", "video_token", "media_token"].iter().all(|t| answered[t].is_string()));
    status(c, "active").await;
    c.call("POST", "/call/hangup", json!({ "call_id": "C2" })).await;
    status(c, "ended").await;
}

async fn chats(c: &mut Client) {
    let chat = |more: Value| {
        let mut input = more;
        input["chat_jid"] = FRIEND_JID.into();
        input
    };
    let label = c.call("POST", "/labels", json!({ "name": "Paid", "color": 3 })).await["id"].clone();
    c.call("PATCH", "/labels/{label_id}", json!({ "label_id": label, "name": "Paid in full" })).await;
    let labels = c.call("GET", "/labels", json!({ "limit": 5, "offset": 0 })).await;
    assert_eq!((&labels["data"][0]["name"], &labels["data"][0]["color"]), (&json!("Paid in full"), &json!(3)));
    c.call("POST", "/chat/{chat_jid}/label", chat(json!({ "label_id": label, "labeled": true }))).await;
    let filter = json!({
        "limit": 5, "offset": 0, "search": "rina", "has_media": true, "archived": false, "label_id": label,
        "include_labels": true,
    });
    let found = c.call("GET", "/chats", filter).await;
    assert_eq!((&found["pagination"]["total"], &found["data"][0]["labels"][0]), (&json!(1), &label));
    assert!(c.call("GET", "/chats", json!({})).await["pagination"]["total"].as_i64().unwrap() > 1);
    c.call("POST", "/chat/{chat_jid}/label", chat(json!({ "label_id": label, "labeled": false }))).await;

    let filter = json!({
        "limit": 5, "offset": 0, "start_time": "2020-01-01T00:00:00Z", "end_time": "2100-01-01T00:00:00Z",
        "media_only": true, "is_from_me": false, "search": "look", "include_labels": true,
    });
    let found = c.call("GET", "/chat/{chat_jid}/messages", chat(filter)).await;
    assert_eq!((&found["pagination"]["total"], &found["data"][0]["id"]), (&json!(1), &json!("IN1")));
    assert_eq!(found["data"][0]["reactions"][0]["emoji"], "👍");
    let parsed = |field: &str| serde_json::from_str::<Value>(found["data"][0][field].as_str().unwrap()).unwrap();
    assert_eq!(parsed("context_metadata"), json!({ "replied_to_id": "BEFORE", "replied_to_sender": FRIEND_JID }));
    assert_eq!(parsed("referral_metadata")["ctwa_clid"], "clid_123");
    c.api.whatsapp.deliver("shop", received("IN2", words("Second"), None)).await.unwrap();
    let all = c.call("GET", "/chat/{chat_jid}/messages", chat(json!({ "limit": 1, "offset": 1 }))).await;
    assert!(all["pagination"]["total"].as_i64().unwrap() > 5);
    assert_ne!(all["data"][0]["id"], "IN2");
    c.call("POST", "/chat/{chat_jid}/history", chat(json!({ "count": 20 }))).await;

    for (path, field) in [("pin", "pinned"), ("archive", "archived"), ("read", "read")] {
        for on in [true, false] {
            let now = c.call("POST", &format!("/chat/{{chat_jid}}/{path}"), chat(json!({ field: on }))).await;
            assert_eq!(now[field], on);
        }
    }
    c.call("POST", "/chat/{chat_jid}/disappearing", chat(json!({ "timer_seconds": 86400 }))).await;
    let quiet = c.call("POST", "/chat/{chat_jid}/mute", chat(json!({ "muted": true, "duration_seconds": 3600 }))).await;
    assert!(quiet["muted_until"].is_string());
    c.call("POST", "/chat/{chat_jid}/mute", chat(json!({ "muted": false }))).await;
    c.call("DELETE", "/labels/{label_id}", json!({ "label_id": label })).await;
    c.call("POST", "/chat/{chat_jid}/delete", chat(json!({}))).await;
}

async fn groups(c: &mut Client) {
    let made = c.call("POST", "/group", json!({ "title": "Team", "participants": [FRIEND] })).await["group_id"].clone();
    let group = |more: Value| {
        let mut input = more;
        input["group_id"] = made.clone();
        input
    };
    let people = json!({
        "participants": ["6281200000001", "6281200000403"], "send_invite": true, "invite_caption": "Join us",
    });
    let added = c.call("POST", "/group/participants", group(people)).await;
    assert_eq!(
        (&added[0]["status"], &added[1]["add_request"]["invite_sent"]),
        (&json!("success"), &json!(true)),
        "{added}"
    );
    for change in ["promote", "demote", "remove"] {
        let one = group(json!({ "participants": ["6281200000001"] }));
        c.call("POST", &format!("/group/participants/{change}"), one).await;
    }
    let page = c.call("GET", "/group/participants", group(json!({ "limit": 1, "offset": 1 }))).await;
    assert_eq!((&page["data"][0]["display_name"], &page["name"]), (&json!("Rina Putri"), &json!("Team")));
    let (_, table) = c.ask("GET", "/group/participants/export", group(json!({}))).await;
    let table = table.as_str().unwrap();
    assert!(table.starts_with("participant_jid,phone_number,lid,display_name,role\n"), "{table}");
    assert!(table.contains("Rina Putri,member"), "{table}");

    c.call("POST", "/group/name", group(json!({ "name": "Crew" }))).await;
    c.call("POST", "/group/topic", group(json!({ "topic": "Work" }))).await;
    c.call("POST", "/group/locked", group(json!({ "locked": true }))).await;
    c.call("POST", "/group/announce", group(json!({ "announce": true }))).await;
    c.call("POST", "/group/join-approval", group(json!({ "join_approval": true }))).await;
    c.call("POST", "/group/member-add-mode", group(json!({ "member_add_mode": "all_member_add" }))).await;
    let info = c.call("GET", "/group/info", group(json!({}))).await;
    assert_eq!(
        (&info["name"], &info["topic"], &info["member_add_mode"]),
        (&json!("Crew"), &json!("Work"), &json!("all_member_add"))
    );
    assert_eq!(
        (&info["is_locked"], &info["is_announce"], &info["is_join_approval_required"]),
        (&json!(true), &json!(true), &json!(true))
    );
    let photo = c.call("POST", "/group/photo", group(json!({ "photo": file("g.png") }))).await;
    assert_ne!(photo["picture_id"], "");
    c.call("POST", "/group/photo", group(json!({}))).await;
    let old = c.call("GET", "/group/invite-link", group(json!({}))).await["invite_link"].clone();
    let link = c.call("GET", "/group/invite-link", group(json!({ "reset": true }))).await["invite_link"].clone();
    assert_ne!(old, link);
    assert_eq!(c.call("GET", "/group/info-from-link", json!({ "link": link })).await["name"], "Crew");
    c.call("POST", "/group/join-with-link", json!({ "link": link })).await;
    c.call("GET", "/group/participant-requests", group(json!({ "limit": 5, "offset": 0 }))).await;
    for name in ["approve", "reject"] {
        let one = group(json!({ "participants": ["6281200000002"] }));
        c.call("POST", &format!("/group/participant-requests/{name}"), one).await;
    }
    let mine = json!({ "search": "cre", "limit": 5, "offset": 0, "participants": true });
    let mine = c.call("GET", "/user/my/groups", mine).await;
    assert_eq!(mine["data"][0]["participant_count"], json!(mine["data"][0]["participants"].as_array().unwrap().len()));
    c.call("POST", "/group/leave", group(json!({}))).await;
}

async fn channels(c: &mut Client) {
    let made = c.call("POST", "/newsletter/create", json!({ "name": "News", "description": "Daily" })).await;
    let channel = |more: Value| {
        let mut input = more;
        input["newsletter_id"] = made["id"].clone();
        input
    };
    assert_eq!(
        c.call("GET", "/user/my/newsletters", json!({ "limit": 5, "offset": 0 })).await["data"][0]["id"],
        made["id"]
    );
    let invite = json!({ "invite": made["thread_metadata"]["invite"] });
    assert_eq!(c.call("GET", "/newsletter/info", invite).await["id"], made["id"]);
    c.call("GET", "/newsletter/info", channel(json!({}))).await;
    for name in ["follow", "mute", "unmute"] {
        c.call("POST", &format!("/newsletter/{name}"), channel(json!({}))).await;
    }
    let search = json!({
        "view": "POPULAR", "search_text": "bread", "country_codes": ["ID", "SG"], "categories": ["BUSINESS"], "limit": 1,
    });
    let first = c.call("GET", "/newsletter/directory", search).await;
    let second = c.call("GET", "/newsletter/directory", json!({ "cursor": first["next_cursor"] })).await;
    assert_eq!((&first["has_more"], &second["has_more"]), (&json!(true), &json!(false)));
    let page = c.call("GET", "/newsletter/messages", channel(json!({ "count": 1, "before": 8 }))).await;
    assert_eq!((&page["data"][0]["reaction_counts"]["👍"], &page["next_before"]), (&json!(3), &json!(7)));
    let news =
        c.call("GET", "/newsletter/message-updates", channel(json!({ "after": 3, "count": 1, "since": 1 }))).await;
    assert_eq!(news["next_after"], 4);
    c.call("POST", "/newsletter/live-updates", channel(json!({}))).await;
    let live = c.call("GET", "/newsletter/live-updates", json!({ "limit": 5, "offset": 0 })).await;
    assert_eq!(live["data"][0]["newsletter_id"], made["id"]);
    c.call("DELETE", "/newsletter/live-updates", channel(json!({}))).await;
    let file = c.call("GET", "/newsletter/messages/{server_id}/download", channel(json!({ "server_id": 7 }))).await;
    assert_eq!((&file["filename"], &file["file_size"]), (&json!("news.txt"), &json!(15)));
    c.call("POST", "/newsletter/unfollow", channel(json!({}))).await;
}
