//! GOWA (go-whatsapp-web-multidevice). Its keys are whatsmeow's tables, its history is a database of its own.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rusqlite::Row;

use super::{Copy, Number, Old, know, maybe, signal};
use crate::engine::moved::{Earlier, Keys, Peer, Signed, SyncKey, earlier};
use crate::engine::{Known, Past, PastChat};
use crate::webhook::Wish;

pub(super) const NUMBER: &str = "s.whatsapp.net";

/// The newest tables that a test moves: of whatsmeow, and of GOWA's own history.
pub(super) const TESTED: [i64; 2] = [16, 67];

/// The databases of GOWA under this folder, or beside a file somebody named.
pub(super) fn files(folder: &Path) -> Vec<PathBuf> {
    let inside = ["", "storages", "src/storages"].map(|part| folder.join(part));
    let Some(home) = inside.iter().find(|f| f.join("whatsapp.db").is_file()) else { return Vec::new() };
    ["whatsapp.db", "chatstorage.db"].map(|f| home.join(f)).into_iter().filter(|f| f.is_file()).collect()
}

pub(super) fn read(folder: &Path, scratch: &Path) -> Result<Option<Old>> {
    let files = files(folder);
    let Some(keys) = files.first() else { return Ok(None) };
    let keys = Copy::open(keys, scratch)?;
    if !keys.has("whatsmeow_device")? {
        return Ok(None);
    }
    let history = files.get(1).map(|f| Copy::open(f, scratch)).transpose()?;
    let newer = newer(
        "GOWA",
        [
            ("the keys", Some(&keys), "whatsmeow_version", "version", TESTED[0]),
            ("the history", history.as_ref(), "schema_info", "version", TESTED[1]),
        ],
    )?;
    let numbers = numbers(&keys, history.as_ref()).with_context(|| match newer.is_empty() {
        true => format!("could not read {}", files[0].display()),
        false => format!("{} Look for an update of Wigwag", newer.join(" ")),
    })?;
    let (settings, left) = settings(&env(folder, &files[0]));
    Ok(Some(Old { name: "GOWA", folder: folder.into(), container: None, numbers, settings, left, newer }))
}

/// What a version is of, its database, table and column, and the newest one we tested.
pub(super) type Version<'a> = (&'a str, Option<&'a Copy>, &'a str, &'a str, i64);

/// What of these databases is newer than the ones we tested.
pub(super) fn newer(name: &str, parts: [Version; 2]) -> Result<Vec<String>> {
    let mut new = Vec::new();
    for (what, db, table, column, tested) in parts {
        let Some(db) = db.filter(|db| db.has(table).unwrap_or_default()) else { continue };
        let found: i64 = db.query_row(&format!("SELECT coalesce(max({column}), 0) FROM {table}"), [], |r| r.get(0))?;
        if found > tested {
            new.push(format!(
                "{name} keeps {what} in version {found} of its tables. Wigwag was tested up to version {tested}."
            ));
        }
    }
    Ok(new)
}

/// The number behind every hidden id.
pub(super) fn hidden(keys: &Copy) -> Result<HashMap<String, String>> {
    let hidden = keys.all("whatsmeow_lid_map", "WHERE ?1 = ''", "", |r| Ok((r.get("lid")?, r.get("pn")?)))?;
    Ok(hidden.into_iter().collect())
}

/// One person is one chat, also when the old gateway knew only the hidden id at first.
pub(super) fn person(jid: String, hidden: &HashMap<String, String>) -> String {
    match jid.strip_suffix("@lid").and_then(|lid| hidden.get(lid)) {
        Some(number) => format!("{number}@{NUMBER}"),
        None => jid,
    }
}

fn numbers(keys: &Copy, history: Option<&Copy>) -> Result<Vec<Number>> {
    let hidden = hidden(keys)?;
    let all = whatsmeow(keys, &hidden)?.into_iter().enumerate();
    all.map(|(place, of)| number(of, keys, history, &hidden, place == 0)).collect()
}

type Records = Vec<(Peer, Vec<u8>)>;

/// Every linked number in whatsmeow's tables, with whether its phone runs WhatsApp Business.
pub(super) fn whatsmeow(db: &Copy, hidden: &HashMap<String, String>) -> Result<Vec<(Keys, bool)>> {
    let mut found = db.all("whatsmeow_device", "WHERE ?1 = ''", "", |r| {
        let fixed = |column| -> rusqlite::Result<[u8; 32]> { r.get(column) };
        let keys = Keys {
            jid: r.get("jid")?,
            lid: maybe(r, "lid"),
            name: maybe(r, "push_name").unwrap_or_default(),
            registration_id: r.get("registration_id")?,
            noise: fixed("noise_key")?,
            identity: fixed("identity_key")?,
            signed_pre_key: fixed("signed_pre_key")?,
            signed_pre_key_id: r.get("signed_pre_key_id")?,
            signed_pre_key_signature: r.get("signed_pre_key_sig")?,
            adv_secret: r.get("adv_key")?,
            account: Signed {
                details: r.get("adv_details")?,
                account_signature: r.get("adv_account_sig")?,
                account_key: r.get("adv_account_sig_key")?,
                device_signature: r.get("adv_device_sig")?,
            },
            hidden_ids: maybe::<i64>(r, "lid_migration_ts").unwrap_or_default() > 0,
            ..Keys::default()
        };
        let business = maybe::<String>(r, "platform").is_some_and(|p| p.starts_with("smb"));
        Ok((keys, business))
    })?;
    for (keys, _) in &mut found {
        let own = keys.jid.clone();
        let peers = |table, rest: &str, value: &'static str| -> Result<(Records, usize)> {
            let rows = db.all(table, rest, &own, |r| Ok((r.get::<_, String>("their_id")?, r.get(value)?)))?;
            let all = rows.len();
            let known: Records =
                rows.into_iter().filter_map(|(id, bytes)| Some((Peer::from_signal(&id)?, bytes))).collect();
            let strangers = all - known.len();
            Ok((known, strangers))
        };
        (keys.identities, _) = peers("whatsmeow_identity_keys", "WHERE our_jid = ?1", "identity")?;
        (keys.sessions, keys.strangers) =
            peers("whatsmeow_sessions", "WHERE our_jid = ?1 AND session IS NOT NULL", "session")?;
        // One that cannot be read stays as it is. The session store counts it and leaves it out.
        for (_, record) in &mut keys.sessions {
            *record = signal::session(record).unwrap_or_else(|_| record.clone());
        }
        let groups = db.all("whatsmeow_sender_keys", "WHERE our_jid = ?1", &own, |r| {
            Ok((r.get("chat_id")?, r.get::<_, String>("sender_id")?, r.get("sender_key")?))
        })?;
        keys.sender_keys = groups
            .into_iter()
            .filter_map(|(g, w, k)| {
                let k: Vec<u8> = k;
                Some((g, Peer::from_signal(&w)?, signal::group(&k).unwrap_or(k)))
            })
            .collect();
        keys.pre_keys = db.all("whatsmeow_pre_keys", "WHERE jid = ?1", &own, |r| {
            Ok((r.get("key_id")?, r.get("key")?, r.get("uploaded")?))
        })?;
        keys.sync_keys = db.all("whatsmeow_app_state_sync_keys", "WHERE jid = ?1", &own, |r| {
            Ok(SyncKey {
                id: r.get("key_id")?,
                data: r.get("key_data")?,
                fingerprint: r.get("fingerprint")?,
                at: r.get("timestamp")?,
            })
        })?;
        keys.collections = db.all("whatsmeow_app_state_version", "WHERE jid = ?1", &own, |r| {
            Ok((r.get("name")?, r.get::<_, i64>("version")? as u64, r.get("hash")?))
        })?;
        keys.macs =
            db.all("whatsmeow_app_state_mutation_macs", "WHERE jid = ?1 ORDER BY name, version", &own, |r| {
                Ok((r.get("name")?, r.get::<_, i64>("version")? as u64, r.get("index_mac")?, r.get("value_mac")?))
            })?;
        keys.hidden = hidden.iter().map(|(lid, number)| (lid.clone(), number.clone())).collect();
        keys.secrets = db.all("whatsmeow_message_secrets", "WHERE our_jid = ?1", &own, |r| {
            Ok((r.get("chat_jid")?, r.get("sender_jid")?, r.get("message_id")?, r.get("key")?))
        })?;
        keys.tokens = db.all("whatsmeow_privacy_tokens", "WHERE our_jid = ?1", &own, |r| {
            Ok((r.get("their_jid")?, r.get("token")?, r.get("timestamp")?))
        })?;
        keys.nct_salt = db.all("whatsmeow_nct_salt", "WHERE our_jid = ?1", &own, |r| r.get("salt"))?.pop();
    }
    Ok(found)
}

/// GOWA writes times as text, older versions with a zone that SQLite does not know.
pub(super) fn seconds(row: &Row, column: &str) -> Option<i64> {
    if let Some(number) = maybe::<i64>(row, column) {
        return Some(number);
    }
    let text: String = maybe(row, column)?;
    let text = text.trim();
    let whole = text.get(..19)?.replace(' ', "T");
    let zone = text.get(19..)?.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit()).trim_start();
    let zone = match zone.get(..5) {
        Some(z) if z.contains(':') => zone.get(..6)?.to_owned(),
        Some(z) => format!("{}:{}", z.get(..3)?, z.get(3..)?),
        None => "+00:00".into(),
    };
    format!("{whole}{zone}").parse::<jiff::Timestamp>().ok().map(|t| t.as_second())
}

/// The people whatsmeow knows for one device.
pub(super) fn people(db: &Copy, jid: &str, hidden: &HashMap<String, String>) -> Result<Vec<Known>> {
    let mut people = Vec::new();
    for found in db.all("whatsmeow_contacts", "WHERE our_jid = ?1", jid, |r| {
        let name = |column| maybe::<String>(r, column).filter(|n| !n.is_empty());
        Ok(Known {
            id: r.get("their_jid")?,
            saved_name: name("full_name").or_else(|| name("first_name")),
            own_name: name("push_name").or_else(|| name("business_name")),
            ..Known::default()
        })
    })? {
        let lid = found.id.ends_with("@lid").then(|| found.id.clone());
        know(&mut people, Known { id: person(found.id, hidden), lid, ..found });
    }
    for (lid, phone) in hidden {
        let id = format!("{phone}@{NUMBER}");
        if let Some(person) = people.iter_mut().find(|p| p.id == id) {
            person.lid = Some(format!("{lid}@lid"));
        }
    }
    Ok(people)
}

/// Adds which chats are muted, pinned and archived.
pub(super) fn marks(
    db: &Copy,
    jid: &str,
    hidden: &HashMap<String, String>,
    chats: &mut BTreeMap<String, PastChat>,
) -> Result<()> {
    for (chat, muted, pinned, archived) in db.all("whatsmeow_chat_settings", "WHERE our_jid = ?1", jid, |r| {
        let muted = maybe::<i64>(r, "muted_until").filter(|m| *m != 0);
        Ok((r.get::<_, String>("chat_jid")?, muted, r.get::<_, bool>("pinned")?, r.get::<_, bool>("archived")?))
    })? {
        let id = person(chat, hidden);
        let chat = chats.entry(id.clone()).or_insert_with(|| PastChat { id, ..PastChat::default() });
        (chat.muted_until, chat.archived) = (muted, chat.archived || archived);
        chat.pinned_at = pinned.then(|| chat.last_at.unwrap_or(1));
    }
    Ok(())
}

fn number(
    (keys, business): (Keys, bool),
    db: &Copy,
    history: Option<&Copy>,
    hidden: &HashMap<String, String>,
    first: bool,
) -> Result<Number> {
    let plain = format!("{}@{NUMBER}", keys.jid.split([':', '@']).next().unwrap_or_default());
    let one = |jid: String| person(jid, hidden);
    let mut number = Number { id: plain.trim_end_matches("@s.whatsapp.net").into(), business, ..Number::default() };
    let mut past = Past { people: people(db, &keys.jid, hidden)?, ..Past::default() };
    let mut chats = BTreeMap::new();
    if let Some(history) = history {
        let row = history.all("devices", "WHERE ?1 IN (ad_jid, device_id, jid)", &keys.jid, device);
        // Before version 9 there was one number and no table for it.
        let row = match row.unwrap_or_default().pop() {
            Some(row) => Some(row),
            None => history.all("devices", "WHERE jid = ?1", &plain, device).unwrap_or_default().pop(),
        };
        if let Some(row) = row {
            (number.id, number.webhook, number.proxy, number.linked_at) = row;
        }
        let mut own = vec![number.id.clone(), keys.jid.clone(), plain.clone()];
        // Before version 8 there was one number, and its history did not say whose it is.
        own.extend(first.then(String::new));
        let whose = |table| -> Result<&str> {
            let says = history.has_column(table, "device_id")?;
            Ok(if says { "WHERE device_id = ?1" } else { "WHERE ?1 = ''" })
        };
        let (of_chats, of_messages) = (whose("chats")?, whose("messages")?);
        for id in &own {
            for (chat, name, last_at, disappearing, archived) in history.all("chats", of_chats, id, |r| {
                Ok((
                    r.get::<_, String>("jid")?,
                    maybe::<String>(r, "name").filter(|n| !n.is_empty()),
                    seconds(r, "last_message_time"),
                    maybe::<u32>(r, "ephemeral_expiration").unwrap_or_default(),
                    maybe::<bool>(r, "archived").unwrap_or_default(),
                ))
            })? {
                let id = one(chat);
                let chat = PastChat { id: id.clone(), name, last_at, disappearing, archived, ..PastChat::default() };
                chats.entry(id).or_insert(chat);
            }
            for message in history.all("messages", of_messages, id, |r| {
                let text = |column| maybe::<String>(r, column).filter(|t| !t.is_empty());
                let bytes = |column| maybe::<Vec<u8>>(r, column).filter(|b| !b.is_empty());
                Ok(Earlier {
                    id: r.get("id")?,
                    chat: r.get("chat_jid")?,
                    sender: maybe(r, "sender").unwrap_or_default(),
                    from_me: maybe(r, "is_from_me").unwrap_or_default(),
                    at: seconds(r, "timestamp").unwrap_or_default(),
                    text: text("content"),
                    kind: text("media_type"),
                    file_name: text("filename"),
                    url: text("url"),
                    path: text("direct_path"),
                    key: bytes("media_key"),
                    sha256: bytes("file_sha256"),
                    sealed_sha256: bytes("file_enc_sha256"),
                    size: maybe::<i64>(r, "file_length").unwrap_or_default() as u64,
                })
            })? {
                let sender = if message.sender.contains('@') || message.sender.is_empty() {
                    message.sender.clone()
                } else {
                    format!("{}@{NUMBER}", message.sender)
                };
                let sender = if message.from_me { plain.clone() } else { one(sender) };
                past.messages.extend(earlier(Earlier { chat: one(message.chat.clone()), sender, ..message }));
            }
        }
        // The three names of a device may hold the same message.
        past.messages.sort_by(|a, b| (&a.chat, &a.id).cmp(&(&b.chat, &b.id)));
        past.messages.dedup_by(|a, b| a.chat == b.chat && a.id == b.id);
    }
    marks(db, &keys.jid, hidden, &mut chats)?;
    past.chats = chats.into_values().collect();
    Ok(Number { keys, past, ..number })
}

type Row4 = (String, Option<Wish>, Option<String>, Option<i64>);

fn device(r: &Row) -> rusqlite::Result<Row4> {
    let text = |column| maybe::<String>(r, column).filter(|t| !t.trim().is_empty());
    let headers = text("webhook_headers").and_then(|h| serde_json::from_str(&h).ok()).unwrap_or_default();
    let webhook = text("webhook_url").map(|url| Wish {
        url,
        secret: text("webhook_secret"),
        events: words(text("webhook_events")),
        headers,
        accept_invalid_certificate: maybe(r, "webhook_insecure_skip_verify").unwrap_or_default(),
        ..Wish::default()
    });
    Ok((r.get("device_id")?, webhook, text("proxy_url"), seconds(r, "paired_at").or_else(|| seconds(r, "created_at"))))
}

pub(super) fn words(list: Option<String>) -> Vec<String> {
    list.iter().flat_map(|l| l.split(',')).map(|w| w.trim().to_owned()).filter(|w| !w.is_empty()).collect()
}

/// The settings file of GOWA, which lies in the folder, above its databases or in `src`.
pub(super) fn env(folder: &Path, database: &Path) -> HashMap<String, String> {
    let above = database.parent().and_then(Path::parent);
    let places = [Some(folder.join(".env")), Some(folder.join("src/.env")), above.map(|a| a.join(".env"))];
    let text = places.into_iter().flatten().find_map(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    pairs(text.lines())
}

/// `NAME=value` lines, the way a settings file and a container write them.
pub(super) fn pairs<'a>(lines: impl Iterator<Item = &'a str>) -> HashMap<String, String> {
    let pair = |line: &str| {
        let (name, value) = line.trim().trim_start_matches("export ").split_once('=')?;
        if name.starts_with('#') {
            return None;
        }
        let value = value.trim();
        let bare = value.strip_prefix('"').and_then(|v| v.strip_suffix('"'));
        let bare = bare.or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')));
        Some((name.trim().to_owned(), bare.unwrap_or(value).to_owned()))
    };
    lines.filter_map(pair).collect()
}

/// What of its settings we have under another name, and what we have not.
pub fn settings(env: &HashMap<String, String>) -> (Vec<(&'static str, String)>, Vec<String>) {
    let get = |name: &str| env.get(name).filter(|v| !v.trim().is_empty());
    let mut ours = Vec::new();
    for (theirs, name) in [
        ("APP_BASIC_AUTH", "WIGWAG_BASIC_AUTH"),
        ("WHATSAPP_WEBHOOK", "WIGWAG_WEBHOOK"),
        ("WHATSAPP_WEBHOOK_SECRET", "WIGWAG_WEBHOOK_SECRET"),
        ("WHATSAPP_WEBHOOK_EVENTS", "WIGWAG_WEBHOOK_EVENTS"),
        ("WHATSAPP_PROXY", "WIGWAG_PROXY"),
        ("APP_BASE_PATH", "WIGWAG_BASE_PATH"),
    ] {
        ours.extend(get(theirs).map(|value| (name, value.clone())));
    }
    if get("APP_PORT").is_some() || get("APP_HOST").is_some() {
        let host = get("APP_HOST").map_or("0.0.0.0", String::as_str);
        ours.push(("WIGWAG_LISTEN", format!("{host}:{}", get("APP_PORT").map_or("3000", String::as_str))));
    }
    let on = |name: &str| get(name).is_some_and(|v| v == "true" || v == "1");
    let mut left = Vec::new();
    let mut say = |yes: bool, what: &str| yes.then(|| left.push(what.to_owned()));
    say(get("WHATSAPP_AUTO_REPLY").is_some(), "The automatic reply. Make a rule for it under automatic replies.");
    say(on("WHATSAPP_AUTO_MARK_READ"), "Marking messages as read by itself. Turn it on in the settings of the device.");
    say(on("WHATSAPP_AUTO_REJECT_CALL"), "Declining calls by itself. Turn it on in the settings of the device.");
    say(on("CHATWOOT_ENABLED"), "The connection to Chatwoot.");
    say(
        env.get("DB_URI").is_some_and(|u| u.starts_with("postgres")),
        "Numbers in PostgreSQL. Only the files in this folder were read.",
    );
    (ours, left)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tested_versions_are_the_ones_in_the_tests() {
        let home = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/moves/gowa");
        let files = ["storages", "tables"].map(|part| std::fs::read_dir(home.join(part)).unwrap());
        let mut newest = [0; 2];
        for file in files.into_iter().flatten() {
            let db = rusqlite::Connection::open_in_memory().unwrap();
            db.execute_batch(&std::fs::read_to_string(file.unwrap().path()).unwrap()).unwrap();
            for (newest, table) in newest.iter_mut().zip(["whatsmeow_version", "schema_info"]) {
                let version = db.query_row(&format!("SELECT max(version) FROM {table}"), [], |r| r.get(0));
                *newest = version.unwrap_or(0).max(*newest);
            }
        }
        assert_eq!(newest, TESTED);
    }

    #[test]
    fn times_of_every_version() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        let read = |text: &str| db.query_row("SELECT ?1 AS t", [text], |r| Ok(seconds(r, "t"))).unwrap();
        for text in [
            "2026-12-20 08:10:00.5+00:00",
            "2026-12-20 15:10:00+07:00",
            "2026-12-20 15:10:00.123456789 +0700 WIB",
            "2026-12-20T08:10:00Z",
            "2026-12-20 08:10:00",
        ] {
            assert_eq!(read(text), Some(1797754200), "{text}");
        }
        assert_eq!(read("yesterday"), None);
    }
}
