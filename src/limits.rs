//! Keys that may send only so much, only to some people, only in some hours, or only what a person approved first.
//! For a script or an AI agent that you do not want to trust with the whole number.

use rusqlite::{Connection, OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::core::{ApiError, Core, address, now};
use crate::ops::types::Address;
use crate::outbox::{MESSAGE, Message, message};
use crate::rules::Hours;
use crate::schedule::zone;
use crate::webhook;

/// New tables instead of new columns, so that a database of an earlier version needs no change.
pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS key_limits (
    key_id TEXT PRIMARY KEY REFERENCES keys(id) ON DELETE CASCADE,
    limits TEXT NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS key_sends (
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    message_id TEXT NOT NULL,
    key_id TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (device_id, message_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS key_sends_at ON key_sends (key_id, at);
";

pub const WAITS: &str = "WAITS_FOR_APPROVAL";
const DAY: i64 = 86_400;
/// The end of the year 9999: the queue does not reach a message that waits for a person.
const NEVER: i64 = 253_402_300_799;
/// Waiting messages shown at once, the oldest first.
const SHOWN: i64 = 200;

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    /// The only people and groups this key may write to. Everyone when left out.
    pub only_to: Vec<Address>,
    /// At most this many messages in 24 hours.
    pub messages_per_day: Option<u32>,
    /// The only hours in which it may send.
    pub hours: Option<Hours>,
    /// Each message waits until a person approves it.
    pub approval: bool,
}

/// The limits of the key that is calling.
#[derive(Debug)]
pub struct Bound {
    pub key: String,
    pub name: String,
    pub limits: Limits,
}

/// A message that waits for a person.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Waiting {
    /// The name of the key that wants to send it. Empty when the key is gone.
    pub key: String,
    pub message: Message,
}

impl Limits {
    pub fn check(&mut self) -> Result<(), ApiError> {
        for one in &mut self.only_to {
            one.0 = address(&one.0)?;
        }
        if self.messages_per_day == Some(0) {
            return Err(ApiError::new(400, "VALIDATION_ERROR", "messages_per_day: at least 1."));
        }
        if let Some(hours) = &self.hours {
            hours.open(zone(Some(&hours.timezone))?, now())?;
        }
        Ok(())
    }
}

impl Bound {
    /// What can be said before anything is stored.
    pub fn allows(&self, chat: &str, at: i64) -> Result<(), ApiError> {
        let Limits { only_to, hours, .. } = &self.limits;
        if !only_to.is_empty() && !only_to.iter().any(|one| one.0 == chat) {
            return Err(ApiError::new(403, "CHAT_NOT_ALLOWED", "This API key may not write to this chat."));
        }
        if let Some(h) = hours
            && !h.open(zone(Some(&h.timezone))?, at)?
        {
            let when = if h.outside { "outside" } else { "between" };
            let text = format!("This API key may only send {when} {} and {}, {} time.", h.from, h.until, h.timezone);
            return Err(ApiError::new(403, "OUTSIDE_HOURS", text));
        }
        Ok(())
    }

    /// Counts these messages for the key, in the transaction that stores them. False when the day is full.
    pub fn count(&self, c: &Connection, device: &str, ids: &[String]) -> rusqlite::Result<bool> {
        let at = now();
        if let Some(most) = self.limits.messages_per_day {
            let sql = "SELECT count(*) FROM key_sends WHERE key_id = ?1 AND at > ?2";
            let sent: i64 = c.prepare_cached(sql)?.query_row(params![self.key, at - DAY], |r| r.get(0))?;
            if sent + ids.len() as i64 > i64::from(most) {
                return Ok(false);
            }
        }
        for id in ids {
            c.prepare_cached("INSERT INTO key_sends (device_id, message_id, key_id, at) VALUES (?1, ?2, ?3, ?4)")?
                .execute(params![device, id, self.key, at])?;
        }
        Ok(true)
    }

    pub fn full(&self) -> ApiError {
        let most = self.limits.messages_per_day.unwrap_or_default();
        let text = format!("This API key may send {most} messages in 24 hours, and this would be more.");
        ApiError::new(429, "KEY_LIMIT_REACHED", text)
    }

    /// When the queue may take a message: at the time that was asked for, or after a person approved it.
    pub fn not_before(&self, send_at: Option<i64>) -> i64 {
        if self.limits.approval { NEVER } else { send_at.unwrap_or(0) }
    }
}

/// The messages of an album wait and go together.
const TOGETHER: &str = "device_id = ?1 AND from_me = 1 AND state = 0 AND error_code = 'WAITS_FOR_APPROVAL'
    AND (id = ?2 OR extras ->> '$.album[0]' = ?2)";

impl Core {
    /// What waits for a person on these devices, the oldest first.
    pub async fn waiting(&self, devices: Vec<String>) -> Result<Vec<Waiting>, ApiError> {
        let sql = format!(
            "SELECT {MESSAGE}, (SELECT k.name FROM key_sends s JOIN keys k ON k.id = s.key_id
                WHERE s.device_id = messages.device_id AND s.message_id = messages.id)
             FROM messages WHERE from_me = 1 AND state IN (0, 1) AND not_before = {NEVER} AND error_code = '{WAITS}'
                AND device_id IN (SELECT value FROM json_each(?1)) AND extras ->> '$.album[0]' IS NULL
             ORDER BY seq LIMIT {SHOWN}"
        );
        let devices = json!(devices).to_string();
        let found = self.store.read(move |c| {
            let row = |r: &rusqlite::Row| {
                Ok(Waiting { message: message(r)?, key: r.get::<_, Option<String>>(20)?.unwrap_or_default() })
            };
            c.prepare(&sql)?.query_map([devices], row)?.collect::<rusqlite::Result<Vec<_>>>()
        });
        Ok(found.await?)
    }

    /// Puts a message that waited for a person into the queue.
    pub async fn approve(&self, device: &str, id: &str) -> Result<Message, ApiError> {
        let current = self.message(device, id).await?;
        let sql = format!(
            "UPDATE messages SET not_before = coalesce(send_at, 0), error_code = NULL, error = NULL, updated_at = ?3
             WHERE {TOGETHER}"
        );
        let (row, wanted) = (device.to_owned(), id.to_owned());
        if self.store.write(move |c| c.execute(&sql, params![row, wanted, now()])).await? == 0 {
            return Err(settled(&current));
        }
        if let Ok(line) = self.line(device) {
            line.wake.notify_one();
        }
        self.message(device, id).await
    }

    /// Ends a message that waited for a person. The key that asked learns it like every other failure.
    pub async fn refuse(&self, device: &str, id: &str, reason: Option<String>) -> Result<Message, ApiError> {
        let current = self.message(device, id).await?;
        let sql = format!("SELECT id FROM messages WHERE {TOGETHER} ORDER BY seq");
        let (row, wanted) = (device.to_owned(), id.to_owned());
        let all = self.store.read(move |c| {
            c.prepare(&sql)?.query_map([row, wanted], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()
        });
        let all = all.await?;
        if all.is_empty() {
            return Err(settled(&current));
        }
        let reason = reason.filter(|r| !r.trim().is_empty());
        let reason = reason.map_or("A person refused this message.".into(), |r| format!("A person refused it: {r}"));
        for one in all {
            self.fail(device, &one, "REFUSED", &reason).await?;
        }
        self.message(device, id).await
    }
}

fn settled(m: &Message) -> ApiError {
    ApiError::new(409, "NOT_WAITING", format!("This message is {} and does not wait for a person.", m.state))
}

/// Tells the webhooks that a person is needed.
pub fn ask(c: &Connection, hooks: &webhook::Webhooks, by: &Bound, m: &Message) -> rusqlite::Result<()> {
    let told = json!({ "id": m.id, "chat": m.chat, "kind": m.kind, "text": m.text, "key": by.name });
    webhook::enqueue(c, hooks, &m.device_id, "message.needs_approval", &told)
}

/// Rows of messages that are over. Nothing asks for them after a day.
pub fn forget(c: &Connection) -> rusqlite::Result<usize> {
    let sql = "DELETE FROM key_sends WHERE at < ?1 AND NOT EXISTS (SELECT 1 FROM messages m
        WHERE m.device_id = key_sends.device_id AND m.id = key_sends.message_id AND m.from_me = 1 AND m.state = 0)";
    c.execute(sql, [now() - DAY])
}

/// The limits stored for a key.
pub fn of(c: &Connection, key: &str) -> rusqlite::Result<Option<Limits>> {
    let sql = "SELECT limits FROM key_limits WHERE key_id = ?1";
    let text: Option<String> = c.prepare_cached(sql)?.query_row([key], |r| r.get(0)).optional()?;
    // Limits that cannot be read must not turn into no limits.
    let none = || Limits { messages_per_day: Some(0), ..Limits::default() };
    Ok(text.map(|t| serde_json::from_str(&t).unwrap_or_else(|_| none())))
}
