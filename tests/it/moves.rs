//! Moving here from GOWA: everything its users see is here afterwards, and its folder has not changed.

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::common::Api;

fn home() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/moves/gowa")
}

fn gowa(at: &Path) {
    std::fs::create_dir_all(at.join("storages")).unwrap();
    for name in ["whatsapp", "chatstorage"] {
        let sql = std::fs::read_to_string(home().join("storages").join(name).with_extension("sql")).unwrap();
        let db = rusqlite::Connection::open(at.join("storages").join(name).with_extension("db")).unwrap();
        db.execute_batch(&sql).unwrap();
    }
    std::fs::copy(home().join("env"), at.join(".env")).unwrap();
}

fn bytes(at: &Path) -> Vec<(String, Vec<u8>)> {
    let mut all: Vec<_> = std::fs::read_dir(at.join("storages")).unwrap().flatten().collect();
    all.sort_by_key(std::fs::DirEntry::file_name);
    all.iter().map(|f| (f.file_name().to_string_lossy().into(), std::fs::read(f.path()).unwrap())).collect()
}

#[tokio::test]
async fn a_number_of_gowa_goes_on_here() {
    let (old, scratch) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    gowa(old.path());
    let before = bytes(old.path());
    let mut found = wigwag::moves::read(old.path(), scratch.path()).unwrap();
    assert_eq!(before, bytes(old.path()), "the old folder is only read");
    assert_eq!(std::fs::read_dir(scratch.path()).unwrap().count(), 0, "no copy of the keys stays behind");

    let setting = |name: &str| found.settings.iter().find(|s| s.0 == name).map(|s| s.1.as_str());
    assert_eq!(setting("WIGWAG_BASIC_AUTH"), Some("admin:a-made-up-password,cashier:another-one"));
    assert_eq!(setting("WIGWAG_LISTEN"), Some("0.0.0.0:3000"));
    assert_eq!(setting("WIGWAG_WEBHOOK_SECRET"), Some("a-made-up-secret"));
    assert_eq!(found.left.len(), 2, "{:?}", found.left);

    let mut api = Api::start().await;
    let shop = found.numbers.remove(0);
    let id = "6281100001001:7@s.whatsapp.net";
    assert_eq!((shop.id.as_str(), shop.phone()), (id, "6281100001001"));
    let moved = api.core.take(shop).await.unwrap();
    assert_eq!((moved.conversations, moved.chats, moved.messages), (1, 2, 4));
    api.core.reconnect(id).await.unwrap();
    for _ in 0..500 {
        if api.core.is_online(id) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let path = |rest: &str| format!("/v1/devices/{}{rest}", id.replace(':', "%3A").replace('@', "%40"));

    // It came online by itself: nobody scanned anything.
    let (_, device) = api.ask("owner", "GET", &path(""), json!(null)).await;
    assert_eq!((&device["state"], &device["jid"]), (&json!("logged_in"), &json!("6281100001001@s.whatsapp.net")));
    assert_eq!((&device["name"], &device["is_business"]), (&json!("Kopi Senja"), &json!(true)));

    let (_, chats) = api.ask("owner", "GET", &path("/chats"), json!(null)).await;
    let chats = chats["chats"].as_array().unwrap().clone();
    let seen: Vec<_> = chats.iter().map(|c| (c["name"].as_str().unwrap(), c["archived"].as_bool().unwrap())).collect();
    assert_eq!(seen, [("The office", false), ("Morning shift", true)], "the pinned chat comes first");
    let office = "6281100001002%40s.whatsapp.net";
    let (_, messages) = api.ask("owner", "GET", &path(&format!("/messages?chat={office}")), json!(null)).await;
    let messages = messages["messages"].as_array().unwrap().clone();
    assert_eq!(messages.len(), 3);
    assert_eq!(
        (&messages[0]["content"]["type"], &messages[0]["content"]["caption"]),
        (&json!("image"), &json!("The way to our door"))
    );
    assert_eq!(
        (&messages[1]["content"]["text"], &messages[1]["from_me"]),
        (&json!("Yes, see you at nine."), &json!(true))
    );
    // The group knew this person only by a hidden id.
    let (_, group) = api.ask("owner", "GET", &path("/messages?chat=120363000000001001%40g.us"), json!(null)).await;
    assert_eq!(group["messages"][0]["sender"], "6281100001002@s.whatsapp.net", "{group}");
    let (_, person) = api.ask("owner", "GET", &path(&format!("/contacts/{office}")), json!(null)).await;
    assert_eq!(person["saved_name"], "The office", "{person}");
    let (_, hooks) = api.ask("owner", "GET", "/v1/webhooks", json!(null)).await;
    let hook = hooks
        .as_array()
        .unwrap_or_else(|| panic!("{hooks}"))
        .iter()
        .find(|h| h["url"] == "https://example.com/hook")
        .unwrap();
    assert_eq!((&hook["device"], &hook["headers"]["X-Tenant"]), (&json!(id), &json!("hidden")));
    assert_eq!(hook["events"], json!(["message", "message.ack"]), "{hook}");

    // The same number is never taken twice, because WhatsApp ends a link that two sessions use.
    let mut again = wigwag::moves::read(old.path(), scratch.path()).unwrap();
    assert_eq!(api.core.take(again.numbers.remove(0)).await.unwrap_err().code, "DEVICE_ALREADY_EXISTS");
    let mut again = wigwag::moves::read(old.path(), scratch.path()).unwrap();
    again.numbers[0].id = "another-name".into();
    assert_eq!(api.core.take(again.numbers.remove(0)).await.unwrap_err().code, "DEVICE_ALREADY_EXISTS");
    api.called.clear();
}

#[test]
fn a_running_gateway_is_noticed() {
    let old = tempfile::tempdir().unwrap();
    gowa(old.path());
    let open = std::fs::File::open(old.path().join("storages/whatsapp.db")).unwrap();
    assert_ne!(wigwag::moves::in_use(old.path()), Some(false));
    drop(open);
    assert_ne!(wigwag::moves::in_use(old.path()), Some(true));
}
