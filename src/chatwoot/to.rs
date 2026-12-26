//! From WhatsApp to Chatwoot.

use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use super::client::{Chatwoot, File, LARGEST_FILE, Trouble};
use super::{SOURCE, Wish, words};
use crate::content::Content;
use crate::core::{ApiError, Core, STATUS};
use crate::ops::types::{Address, Media, Origin};
use crate::ops::whatsapp::{ContactPicture, GroupPicture};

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
    pub mentions: Vec<Address>,
    /// The ad it came from, and whether it was passed on.
    pub origin: Option<Origin>,
    /// Written on the phone of this number.
    pub by_hand: bool,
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

/// How long a picture may take before the message goes on without it.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(8);

/// Name of the row that remembers a contact which has only a number for a name.
fn nameless(chat: &str) -> String {
    format!("nameless:{chat}")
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
                let kept = self.message(device, text("id")).await.ok();
                let told = Told {
                    id: text("id").into(),
                    chat: chat.into(),
                    from_me: payload["is_from_me"] == true,
                    writer: chat.ends_with("@g.us").then(who),
                    content,
                    reply_to: payload["replied_to_id"].as_str().map(str::to_owned),
                    mentions: kept.as_ref().map(|m| m.mentions.clone()).unwrap_or_default(),
                    origin: kept.and_then(|m| m.origin),
                    by_hand: payload["is_from_me"] == true,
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
                let told = Told {
                    id,
                    chat,
                    from_me: true,
                    writer: None,
                    content,
                    reply_to,
                    mentions: m.mentions,
                    origin: None,
                    by_hand: false,
                    at: None,
                    with_file: true,
                };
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
            "message.pinned" => {
                let did = if payload["pinned"] == true { "pinned" } else { "unpinned" };
                let words = format!("{} {did} this message.", words::plain(&who()));
                self.remark(there, device, chat, text("pinned_message_id"), words, payload, true).await
            }
            "call.offer" | "call.terminate" => {
                let video = if payload["video"] == true { "video " } else { "" };
                let words = match text("state") {
                    "declined" if payload["auto_rejected"] == true => {
                        format!("A {video}call came in. It was declined, because this number takes no calls.")
                    }
                    "missed" => format!("A {video}call was missed."),
                    _ => return Ok(()),
                };
                let id = format!("call:{}", text("call_id"));
                if !payload["group_jid"].is_null() || self.there(device, &id).await?.is_some() {
                    return Ok(());
                }
                let source = format!("{SOURCE}{id}");
                let line =
                    json!({ "content": words, "message_type": "incoming", "private": false, "source_id": source });
                let place = self.deposit(there, device, text("from"), &|_| line.clone(), None, attempts > 0).await?;
                Ok(self.link_with_chatwoot(device, &id, place).await?)
            }
            "contact.picture" => self.new_picture(there, device, text("id"), payload["removed"] == true).await,
            "group.info" => {
                let changes = payload["changes"].as_array();
                let has = |what: &str| changes.is_some_and(|all| all.iter().any(|c| c == what));
                if has("picture") {
                    self.new_picture(there, device, chat, payload["removed"] == true).await
                } else if has("name") && self.in_chatwoot(device, chat).await? {
                    there.find_contact(chat, text("name")).await.map(drop)
                } else {
                    Ok(())
                }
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
        let compose = |conversation: i64| {
            let mut message = message.clone();
            if let Some((about, _)) = known.filter(|(_, place)| *place == conversation) {
                message["content_attributes"] = json!({ "in_reply_to": about });
            }
            message
        };
        match known {
            // A note stands where the message stands. It opens nothing again.
            Some((_, conversation)) if private => match there.post(conversation, &compose(conversation), None).await {
                Err(e) if e.is(404) => Ok(()),
                other => other.map(drop),
            },
            _ => self.deposit(there, device, chat, &compose, None, false).await.map(drop),
        }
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
        if !told.mentions.is_empty() {
            words = words::named(&words, &self.names(device, &told.mentions).await?);
        }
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
        let quoted = match &told.reply_to {
            Some(id) => self.there(device, id).await?,
            None => None,
        };
        let mut above = Vec::new();
        above.extend(told.writer.as_ref().map(|w| format!("**{}**", words::plain(w))));
        above.extend(told.origin.as_ref().filter(|o| o.forwarded).map(|_| "_Forwarded_".to_owned()));
        above.extend(told.origin.as_ref().and_then(words::ad));
        // Chatwoot shows an answer under the message it quotes, but only when that is in the same conversation.
        let mut quote = None;
        if let Some(id) = &told.reply_to {
            let old = self.message(device, id).await.ok();
            let status = old.as_ref().is_some_and(|m| m.chat == STATUS);
            let old = old.and_then(|m| m.content).map(|c| words::brief(&c));
            let old = old.or_else(|| told.origin.as_ref()?.quoted_body.as_deref().map(words::to_markdown));
            quote = old.map(|text| words::quote(&text, status));
        }
        let note = told.by_hand && there.wish.phone_as_note;
        let compose = |conversation: i64| {
            let here = quoted.filter(|(_, place)| *place == conversation);
            let lines = above.iter().chain(quote.as_ref().filter(|_| here.is_none())).chain([&words]);
            let lines = lines.map(String::as_str).collect::<Vec<_>>().join("\n");
            let mut message = json!({
                "content": lines.trim_end(), "message_type": if told.from_me { "outgoing" } else { "incoming" },
                "private": note, "source_id": format!("{SOURCE}{}", told.id),
            });
            if let Some(at) = told.at {
                message["external_created_at"] = at.into();
            }
            if let Some(id) = &told.reply_to {
                message["content_attributes"] = match here {
                    Some((message, _)) => json!({ "in_reply_to": message }),
                    None => json!({ "in_reply_to_external_id": format!("{SOURCE}{id}") }),
                };
            }
            message
        };
        let mime = file.as_ref().and_then(|m| m.mime.clone()).unwrap_or_else(|| "application/octet-stream".into());
        let mime = mime.split(';').next().unwrap_or_default().trim().to_owned();
        let name = file.as_ref().and_then(|m| m.name.clone());
        let name = name.unwrap_or_else(|| format!("{}.{}", told.content.kind(), crate::convert::extension(&mime)));
        let path = file.and_then(|m| m.file);
        let part = path.as_deref().map(|path| File { path, name: &name, mime: &mime });
        let place = self.deposit(there, device, &told.chat, &compose, part, attempts > 0).await?;
        self.link_with_chatwoot(device, &told.id, place).await?;
        if told.by_hand
            && let Err(e) = there.is_read(place.1).await
        {
            tracing::debug!(device, error = e.text, "could not mark a conversation as read");
        }
        Ok(true)
    }

    /// Posts into the conversation of a chat, and finds or makes that first when it is not known. `compose` gets the
    /// conversation, because a message may name only messages of the same one.
    pub(super) async fn deposit(
        &self,
        there: &Chatwoot<'_>,
        device: &str,
        chat: &str,
        compose: &(dyn Fn(i64) -> Value + Sync),
        file: Option<File<'_>>,
        again: bool,
    ) -> Result<(i64, i64), Trouble> {
        let message = compose(0);
        let (row, wanted, mark) = (device.to_owned(), chat.to_owned(), nameless(chat));
        // Somebody whose number was hidden at first goes on in the same conversation.
        let sql = "SELECT conversation, chat, EXISTS (SELECT 1 FROM chatwoot_messages WHERE device_id = ?1 AND id = ?3)
            FROM chatwoot_chats WHERE device_id = ?1
                AND (chat = ?2 OR chat = (SELECT lid FROM people WHERE device_id = ?1 AND id = ?2))
            ORDER BY chat <> ?2 LIMIT 1";
        let kept: Option<(i64, String, bool)> = self
            .store
            .read(move |c| {
                let read = |r: &rusqlite::Row| Ok((r.get(0)?, r.get(1)?, r.get(2)?));
                c.prepare_cached(sql)?.query_row([row, wanted, mark], read).optional()
            })
            .await?;
        if let Some((conversation, before, nameless)) = kept {
            if (before != chat || nameless)
                && let Err(e) = self.now_known(there, device, &before, chat).await
            {
                tracing::warn!(device, error = e.text, "could not tell Chatwoot the name or number of a contact");
            }
            let over = there.wish.new_conversation
                && message["message_type"] == "incoming"
                && there.is_resolved(conversation).await.or_else(|e| if e.is(404) { Ok(true) } else { Err(e) })?;
            if !over {
                match self.post_once(there, conversation, &compose(conversation), file.as_ref(), again).await {
                    // Somebody deleted the conversation. The person gets a new one.
                    Err(e) if e.is(404) => {}
                    other => return Ok((other?, conversation)),
                }
            }
        }
        let name = self.chat_name(device, chat).await?;
        // Hundreds of pictures at once are too many questions for WhatsApp, so messages from before bring none.
        let live = message["external_created_at"].is_null();
        let contact = match there.find_contact(chat, &name).await? {
            Some(found) => {
                if live && !found.pictured {
                    self.give_picture(there, device, chat, found.id).await;
                }
                found.id
            }
            None => {
                let picture = if live { self.picture_of(device, chat).await } else { None };
                there.make_contact(chat, &name, picture.as_deref()).await?
            }
        };
        let conversation = there.conversation(contact, chat).await?;
        let bare = (name == crate::people::number(chat)).then(|| nameless(chat));
        let (row, chat) = (device.to_owned(), chat.to_owned());
        self.store
            .write(move |c| {
                if let Some(mark) = bare {
                    c.prepare_cached("INSERT OR REPLACE INTO chatwoot_messages VALUES (?1, ?2, 0, ?3)")?
                        .execute(params![row, mark, conversation])?;
                }
                c.prepare_cached("INSERT OR REPLACE INTO chatwoot_chats VALUES (?1, ?2, ?3)")?.execute(params![
                    row,
                    chat,
                    conversation
                ])
            })
            .await?;
        let message = compose(conversation);
        Ok((self.post_once(there, conversation, &message, file.as_ref(), again).await?, conversation))
    }

    /// A contact that had only a number gets its name, and one that had only a hidden id gets its number.
    async fn now_known(&self, there: &Chatwoot<'_>, device: &str, before: &str, chat: &str) -> Answer {
        let name = self.chat_name(device, chat).await?;
        if before == chat && name == crate::people::number(chat) {
            return Ok(());
        }
        if let Some(found) = there.find_contact(before, &name).await?
            && before != chat
        {
            let phone = json!({ "phone_number": format!("+{}", crate::people::number(chat).trim_start_matches('+')) });
            match there.change_contact(found.id, phone).await {
                // Another contact has the number already.
                Err(e) if e.is(422) => {}
                other => other?,
            }
        }
        let (row, mark, before, chat) = (device.to_owned(), nameless(chat), before.to_owned(), chat.to_owned());
        self.store
            .write(move |c| {
                c.execute("DELETE FROM chatwoot_messages WHERE device_id = ?1 AND id = ?2", params![row, mark])?;
                let sql = "UPDATE OR REPLACE chatwoot_chats SET chat = ?3 WHERE device_id = ?1 AND chat = ?2";
                c.execute(sql, params![row, before, chat])
            })
            .await?;
        Ok(())
    }

    /// Who is meant by the numbers in a text, which are often hidden ones that nobody can read.
    async fn names(&self, device: &str, mentions: &[Address]) -> Result<Vec<(String, String)>, ApiError> {
        let (row, wanted) = (device.to_owned(), mentions.to_vec());
        let found = self.store.read(move |c| {
            let sql =
                "SELECT id, coalesce(saved_name, own_name) FROM people WHERE device_id = ?1 AND (id = ?2 OR lid = ?2)
                ORDER BY coalesce(saved_name, own_name) IS NULL, id = ?2 LIMIT 1";
            let mut known = c.prepare_cached(sql)?;
            let mut found = Vec::new();
            for Address(who) in wanted {
                let read = |r: &rusqlite::Row| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?));
                if let Some((id, name)) = known.query_row([&row, &who], read).optional()? {
                    let name = name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| crate::people::number(&id));
                    found.push((crate::people::number(&who), name));
                }
            }
            Ok(found)
        });
        Ok(found.await?)
    }

    async fn in_chatwoot(&self, device: &str, chat: &str) -> Result<bool, ApiError> {
        let (row, wanted) = (device.to_owned(), chat.to_owned());
        let sql = "SELECT EXISTS (SELECT 1 FROM chatwoot_chats WHERE device_id = ?1 AND chat = ?2)";
        Ok(self.store.read(move |c| c.prepare_cached(sql)?.query_row([row, wanted], |r| r.get(0))).await?)
    }

    /// Where WhatsApp keeps the picture of a chat. Chatwoot fetches it from there itself.
    async fn picture_of(&self, device: &str, chat: &str) -> Option<String> {
        if !self.is_online(device) {
            return None;
        }
        let place = Address(chat.into());
        let ask = async {
            if chat.ends_with("@g.us") {
                self.act(device, GroupPicture { group: place, small: false, community: false }).await
            } else {
                self.act(device, ContactPicture { contact: place, small: false }).await
            }
        };
        tokio::time::timeout(PATIENCE, ask).await.ok()?.ok()?.url
    }

    /// A message never waits for a picture, and never fails for one.
    async fn give_picture(&self, there: &Chatwoot<'_>, device: &str, chat: &str, contact: i64) {
        if let Some(url) = self.picture_of(device, chat).await
            && let Err(e) = there.change_contact(contact, json!({ "avatar_url": url })).await
        {
            tracing::warn!(device, error = e.text, "could not give Chatwoot the picture of a contact");
        }
    }

    async fn new_picture(&self, there: &Chatwoot<'_>, device: &str, chat: &str, removed: bool) -> Answer {
        if !self.in_chatwoot(device, chat).await? {
            return Ok(());
        }
        match there.find_contact(chat, "").await? {
            Some(found) if removed => match there.drop_picture(found.id).await {
                Err(e) if e.is(404) => Ok(()),
                other => other,
            },
            Some(found) => {
                self.give_picture(there, device, chat, found.id).await;
                Ok(())
            }
            None => Ok(()),
        }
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
