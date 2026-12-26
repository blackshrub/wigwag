//! Many numbers on one server: making devices, telling them apart, and removing one without touching the others.

use serde_json::{Value, json};

use crate::common::Api;

fn code(answer: &Value) -> &str {
    answer["error"]["code"].as_str().unwrap_or_default()
}

async fn ids(api: &Api) -> Vec<String> {
    let (_, all) = api.ask("owner", "GET", "/v1/devices", Value::Null).await;
    all.as_array().unwrap().iter().map(|d| d["id"].as_str().unwrap().to_owned()).collect()
}

#[tokio::test]
async fn devices_are_made_and_told_apart() {
    let api = Api::start().await;
    let make = |body: Value| api.ask("owner", "POST", "/v1/devices", body);

    // Without a name it gets one that can be used, and nothing says connected before a phone is linked.
    let (status, unnamed) = make(json!({})).await;
    assert!(status < 300 && !unnamed["id"].as_str().unwrap().is_empty(), "{status} {unnamed}");
    assert_ne!(unnamed["state"], "logged_in");
    assert_eq!(unnamed["jid"], Value::Null);

    // Upper and lower case, spaces and other alphabets are names like any other.
    for id in ["Shop", "shop", "front desk", "магазин"] {
        assert!(make(json!({ "id": id })).await.0 < 300, "{id}");
        let (status, again) = make(json!({ "id": id })).await;
        assert_eq!((status, code(&again)), (409, "DEVICE_ALREADY_EXISTS"), "{id}");
    }
    let (_, found) = api.ask("owner", "GET", "/v1/devices?search=SHO&state=disconnected", Value::Null).await;
    assert_eq!(found.as_array().unwrap().iter().map(|d| &d["id"]).collect::<Vec<_>>(), ["Shop", "shop"]);
    let (status, refused) = make(json!({ "id": "a/b" })).await;
    assert_eq!((status, code(&refused)), (400, "VALIDATION_ERROR"));
    for path in ["", "/settings", "/health", "/qr"] {
        let (status, none) = api.ask("owner", "GET", &format!("/v1/devices/nobody{path}"), Value::Null).await;
        assert_eq!((status, code(&none)), (404, "DEVICE_NOT_FOUND"), "{path}");
    }
}

#[tokio::test]
async fn removing_a_device_leaves_the_others_alone() {
    let mut api = Api::linked().await;
    for id in ["Shop", "front desk", "магазин"] {
        api.ask("owner", "POST", "/v1/devices", json!({ "id": id })).await;
    }
    // One of them is showing its code at that moment.
    api.ask("owner", "GET", "/v1/devices/Shop/qr", Value::Null).await;
    for (id, left) in [("Shop", 3), ("front%20desk", 2), ("%D0%BC%D0%B0%D0%B3%D0%B0%D0%B7%D0%B8%D0%BD", 1)] {
        let (status, gone) = api.ask("owner", "DELETE", &format!("/v1/devices/{id}"), Value::Null).await;
        assert_eq!((status, &gone["ok"]), (200, &json!(true)), "{id} {gone}");
        assert_eq!(ids(&api).await.len(), left, "{id}");
    }
    assert_eq!(ids(&api).await, ["shop"]);
    let shop = api.call("devices.get", json!({})).await;
    assert_eq!((&shop["state"], &shop["name"]), (&json!("logged_in"), &json!("Demo")));

    // The name is free again, and nothing of the old device comes back with it.
    api.call("devices.delete", json!({})).await;
    let fresh = api.call("devices.create", json!({ "id": "shop" })).await;
    assert_eq!((&fresh["jid"], &fresh["name"]), (&Value::Null, &Value::Null));
}
