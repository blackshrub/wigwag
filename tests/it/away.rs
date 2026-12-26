//! A number without a connection: stopped on purpose, pushed out by another program, turned away, or cut off.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{Value, json};
use wigwag::core::Core;
use wigwag::engine::fake::Fake;
use wigwag::engine::{LinkEvent, Sink};

use crate::common::{Api, settings};

fn told(core: &Core, name: &str) -> Vec<Value> {
    let all = core.events_after(0, 1000).unwrap();
    all.into_iter().filter(|e| e.event == name).map(|e| e.data).collect()
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..800 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never came: {what}");
}

async fn summary(api: &mut Api) -> String {
    api.call("devices.health", json!({})).await["summary"].as_str().unwrap().to_owned()
}

fn cut() -> LinkEvent {
    LinkEvent::Offline { reason: "read error: connection reset".into() }
}

#[tokio::test]
async fn a_stopped_device_stays_stopped_after_a_restart_and_keeps_its_link() {
    let mut api = Api::linked().await;
    api.call("devices.stop", json!({})).await;
    assert_eq!(api.call("devices.get", json!({})).await["state"], "stopped");
    assert_eq!(told(&api.core, "device.disconnected"), [json!({ "reason": "stopped", "auto_reconnect": false })]);
    assert_eq!(summary(&mut api).await, "Somebody stopped this device.");
    // The library's own news about the old connection changes nothing, and neither does the timer.
    api.whatsapp.tell("shop", LinkEvent::Broken).await;
    api.core.hurry("shop");
    api.core.look_after().await.unwrap();
    let waits = api.call("messages.send_text", json!({ "to": "6281200000002", "text": "Later" })).await;
    let refused = api.ask("owner", "GET", "/v1/devices/shop/contacts/6281200000002/picture", Value::Null).await.1;
    assert_eq!(refused["error"]["code"], "DEVICE_STOPPED", "{refused}");
    assert_eq!(api.ask("owner", "GET", "/v1/devices/shop/qr", Value::Null).await.0, 409);

    // The next start of the program leaves it alone.
    let after = Arc::new(Fake::remembering(&api.whatsapp));
    let core = Core::start(api.core.store.clone(), after.clone(), settings()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(after.opened.lock().len(), 0);
    let device = core.device("shop").await.unwrap();
    assert_eq!((device.state, device.jid.is_some(), device.waiting), ("stopped", true, 1));

    // Started again it works as before, without a new code, and what waited goes out.
    api.call("devices.start", json!({})).await;
    until("online", || api.core.is_online("shop")).await;
    for _ in 0..500 {
        if api.call("messages.get", json!({ "id": waits["id"] })).await["state"] == "read" {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the message never went out");
}

#[tokio::test]
async fn a_number_can_be_linked_again_after_every_kind_of_goodbye() {
    let mut api = Api::linked().await;
    let number = api.call("devices.get", json!({})).await["jid"].clone();
    api.call("devices.change_settings", json!({ "mark_read": true })).await;
    let link = async |api: &mut Api| {
        let scan = api.call("devices.qr", json!({})).await;
        assert!(scan["linked"] == false && scan["code"].is_string(), "{scan}");
        until("online", || api.core.is_online("shop")).await;
        let device = api.call("devices.get", json!({})).await;
        assert_eq!((&device["jid"], &device["state"]), (&number, &json!("logged_in")));
    };
    // Logged out here. WhatsApp never takes the keys of that link again.
    api.call("devices.logout", json!({})).await;
    link(&mut api).await;
    // Logged out while it was stopped.
    api.call("devices.stop", json!({})).await;
    api.call("devices.logout", json!({})).await;
    link(&mut api).await;
    // Removed on the phone, noticed at once or at the next connection.
    for on_connect in [false, true] {
        api.whatsapp.kill("shop");
        let gone = LinkEvent::LoggedOut { reason: "LoggedOut".into(), code: 401, on_connect };
        api.whatsapp.tell("shop", gone).await;
        assert!(!api.core.is_online("shop"));
        assert!(summary(&mut api).await.starts_with("The link with the phone ended."));
        link(&mut api).await;
    }
    assert_eq!(api.call("devices.settings", json!({})).await["mark_read"], true);
    assert_eq!(told(&api.core, "device.logged_out").len(), 4);
}

#[tokio::test]
async fn a_goodbye_that_comes_late_does_not_end_the_next_link() {
    let mut api = Api::linked().await;
    let old: Arc<dyn Sink> = api.whatsapp.ear("shop");
    api.call("devices.reconnect", json!({})).await;
    until("online", || api.core.is_online("shop")).await;
    let gone = LinkEvent::LoggedOut { reason: "LoggedOut".into(), code: 401, on_connect: false };
    for event in [gone, cut(), LinkEvent::Replaced, LinkEvent::Refused { code: 429, said: None }] {
        old.event("shop", event).await;
    }
    let device = api.call("devices.get", json!({})).await;
    assert!(device["state"] == "logged_in" && device["jid"].is_string(), "{device}");
    assert_eq!(told(&api.core, "device.logged_out").len(), 0);
}

#[tokio::test]
async fn another_program_with_the_same_login_is_named_and_not_fought() {
    let mut api = Api::linked().await;
    api.whatsapp.tell("shop", LinkEvent::Replaced).await;
    assert!(!api.core.is_online("shop"), "it said connected while nothing came in");
    api.core.hurry("shop");
    api.core.look_after().await.unwrap();
    until("online", || api.core.is_online("shop")).await;

    // Again. Two programs would push each other out for ever.
    api.whatsapp.tell("shop", LinkEvent::Replaced).await;
    let left = told(&api.core, "device.disconnected");
    let again: Vec<_> = left.iter().map(|e| (e["reason"].as_str().unwrap(), e["auto_reconnect"] == true)).collect();
    assert_eq!(again, [("replaced", true), ("replaced", false)]);
    api.core.look_after().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!api.core.is_online("shop"));
    assert!(summary(&mut api).await.starts_with("Another program uses the login of this device"));
    // Until a person says so.
    api.call("devices.reconnect", json!({})).await;
    until("online", || api.core.is_online("shop")).await;
}

#[tokio::test]
async fn a_number_that_is_turned_away_says_why_and_tries_again_later() {
    let mut api = Api::linked().await;
    let refused = || LinkEvent::Refused { code: 429, said: None };
    api.whatsapp.tell("shop", refused()).await;
    let says = summary(&mut api).await;
    assert!(says.contains("Too many connections came from this internet address (code 429)"), "{says}");
    assert!(says.ends_with("The next try is within 1 minute."), "{says}");
    // The same answer again and again is told once, and each pause is longer.
    for _ in 0..4 {
        api.core.reconnect_for("shop", "away").await.unwrap();
        until("online", || api.core.is_online("shop")).await;
        api.whatsapp.tell("shop", refused()).await;
    }
    let says = summary(&mut api).await;
    assert!(says.ends_with("The next try is within 16 minutes."), "{says}");
    api.core.hurry("shop");
    api.core.look_after().await.unwrap();
    until("online", || api.core.is_online("shop")).await;
}

#[tokio::test]
async fn a_network_that_was_down_brings_the_number_back_by_itself() {
    let api = Api::linked().await;
    api.whatsapp.away.store(true, Ordering::Relaxed);
    api.whatsapp.tell("shop", cut()).await;
    let opened = || api.whatsapp.opened.lock()["shop"];
    let before = opened();
    for _ in 0..3 {
        api.core.hurry("shop");
        api.core.look_after().await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(opened(), before, "nothing is opened while WhatsApp cannot be reached");
    api.whatsapp.away.store(false, Ordering::Relaxed);
    api.core.hurry("shop");
    api.core.look_after().await.unwrap();
    until("online", || api.core.is_online("shop")).await;
    let log = told(&api.core, "device.disconnected");
    assert_eq!(log, [json!({ "reason": "read error: connection reset", "auto_reconnect": true })]);
}

#[tokio::test]
async fn a_short_cut_stays_quiet_when_asked() {
    let mut api = Api::linked().await;
    until("connected", || told(&api.core, "device.connected").len() == 1).await;
    api.call("devices.change_settings", json!({ "tell_offline_after": 1 })).await;
    let number = api.call("devices.get", json!({})).await["jid"].as_str().unwrap().to_owned();
    api.whatsapp.tell("shop", cut()).await;
    assert_eq!(api.call("devices.get", json!({})).await["state"], "disconnected");
    api.whatsapp.tell("shop", LinkEvent::Online { jid: number, name: "Demo".into() }).await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!((told(&api.core, "device.disconnected").len(), told(&api.core, "device.connected").len()), (0, 1));
    // A longer one is told.
    api.whatsapp.tell("shop", cut()).await;
    until("disconnected", || told(&api.core, "device.disconnected").len() == 1).await;
}

#[tokio::test]
async fn a_number_shows_once_a_day_that_it_is_in_use() {
    let mut api = Api::linked().await;
    let shown = || api.whatsapp.world.lock().presence.iter().map(|(_, online)| *online).collect::<Vec<_>>();
    for _ in 0..3 {
        api.core.look_after().await.unwrap();
    }
    until("offline again", || shown().len() == 2).await;
    assert_eq!(shown(), [true, false], "WhatsApp unlinks a device that never shows itself");
    // A number that was asked to stay online stays so over a new connection.
    api.call("profile.presence", json!({ "presence": "online" })).await;
    assert_eq!(api.call("devices.settings", json!({})).await["show_online"], true);
    api.call("devices.reconnect", json!({})).await;
    until("online again", || api.whatsapp.world.lock().presence.len() == 4).await;
    api.call("devices.change_settings", json!({ "show_online": false })).await;
    let all: Vec<_> = api.whatsapp.world.lock().presence.iter().map(|(_, online)| *online).collect();
    assert_eq!(all, [true, false, true, true, false]);
}

#[tokio::test]
async fn many_numbers_connect_one_after_another_when_the_program_starts() {
    let api = Api::start().await;
    for n in 0..16 {
        let id = format!("n{n}");
        assert_eq!(api.ask("owner", "POST", "/v1/devices", json!({ "id": id })).await.0, 201);
        api.ask("owner", "GET", &format!("/v1/devices/{id}/qr"), Value::Null).await;
        until("online", || api.core.is_online(&id)).await;
    }
    let after = Arc::new(Fake::remembering(&api.whatsapp));
    let core = Core::start(api.core.store.clone(), after.clone(), settings()).await.unwrap();
    assert!(after.opened.lock().len() <= 11, "all at once");
    until("all sixteen", || (0..16).all(|n| core.is_online(&format!("n{n}")))).await;
    assert!(after.opened.lock().values().all(|times| *times == 1));
}
