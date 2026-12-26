//! The connection with Chatwoot, against a small server that answers the way Chatwoot 4 does.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use hmac::{Hmac, KeyInit, Mac};
use parking_lot::Mutex;
use serde_json::{Value, json};
use sha2::Sha256;
use wigwag::content::Content;
use wigwag::core::now;
use wigwag::engine::{CallNews, Change, Inbound, LinkEvent};
use wigwag::ops::types::Origin;

use crate::common::Api;
use crate::content::{received, sample, words};
use crate::people::ring;

const SECRET: &str = "secret-of-the-inbox";
const FRIEND: &str = "6281234567890@s.whatsapp.net";

/// What a Chatwoot account has in it.
#[derive(Default)]
pub struct Account {
    pub inboxes: Vec<Value>,
    pub contacts: Vec<Value>,
    pub conversations: Vec<Value>,
    pub messages: Vec<Value>,
    /// Files by the name they came with.
    pub files: BTreeMap<String, Vec<u8>>,
    /// Answers the next requests with this.
    pub broken: Option<u16>,
    /// An older one: it cannot change the status of a message and has no secret for an inbox.
    pub old: bool,
}

#[derive(Clone)]
pub struct Chatwoot {
    pub url: String,
    pub has: Arc<Mutex<Account>>,
}

/// The fields and the file of a form, or a JSON body.
async fn read(headers: &HeaderMap, body: Vec<u8>) -> (Value, Option<(String, Vec<u8>)>) {
    let kind = headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default();
    let Some((_, edge)) = kind.split_once("boundary=") else {
        return (serde_json::from_slice(&body).unwrap_or_default(), None);
    };
    let stream = futures_util::stream::once(async { Ok::<_, std::io::Error>(axum::body::Bytes::from(body)) });
    let request = axum::http::Request::builder()
        .header("content-type", format!("multipart/form-data; boundary={edge}"))
        .body(axum::body::Body::from_stream(stream))
        .unwrap();
    let mut form =
        <axum::extract::Multipart as axum::extract::FromRequest<()>>::from_request(request, &()).await.unwrap();
    let (mut fields, mut file) = (json!({}), None);
    while let Some(field) = form.next_field().await.unwrap() {
        let name = field.name().unwrap().to_owned();
        match field.file_name().map(str::to_owned) {
            Some(file_name) => file = Some((file_name, field.bytes().await.unwrap().to_vec())),
            None => {
                let text = field.text().await.unwrap();
                let parsed = if name == "content_attributes" { serde_json::from_str(&text).ok() } else { None };
                fields[name] = parsed.unwrap_or_else(|| text.into());
            }
        }
    }
    (fields, file)
}

async fn account(
    State(has): State<Arc<Mutex<Account>>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let sent = read(&headers, body.to_vec()).await;
    let mut has = has.lock();
    let path: Vec<&str> = uri.path().trim_start_matches('/').split('/').collect();
    let no =
        |status: u16| (StatusCode::from_u16(status).unwrap(), axum::Json(json!({ "error": "no" }))).into_response();
    if let ["rails", "active_storage", "blobs", name] = path[..] {
        let to = format!("https://chat.example.com/rails/active_storage/disk/{name}");
        return (StatusCode::FOUND, [("location", to)]).into_response();
    }
    if let ["rails", "active_storage", "disk", name] = path[..] {
        let name = percent_encoding::percent_decode_str(name).decode_utf8_lossy().into_owned();
        return has.files.get(&name).map_or_else(|| no(404), |bytes| bytes.clone().into_response());
    }
    if let Some(status) = has.broken {
        return no(status);
    }
    if headers.get("api-access-token").is_none_or(|t| t != "token") {
        return no(401);
    }
    let ["api", "v1", "accounts", "4", rest @ ..] = &path[..] else { return no(404) };
    let (fields, file) = sent;
    let id = |text: &str| text.parse::<i64>().unwrap_or_default();
    let say = |value: Value| axum::Json(value).into_response();
    let next = |all: &[Value], first: i64| first + all.len() as i64;
    match (method.as_str(), rest) {
        ("GET", ["inboxes"]) => say(json!({ "payload": has.inboxes })),
        ("POST", ["inboxes"]) => {
            assert_eq!(fields["channel"]["type"], "api");
            let secret = if has.old { Value::Null } else { SECRET.into() };
            let made = json!({
                "id": next(&has.inboxes, 7), "name": fields["name"], "channel_type": "Channel::Api",
                "webhook_url": fields["channel"]["webhook_url"], "secret": secret,
            });
            has.inboxes.push(made.clone());
            say(made)
        }
        ("PATCH", ["inboxes", inbox]) => {
            let found = has.inboxes.iter_mut().find(|i| i["id"] == id(inbox)).unwrap();
            found["webhook_url"] = fields["channel"]["webhook_url"].clone();
            say(found.clone())
        }
        ("GET", ["contacts", "search"]) => {
            let query: BTreeMap<String, String> = serde_urlencoded::from_str(uri.query().unwrap()).unwrap();
            let wanted = &query["q"];
            let found: Vec<&Value> = has
                .contacts
                .iter()
                .filter(|c| c["phone_number"] == wanted.as_str() || c["identifier"] == wanted.as_str())
                .collect();
            say(json!({ "payload": found }))
        }
        ("POST", ["contacts"]) => {
            let mut made = fields;
            made["id"] = next(&has.contacts, 100).into();
            made["thumbnail"] = made["avatar_url"].clone();
            has.contacts.push(made.clone());
            say(json!({ "payload": { "contact": made } }))
        }
        ("PUT", ["contacts", contact]) => {
            let found = has.contacts.iter_mut().find(|c| c["id"] == id(contact)).unwrap();
            for (name, value) in fields.as_object().unwrap() {
                found[name] = value.clone();
            }
            if !fields["avatar_url"].is_null() {
                found["thumbnail"] = fields["avatar_url"].clone();
            }
            say(json!({}))
        }
        ("DELETE", ["contacts", contact, "avatar"]) => {
            let found = has.contacts.iter_mut().find(|c| c["id"] == id(contact)).unwrap();
            found["thumbnail"] = Value::Null;
            say(json!({}))
        }
        ("GET", ["contacts", contact, "conversations"]) => {
            let found: Vec<&Value> = has.conversations.iter().filter(|c| c["contact_id"] == id(contact)).collect();
            say(json!({ "payload": found }))
        }
        ("POST", ["conversations"]) => {
            let mut made = fields;
            made["asked"] = made["status"].clone();
            made["id"] = next(&has.conversations, 200).into();
            has.conversations.push(made.clone());
            say(made)
        }
        ("GET", ["conversations", one]) => match has.conversations.iter().find(|c| c["id"] == id(one)) {
            Some(found) => say(found.clone()),
            None => no(404),
        },
        ("POST", ["conversations", one, "update_last_seen"]) => {
            let found = has.conversations.iter_mut().find(|c| c["id"] == id(one)).unwrap();
            found["seen"] = true.into();
            say(json!({}))
        }
        ("GET", ["conversations", one, "messages"]) => {
            let found: Vec<&Value> = has.messages.iter().filter(|m| m["conversation"] == id(one)).collect();
            say(json!({ "payload": found }))
        }
        ("POST", ["conversations", one, "messages"]) => {
            let Some(at) = has.conversations.iter().position(|c| c["id"] == id(one) && c["gone"] != true) else {
                return no(404);
            };
            if fields["message_type"] == "incoming" {
                has.conversations[at]["status"] = "open".into();
            }
            let mut made = fields;
            made["id"] = next(&has.messages, 300).into();
            made["conversation"] = id(one).into();
            made["file"] = file.as_ref().map(|(name, _)| name.clone()).into();
            has.files.extend(file);
            has.messages.push(made.clone());
            say(made)
        }
        ("PATCH", ["conversations", _, "messages", message]) => {
            if has.old {
                return no(404);
            }
            // The answer of an agent is not in this list, because the test wrote it.
            let made = json!({ "id": id(message), "status": fields["status"], "why": fields["external_error"], "patched": true });
            has.messages.push(made);
            say(json!({}))
        }
        _ => no(404),
    }
}

impl Chatwoot {
    pub async fn start() -> Self {
        let has = Arc::new(Mutex::new(Account::default()));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", socket.local_addr().unwrap());
        let app = Router::new().fallback(account).with_state(has.clone());
        tokio::spawn(async { axum::serve(socket, app).await });
        Self { url, has }
    }

    pub fn wish(&self, api: &Api) -> Value {
        json!({ "url": format!("{}/app/accounts/4/dashboard", self.url), "account_id": 4, "token": "token", "gateway": api.base })
    }

    /// What people wrote or read there, in order, without the changes of a status.
    fn said(&self) -> Vec<Value> {
        self.has.lock().messages.iter().filter(|m| m["patched"] != true).cloned().collect()
    }

    fn statuses(&self, message: i64) -> Vec<Value> {
        let has = self.has.lock();
        has.messages.iter().filter(|m| m["patched"] == true && m["id"] == message).cloned().collect()
    }

    async fn wait(&self, what: &str, fits: impl Fn(&Self) -> bool) {
        for _ in 0..1000 {
            if fits(self) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("this did not happen: {what}. There is {:#?}", self.said());
    }

    /// The webhook that Chatwoot sends for a message of an agent.
    fn answer(&self, id: i64, conversation: i64, content: &str) -> Value {
        json!({
            "event": "message_created", "id": id, "content": content, "message_type": "outgoing", "private": false,
            "status": "sent", "source_id": null, "content_attributes": {}, "account": { "id": 4 }, "inbox": { "id": 7 },
            "conversation": { "id": conversation, "inbox_id": 7 }, "sender": { "name": "Budi" },
        })
    }
}

async fn knock(api: &Api, path: &str, body: &Value) -> u16 {
    let (text, at) = (body.to_string(), now().to_string());
    let mut mac = Hmac::<Sha256>::new_from_slice(SECRET.as_bytes()).unwrap();
    mac.update(format!("{at}.{text}").as_bytes());
    let signature = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));
    let request = api.http.post(format!("{}{path}", api.base)).header("content-type", "application/json");
    let request = request.header("x-chatwoot-timestamp", at).header("x-chatwoot-signature", signature);
    request.body(text).send().await.unwrap().status().as_u16()
}

const DOOR: &str = "/chatwoot/webhook/shop";

async fn connected() -> (Api, Chatwoot) {
    let mut api = Api::linked().await;
    let there = Chatwoot::start().await;
    let made = api.call("chatwoot.connect", there.wish(&api)).await;
    assert_eq!((&made["inbox_id"], &made["url"]), (&json!(7), &json!(there.url)));
    (api, there)
}

fn sent(api: &Api) -> Vec<(String, Content)> {
    api.whatsapp.sent.lock().iter().map(|o| (o.chat.clone(), o.content.clone())).collect()
}

async fn wait_sent(api: &Api, count: usize) -> Vec<(String, Content)> {
    for _ in 0..1000 {
        let all = sent(api);
        if all.len() >= count {
            return all;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("only {:?} was sent", sent(api));
}

pub async fn every_operation(api: &mut Api) {
    let there = Chatwoot::start().await;
    let wish = there.wish(api);
    let made = api.call("chatwoot.connect", wish).await;
    assert_eq!((&made["has_token"], &made["has_secret"], &made["token"]), (&json!(true), &json!(true), &Value::Null));
    assert_eq!(api.call("chatwoot.list", json!({})).await[0]["inbox_id"], 7);
    assert_eq!(api.call("chatwoot.connect", json!({ "sign": true })).await["sign"], true);
    assert_eq!(api.call("chatwoot.get", json!({})).await["account_id"], 4);
    assert_eq!(api.call("chatwoot.history", json!({})).await["state"], "idle");
    api.call("chatwoot.bring_history", json!({ "days": 1 })).await;
    for _ in 0..500 {
        if api.call("chatwoot.history", json!({})).await["state"] != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    api.call("chatwoot.disconnect", json!({})).await;
}

#[tokio::test]
async fn a_person_becomes_a_conversation_with_all_they_write() {
    let (mut api, there) = connected().await;
    let place = there.has.lock().inboxes[0]["webhook_url"].clone();
    assert_eq!(place, format!("{}{DOOR}", api.base), "the inbox knows where the answers go");

    api.whatsapp.deliver("shop", received("A1", words("*Hello* there"), None)).await.unwrap();
    let photo = api.core.media.put(&sample("photo.jpg")).await.unwrap();
    let file = wigwag::ops::types::Media { id: Some(photo), mime: Some("image/jpeg".into()), ..Default::default() };
    let picture = Content::Image { file, caption: Some("our roof".into()), view_once: false, compress: false };
    let quoting = Inbound { reply_to: Some("A1".into()), ..received("A2", picture, None) };
    api.whatsapp.deliver("shop", quoting).await.unwrap();
    // The same one once more, as WhatsApp does after a bad connection.
    api.whatsapp.deliver("shop", received("A1", words("*Hello* there"), None)).await.unwrap();
    there.wait("two messages", |t| t.said().len() == 2).await;

    let said = there.said();
    assert_eq!((&said[0]["content"], &said[0]["source_id"]), (&json!("**Hello** there"), &json!("WAID:A1")));
    assert_eq!((&said[1]["content"], &said[1]["file"]), (&json!("our roof"), &json!("image.jpg")));
    assert_eq!(said[1]["content_attributes"]["in_reply_to"], said[0]["id"]);
    {
        let has = there.has.lock();
        assert_eq!(has.files["image.jpg"], sample("photo.jpg"));
        assert_eq!((has.contacts.len(), has.conversations.len()), (1, 1));
        assert_eq!(
            (&has.contacts[0]["phone_number"], &has.contacts[0]["name"]),
            (&json!("+6281234567890"), &json!("Ana"))
        );
    }

    // What happens to a message later.
    let text = Box::new(words("Hello *you*"));
    let changes = [
        ("B1", Change::Edit { target: "A1".into(), content: text }),
        ("B2", Change::Reaction { target: "A1".into(), emoji: "👍".into() }),
        ("B3", Change::Revoke { target: "A2".into(), by_admin: false }),
    ];
    for (id, change) in changes {
        api.whatsapp.deliver("shop", received(id, words(""), Some(change))).await.unwrap();
    }
    there.wait("three remarks", |t| t.said().len() == 5).await;
    let said = there.said();
    assert_eq!((&said[2]["content"], &said[2]["private"]), (&json!("**Edited:** Hello **you**"), &json!(false)));
    assert_eq!(said[3]["content"], "Ana reacted with 👍");
    assert_eq!(
        (&said[4]["content"], &said[4]["private"]),
        (&json!("This message was deleted on WhatsApp."), &json!(true))
    );
    assert_eq!(said[4]["content_attributes"]["in_reply_to"], said[1]["id"]);

    // A thumb under a conversation that is done does not open it again.
    there.has.lock().conversations[0]["status"] = "resolved".into();
    let thumb = Change::Reaction { target: "A1".into(), emoji: "🙏".into() };
    api.whatsapp.deliver("shop", received("B4", words(""), Some(thumb))).await.unwrap();
    there.wait("a quiet thumb", |t| t.said().len() == 6).await;
    assert_eq!(there.said()[5]["private"], true);
    assert_eq!(there.has.lock().conversations[0]["status"], "resolved");

    // Somebody deleted the conversation there. The next message gets a new one.
    there.has.lock().conversations[0]["gone"] = true.into();
    there.has.lock().conversations[0]["contact_id"] = 0.into();
    api.whatsapp.deliver("shop", received("A3", words("still there?"), None)).await.unwrap();
    there.wait("a new conversation", |t| t.said().len() == 7).await;
    assert_eq!(there.said()[6]["conversation"], 201);

    let kept = api.call("chatwoot.get", json!({})).await;
    assert_eq!(kept["last"]["state"], "delivered");

    // Whoever is forgotten here leaves no link to Chatwoot behind.
    let links = async |api: &Api| -> i64 {
        let sql = "SELECT (SELECT count(*) FROM chatwoot_chats) + (SELECT count(*) FROM chatwoot_messages)";
        api.core.store.read(move |c| c.query_row(sql, [], |r| r.get(0))).await.unwrap()
    };
    assert!(links(&api).await > 0);
    api.call("contacts.erase", json!({ "contact": FRIEND })).await;
    assert_eq!(links(&api).await, 0);
}

#[tokio::test]
async fn groups_status_updates_and_programs() {
    let (mut api, there) = connected().await;
    let from = |id: &str, chat: &str| Inbound { chat: chat.into(), ..received(id, words("Hi all"), None) };
    api.whatsapp.deliver("shop", from("S1", "status@broadcast")).await.unwrap();
    api.whatsapp.deliver("shop", from("S2", "120363000000000001@newsletter")).await.unwrap();
    api.whatsapp.deliver("shop", from("G1", "120363000000000002@g.us")).await.unwrap();
    there.wait("the group", |t| t.said().len() == 1).await;
    assert_eq!(there.said()[0]["content"], "**Ana**\nHi all");
    assert_eq!(there.has.lock().contacts[0]["identifier"], "120363000000000002@g.us");

    // What this number writes on the phone is an answer. What a program sends is shown only when that was asked for.
    let own = Inbound { from_me: true, ..received("P1", words("I will call you"), None) };
    api.whatsapp.deliver("shop", own).await.unwrap();
    let to = json!({ "to": FRIEND, "text": "Order 5 is on its way", "wait_seconds": 5 });
    api.call("messages.send_text", to.clone()).await;
    there.wait("the own message", |t| t.said().len() == 2).await;
    assert_eq!(
        (&there.said()[1]["message_type"], &there.said()[1]["content"]),
        (&json!("outgoing"), &json!("I will call you"))
    );
    // Whoever answered on the phone has read what came before.
    there.wait("read there too", |t| t.has.lock().conversations.last().unwrap()["seen"] == true).await;
    assert!(there.has.lock().conversations[0]["seen"].is_null());
    api.call("chatwoot.connect", json!({ "api_messages": true, "skip_groups": true })).await;
    api.call("messages.send_text", json!({ "to": FRIEND, "text": "Order 6", "wait_seconds": 5 })).await;
    api.whatsapp.deliver("shop", from("G2", "120363000000000002@g.us")).await.unwrap();
    api.whatsapp.deliver("shop", received("A1", words("Thanks"), None)).await.unwrap();
    there.wait("two more", |t| t.said().len() == 4).await;
    let last: Vec<Value> = there.said()[2..].iter().map(|m| m["content"].clone()).collect();
    assert_eq!(last, ["Order 6", "Thanks"]);
}

#[tokio::test]
async fn an_agent_answers_and_sees_what_became_of_it() {
    let (mut api, there) = connected().await;
    api.whatsapp.deliver("shop", received("A1", words("Hello"), None)).await.unwrap();
    there.wait("the question", |t| t.said().len() == 1).await;
    let conversation = there.said()[0]["conversation"].as_i64().unwrap();

    // A person at Chatwoot writes at any time, also when the sending hours are over.
    let over = json!({ "timezone": "UTC", "from": "00:00", "until": "00:00", "outside": true });
    api.call("devices.change_settings", json!({ "send_hours": over })).await;
    let mut answer = there.answer(900, conversation, "**Hi Ana**, see [our page](https://a.id/x)");
    answer["content_attributes"] = json!({ "in_reply_to_external_id": "WAID:A1" });
    // Twice, as Chatwoot does when the first answer was lost.
    assert_eq!((knock(&api, DOOR, &answer).await, knock(&api, DOOR, &answer).await), (200, 200));
    // And through the address without a device: the inbox says which one it is.
    let more = there.answer(901, conversation, "And this");
    assert_eq!(knock(&api, "/chatwoot/webhook", &more).await, 200);
    let all = wait_sent(&api, 2).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(sent(&api).len(), 2, "each answer once");
    assert_eq!((all[0].0.as_str(), all[0].1.text()), (FRIEND, Some("*Hi Ana*, see our page (https://a.id/x)")));
    let first = api.whatsapp.sent.lock()[0].clone();
    assert_eq!(first.reply.map(|q| q.id), Some("A1".into()));

    // The ticks of WhatsApp. The status is shown at the message of the agent.
    let read = LinkEvent::Receipt {
        ids: vec![first.id.clone()],
        chat: FRIEND.into(),
        from: FRIEND.into(),
        lid: None,
        read: true,
        at: now(),
    };
    api.whatsapp.tell("shop", read).await;
    there.wait("the tick", |t| t.statuses(900).iter().any(|s| s["status"] == "read")).await;
    // None of it came back as a new message.
    assert_eq!(there.said().len(), 1);

    // A file, reached at the address of Chatwoot and not at the name it has for the world.
    there.has.lock().files.insert("our roof.jpg".into(), sample("photo.jpg"));
    let mut file = there.answer(902, conversation, "Look");
    let url = "https://chat.example.com/rails/active_storage/blobs/our%20roof.jpg";
    file["attachments"] = json!([{ "id": 1, "file_type": "image", "data_url": url }]);
    assert_eq!(knock(&api, DOOR, &file).await, 200);
    let all = wait_sent(&api, 3).await;
    assert!(matches!(&all[2].1, Content::Image { caption: Some(c), .. } if c == "Look"), "{:?}", all[2]);

    // An agent takes a message back.
    let mut gone = there.answer(900, conversation, "This message was deleted");
    (gone["event"], gone["content_attributes"]) = ("message_updated".into(), json!({ "deleted": true }));
    assert_eq!(knock(&api, DOOR, &gone).await, 200);
    for _ in 0..500 {
        if api.core.message("shop", &first.id).await.unwrap().deleted_at.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(api.core.message("shop", &first.id).await.unwrap().deleted_at.is_some());
    tokio::time::sleep(Duration::from_millis(300)).await;
    let notes = there.said().iter().filter(|m| m["content"] == "This message was deleted on WhatsApp.").count();
    assert_eq!(notes, 0, "the agent knows, because they did it");
}

#[tokio::test]
async fn nothing_of_an_agent_gets_lost_without_a_word() {
    let (mut api, there) = connected().await;
    // An agent begins, with a person who has no conversation yet.
    let begin = |id: i64, phone: &str| {
        let mut begin = there.answer(id, 500 + id, "Good morning");
        begin["conversation"]["meta"] = json!({ "sender": { "phone_number": phone } });
        begin
    };
    assert_eq!(knock(&api, DOOR, &begin(2, "")).await, 200);
    there.wait("no number", |t| t.statuses(2).iter().any(|s| s["status"] == "failed")).await;
    assert!(there.statuses(2)[0]["why"].as_str().unwrap().contains("no phone number"));

    // "Retry" in Chatwoot sets the status back. It is sent again, and only then.
    let mut again = begin(2, "+6281200000009");
    again["event"] = "message_updated".into();
    let before = sent(&api).len();
    assert_eq!(knock(&api, DOOR, &again).await, 200);
    let all = wait_sent(&api, before + 1).await;
    assert_eq!(all.last().unwrap().0, "6281200000009@s.whatsapp.net");
    assert_eq!(knock(&api, DOOR, &again).await, 200);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(sent(&api).len(), before + 1);

    // One that never arrived, because the gateway was away. Chatwoot clears the reason when somebody presses "retry".
    let mut lost = begin(8, "+6281200000009");
    lost["event"] = "message_updated".into();
    assert_eq!(knock(&api, DOOR, &lost).await, 200);
    lost["content_attributes"] = json!({ "external_error": null });
    assert_eq!(knock(&api, DOOR, &lost).await, 200);
    wait_sent(&api, before + 2).await;
    // Another time the person has it already. Nothing is sent again, and the ticks come back.
    let id = api.whatsapp.sent.lock().last().unwrap().id.clone();
    let read = LinkEvent::Receipt {
        ids: vec![id],
        chat: "6281200000009@s.whatsapp.net".into(),
        from: "6281200000009@s.whatsapp.net".into(),
        lid: None,
        read: true,
        at: now(),
    };
    api.whatsapp.tell("shop", read).await;
    let ticks = |t: &Chatwoot| t.statuses(8).iter().filter(|s| s["status"] == "read").count();
    there.wait("the ticks", |t| ticks(t) == 1).await;
    assert_eq!(knock(&api, DOOR, &lost).await, 200);
    there.wait("the ticks once more", |t| ticks(t) == 2).await;
    // After a stop as well.
    api.core.show_again(None).await;
    assert!(ticks(&there) >= 3, "{:?}", there.statuses(8));
    assert_eq!(sent(&api).len(), before + 2);

    // An older Chatwoot cannot show a failure at the message, so it becomes a note.
    there.has.lock().old = true;
    there.has.lock().conversations.push(json!({ "id": 503, "contact_id": 1 }));
    assert_eq!(knock(&api, DOOR, &begin(3, "")).await, 200);
    there.wait("a note", |t| t.said().iter().any(|m| m["private"] == true)).await;

    // Notes between agents, own remarks and other kinds of events stay where they are.
    let before = sent(&api).len();
    for (name, value) in [
        ("private", json!(true)),
        ("source_id", json!("WAID:A1")),
        ("message_type", json!("incoming")),
        ("event", json!("conversation_updated")),
    ] {
        let mut quiet = begin(4, "+6281200000009");
        quiet[name] = value;
        assert_eq!(knock(&api, DOOR, &quiet).await, 200);
    }
    // Nobody else may speak for an agent.
    let forged = api.http.post(format!("{}{DOOR}", api.base)).json(&begin(5, "+6281200000009")).send().await.unwrap();
    assert_eq!(forged.status(), 401);
    let mut other = begin(6, "+6281200000009");
    other["conversation"]["inbox_id"] = 8.into();
    assert_eq!(knock(&api, DOOR, &other).await, 401);
    assert_eq!(knock(&api, "/chatwoot/webhook/nobody", &begin(6, "")).await, 404);
    api.call("chatwoot.connect", json!({ "paused": true })).await;
    assert_eq!(knock(&api, DOOR, &begin(7, "+6281200000009")).await, 503, "the agent sees that it went nowhere");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(sent(&api).len(), before);

    // WhatsApp itself refuses this one, and the agent reads why.
    there.has.lock().old = false;
    api.call("chatwoot.connect", json!({ "paused": false })).await;
    assert_eq!(knock(&api, DOOR, &begin(1, "+62 812-0000-0463")).await, 200);
    there.wait("a refusal", |t| t.statuses(1).iter().any(|s| s["status"] == "failed")).await;
    let why = there.statuses(1)[0]["why"].clone();
    assert!(why.as_str().unwrap().contains("new chats"), "{why}");
}

#[tokio::test]
async fn a_chatwoot_that_is_away_gets_it_later_and_only_once() {
    let (mut api, there) = connected().await;
    there.has.lock().broken = Some(500);
    api.whatsapp.deliver("shop", received("A1", words("Hello"), None)).await.unwrap();
    for _ in 0..500 {
        if api.call("chatwoot.get", json!({})).await["last"]["error"].is_string() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let last = api.call("chatwoot.get", json!({})).await["last"].clone();
    assert_eq!((&last["state"], &last["status"]), (&json!("waiting"), &json!(500)));
    there.has.lock().broken = None;
    there.wait("the message after all", |t| t.said().len() == 1).await;
}

#[tokio::test]
async fn connecting_says_what_is_wrong() {
    let mut api = Api::linked().await;
    let there = Chatwoot::start().await;
    let path = "/v1/devices/shop/chatwoot";
    let refused = async |change: Value, status: u16, code: &str| {
        let mut wish = there.wish(&api);
        wish.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
        let (got, answer) = api.ask("owner", "PATCH", path, wish).await;
        assert_eq!((got, &answer["error"]["code"]), (status, &json!(code)), "{change}: {answer}");
    };
    refused(json!({ "url": "chat" }), 400, "INVALID_CHATWOOT_URL").await;
    refused(json!({ "url": "http://127.0.0.1:9" }), 502, "CHATWOOT_UNAVAILABLE").await;
    refused(json!({ "token": "wrong" }), 400, "CHATWOOT_UNAUTHORIZED").await;
    refused(json!({ "account_id": 5 }), 400, "CHATWOOT_NOT_FOUND").await;
    refused(json!({ "gateway": null }), 400, "GATEWAY_ADDRESS_NEEDED").await;
    refused(json!({ "inbox_id": 3 }), 400, "CHATWOOT_NOT_FOUND").await;
    let others = json!([
        { "id": 3, "channel_type": "Channel::WebWidget" },
        { "id": 4, "channel_type": "Channel::Api", "webhook_url": "https://shop.example.com/hook", "secret": SECRET },
    ]);
    there.has.lock().inboxes = others.as_array().unwrap().clone();
    refused(json!({ "inbox_id": 3 }), 400, "CHATWOOT_INBOX_KIND").await;
    refused(json!({ "inbox_id": 4 }), 409, "CHATWOOT_INBOX_IN_USE").await;
    assert_eq!(there.has.lock().inboxes[1]["webhook_url"], "https://shop.example.com/hook");

    let mut wish = there.wish(&api);
    (wish["inbox_id"], wish["take_over"]) = (4.into(), true.into());
    api.call("chatwoot.connect", wish).await;
    assert_eq!(there.has.lock().inboxes[1]["webhook_url"], format!("{}{DOOR}", api.base));
    // The token went to one server. Another one does not get it.
    let (status, _) = api.ask("owner", "PATCH", path, json!({ "url": "http://127.0.0.1:9" })).await;
    assert_eq!(status, 400);
    // With conversations in it, the inbox stays the same until somebody disconnects it.
    api.whatsapp.deliver("shop", received("A1", words("Hello"), None)).await.unwrap();
    there.wait("a message", |t| t.said().len() == 1).await;
    let (status, answer) = api.ask("owner", "PATCH", path, json!({ "inbox_id": 5 })).await;
    assert_eq!((status, &answer["error"]["code"]), (409, &json!("CONFIG_HAS_LINKED_CONVERSATIONS")));
    api.call("chatwoot.disconnect", json!({})).await;
    let (status, answer) = api.ask("owner", "GET", path, Value::Null).await;
    assert_eq!((status, &answer["error"]["code"]), (404, &json!("CHATWOOT_NOT_CONNECTED")));

    // An older Chatwoot signs nothing. Then the address itself has a secret.
    there.has.lock().old = true;
    there.has.lock().inboxes.clear();
    let made = api.call("chatwoot.connect", there.wish(&api)).await;
    let place = there.has.lock().inboxes.last().unwrap()["webhook_url"].as_str().unwrap().to_owned();
    assert!(place.contains("?secret=") && !made.to_string().contains("secret="), "{made}");
    let mut answer = there.answer(1, 77, "Good morning");
    answer["conversation"] =
        json!({ "id": 77, "inbox_id": made["inbox_id"], "meta": { "sender": { "phone_number": "+6281200000009" } } });
    let taken = api.http.post(place).json(&answer).send().await.unwrap();
    assert_eq!(taken.status(), 200);
    wait_sent(&api, 1).await;
}

#[tokio::test]
async fn the_messages_from_before_come_along_once() {
    let mut api = Api::linked().await;
    for id in ["A1", "A2", "A3"] {
        api.whatsapp.deliver("shop", received(id, words(id), None)).await.unwrap();
    }
    let photo = api.core.media.put(&sample("photo.jpg")).await.unwrap();
    let name = Some("image.jpg".to_owned());
    let file =
        wigwag::ops::types::Media { id: Some(photo), mime: Some("image/jpeg".into()), name, ..Default::default() };
    let picture = Content::Image { file, caption: Some("our roof".into()), view_once: false, compress: false };
    api.whatsapp.deliver("shop", received("PIC", picture, None)).await.unwrap();
    let there = Chatwoot::start().await;
    let wish = there.wish(&api);
    api.call("chatwoot.connect", wish).await;
    api.whatsapp.deliver("shop", received("A4", words("A4"), None)).await.unwrap();
    there.wait("the new one", |t| t.said().len() == 1).await;
    let (status, _) =
        api.ask("owner", "POST", "/v1/devices/shop/chatwoot/history", json!({ "timezone": "Mars/Base" })).await;
    assert_eq!(status, 400);
    for _ in 0..2 {
        api.call("chatwoot.bring_history", json!({ "days": 1, "timezone": "Asia/Jakarta", "skip_files": true })).await;
        for _ in 0..500 {
            if api.call("chatwoot.history", json!({})).await["state"] == "completed" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    let said: Vec<Value> = there.said().iter().map(|m| m["content"].clone()).collect();
    // Chatwoot shows the time of the import at each message, so a line above them names the day.
    let day = jiff::Timestamp::now().in_tz("Asia/Jakarta").unwrap().strftime("**%A, %-d %B %Y**").to_string();
    assert_eq!(said[0], "A4");
    assert_eq!(said[2..], ["A1", "A2", "A3", "(image.jpg: not brought along)\nour roof"]);
    assert_eq!((&said[1], &there.said()[1]["private"]), (&json!(day), &json!(true)));
    assert!(there.said()[2]["external_created_at"].is_i64());
}

#[tokio::test]
async fn a_closed_conversation_stays_closed_when_asked() {
    let (mut api, there) = connected().await;
    api.whatsapp.deliver("shop", received("A1", words("Is it in stock?"), None)).await.unwrap();
    there.wait("the first", |t| t.said().len() == 1).await;
    let resolve = |at: usize| there.has.lock().conversations[at]["status"] = "resolved".into();
    let place = |at: usize| there.said()[at]["conversation"].clone();
    let status = |at: usize| there.has.lock().conversations[at]["status"].clone();
    // Without the setting the same conversation goes on.
    resolve(0);
    api.whatsapp.deliver("shop", received("A2", words("Hello?"), None)).await.unwrap();
    there.wait("the second", |t| t.said().len() == 2).await;
    assert_eq!((place(1), status(0)), (place(0), json!("open")));

    api.call("chatwoot.connect", json!({ "new_conversation": true, "pending": true })).await;
    api.whatsapp.deliver("shop", received("A3", words("Open, so it goes on"), None)).await.unwrap();
    there.wait("the third", |t| t.said().len() == 3).await;
    assert_eq!(place(2), place(0));
    resolve(0);
    let answer = Inbound { reply_to: Some("A1".into()), ..received("A4", words("I mean the red one"), None) };
    api.whatsapp.deliver("shop", answer).await.unwrap();
    there.wait("a new conversation", |t| t.said().len() == 4).await;
    assert_ne!(place(3), place(0));
    assert_eq!(status(0), "resolved");
    // It began as pending. What the fake Chatwoot does with an incoming message is its own business.
    assert_eq!(there.has.lock().conversations[1]["asked"], "pending");
    // The question is in the closed one, where Chatwoot does not look for it, so its words come along.
    assert_eq!(there.said()[3]["content"], "> Is it in stock?\n\nI mean the red one");
    // What happens to an old message is a note at its place, and opens nothing.
    let gone = Change::Revoke { target: "A2".into(), by_admin: false };
    api.whatsapp.deliver("shop", received("A5", words(""), Some(gone))).await.unwrap();
    there.wait("the note", |t| t.said().len() == 5).await;
    assert_eq!((place(4), status(0)), (place(0), json!("resolved")));
    assert_eq!(there.has.lock().contacts.len(), 1);
}

#[tokio::test]
async fn an_agent_sends_files_and_calls_people_in_a_group_by_name() {
    let (mut api, there) = connected().await;
    let (group, budi) = ("120363000000000002@g.us", "77000000000009@lid");
    let from = |id: &str, who: &str, name: &str, text: &str| Inbound {
        chat: group.into(),
        sender: who.into(),
        name: name.into(),
        ..received(id, words(text), None)
    };
    api.whatsapp.deliver("shop", from("G1", budi, "Budi Santoso", "Who is coming?")).await.unwrap();
    let call = Inbound {
        mentions: vec![serde_json::from_value(json!(budi)).unwrap()],
        ..from("G2", FRIEND, "Ana", "Ask @77000000000009")
    };
    api.whatsapp.deliver("shop", call).await.unwrap();
    there.wait("the group", |t| t.said().len() == 2).await;
    assert_eq!(there.said()[1]["content"], "**Ana**\nAsk @Budi Santoso");
    let conversation = there.said()[0]["conversation"].as_i64().unwrap();
    assert_eq!(knock(&api, DOOR, &there.answer(900, conversation, "@budi santoso and @Ana: at ten")).await, 200);
    let all = wait_sent(&api, 1).await;
    assert_eq!((all[0].0.as_str(), all[0].1.text()), (group, Some("@77000000000009 and @6281234567890: at ten")));
    let called: Vec<String> = api.whatsapp.sent.lock()[0].extras.mentions.iter().map(|a| a.0.clone()).collect();
    assert_eq!(called, [budi, FRIEND]);

    // Several files and a text in one message: each once, in their order, and the text with the first of them.
    let names = ["roof.jpg", "note.mp3", "price list %202.zip", "clip.mp4"];
    let kinds = ["image", "audio", "file", "video"];
    let bytes = [sample("photo.jpg"), sample("song.mp3"), b"PK\x03\x04 not much".to_vec(), sample("clip.mp4")];
    there.has.lock().files.extend(names.map(str::to_owned).into_iter().zip(bytes));
    let mut many = there.answer(901, conversation, "All of it");
    let base = "https://chat.example.com/rails/active_storage/blobs";
    let coded = |name: &str| name.replace('%', "%25").replace(' ', "%20");
    let files = names.iter().zip(kinds);
    let files = files.map(|(name, kind)| json!({ "file_type": kind, "data_url": format!("{base}/{}", coded(name)) }));
    many["attachments"] = files.collect::<Vec<_>>().into();
    assert_eq!((knock(&api, DOOR, &many).await, knock(&api, DOOR, &many).await), (200, 200));
    let all = wait_sent(&api, 5).await;
    let sent: Vec<&str> = all[1..].iter().map(|(_, content)| content.kind()).collect();
    assert_eq!(sent, ["image", "voice", "document", "video"]);
    let written: Vec<Option<&str>> = all[1..].iter().map(|(_, content)| content.text()).collect();
    assert_eq!(written, [Some("All of it"), None, None, None]);
    let voice = all[2].1.file().unwrap();
    assert!(voice.mime.as_deref().unwrap().starts_with("audio/ogg"), "{voice:?}");
    assert_eq!(all[3].1.file().unwrap().name.as_deref(), Some("price list %202.zip"));
    // A survey, a greeting and an absence notice are sent as well.
    let mut survey = there.answer(902, conversation, "How was it? https://chat.example.com/survey/1");
    survey["message_type"] = "template".into();
    assert_eq!(knock(&api, DOOR, &survey).await, 200);
    assert!(wait_sent(&api, 6).await[5].1.text().unwrap().ends_with("/survey/1"));

    // An agent may tidy up in Chatwoot without touching the chat.
    api.call("chatwoot.connect", json!({ "keep_deleted": true })).await;
    let id = api.whatsapp.sent.lock()[0].id.clone();
    let mut gone = there.answer(900, conversation, "This message was deleted");
    (gone["event"], gone["content_attributes"]) = ("message_updated".into(), json!({ "deleted": true }));
    assert_eq!(knock(&api, DOOR, &gone).await, 200);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(api.core.message("shop", &id).await.unwrap().deleted_at.is_none());
}

#[tokio::test]
async fn only_what_people_write_opens_a_conversation() {
    let (mut api, there) = connected().await;
    let person = |event: &'static str| LinkEvent::Person { event, data: json!({ "id": FRIEND, "removed": false }) };
    api.whatsapp.tell("shop", person("contact.picture")).await;
    api.whatsapp.tell("shop", person("contact.about")).await;
    api.call("messages.send_text", json!({ "to": FRIEND, "text": "From a program", "wait_seconds": 5 })).await;
    let id = api.whatsapp.sent.lock()[0].id.clone();
    let from: String = FRIEND.into();
    let read = LinkEvent::Receipt { ids: vec![id], chat: from.clone(), from, lid: None, read: true, at: now() };
    api.whatsapp.tell("shop", read).await;
    let thumb = Change::Reaction { target: "NOBODY".into(), emoji: "👍".into() };
    let own = Inbound { from_me: true, ..received("T1", words(""), Some(thumb)) };
    api.whatsapp.deliver("shop", own).await.unwrap();

    // A file that Chatwoot does not take is named, and the message comes all the same.
    let facts = Some(wigwag::ops::types::Facts { size: 90 << 20, ..Default::default() });
    let file = wigwag::ops::types::Media {
        name: Some("plan.psd".into()),
        mime: Some("image/vnd.adobe.photoshop".into()),
        facts,
        ..Default::default()
    };
    let large = Content::Document { file, caption: Some("The last one".into()) };
    api.whatsapp.deliver("shop", received("A1", large, None)).await.unwrap();
    there.wait("the large one", |t| t.said().len() == 1).await;
    assert_eq!(there.said()[0]["content"], "(plan.psd: too large for Chatwoot, 90 MB)\nThe last one");
    let has = there.has.lock();
    assert_eq!((has.contacts.len(), has.conversations.len()), (1, 1));
}

#[tokio::test]
async fn every_number_has_its_own_inbox() {
    let (mut api, there) = connected().await;
    let (status, made) = api.ask("owner", "POST", "/v1/devices", json!({ "id": "repairs" })).await;
    assert_eq!(status, 201, "{made}");
    let mut wish = there.wish(&api);
    let path = "/v1/devices/repairs/chatwoot";
    wish["inbox_id"] = 7.into();
    let (status, answer) = api.ask("owner", "PATCH", path, wish.clone()).await;
    assert_eq!((status, &answer["error"]["code"]), (409, &json!("CHATWOOT_INBOX_IN_USE")));
    wish.as_object_mut().unwrap().remove("inbox_id");
    // Two may have the same name, because the number of the inbox counts.
    wish["inbox_name"] = there.has.lock().inboxes[0]["name"].clone();
    let (status, made) = api.ask("owner", "PATCH", path, wish).await;
    assert_eq!((status, &made["inbox_id"]), (200, &json!(8)), "{made}");
    assert_eq!(api.call("chatwoot.list", json!({})).await.as_array().unwrap().len(), 2);
    let places: Vec<Value> = there.has.lock().inboxes.iter().map(|i| i["webhook_url"].clone()).collect();
    assert_eq!(places, [format!("{}{DOOR}", api.base), format!("{}/chatwoot/webhook/repairs", api.base)]);
}

#[tokio::test]
async fn gowas_own_settings_still_work() {
    let there = Chatwoot::start().await;
    let inbox = json!({ "id": 7, "channel_type": "Channel::Api", "webhook_url": "https://gateway.example.com/chatwoot/webhook", "secret": "" });
    there.has.lock().inboxes.push(inbox);
    let wish = wigwag::chatwoot::Wish {
        url: there.url.clone(),
        account_id: 4,
        token: Some("token".into()),
        inbox_id: Some(7),
        secret: Some(SECRET.into()),
        skip_groups: true,
        ..Default::default()
    };
    let api = Api::set(Arc::default(), |s| s.chatwoot = Some((Some("shop".into()), wish))).await;
    let mut api = api.link().await;
    api.whatsapp.deliver("shop", received("A1", words("Hello"), None)).await.unwrap();
    there.wait("a message", |t| t.said().len() == 1).await;
    assert_eq!(knock(&api, "/chatwoot/webhook", &there.answer(1, 200, "Hi")).await, 200);
    wait_sent(&api, 1).await;
    let found = api.call("chatwoot.get", json!({})).await;
    assert_eq!((&found["from_environment"], &found["inbox_id"]), (&json!(true), &json!(7)));
    let (status, _) = api.ask("owner", "DELETE", "/v1/devices/shop/chatwoot", Value::Null).await;
    assert_eq!(status, 409);
}

#[tokio::test]
async fn a_contact_gets_its_name_its_number_and_its_picture() {
    let (api, there) = connected().await;
    let picture = |name: &str| api.whatsapp.world.lock().pictures.insert(FRIEND.into(), name.into());
    let contact = |t: &Chatwoot| t.has.lock().contacts[0].clone();
    picture("ana");
    // Nobody knows the name yet.
    let bare = Inbound { name: String::new(), ..received("A1", words("Hello"), None) };
    api.whatsapp.deliver("shop", bare).await.unwrap();
    there.wait("the first message", |t| t.said().len() == 1).await;
    let made = contact(&there);
    assert_eq!(
        (&made["phone_number"], &made["avatar_url"]),
        (&json!("+6281234567890"), &json!("https://example.com/ana.jpg"))
    );
    assert!(made["name"].as_str().unwrap().contains("6281234567890"), "{made}");
    assert!(made["custom_attributes"].is_null(), "nothing that somebody would have to define first");
    api.whatsapp.deliver("shop", received("A2", words("It is me"), None)).await.unwrap();
    there.wait("the name", |t| contact(t)["name"] == "Ana").await;

    // A new picture, and none at all.
    picture("ana-2");
    let change = |removed: bool| LinkEvent::Person {
        event: "contact.picture",
        data: json!({ "id": FRIEND, "removed": removed }),
    };
    api.whatsapp.tell("shop", change(false)).await;
    there.wait("the new picture", |t| contact(t)["thumbnail"] == "https://example.com/ana-2.jpg").await;
    api.whatsapp.tell("shop", change(true)).await;
    there.wait("no picture", |t| contact(t)["thumbnail"].is_null()).await;

    // Somebody whose number is hidden at first goes on in the same conversation when it is known.
    let (hidden, phone) = ("77000000000001@lid", "6281200000077@s.whatsapp.net");
    let from = |id: &str, chat: &str, lid: Option<&str>| Inbound {
        chat: chat.into(),
        sender: chat.into(),
        sender_lid: lid.map(str::to_owned),
        name: "Citra".into(),
        ..received(id, words(id), None)
    };
    api.whatsapp.deliver("shop", from("C1", hidden, None)).await.unwrap();
    there.wait("the hidden one", |t| t.said().len() == 3).await;
    api.whatsapp.deliver("shop", from("C2", phone, Some(hidden))).await.unwrap();
    there.wait("the same one", |t| t.said().len() == 4).await;
    let said = there.said();
    assert_eq!(said[2]["conversation"], said[3]["conversation"]);
    let has = there.has.lock();
    assert_eq!(has.contacts.len(), 2);
    assert_eq!(
        (&has.contacts[1]["identifier"], &has.contacts[1]["phone_number"]),
        (&json!(hidden), &json!("+6281200000077"))
    );
}

#[tokio::test]
async fn calls_pins_ads_and_quotes_are_shown() {
    let (mut api, there) = connected().await;
    let whatsapp = api.whatsapp.clone();
    let call = |news: CallNews| whatsapp.tell("shop", LinkEvent::Call(news));
    let last = |t: &Chatwoot| t.said().last().map(|m| m["content"].clone()).unwrap_or_default();
    // Nobody took this one.
    call(CallNews { video: true, ..ring("MISSED", "offer") }).await;
    call(ring("MISSED", "terminate")).await;
    there.wait("the missed call", |t| last(t) == "A video call was missed.").await;
    assert_eq!(there.said()[0]["message_type"], "incoming");
    // These were taken, here and on the phone, or belong to a group.
    call(ring("TAKEN", "offer")).await;
    call(ring("TAKEN", "accept")).await;
    call(ring("TAKEN", "terminate")).await;
    call(ring("PHONE", "offer")).await;
    call(CallNews { reason: Some("accepted_elsewhere".into()), ..ring("PHONE", "terminate") }).await;
    call(CallNews { group: Some("1@g.us".into()), ..ring("GROUP", "offer") }).await;
    call(CallNews { group: Some("1@g.us".into()), ..ring("GROUP", "terminate") }).await;
    assert_eq!(api.call("calls.get", json!({ "call": "PHONE" })).await["state"], "answered");
    api.call("devices.change_settings", json!({ "reject_calls": true })).await;
    call(ring("DECLINED", "offer")).await;
    there.wait("the declined call", |t| t.said().len() == 2).await;
    assert_eq!(last(&there), "A call came in. It was declined, because this number takes no calls.");

    // What stands above a message: that it was passed on, the ad, and the words it answers.
    let mut origin = Origin { forwarded: true, ..Origin::default() };
    origin.referral.insert("ad_title".into(), "Rainy days sale".into());
    origin.referral.insert("source_url".into(), "https://fb.me/1".into());
    let ad = Inbound { origin: Some(origin), ..received("AD", words("Is this still on?"), None) };
    api.whatsapp.deliver("shop", ad).await.unwrap();
    there.wait("the ad", |t| t.said().len() == 3).await;
    assert_eq!(
        last(&there),
        "_Forwarded_\n**Came through an ad:** Rainy days sale\nhttps://fb.me/1\nIs this still on?"
    );
    let origin = Origin { quoted_body: Some("We close at five.\nSee you!".into()), ..Origin::default() };
    let answer =
        Inbound { reply_to: Some("OLD".into()), origin: Some(origin), ..received("Q1", words("Which day?"), None) };
    api.whatsapp.deliver("shop", answer).await.unwrap();
    there.wait("the answer", |t| t.said().len() == 4).await;
    assert_eq!(last(&there), "> We close at five.\n> See you!\n\nWhich day?");
    // Chatwoot shows the quoted message itself when it has it.
    let answer = Inbound { reply_to: Some("AD".into()), ..received("Q2", words("Hello?"), None) };
    api.whatsapp.deliver("shop", answer).await.unwrap();
    there.wait("the second answer", |t| t.said().len() == 5).await;
    assert_eq!(
        (last(&there), &there.said()[4]["content_attributes"]["in_reply_to"]),
        (json!("Hello?"), &there.said()[2]["id"])
    );

    let (heard, url) = crate::hooks::receiver().await;
    api.call("webhooks.create", json!({ "url": url, "events": ["message.pinned"] })).await;
    let pin = |id: &str, on: bool| received(id, words(""), Some(Change::Pin { target: "AD".into(), on }));
    api.whatsapp.deliver("shop", pin("P1", true)).await.unwrap();
    api.whatsapp.deliver("shop", pin("P2", false)).await.unwrap();
    there.wait("the pins", |t| t.said().len() == 7).await;
    let said = there.said();
    assert_eq!((&said[5]["content"], &said[5]["private"]), (&json!("Ana pinned this message."), &json!(true)));
    assert_eq!(said[6]["content"], "Ana unpinned this message.");
    let told = crate::people::told(&mut api, "message.pinned").await;
    assert_eq!((&told[0]["pinned_message_id"], &told[0]["pinned"]), (&json!("AD"), &json!(true)));
    // Other programs learn where the conversation is.
    crate::automation::until("the webhook", async || !heard.lock().is_empty()).await;
    let place = json!({ "account_id": 4, "inbox_id": 7, "conversation_id": said[5]["conversation"] });
    assert_eq!(heard.lock()[0]["payload"]["chatwoot"], place);
}

#[tokio::test]
async fn a_number_with_two_forms_is_one_person() {
    let (mut api, there) = connected().await;
    // Chatwoot has the long form, WhatsApp the short one.
    there.has.lock().contacts.push(json!({ "id": 100, "name": "Rui", "phone_number": "+5511987654331" }));
    let short = "551187654331@s.whatsapp.net";
    let from =
        Inbound { chat: short.into(), sender: short.into(), name: "Rui S".into(), ..received("R1", words("Oi"), None) };
    api.whatsapp.deliver("shop", from).await.unwrap();
    there.wait("the message", |t| t.said().len() == 1).await;
    let contacts = there.has.lock().contacts.clone();
    assert_eq!((contacts.len(), &contacts[0]["name"]), (1, &json!("Rui")));
    // The long form reaches the person who is known here, and one that only WhatsApp knows.
    for (asked, reached) in [("+55 11 98765-4331", short), ("+52 1 55 1234 5631", "525512345631@s.whatsapp.net")] {
        let made = api.call("messages.send_text", json!({ "to": asked, "text": "Oi", "wait_seconds": 5 })).await;
        assert_eq!((&made["chat"], &made["state"]), (&json!(reached), &json!("accepted")));
    }
    // An agent begins in Chatwoot, with the long form.
    let mut begin = there.answer(900, 600, "Bom dia");
    begin["conversation"]["meta"] = json!({ "sender": { "phone_number": "+5521987654331" } });
    assert_eq!(knock(&api, DOOR, &begin).await, 200);
    assert_eq!(wait_sent(&api, 3).await[2].0, "552187654331@s.whatsapp.net");
}

#[tokio::test]
async fn an_answer_reads_the_chat_and_a_bot_signs_nothing() {
    let (mut api, there) = connected().await;
    api.call("chatwoot.connect", json!({ "sign": true, "no_previews": true, "phone_as_note": true })).await;
    api.whatsapp.deliver("shop", received("A1", words("Hello"), None)).await.unwrap();
    there.wait("the question", |t| t.said().len() == 1).await;
    let conversation = there.said()[0]["conversation"].as_i64().unwrap();
    let chat = json!({ "chat": FRIEND });
    assert_eq!(api.call("chats.get", chat.clone()).await["unread"], 1);
    assert_eq!(knock(&api, DOOR, &there.answer(900, conversation, "See https://a.id")).await, 200);
    let mut bot = there.answer(901, conversation, "I am a robot");
    bot["sender"] = json!({ "name": "Helper", "type": "agent_bot" });
    assert_eq!(knock(&api, DOOR, &bot).await, 200);
    let all = wait_sent(&api, 2).await;
    assert!(matches!(&all[0].1, Content::Text { text, link_preview: false } if text.contains("Budi")), "{:?}", all[0]);
    assert_eq!(all[1].1.text(), Some("I am a robot"));
    assert_eq!(api.call("chats.get", chat.clone()).await["unread"], 0);

    // Someone may want to see on the phone what is still to be read.
    api.call("chatwoot.connect", json!({ "keep_unread": true })).await;
    api.whatsapp.deliver("shop", received("A2", words("And now?"), None)).await.unwrap();
    there.wait("the second question", |t| t.said().len() == 2).await;
    assert_eq!(knock(&api, DOOR, &there.answer(902, conversation, "Soon")).await, 200);
    wait_sent(&api, 3).await;
    assert_eq!(api.call("chats.get", chat).await["unread"], 1);

    // What somebody writes on the phone is a note here, because that was asked for.
    let own = Inbound { from_me: true, ..received("P1", words("I called them"), None) };
    api.whatsapp.deliver("shop", own).await.unwrap();
    there.wait("the note", |t| t.said().len() == 3).await;
    assert_eq!((&there.said()[2]["private"], &there.said()[2]["message_type"]), (&json!(true), &json!("outgoing")));

    // An agent hears once that WhatsApp is away, and the answers go out later.
    api.call("devices.stop", json!({})).await;
    for id in [903, 904] {
        assert_eq!(knock(&api, DOOR, &there.answer(id, conversation, "Are you there?")).await, 200);
    }
    there.wait("the word about it", |t| t.said().len() == 4).await;
    let note = there.said()[3].clone();
    assert_eq!(note["private"], true);
    assert_eq!(note["content"], "This number is stopped in Wigwag. Answers wait and go out when it is back.");
    api.call("devices.start", json!({})).await;
    wait_sent(&api, 5).await;
    assert_eq!(there.said().len(), 4, "said once");
}

#[tokio::test]
async fn an_agent_links_the_number_again_from_a_note() {
    let (mut api, there) = connected().await;
    let own = api.call("devices.get", json!({})).await["jid"].as_str().unwrap().to_owned();
    api.call("chatwoot.connect", json!({ "link_page": true })).await;
    for (id, text) in [("L1", "Hello"), ("L2", "Anyone?")] {
        api.whatsapp.deliver("shop", received(id, words(text), None)).await.unwrap();
    }
    there.wait("the questions", |t| t.said().len() == 2).await;
    let conversation = there.said()[0]["conversation"].as_i64().unwrap();

    api.whatsapp.no_hands.store(true, std::sync::atomic::Ordering::Relaxed);
    api.call("devices.logout", json!({})).await;
    assert_eq!(knock(&api, DOOR, &there.answer(910, conversation, "We are here")).await, 200);
    there.wait("the note", |t| t.said().len() == 3).await;
    let note = there.said()[2].clone();
    let text = note["content"].as_str().unwrap();
    assert!(note["private"] == true && text.starts_with("This number is no longer linked with WhatsApp."), "{note}");
    let code = text.split_once("/link#").expect(text).1.split_whitespace().next().unwrap().to_owned();

    // Another conversation hears of the same link.
    let other = received("L3", words("Hi"), None);
    let other =
        Inbound { chat: "6281299999999@s.whatsapp.net".into(), sender: "6281299999999@s.whatsapp.net".into(), ..other };
    api.whatsapp.deliver("shop", other).await.unwrap();
    there.wait("the other person", |t| t.said().len() == 4).await;
    let second = there.said()[3]["conversation"].as_i64().unwrap();
    assert_ne!(second, conversation);
    assert_eq!(knock(&api, DOOR, &there.answer(911, second, "Hello")).await, 200);
    there.wait("the second note", |t| t.said().len() == 5).await;
    assert!(there.said()[4]["content"].as_str().unwrap().contains(&code));

    let (status, begun) = crate::link_page::talk(&api, "begin", json!({ "code": code })).await;
    assert_eq!((status, &begun["now"]["state"]), (200, &json!("codes")));
    api.whatsapp.tell("shop", LinkEvent::Online { jid: own, name: "Shop".into() }).await;
    there.wait("the good news", |t| t.said().len() == 7).await;
    for news in &there.said()[5..] {
        assert!(news["private"] == true && news["content"].as_str().unwrap().contains("linked with WhatsApp again"));
    }
    wait_sent(&api, 2).await;
}
