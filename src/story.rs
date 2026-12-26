//! What happened to one message, step by step, and events sent again that a receiver lost.

use rusqlite::params;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

use crate::core::{ApiError, Core, now};
use crate::outbox::{ACCEPTED, DELIVERED, FAILED, Message, QUEUED, SENDING, state_name};
use crate::webhook::{self, Delivery};

/// The database writes the steps itself, so no way of changing a message can forget one.
pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS steps (
    message INTEGER NOT NULL REFERENCES messages(seq) ON DELETE CASCADE,
    state INTEGER NOT NULL,
    why TEXT,
    at_ms INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS steps_message ON steps (message);
CREATE TRIGGER IF NOT EXISTS message_step AFTER UPDATE OF state, error ON messages
WHEN NEW.from_me = 1 AND (NEW.state <> OLD.state OR (NEW.error IS NOT NULL AND NEW.error IS NOT OLD.error))
BEGIN
    INSERT INTO steps VALUES (NEW.seq, NEW.state, NEW.error, CAST(unixepoch('subsec') * 1000 AS INTEGER));
END;
CREATE TRIGGER IF NOT EXISTS message_first_step AFTER INSERT ON messages WHEN NEW.from_me = 1 AND NEW.state = 0
BEGIN
    INSERT INTO steps VALUES (NEW.seq, 0, NEW.error, CAST(unixepoch('subsec') * 1000 AS INTEGER));
END;
";

/// Rows looked through for the deliveries of one message. A receiver that is far behind has its own list.
const LOOK_BACK: i64 = 20_000;
/// Events put into the queue of a webhook in one transaction.
const AT_ONCE: i64 = 500;

#[derive(Debug, Serialize, JsonSchema)]
pub struct Step {
    /// `queued`, `sending`, `accepted`, `delivered`, `read` or `failed`.
    pub state: &'static str,
    /// Why it waits or failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    pub at: i64,
    /// Milliseconds since the message came in.
    pub after_ms: i64,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Story {
    pub message: Message,
    pub steps: Vec<Step>,
    /// What your webhooks were told about it, newest first.
    pub webhooks: Vec<Delivery>,
    /// What you can do now, in words.
    pub next: String,
}

impl Core {
    pub async fn story(&self, device: &str, id: &str) -> Result<Story, ApiError> {
        let message = self.message(device, id).await?;
        let (seq, since, row, wanted) = (message.seq, message.created_at, device.to_owned(), id.to_owned());
        let (taken, webhooks) = self
            .store
            .read(move |c| {
                let taken: Vec<(i64, Option<String>, i64)> = c
                    .prepare_cached("SELECT state, why, at_ms FROM steps WHERE message = ?1 ORDER BY rowid")?
                    .query_map([seq], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect::<rusqlite::Result<_>>()?;
                Ok((taken, webhook::about(c, &row, &wanted, since, LOOK_BACK)?))
            })
            .await?;
        let mut steps = Vec::new();
        let first = taken.first().filter(|(state, _, at)| *state == QUEUED && at / 1000 - message.created_at <= 1);
        // A message of an earlier version, or from another gateway, has its first moment only in seconds.
        let start = first.map_or(message.created_at * 1000, |(_, _, at)| *at);
        if message.from_me && first.is_none() {
            steps.push(Step { state: state_name(QUEUED), why: None, at: message.created_at, after_ms: 0 });
        }
        steps.extend(taken.into_iter().map(|(state, why, at)| Step {
            state: state_name(state),
            why,
            at: at / 1000,
            after_ms: (at - start).max(0),
        }));
        let next = self.advice(device, &message);
        Ok(Story { message, steps, webhooks, next })
    }

    fn advice(&self, device: &str, m: &Message) -> String {
        if !m.from_me {
            return "Nothing. This message came from the other side.".into();
        }
        let is = |state: i64| m.state == state_name(state);
        let online = self.line(device).is_ok_and(|l| l.online.load(std::sync::atomic::Ordering::Relaxed));
        let text = if is(FAILED) {
            match m.error_code.as_deref() {
                Some("CANCELLED") => "Nothing. Somebody cancelled it.",
                Some("REFUSED") => "Nothing. A person decided that it is not sent.",
                Some("NOT_ON_WHATSAPP") => "Check the number and its country code. Nobody uses WhatsApp with this one.",
                Some("WA_REACHOUT_TIMELOCK") => {
                    "Use another number for new people, or wait until the restriction ends. Chats that exist still work."
                }
                Some("NO_ANSWER" | "RESTORED") => {
                    "Look on the phone of this number whether it arrived before you send it again."
                }
                Some("MEDIA_NOT_FOUND") => "Upload the file again and send a new message.",
                _ => "Correct what the error says and send a new message.",
            }
        } else if is(QUEUED) && m.error_code.as_deref() == Some(crate::limits::WAITS) {
            "A person has to look at it: messages.approve sends it, messages.refuse ends it."
        } else if (is(QUEUED) || is(SENDING)) && !online {
            "Connect this number again. The message goes out by itself after that."
        } else if is(QUEUED) && m.send_at.is_some_and(|at| at > now()) {
            "Nothing. It goes out at the time you chose."
        } else if is(QUEUED) {
            "Nothing. It goes out by itself."
        } else if is(SENDING) {
            "Nothing. Without an answer from WhatsApp it is sent again under the same id."
        } else if is(ACCEPTED) && now() - m.updated_at < 3600 {
            "Nothing. WhatsApp has it, and their phone has not picked it up yet."
        } else if is(ACCEPTED) {
            "Try another way to reach them. Their phone has been off or without internet, or they blocked this number."
        } else if is(DELIVERED) {
            "Nothing. It is on their phone. People who turned read receipts off never show as read."
        } else {
            "Nothing. They opened it."
        };
        text.into()
    }

    /// Everything that happened between two moments once more to one webhook, also what it already accepted.
    pub async fn replay(
        &self,
        webhook: &str,
        since: i64,
        until: Option<i64>,
        only: Vec<String>,
    ) -> Result<usize, ApiError> {
        let until = until.unwrap_or_else(now).min(now());
        let before = "SELECT seq FROM events WHERE at < ?1 ORDER BY seq DESC LIMIT 1";
        let mut after: i64 = self
            .store
            .read(move |c| {
                rusqlite::OptionalExtension::optional(c.query_row(before, [since], |r| r.get(0)))
                    .map(|s| s.unwrap_or(0))
            })
            .await?;
        let mut count = 0;
        loop {
            let (hooks, id, only) = (self.webhooks.clone(), webhook.to_owned(), only.clone());
            let (last, added) = self
                .store
                .write(move |c| {
                    let found: Vec<(i64, String, String, String, i64)> = c
                        .prepare_cached(
                            "SELECT seq, device_id, event, data, at FROM events WHERE seq > ?1 AND at <= ?2 ORDER BY seq LIMIT ?3",
                        )?
                        .query_map(params![after, until, AT_ONCE], |r| {
                            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                        })?
                        .collect::<rusqlite::Result<_>>()?;
                    let mut added = 0;
                    for (_, device, event, data, at) in &found {
                        if only.is_empty() || only.contains(event) {
                            let payload: Value = serde_json::from_str(data).unwrap_or_default();
                            added += webhook::address(c, &hooks, device, event, &payload, *at, Some(&id))?;
                        }
                    }
                    Ok((found.last().map(|f| f.0), added))
                })
                .await?;
            count += added;
            let Some(last) = last else { break };
            after = last;
        }
        self.hooks_due.notify_one();
        Ok(count)
    }
}
