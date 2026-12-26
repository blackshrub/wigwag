//! Chatwoot: what people write on WhatsApp becomes a conversation there, and what an agent answers goes back.

mod client;
mod from;
mod history;
mod to;
mod words;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use parking_lot::{Mutex, RwLock};
use rusqlite::{Connection as Db, OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::{ApiError, Core, now};
use crate::webhook::Last;
use client::Chatwoot;
pub use from::{knock, serve};
pub use history::{History, Progress};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS chatwoot (
    device_id TEXT PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    config TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS chatwoot_chats (
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    chat TEXT NOT NULL,
    conversation INTEGER NOT NULL,
    PRIMARY KEY (device_id, chat)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS chatwoot_chats_there ON chatwoot_chats (device_id, conversation);
CREATE TABLE IF NOT EXISTS chatwoot_messages (
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    message INTEGER NOT NULL,
    conversation INTEGER NOT NULL,
    PRIMARY KEY (device_id, id)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS chatwoot_messages_there ON chatwoot_messages (device_id, message);
CREATE TABLE IF NOT EXISTS chatwoot_jobs (
    seq INTEGER PRIMARY KEY,
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    conversation INTEGER NOT NULL,
    message INTEGER NOT NULL,
    remove INTEGER NOT NULL,
    body TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_at INTEGER NOT NULL,
    UNIQUE (device_id, message, remove)
) STRICT;
";

/// The name of the bridge in the queue of the webhooks, which carries everything that goes to Chatwoot.
pub const RECEIVER: &str = "chatwoot";
/// In front of WhatsApp's id of a message, as its `source_id` in Chatwoot.
const SOURCE: &str = "WAID:";

/// How a number is connected to an inbox of Chatwoot.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Wish {
    /// Where Chatwoot is, such as `https://chat.example.com`.
    pub url: String,
    /// The number in the address of Chatwoot, after `/accounts/`.
    pub account_id: i64,
    /// The access token of an administrator, from the profile settings of Chatwoot. Never shown again.
    pub token: Option<String>,
    /// The inbox to use. Left out, one is made.
    pub inbox_id: Option<i64>,
    /// The name of an inbox that is made.
    pub inbox_name: Option<String>,
    /// Where Chatwoot reaches this gateway, such as `https://whatsapp.example.com`.
    pub gateway: Option<String>,
    /// Point the inbox here, also when it sends its messages to another address now.
    pub take_over: bool,
    /// Proves that a request comes from Chatwoot. Taken from the inbox when you leave it out. Never shown again.
    pub secret: Option<String>,
    pub paused: bool,
    pub skip_groups: bool,
    /// Chats that stay out of Chatwoot.
    pub skip_chats: Vec<crate::ops::types::Address>,
    /// Start a new conversation when the last one is resolved. Otherwise that one opens again.
    pub new_conversation: bool,
    /// New conversations wait as pending, for a bot to look at them first.
    pub pending: bool,
    /// Write the name of the agent above each answer.
    pub sign: bool,
    /// Leave a message on WhatsApp when an agent deletes it in Chatwoot.
    pub keep_deleted: bool,
    /// Also show what your programs send over the API. Each person they write to gets a conversation.
    pub api_messages: bool,
    /// Show what is written on the phone as a private note, and not as an answer.
    pub phone_as_note: bool,
    /// Leave a chat unread on WhatsApp when an agent answers it.
    pub keep_unread: bool,
    /// Send links without a preview.
    pub no_previews: bool,
    /// When the number is no longer linked, tell the agent who answers a link that links it again. Whoever reads that
    /// conversation in Chatwoot can use it, once. The browser of an agent has to reach `gateway` for it.
    pub link_page: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Connection {
    pub device: String,
    /// Without the token and the secret.
    #[serde(flatten)]
    pub wish: Wish,
    pub has_token: bool,
    pub has_secret: bool,
    /// It comes from the environment of the gateway, and is changed there.
    pub from_environment: bool,
    /// Where the inbox sends the answers of the agents.
    pub webhook_url: Option<String>,
    pub created_at: Option<i64>,
    pub updated_at: Option<i64>,
    /// How the newest message to Chatwoot went.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<Last>,
}

#[derive(Debug, Clone)]
struct Kept {
    wish: Wish,
    created_at: i64,
    updated_at: i64,
}

/// Every connection, kept in memory because each event asks for them.
#[derive(Default)]
pub struct Bridges {
    /// From the environment, for the device that it names.
    server: Option<(Option<String>, Wish)>,
    all: RwLock<HashMap<String, Kept>>,
    http: OnceLock<reqwest::Client>,
    due: tokio::sync::Notify,
    /// One message at a time per device, so that nobody becomes two contacts and no message arrives twice.
    turns: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    history: Mutex<HashMap<String, Progress>>,
    /// Conversations whose agents know that WhatsApp is away.
    told_away: Mutex<HashSet<(String, i64)>>,
    /// The code of the link page of a device that stands in conversations, and which ones. They hear when the number is back.
    shared: tokio::sync::Mutex<HashMap<String, (String, Vec<i64>)>>,
}

/// A device from the environment, and the connection it has.
pub type FromEnvironment = Option<(Option<String>, Wish)>;

fn told(event: &str) -> bool {
    matches!(
        event,
        "message"
            | "message.sent"
            | "message.edited"
            | "message.revoked"
            | "message.reaction"
            | "message.poll_vote"
            | "message.pinned"
            | "message.ack"
            | "message.failed"
            | "message.refused"
            | "call.offer"
            | "call.terminate"
            | "contact.picture"
            | "group.info"
    )
}

impl Bridges {
    pub fn open(c: &Db, server: FromEnvironment) -> rusqlite::Result<Self> {
        let all = c
            .prepare("SELECT device_id, config, created_at, updated_at FROM chatwoot")?
            .query_map([], |r| {
                let wish = serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or_default();
                Ok((r.get(0)?, Kept { wish, created_at: r.get(2)?, updated_at: r.get(3)? }))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Self { server, all: RwLock::new(all), ..Self::default() })
    }

    pub fn wish(&self, device: &str) -> Option<Wish> {
        if let Some(kept) = self.all.read().get(device) {
            return Some(kept.wish.clone());
        }
        let (named, wish) = self.server.as_ref()?;
        named.as_deref().is_none_or(|d| d == device).then(|| wish.clone())
    }

    /// Where an event goes, if it goes to Chatwoot at all.
    pub fn wants(&self, device: &str, event: &str, payload: &Value) -> Option<String> {
        if !told(event) {
            return None;
        }
        let wish = self.wish(device).filter(|w| !w.paused && w.inbox_id.is_some())?;
        if event == "message.sent" && (!wish.api_messages || payload["source"] == "chatwoot") {
            return None;
        }
        let chat = match event {
            "contact.picture" => &payload["id"],
            "call.offer" | "call.terminate" => &payload["from"],
            _ => &payload["chat_id"],
        };
        wish.takes(chat.as_str().unwrap_or_default()).then_some(wish.url)
    }

    /// Where the chat of an event is in Chatwoot, for the programs that hear of it too.
    pub fn place(&self, c: &Db, device: &str, payload: &Value) -> rusqlite::Result<Option<Value>> {
        let (Some(wish), Some(chat)) = (self.wish(device), payload["chat_id"].as_str()) else { return Ok(None) };
        let sql = "SELECT conversation FROM chatwoot_chats WHERE device_id = ?1 AND chat = ?2";
        let found: Option<i64> = c.prepare_cached(sql)?.query_row([device, chat], |r| r.get(0)).optional()?;
        Ok(found.map(|conversation| {
            serde_json::json!({ "account_id": wish.account_id, "inbox_id": wish.inbox_id, "conversation_id": conversation })
        }))
    }

    pub fn forget(&self, device: &str) {
        self.all.write().remove(device);
    }

    fn http(&self) -> &reqwest::Client {
        self.http.get_or_init(client::http)
    }

    fn turn(&self, device: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.turns.lock().entry(device.into()).or_default().clone()
    }

    /// The device whose inbox this is.
    fn device_of(&self, account: i64, inbox: i64) -> Option<String> {
        let fits = |w: &Wish| w.account_id == account && w.inbox_id == Some(inbox);
        let all = self.all.read();
        let own = all.iter().find(|(_, kept)| fits(&kept.wish)).map(|(device, _)| device.clone());
        own.or_else(|| self.server.as_ref().filter(|(_, w)| fits(w)).map(|(d, _)| d.clone().unwrap_or_default()))
    }
}

impl Wish {
    fn takes(&self, chat: &str) -> bool {
        let group = chat.ends_with("@g.us");
        let nobody = chat.ends_with("@newsletter") || chat.ends_with("@broadcast") || chat == "0@s.whatsapp.net";
        !nobody && !(self.skip_groups && group) && !self.skip_chats.iter().any(|c| c.0 == chat)
    }

    fn webhook_url(&self, device: &str) -> Option<String> {
        let gateway = self.gateway.as_deref()?.trim_end_matches('/');
        Some(format!("{gateway}/chatwoot/webhook/{device}"))
    }

    /// The address people copy from their browser has more behind the name of the server.
    fn tidy(&mut self) -> Result<(), ApiError> {
        let wrong = |text: &str| ApiError::new(400, "VALIDATION_ERROR", text);
        let web = |text: &str| -> Option<String> {
            let url = reqwest::Url::parse(text.trim()).ok()?;
            let fine = matches!(url.scheme(), "http" | "https") && url.has_host() && url.username().is_empty();
            let path = url.path().split("/app").next().unwrap_or_default().trim_end_matches('/').to_owned();
            fine.then(|| format!("{}{path}", url.origin().ascii_serialization()))
        };
        self.url = web(&self.url).ok_or_else(|| {
            let text = "url: write where your Chatwoot is, such as https://chat.example.com.";
            ApiError::new(400, "INVALID_CHATWOOT_URL", text)
        })?;
        if let Some(gateway) = self.gateway.take().filter(|g| !g.trim().is_empty()) {
            let text = "gateway: write where Chatwoot reaches this gateway, such as https://whatsapp.example.com.";
            self.gateway = Some(web(&gateway).ok_or_else(|| wrong(text))?);
        }
        self.token = self.token.take().map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
        self.secret = self.secret.take().filter(|t| !t.is_empty());
        let plain = |t: &String| t.bytes().all(|b| b.is_ascii_graphic());
        if !self.token.as_ref().is_some_and(plain) {
            return Err(wrong("token: give the access token of an administrator of this Chatwoot account."));
        }
        if self.account_id < 1 {
            return Err(wrong("account_id: give the number after /accounts/ in the address of Chatwoot."));
        }
        Ok(())
    }

    fn shown(mut self) -> Self {
        (self.token, self.secret, self.take_over) = (None, None, false);
        self
    }
}

fn missing() -> ApiError {
    ApiError::new(404, "CHATWOOT_NOT_CONNECTED", "This device is not connected to Chatwoot.")
}

impl Core {
    fn bridges(&self) -> &Bridges {
        &self.webhooks.chatwoot
    }

    /// With its token, for changing only some of its fields.
    pub fn chatwoot_wish(&self, device: &str) -> Option<Wish> {
        self.bridges().wish(device)
    }

    pub async fn chatwoot(&self, device: &str) -> Result<Connection, ApiError> {
        let kept = self.bridges().all.read().get(device).cloned();
        let wish = self.bridges().wish(device).ok_or_else(missing)?;
        let row = device.to_owned();
        let last = self.store.read(move |c| crate::webhook::last_of(c, RECEIVER, Some(&row))).await?;
        Ok(Connection {
            device: device.into(),
            has_token: wish.token.is_some(),
            has_secret: wish.secret.is_some(),
            from_environment: kept.is_none(),
            webhook_url: wish.webhook_url(device),
            created_at: kept.as_ref().map(|k| k.created_at),
            updated_at: kept.as_ref().map(|k| k.updated_at),
            wish: wish.shown(),
            last,
        })
    }

    pub async fn chatwoot_connections(&self, by: &crate::ops::Caller) -> Result<Vec<Connection>, ApiError> {
        let mut found = Vec::new();
        for device in self.devices().await? {
            if by.may_use(&device.id).is_ok() && self.bridges().wish(&device.id).is_some() {
                found.push(self.chatwoot(&device.id).await?);
            }
        }
        Ok(found)
    }

    /// Checks the account, finds or makes the inbox, points it here and keeps all that. `as_told` leaves an inbox alone
    /// that sends its messages to another address.
    pub async fn connect_chatwoot(&self, device: &str, mut wish: Wish, as_told: bool) -> Result<Connection, ApiError> {
        self.line(device)?;
        wish.tidy()?;
        let known = self.bridges().all.read().get(device).cloned();
        let moved = known.as_ref().is_some_and(|k| {
            let inbox = wish.inbox_id.is_some() && k.wish.inbox_id != wish.inbox_id;
            k.wish.url != wish.url || k.wish.account_id != wish.account_id || inbox
        });
        if moved && self.linked_with_chatwoot(device).await? {
            let text = "Conversations of this number are linked with the inbox it has now. Disconnect it first.";
            return Err(ApiError::new(409, "CONFIG_HAS_LINKED_CONVERSATIONS", text));
        }
        if moved && wish.inbox_id == known.as_ref().and_then(|k| k.wish.inbox_id) {
            wish.inbox_id = None;
        }
        self.prepare_inbox(device, &mut wish, as_told).await?;
        let taken = self.bridges().device_of(wish.account_id, wish.inbox_id.unwrap_or_default());
        let same_place = taken.as_deref().and_then(|d| self.bridges().wish(d)).is_some_and(|w| w.url == wish.url);
        if same_place && taken.as_deref().is_some_and(|d| d != device && !d.is_empty()) {
            let text = format!("The inbox already belongs to the device \"{}\".", taken.unwrap_or_default());
            return Err(ApiError::new(409, "CHATWOOT_INBOX_IN_USE", text));
        }
        wish.take_over = false;
        self.keep_chatwoot(device, wish, known.map_or_else(now, |k| k.created_at)).await?;
        self.chatwoot(device).await
    }

    /// Stores a connection as it is, without a word to Chatwoot.
    pub async fn keep_chatwoot(&self, device: &str, wish: Wish, created_at: i64) -> Result<(), ApiError> {
        let at = now();
        let (row, text) = (device.to_owned(), serde_json::to_string(&wish).map_err(anyhow::Error::from)?);
        self.store
            .write(move |c| {
                c.execute(
                    "INSERT INTO chatwoot (device_id, config, created_at, updated_at) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT DO UPDATE SET config = ?2, updated_at = ?4",
                    params![row, text, created_at, at],
                )
            })
            .await?;
        self.bridges().all.write().insert(device.into(), Kept { wish, created_at, updated_at: at });
        Ok(())
    }

    async fn prepare_inbox(&self, device: &str, wish: &mut Wish, as_told: bool) -> Result<(), ApiError> {
        let place = wish.webhook_url(device);
        let asked = wish.clone();
        let chatwoot = Chatwoot { http: self.bridges().http(), wish: &asked };
        let inboxes = chatwoot.inboxes().await?;
        let bare = |inbox: &Value| {
            let url = inbox["webhook_url"].as_str().unwrap_or_default();
            url.split('?').next().unwrap_or_default().to_owned()
        };
        let api = |inbox: &&Value| inbox["channel_type"] == "Channel::Api";
        let found = match wish.inbox_id {
            Some(id) => {
                let found = inboxes.iter().find(|i| i["id"] == id);
                let text = format!("Chatwoot has no inbox {id} in this account, or this token may not see it.");
                Some(found.ok_or_else(|| ApiError::new(400, "CHATWOOT_NOT_FOUND", text))?)
            }
            None => inboxes.iter().filter(api).find(|i| place.as_deref().is_some_and(|p| p == bare(i))),
        };
        if found.is_some_and(|i| !api(&i)) {
            let text = "Only an inbox of the kind API can be connected. Leave inbox_id out to have one made.";
            return Err(ApiError::new(400, "CHATWOOT_INBOX_KIND", text));
        }
        let inbox = match (found.cloned(), &place) {
            (Some(inbox), place) => {
                let (url, legacy) = (bare(&inbox), "/chatwoot/webhook");
                // The address without a device works too: the inbox says which one it is.
                let ours =
                    place.as_deref().is_some_and(|p| url == p || p.strip_suffix(device) == Some(&format!("{url}/")));
                match place {
                    Some(_) if ours => inbox,
                    Some(place) if url.is_empty() || wish.take_over => {
                        let id = inbox["id"].as_i64().unwrap_or_default();
                        chatwoot.point_inbox(id, place).await?;
                        inbox
                    }
                    Some(_) if as_told => inbox,
                    Some(_) => {
                        let host = reqwest::Url::parse(&url).ok().and_then(|u| u.host_str().map(str::to_owned));
                        let text = format!(
                            "This inbox sends its messages to {}. Send take_over to point it here instead.",
                            host.unwrap_or(url)
                        );
                        return Err(ApiError::new(409, "CHATWOOT_INBOX_IN_USE", text));
                    }
                    None if url.contains(legacy) => inbox,
                    None => return Err(no_gateway()),
                }
            }
            (None, None) => return Err(no_gateway()),
            (None, Some(place)) => {
                let number = self.device(device).await.ok().and_then(|d| d.jid).map(|j| crate::people::number(&j));
                let name = wish.inbox_name.clone().filter(|n| !n.trim().is_empty());
                let name = name.unwrap_or_else(|| format!("WhatsApp {}", number.unwrap_or_else(|| device.into())));
                chatwoot.make_inbox(&name, place).await?
            }
        };
        let id = inbox["id"].as_i64();
        wish.inbox_id = Some(id.ok_or_else(|| {
            ApiError::new(502, "CHATWOOT_UNAVAILABLE", "Chatwoot made an inbox and did not say which.")
        })?);
        // An older Chatwoot does not sign what it sends, so the address itself carries a secret.
        let given = inbox["secret"].as_str().or(inbox["channel"]["secret"].as_str()).filter(|s| !s.is_empty());
        wish.secret = given.map(str::to_owned).or(wish.secret.take());
        if wish.secret.is_none() {
            let place = place.ok_or_else(no_gateway)?;
            let secret = uuid::Uuid::new_v4().simple().to_string();
            chatwoot.point_inbox(id.unwrap_or_default(), &format!("{place}?secret={secret}")).await?;
            wish.secret = Some(secret);
        }
        Ok(())
    }

    async fn linked_with_chatwoot(&self, device: &str) -> Result<bool, ApiError> {
        let row = device.to_owned();
        let sql = "SELECT 1 FROM chatwoot_chats WHERE device_id = ?1 LIMIT 1";
        let found = self.store.read(move |c| c.query_row(sql, [row], |_| Ok(())).optional()).await?;
        Ok(found.is_some())
    }

    /// The conversations stay in Chatwoot. Here nothing of them is kept.
    pub async fn disconnect_chatwoot(&self, device: &str) -> Result<(), ApiError> {
        if !self.bridges().all.read().contains_key(device) {
            let text =
                "This connection comes from the environment of the gateway. Take the CHATWOOT settings out there.";
            let there = self.bridges().wish(device).is_some();
            return Err(if there { ApiError::new(409, "CHATWOOT_FROM_ENVIRONMENT", text) } else { missing() });
        }
        let row = device.to_owned();
        self.store
            .write(move |c| {
                for table in ["chatwoot", "chatwoot_chats", "chatwoot_messages", "chatwoot_jobs"] {
                    c.execute(&format!("DELETE FROM {table} WHERE device_id = ?1"), [&row])?;
                }
                c.execute(
                    "UPDATE deliveries SET next_at = NULL, error = ?3
                     WHERE webhook_id = ?1 AND device_id = ?2 AND next_at IS NOT NULL",
                    params![RECEIVER, row, "The connection with Chatwoot was removed."],
                )
            })
            .await?;
        self.bridges().forget(device);
        Ok(())
    }
}

fn no_gateway() -> ApiError {
    let text = "gateway: write where Chatwoot reaches this gateway, such as https://whatsapp.example.com. The answers of your agents arrive there.";
    ApiError::new(400, "GATEWAY_ADDRESS_NEEDED", text)
}
