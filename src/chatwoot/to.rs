//! From WhatsApp to Chatwoot.

use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use super::client::{Chatwoot, File, LARGEST_FILE, Trouble};
use super::{SOURCE, Wish, words};
use crate::content::Content;
use crate::core::{ApiError, Core};
use crate::ops::types::Media;

/// How often a file is asked for before the message goes without it.
const FILE_TRIES: i64 = 3;

/// A message as it is told in Chatwoot.
pub(super) struct Told {
    pub id: String,
    pub chat: String,
    pub from_me: bool,
    /// Who wrote it, for a group.
    pub writer: Option<String>,
    pub content: Content,
    pub reply_to: Option<String>,
    /// When it is not new.
    pub at: Option<i64>,
    pub with_file: bool,
}

type Answer = Result<(), Trouble>;

impl From<ApiError> for Trouble {
    fn from(e: ApiError) -> Self {
        Self { status: None, text: e.message }
    }
}

impl From<anyhow::Error> for Trouble {
    fn from(e: anyhow::Error) -> Self {
        ApiError::from(e).into()
    }
}

/// The words that stand in for a file which cannot come along.
fn absent(content: &Content, media: &Media, why: &str) -> String {
    let name = media.name.as_deref().unwrap_or(content.kind());
    format!("({name}: {why})")
}

impl Core {
    /// Hands one event of the webhook queue to Chatwoot. Gives back the status and what went wrong.
    pub(crate) async fn tell_chatwoot(&self, wish: &Wish, body: &str, attempts: i64) -> (Option<u16>, Option<String>) {
        let body: Value = serde_json::from_str(body).unwrap_or_default();
        let device = body["device_id"].as_str().unwrap_or_default();
        let turn = self.bridges().turn(device);
        let _turn = turn.lock().await;
        let chatwoot = Chatwoot { http: self.bridges().http(), wish };
        match self.pass_on(&chatwoot, device, &body, attempts).await {
            Ok(()) => (Some(200), None),
            Err(e) => (e.status, Some(e.text)),
        }
    }

    async fn pass_on(&self, there: &Chatwoot<'_>, device: &str, body: &Value, attempts: i64) -> Answer {
        let payload = &body["payload"];
        let text = |name: &str| payload[name].as_str().unwrap_or_default();
        let chat = text("chat_id");
        let who = || {
            let name = payload["sender_display_name"].as_str().or(payload["from_name"].as_str());
            if payload["is_from_me"] == true { "You".to_owned() } else { name.unwrap_or("Somebody").to_owned() }
        };
        match body["event"].as_str().unwrap_or_default() {
            "message" => {
                let content = serde_json::from_value(payload["content"].clone()).map_err(|e| anyhow::anyhow!(e))?;
                let told = Told {
                    id: text("id").into(),
                    chat: chat.into(),
                    from_me: payload["is_from_me"] == true,
                    writer: chat.ends_with("@g.us").then(who),
                    content,
                    reply_to: payload["replied_to_id"].as_str().map(str::to_owned),
                    at: None,
                    with_file: true,
                };
                self.carry(there, device, &told, attempts).await.map(drop)
            }
            // Sent by a program over the API. Agents see it, so that they know what the person was told.
            "message.sent" => {
                let Ok(m) = self.message(device, text("id")).await else { return Ok(()) };
                let Some(content) = m.content else { return Ok(()) };
                let (id, chat, reply_to) = (m.id, m.chat, m.reply_to);
                let told = Told { id, chat, from_me: true, writer: None, content, reply_to, at: None, with_file: true };
                self.carry(there, device, &told, attempts).await.map(drop)
            }
            "message.edited" => {
                let words = format!("**Edited:** {}", words::to_markdown(text("body")));
                self.remark(there, device, chat, text("original_message_id"), words, payload, false).await
            }
            "message.revoked" => {
                let (row, mark) = (device.to_owned(), super::from::removed(text("revoked_message_id")));
                let sql = "SELECT 1 FROM chatwoot_messages WHERE device_id = ?1 AND id = ?2";
                let by_agent = self.store.read(move |c| c.query_row(sql, [row, mark], |_| Ok(())).optional()).await?;
                if by_agent.is_some() {
                    return Ok(());
                }
                let words = "This message was deleted on WhatsApp.".to_owned();
                self.remark(there, device, chat, text("revoked_message_id"), words, payload, true).await
            }
            "message.reaction" if text("reaction").is_empty() => Ok(()),
            "message.reaction" => {
                let words = format!("{} reacted with {}", words::plain(&who()), text("reaction"));
                self.remark(there, device, chat, text("reacted_message_id"), words, payload, false).await
            }
            "message.poll_vote" => {
                let words = words::to_markdown(text("body"));
                self.remark(there, device, chat, text("poll_message_id"), words, payload, false).await
            }
            "message.ack" => {
                let status = if text("receipt_type") == "read" { "read" } else { "delivered" };
                for id in payload["ids"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    if let Some((message, conversation)) = self.there(device, id).await? {
                        self.show_progress(there, conversation, message, status, None).await?;
                    }
                }
                Ok(())
            }
            "message.failed" => match self.there(device, text("id")).await? {
                Some((message, conversation)) => {
                    self.show_progress(there, conversation, message, "failed", payload["error"].as_str()).await
                }
                None => Ok(()),
            },
            "message.refused" => {
                let number = |name: &str| payload[name].as_i64().unwrap_or_default();
                self.show_progress(
                    there,
                    number("conversation"),
                    number("message"),
                    "failed",
                    payload["error"].as_str(),
                )
                .await
            }
            _ => Ok(()),
        }
    }

    /// Shows an agent how far the answer came.
    pub(super) async fn show_progress(
        &self,
        there: &Chatwoot<'_>,
        conversation: i64,
        message: i64,
        status: &str,
        why: Option<&str>,
    ) -> Answer {
        match there.set_status(conversation, message, status, why).await {
            Ok(()) => Ok(()),
            Err(e) if matches!(e.status, None | Some(401 | 429 | 500..)) => Err(e),
            // An older Chatwoot cannot show it at the message. A failure is worth a note, a tick is not.
            Err(_) if status == "failed" => {
                let why = why.unwrap_or("WhatsApp did not say why.");
                let note = json!({
                    "content": format!("This message was not sent to WhatsApp. {why}"), "message_type": "outgoing",
                    "private": true, "content_attributes": { "in_reply_to": message },
                });
                match there.post(conversation, &note, None).await {
                    Err(e) if e.is(404) => Ok(()),
                    other => other.map(drop),
                }
            }
            Err(_) => Ok(()),
        }
    }

    /// The number of a message in Chatwoot, and its conversation. An agent's own message names both itself.
    pub(super) async fn there(&self, device: &str, id: &str) -> Result<Option<(i64, i64)>, ApiError> {
        let (row, wanted) = (device.to_owned(), id.to_owned());
        let found = self.store.read(move |c| {
            c.prepare_cached(
                "SELECT message, conversation FROM chatwoot_messages WHERE device_id = ?1 AND id = ?2
                 UNION ALL
                 SELECT metadata ->> '$.chatwoot.message', metadata ->> '$.chatwoot.conversation' FROM messages
                 WHERE device_id = ?1 AND id = ?2 AND from_me = 1 AND metadata ->> '$.chatwoot.message' IS NOT NULL",
            )?
            .query_row([row, wanted], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
        });
        Ok(found.await?)
    }

    pub(super) async fn link_with_chatwoot(
        &self,
        device: &str,
        id: &str,
        (message, conversation): (i64, i64),
    ) -> Result<(), ApiError> {
        let (row, id) = (device.to_owned(), id.to_owned());
        self.store
            .write(move |c| {
                c.prepare_cached("INSERT OR REPLACE INTO chatwoot_messages VALUES (?1, ?2, ?3, ?4)")?.execute(params![
                    row,
                    id,
                    message,
                    conversation
                ])
            })
            .await?;
        Ok(())
    }

    /// Something about an earlier message. Where that message never came to Chatwoot, only words of the person count.
    #[allow(clippy::too_many_arguments)]
    async fn remark(
        &self,
        there: &Chatwoot<'_>,
        device: &str,
        chat: &str,
        about: &str,
        words: String,
        payload: &Value,
        quiet: bool,
    ) -> Answer {
        let known = self.there(device, about).await?;
        let from_me = payload["is_from_me"] == true;
        if known.is_none() && (quiet || from_me) {
            return Ok(());
        }
        // A thumb under the last answer must not open a conversation that is done.
        let done = match known {
            Some((_, conversation)) if payload["reaction"].is_string() => match there.is_resolved(conversation).await {
                Err(e) if e.is(404) => return Ok(()),
                other => other?,
            },
            _ => false,
        };
        let private = quiet || done;
        let side = if from_me || private { "outgoing" } else { "incoming" };
        let mut message = json!({ "content": words, "message_type": side, "private": private });
        // So that the webhook of our own remark is known as ours.
        let id = payload["id"].as_str().unwrap_or(about);
        message["source_id"] = format!("{SOURCE}{id}").into();
        if let Some((message_id, _)) = known {
            message["content_attributes"] = json!({ "in_reply_to": message_id });
        }
        self.deposit(there, device, chat, &message, None, false).await.map(drop)
    }

    /// Posts a message that is not in Chatwoot yet. Says whether it was new there.
    pub(super) async fn carry(
        &self,
        there: &Chatwoot<'_>,
        device: &str,
        told: &Told,
        attempts: i64,
    ) -> Result<bool, Trouble> {
        // The pictures of an album come one by one.
        if self.there(device, &told.id).await?.is_some() || matches!(told.content, Content::Album { .. }) {
            return Ok(false);
        }
        let mut words = words::about(&told.content);
        let mut file = None;
        if let Some(media) = told.content.file() {
            let size = media.facts.as_ref().map_or(0, |f| f.size);
            let fetched = if !told.with_file {
                Err("not brought along".to_owned())
            } else if size > LARGEST_FILE {
                Err(format!("too large for Chatwoot, {} MB", size >> 20))
            } else {
                match self.message_file(device, &told.id).await {
                    Ok(media) => Ok(media),
                    Err(e) if attempts + 1 < FILE_TRIES && told.at.is_none() => return Err(e.into()),
                    Err(_) => Err("this file could not be fetched from WhatsApp".to_owned()),
                }
            };
            match fetched {
                Ok(media) => file = Some(media),
                Err(why) => {
                    let gone = absent(&told.content, media, &why);
                    words = if words.is_empty() { gone } else { format!("{gone}\n{words}") };
                }
            }
        }
        if let Some(writer) = &told.writer {
            words = format!("**{}**\n{words}", words::plain(writer)).trim_end().to_owned();
        }
        let mut message = json!({
            "content": words, "message_type": if told.from_me { "outgoing" } else { "incoming" }, "private": false,
            "source_id": format!("{SOURCE}{}", told.id),
        });
        if let Some(at) = told.at {
            message["external_created_at"] = at.into();
        }
        if let Some(quoted) = &told.reply_to {
            message["content_attributes"] = match self.there(device, quoted).await? {
                Some((message, _)) => json!({ "in_reply_to": message }),
                None => json!({ "in_reply_to_external_id": format!("{SOURCE}{quoted}") }),
            };
        }
        let mime = file.as_ref().and_then(|m| m.mime.clone()).unwrap_or_else(|| "application/octet-stream".into());
        let mime = mime.split(';').next().unwrap_or_default().trim().to_owned();
        let name = file.as_ref().and_then(|m| m.name.clone());
        let name = name.unwrap_or_else(|| format!("{}.{}", told.content.kind(), crate::convert::extension(&mime)));
        let path = file.and_then(|m| m.file);
        let part = path.as_deref().map(|path| File { path, name: &name, mime: &mime });
        let place = self.deposit(there, device, &told.chat, &message, part, attempts > 0).await?;
        self.link_with_chatwoot(device, &told.id, place).await?;
        Ok(true)
    }

    /// Posts into the conversation of a chat, and finds or makes that first when it is not known.
    async fn deposit(
        &self,
        there: &Chatwoot<'_>,
        device: &str,
        chat: &str,
        message: &Value,
        file: Option<File<'_>>,
        again: bool,
    ) -> Result<(i64, i64), Trouble> {
        let (row, wanted) = (device.to_owned(), chat.to_owned());
        let sql = "SELECT conversation FROM chatwoot_chats WHERE device_id = ?1 AND chat = ?2";
        let kept: Option<i64> =
            self.store.read(move |c| c.prepare_cached(sql)?.query_row([row, wanted], |r| r.get(0)).optional()).await?;
        if let Some(conversation) = kept {
            let over = there.wish.new_conversation
                && message["message_type"] == "incoming"
                && there.is_resolved(conversation).await.or_else(|e| if e.is(404) { Ok(true) } else { Err(e) })?;
            if !over {
                match self.post_once(there, conversation, message, file.as_ref(), again).await {
                    // Somebody deleted the conversation. The person gets a new one.
                    Err(e) if e.is(404) => {}
                    other => return Ok((other?, conversation)),
                }
            }
        }
        let name = self.chat_name(device, chat).await?;
        let contact = there.contact(chat, &name).await?;
        let conversation = there.conversation(contact, chat).await?;
        let (row, chat) = (device.to_owned(), chat.to_owned());
        self.store
            .write(move |c| {
                c.prepare_cached("INSERT OR REPLACE INTO chatwoot_chats VALUES (?1, ?2, ?3)")?.execute(params![
                    row,
                    chat,
                    conversation
                ])
            })
            .await?;
        Ok((self.post_once(there, conversation, message, file.as_ref(), again).await?, conversation))
    }

    async fn post_once(
        &self,
        there: &Chatwoot<'_>,
        conversation: i64,
        message: &Value,
        file: Option<&File<'_>>,
        again: bool,
    ) -> Result<i64, Trouble> {
        // The answer to the last try may be all that got lost.
        if again
            && let Some(source) = message["source_id"].as_str()
            && let Some(found) = there.find_message(conversation, source).await?
        {
            return Ok(found);
        }
        there.post(conversation, message, file).await
    }

    /// The name of a person or group: as it was saved, as they wrote it themselves, or the number.
    async fn chat_name(&self, device: &str, chat: &str) -> Result<String, ApiError> {
        let (row, wanted) = (device.to_owned(), chat.to_owned());
        let found = self.store.read(move |c| {
            let sql = "SELECT coalesce((SELECT saved_name FROM people WHERE device_id = ?1 AND id = ?2),
                (SELECT name FROM chats WHERE device_id = ?1 AND chat = ?2),
                (SELECT own_name FROM people WHERE device_id = ?1 AND id = ?2))";
            c.prepare_cached(sql)?.query_row([row, wanted], |r| r.get::<_, Option<String>>(0))
        });
        Ok(found.await?.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| crate::people::number(chat)))
    }
}
