//! WuzAPI. Its keys are whatsmeow's tables. Its users and their history lie beside them, before 1.1.1 in `users.db`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde_json::Value;

use super::gowa::{self, NUMBER, seconds, words};
use super::{Copy, Number, Old, Stores, counted, maybe};
use crate::engine::moved::{Earlier, earlier};
use crate::engine::{Past, PastChat};
use crate::webhook::Wish;

/// The newest migration of its own tables that a test moves.
const TESTED: i64 = 18;

/// Its own tables, which lie beside the keys when it uses a server.
pub(super) const TABLES: &[&str] = &["message_history", "migrations", "users"];

/// Its events, with ours that say the same.
const EVENTS: [(&str, &str); 19] = [
    ("Message", "message*"),
    ("Receipt", "message.ack"),
    ("ReadReceipt", "message.ack"),
    ("PollVote", "message.poll_vote"),
    ("DeleteForMe", "message.deleted"),
    ("GroupInfo", "group.*"),
    ("JoinedGroup", "group.joined"),
    ("Connected", "device.connected"),
    ("Disconnected", "device.disconnected"),
    ("LoggedOut", "device.logged_out"),
    ("ClientOutdated", "device.outdated"),
    ("TemporaryBan", "device.temporary_ban"),
    ("QR", "device.qr"),
    ("QRTimeout", "device.qr_expired"),
    ("CallOffer", "call.offer"),
    ("CallAccept", "call.accept"),
    ("CallReject", "call.reject"),
    ("CallTerminate", "call.terminate"),
    ("HistorySync", "history.received"),
];

struct User {
    id: String,
    name: String,
    token: Option<String>,
    /// The device it uses, or only its number when the release did not keep more.
    jid: String,
    webhook: Option<String>,
    events: Vec<String>,
    proxy: Option<String>,
    pool: bool,
    signs: bool,
}

/// The databases of WuzAPI under this folder.
pub(super) fn files(folder: &Path) -> Vec<PathBuf> {
    let inside = ["", "dbdata"].map(|part| folder.join(part));
    let Some(home) = inside.iter().find(|f| f.join("main.db").is_file()) else { return Vec::new() };
    ["main.db", "users.db"].map(|f| home.join(f)).into_iter().filter(|f| f.is_file()).collect()
}

pub(super) fn read(stores: &Stores, env: &HashMap<String, String>) -> Result<Option<Old>> {
    // After an update the old `users.db` still lies there, but `main.db` comes first and is current.
    let (Some(keys), Some(own)) = (stores.with("whatsmeow_device"), stores.with("users")) else { return Ok(None) };
    if !own.has_column("users", "token")? {
        return Ok(None);
    }
    let newer = gowa::newer(
        "WuzAPI",
        &[
            ("the keys", Some(keys), "whatsmeow_version", "version", gowa::TESTED[0]),
            ("its users", Some(own), "migrations", "id", TESTED),
        ],
    )?;
    let mut left = vec![
        "Its paths and the form of its webhooks. Requests and events use the ones of Wigwag.".to_owned(),
        "The admin token. Wigwag has logins of its own.".to_owned(),
    ];
    // On a server it writes some times without a zone, on its own clock.
    let clock = env.get("TZ").filter(|_| own.server).and_then(|name| TimeZone::get(name).ok());
    let numbers =
        numbers(keys, own, clock.unwrap_or(TimeZone::UTC), &mut left).with_context(|| match newer.is_empty() {
            true => format!("could not read {}", keys.name),
            false => format!("{} Look for an update of Wigwag", newer.join(" ")),
        })?;
    let all = env.get("WUZAPI_GLOBAL_WEBHOOK").filter(|url| !url.trim().is_empty());
    let settings = all.map(|url| ("WIGWAG_WEBHOOK", url.clone())).into_iter().collect();
    Ok(Some(Old { name: "WuzAPI", numbers, settings, left, newer, ..Old::default() }))
}

fn users(db: &Copy) -> Result<Vec<User>> {
    db.all("users", "WHERE ?1 = '' ORDER BY id", "", |r| {
        let text = |column| maybe::<String>(r, column).filter(|t| !t.trim().is_empty());
        Ok(User {
            id: r.get("id")?,
            name: text("name").unwrap_or_default(),
            token: text("token"),
            jid: text("device_jid").or_else(|| text("jid")).unwrap_or_default(),
            webhook: text("webhook"),
            events: words(text("events")),
            proxy: text("proxy_url"),
            pool: text("proxy_pool_id").is_some(),
            signs: maybe::<Vec<u8>>(r, "hmac_key").is_some_and(|k| !k.is_empty()),
        })
    })
}

fn numbers(keys: &Copy, own: &Copy, clock: TimeZone, left: &mut Vec<String>) -> Result<Vec<Number>> {
    let (hidden, mut users) = (gowa::hidden(keys)?, users(own)?);
    let (mut numbers, mut unused, mut special) = (Vec::new(), 0, 0);
    let (mut names, mut tokens) = (HashSet::new(), HashSet::new());
    for (keys_of, business) in gowa::whatsmeow(keys, keys, &hidden)? {
        let phone = keys_of.jid.split([':', '@']).next().unwrap_or_default().to_owned();
        let place = users.iter().position(|u| u.jid == keys_of.jid);
        let only = |u: &User| !u.jid.contains(':') && u.jid.split('@').next() == Some(phone.as_str());
        let Some(place) = place.or_else(|| users.iter().position(only)) else {
            unused += 1;
            continue;
        };
        let user = users.remove(place);
        let id = if user.name.is_empty() || !names.insert(user.name.clone()) { &user.id } else { &user.name };
        if user.signs {
            left.push(format!("The key that signs the webhook of {id}. Give that webhook a new one."));
        }
        if user.pool {
            left.push(format!("The shared proxy of {id}. Set it on the device before you start Wigwag."));
        }
        let token = user.token.clone().filter(|t| tokens.insert(t.clone()));
        if token.is_none() {
            left.push(format!("The token of {id}, because it is empty or another user has the same."));
        }
        let webhook = user.webhook.clone().map(|url| webhook(url, &user.events, id, left));
        let (messages, others) = history(own, &user.id, &phone, keys_of.lid.as_deref(), &hidden, &clock)?;
        special += others;
        let mut chats = BTreeMap::new();
        for message in &messages {
            let new = || PastChat { id: message.chat.clone(), ..PastChat::default() };
            let chat = chats.entry(message.chat.clone()).or_insert_with(new);
            chat.last_at = chat.last_at.max(Some(message.at));
        }
        gowa::marks(keys, &keys_of.jid, &hidden, &mut chats)?;
        let past = Past {
            people: gowa::people(keys, &keys_of.jid, &hidden)?,
            chats: chats.into_values().collect(),
            messages: messages.into_iter().filter_map(earlier).collect(),
            ..Past::default()
        };
        let id = id.clone();
        numbers.push(Number {
            id,
            keys: keys_of,
            business,
            webhook,
            proxy: user.proxy,
            past,
            token,
            ..Number::default()
        });
    }
    if special > 0 {
        left.push(counted(special, "message") + " of its history: reactions, contacts, places and unknown ones.");
    }
    if unused > 0 {
        left.push(counted(unused, "linked device") + " without a user of WuzAPI.");
    }
    Ok(numbers)
}

fn webhook(url: String, wanted: &[String], id: &str, left: &mut Vec<String>) -> Wish {
    let all = wanted.iter().any(|w| w == "All");
    let ours = |theirs: &String| EVENTS.iter().find(|e| e.0 == theirs).map(|e| e.1.to_owned());
    let mut events: Vec<String> = wanted.iter().filter(|_| !all).filter_map(ours).collect();
    events.dedup();
    let none: Vec<&str> = wanted.iter().filter(|w| !all && ours(w).is_none()).map(String::as_str).collect();
    if !none.is_empty() {
        left.push(format!("These events of the webhook of {id}: {}.", none.join(", ")));
    }
    if url.starts_with("https:") {
        left.push(format!(
            "The certificate of the webhook of {id} is checked from now on. For a receiver with one of its own, turn on accept_invalid_certificate."
        ));
    }
    // Without a chosen event it sends nothing there. For us an empty list means every event.
    Wish { url, paused: events.is_empty() && !all, events, ..Wish::default() }
}

/// The messages it kept for one user, with edits and deletions done, and how many of a kind we do not take.
fn history(
    db: &Copy,
    user: &str,
    phone: &str,
    lid: Option<&str>,
    hidden: &HashMap<String, String>,
    clock: &TimeZone,
) -> Result<(Vec<Earlier>, usize)> {
    let on_its_clock = |at: i64| {
        let written = Timestamp::from_second(at).ok()?.to_zoned_datetime(TimeZone::UTC).datetime();
        written.to_zoned_datetime(clock.clone()).ok().map(|t| t.timestamp().as_second())
    };
    let own = [Some(phone), lid.and_then(|l| l.split([':', '@']).next())];
    let rows = db.all("message_history", "WHERE user_id = ?1 ORDER BY timestamp, id", user, |r| {
        let text = |column| maybe::<String>(r, column).filter(|t| !t.is_empty());
        let event: Value = text("datajson").and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let (chat, sender): (String, String) = (r.get("chat_jid")?, r.get("sender_jid")?);
        let from_me = sender == "me"
            || own.contains(&sender.split([':', '@']).next())
            || event["Info"]["IsFromMe"].as_bool().unwrap_or_default();
        let sender = match sender.split_once(':').and_then(|(who, rest)| Some((who, rest.split_once('@')?.1))) {
            Some((who, server)) => format!("{who}@{server}"),
            None => sender,
        };
        let kind: String = r.get("message_type")?;
        let part = if kind == "video" && event["Message"]["videoMessage"].is_null() { "ptv" } else { &kind };
        let file = &event["Message"][format!("{part}Message")];
        let word = |name: &str| file[name].as_str().map(str::to_owned);
        let bytes = |name: &str| BASE64_STANDARD.decode(file[name].as_str()?).ok();
        let shape = match kind.as_str() {
            "video" if part == "ptv" && file.is_object() => "video_note".into(),
            "audio" if file["PTT"].as_bool().unwrap_or_default() => "ptt".into(),
            _ => kind,
        };
        let message = Earlier {
            id: r.get("message_id")?,
            chat: gowa::person(chat, hidden),
            sender: if from_me { format!("{phone}@{NUMBER}") } else { gowa::person(sender, hidden) },
            from_me,
            at: seconds(r, "sent_at").or_else(|| on_its_clock(seconds(r, "timestamp")?)).unwrap_or_default(),
            text: text("text_content"),
            kind: Some(shape),
            file_name: word("fileName"),
            url: word("URL"),
            path: word("directPath"),
            key: bytes("mediaKey"),
            sha256: bytes("fileSHA256"),
            sealed_sha256: bytes("fileEncSHA256"),
            size: file["fileLength"].as_u64().unwrap_or_default(),
        };
        Ok((message, text("quoted_message_id")))
    })?;
    let (mut messages, mut others) = (Vec::<Earlier>::new(), 0);
    for (message, about) in rows {
        match message.kind.as_deref().unwrap_or_default() {
            "edit" => {
                if let Some(first) = messages.iter_mut().find(|m| Some(&m.id) == about.as_ref()) {
                    first.text = message.text;
                }
            }
            "delete" => messages.retain(|m| Some(&m.id) != message.text.as_ref()),
            "reaction" | "contact" | "location" | "unknown" => others += 1,
            _ => messages.push(message),
        }
    }
    Ok((messages, others))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use axum::http::{HeaderMap, HeaderValue, header};

    use super::*;
    use crate::access::Access;
    use crate::store::Store;

    /// The folder of WuzAPI with made-up users, or the two files that releases before 1.1.1 kept.
    pub(crate) fn folder(at: &Path, two_files: bool) -> PathBuf {
        let text = |file: &str| {
            std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/moves").join(file)).unwrap()
        };
        let (home, from) = (at.join("dbdata"), at.join("made-up.db"));
        std::fs::create_dir_all(&home).unwrap();
        rusqlite::Connection::open(&from).unwrap().execute_batch(&text("gowa/storages/whatsapp.sql")).unwrap();
        let db = rusqlite::Connection::open(home.join("main.db")).unwrap();
        db.execute_batch(&text("wuzapi/main.sql")).unwrap();
        db.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        db.execute("ATTACH ?1 AS made_up", [from.to_str().unwrap()]).unwrap();
        let sql = "SELECT name FROM made_up.sqlite_master WHERE type = 'table' AND name GLOB 'whatsmeow_*'
                   AND name <> 'whatsmeow_version'";
        let tables: Vec<String> =
            db.prepare(sql).unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        for table in tables {
            db.execute_batch(&format!("INSERT INTO main.{table} SELECT * FROM made_up.{table}")).unwrap();
        }
        db.execute_batch(&text("wuzapi/users.sql")).unwrap();
        if two_files {
            db.execute("ATTACH ?1 AS apart", [home.join("users.db").to_str().unwrap()]).unwrap();
            for table in ["message_history", "migrations", "users"] {
                let sql = format!("CREATE TABLE apart.{table} AS SELECT * FROM main.{table}; DROP TABLE main.{table}");
                db.execute_batch(&sql).unwrap();
            }
        }
        at.into()
    }

    #[test]
    fn what_wuzapi_keeps_comes_along() {
        for two_files in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let old = super::super::read(&*folder(dir.path(), two_files), dir.path()).unwrap();
            assert_eq!((old.name, old.doubts()), ("WuzAPI", Vec::new()));
            let ids: Vec<_> = old.numbers.iter().map(|n| (n.id.as_str(), n.phone())).collect();
            assert_eq!(ids, [("shop", "6281100001001"), ("office", "6281100001002")]);
            let (shop, office) = (&old.numbers[0], &old.numbers[1]);
            let hook = shop.webhook.as_ref().unwrap();
            assert_eq!((hook.url.as_str(), hook.paused), ("https://example.com/hook", false));
            assert_eq!(hook.events, ["message*", "message.ack"]);
            assert_eq!(office.proxy.as_deref(), Some("http://proxy.example.com:3128"));
            assert_eq!((shop.past.chats.len(), shop.past.messages.len()), (2, 4));
            assert!(shop.past.people.iter().any(|p| p.saved_name.as_deref() == Some("The office")));
            let said = old.left.join("\n");
            for part in [
                "signs the webhook of shop",
                "certificate of the webhook of shop",
                "Presence",
                "1 message of its history",
                "1 linked device",
            ] {
                assert!(said.contains(part), "{part}: {said}");
            }
        }
    }

    #[test]
    fn edits_deletions_and_files_of_its_history() {
        let dir = tempfile::tempdir().unwrap();
        folder(dir.path(), false);
        let db = Copy::open(&dir.path().join("dbdata/main.db"), dir.path()).unwrap();
        let hidden = gowa::hidden(&db).unwrap();
        let (kept, others) = history(&db, "0a1b", "6281100001001", None, &hidden, &TimeZone::UTC).unwrap();
        let texts: Vec<_> = kept.iter().map(|m| (m.id.as_str(), m.text.as_deref().unwrap(), m.from_me)).collect();
        let expected = [
            ("W1", "Are you open at nine?", false),
            ("W3", "Yes, come in.", true),
            ("W4", "The way to our door", false),
            ("W5", "Good morning", false),
        ];
        assert_eq!((texts.as_slice(), others), (expected.as_slice(), 1));
        assert_eq!((kept[2].key.as_deref(), kept[2].size, kept[2].at), (Some(&[1, 2, 3][..]), 1234, 1797754380));
        assert_eq!(kept[3].sender, "6281100001002@s.whatsapp.net", "the group knew only the hidden id");
    }

    #[tokio::test]
    async fn its_token_opens_its_own_device_here() {
        let (old, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let args = [folder(old.path(), false).to_str().unwrap().to_owned(), "--yes".into()];
        let engine = Arc::new(crate::engine::fake::Fake::default());
        crate::cli::moving(&args, data.path(), engine, crate::core::Settings::default()).await.unwrap();
        let store = Store::open(&data.path().join("wigwag.db")).unwrap();
        let access = Access::open(&store, &[]).await.unwrap();
        let caller = |token: &'static str| {
            access.caller(&HeaderMap::from_iter([(header::AUTHORIZATION, HeaderValue::from_static(token))]))
        };
        let shop = caller("Bearer a-made-up-token").unwrap();
        assert_eq!((shop.devices, shop.scopes.contains(&crate::ops::Scope::Admin)), (vec!["shop".to_owned()], false));
        assert_eq!(caller("Bearer another-token").unwrap().devices, ["office"]);
        assert!(caller("Bearer unknown").is_none());
    }
}
