//! Signing in with a browser, and the files of the dashboard.

use std::sync::Arc;

use reqwest::{Response, StatusCode, header};
use serde_json::{Value, json};
use wigwag::engine::fake::Fake;

use crate::common::Api;

async fn enter(api: &Api, wish: Value) -> Response {
    let to = format!("{}/v1/session", api.base);
    api.http.post(to).header("x-wigwag", "1").json(&wish).send().await.unwrap()
}

/// The cookie as a browser would send it back.
fn cookie(answer: &Response) -> String {
    let set = answer.headers()[header::SET_COOKIE].to_str().unwrap();
    assert!(set.contains("; HttpOnly; SameSite=Strict"), "{set}");
    set.split(';').next().unwrap().to_owned()
}

async fn ask(api: &Api, method: &str, path: &str, cookie: &str, ours: bool) -> (StatusCode, Value) {
    let request = api.http.request(method.parse().unwrap(), format!("{}{path}", api.base));
    let request = request.header(header::COOKIE, format!("theme=dark; {cookie}"));
    let request = if ours { request.header("x-wigwag", "1") } else { request };
    let answer = request.send().await.unwrap();
    (answer.status(), answer.json().await.unwrap_or_default())
}

#[tokio::test]
async fn a_browser_signs_in_with_a_key_and_leaves() {
    let api = Api::linked().await;
    let wrong = enter(&api, json!({ "key": "nobody" })).await;
    assert_eq!(wrong.status(), 401);
    assert!(wrong.headers().get(header::SET_COOKIE).is_none());

    let answer = enter(&api, json!({ "key": " owner\n" })).await;
    assert_eq!(answer.status(), 201);
    let cookie = cookie(&answer);
    let about: Value = answer.json().await.unwrap();
    assert_eq!(about["devices"][0]["id"], "shop");
    assert_eq!(about["all_devices"], true);

    assert_eq!(ask(&api, "GET", "/v1/session", &cookie, false).await.0, 200);
    assert_eq!(ask(&api, "GET", "/v1/devices/shop/chats", &cookie, false).await.0, 200);
    // A form on another site can send this, and it cannot add the header.
    assert_eq!(ask(&api, "POST", "/v1/devices/shop/reconnect", &cookie, false).await.0, 401);
    assert!(ask(&api, "POST", "/v1/devices/shop/reconnect", &cookie, true).await.0.is_success());
    // GOWA begins a login with a GET, so the cookie does not count on its paths.
    assert_eq!(ask(&api, "GET", "/devices", &cookie, true).await.0, 401);

    assert_eq!(ask(&api, "DELETE", "/v1/session", &cookie, true).await.0, 204);
    assert_eq!(ask(&api, "GET", "/v1/session", &cookie, true).await.0, 401);
}

#[tokio::test]
async fn a_socket_from_another_site_gets_nothing_with_the_cookie() {
    let api = Api::linked().await;
    let cookie = cookie(&enter(&api, json!({ "key": "owner" })).await);
    let request = api.http.get(format!("{}/v1/events", api.base)).header(header::COOKIE, cookie);
    let request = request.header("connection", "upgrade").header("upgrade", "websocket");
    let request = request.header("sec-websocket-version", "13").header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==");
    assert_eq!(request.send().await.unwrap().status(), 401);
}

#[tokio::test]
async fn a_session_sees_what_its_key_sees_and_ends_with_it() {
    let mut api = Api::linked().await;
    api.ask("owner", "POST", "/v1/devices", json!({ "id": "other" })).await;
    let key = api.call("keys.create", json!({ "name": "Desk", "permissions": ["read"], "devices": ["shop"] })).await;
    let answer = enter(&api, json!({ "key": key["secret"] })).await;
    let cookie = cookie(&answer);
    let about: Value = answer.json().await.unwrap();
    assert_eq!(about["devices"].as_array().unwrap().len(), 1);
    assert_eq!(about["permissions"], json!(["read"]));
    assert_eq!(ask(&api, "GET", "/v1/devices/other/chats", &cookie, true).await.0, 403);
    assert_eq!(ask(&api, "POST", "/v1/devices/shop/chats/6281200000001/archive", &cookie, true).await.0, 403);

    api.call("keys.revoke", json!({ "id": key["id"] })).await;
    assert_eq!(ask(&api, "GET", "/v1/session", &cookie, true).await.0, 401);
}

#[tokio::test]
async fn the_link_of_the_first_start_works_once() {
    let api = Api::set(Arc::new(Fake::default()), |s| s.owner_secrets = vec!["ana:secret".into()]).await;
    assert!(api.core.access.is_new());
    let code = api.core.access.link("ana:secret");
    assert_eq!(enter(&api, json!({ "code": "guess" })).await.status(), 401);
    let answer = enter(&api, json!({ "code": code })).await;
    assert_eq!(answer.status(), 201);
    assert_eq!(ask(&api, "GET", "/v1/session", &cookie(&answer), true).await.0, 200);
    assert_eq!(enter(&api, json!({ "code": code })).await.status(), 401);
    assert!(!api.core.access.is_new());
    // The login of somebody who came from another gateway.
    assert_eq!(enter(&api, json!({ "key": "ana:secret" })).await.status(), 201);
    assert_eq!(enter(&api, json!({ "key": "ana:wrong" })).await.status(), 401);
}

#[tokio::test]
async fn the_dashboard_is_there_also_behind_a_path() {
    let api = Api::set(Arc::new(Fake::default()), |s| s.base_path = "/wa".into()).await;
    let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let answer = http.get(format!("{}/wa", api.base)).send().await.unwrap();
    assert_eq!(answer.headers()[header::LOCATION], "/wa/dashboard/");
    for path in ["", "webhooks", "shop/chats/6281200000001"] {
        let answer = http.get(format!("{}/wa/dashboard/{path}", api.base)).send().await.unwrap();
        // Without the files, a build says how to make them.
        if answer.status() == 404 {
            assert!(answer.text().await.unwrap().contains("pnpm build"));
            continue;
        }
        let policy = answer.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().to_owned();
        assert!(policy.contains("frame-ancestors 'none'") && !policy.contains("unsafe"), "{policy}");
        assert!(answer.text().await.unwrap().contains("<base href=\"/wa/dashboard/\""));
    }
    let missing = http.get(format!("{}/wa/dashboard/assets/none.js", api.base)).send().await.unwrap();
    assert_eq!(missing.status(), 404);
}
