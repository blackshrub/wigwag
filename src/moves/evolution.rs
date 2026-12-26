//! Evolution Go. Its keys are whatsmeow's tables and its numbers lie in a second database. It keeps no message text.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{Context, Result};
use serde_json::Value;

use super::gowa::{self, words};
use super::{Number, Old, Stores, counted, maybe};
use crate::engine::Past;
use crate::webhook::Wish;

/// Its own tables, which lie beside the keys when both are in one database.
pub(super) const TABLES: &[&str] = &["instances"];

/// Its events, with ours that say the same.
const EVENTS: [(&str, &[&str]); 8] = [
    ("MESSAGE", &["message*"]),
    ("SEND_MESSAGE", &["message.state"]),
    ("READ_RECEIPT", &["message.ack"]),
    ("CALL", &["call.*"]),
    ("CONNECTION", &["device.*"]),
    ("GROUP", &["group.*"]),
    ("QRCODE", &["device.qr", "device.qr_expired"]),
    ("HISTORY_SYNC", &["history.received"]),
];

struct Instance {
    id: String,
    name: String,
    token: Option<String>,
    jid: String,
    webhook: Option<String>,
    events: Vec<String>,
    proxy: Option<String>,
    /// What it does by itself, in our words.
    habits: Vec<&'static str>,
}

pub(super) fn read(stores: &Stores, env: &HashMap<String, String>) -> Result<Option<Old>> {
    let (Some(keys), Some(own)) = (stores.with("whatsmeow_device"), stores.with("instances")) else {
        return Ok(None);
    };
    let keys_are = ("the keys", Some(keys), "whatsmeow_version", "version", gowa::TESTED[0]);
    let newer = gowa::newer("Evolution Go", &[keys_are])?;
    let mut left = vec![
        "Its paths and the form of its webhooks. Requests and events use the ones of Wigwag.".to_owned(),
        "The global API key. Wigwag has logins of its own.".to_owned(),
    ];
    let hidden = gowa::hidden(keys)?;
    let mut instances = own
        .all("instances", "WHERE ?1 = '' ORDER BY created_at, id", "", |r| {
            let text = |column| maybe::<String>(r, column).filter(|t| !t.trim().is_empty());
            let on = |column| maybe::<bool>(r, column).unwrap_or_default();
            let habits = [
                ("reject_call", "Declining calls"),
                ("read_messages", "Marking messages as read"),
                ("always_online", "Being always online"),
                ("ignore_groups", "Ignoring groups"),
                ("ignore_status", "Ignoring status updates"),
            ];
            Ok(Instance {
                id: r.get("id")?,
                name: text("name").unwrap_or_default(),
                token: text("token"),
                jid: text("jid").unwrap_or_default(),
                webhook: text("webhook"),
                events: words(text("events")),
                proxy: text("proxy").and_then(|p| proxy(&serde_json::from_str(&p).ok()?)),
                habits: habits.into_iter().filter(|(column, _)| on(*column)).map(|(_, what)| what).collect(),
            })
        })
        .with_context(|| format!("could not read {}", own.name))?;
    let (mut numbers, mut unused, mut names) = (Vec::new(), 0, HashSet::new());
    for (keys_of, business) in gowa::whatsmeow(keys, keys, &hidden)? {
        let Some(place) = instances.iter().position(|i| i.jid == keys_of.jid) else {
            unused += 1;
            continue;
        };
        let instance = instances.remove(place);
        let named = !instance.name.is_empty() && names.insert(instance.name.clone());
        let id = if named { instance.name } else { instance.id };
        for habit in instance.habits {
            left.push(format!("{habit} by itself, for {id}. Turn it on in the settings of the device."));
        }
        if instance.token.is_none() {
            left.push(format!("The token of {id}, because it is empty."));
        }
        let mut chats = BTreeMap::new();
        gowa::marks(keys, &keys_of.jid, &hidden, &mut chats)?;
        numbers.push(Number {
            past: Past {
                people: gowa::people(keys, &keys_of.jid, &hidden)?,
                chats: chats.into_values().collect(),
                ..Past::default()
            },
            webhook: instance.webhook.map(|url| webhook(url, &instance.events, &id, &mut left)),
            id,
            keys: keys_of,
            business,
            proxy: instance.proxy,
            token: instance.token,
            ..Number::default()
        });
    }
    if unused > 0 {
        left.push(counted(unused, "linked device") + " without an instance.");
    }
    let get = |name: &str| env.get(name).filter(|v| !v.trim().is_empty());
    if ["AMQP_URL", "NATS_URL"].iter().any(|name| get(name).is_some()) {
        left.push("Events to RabbitMQ and NATS.".into());
    }
    let settings = get("WEBHOOK_URL").map(|url| ("WIGWAG_WEBHOOK", url.clone())).into_iter().collect();
    Ok(Some(Old { name: "Evolution Go", numbers, settings, left, newer, ..Old::default() }))
}

/// `{"protocol": "http", "host": "…", "port": "…", "username": "…", "password": "…"}` as one address.
fn proxy(from: &Value) -> Option<String> {
    let part = |name: &str| from[name].as_str().filter(|t| !t.is_empty());
    let (host, port) = (part("host")?, part("port")?);
    let safe = |text: &str| percent_encoding::utf8_percent_encode(text, percent_encoding::NON_ALPHANUMERIC).to_string();
    let who = part("username").map(|user| format!("{}:{}@", safe(user), safe(part("password").unwrap_or_default())));
    // Without a protocol it goes by the port.
    let socks = matches!(port.parse().unwrap_or(0), 1080 | 2080 | 42000..=43000);
    let protocol = part("protocol").unwrap_or(if socks { "socks5" } else { "http" });
    Some(format!("{protocol}://{}{host}:{port}", who.unwrap_or_default()))
}

fn webhook(url: String, wanted: &[String], id: &str, left: &mut Vec<String>) -> Wish {
    let all = wanted.iter().any(|w| w == "ALL");
    let ours = |theirs: &String| EVENTS.iter().find(|e| e.0 == theirs).map(|e| e.1);
    let events: Vec<String> =
        wanted.iter().filter(|_| !all).filter_map(ours).flatten().map(|e| (*e).to_owned()).collect();
    let none: Vec<&str> = wanted.iter().filter(|w| !all && ours(w).is_none()).map(String::as_str).collect();
    if !none.is_empty() {
        left.push(format!("These events of the webhook of {id}: {}.", none.join(", ")));
    }
    // Without a chosen event it sends nothing there. For us an empty list means every event.
    Wish { url, paused: events.is_empty() && !all, events, ..Wish::default() }
}
