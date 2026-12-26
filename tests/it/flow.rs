//! The promises in PRODUCT.md, checked against the fake engine.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use parking_lot::Mutex;
use serde_json::{Value, json};
use tempfile::TempDir;
use wigwag::content::Content;
use wigwag::core::{Core, NewDevice, NewMessage, Settings};
use wigwag::engine::fake::Fake;
use wigwag::http::router;
use wigwag::store::Store;

fn settings() -> Settings {
    Settings {
        webhook_secret: "test-secret".into(),
        new_chats_per_minute: 100,
        answer_within: 30,
        ..Default::default()
    }
}

async fn open(dir: &TempDir, engine: Arc<Fake>, settings: Settings) -> Arc<Core> {
    Core::start(Store::open(&dir.path().join("t.db")).unwrap(), engine, settings).await.unwrap()
}

async fn linked(core: &Arc<Core>) {
    core.add_device(NewDevice { id: Some("shop".into()), ..Default::default() }).await.unwrap();
    core.login("shop").await.unwrap();
    until(|| async { core.is_online("shop") }).await;
}

async fn until<F: Future<Output = bool>>(check: impl Fn() -> F) {
    for _ in 0..1000 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("it did not happen within 10 seconds");
}

fn to(chat: &str, text: &str) -> NewMessage {
    NewMessage {
        device: "shop".into(),
        chat: chat.into(),
        content: Content::Text { text: text.into(), link_preview: false },
        extras: Default::default(),
        reply_to: None,
        idempotency_key: None,
        send_at: None,
        metadata: None,
    }
}

async fn state(core: &Core, id: &str) -> &'static str {
    core.message("shop", id).await.unwrap().state
}

#[tokio::test]
async fn a_message_is_followed_until_it_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(&dir, Arc::default(), settings()).await;
    linked(&core).await;
    let m = core.send(to("6281200000001", "hello")).await.unwrap();
    assert_eq!(m.state, "queued");
    until(|| async { state(&core, &m.id).await == "read" }).await;
}

#[tokio::test]
async fn a_crash_before_the_answer_loses_nothing_and_repeats_the_same_id() {
    let dir = tempfile::tempdir().unwrap();
    let before = Arc::new(Fake::default());
    before.lose_answers.store(true, Ordering::Relaxed);
    let core = open(&dir, before.clone(), settings()).await;
    linked(&core).await;
    let ids: Vec<String> = {
        let mut ids = Vec::new();
        for n in 0..50 {
            ids.push(core.send(to(&format!("62812000{n:05}"), "hello")).await.unwrap().id);
        }
        ids
    };
    until(|| async { before.seen.lock().len() == 50 }).await;
    assert_eq!(state(&core, &ids[0]).await, "sending", "no answer means it is not called accepted");

    let after = Arc::new(Fake::remembering(&before));
    let core = open(&dir, after, settings()).await;
    for id in &ids {
        until(|| async { matches!(state(&core, id).await, "accepted" | "delivered" | "read") }).await;
    }
    let seen = before.seen.lock().clone();
    assert_eq!(seen.len(), 50, "a retry must reuse the message id");
    assert!(seen.values().all(|n| *n == 2));
}

#[tokio::test]
async fn twenty_crashes_in_a_row_lose_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let first = Arc::new(Fake::default());
    first.lose_answers.store(true, Ordering::Relaxed);
    let core = open(&dir, first.clone(), settings()).await;
    linked(&core).await;
    let mut ids = Vec::new();
    for n in 0..20 {
        ids.push(core.send(to(&format!("62812000{n:05}"), "hello")).await.unwrap().id);
    }
    until(|| async { first.seen.lock().len() == 20 }).await;
    drop(core);
    for crash in 2..=20 {
        let next = Arc::new(Fake::remembering(&first));
        next.lose_answers.store(true, Ordering::Relaxed);
        let _core = open(&dir, next, settings()).await;
        until(|| async { first.seen.lock().values().all(|n| *n >= crash) }).await;
    }
    let core = open(&dir, Arc::new(Fake::remembering(&first)), settings()).await;
    for id in &ids {
        until(|| async { matches!(state(&core, id).await, "accepted" | "delivered" | "read") }).await;
    }
    assert_eq!(first.seen.lock().len(), 20, "every try reuses the message id");
}

#[tokio::test]
async fn a_refused_version_is_renewed_and_the_device_comes_back_by_itself() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Arc::new(Fake::default());
    engine.outdated.store(true, Ordering::Relaxed);
    let core = open(&dir, engine, settings()).await;
    linked(&core).await;
}

#[tokio::test]
async fn a_restricted_number_stops_new_chats_but_keeps_old_ones() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Arc::new(Fake::default());
    let core = open(&dir, engine.clone(), settings()).await;
    linked(&core).await;
    let wait = Duration::from_secs(5);
    let known = core.send(to("6281200000001", "one")).await.unwrap();
    core.settle("shop", &known.id, wait).await.unwrap();

    let refused = core.send(to("6281200000463", "hello")).await.unwrap();
    let refused = core.settle("shop", &refused.id, wait).await.unwrap();
    assert_eq!(refused.error_code.as_deref(), Some("WA_REACHOUT_TIMELOCK"));
    until(|| async { core.device("shop").await.unwrap().restricted_until.is_some() }).await;

    let fresh = core.send(to("6281200000002", "hello")).await.unwrap();
    assert_eq!(core.settle("shop", &fresh.id, wait).await.unwrap().state, "failed");
    assert!(!engine.seen.lock().contains_key(&fresh.id), "it must not reach WhatsApp");
    let old = core.send(to("6281200000001", "two")).await.unwrap();
    assert_ne!(core.settle("shop", &old.id, wait).await.unwrap().state, "failed");
}

#[tokio::test]
async fn new_chats_go_out_slowly_unless_the_limit_is_zero() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(&dir, Arc::new(Fake::default()), settings()).await;
    linked(&core).await;
    let own = core.device_settings("shop").unwrap();
    let limit = |minute, day| wigwag::rules::DeviceSettings {
        new_chats_per_minute: Some(minute),
        new_chats_per_day: Some(day),
        ..own.clone()
    };
    core.set_device_settings("shop", limit(2, 0)).await.unwrap();
    let mut sent = Vec::new();
    for n in 1..=3 {
        sent.push(core.send(to(&format!("628120000010{n}"), "hello")).await.unwrap().id);
        core.settle("shop", &sent[n - 1], Duration::from_millis(if n < 3 { 5000 } else { 300 })).await.unwrap();
    }
    let third = core.message("shop", &sent[2]).await.unwrap();
    assert_eq!((third.state, third.error_code.as_deref()), ("queued", Some("NEW_CHATS_PACED")));
    assert_eq!(core.message("shop", &sent[1]).await.unwrap().error_code, None);

    core.set_device_settings("shop", limit(0, 0)).await.unwrap();
    let free = core.send(to("6281200000104", "hello")).await.unwrap();
    let free = core.settle("shop", &free.id, Duration::from_secs(5)).await.unwrap();
    assert!(free.state != "queued" && free.error_code.is_none(), "{free:?}");
}

#[tokio::test]
async fn webhooks_are_signed_ordered_and_repeated_with_the_same_id() {
    type Seen = Arc<Mutex<Vec<(HeaderMap, Bytes)>>>;
    let seen = Seen::default();
    let record = seen.clone();
    let app = axum::Router::new().route(
        "/hook",
        post(move |headers: HeaderMap, body: Bytes| async move {
            let mut seen = record.lock();
            seen.push((headers, body));
            if seen.len() == 1 { StatusCode::BAD_GATEWAY } else { StatusCode::OK }
        }),
    );
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/hook", socket.local_addr().unwrap());
    tokio::spawn(async { axum::serve(socket, app).await });

    let dir = tempfile::tempdir().unwrap();
    let events = Some("message.ack".into());
    let core =
        open(&dir, Arc::default(), Settings { webhook_url: Some(url), webhook_events: events, ..settings() }).await;
    linked(&core).await;
    core.send(to("6281200000001", "hello")).await.unwrap();
    until(|| async { seen.lock().len() >= 3 }).await;

    let seen = seen.lock();
    let header = |i: usize, name: &str| seen[i].0[name].to_str().unwrap().to_owned();
    let failed = header(0, "x-webhook-request-id");
    let again =
        (1..seen.len()).find(|&i| header(i, "x-webhook-request-id") == failed).expect("the failed one is repeated");
    assert_eq!(header(again, "x-webhook-attempt"), "2");
    assert_eq!(seen[0].1, seen[again].1);
    use hmac::{KeyInit, Mac};
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(b"test-secret").unwrap();
    mac.update(&seen[0].1);
    assert_eq!(header(0, "x-hub-signature-256"), format!("sha256={}", hex::encode(mac.finalize().into_bytes())));
    let body: Value = serde_json::from_slice(&seen[0].1).unwrap();
    assert_eq!((&body["event"], &body["payload"]["receipt_type"]), (&json!("message.ack"), &json!("delivered")));
}

#[tokio::test]
async fn the_http_api_is_closed_without_a_key_and_answers_like_gowa() {
    let dir = tempfile::tempdir().unwrap();
    let owner_secrets = vec!["wigwag_test".into(), "admin:secret".into()];
    let core = open(&dir, Arc::default(), Settings { owner_secrets, ..settings() }).await;
    let app = router(core.clone());
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", socket.local_addr().unwrap());
    tokio::spawn(async { axum::serve(socket, app).await });
    let http = reqwest::Client::new();

    assert_eq!(http.get(format!("{base}/devices")).send().await.unwrap().status(), 401);
    assert_eq!(http.get(format!("{base}/devices")).bearer_auth("wrong").send().await.unwrap().status(), 401);
    assert_eq!(
        http.get(format!("{base}/devices")).basic_auth("admin", Some("secret")).send().await.unwrap().status(),
        200
    );

    let call = |path: &str, key: &str, body: Value| {
        http.post(format!("{base}{path}")).bearer_auth("wigwag_test").header("Idempotency-Key", key).json(&body).send()
    };
    assert_eq!(call("/devices", "", json!({ "device_id": "shop" })).await.unwrap().status(), 200);
    let offline = call("/send/message", "", json!({ "phone": "6281200000001", "message": "hello" })).await.unwrap();
    assert_eq!(offline.status(), 409);
    core.login("shop").await.unwrap();
    until(|| async { core.is_online("shop") }).await;

    let body = json!({ "phone": "6281200000001", "message": "hello" });
    let first: Value = call("/send/message", "order-1", body.clone()).await.unwrap().json().await.unwrap();
    assert_eq!(first["code"], "SUCCESS");
    assert!(first["message"].as_str().unwrap().starts_with("Message sent to 6281200000001@s.whatsapp.net"), "{first}");
    let again: Value = call("/send/message", "order-1", body).await.unwrap().json().await.unwrap();
    assert_eq!(first["results"]["message_id"], again["results"]["message_id"], "one key, one message");
    let other = call("/send/message", "order-1", json!({ "phone": "6281200000001", "message": "something else" }))
        .await
        .unwrap();
    assert_eq!(other.status(), 409);
    let local = call("/v1/devices/shop/messages/text", "", json!({ "to": "0812000", "text": "hello" })).await.unwrap();
    assert_eq!(local.status(), 400);
}
