//! To whom a message goes and when, and what is kept about the people behind it.

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use wigwag::content::Content;
use wigwag::core::now;
use wigwag::engine::{Inbound, Known, LinkEvent, Past, PastChat};
use wigwag::ops::types::{Address, Media, Typing};

use crate::automation::until;
use crate::common::Api;
use crate::content::{received, words};
use crate::people::told;

const FRIEND: &str = "6281234567890";
const FRIEND_JID: &str = "6281234567890@s.whatsapp.net";
const HIDDEN: &str = "99887766554433@lid";
const TEXT: &str = "/v1/devices/shop/messages/text";

fn sent_to(api: &Api) -> Vec<(String, String)> {
    let sent = api.whatsapp.sent.lock();
    sent.iter().map(|m| (m.chat.clone(), m.content.text().unwrap_or_default().to_owned())).collect()
}

/// Hours that are over at any moment the test runs, or that never end.
fn hours(closed: bool) -> Value {
    json!({ "send_hours": { "timezone": "Asia/Jakarta", "from": "00:00", "until": "00:00", "outside": closed } })
}

#[tokio::test]
async fn first_messages_wait_for_the_sending_hours_and_answers_do_not() {
    let mut api = Api::linked().await;
    let (ana, ben, cici) = ("6281200000041", "6281200000042", "6281200000043");
    api.call("devices.change_settings", hours(true)).await;
    let text = |to: &str, text: &str| json!({ "to": to, "text": text });
    let first = api.call("messages.send_text", text(ana, "to Ana")).await["id"].clone();
    let second = api.call("messages.send_text", text(ben, "to Ben")).await["id"].clone();
    until("a reason", async || {
        let one = api.call("messages.get", json!({ "id": first })).await;
        one["error_code"] == "OUTSIDE_SEND_HOURS" && one["error"].as_str().unwrap().contains("begin at")
    })
    .await;
    // A code for a login cannot wait, and whoever writes gets an answer.
    let mut code = text(cici, "Your code is 1234");
    code["any_hour"] = true.into();
    api.call("messages.send_text", code).await;
    until("the code", async || sent_to(&api).len() == 1).await;
    let from_ana = format!("{ana}@s.whatsapp.net");
    let hello = Inbound { chat: from_ana.clone(), sender: from_ana.clone(), ..received("H1", words("Hello?"), None) };
    api.whatsapp.deliver("shop", hello).await.unwrap();
    until("what waited for Ana", async || sent_to(&api).len() == 2).await;
    api.call("messages.send_text", text(ana, "an answer")).await;
    until("the answer", async || sent_to(&api).len() == 3).await;
    assert_eq!(sent_to(&api)[1..], [(from_ana.clone(), "to Ana".into()), (from_ana, "an answer".into())]);

    // A blast stays where it is instead of filling the queue.
    let people = json!([{ "to": "6281200000051" }, { "to": "6281200000052" }]);
    let content = json!({ "type": "text", "text": "News" });
    let blast = json!({ "name": "News", "content": content, "recipients": people, "interval_seconds": 1 });
    let blast = api.call("blasts.create", blast).await["id"].clone();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let counts = api.call("blasts.get", json!({ "id": blast })).await["counts"].clone();
    assert_eq!((&counts["total"], &counts["sent"]), (&json!(2), &json!(0)), "{counts}");

    // New hours count at once, also for what waits.
    let waiting = api.call("messages.get", json!({ "id": second })).await;
    assert_eq!(waiting["error_code"], "OUTSIDE_SEND_HOURS");
    api.call("devices.change_settings", hours(false)).await;
    until("what waited for Ben", async || sent_to(&api).iter().any(|(_, text)| text == "to Ben")).await;
    let done = api.call("messages.get", json!({ "id": second })).await;
    assert_eq!(done["error_code"], Value::Null, "{done}");

    let bad = json!({ "send_hours": { "timezone": "Mars", "from": "08:00", "until": "20:00" } });
    assert_eq!(api.ask("owner", "PATCH", "/v1/devices/shop/settings", bad).await.0, 400);
    let bad = json!({ "send_hours": { "timezone": "UTC", "from": "08:00", "until": "20:00", "days": [8] } });
    assert_eq!(api.ask("owner", "PATCH", "/v1/devices/shop/settings", bad).await.0, 400);
}

#[tokio::test]
async fn a_message_can_go_to_a_username() {
    let mut api = Api::linked().await;
    let sent = api.call("messages.send_text", json!({ "to": "@Demo", "text": "Hi", "wait_seconds": 20 })).await;
    assert_eq!(sent["chat"], "628123450002@s.whatsapp.net", "{sent}");
    for (name, status, code) in [
        ("@nobody.here", 404, "USERNAME_NOT_FOUND"),
        ("@guarded", 409, "USERNAME_NEEDS_KEY"),
        ("@a", 400, "VALIDATION_ERROR"),
        ("@no-dash", 400, "VALIDATION_ERROR"),
    ] {
        let (got, answer) = api.ask("owner", "POST", TEXT, json!({ "to": name, "text": "Hi" })).await;
        assert_eq!((got, answer["error"]["code"].as_str().unwrap()), (status, code), "{name}: {answer}");
    }
    let content = json!({ "type": "text", "text": "Later" });
    let plan = json!({ "to": "@demo", "content": content, "first_at": now() + 3600 });
    assert_eq!(api.call("schedules.create", plan).await["to"], "628123450002@s.whatsapp.net");
    // A key that may write to one person may do so by the name of that person.
    let limits = json!({ "only_to": ["628123450002"] });
    let key = json!({ "name": "Agent", "permissions": ["send"], "limits": limits });
    let key = api.call("keys.create", key).await["secret"].as_str().unwrap().to_owned();
    assert_eq!(api.ask(&key, "POST", TEXT, json!({ "to": "@demo", "text": "Hi" })).await.0, 202);
}

#[tokio::test]
async fn a_number_that_only_sends_keeps_nothing_of_what_comes_in() {
    let mut api = Api::linked().await;
    api.call("devices.change_settings", json!({ "only_send": true })).await;
    api.call("rules.create", json!({ "name": "All", "reply": { "type": "text", "text": "Hello" } })).await;
    api.whatsapp.deliver("shop", received("IN1", words("a secret"), None)).await.unwrap();
    let past = Past {
        chats: vec![PastChat {
            id: "6281200000061@s.whatsapp.net".into(),
            last_at: Some(now()),
            ..PastChat::default()
        }],
        messages: vec![received("OLD1", words("an old secret"), None)],
        ..Past::default()
    };
    api.whatsapp.tell("shop", LinkEvent::Past(past)).await;
    let typing = LinkEvent::Typing { chat: FRIEND_JID.into(), who: FRIEND_JID.into(), lid: None, state: "composing" };
    api.whatsapp.tell("shop", typing).await;
    let sent = api.call("messages.send_text", json!({ "to": FRIEND, "text": "Your order left" })).await;
    until("the receipt", async || api.call("messages.get", json!({ "id": sent["id"] })).await["state"] == "read").await;
    let all = api.call("messages.list", json!({})).await;
    assert_eq!(all["messages"].as_array().unwrap().len(), 1, "only what it sent: {all}");
    let log = api.call("events.list", json!({ "after": 0, "limit": 500 })).await.to_string();
    assert!(!log.contains("secret") && !log.contains("composing"), "{log}");
    assert!(api.call("messages.search", json!({ "query": "secret" })).await["messages"].as_array().unwrap().is_empty());
    assert_eq!(sent_to(&api).len(), 1, "no rule answers");

    // The word that ends the blasts still works, and so do the changes the number makes itself.
    api.whatsapp.deliver("shop", received("IN2", words("stop"), None)).await.unwrap();
    assert_eq!(api.call("opt_outs.list", json!({})).await[0]["source"], "message");
    api.call("messages.edit", json!({ "id": sent["id"], "text": "Your order arrived" })).await;
    assert_eq!(api.call("messages.get", json!({ "id": sent["id"] })).await["text"], "Your order arrived");
}

#[tokio::test]
async fn a_rule_can_answer_one_kind_of_message() {
    let mut api = Api::linked().await;
    let answer = json!({ "type": "text", "text": "Please write, I cannot listen now." });
    api.call("rules.create", json!({ "name": "No voice", "kinds": ["voice", "audio"], "reply": answer })).await;
    api.whatsapp.deliver("shop", received("T1", words("Hello"), None)).await.unwrap();
    let voice = Content::Voice { file: Media::default(), view_once: false };
    api.whatsapp.deliver("shop", received("V1", voice, None)).await.unwrap();
    until("the answer", async || !sent_to(&api).is_empty()).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(sent_to(&api), [(FRIEND_JID.into(), "Please write, I cannot listen now.".into())]);
    let bad = json!({ "name": "x", "kinds": ["voicemail"], "reply": answer });
    let (status, says) = api.ask("owner", "POST", "/v1/devices/shop/rules", bad).await;
    assert!(status == 400 && says.to_string().contains("voicemail"), "{says}");
}

#[tokio::test]
async fn typing_shows_before_a_message_and_as_long_as_you_ask() {
    let mut api = Api::linked().await;
    let start = Instant::now();
    let slow = json!({ "to": FRIEND, "text": "Let me look", "typing_seconds": 1, "wait_seconds": 20 });
    api.call("messages.send_text", slow).await;
    assert!(start.elapsed() >= Duration::from_secs(1), "it came before the typing was over");
    assert_eq!(api.whatsapp.world.lock().typing[..], [(FRIEND_JID.into(), Typing::Typing)]);
    let long = json!({ "to": FRIEND, "text": "x", "typing_seconds": 61 });
    assert_eq!(api.ask("owner", "POST", TEXT, long).await.0, 400);

    // Kept on until the message is there, or until the time is over.
    let typing = |api: &Api| api.whatsapp.world.lock().typing.clone();
    api.call("chats.typing", json!({ "chat": FRIEND, "state": "recording", "seconds": 600 })).await;
    until("recording", async || typing(&api).ends_with(&[(FRIEND_JID.into(), Typing::Recording)])).await;
    api.call("messages.send_text", json!({ "to": FRIEND, "text": "Done", "wait_seconds": 20 })).await;
    api.whatsapp.world.lock().typing.clear();
    api.call("chats.typing", json!({ "chat": FRIEND, "state": "typing", "seconds": 1 })).await;
    until("the end", async || typing(&api).ends_with(&[(FRIEND_JID.into(), Typing::Stopped)])).await;
    let long = json!({ "state": "typing", "seconds": 601 });
    assert_eq!(api.ask("owner", "POST", &format!("/v1/devices/shop/chats/{FRIEND}/typing"), long).await.0, 400);
}

#[tokio::test]
async fn whether_somebody_is_online_can_be_asked() {
    let mut api = Api::linked().await;
    let off = api.call("contacts.presence", json!({ "contact": "6281200000200" })).await;
    assert_eq!(off["state"], "offline");
    assert!(off["last_seen"].as_i64().unwrap() < now() - 3000, "{off}");
    assert_eq!(api.call("contacts.presence", json!({ "contact": FRIEND })).await["state"], "online");
    // The number is invisible again afterwards.
    assert!(!api.whatsapp.world.lock().presence.last().unwrap().1);
}

#[tokio::test]
async fn your_own_fields_come_with_every_message_and_find_people() {
    let mut api = Api::linked().await;
    let set = |fields: Value| json!({ "contact": FRIEND, "fields": fields });
    api.call("contacts.set_fields", set(json!({ "customer": 4711, "city": "Bandung", "vip": true }))).await;
    let left = api.call("contacts.set_fields", set(json!({ "city": null }))).await;
    assert_eq!(left["fields"], json!({ "customer": 4711, "vip": true }));
    api.whatsapp.deliver("shop", received("F1", words("Hi"), None)).await.unwrap();
    assert_eq!(told(&mut api, "message").await[0]["contact_fields"], json!({ "customer": 4711, "vip": true }));
    for (field, found) in [("customer=4711", 1), ("vip=true", 1), ("vip=false", 0), ("city=Bandung", 0)] {
        let list = api.call("contacts.list", json!({ "field": field })).await;
        assert_eq!(list["total"], found, "{field}: {list}");
    }
    assert_eq!(api.ask("owner", "GET", "/v1/devices/shop/contacts?field=customer", Value::Null).await.0, 400);
    let path = format!("/v1/devices/shop/contacts/{FRIEND}/fields");
    for bad in [json!({ "a": [1] }), json!({ "": 1 }), json!({ "long": "x".repeat(20_000) })] {
        assert_eq!(api.ask("owner", "PATCH", &path, json!({ "fields": bad })).await.0, 400);
    }
    api.call("contacts.erase", json!({ "contact": FRIEND })).await;
    assert_eq!(api.call("contacts.list", json!({ "field": "customer=4711" })).await["total"], 0);
}

#[tokio::test]
async fn who_is_blocked_or_saved_is_known_and_told() {
    let mut api = Api::linked().await;
    until("the first list", async || {
        let listed = "SELECT count(*) FROM people_more WHERE id = ''";
        api.core.store.read_now(|c| c.query_row(listed, [], |r| r.get::<_, i64>(0))).unwrap() == 1
    })
    .await;
    api.call("contacts.save", json!({ "contact": FRIEND, "name": "Ana" })).await;
    api.call("contacts.block", json!({ "contact": "6281200000071" })).await;
    let list = api.call("contacts.list", json!({ "blocked": true })).await;
    assert_eq!((&list["total"], &list["contacts"][0]["id"]), (&json!(1), &json!("6281200000071@s.whatsapp.net")));
    assert_eq!(api.call("contacts.list", json!({ "saved": true })).await["contacts"][0]["saved_name"], "Ana");
    assert_eq!(api.call("contacts.list", json!({ "saved": true, "blocked": true })).await["total"], 0);
    assert_eq!(told(&mut api, "contact.blocked").await, [json!({ "id": "6281200000071@s.whatsapp.net" })]);
    api.call("contacts.blocked", json!({})).await;
    assert_eq!(told(&mut api, "contact.blocked").await.len(), 1, "the list says nothing new");
    api.call("contacts.unblock", json!({ "contact": "6281200000071" })).await;
    assert_eq!(told(&mut api, "contact.unblocked").await.len(), 1);
    assert_eq!(api.call("contacts.list", json!({ "blocked": true })).await["total"], 0);
}

#[tokio::test]
async fn one_person_is_found_by_every_id() {
    let mut api = Api::linked().await;
    // What was kept under the hidden id moves to the number when that comes out.
    api.call("contacts.set_note", json!({ "contact": HIDDEN, "note": "Met at the fair" })).await;
    api.call("contacts.set_fields", json!({ "contact": HIDDEN, "fields": { "city": "Bandung" } })).await;
    api.call("opt_outs.add", json!({ "contact": HIDDEN })).await;
    let before = Inbound { chat: HIDDEN.into(), sender: HIDDEN.into(), ..received("I0", words("Who are you?"), None) };
    api.whatsapp.deliver("shop", before).await.unwrap();
    assert_eq!(api.call("chats.list", json!({})).await["chats"][0]["id"], HIDDEN);
    let known =
        Known { id: FRIEND_JID.into(), lid: Some(HIDDEN.into()), own_name: Some("Ana".into()), ..Known::default() };
    api.whatsapp.tell("shop", LinkEvent::People(vec![known])).await;
    api.whatsapp.deliver("shop", received("I1", words("a green bicycle"), None)).await.unwrap();
    let chats = api.call("chats.list", json!({})).await;
    assert_eq!((&chats["total"], &chats["chats"][0]["unread"]), (&json!(1), &json!(2)), "{chats}");
    let ana = api.call("contacts.get", json!({ "contact": FRIEND })).await;
    assert_eq!((&ana["note"], &ana["fields"]["city"]), (&json!("Met at the fair"), &json!("Bandung")));
    assert_eq!(api.call("opt_outs.list", json!({})).await[0]["chat"], FRIEND_JID);
    assert_eq!(api.call("messages.get", json!({ "id": "I0" })).await["sender"], FRIEND_JID);
    for id in [FRIEND, HIDDEN] {
        assert_eq!(api.call("contacts.get", json!({ "contact": id })).await["id"], FRIEND_JID);
        assert_eq!(api.call("chats.get", json!({ "chat": id })).await["id"], FRIEND_JID);
        assert_eq!(api.call("messages.list", json!({ "chat": id })).await["messages"][0]["id"], "I1");
        let found = api.call("messages.search", json!({ "query": "bicycle", "chat": id })).await;
        assert_eq!(found["messages"][0]["id"], "I1");
    }
    assert_eq!(api.call("contacts.list", json!({ "query": "998877" })).await["contacts"][0]["id"], FRIEND_JID);
    let sent = api.call("messages.send_text", json!({ "to": HIDDEN, "text": "Hi", "wait_seconds": 20 })).await;
    assert_eq!((&sent["chat"], &sent["chat_lid"]), (&json!(FRIEND_JID), &json!(HIDDEN)));

    // Somebody may name this number by its hidden id as well.
    let me = api.call("devices.get", json!({})).await["jid"].as_str().unwrap().to_owned();
    let own = Known { id: me, lid: Some("555@lid".into()), ..Known::default() };
    api.whatsapp.tell("shop", LinkEvent::People(vec![own])).await;
    assert_eq!(api.call("devices.get", json!({})).await["lid"], "555@lid");
    let named = Inbound { mentions: vec![Address("555@lid".into())], ..received("M1", words("@555 look"), None) };
    api.whatsapp.deliver("shop", named).await.unwrap();
    let other = Inbound { mentions: vec![Address(HIDDEN.into())], ..received("M2", words("@Ana look"), None) };
    api.whatsapp.deliver("shop", other).await.unwrap();
    let news = told(&mut api, "message").await;
    let mentioned: Vec<_> = news.iter().map(|m| m["mentions_me"] == true).collect();
    assert_eq!(mentioned, [false, false, true, false], "{news:?}");
}

#[tokio::test]
async fn a_person_can_be_reported_with_their_message() {
    let mut api = Api::linked().await;
    let spam = Inbound { raw: Some(b"raw".to_vec()), ..received("S1", words("You won a prize"), None) };
    api.whatsapp.deliver("shop", spam).await.unwrap();
    api.call("contacts.report", json!({ "contact": FRIEND })).await;
    assert_eq!(api.whatsapp.world.lock().reported[..], [(FRIEND_JID.into(), "S1".into())]);
}

#[tokio::test]
async fn notes_and_favourites_of_the_phone_arrive() {
    let mut api = Api::linked().await;
    let tell = async |event, data| api.whatsapp.tell("shop", LinkEvent::Person { event, data }).await;
    tell("contact.phone_note", json!({ "id": FRIEND_JID, "note": "Wants a discount" })).await;
    tell("contact.favorites", json!({ "ids": [FRIEND_JID, "6281200000072@s.whatsapp.net"] })).await;
    tell("contact.favorites", json!({ "ids": [FRIEND_JID] })).await;
    let ana = api.call("contacts.get", json!({ "contact": FRIEND })).await;
    assert_eq!((&ana["phone_note"], &ana["favorite"]), (&json!("Wants a discount"), &json!(true)), "{ana}");
    assert_eq!(api.call("contacts.get", json!({ "contact": "6281200000072" })).await["favorite"], false);
    assert_eq!(told(&mut api, "contact.phone_note").await.len(), 1);
}

#[tokio::test]
async fn a_contact_card_needs_no_phone_number() {
    let mut api = Api::linked().await;
    let cards = json!([{ "name": "Shop", "email": "hi@example.com", "url": "https://example.com" }]);
    api.call("messages.send_contacts", json!({ "to": FRIEND, "contacts": cards, "wait_seconds": 20 })).await;
    let bad = json!({ "to": FRIEND, "contacts": [{ "name": "Nobody" }] });
    assert_eq!(api.ask("owner", "POST", "/v1/devices/shop/messages/contacts", bad).await.0, 400);
}
