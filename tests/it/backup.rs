//! Everything in one file, and back again on another server.

use std::io::Read;

use serde_json::{Value, json};
use wigwag::backup::{export, make, restore};
use wigwag::engine::linked::Linked;
use wigwag::store::Store;

use crate::common::Api;

const PASSWORD: &str = "one long password";

/// A gateway with something of everything, and a message, a blast and a schedule on their way.
async fn busy() -> Api {
    let mut api = Api::linked().await;
    api.call("contacts.save", json!({ "contact": "6281200000001", "name": "Ana" })).await;
    let sent = json!({ "to": "6281200000001", "text": "Hello Ana", "wait_seconds": 5 });
    api.call("messages.send_text", sent).await;
    let later = wigwag::core::now() + 86_400;
    let plan = json!({ "to": "6281200000001", "content": { "type": "text", "text": "Every day" }, "first_at": later, "repeat": "daily" });
    api.call("schedules.create", plan).await;
    let text = json!({ "to": "6281200000001", "text": "Tomorrow", "send_at": later });
    api.call("messages.send_text", text).await;
    std::fs::create_dir_all(api.folder().join("media/ab")).unwrap();
    std::fs::write(api.folder().join("media/ab/abcdef"), "a picture").unwrap();
    std::fs::write(api.folder().join("media/half.part"), "half").unwrap();
    std::fs::write(api.folder().join("api-key"), "wigwag_owner").unwrap();
    std::fs::write(api.folder().join("wigwag-old.tar.gz.age"), "an earlier backup").unwrap();
    api
}

#[tokio::test]
async fn a_backup_brings_everything_back_and_repeats_nothing() {
    let api = busy().await;
    let store = &api.core.store;
    store
        .write(|c| {
            c.execute_batch(
                "INSERT INTO messages (device_id, id, chat, from_me, kind, body, state, created_at, updated_at)
                    VALUES ('shop', 'WAITS', '6281200000002@s.whatsapp.net', 1, 'text', 'Your code is 1234', 0, 1, 1);
                 UPDATE messages SET not_before = 253402300799 WHERE id = 'WAITS';
                 INSERT INTO blasts (id, device_id, name, content, interval_seconds, check_numbers, status, starts_at, created_at, updated_at)
                    VALUES ('b1', 'shop', 'News', '{}', 5, 0, 'running', 1, 1, 1);
                 UPDATE schedules SET next_run_at = unixepoch() - 60, plan = json_set(plan, '$.first_at', unixepoch() - 60);",
            )
        })
        .await
        .unwrap();
    let sessions = Linked::open(&api.folder().join("sessions.db")).await.unwrap();
    let (file, files) = make(api.folder(), Vec::new(), PASSWORD, 4, true).unwrap();
    drop(sessions);
    assert_eq!(files, 1, "a half file and an earlier backup stay out");
    assert!(!file.windows(5).any(|w| w == b"Hello"), "it is sealed");

    let new = tempfile::tempdir().unwrap();
    let looked = restore(new.path(), &*file, PASSWORD, true).await.unwrap();
    assert_eq!(std::fs::read_dir(new.path()).unwrap().count(), 0, "looking leaves nothing behind");
    let done = restore(new.path(), &*file, PASSWORD, false).await.unwrap();
    assert_eq!(done, looked);
    assert_eq!(done.numbers, [("shop".to_owned(), "628000000001".to_owned())]);
    assert_eq!((done.waiting, done.blasts, done.schedules), (1, 1, 1));
    let mut names: Vec<_> = std::fs::read_dir(new.path()).unwrap().map(|f| f.unwrap().file_name()).collect();
    names.sort();
    assert_eq!(names, ["api-key", "media", "sessions.db", "wigwag.db"]);
    assert_eq!(std::fs::read(new.path().join("media/ab/abcdef")).unwrap(), b"a picture");

    let store = Store::open(&new.path().join("wigwag.db")).unwrap();
    let (states, blast, next): (Vec<(String, i64)>, String, i64) = store
        .read(|c| {
            let sql = "SELECT body, state FROM messages WHERE from_me = 1 ORDER BY body";
            let states = c.prepare(sql)?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
            let blast = c.query_row("SELECT status FROM blasts", [], |r| r.get(0))?;
            Ok((states, blast, c.query_row("SELECT next_run_at FROM schedules", [], |r| r.get(0))?))
        })
        .await
        .unwrap();
    let state = |text: &str| states.iter().find(|(body, _)| body == text).unwrap().1;
    assert!(state("Hello Ana") >= 2);
    assert_eq!((state("Your code is 1234"), state("Tomorrow")), (-1, 0), "only what may have gone out is held back");
    assert_eq!(blast, "paused");
    assert!(next > wigwag::core::now() + 86_000, "the missed run is left out");

    let again = restore(new.path(), &*file, PASSWORD, false).await.unwrap_err();
    assert!(again.to_string().contains("is there already"), "{again}");
}

#[tokio::test]
async fn a_backup_that_is_cut_or_opened_with_a_wrong_password_changes_nothing() {
    let api = busy().await;
    let (file, _) = make(api.folder(), Vec::new(), PASSWORD, 4, false).unwrap();
    let new = tempfile::tempdir().unwrap();
    for (file, password, says) in [
        (&file[..], "another password", "The password is wrong"),
        (&file[..file.len() - 9], PASSWORD, "its end is missing"),
        (&b"PK\x03\x04 something else\n"[..], PASSWORD, "not a backup"),
    ] {
        let failed = restore(new.path(), file, password, false).await.unwrap_err();
        assert!(format!("{failed:#}").contains(says), "{failed:#}");
        assert_eq!(std::fs::read_dir(new.path()).unwrap().count(), 0);
    }
}

#[tokio::test]
async fn an_export_holds_every_table_and_no_key() {
    let mut api = busy().await;
    let key = api.call("keys.create", json!({ "name": "app", "permissions": ["send"] })).await;
    let (file, rows, files) = export(api.folder(), Vec::new(), true).unwrap();
    assert!(rows > 5);
    assert_eq!(files, 1);
    let mut found = std::collections::BTreeMap::new();
    for entry in tar::Archive::new(flate2::read::GzDecoder::new(&*file)).entries().unwrap() {
        let mut entry = entry.unwrap();
        let mut text = String::new();
        entry.read_to_string(&mut text).unwrap();
        found.insert(entry.path().unwrap().display().to_string(), text);
    }
    let lines =
        |name: &str| -> Vec<Value> { found[name].lines().map(|line| serde_json::from_str(line).unwrap()).collect() };
    let hello = lines("messages.jsonl").into_iter().find(|m| m["body"] == "Hello Ana").unwrap();
    assert!(["accepted", "delivered", "read"].contains(&hello["state"].as_str().unwrap()), "{hello}");
    assert_eq!(lines("people.jsonl")[0]["saved_name"], "Ana");
    assert_eq!(lines("schedules.jsonl")[0]["plan"]["repeat"], "daily", "JSON inside is JSON");
    assert_eq!(found["media/ab/abcdef"], "a picture");

    let left_out = ["key_limits", "key_sends", "key_uses", "keys", "link_pages", "sessions"];
    let sql =
        "SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT GLOB 'sqlite_*' AND name NOT GLOB 'words*'";
    let tables: Vec<String> =
        api.core.store.read(move |c| c.prepare(sql)?.query_map([], |r| r.get(0))?.collect()).await.unwrap();
    for table in tables {
        assert_ne!(found.contains_key(&format!("{table}.jsonl")), left_out.contains(&&*table), "{table}");
    }
    let secret = key["secret"].as_str().unwrap_or_else(|| panic!("{key}"));
    assert!(found.iter().all(|(name, text)| !text.contains(secret) && name != "api-key"));
}
