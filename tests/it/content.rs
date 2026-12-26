//! Every kind of message with real files, from the request to what WhatsApp gets, and back.

use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use crate::common::Api;
use axum::routing::get;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};
use wigwag::content::Content;
use wigwag::engine::{Change, Inbound};
use wigwag::ops::types::{Facts, Media};

const FRIEND: &str = "6281234567890";
const FRIEND_JID: &str = "6281234567890@s.whatsapp.net";

/// Samples made by ffmpeg itself, so every one is a real file of its type.
static SAMPLES: LazyLock<tempfile::TempDir> = LazyLock::new(|| {
    let dir = tempfile::tempdir().unwrap();
    let picture = ["-f", "lavfi", "-i", "testsrc=size=900x600:rate=10:duration=2"];
    let sound = ["-f", "lavfi", "-i", "sine=frequency=440:duration=3"];
    let one = ["-frames:v", "1"];
    let make = |name: &str, input: &[&str], options: &[&str]| {
        let done = Command::new("ffmpeg")
            .args(["-v", "error", "-y"])
            .args(input)
            .args(options)
            .arg(dir.path().join(name))
            .status()
            .expect("these tests need ffmpeg");
        assert!(done.success(), "{name}");
    };
    make("photo.jpg", &picture, &one);
    make("photo.png", &picture, &one);
    make("photo.webp", &picture, &one);
    make("clip.gif", &["-f", "lavfi", "-i", "testsrc=size=320x200:rate=5:duration=2"], &[]);
    let both: Vec<&str> = picture.iter().chain(&sound).copied().collect();
    make("clip.mp4", &both, &["-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"]);
    make("clip.webm", &both, &["-c:v", "libvpx", "-c:a", "libopus", "-shortest"]);
    make("song.mp3", &sound, &[]);
    make("song.wav", &sound, &[]);
    make("note.ogg", &sound, &["-c:a", "libopus"]);
    std::fs::write(dir.path().join("offer.pdf"), b"%PDF-1.7\n%a small one\n").unwrap();
    dir
});

pub fn sample(name: &str) -> Vec<u8> {
    std::fs::read(SAMPLES.path().join(name)).unwrap()
}

fn base64(name: &str) -> Value {
    json!({ "base64": STANDARD.encode(sample(name)), "name": name })
}

/// Sends one message and gives back what WhatsApp got.
async fn send(api: &mut Api, kind: &str, mut body: Value) -> (Value, Content) {
    body["to"] = FRIEND.into();
    body["wait_seconds"] = 20.into();
    let answer = api.call(&format!("messages.send_{kind}"), body).await;
    assert!(["accepted", "delivered", "read"].contains(&answer["state"].as_str().unwrap()), "{kind}: {answer}");
    let sent = api.whatsapp.sent.lock();
    let found = sent.iter().find(|m| answer["id"] == m.id.as_str()).unwrap_or_else(|| panic!("{kind} never arrived"));
    (answer, found.content.clone())
}

fn file_of(content: &Content) -> &Media {
    content.file().unwrap_or_else(|| panic!("no file in {content:?}"))
}

/// What ffprobe says about a stored file.
fn probe(path: &Path) -> String {
    let show = "stream=codec_name,width,height,sample_rate,channels:format=format_name";
    let out = Command::new("ffprobe").args(["-v", "error", "-of", "csv=p=0", "-show_entries", show]).arg(path).output();
    String::from_utf8(out.unwrap().stdout).unwrap()
}

#[tokio::test]
async fn files_reach_whatsapp_in_a_form_it_shows() {
    let mut api = Api::linked().await;
    for (kind, from, mime, inside) in [
        ("image", "photo.jpg", "image/jpeg", "mjpeg,900,600"),
        ("image", "photo.png", "image/png", "png,900,600"),
        ("image", "photo.webp", "image/jpeg", "mjpeg,900,600"),
        ("video", "clip.mp4", "video/mp4", "h264,900,600"),
        ("video", "clip.webm", "video/mp4", "h264,900,600"),
        ("gif", "clip.gif", "video/mp4", "h264,320,200"),
        ("gif", "clip.mp4", "video/mp4", "h264"),
        ("video_note", "clip.mp4", "video/mp4", "h264"),
        ("voice", "song.mp3", "audio/ogg; codecs=opus", "opus,48000,1"),
        ("voice", "song.wav", "audio/ogg; codecs=opus", "opus,48000,1"),
        ("voice", "note.ogg", "audio/ogg; codecs=opus", "opus,48000,1"),
        ("audio", "song.mp3", "audio/mpeg", "mp3"),
        ("audio", "song.wav", "audio/", ""),
        ("sticker", "photo.png", "image/webp", "webp,512,512"),
        ("document", "offer.pdf", "application/pdf", ""),
        ("document", "photo.jpg", "image/jpeg", "mjpeg,900,600"),
    ] {
        let (_, content) = send(&mut api, kind, json!({ "file": base64(from) })).await;
        let file = file_of(&content);
        let found = file.mime.as_deref().unwrap();
        assert!(found.starts_with(mime), "{from} as {kind} became {found}");
        let inner = probe(file.file.as_ref().unwrap());
        assert!(inner.contains(inside), "{from} as {kind}: {inner}");
        let facts = file.facts.as_ref().unwrap_or_else(|| panic!("nothing is known about {from}"));
        let size = std::fs::metadata(file.file.as_ref().unwrap()).unwrap().len();
        assert_eq!(facts.size, size, "{from} as {kind}");
        match kind {
            "image" => assert!(facts.thumbnail.is_some() && facts.width == Some(900), "{facts:?}"),
            "video" | "gif" | "video_note" => {
                assert!(facts.thumbnail.is_some() && facts.seconds == Some(2), "{facts:?}")
            }
            "voice" => {
                let wave = STANDARD.decode(facts.waveform.as_deref().unwrap()).unwrap();
                assert!(wave.len() == 64 && wave.iter().any(|v| *v > 0) && facts.seconds == Some(3), "{facts:?}");
            }
            "audio" => assert_eq!(facts.seconds, Some(3)),
            "document" => assert_eq!(file.name.as_deref(), Some(from)),
            _ => {}
        }
    }
    // An animated picture stays animated as a sticker.
    let (_, content) = send(&mut api, "sticker", json!({ "file": base64("clip.gif") })).await;
    let file = file_of(&content);
    assert!(std::fs::read(file.file.as_ref().unwrap()).unwrap().windows(4).any(|w| w == b"ANIM"));
    assert!(file.facts.as_ref().unwrap().animated);
}

#[tokio::test]
async fn a_file_can_come_from_a_link_a_form_or_an_id() {
    let mut api = Api::linked().await;
    let web = axum::Router::new()
        .route("/a/photo.jpg", get(|| async { sample("photo.jpg") }))
        .route("/gone.jpg", get(|| async { axum::http::StatusCode::NOT_FOUND }));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let site = format!("http://{}", socket.local_addr().unwrap());
    tokio::spawn(async { axum::serve(socket, web).await });

    let (answer, content) = send(&mut api, "image", json!({ "file": { "url": format!("{site}/a/photo.jpg") } })).await;
    assert_eq!(file_of(&content).name.as_deref(), Some("photo.jpg"));
    let id = answer["content"]["file"]["id"].clone();
    let (_, content) = send(&mut api, "document", json!({ "file": { "id": id }, "caption": "Again" })).await;
    assert_eq!(content.text(), Some("Again"));

    let path = "/v1/devices/shop/messages/image";
    let missing = json!({ "to": FRIEND, "file": { "url": format!("{site}/gone.jpg") } });
    let (status, refused) = api.ask("owner", "POST", path, missing).await;
    assert_eq!(status, 422, "{refused}");
    let wrong = json!({ "to": FRIEND, "file": base64("offer.pdf") });
    let (status, refused) = api.ask("owner", "POST", path, wrong).await;
    assert_eq!((status, &refused["error"]["code"]), (415, &json!("MEDIA_UNSUPPORTED")), "{refused}");
    let mut half = sample("photo.jpg");
    half.truncate(300);
    let half = json!({ "to": FRIEND, "file": { "base64": STANDARD.encode(half) } });
    let (status, refused) = api.ask("owner", "POST", path, half).await;
    assert_eq!((status, &refused["error"]["code"]), (422, &json!("MEDIA_BROKEN")), "{refused}");

    let part = |name: &str| Part::bytes(sample(name)).file_name(name.to_owned());
    let post = async |kind: &str, form: Form| {
        let url = format!("{}/v1/devices/shop/messages/{kind}", api.base);
        let answer = api.http.post(url).bearer_auth("owner").multipart(form).send().await.unwrap();
        let status = answer.status().as_u16();
        (status, answer.json::<Value>().await.unwrap())
    };
    let form = || Form::new().text("to", FRIEND).text("wait_seconds", "20");
    let image = form().text("caption", "From a form").text("view_once", "true").part("file", part("photo.png"));
    let (status, answer) = post("image", image).await;
    assert_eq!((status, &answer["text"]), (202, &json!("From a form")), "{answer}");
    assert_eq!(answer["content"]["view_once"], true);
    let (status, answer) = post("document", form().part("file", part("offer.pdf"))).await;
    assert_eq!((status, &answer["content"]["file"]["name"]), (202, &json!("offer.pdf")), "{answer}");

    // Several files in one form are an album.
    let album =
        form().part("items", part("photo.jpg")).part("items", part("clip.mp4")).part("items", part("photo.png"));
    let (status, answer) = post("album", album).await;
    assert_eq!((status, answer["parts"].as_array().unwrap().len()), (202, 3), "{answer}");
    let last = answer["parts"][2].as_str().unwrap();
    for _ in 0..500 {
        if api.whatsapp.sent.lock().iter().any(|m| m.id == last) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let sent = api.whatsapp.sent.lock();
    let start = sent.iter().position(|m| answer["id"] == m.id.as_str()).unwrap();
    let kinds: Vec<&str> = sent[start..].iter().map(|m| m.content.kind()).collect();
    assert_eq!(kinds, ["album", "image", "video", "image"]);
    let place = sent[start + 2].extras.album.clone().unwrap();
    assert_eq!((json!(place.0), place.1), (answer["id"].clone(), 1));
}

#[tokio::test]
async fn every_other_kind_arrives() {
    let mut api = Api::linked().await;
    let reply = json!({ "type": "reply", "id": "yes", "text": "Yes" });
    let open = json!({ "type": "url", "text": "Open", "url": "https://example.com" });
    let card = json!({ "file": base64("photo.jpg"), "text": "One", "buttons": [open] });
    for (kind, body) in [
        ("text", json!({ "text": "Hi @6281234567890", "mentions": [FRIEND], "disappearing_seconds": 86400 })),
        ("location", json!({ "latitude": -6.2, "longitude": 106.8, "name": "Monas", "picture": base64("photo.jpg") })),
        ("live_location", json!({ "latitude": -6.2, "longitude": 106.8, "caption": "On my way" })),
        (
            "contacts",
            json!({ "contacts": [{ "name": "Ana", "phone": "+62 812-0000-0001" }, { "name": "Budi", "phone": "6281200000002" }] }),
        ),
        ("poll", json!({ "question": "Lunch?", "options": ["Rice", "Noodles"] })),
        ("quiz", json!({ "question": "2 + 2?", "options": ["3", "4"], "correct": "4" })),
        ("event", json!({ "name": "Opening", "starts_at": 4102444800i64, "place": { "latitude": 1, "longitude": 2 } })),
        ("list", json!({ "text": "Pick", "button": "Menu", "sections": [{ "rows": [{ "id": "a", "title": "A" }] }] })),
        ("buttons", json!({ "text": "Sure?", "buttons": [reply, open], "file": base64("photo.png") })),
        ("carousel", json!({ "text": "Offers", "cards": [card, card] })),
        ("product", json!({ "owner": FRIEND, "product_id": "9", "title": "Bag", "file": base64("photo.jpg") })),
    ] {
        let (answer, content) = send(&mut api, kind, body).await;
        assert_eq!((&answer["kind"], content.kind()), (&json!(kind), kind));
    }
    let secrets: Vec<bool> = api.whatsapp.sent.lock().iter().map(|m| m.extras.secret.is_some()).collect();
    assert_eq!(secrets.iter().filter(|s| **s).count(), 3);

    // The one general route takes them all.
    let any = json!({ "type": "poll", "to": FRIEND, "question": "Tea?", "options": ["Yes", "No"], "choices": 2 });
    let poll = api.call("messages.send", any).await;
    assert_eq!(poll["kind"], "poll");
    let text = "/v1/devices/shop/messages";
    for (body, says) in [
        (json!({ "type": "poll", "to": FRIEND, "question": "Tea?", "options": ["Yes"] }), "options"),
        (json!({ "type": "text", "to": FRIEND, "text": "x", "mention_all": true }), "mention_all"),
        (json!({ "type": "location", "to": FRIEND, "latitude": 91, "longitude": 0 }), "latitude"),
        (json!({ "type": "smoke", "to": FRIEND }), "smoke"),
    ] {
        let (status, refused) = api.ask("owner", "POST", text, body).await;
        assert!(status == 400 && refused["error"]["message"].as_str().unwrap().contains(says), "{says}: {refused}");
    }
}

#[tokio::test]
async fn a_location_shows_your_own_picture() {
    let mut api = Api::linked().await;
    let small = |content: &Content| {
        let (Content::Location { picture: Some(p), .. } | Content::LiveLocation { picture: Some(p), .. }) = content
        else {
            panic!("no picture on {content:?}");
        };
        STANDARD.decode(p.facts.as_ref().unwrap().thumbnail.as_ref().unwrap()).unwrap()
    };
    let place = |name: &str| json!({ "latitude": -6.2, "longitude": 106.8, "picture": base64(name) });
    for (kind, name) in [("location", "photo.jpg"), ("location", "photo.png"), ("live_location", "photo.webp")] {
        let jpeg = small(&send(&mut api, kind, place(name)).await.1);
        assert!(jpeg.starts_with(&[0xFF, 0xD8]) && jpeg.len() < 60_000, "{name} became {} bytes", jpeg.len());
        std::fs::write(api.folder().join("small.jpg"), jpeg).unwrap();
        assert!(probe(&api.folder().join("small.jpg")).starts_with("mjpeg,300,200"));
    }
    // One that came in with a picture keeps it when it goes on to somebody else, and lists stay small.
    let facts = Facts { thumbnail: Some(STANDARD.encode(sample("photo.jpg"))), ..Facts::default() };
    let picture = Some(Media { facts: Some(facts), ..Media::default() });
    let content = Content::Location { latitude: 1.0, longitude: 2.0, name: None, address: None, url: None, picture };
    api.whatsapp.deliver("shop", received("L1", content, None)).await.unwrap();
    let list = api.call("messages.list", json!({ "chat": FRIEND })).await.to_string();
    assert!(!list.contains("thumbnail"), "{list}");
    let sent = api.call("messages.forward", json!({ "id": "L1", "to": "6281200000002", "wait_seconds": 20 })).await;
    let all = api.whatsapp.sent.lock();
    assert!(!small(&all.iter().find(|m| sent["id"] == m.id.as_str()).unwrap().content).is_empty());
}

#[tokio::test]
async fn a_link_shows_what_its_page_says() {
    let mut api = Api::linked().await;
    let page = "<title>Shop</title><meta property=\"og:title\" content=\"Fresh fish\">\
        <meta name=\"description\" content=\"Every day\"><meta property=\"og:image\" content=\"/p.jpg\">";
    let web = axum::Router::new()
        .route("/", get(move || async move { axum::response::Html(page) }))
        .route("/p.jpg", get(|| async { sample("photo.jpg") }));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let site = format!("http://{}/", socket.local_addr().unwrap());
    tokio::spawn(async { axum::serve(socket, web).await });
    let body = json!({ "text": format!("Look: {site}"), "link_preview": true });
    let (_, content) = send(&mut api, "text", body).await;
    let Content::Link { url, text, title, description, picture } = content else { panic!("{content:?}") };
    assert_eq!((url, text.unwrap()), (site.clone(), format!("Look: {site}")));
    assert_eq!((title.as_deref(), description.as_deref()), (Some("Fresh fish"), Some("Every day")));
    assert!(picture.unwrap().facts.unwrap().thumbnail.is_some());
    // A page that is down does not stop the message.
    let (_, content) = send(&mut api, "link", json!({ "url": "http://127.0.0.1:9/x" })).await;
    let Content::Link { title, .. } = content else { panic!("{content:?}") };
    assert_eq!(title.as_deref(), Some("127.0.0.1:9"));
}

#[tokio::test]
async fn a_text_keeps_its_lines_and_a_broken_one_is_explained() {
    let mut api = Api::linked().await;
    let (_, content) = send(&mut api, "text", json!({ "text": "One\n\n- *two*\n\t`three`" })).await;
    assert_eq!(content.text(), Some("One\n\n- *two*\n\t`three`"));
    let raw = format!("{{\"to\": \"{FRIEND}\", \"text\": \"One\ntwo\"}}");
    let url = format!("{}/v1/devices/shop/messages/text", api.base);
    let ask = api.http.post(url).bearer_auth("owner").header("content-type", "application/json").body(raw);
    let answer: Value = ask.send().await.unwrap().json().await.unwrap();
    let says = answer["error"]["message"].as_str().unwrap();
    assert!(says.contains("line 2") && says.contains("A line break inside a text is written as \\n"), "{says}");
}

/// YouTube, Shopee, X and TikTok describe a page only to programs they know, and some do it late in the page.
#[tokio::test]
async fn a_preview_comes_from_shops_that_ask_who_is_there_and_is_read_once() {
    let mut api = Api::linked().await;
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let shop = move |headers: axum::http::HeaderMap| async move {
        count.fetch_add(1, Ordering::Relaxed);
        let who = headers["user-agent"].to_str().unwrap().to_owned();
        let tags = if who.starts_with("WhatsApp/") && who.contains("Wigwag") {
            "<meta property=\"og:title\" content=\"Caf&#233; mug &#8211; red\"><meta property='og:image' content='/none.jpg'>\
             <meta name='twitter:image' content='/p.jpg'>"
        } else {
            "<title>Log in</title>"
        };
        axum::response::Html(format!("<head><script>{}</script>{tags}</head>", "x".repeat(900_000)))
    };
    let web = axum::Router::new()
        .route("/mug", get(shop))
        .route("/p.jpg", get(|| async { sample("photo.jpg") }))
        .route("/silent", get(|| async { std::future::pending::<()>().await }));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let site = format!("http://{}", socket.local_addr().unwrap());
    tokio::spawn(async { axum::serve(socket, web).await });
    for _ in 0..3 {
        let (_, content) = send(&mut api, "link", json!({ "url": format!("{site}/mug") })).await;
        let Content::Link { title, picture, .. } = content else { panic!("{content:?}") };
        assert_eq!(title.as_deref(), Some("Caf\u{e9} mug \u{2013} red"));
        assert!(picture.is_some());
    }
    assert_eq!(asked.load(Ordering::Relaxed), 1);
    // A page that never answers holds a message up for some seconds and no longer.
    let start = Instant::now();
    let (_, content) = send(&mut api, "link", json!({ "url": format!("{site}/silent") })).await;
    assert!(matches!(content, Content::Link { picture: None, .. }), "{content:?}");
    assert!(start.elapsed() < Duration::from_secs(9), "{:?}", start.elapsed());
}

#[tokio::test]
async fn one_request_is_one_message_and_can_wait_or_be_taken_back() {
    let api = Api::linked().await;
    let post = async |key: &str, text: &str| {
        let url = format!("{}/v1/devices/shop/messages/text", api.base);
        let body = json!({ "to": FRIEND, "text": text, "metadata": { "order": 7 } });
        let answer = api.http.post(url).bearer_auth("owner").header("idempotency-key", key).json(&body);
        let answer = answer.send().await.unwrap();
        (answer.status().as_u16(), answer.json::<Value>().await.unwrap())
    };
    let (_, first) = post("k1", "Hello").await;
    let (status, again) = post("k1", "Hello").await;
    assert_eq!((status, &again["id"], &again["metadata"]["order"]), (202, &first["id"], &json!(7)));
    let (status, other) = post("k1", "Bye").await;
    assert_eq!((status, &other["error"]["code"]), (409, &json!("IDEMPOTENCY_KEY_REUSED")));

    let at = wigwag::core::now();
    let path = "/v1/devices/shop/messages/text";
    let later = json!({ "to": FRIEND, "text": "Later", "send_at": at + 3600 });
    let (_, later) = api.ask("owner", "POST", path, later).await;
    let soon = json!({ "to": FRIEND, "text": "Soon", "send_at": at + 2, "wait_seconds": 10 });
    let (_, soon) = api.ask("owner", "POST", path, soon).await;
    assert_ne!(soon["state"], "queued");
    assert!(wigwag::core::now() >= at + 2);
    let cancel = |id: &Value| format!("/v1/devices/shop/messages/{}/cancel", id.as_str().unwrap());
    let (status, gone) = api.ask("owner", "POST", &cancel(&later["id"]), Value::Null).await;
    assert_eq!((status, &gone["state"], &gone["error_code"]), (200, &json!("failed"), &json!("CANCELLED")));
    let (status, refused) = api.ask("owner", "POST", &cancel(&soon["id"]), Value::Null).await;
    assert_eq!((status, &refused["error"]["code"]), (409, &json!("ALREADY_SENT")));
    assert!(!api.whatsapp.sent.lock().iter().any(|m| later["id"] == m.id.as_str()));
}

#[tokio::test]
async fn a_slow_upload_holds_up_its_own_chat_only() {
    let mut api = Api::linked().await;
    api.whatsapp.upload_ms.store(3000, Ordering::Relaxed);
    let image = json!({ "to": "6281200000009", "file": base64("photo.jpg") });
    let image = api.call("messages.send_image", image).await["id"].clone();
    let after = api.call("messages.send_text", json!({ "to": "6281200000009", "text": "After" })).await["id"].clone();
    let start = Instant::now();
    send(&mut api, "text", json!({ "text": "Quick" })).await;
    assert!(start.elapsed() < Duration::from_secs(2), "another chat waited {:?}", start.elapsed());
    for _ in 0..1000 {
        if api.whatsapp.sent.lock().len() == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let order: Vec<Value> = api.whatsapp.sent.lock().iter().map(|m| json!(m.id)).collect();
    assert_eq!(order[1..], [image, after]);
}

pub fn received(id: &str, content: Content, change: Option<Change>) -> Inbound {
    Inbound {
        id: id.into(),
        chat: FRIEND_JID.into(),
        sender: FRIEND_JID.into(),
        from_me: false,
        name: "Ana".into(),
        content,
        change,
        reply_to: None,
        mentions: Vec::new(),
        sender_lid: None,
        origin: None,
        raw: None,
        at: wigwag::core::now(),
    }
}

pub fn words(text: &str) -> Content {
    Content::Text { text: text.into(), link_preview: false }
}

#[tokio::test]
async fn a_received_file_can_be_opened_marked_and_passed_on() {
    let mut api = Api::linked().await;
    let photo = sample("photo.jpg");
    let file = Media { mime: Some("image/jpeg".into()), name: Some("été.jpg".into()), ..Media::default() };
    let content = Content::Image { file, caption: Some("Look".into()), view_once: false, compress: false };
    let message = Inbound { raw: Some(photo.clone()), ..received("IN1", content, None) };
    api.whatsapp.deliver("shop", message).await.unwrap();
    api.call("messages.read", json!({ "id": "IN1" })).await;
    api.call("messages.played", json!({ "id": "IN1" })).await;

    let (http, base) = (api.http.clone(), api.base.clone());
    let get = async |path: &str, range: Option<&str>| {
        let mut request = http.get(format!("{base}/v1{path}")).bearer_auth("owner");
        if let Some(range) = range {
            request = request.header("range", range);
        }
        request.send().await.unwrap()
    };
    let answer = get("/devices/shop/messages/IN1/file", None).await;
    assert_eq!(answer.headers()["content-type"], "image/jpeg");
    assert_eq!(answer.headers()["content-disposition"], "inline; filename*=UTF-8''%C3%A9t%C3%A9.jpg");
    assert_eq!(answer.bytes().await.unwrap(), photo);
    let some = get("/devices/shop/messages/IN1/file", Some("bytes=10-19")).await;
    assert_eq!(some.status(), 206);
    assert_eq!(some.bytes().await.unwrap(), photo[10..20]);

    // A page from a stranger is only ever saved, never opened.
    let page = Media { mime: Some("text/html".into()), ..Media::default() };
    let message = Inbound {
        raw: Some(b"<script>alert(1)</script>".to_vec()),
        ..received("IN2", Content::Document { file: page, caption: None }, None)
    };
    api.whatsapp.deliver("shop", message).await.unwrap();
    let answer = get("/devices/shop/messages/IN2/file", None).await;
    assert_eq!(answer.headers()["content-disposition"], "attachment");
    assert!(answer.headers()["content-security-policy"].to_str().unwrap().contains("sandbox"));

    let sent = api.call("messages.forward", json!({ "id": "IN1", "to": "6281200000002", "wait_seconds": 20 })).await;
    let stored = sent["content"]["file"]["id"].as_str().unwrap().to_owned();
    assert_eq!(get(&format!("/media/{stored}"), None).await.bytes().await.unwrap(), photo);
    let all = api.whatsapp.sent.lock();
    let passed = all.iter().find(|m| sent["id"] == m.id.as_str()).unwrap();
    assert!(passed.extras.forwarded && passed.content.text() == Some("Look"));
}

#[tokio::test]
async fn answers_changes_and_votes_belong_to_their_message() {
    let mut api = Api::linked().await;
    let whatsapp = api.whatsapp.clone();
    let deliver = async |message: Inbound| whatsapp.deliver("shop", message).await.unwrap();
    deliver(received("Q1", words("Are you open?"), None)).await;
    let (_, _) = send(&mut api, "text", json!({ "text": "Yes", "reply_to": "Q1" })).await;
    let quote = whatsapp.sent.lock().last().unwrap().reply.clone().unwrap();
    assert_eq!((quote.author.as_str(), quote.text.as_deref()), (FRIEND_JID, Some("Are you open?")));

    let change = |change: Change| received("C1", words(""), Some(change));
    deliver(change(Change::Edit { target: "Q1".into(), content: Box::new(words("Are you open now?")) })).await;
    let edited = api.call("messages.get", json!({ "id": "Q1" })).await;
    assert_eq!(edited["text"], "Are you open now?");
    assert!(edited["edited_at"].is_i64());
    // Someone else's message cannot be changed by sending an edit for it.
    let foreign = Inbound {
        sender: "6289999999999@s.whatsapp.net".into(),
        ..change(Change::Edit { target: "Q1".into(), content: Box::new(words("hacked")) })
    };
    deliver(foreign).await;
    assert_eq!(api.call("messages.get", json!({ "id": "Q1" })).await["text"], "Are you open now?");

    api.call("messages.react", json!({ "id": "Q1", "emoji": "👍" })).await;
    deliver(change(Change::Reaction { target: "Q1".into(), emoji: "🎉".into() })).await;
    let reactions = api.call("messages.reactions", json!({ "id": "Q1" })).await;
    assert_eq!(reactions.as_array().unwrap().len(), 2, "{reactions}");
    deliver(change(Change::Reaction { target: "Q1".into(), emoji: String::new() })).await;
    let reactions = api.call("messages.reactions", json!({ "id": "Q1" })).await;
    assert_eq!((reactions.as_array().unwrap().len(), &reactions[0]["emoji"]), (1, &json!("👍")));
    let all = api.call("messages.list", json!({})).await;
    let with: Vec<_> = all["messages"].as_array().unwrap().iter().filter(|m| m["reactions"].is_array()).collect();
    assert_eq!((with.len(), &with[0]["id"], &with[0]["reactions"]), (1, &json!("Q1"), &reactions));

    let (poll, _) = send(&mut api, "poll", json!({ "question": "Lunch?", "options": ["Rice", "Noodles"] })).await;
    let target = poll["id"].as_str().unwrap().to_owned();
    for picked in [vec![0], vec![1]] {
        // A second vote of the same person replaces the first.
        deliver(change(Change::Vote { target: target.clone(), sealed: picked, nonce: Vec::new() })).await;
    }
    let votes = api.call("messages.votes", json!({ "id": target })).await;
    assert_eq!((&votes[0]["count"], &votes[1]["count"]), (&json!(0), &json!(1)));
    assert_eq!(votes[1]["voters"][0], FRIEND_JID);

    deliver(change(Change::Revoke { target: "Q1".into(), by_admin: false })).await;
    let gone = api.call("messages.get", json!({ "id": "Q1" })).await;
    assert!(gone["text"].is_null() && gone["content"].is_null() && gone["deleted_at"].is_i64(), "{gone}");
}

#[tokio::test]
async fn the_sharper_copy_of_a_picture_takes_the_place_of_the_first() {
    let mut api = Api::linked().await;
    let picture = |id: &str, caption: Option<&str>| {
        let file = Media { id: Some(id.into()), mime: Some("image/jpeg".into()), ..Media::default() };
        Content::Image { file, caption: caption.map(str::to_owned), view_once: false, compress: false }
    };
    let finer = |id: &str, target: &str| {
        let change = Change::Finer { target: target.into(), content: Box::new(picture("sharp", None)) };
        Inbound { raw: Some(b"sharp".to_vec()), ..received(id, picture("sharp", None), Some(change)) }
    };
    api.whatsapp.deliver("shop", received("SD", picture("small", Some("Look")), None)).await.unwrap();
    api.whatsapp.deliver("shop", finer("HD", "SD")).await.unwrap();
    // The first copy of this one never came.
    api.whatsapp.deliver("shop", finer("ALONE", "LOST")).await.unwrap();
    let list = api.call("messages.list", json!({ "chat": FRIEND_JID })).await;
    let ids: Vec<&str> = list["messages"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["ALONE", "SD"]);
    let kept = api.core.message("shop", "SD").await.unwrap();
    assert!(
        matches!(&kept.content, Some(Content::Image { file, caption: Some(c), .. }) if file.id.as_deref() == Some("sharp") && c == "Look"),
        "{:?}",
        kept.content
    );
}
