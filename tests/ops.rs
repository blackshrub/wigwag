//! Every operation, called over HTTP against the engine without WhatsApp. An operation without a line here fails the test.

use std::collections::BTreeSet;
use std::sync::Arc;

use kabar::core::{Core, Settings};
use kabar::engine::fake::Fake;
use kabar::http::router;
use kabar::store::Store;
use serde_json::{Value, json};
use tempfile::TempDir;

struct Api {
    base: String,
    http: reqwest::Client,
    called: BTreeSet<String>,
    _dir: TempDir,
}

impl Api {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings {
            owner_secrets: vec!["owner".into()],
            new_chats_per_minute: 100,
            answer_within: 30,
            ..Default::default()
        };
        let store = Store::open(&dir.path().join("t.db")).unwrap();
        let core = Core::start(store, Arc::new(Fake::default()), settings).await.unwrap();
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", socket.local_addr().unwrap());
        tokio::spawn(async { axum::serve(socket, router(core)).await });
        Self { base, http: reqwest::Client::new(), called: BTreeSet::new(), _dir: dir }
    }

    async fn ask(&self, key: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
        let method = method.parse().unwrap();
        let request = self.http.request(method, format!("{}{path}", self.base)).bearer_auth(key);
        let request = if body.is_null() { request } else { request.json(&body) };
        let answer = request.send().await.unwrap();
        (answer.status().as_u16(), answer.json().await.unwrap_or_default())
    }

    /// Calls an operation by name, with the route taken from the registry.
    async fn call(&mut self, name: &str, mut input: Value) -> Value {
        let registry = kabar::ops::all();
        let op = registry.find(name).unwrap_or_else(|| panic!("no operation {name}"));
        let mut path = format!("/v1{}", op.path.replace("{device}", "shop"));
        let mut body = input.as_object_mut().map(std::mem::take).unwrap_or_default();
        for field in op.path.split('{').skip(1).filter_map(|p| p.split('}').next()).filter(|f| *f != "device") {
            let value = body.remove(field).unwrap_or_else(|| panic!("{name} needs {field}"));
            let text = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
            path = path.replace(&format!("{{{field}}}"), &text);
        }
        let bare = matches!(op.verb.name(), "get" | "delete");
        if bare && !body.is_empty() {
            let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
            let query: Vec<(String, String)> = body.iter().map(|(k, v)| (k.clone(), text(v))).collect();
            path = format!("{path}?{}", serde_urlencoded::to_string(query).unwrap());
        }
        let body = if bare { Value::Null } else { Value::Object(body) };
        let (status, answer) = self.ask("owner", &op.verb.name().to_uppercase(), &path, body).await;
        assert_eq!(status, op.status, "{name}: {answer}");
        self.called.insert(name.into());
        answer
    }
}

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

#[tokio::test]
async fn every_operation_answers() {
    let mut api = Api::start().await;
    let friend = "6281234567890";
    let friend_jid = "6281234567890@s.whatsapp.net";

    api.call("devices.create", json!({ "id": "shop" })).await;
    assert_eq!(api.call("devices.qr", json!({})).await["linked"], false);
    api.call("devices.pair_code", json!({ "phone": friend })).await;
    for _ in 0..100 {
        if api.call("devices.get", json!({})).await["state"] == "logged_in" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(api.call("devices.list", json!({})).await[0]["state"], "logged_in");

    let sent = api.call("messages.send_text", json!({ "to": friend, "text": "Hello", "wait_seconds": 5 })).await;
    assert_ne!(sent["state"], "queued");
    let id = sent["id"].clone();
    assert_eq!(api.call("messages.list", json!({ "chat": friend, "limit": 10 })).await["messages"][0]["id"], id);
    assert_eq!(api.call("messages.get", json!({ "id": id })).await["text"], "Hello");
    api.call("messages.edit", json!({ "id": id, "text": "Hello there" })).await;
    api.call("messages.react", json!({ "id": id, "emoji": "👍" })).await;
    for name in ["unreact", "star", "unstar", "pin", "unpin", "delete_for_me", "revoke"] {
        api.call(&format!("messages.{name}"), json!({ "id": id })).await;
    }
    // These need a received message, and the refusal for an own message is the part that can be seen here.
    for name in ["read", "played"] {
        let path = format!("/v1/devices/shop/messages/{}/{name}", id.as_str().unwrap());
        let (status, answer) = api.ask("owner", "POST", &path, Value::Null).await;
        assert_eq!((status, &answer["error"]["code"]), (400, &json!("OWN_MESSAGE")));
        api.called.insert(format!("messages.{name}"));
    }

    let group = api.call("groups.create", json!({ "name": "Team", "participants": [friend] })).await["id"].clone();
    assert_eq!(api.call("groups.list", json!({})).await[0]["name"], "Team");
    api.call("groups.rename", json!({ "group": group, "name": "Crew" })).await;
    api.call("groups.describe", json!({ "group": group, "description": "Work" })).await;
    api.call("groups.settings", json!({ "group": group, "only_admins_send": true })).await;
    api.call("groups.promote", json!({ "group": group, "participants": [friend] })).await;
    let read = api.call("groups.get", json!({ "group": group })).await;
    assert_eq!((&read["name"], &read["settings"]["only_admins_send"]), (&json!("Crew"), &json!(true)));
    assert_eq!(read["participants"][1]["role"], "admin");
    api.call("groups.demote", json!({ "group": group, "participants": [friend] })).await;
    let added =
        api.call("groups.add", json!({ "group": group, "participants": ["6281200000001", "6281200000403"] })).await;
    assert_eq!((&added[0]["ok"], &added[1]["error"]), (&json!(true), &json!("403")));
    api.call("groups.remove", json!({ "group": group, "participants": ["6281200000001"] })).await;
    api.call("groups.requests", json!({ "group": group })).await;
    api.call("groups.approve", json!({ "group": group, "participants": ["6281200000002"] })).await;
    api.call("groups.reject", json!({ "group": group, "participants": ["6281200000003"] })).await;
    let old = api.call("groups.invite", json!({ "group": group })).await["link"].clone();
    let link = api.call("groups.reset_invite", json!({ "group": group })).await["link"].clone();
    assert_ne!(old, link);
    assert_eq!(api.call("groups.preview", json!({ "invite": link })).await["name"], "Crew");
    api.call("groups.join", json!({ "invite": link })).await;
    let private = json!({ "group": group, "code": "X", "expires_at": 1, "admin": friend });
    api.call("groups.join_private", private).await;
    api.call("groups.set_picture", json!({ "group": group, "picture": { "base64": PNG } })).await;
    assert!(api.call("groups.picture", json!({ "group": group, "small": true })).await["url"].is_string());
    api.call("groups.remove_picture", json!({ "group": group })).await;
    api.call("groups.member_label", json!({ "group": group, "label": "Support" })).await;
    api.call("groups.reports", json!({ "group": group })).await;
    api.call("groups.report", json!({ "group": group, "message_ids": [id] })).await;

    let community = api.call("communities.create", json!({ "name": "City" })).await["id"].clone();
    assert_eq!(api.call("communities.list", json!({})).await[0]["is_community"], true);
    let linked =
        api.call("communities.link", json!({ "community": community, "groups": [group, "120363099999@g.us"] })).await;
    assert_eq!((&linked["groups"][0], &linked["failed"][0]), (&group, &json!("120363099999@g.us")));
    assert_eq!(api.call("communities.groups", json!({ "community": community })).await[0]["id"], group);
    api.call("communities.participants", json!({ "community": community })).await;
    api.call("communities.join_group", json!({ "community": community, "group": group })).await;
    api.call("communities.remove", json!({ "community": community, "participants": [friend] })).await;
    api.call("communities.unlink", json!({ "community": community, "groups": [group] })).await;
    api.call("communities.close", json!({ "community": community })).await;
    api.call("groups.leave", json!({ "group": group })).await;

    let checked = api.call("contacts.check", json!({ "phones": [friend, "+62 812-0000-0404"] })).await;
    assert_eq!((&checked[0]["on_whatsapp"], &checked[1]["on_whatsapp"]), (&json!(true), &json!(false)));
    api.call("contacts.save", json!({ "contact": friend, "name": "Rina" })).await;
    api.call("contacts.block", json!({ "contact": friend })).await;
    assert_eq!(api.call("contacts.blocked", json!({})).await[0]["id"], friend_jid);
    for name in ["info", "picture", "unblock", "watch", "unwatch", "mute_status", "unmute_status", "remove"] {
        api.call(&format!("contacts.{name}"), json!({ "contact": friend })).await;
    }
    assert_eq!(api.call("contacts.by_username", json!({ "username": "demo" })).await["found"], true);

    api.call("profile.set_name", json!({ "name": "Shop" })).await;
    api.call("profile.set_about", json!({ "about": "Open until five" })).await;
    api.call("profile.set_note", json!({ "text": "Lunch", "emoji": "🍜", "ends_after_seconds": 3600 })).await;
    api.call("profile.remove_note", json!({})).await;
    api.call("profile.set_picture", json!({ "picture": { "base64": PNG } })).await;
    api.call("profile.remove_picture", json!({})).await;
    api.call("profile.presence", json!({ "presence": "online" })).await;

    let channel = api.call("channels.create", json!({ "name": "News" })).await;
    let (link, channel) = (channel["link"].clone(), channel["id"].clone());
    assert_eq!(api.call("channels.list", json!({})).await[0]["id"], channel);
    assert_eq!(api.call("channels.preview", json!({ "invite": link })).await["id"], channel);
    let renamed = api.call("channels.update", json!({ "channel": channel, "name": "Daily" })).await;
    assert_eq!(renamed["name"], "Daily");
    api.call("channels.set_picture", json!({ "channel": channel, "picture": { "base64": PNG } })).await;
    for name in ["get", "remove_picture", "follow", "mute", "unmute", "messages", "live", "followers", "unfollow"] {
        api.call(&format!("channels.{name}"), json!({ "channel": channel })).await;
    }
    api.call("channels.react", json!({ "channel": channel, "server_id": 7, "emoji": "👍" })).await;
    for name in ["demote", "transfer"] {
        api.call(&format!("channels.{name}"), json!({ "channel": channel, "user": friend })).await;
    }
    api.call("channels.delete", json!({ "channel": channel })).await;

    api.call("labels.save", json!({ "label": "7", "name": "Paid", "color": 3 })).await;
    api.call("labels.add", json!({ "label": "7", "chat": friend })).await;
    assert_eq!(api.call("labels.list", json!({})).await[0]["chats"][0], friend_jid);
    api.call("labels.take", json!({ "label": "7", "chat": friend })).await;
    api.call("labels.delete", json!({ "label": "7" })).await;
    api.call("quick_replies.save", json!({ "id": "1", "shortcut": "hi", "message": "Hello" })).await;
    api.call("quick_replies.delete", json!({ "id": "1" })).await;

    api.call("chats.typing", json!({ "chat": friend, "state": "typing" })).await;
    api.call("chats.mute", json!({ "chat": friend, "seconds": 3600 })).await;
    api.call("chats.disappearing", json!({ "chat": friend, "seconds": 86400 })).await;
    for name in ["archive", "unarchive", "pin", "unpin", "unmute", "lock", "unlock", "unread", "clear", "delete"] {
        api.call(&format!("chats.{name}"), json!({ "chat": friend })).await;
    }

    let file = api.call("media.upload", json!({ "file": { "base64": PNG } })).await;
    assert_eq!(file["mime"], "image/png");
    let key = api.call("keys.create", json!({ "name": "Bot", "permissions": ["read"] })).await;
    assert_eq!(api.call("keys.list", json!({})).await[0]["name"], "Bot");
    api.call("keys.revoke", json!({ "id": key["id"] })).await;
    api.call("devices.logout", json!({})).await;
    api.call("devices.delete", json!({})).await;

    let all: BTreeSet<String> = kabar::ops::all().ops().iter().map(|op| op.name.to_owned()).collect();
    let missing: Vec<_> = all.difference(&api.called).collect();
    assert!(missing.is_empty(), "not tested: {missing:?}");
}

#[tokio::test]
async fn a_key_does_only_what_it_may() {
    let mut api = Api::start().await;
    api.call("devices.create", json!({ "id": "shop" })).await;
    api.ask("owner", "POST", "/v1/devices", json!({ "id": "office" })).await;
    let new = json!({ "name": "Bot", "permissions": ["read", "admin"], "devices": ["shop"] });
    let created = api.call("keys.create", new).await;
    let secret = created["secret"].as_str().unwrap().to_owned();

    let (status, list) = api.ask(&secret, "GET", "/v1/devices", Value::Null).await;
    assert_eq!((status, list.as_array().map(Vec::len)), (200, Some(1)));
    let code =
        |(status, answer): (u16, Value)| (status, answer["error"]["code"].as_str().unwrap_or_default().to_owned());
    let refused = code(api.ask(&secret, "GET", "/v1/devices/office", Value::Null).await);
    assert_eq!(refused, (403, "DEVICE_NOT_ALLOWED".into()));
    let refused = code(
        api.ask(&secret, "POST", "/v1/devices/shop/messages/text", json!({ "to": "6281234567890", "text": "x" })).await,
    );
    assert_eq!(refused, (403, "MISSING_PERMISSION".into()));
    // A key cannot make a stronger one.
    let refused = code(
        api.ask(&secret, "POST", "/v1/keys", json!({ "name": "Up", "permissions": ["send"], "devices": ["shop"] }))
            .await,
    );
    assert_eq!(refused, (403, "MISSING_PERMISSION".into()));
    let refused = code(api.ask(&secret, "POST", "/v1/keys", json!({ "name": "Up", "permissions": ["read"] })).await);
    assert_eq!(refused, (403, "DEVICE_NOT_ALLOWED".into()));

    api.call("keys.revoke", json!({ "id": created["id"] })).await;
    assert_eq!(api.ask(&secret, "GET", "/v1/devices", Value::Null).await.0, 401);
}

#[tokio::test]
async fn wrong_input_names_the_field() {
    let mut api = Api::start().await;
    api.call("devices.create", json!({ "id": "shop" })).await;
    let send = "/v1/devices/shop/messages/text";
    let (status, answer) = api.ask("owner", "POST", send, json!({ "to": "0812", "text": "x" })).await;
    assert_eq!(status, 400);
    assert!(answer["error"]["message"].as_str().unwrap().starts_with("to: "), "{answer}");
    let (status, answer) = api.ask("owner", "POST", send, json!({ "to": "6281234567890", "txt": "x" })).await;
    assert_eq!(status, 400);
    assert!(answer["error"]["message"].as_str().unwrap().contains("txt"), "{answer}");
}

#[tokio::test]
async fn a_multipart_file_is_stored() {
    let api = Api::start().await;
    let part = reqwest::multipart::Part::bytes(b"%PDF-1.7 test".to_vec()).file_name("offer.pdf");
    let form = reqwest::multipart::Form::new().part("file", part);
    let answer =
        api.http.post(format!("{}/v1/media", api.base)).bearer_auth("owner").multipart(form).send().await.unwrap();
    assert_eq!(answer.status(), 201);
    let stored: Value = answer.json().await.unwrap();
    assert_eq!((&stored["mime"], &stored["size"]), (&json!("application/pdf"), &json!(13)));
}

#[tokio::test]
async fn the_description_and_the_tools_list_every_operation() {
    let api = Api::start().await;
    let count = kabar::ops::all().ops().len();
    let (_, document) = api.ask("", "GET", "/v1/openapi.json", Value::Null).await;
    let described: usize = document["paths"].as_object().unwrap().values().map(|p| p.as_object().unwrap().len()).sum();
    assert_eq!(described, count);
    // Every reference in the file leads somewhere.
    let text = document.to_string();
    for name in text.split("\"#/components/schemas/").skip(1).filter_map(|r| r.split('"').next()) {
        assert!(document["components"]["schemas"].get(name).is_some(), "{name} is missing");
    }

    let rpc = |method: &str, params: Value| json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    assert_eq!(api.ask("", "POST", "/mcp", rpc("ping", json!({}))).await.0, 401);
    let (_, hello) =
        api.ask("owner", "POST", "/mcp", rpc("initialize", json!({ "protocolVersion": "2025-06-18" }))).await;
    assert_eq!(hello["result"]["protocolVersion"], "2025-06-18");
    let (_, tools) = api.ask("owner", "POST", "/mcp", rpc("tools/list", json!({}))).await;
    assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), count);
    let (_, few) = api.ask("owner", "POST", "/mcp?areas=devices", rpc("tools/list", json!({}))).await;
    assert!(few["result"]["tools"].as_array().unwrap().len() < 10);
    let create = rpc("tools/call", json!({ "name": "devices_create", "arguments": { "id": "shop" } }));
    let (_, made) = api.ask("owner", "POST", "/mcp", create).await;
    assert_eq!(made["result"]["structuredContent"]["id"], "shop");
    let wrong = rpc("tools/call", json!({ "name": "messages_send_text", "arguments": { "to": "0812", "text": "x" } }));
    let (_, refused) = api.ask("owner", "POST", "/mcp", wrong).await;
    assert_eq!(refused["result"]["isError"], true);
}

#[tokio::test]
async fn mcp_follows_the_current_version() {
    let api = Api::start().await;
    let ask = async |headers: &[(&str, &str)], method: &str, mut params: Value, version: &str| {
        params["_meta"] = json!({ "io.modelcontextprotocol/protocolVersion": version });
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let mut request = api.http.post(format!("{}/mcp", api.base)).bearer_auth("owner").json(&body);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let answer = request.send().await.unwrap();
        (answer.status().as_u16(), answer.json::<Value>().await.unwrap_or_default())
    };
    let now = "2026-07-28";
    let headers = [("mcp-protocol-version", now), ("mcp-method", "tools/list")];
    let (status, list) = ask(&headers, "tools/list", json!({}), now).await;
    assert_eq!((status, &list["result"]["resultType"]), (200, &json!("complete")));
    assert_eq!(list["result"]["cacheScope"], "private");
    let (_, found) = ask(&[headers[0], ("mcp-method", "server/discover")], "server/discover", json!({}), now).await;
    assert_eq!(found["result"]["supportedVersions"][0], now);
    let (status, refused) = ask(&[headers[0]], "tools/list", json!({}), now).await;
    assert_eq!((status, &refused["error"]["code"]), (400, &json!(-32020)));
    let (status, refused) = ask(&[], "tools/list", json!({}), "1900-01-01").await;
    assert_eq!((status, &refused["error"]["code"]), (400, &json!(-32022)));
    let (status, _) = ask(&[headers[0], ("mcp-method", "ping/pong")], "ping/pong", json!({}), now).await;
    assert_eq!(status, 404);
    let (status, _) =
        ask(&[headers[0], headers[1], ("origin", "https://evil.example")], "tools/list", json!({}), now).await;
    assert_eq!(status, 403);
}
