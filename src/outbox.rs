//! Messages on disk and the queue that brings them to WhatsApp.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout_at};

use crate::content::{Content, Extras};
use crate::core::{ApiError, Core, Line, STATUS, Settings, now, recipient};
use crate::engine::{Link, Outgoing, Quote, SendFailure};
use crate::guard;
use crate::health::Counts;
use crate::inbox::{self, Reaction};
use crate::limits::{self, Bound, WAITS};
use crate::ops::types::{Address, Media, Origin};
use crate::ops::whatsapp::ChannelRaw;
use crate::{convert, people, preview, rules, webhook};

pub const FAILED: i64 = -1;
pub const QUEUED: i64 = 0;
pub const SENDING: i64 = 1;
pub const ACCEPTED: i64 = 2;
pub const DELIVERED: i64 = 3;
pub const READ: i64 = 4;

const BATCH: i64 = 64;
const MAX_ATTEMPTS: i64 = 6;
/// Chats that are served at the same moment. One slow upload then holds up its own chat only.
const CHATS_AT_ONCE: usize = 16;
/// Chats that show "typing" for a while need nothing else, so more of them fit.
const CHATS_TYPING: usize = 200;
const MOST_TYPING: u32 = 60;
/// An answer goes out at any hour: to someone who wrote within this time.
const TALKING: i64 = 86_400;
/// Why a message waits for the morning.
const CLOSED: &str = "OUTSIDE_SEND_HOURS";
const YEAR: i64 = 366 * 86_400;

pub fn state_name(state: i64) -> &'static str {
    match state {
        FAILED => "failed",
        QUEUED => "queued",
        SENDING => "sending",
        ACCEPTED => "accepted",
        DELIVERED => "delivered",
        _ => "read",
    }
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Message {
    pub id: String,
    pub device_id: String,
    pub chat: String,
    /// WhatsApp's hidden id of the person in this chat, when it is known. Only on one message at a time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_lid: Option<String>,
    pub sender: Option<String>,
    pub from_me: bool,
    /// The type of `content`, such as `text`, `image` or `poll`.
    pub kind: String,
    /// The text, the caption or the question.
    pub text: Option<String>,
    /// Everything in the message, in the shape the send operations take.
    pub content: Option<Content>,
    pub reply_to: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<Address>,
    /// For a received message: the ad, the album or the message it came from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
    /// `queued`, `sending`, `accepted`, `delivered`, `read` or `failed`.
    pub state: &'static str,
    pub error_code: Option<String>,
    pub error: Option<String>,
    /// Your own data from the request that sent it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub send_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<i64>,
    /// Set when it was deleted for everyone. Its content is gone then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<i64>,
    /// The messages of an album.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<String>,
    /// Who reacted to it, and with what.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<Reaction>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(skip)]
    pub seq: i64,
}

pub const MESSAGE: &str = "id, device_id, chat, sender, from_me, kind, body, state, error_code, error, created_at, \
    updated_at, seq, content, reply_to, metadata, send_at, edited_at, deleted_at, extras";

fn from_json<T: serde::de::DeserializeOwned>(text: Option<String>) -> Option<T> {
    text.and_then(|t| serde_json::from_str(&t).ok())
}

pub fn message(r: &Row) -> rusqlite::Result<Message> {
    let extras = from_json::<Extras>(r.get(19)?).unwrap_or_default();
    Ok(Message {
        id: r.get(0)?,
        device_id: r.get(1)?,
        chat: r.get(2)?,
        chat_lid: None,
        sender: r.get(3)?,
        from_me: r.get(4)?,
        kind: r.get(5)?,
        text: r.get(6)?,
        state: state_name(r.get(7)?),
        error_code: r.get(8)?,
        error: r.get(9)?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
        seq: r.get(12)?,
        content: from_json(r.get(13)?),
        reply_to: r.get(14)?,
        metadata: from_json(r.get(15)?),
        send_at: r.get(16)?,
        edited_at: r.get(17)?,
        deleted_at: r.get(18)?,
        mentions: extras.mentions,
        origin: extras.origin,
        parts: Vec::new(),
        reactions: Vec::new(),
    })
}

#[derive(Debug)]
pub struct NewMessage {
    pub device: String,
    pub chat: String,
    pub content: Content,
    pub extras: Extras,
    pub reply_to: Option<String>,
    pub idempotency_key: Option<String>,
    pub send_at: Option<i64>,
    pub metadata: Option<Value>,
}

pub fn new_message_id() -> String {
    let random = uuid::Uuid::new_v4().simple().to_string().to_uppercase();
    format!("3EB0{}", &random[..18])
}

fn json_text(value: &impl Serialize) -> Result<String, ApiError> {
    serde_json::to_string(value).map_err(|e| anyhow::Error::from(e).into())
}

/// A row that is ready to be written.
struct Fresh {
    id: String,
    kind: String,
    text: Option<String>,
    content: String,
    extras: String,
}

impl Fresh {
    fn of(id: String, content: &Content, extras: &Extras) -> Result<Self, ApiError> {
        let text = content.text().map(str::to_owned);
        Ok(Self { id, kind: content.kind().into(), text, content: json_text(content)?, extras: json_text(extras)? })
    }
}

fn reused() -> ApiError {
    let text = "This idempotency key was already used for a different message.";
    ApiError::new(409, "IDEMPOTENCY_KEY_REUSED", text)
}

/// The kinds of messages that carry a file.
pub(crate) const WITH_FILES: [&str; 8] =
    ["image", "video", "gif", "video_note", "voice", "audio", "document", "sticker"];

/// How far a message got.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Failed,
    Queued,
    Sending,
    Accepted,
    Delivered,
    Read,
}

impl State {
    const fn code(self) -> i64 {
        match self {
            Self::Failed => FAILED,
            Self::Queued => QUEUED,
            Self::Sending => SENDING,
            Self::Accepted => ACCEPTED,
            Self::Delivered => DELIVERED,
            Self::Read => READ,
        }
    }
}

/// Which messages to list.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Which {
    #[schemars(with = "Option<Address>")]
    #[serde(deserialize_with = "address_text")]
    pub chat: Option<String>,
    /// Continue from `next_before` of the page you have.
    pub before: Option<i64>,
    /// 1 to 200, 50 when left out.
    pub limit: Option<i64>,
    /// Skip this many. `before` is faster on long lists.
    pub offset: i64,
    /// Only messages this number sent, or only messages it received.
    pub from_me: Option<bool>,
    /// Only messages this number sent that got exactly this far.
    pub state: Option<State>,
    /// Only pictures, videos, sounds, documents and stickers.
    pub with_files: bool,
    /// Unix seconds.
    pub since: Option<i64>,
    /// Unix seconds.
    pub until: Option<i64>,
    /// Words in the text.
    pub query: Option<String>,
    /// Also count all messages that fit.
    pub count: bool,
}

fn add_reactions(c: &Connection, device: rusqlite::types::Value, rows: &mut [Message]) -> rusqlite::Result<()> {
    let ids = json!(rows.iter().map(|m| &m.id).collect::<Vec<_>>()).to_string();
    let sql = "SELECT message, sender, emoji, at FROM reactions
        WHERE device_id = ?1 AND message IN (SELECT value FROM json_each(?2)) ORDER BY at, sender";
    let mut found = c.prepare_cached(sql)?;
    let mut each = found.query(params![device, ids])?;
    while let Some(r) = each.next()? {
        let id: String = r.get(0)?;
        if let Some(m) = rows.iter_mut().find(|m| m.id == id) {
            m.reactions.push(Reaction { sender: r.get(1)?, emoji: r.get(2)?, at: r.get(3)? });
        }
    }
    Ok(())
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Found {
    pub messages: Vec<Message>,
    pub next_before: Option<i64>,
    /// Only when you asked to count.
    pub total: Option<i64>,
    /// The names that are known of the chats and senders in this answer.
    pub names: BTreeMap<String, String>,
}

/// The name to show for each chat and sender of `rows`, for those that have one.
pub(crate) fn names(
    c: &Connection,
    device: rusqlite::types::Value,
    rows: &[Message],
) -> rusqlite::Result<BTreeMap<String, String>> {
    let of = |m: &Message| [Some(m.chat.clone()), m.sender.clone()];
    let ids: BTreeSet<String> = rows.iter().flat_map(of).flatten().collect();
    // The outer SELECT is needed: beside `chats`, "name IS NOT NULL" would ask for the column chats.name.
    let sql = "SELECT id, shown FROM (SELECT j.value AS id, coalesce(p.saved_name, c.name, p.own_name) AS shown
        FROM json_each(?2) j LEFT JOIN people p ON p.device_id = ?1 AND p.id = j.value
        LEFT JOIN chats c ON c.device_id = ?1 AND c.chat = j.value) WHERE shown IS NOT NULL";
    c.prepare_cached(sql)?.query_map(params![device, json!(ids).to_string()], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
}

fn address_text<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(Option::<Address>::deserialize(d)?.map(|a| a.0))
}

impl Core {
    /// Puts a message on disk and returns. The device's worker takes it from there.
    pub async fn send(&self, new: NewMessage) -> Result<Message, ApiError> {
        self.send_by(None, new).await
    }

    /// The same for a caller, within the limits of its key.
    pub async fn send_by(&self, by: Option<Arc<Bound>>, mut new: NewMessage) -> Result<Message, ApiError> {
        let line = self.line(&new.device)?;
        let asked_for = recipient(&new.chat)?;
        let named = self.person_behind(&new.device, &asked_for).await?;
        let chat = self.true_number(&new.device, named.clone()).await;
        new.content.check()?;
        let group = chat.ends_with("@g.us");
        if new.extras.mention_all && !group {
            return Err(ApiError::new(400, "VALIDATION_ERROR", "mention_all: only a group has everyone to mention."));
        }
        if new.extras.typing_seconds.is_some_and(|s| s > MOST_TYPING) {
            let text = format!("typing_seconds: at most {MOST_TYPING}.");
            return Err(ApiError::new(400, "VALIDATION_ERROR", text));
        }
        if chat == STATUS && !new.content.fits_status() {
            let text = "A status update is a text, a link, an image, a video or a voice note.";
            return Err(ApiError::new(422, "NOT_FOR_STATUS", text));
        }
        if new.send_at.is_some_and(|at| at > now() + YEAR) {
            return Err(ApiError::new(400, "VALIDATION_ERROR", "send_at: at most one year from now, in unix seconds."));
        }
        // The request as it came. Files get their stored form later, which can differ for the same request.
        let asked = json_text(&(&chat, &new.content, &new.extras, &new.reply_to, new.send_at))?;
        let asked: Vec<u8> = Sha256::digest(asked.as_bytes()).to_vec();
        if let Some(key) = new.idempotency_key.as_deref()
            && let Some(earlier) = self.sent_before(&new.device, key, &asked)?
        {
            return Ok(earlier);
        }
        if let Some(by) = &by {
            by.allows(&[&asked_for, &named], new.send_at.unwrap_or_else(now))?;
        }
        if chat == STATUS && new.extras.audience.is_empty() {
            new.extras.audience = self.audience(&new.device).await?;
            if new.extras.audience.is_empty() {
                let text = "Nobody would see this status: the address book is empty. Name people in \"audience\".";
                return Err(ApiError::new(422, "NO_AUDIENCE", text));
            }
        }
        convert::prepare(&self.media, &mut new.content).await?;
        preview::fill(&self.media, &mut new.content).await?;
        if matches!(new.content, Content::Poll { .. } | Content::Quiz { .. } | Content::Event { .. }) {
            let random = [uuid::Uuid::new_v4(), uuid::Uuid::new_v4()];
            new.extras.secret = Some(random.map(|r| r.simple().to_string()).concat());
        }
        let first = new_message_id();
        let mut rows = vec![Fresh::of(first.clone(), &new.content, &new.extras)?];
        if let Content::Album { items } = &new.content {
            for (index, item) in items.iter().enumerate() {
                let (file, caption) = (item.file.clone(), item.caption.clone());
                let one = if file.mime.as_deref().is_some_and(|m| m.starts_with("video/")) {
                    Content::Video { file, caption, view_once: false, compress: false }
                } else {
                    Content::Image { file, caption, view_once: false, compress: false }
                };
                let extras = Extras { album: Some((first.clone(), index as u32)), ..new.extras.clone() };
                rows.push(Fresh::of(new_message_id(), &one, &extras)?);
            }
        }
        let parts: Vec<String> = rows[1..].iter().map(|r| r.id.clone()).collect();
        let metadata = new.metadata.as_ref().map(json_text).transpose()?;
        let (device, key, asked_) = (new.device.clone(), new.idempotency_key.clone(), asked.clone());
        let (bound, hooks) = (by.clone(), self.webhooks.clone());
        let saved = self
            .store
            .write(move |c| {
                if let Some(key) = &new.idempotency_key {
                    let sql = format!("SELECT {MESSAGE} FROM messages WHERE device_id = ?1 AND idempotency_key = ?2");
                    let earlier = c.prepare_cached(&sql)?.query_row([&new.device, key], message).optional()?;
                    if let Some(earlier) = earlier {
                        return Ok(Some(earlier));
                    }
                }
                let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
                if let Some(by) = &bound
                    && !by.count(c, &new.device, &ids)?
                {
                    return Ok(None);
                }
                let not_before = bound.as_ref().map_or(new.send_at.unwrap_or(0), |by| by.not_before(new.send_at));
                let asks = bound.as_ref().filter(|by| by.limits.approval);
                let why = asks.map(|_| "A person has to approve this message first.");
                let sql = format!(
                    "INSERT INTO messages (id, device_id, chat, from_me, kind, body, content, extras, reply_to, state,
                        idempotency_key, request_hash, metadata, send_at, not_before, created_at, updated_at,
                        error_code, error)
                     VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6, ?7, ?8, 0, ?9, ?10, ?11, ?12, ?14, ?13, ?13, ?15, ?16)
                     RETURNING {MESSAGE}"
                );
                let mut saved = None;
                for row in rows {
                    let is_first = saved.is_none();
                    let one = c.prepare_cached(&sql)?.query_row(
                        params![
                            row.id,
                            new.device,
                            chat,
                            row.kind,
                            row.text,
                            row.content,
                            row.extras,
                            new.reply_to,
                            new.idempotency_key.as_ref().filter(|_| is_first),
                            is_first.then_some(&asked_),
                            metadata,
                            new.send_at,
                            now(),
                            not_before,
                            why.map(|_| WAITS),
                            why
                        ],
                        message,
                    )?;
                    saved.get_or_insert(one);
                }
                let saved = saved.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
                if let Some(by) = asks {
                    limits::ask(c, &hooks, by, &saved)?;
                }
                Ok(Some(saved))
            })
            .await?;
        let Some(mut saved) = saved else {
            return Err(by.map_or_else(reused, |by| by.full()));
        };
        if saved.id == first {
            saved.parts = parts;
        } else if let Some(key) = key {
            // Another request with this key was faster.
            return self.sent_before(&device, &key, &asked)?.ok_or_else(reused);
        }
        line.wake.notify_one();
        saved.chat_lid = self.lid_of(&device, &saved.chat)?;
        Ok(saved)
    }

    fn sent_before(&self, device: &str, key: &str, asked: &[u8]) -> Result<Option<Message>, ApiError> {
        let sql = format!("SELECT {MESSAGE}, request_hash FROM messages WHERE device_id = ?1 AND idempotency_key = ?2");
        let found = self.store.read_now(|c| {
            let read = |r: &Row| Ok((message(r)?, r.get::<_, Option<Vec<u8>>>(20)?));
            c.prepare_cached(&sql)?.query_row([device, key], read).optional()
        })?;
        match found {
            Some((_, hash)) if hash.as_deref() != Some(asked) => Err(reused()),
            other => Ok(other.map(|(message, _)| message)),
        }
    }

    pub async fn message(&self, device: &str, id: &str) -> Result<Message, ApiError> {
        let sql = format!("SELECT {MESSAGE} FROM messages WHERE device_id = ?1 AND id = ?2");
        let found = self.store.read_now(|c| c.prepare_cached(&sql)?.query_row([device, id], message).optional())?;
        let mut found =
            found.ok_or_else(|| ApiError::new(404, "MESSAGE_NOT_FOUND", format!("There is no message \"{id}\".")))?;
        found.chat_lid = self.lid_of(device, &found.chat)?;
        Ok(found)
    }

    /// WhatsApp's own form of a message, when it is kept.
    pub fn raw_message(&self, device: &str, id: &str) -> Result<Option<Vec<u8>>, ApiError> {
        let sql = "SELECT raw FROM messages WHERE device_id = ?1 AND id = ?2";
        let raw = self.store.read_now(|c| c.prepare_cached(sql)?.query_row([device, id], |r| r.get(0)).optional())?;
        Ok(raw.flatten())
    }

    /// Newest first. `before` is the cursor returned with the previous page.
    pub async fn messages(&self, device: &str, which: Which) -> Result<Found, ApiError> {
        let limit = which.limit.unwrap_or(50).clamp(1, 200);
        // Only the conditions that were asked for, so that each question can use the index that fits it.
        let mut values: Vec<rusqlite::types::Value> = vec![device.to_owned().into()];
        let mut fits = String::from("device_id = ?1");
        if let Some(state) = which.state {
            // SQLite takes the small index of waiting or of failed messages only when it reads the same words here.
            let waits = if matches!(state, State::Queued | State::Sending) { " AND state IN (0, 1)" } else { "" };
            fits.push_str(&format!(" AND from_me = 1{waits} AND state = {}", state.code()));
        }
        let mut and = |condition: &str, value: rusqlite::types::Value| {
            values.push(value);
            fits.push_str(" AND ");
            fits.push_str(&condition.replace('?', &format!("?{}", values.len())));
        };
        if let Some(chat) = which.chat {
            and("chat = ?", self.known_as(device, chat)?.into());
        }
        if let Some(mine) = which.from_me {
            and("from_me = ?", i64::from(mine).into());
        }
        if let Some(since) = which.since {
            and("created_at >= ?", since.into());
        }
        if let Some(until) = which.until {
            and("created_at <= ?", until.into());
        }
        if which.with_files {
            and("kind IN (SELECT value FROM json_each(?))", json!(WITH_FILES).to_string().into());
        }
        if let Some(query) = which.query.filter(|q| !q.trim().is_empty()) {
            let find = people::words(&query);
            and("seq IN (SELECT rowid FROM words WHERE words MATCH ?)", find.into());
            and("deleted_at IS NULL AND ?", 1.into());
        }
        let count = which.count.then(|| (format!("SELECT count(*) FROM messages WHERE {fits}"), values.clone()));
        let mut and = |condition: &str, value: i64| {
            values.push(value.into());
            fits.push_str(&condition.replace('?', &format!("?{}", values.len())));
        };
        if let Some(before) = which.before {
            and(" AND seq < ?", before);
        }
        and(" ORDER BY seq DESC LIMIT ?", limit);
        and(" OFFSET ?", which.offset.max(0));
        let sql = format!("SELECT {MESSAGE} FROM messages WHERE {fits}");
        let read = move |c: &Connection| {
            let mut found = c.prepare_cached(&sql)?;
            let device = values[0].clone();
            let mut rows =
                found.query_map(params_from_iter(values), message)?.collect::<rusqlite::Result<Vec<Message>>>()?;
            add_reactions(c, device.clone(), &mut rows)?;
            let names = names(c, device, &rows)?;
            let total = match count {
                Some((sql, values)) => Some(c.prepare_cached(&sql)?.query_row(params_from_iter(values), |r| r.get(0))?),
                None => None,
            };
            Ok((rows, total, names))
        };
        let (mut rows, total, names) = self.store.read(read).await?;
        rows.iter_mut().filter_map(|m| m.content.as_mut()).for_each(Content::lighten);
        let next_before = (rows.len() as i64 == limit).then(|| rows.last().map(|m| m.seq)).flatten();
        Ok(Found { messages: rows, next_before, total, names })
    }

    /// Takes back a message that is still waiting.
    pub async fn cancel(&self, device: &str, id: &str) -> Result<Message, ApiError> {
        let current = self.message(device, id).await?;
        let (row, wanted) = (device.to_owned(), id.to_owned());
        let done = self
            .store
            .write(move |c| {
                c.execute(
                    "UPDATE messages SET state = -1, error_code = 'CANCELLED', error = 'Cancelled before it was sent.',
                        updated_at = ?3
                     WHERE device_id = ?1 AND from_me = 1 AND state = 0 AND (id = ?2 OR extras ->> '$.album[0]' = ?2)",
                    params![row, wanted, now()],
                )
            })
            .await?;
        if done == 0 {
            let text = format!("This message is {} and can no longer be cancelled.", current.state);
            return Err(ApiError::new(409, "ALREADY_SENT", text));
        }
        self.tell("message.state", device, vec![id.into()], json!({ "state": "failed", "error_code": "CANCELLED" }));
        self.message(device, id).await
    }

    /// The file of a message, fetched from WhatsApp the first time someone asks for it.
    pub async fn message_file(&self, device: &str, id: &str) -> Result<Media, ApiError> {
        let mut found = self.message(device, id).await?;
        let none = || ApiError::new(404, "NO_FILE", "This message has no file.");
        let mut media = found.content.as_ref().and_then(Content::file).cloned().ok_or_else(none)?;
        if let Some(id) = &media.id
            && let Some(path) = self.media.here(id).await?
        {
            media.file = Some(path);
            return Ok(media);
        }
        let raw = self.raw_message(device, id)?.ok_or_else(none)?;
        let stored = self.fetch(device, &raw).await?;
        media.file = self.media.path(&stored);
        media.id = Some(stored.clone());
        if let Some(content) = &mut found.content {
            if let Some(file) = content.files().into_iter().next() {
                file.id = Some(stored);
            }
            let (row, id, content) = (device.to_owned(), id.to_owned(), json_text(content)?);
            let sql = "UPDATE messages SET content = ?3 WHERE device_id = ?1 AND id = ?2";
            self.store.write(move |c| c.execute(sql, [row, id, content])).await?;
        }
        Ok(media)
    }

    /// Brings the file of a message from WhatsApp into the media store.
    async fn fetch(&self, device: &str, raw: &[u8]) -> Result<String, ApiError> {
        let link = self.online_link(device).await?;
        let part = self.media.part();
        match link.download(raw, part.clone()).await {
            Ok(()) => self.media.adopt(part).await,
            Err(e) => {
                let _ = tokio::fs::remove_file(&part).await;
                Err(e)
            }
        }
    }

    /// The file of a message in a channel, which need not be stored here.
    pub async fn channel_file(&self, device: &str, channel: Address, server_id: u64) -> Result<Media, ApiError> {
        let found = self.act(device, ChannelRaw { channel, server_id }).await?;
        let id = self.fetch(device, &found.raw).await?;
        Ok(Media { file: self.media.path(&id), id: Some(id), name: found.name, mime: found.mime, ..Media::default() })
    }

    /// Waits until WhatsApp accepted or refused the message, or until `wait` is over.
    pub async fn settle(&self, device: &str, id: &str, wait: Duration) -> Result<Message, ApiError> {
        let mut notices = self.subscribe();
        let deadline = Instant::now() + wait;
        loop {
            let current = self.message(device, id).await?;
            if !matches!(current.state, "queued" | "sending") {
                return Ok(current);
            }
            loop {
                match timeout_at(deadline, notices.recv()).await {
                    Err(_) | Ok(Err(broadcast::error::RecvError::Closed)) => return Ok(current),
                    Ok(Ok(n)) if n.device_id != device || !n.ids.iter().any(|i| i == id) => {}
                    Ok(_) => break,
                }
            }
        }
    }

    /// Moves messages forward and stores the matching webhook in the same transaction.
    pub(crate) async fn advance(
        &self,
        device: &str,
        ids: Vec<String>,
        to: i64,
        hook: Option<(&'static str, Value)>,
    ) -> Result<()> {
        let (row, wanted, hooks) = (device.to_owned(), ids.clone(), self.webhooks.clone());
        let changed = self
            .store
            .write(move |c| {
                let mut changed = 0;
                for id in &wanted {
                    changed += c
                        .prepare_cached(
                            "UPDATE messages SET state = ?3, updated_at = ?4, error = NULL, error_code = NULL
                             WHERE device_id = ?1 AND id = ?2 AND from_me = 1 AND state < ?3",
                        )?
                        .execute(params![row, id, to, now()])?;
                    if to == ACCEPTED {
                        c.prepare_cached(
                            "INSERT INTO chats (device_id, chat, first_out_at, last_out_at, last_at)
                             SELECT device_id, chat, ?3, ?3, ?3 FROM messages WHERE device_id = ?1 AND id = ?2 AND from_me = 1
                             ON CONFLICT DO UPDATE SET last_out_at = ?3, last_at = ?3, first_out_at = coalesce(first_out_at, ?3)",
                        )?
                        .execute(params![row, id, now()])?;
                    }
                }
                if to == ACCEPTED && changed > 0 {
                    for id in &wanted {
                        let sql = format!("SELECT {MESSAGE} FROM messages WHERE device_id = ?1 AND id = ?2 AND from_me = 1");
                        let sent = c.prepare_cached(&sql)?.query_row([&row, id], message).optional()?;
                        if let Some(m) = sent {
                            let agent = m.metadata.as_ref().is_some_and(|own| !own["chatwoot"].is_null());
                            let payload = json!({
                                "id": id, "chat_id": m.chat, "is_from_me": true, "timestamp": webhook::rfc3339(now()),
                                "type": m.kind, "body": m.text, "content": m.content.as_ref().map(inbox::light),
                                "replied_to_id": m.reply_to, "metadata": m.metadata,
                                "source": if agent { "chatwoot" } else { "api" },
                            });
                            webhook::enqueue(c, &hooks, &row, "message.sent", &payload)?;
                        }
                    }
                }
                if changed > 0 && let Some((event, payload)) = hook {
                    webhook::enqueue(c, &hooks, &row, event, &payload)?;
                }
                Ok(changed)
            })
            .await?;
        if changed > 0 {
            if to == ACCEPTED
                && let Ok(line) = self.line(device)
            {
                Counts::add(&line.counts.sent, changed);
            }
            self.tell("message.state", device, ids, json!({ "state": state_name(to) }));
            self.hooks_due.notify_one();
        }
        Ok(())
    }

    pub(crate) async fn fail(&self, device: &str, id: &str, code: &str, reason: &str) -> Result<()> {
        let (row, wanted, hooks) = (device.to_owned(), id.to_owned(), self.webhooks.clone());
        let (code_, reason_) = (code.to_owned(), reason.to_owned());
        let changed = self
            .store
            .write(move |c| {
                let changed = c.execute(
                    "UPDATE messages SET state = -1, error_code = ?3, error = ?4, updated_at = ?5
                     WHERE device_id = ?1 AND id = ?2 AND from_me = 1 AND state IN (0, 1)",
                    params![row, wanted, code_, reason_, now()],
                )?;
                if changed > 0 {
                    let payload = json!({ "id": wanted, "error_code": code_, "error": reason_ });
                    webhook::enqueue(c, &hooks, &row, "message.failed", &payload)?;
                }
                Ok(changed)
            })
            .await?;
        if changed > 0 {
            if let Ok(line) = self.line(device) {
                Counts::add(&line.counts.failed, changed);
            }
            let data = json!({ "state": "failed", "error_code": code, "error": reason });
            self.tell("message.state", device, vec![id.into()], data);
            self.hooks_due.notify_one();
        }
        Ok(())
    }
}

/// Lets go what waits for the sending hours, in one chat or in all.
pub(crate) fn open_hours(c: &Connection, device: &str, chat: Option<&str>) -> rusqlite::Result<usize> {
    c.prepare_cached(
        "UPDATE messages SET not_before = coalesce(send_at, 0), error_code = NULL, error = NULL
         WHERE device_id = ?1 AND from_me = 1 AND state IN (0, 1) AND not_before > 0 AND error_code = ?3
            AND (?2 IS NULL OR chat = ?2)",
    )?
    .execute(params![device, chat, CLOSED])
}

/// A short answer into the queue, inside a transaction that is already open.
pub(crate) fn quick_text(c: &Connection, device: &str, chat: &str, text: &str) -> rusqlite::Result<()> {
    let content = json!({ "type": "text", "text": text }).to_string();
    c.prepare_cached(
        "INSERT INTO messages (device_id, id, chat, from_me, kind, body, content, extras, state, created_at, updated_at)
         VALUES (?1, ?2, ?3, 1, 'text', ?4, ?5, '{\"any_hour\":true}', 0, ?6, ?6)",
    )?
    .execute(params![device, new_message_id(), chat, text, content, now()])?;
    Ok(())
}

struct Due {
    out: Outgoing,
    attempts: i64,
    seq: i64,
    claimed_at: i64,
}

enum Plan {
    Send(Box<Due>),
    Refuse(String),
    GiveUp(String),
}

type Claimed = (Vec<(String, Vec<Plan>)>, Option<i64>);

/// Claims the next messages of a device, leaving out chats that are still busy with earlier ones. They are marked on
/// disk before anything is sent.
fn claim(c: &Connection, device: &str, settings: &Settings, busy: &str) -> rusqlite::Result<Claimed> {
    let at = now();
    let (blocked, linked_at): (bool, Option<i64>) = c
        .prepare_cached("SELECT coalesce(restricted_until, 0) > ?2, linked_at FROM devices WHERE id = ?1")?
        .query_row(params![device, at], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let own = rules::settings(c, device)?;
    let opens = own.opens(at);
    let per_minute = Some(own.new_chats_per_minute.unwrap_or(settings.new_chats_per_minute)).filter(|n| *n > 0);
    let per_day = rules::daily_limit(own.new_chats_per_day.or(settings.new_chats_per_day), linked_at, at);
    let (mut new_chats, mut today): (i64, i64) = c
        .prepare_cached(
            "SELECT count(*) FILTER (WHERE first_out_at > ?2), count(*) FROM chats
             WHERE device_id = ?1 AND first_out_at > ?3 AND coalesce(last_in_at, 0) = 0",
        )?
        .query_row(params![device, at - 60, at - 86_400], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let rows: Vec<(Due, bool, i64)> = c
        .prepare_cached(
            "SELECT m.id, m.chat, m.content, m.extras, m.reply_to, m.attempts, m.seq, m.raw,
                coalesce(q.sender, q.chat), q.raw, q.body,
                m.chat NOT LIKE '%@g.us' AND m.chat NOT LIKE '%@broadcast' AND k.chat IS NULL,
                nullif(k.disappearing, 0), coalesce(k.last_in_at, 0)
             FROM messages m LEFT JOIN chats k ON k.device_id = m.device_id AND k.chat = m.chat
             LEFT JOIN messages q ON m.reply_to IS NOT NULL
                AND q.seq = (SELECT seq FROM messages WHERE device_id = m.device_id AND id = m.reply_to LIMIT 1)
             WHERE m.device_id = ?1 AND m.from_me = 1 AND m.state IN (0, 1) AND m.not_before <= ?2
                AND (m.state = 0 OR m.updated_at <= ?3) AND m.chat NOT IN (SELECT value FROM json_each(?5))
             ORDER BY m.seq LIMIT ?4",
        )?
        .query_map(params![device, at, at - settings.answer_within, BATCH, busy], |r| {
            let broken = || Content::Other { kind: "broken".into(), text: None };
            let (reply_to, author): (Option<String>, Option<String>) = (r.get(4)?, r.get(8)?);
            let (raw, text) = (r.get(9)?, r.get(10)?);
            let mut extras: Extras = from_json(r.get(3)?).unwrap_or_default();
            // As on a phone: what goes out disappears with the rest of the chat, unless the request says otherwise.
            extras.disappearing_seconds = extras.disappearing_seconds.or(r.get(12)?);
            let out = Outgoing {
                id: r.get(0)?,
                chat: r.get(1)?,
                content: from_json(r.get(2)?).unwrap_or_else(broken),
                extras,
                reply: reply_to.zip(author).map(|(id, author)| Quote { id, author, raw, text }),
                raw: r.get(7)?,
            };
            Ok((Due { out, attempts: r.get(5)?, seq: r.get(6)?, claimed_at: at }, r.get(11)?, r.get(13)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut order: Vec<(String, Vec<Plan>)> = Vec::new();
    let mut place: HashMap<String, usize> = HashMap::new();
    for (due, is_new, heard_at) in rows {
        let chat = due.out.chat.clone();
        let wait = |until: i64, code: &str, why: &str| {
            c.prepare_cached("UPDATE messages SET not_before = ?2, error_code = ?3, error = ?4 WHERE seq = ?1")?
                .execute(params![due.seq, until, code, why])
        };
        let plan = if due.attempts >= MAX_ATTEMPTS {
            Plan::GiveUp(due.out.id)
        } else if let Some(opens) = opens
            && due.attempts == 0
            && !due.out.extras.any_hour
            && heard_at <= at - TALKING
            && chat != STATUS
        {
            let why = format!(
                "It waits for the sending hours of this number, which begin at {}. An answer or a message with any_hour goes out at once.",
                webhook::rfc3339(opens)
            );
            wait(opens, CLOSED, &why)?;
            continue;
        } else if is_new && blocked {
            Plan::Refuse(due.out.id)
        } else if is_new
            && due.attempts == 0
            && (per_minute.is_some_and(|most| new_chats >= most) || per_day.is_some_and(|most| today >= most))
        {
            // The caller sees why it waits.
            let (pause, code, why) = if per_day.is_some_and(|most| today >= most) {
                let why = "This number has started as many new chats today as its age allows. The message goes out later. \
                    The device setting new_chats_per_day changes this.";
                (600, "NEW_CHATS_TODAY", why)
            } else {
                (15, "NEW_CHATS_PACED", "New chats go out slowly, to keep WhatsApp from restricting this number.")
            };
            wait(at + pause, code, why)?;
            continue;
        } else {
            let counts = i64::from(is_new && due.attempts == 0);
            (new_chats, today) = (new_chats + counts, today + counts);
            c.prepare_cached(
                "UPDATE messages SET state = 1, attempts = attempts + 1, updated_at = ?2, error = NULL, error_code = NULL
                 WHERE seq = ?1",
            )?
                .execute([due.seq, at])?;
            Plan::Send(Box::new(due))
        };
        let index = *place.entry(chat.clone()).or_insert_with(|| {
            order.push((chat, Vec::new()));
            order.len() - 1
        });
        order[index].1.push(plan);
    }
    let next: Option<i64> = c
        .prepare_cached(
            "SELECT min(CASE state WHEN 0 THEN not_before ELSE updated_at + ?2 END) FROM messages
             WHERE device_id = ?1 AND from_me = 1 AND state IN (0, 1) AND chat NOT IN (SELECT value FROM json_each(?3))",
        )?
        .query_row(params![device, settings.answer_within, busy], |r| r.get(0))?;
    Ok((order, next))
}

pub(crate) async fn run_queue((core, device, line): (Weak<Core>, String, Weak<Line>)) {
    let mut busy: HashSet<String> = HashSet::new();
    let mut working: JoinSet<String> = JoinSet::new();
    loop {
        let (Some(core), Some(line)) = (core.upgrade(), line.upgrade()) else { return };
        let mut pause = Duration::from_secs(30);
        let link = line.link.lock().await.clone();
        let typing = line.typers.load(Ordering::Relaxed);
        let free = working.len() < CHATS_TYPING && working.len().saturating_sub(typing) < CHATS_AT_ONCE;
        if let Some(link) = link.filter(|_| line.online.load(Ordering::Relaxed) && free) {
            let (row, settings) = (device.clone(), core.settings.clone());
            let taken = serde_json::to_string(&busy).unwrap_or_else(|_| "[]".into());
            match core.store.write(move |c| claim(c, &row, &settings, &taken)).await {
                Ok((chats, next)) => {
                    if let Some(at) = next {
                        pause = Duration::from_secs((at - now()).clamp(0, 30) as u64).max(Duration::from_millis(20));
                    }
                    for (chat, plans) in chats {
                        busy.insert(chat.clone());
                        let (core, device, link) = (core.clone(), device.clone(), link.clone());
                        working.spawn(async move {
                            if let Err(e) = core.serve(&device, link.as_ref(), plans).await {
                                tracing::error!(device, error = %format!("{e:#}"), "sending stopped for a moment");
                                tokio::time::sleep(Duration::from_secs(2)).await;
                            }
                            chat
                        });
                    }
                }
                Err(e) => {
                    tracing::error!(device, error = %format!("{e:#}"), "the send queue stopped for a moment");
                    pause = Duration::from_secs(2);
                }
            }
        }
        drop(core);
        tokio::select! {
            () = line.wake.notified() => {}
            () = tokio::time::sleep(pause) => {}
            Some(done) = working.join_next() => match done {
                Ok(chat) => { busy.remove(&chat); }
                // Its chat is unknown now. Sending an id twice is harmless, a chat that never moves again is not.
                Err(_) => busy.clear(),
            }
        }
    }
}

impl Core {
    /// The messages of one chat, one after the other.
    async fn serve(&self, device: &str, link: &dyn Link, plans: Vec<Plan>) -> Result<()> {
        let Ok(line) = self.line(device) else { return Ok(()) };
        for plan in plans {
            let mut due = match plan {
                Plan::GiveUp(id) => {
                    let reason = "WhatsApp never confirmed this message. It may have arrived.";
                    self.fail(device, &id, "NO_ANSWER", reason).await?;
                    continue;
                }
                Plan::Refuse(id) => {
                    let reason = "This number may not start new chats right now, so Wigwag did not try. Existing chats still work.";
                    self.fail(device, &id, "WA_REACHOUT_TIMELOCK", reason).await?;
                    continue;
                }
                Plan::Send(due) => due,
            };
            self.tell("message.state", device, vec![due.out.id.clone()], json!({ "state": state_name(SENDING) }));
            line.typing.lock().remove(&due.out.chat).inspect(tokio::task::AbortHandle::abort);
            if let Some(seconds) = due.out.extras.typing_seconds.filter(|_| due.attempts == 0) {
                line.type_first(link, &due.out, seconds.min(MOST_TYPING)).await;
            }
            let handed = guard::task(self.hand_over(link, &mut due))
                .await
                .unwrap_or_else(|broken| Ok(Err(SendFailure::Permanent { code: "FAULT", reason: broken.to_string() })));
            match handed? {
                Ok(()) => {}
                Err(SendFailure::Permanent { code, reason }) => self.fail(device, &due.out.id, code, &reason).await?,
                Err(SendFailure::Retry(reason)) => {
                    tracing::warn!(device, reason, "a message will be tried again");
                    let at = now() + (2 << due.attempts.min(5));
                    let sql = "UPDATE messages SET state = 0, not_before = ?2, error_code = 'TRIED_AGAIN', error = ?3
                        WHERE seq = ?1 AND state = 1";
                    self.store.write(move |c| c.execute(sql, params![due.seq, at, reason])).await?;
                }
            }
        }
        Ok(())
    }

    async fn hand_over(&self, link: &dyn Link, due: &mut Due) -> Result<Result<(), SendFailure>> {
        // A long upload before this one used up the time to wait for the answer, so that time starts again.
        if now() - due.claimed_at > 3 {
            let (seq, at) = (due.seq, now());
            let sql = "UPDATE messages SET updated_at = ?2 WHERE seq = ?1 AND state = 1";
            self.store.write(move |c| c.execute(sql, [seq, at])).await?;
        }
        if due.out.raw.is_none() && !due.out.content.files().is_empty() {
            for file in due.out.content.files() {
                let Some(id) = file.id.as_deref() else { continue };
                file.file = match self.media.here(id).await {
                    Ok(path) => path,
                    Err(e) => return Ok(Err(SendFailure::Retry(e.message))),
                };
            }
            let raw = match link.prepare(&due.out).await {
                Ok(raw) => raw,
                Err(e) => return Ok(Err(e)),
            };
            // Kept before it is sent, so a second try does not upload the file again.
            let (kept, seq) = (raw.clone(), due.seq);
            let sql = "UPDATE messages SET raw = ?2, updated_at = ?3 WHERE seq = ?1";
            self.store.write(move |c| c.execute(sql, params![seq, kept, now()])).await?;
            due.out.raw = Some(raw);
        }
        Ok(link.send(&due.out).await)
    }
}
