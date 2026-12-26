//! The page where somebody links their own number, with nothing but the link they were sent.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use wigwag::engine::LinkEvent;
use wigwag::engine::fake::Fake;

use crate::common::Api;

/// What the page itself sends: no key.
pub async fn talk(api: &Api, what: &str, body: Value) -> (u16, Value) {
    let answer = api.http.post(format!("{}/link/{what}", api.base)).json(&body).send().await.unwrap();
    (answer.status().as_u16(), answer.json().await.unwrap())
}

pub fn code(page: &Value) -> String {
    page["path"].as_str().unwrap().split_once('#').unwrap().1.to_owned()
}

fn scanned() -> LinkEvent {
    LinkEvent::Online { jid: "6281234567890@s.whatsapp.net".into(), name: "Ana".into() }
}

/// A gateway with the device `shop`, whose codes nobody scans until the test does.
async fn waiting() -> Api {
    let whatsapp = Arc::new(Fake::default());
    whatsapp.no_hands.store(true, Ordering::Relaxed);
    let mut api = Api::with(whatsapp, 0).await;
    api.call("devices.create", json!({ "id": "shop" })).await;
    api
}

#[tokio::test]
async fn somebody_links_their_own_number_with_a_link() {
    let mut api = waiting().await;
    let page = api.call("devices.make_link_page", json!({ "name": " Harbour  Bakery ", "tries": 2 })).await;
    let code = code(&page);

    // The link opens this page and nothing else.
    assert_eq!(api.ask(&code, "GET", "/v1/devices", Value::Null).await.0, 401);
    assert_eq!(talk(&api, "now", json!({ "code": "guess" })).await.1["code"], "LINK_ENDED");
    let (status, now) = talk(&api, "now", json!({ "code": code })).await;
    assert_eq!((status, &now["state"], &now["name"]), (200, &json!("ready"), &json!("Harbour Bakery")));
    assert!(!now.to_string().contains("shop"), "{now}");
    assert_eq!(now["shown_as"], "Wigwag");

    let (_, begun) = talk(&api, "begin", json!({ "code": code })).await;
    assert_eq!((&begun["now"]["state"], &begun["now"]["tries_left"]), (&json!("codes"), &json!(1)));
    let picture = format!("{}{}", api.base, begun["now"]["picture"].as_str().unwrap());
    assert_eq!(api.http.get(picture).send().await.unwrap().status(), 200);
    // Pressed again, or the page loaded again: the same code, and no try is gone.
    let (_, again) = talk(&api, "begin", json!({ "code": code })).await;
    assert_eq!(again["now"], begun["now"]);

    // The question is open while the phone scans, and is answered at once.
    let (asked, body) = (Instant::now(), json!({ "code": code, "mark": begun["now"]["mark"] }));
    let scan = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        api.whatsapp.tell("shop", scanned()).await;
    };
    let ((_, now), ()) = tokio::join!(talk(&api, "now", body), scan);
    assert_eq!((&now["state"], &now["picture"]), (&json!("linked"), &Value::Null));
    assert!(asked.elapsed() >= Duration::from_millis(300) && asked.elapsed() < Duration::from_secs(5));

    // Used up, also when the number is unlinked later.
    assert!(api.call("devices.link_page", json!({})).await["linked_at"].is_i64());
    let (status, answer) = api.ask("owner", "POST", "/v1/devices/shop/link-page", json!({})).await;
    assert_eq!((status, &answer["error"]["code"]), (409, &json!("ALREADY_LOGGED_IN")));
    api.call("devices.logout", json!({})).await;
    assert_eq!(talk(&api, "begin", json!({ "code": code })).await.1["now"]["state"], "linked");
    assert_eq!(api.call("devices.get", json!({})).await["jid"], Value::Null);
}

#[tokio::test]
async fn a_link_has_so_many_tries_and_an_end() {
    let mut api = waiting().await;
    let first = code(&api.call("devices.make_link_page", json!({ "tries": 2 })).await);
    // A number that cannot be one costs nothing.
    assert_eq!(talk(&api, "begin", json!({ "code": first, "phone": "0812" })).await.0, 400);
    let (_, typed) = talk(&api, "begin", json!({ "code": first, "phone": "+62 812 3456 7890" })).await;
    assert_eq!((&typed["pair_code"], &typed["now"]["tries_left"]), (&json!("DEMO2345"), &json!(1)));

    api.whatsapp.tell("shop", LinkEvent::QrExpired).await;
    assert_eq!(talk(&api, "now", json!({ "code": first })).await.1["state"], "ready");
    assert_eq!(talk(&api, "begin", json!({ "code": first })).await.1["now"]["tries_left"], 0);
    api.whatsapp.tell("shop", LinkEvent::QrExpired).await;
    let (status, answer) = talk(&api, "begin", json!({ "code": first })).await;
    assert_eq!((status, &answer["code"]), (409, &json!("NO_TRIES_LEFT")));

    // An open page hears that a newer link took its place.
    let mark = talk(&api, "now", json!({ "code": first })).await.1["mark"].clone();
    let body = json!({ "code": first, "mark": mark });
    let http = (api.http.clone(), api.base.clone());
    let open =
        tokio::spawn(async move { http.0.post(format!("{}/link/now", http.1)).json(&body).send().await.unwrap() });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let other = api.call("devices.make_link_page", json!({ "hours": 168 })).await;
    let told = tokio::time::timeout(Duration::from_secs(5), open).await.unwrap().unwrap();
    assert_eq!(told.status(), 404);

    let second = code(&other);
    assert_eq!(talk(&api, "now", json!({ "code": second })).await.0, 200);
    api.call("devices.end_link_page", json!({})).await;
    assert_eq!(talk(&api, "now", json!({ "code": second })).await.0, 404);
    assert_eq!(api.ask("owner", "GET", "/v1/devices/shop/link-page", Value::Null).await.0, 404);
    for wish in
        [json!({ "hours": 0 }), json!({ "hours": 169 }), json!({ "tries": 21 }), json!({ "name": "x".repeat(61) })]
    {
        assert_eq!(api.ask("owner", "POST", "/v1/devices/shop/link-page", wish).await.0, 400);
    }
}

#[tokio::test]
async fn the_page_says_why_no_link_came_of_it() {
    let mut api = waiting().await;
    let first = code(&api.call("devices.make_link_page", json!({})).await);
    talk(&api, "begin", json!({ "code": first })).await;
    api.whatsapp.tell("shop", scanned()).await;
    api.call("devices.logout", json!({})).await;

    // The chats here are those of another number.
    let second = code(&api.call("devices.make_link_page", json!({})).await);
    talk(&api, "begin", json!({ "code": second })).await;
    api.whatsapp
        .tell("shop", LinkEvent::Online { jid: "6289999999999@s.whatsapp.net".into(), name: "Budi".into() })
        .await;
    let (_, now) = talk(&api, "now", json!({ "code": second })).await;
    assert_eq!((&now["problem"], &now["state"] == "linked"), (&json!("other_number"), false), "{now}");
    assert!(!now.to_string().contains("allow_other_number"));

    // What the gateway cannot do costs the visitor no try.
    for _ in 0..100 {
        if talk(&api, "now", json!({ "code": second })).await.1["state"] == "ready" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    api.call("devices.stop", json!({})).await;
    let left = talk(&api, "now", json!({ "code": second })).await.1["tries_left"].clone();
    let (status, answer) = talk(&api, "begin", json!({ "code": second })).await;
    assert_eq!((status, &answer["code"]), (409, &json!("NOT_NOW")), "{answer}");
    assert_eq!(talk(&api, "now", json!({ "code": second })).await.1["tries_left"], left);
}
