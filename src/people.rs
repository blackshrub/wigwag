//! The people and chats of a device: what the phone, the history and the messages say about them.

use std::collections::BTreeMap;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Row, params};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::content::Extras;
use crate::core::{ApiError, Core, Message, STATUS, now};
use crate::engine::{ChatChange, Known, Past};
use crate::inbox;
use crate::ops::types::Address;
use crate::ops::whatsapp::Action;
use crate::outbox::{MESSAGE, message};

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Contact {
    pub id: String,
    /// WhatsApp's hidden id of this person.
    pub lid: Option<String>,
    /// The best name known: from the address book, or else the one the person chose.
    pub name: Option<String>,
    /// From the address book of the phone.
    pub saved_name: Option<String>,
    /// The name the person chose.
    pub own_name: Option<String>,
    pub username: Option<String>,
    /// Your own note. WhatsApp never sees it.
    pub note: Option<String>,
    /// Your own fields, such as a customer number. WhatsApp never sees them.
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub fields: Map<String, Value>,
    /// In the address book of the phone.
    pub saved: bool,
    /// This number blocked the person.
    pub blocked: bool,
    /// A favourite in the app on the phone.
    pub favorite: bool,
    /// The note somebody wrote in the WhatsApp Business app.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone_note: Option<String>,
}

/// Which people to list.
#[derive(Debug, Clone, Default)]
pub struct Whom {
    pub query: Option<String>,
    pub saved: Option<bool>,
    pub blocked: Option<bool>,
    /// The name of an own field and its value.
    pub field: Option<(String, String)>,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Chat {
    pub id: String,
    /// `person`, `group`, `channel` or `list`.
    pub kind: &'static str,
    pub name: Option<String>,
    pub last_at: Option<i64>,
    pub unread: i64,
    pub archived: bool,
    pub pinned: bool,
    /// -1 for always.
    pub muted_until: Option<i64>,
    pub disappearing_seconds: i64,
    /// The start of the newest message.
    pub last_text: Option<String>,
    pub last_kind: Option<String>,
    pub last_from_me: Option<bool>,
    /// How far your own newest message is, as in the `state` of a message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_state: Option<&'static str>,
}

#[derive(Debug, Clone, Default)]
pub struct Wanted {
    pub query: Option<String>,
    pub archived: Option<bool>,
    pub unread: bool,
    pub with_files: bool,
    pub limit: i64,
    pub offset: i64,
}

fn kind(id: &str) -> &'static str {
    match id.rsplit_once('@').map(|(_, server)| server) {
        Some("g.us") => "group",
        Some("newsletter") => "channel",
        Some("broadcast") => "list",
        _ => "person",
    }
}

fn contact(r: &Row) -> rusqlite::Result<Contact> {
    let (saved_name, own_name): (Option<String>, Option<String>) = (r.get(2)?, r.get(3)?);
    Ok(Contact {
        id: r.get(0)?,
        lid: r.get(1)?,
        name: saved_name.clone().or_else(|| own_name.clone()),
        saved: saved_name.is_some(),
        saved_name,
        own_name,
        username: r.get(4)?,
        note: r.get(5)?,
        fields: r.get::<_, Option<String>>(6)?.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default(),
        blocked: r.get::<_, Option<i64>>(7)?.is_some(),
        phone_note: r.get(8)?,
        favorite: r.get::<_, Option<bool>>(9)?.unwrap_or_default(),
    })
}

fn chat(r: &Row) -> rusqlite::Result<Chat> {
    let id: String = r.get(0)?;
    Ok(Chat {
        kind: kind(&id),
        id,
        name: r.get(1)?,
        last_at: r.get(2)?,
        unread: r.get(3)?,
        archived: r.get(4)?,
        pinned: r.get::<_, Option<i64>>(5)?.is_some(),
        muted_until: r.get::<_, Option<i64>>(6)?.filter(|t| *t == -1 || *t > now()),
        disappearing_seconds: r.get(7)?,
        last_kind: r.get(8)?,
        last_text: r.get(9)?,
        last_from_me: r.get(10)?,
        last_state: r.get::<_, Option<i64>>(11)?.map(crate::outbox::state_name),
    })
}

const CONTACT: &str =
    "p.id, p.lid, p.saved_name, p.own_name, p.username, p.note, x.fields, x.blocked_at, x.phone_note, x.favorite";
const PEOPLE: &str = "people p LEFT JOIN people_more x ON x.device_id = p.device_id AND x.id = p.id";
const CHAT: &str = "c.chat, coalesce(p.saved_name, c.name, p.own_name), c.last_at, c.unread, c.archived, c.pinned_at,
    c.muted_until, c.disappearing, m.kind, substr(m.body, 1, 200), m.from_me,
    iif(m.from_me, m.state, NULL)
    FROM chats c LEFT JOIN people p ON p.device_id = c.device_id AND p.id = c.chat
    LEFT JOIN messages m ON m.seq = (SELECT seq FROM messages WHERE device_id = c.device_id AND chat = c.chat
        ORDER BY seq DESC LIMIT 1)";

pub(crate) fn learn(c: &Connection, device: &str, known: &Known) -> rusqlite::Result<()> {
    c.prepare_cached(
        "INSERT INTO people (device_id, id, lid, saved_name, own_name, username, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?8)
         ON CONFLICT DO UPDATE SET lid = coalesce(excluded.lid, lid),
            saved_name = iif(?7, NULL, coalesce(excluded.saved_name, saved_name)),
            own_name = coalesce(excluded.own_name, own_name), username = coalesce(excluded.username, username),
            updated_at = excluded.updated_at",
    )?
    .execute(params![
        device,
        known.id,
        known.lid,
        known.saved_name,
        known.own_name,
        known.username,
        known.removed,
        now()
    ])?;
    known.lid.as_ref().map_or(Ok(()), |lid| crate::person::same_person(c, device, &known.id, lid))
}

fn set_chat(c: &Connection, device: &str, chat: &str, change: &ChatChange) -> rusqlite::Result<()> {
    if matches!(change, ChatChange::Cleared | ChatChange::Deleted) {
        c.prepare_cached("DELETE FROM messages WHERE device_id = ?1 AND chat = ?2 AND state NOT IN (0, 1)")?
            .execute([device, chat])?;
        // The row stays, because it also says that this person has written before.
        c.prepare_cached(
            "UPDATE chats SET unread = 0, last_at = iif(?3, NULL, last_at) WHERE device_id = ?1 AND chat = ?2",
        )?
        .execute(params![device, chat, matches!(change, ChatChange::Deleted)])?;
        return Ok(());
    }
    c.prepare_cached("INSERT OR IGNORE INTO chats (device_id, chat) VALUES (?1, ?2)")?.execute([device, chat])?;
    let (field, value) = match change {
        ChatChange::Archived(on) => ("archived", Some(i64::from(*on))),
        ChatChange::Pinned(on) => ("pinned_at", on.then(now)),
        ChatChange::Muted(until) => ("muted_until", Some(*until).filter(|t| *t != 0)),
        ChatChange::Read(true) => ("unread", Some(0)),
        ChatChange::Read(false) => ("unread", Some(1)),
        ChatChange::Cleared | ChatChange::Deleted => return Ok(()),
    };
    c.prepare_cached(&format!("UPDATE chats SET {field} = ?3 WHERE device_id = ?1 AND chat = ?2"))?
        .execute(params![device, chat, value])?;
    Ok(())
}

/// What an operation of this number changed, so the lists here agree with the phone at once.
pub(crate) enum Echo {
    Chat(String, ChatChange),
    Timer(String, u32),
    Person(Known),
    /// WhatsApp tells the other devices about a label, but not the one that changed it.
    Label(&'static str, Value),
}

pub(crate) fn echo(action: &Action) -> Option<Echo> {
    let chat = |a: &Address, change| Some(Echo::Chat(a.0.clone(), change));
    let on = |label: &str, chat: &Address, labeled: bool| {
        let data = json!({ "label_id": label, "labeled": labeled, "chat_id": chat.0 });
        Some(Echo::Label("label.association", data))
    };
    match action {
        Action::LabelAdd(a) => on(&a.label, &a.chat, true),
        Action::LabelTake(a) => on(&a.label, &a.chat, false),
        Action::LabelSave(a) => {
            let data = json!({ "label_id": a.label, "name": a.name, "color": a.color, "deleted": false });
            Some(Echo::Label("label.edit", data))
        }
        Action::LabelDelete(a) => Some(Echo::Label("label.edit", json!({ "label_id": a.label, "deleted": true }))),
        Action::ChatArchive(a) => chat(&a.chat, ChatChange::Archived(true)),
        Action::ChatUnarchive(a) => chat(&a.chat, ChatChange::Archived(false)),
        Action::ChatPin(a) => chat(&a.chat, ChatChange::Pinned(true)),
        Action::ChatUnpin(a) => chat(&a.chat, ChatChange::Pinned(false)),
        Action::ChatMute(a) => chat(&a.chat, ChatChange::Muted(a.seconds.map_or(-1, |s| now() + i64::from(s)))),
        Action::ChatUnmute(a) => chat(&a.chat, ChatChange::Muted(0)),
        Action::ChatRead(a) => chat(&a.chat, ChatChange::Read(true)),
        Action::ChatUnread(a) => chat(&a.chat, ChatChange::Read(false)),
        Action::ChatClear(a) => chat(&a.chat, ChatChange::Cleared),
        Action::ChatDelete(a) => chat(&a.chat, ChatChange::Deleted),
        Action::ChatDisappearing(a) => Some(Echo::Timer(a.chat.0.clone(), a.seconds)),
        Action::GroupSettings(a) => a.disappearing_seconds.map(|seconds| Echo::Timer(a.group.0.clone(), seconds)),
        Action::ContactSave(a) => {
            Some(Echo::Person(Known { id: a.contact.0.clone(), saved_name: Some(a.name.clone()), ..Known::default() }))
        }
        Action::ContactRemove(a) => {
            Some(Echo::Person(Known { id: a.contact.0.clone(), removed: true, ..Known::default() }))
        }
        _ => None,
    }
}

pub(crate) fn number(id: &str) -> String {
    id.split(['@', ':']).next().unwrap_or_default().to_owned()
}

/// Words a person typed, as a search that finds the beginnings of words. Quotes keep signs from being read as commands.
pub(crate) fn words(query: &str) -> String {
    let word = |w: &str| format!("\"{}\"*", w.replace('"', "\"\""));
    query.split_whitespace().map(word).collect::<Vec<_>>().join(" ")
}

/// How long messages of this chat stay. What goes out follows it, as on a phone.
pub(crate) fn set_timer(c: &Connection, device: &str, chat: &str, seconds: u32) -> rusqlite::Result<()> {
    let sql = "INSERT INTO chats (device_id, chat, disappearing) VALUES (?1, ?2, ?3)
        ON CONFLICT DO UPDATE SET disappearing = ?3 WHERE disappearing IS NOT ?3";
    c.prepare_cached(sql)?.execute(params![device, chat, seconds]).map(drop)
}

impl Core {
    /// The phone lists its chats after linking. That is no news.
    pub(crate) async fn apply_old(&self, device: &str, chat: String, change: ChatChange) -> Result<()> {
        let device = device.to_owned();
        self.store.write(move |c| set_chat(c, &device, &chat, &change)).await
    }

    /// Notes a change that was made on the phone or through an operation.
    pub(crate) async fn apply_echo(&self, device: &str, echo: Echo) -> Result<()> {
        if let Echo::Label(event, data) = echo {
            return self.device_event(device, event, data).await;
        }
        if let Echo::Chat(chat, change) = &echo {
            let (name, value) = match change {
                ChatChange::Archived(on) => ("archived", json!(on)),
                ChatChange::Pinned(on) => ("pinned", json!(on)),
                ChatChange::Muted(until) => ("muted_until", json!(until)),
                ChatChange::Read(on) => ("read", json!(on)),
                ChatChange::Cleared => ("cleared", json!(true)),
                ChatChange::Deleted => ("deleted", json!(true)),
            };
            self.device_event(device, "chat.changed", json!({ "chat_id": chat, "changes": [name], name: value }))
                .await?;
        }
        let device = device.to_owned();
        self.store
            .write(move |c| match &echo {
                Echo::Chat(chat, change) => set_chat(c, &device, chat, change),
                Echo::Timer(chat, seconds) => set_timer(c, &device, chat, *seconds),
                Echo::Person(known) => learn(c, &device, known),
                Echo::Label(..) => Ok(()),
            })
            .await
    }

    pub(crate) async fn learn_people(&self, device: &str, people: Vec<Known>) -> Result<()> {
        let device = device.to_owned();
        self.store.write(move |c| people.iter().try_for_each(|p| learn(c, &device, p))).await
    }

    /// Takes over what the phone remembers. Nothing here counts as new, so no webhooks and no answers.
    pub(crate) async fn remember(&self, device: &str, mut past: Past) -> Result<()> {
        // Newest first, because each one is filed below the one before.
        past.messages.sort_by_key(|m| std::cmp::Reverse(m.at));
        let (chats, messages) = (past.chats.len(), past.messages.len());
        let row = device.to_owned();
        self.store
            .write(move |c| {
                // A name in the history may be older than the one a person uses now.
                for known in &past.people {
                    let sql = "SELECT own_name FROM people WHERE device_id = ?1 AND id = ?2";
                    let now: Option<Option<String>> =
                        c.prepare_cached(sql)?.query_row([&row, &known.id], |r| r.get(0)).optional()?;
                    let own_name = now.flatten().or_else(|| known.own_name.clone());
                    learn(c, &row, &Known { own_name, ..known.clone() })?;
                }
                // A number that only sends keeps who wrote before, for the limits on new chats, and nothing else.
                if crate::rules::settings(c, &row)?.only_send {
                    for chat in &past.chats {
                        let sql = "INSERT OR IGNORE INTO chats (device_id, chat, last_in_at) VALUES (?1, ?2, coalesce(?3, 1))";
                        c.prepare_cached(sql)?.execute(params![row, chat.id, chat.last_at])?;
                    }
                    return Ok(());
                }
                for chat in &past.chats {
                    c.prepare_cached(
                        "INSERT INTO chats (device_id, chat, name, last_at, unread, archived, pinned_at, muted_until,
                            disappearing, last_in_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, coalesce(?4, 1))
                         ON CONFLICT DO UPDATE SET name = coalesce(name, excluded.name),
                            last_at = max(coalesce(last_at, 0), coalesce(excluded.last_at, 0)),
                            last_in_at = coalesce(last_in_at, excluded.last_in_at)",
                    )?
                    .execute(params![
                        row,
                        chat.id,
                        chat.name,
                        chat.last_at,
                        chat.unread,
                        chat.archived,
                        chat.pinned_at,
                        chat.muted_until,
                        chat.disappearing
                    ])?;
                }
                past.messages.iter().try_for_each(|m| inbox::remember(c, &row, m))
            })
            .await?;
        tracing::info!(device, chats, messages, "took over history from the phone");
        let data = json!({ "chats": chats, "messages": messages, "progress": past.progress });
        self.device_event(device, "history.received", data).await
    }

    pub async fn contacts(&self, device: &str, whom: Whom) -> Result<(Vec<Contact>, i64), ApiError> {
        let device = device.to_owned();
        let like = whom.query.filter(|q| !q.trim().is_empty()).map(|q| format!("%{}%", q.trim()));
        let fits = "p.device_id = ?1
            AND (coalesce(p.saved_name, p.own_name, p.note, x.fields, x.phone_note, x.blocked_at) IS NOT NULL OR x.favorite)
            AND (?2 IS NULL OR p.saved_name LIKE ?2 OR p.own_name LIKE ?2 OR p.username LIKE ?2 OR p.id LIKE ?2 OR p.lid LIKE ?2)
            AND (?3 IS NULL OR (p.saved_name IS NOT NULL) = ?3) AND (?4 IS NULL OR (x.blocked_at IS NOT NULL) = ?4)
            AND (?5 IS NULL OR EXISTS (SELECT 1 FROM json_each(x.fields) f WHERE f.key = ?5
                AND iif(f.type IN ('true', 'false'), f.type, CAST(f.value AS TEXT)) = ?6 COLLATE NOCASE))";
        let (field, value) = whom.field.unzip();
        let read = move |c: &Connection| {
            let total = c
                .prepare_cached(&format!("SELECT count(*) FROM {PEOPLE} WHERE {fits}"))?
                .query_row(params![device, like, whom.saved, whom.blocked, field, value], |r| r.get(0))?;
            let rows = c
                .prepare_cached(&format!(
                    "SELECT {CONTACT} FROM {PEOPLE} WHERE {fits}
                     ORDER BY coalesce(p.saved_name, p.own_name) COLLATE NOCASE, p.id LIMIT ?7 OFFSET ?8"
                ))?
                .query_map(
                    params![
                        device,
                        like,
                        whom.saved,
                        whom.blocked,
                        field,
                        value,
                        whom.limit.clamp(1, 1000),
                        whom.offset.max(0)
                    ],
                    contact,
                )?
                .collect::<rusqlite::Result<_>>()?;
            Ok((rows, total))
        };
        Ok(self.store.read(read).await?)
    }

    /// By phone number or by hidden id.
    pub fn contact(&self, device: &str, id: &str) -> Result<Option<Contact>, ApiError> {
        let id = &self.known_as(device, id.to_owned())?;
        let sql = format!("SELECT {CONTACT} FROM {PEOPLE} WHERE p.device_id = ?1 AND p.id = ?2");
        Ok(self.store.read_now(|c| c.prepare_cached(&sql)?.query_row([device, id], contact).optional())?)
    }

    pub async fn set_note(&self, device: &str, id: String, note: String) -> Result<(), ApiError> {
        let id = self.known_as(device, id)?;
        let (device, note) = (device.to_owned(), Some(note).filter(|n| !n.trim().is_empty()));
        let sql = "INSERT INTO people (device_id, id, note, updated_at) VALUES (?1, ?2, ?3, ?4)
            ON CONFLICT DO UPDATE SET note = ?3";
        self.store.write(move |c| c.execute(sql, params![device, id, note, now()])).await?;
        Ok(())
    }

    /// The people who can see a status when nobody is named: everyone in the address book.
    pub(crate) async fn audience(&self, device: &str) -> Result<Vec<Address>, ApiError> {
        let device = device.to_owned();
        let sql =
            "SELECT id FROM people WHERE device_id = ?1 AND saved_name IS NOT NULL AND id LIKE '%@s.whatsapp.net'";
        let read =
            move |c: &Connection| c.prepare_cached(sql)?.query_map([device], |r| r.get(0).map(Address))?.collect();
        Ok(self.store.read(read).await?)
    }

    pub async fn chats(&self, device: &str, wanted: Wanted) -> Result<(Vec<Chat>, i64), ApiError> {
        let device = device.to_owned();
        let like = wanted.query.filter(|q| !q.trim().is_empty()).map(|q| format!("%{}%", q.trim()));
        let read = move |c: &Connection| {
            let fits = "WHERE c.device_id = ?1 AND c.last_at IS NOT NULL AND c.chat NOT LIKE '%@broadcast'
                AND (?2 IS NULL OR c.archived = ?2) AND (NOT ?3 OR c.unread > 0)
                AND (NOT ?5 OR EXISTS (SELECT 1 FROM messages m WHERE m.device_id = c.device_id AND m.chat = c.chat
                    AND m.kind IN (SELECT value FROM json_each(?6))))
                AND (?4 IS NULL OR c.name LIKE ?4 OR p.saved_name LIKE ?4 OR p.own_name LIKE ?4 OR c.chat LIKE ?4)";
            let kinds = serde_json::json!(crate::outbox::WITH_FILES).to_string();
            let filter = params![device, wanted.archived, wanted.unread, like, wanted.with_files, kinds];
            let count = format!(
                "SELECT count(*) FROM chats c LEFT JOIN people p ON p.device_id = c.device_id AND p.id = c.chat {fits}"
            );
            let total = c.prepare_cached(&count)?.query_row(filter, |r| r.get(0))?;
            let rows = c
                .prepare_cached(&format!(
                    "SELECT {CHAT} {fits} ORDER BY c.pinned_at IS NULL, c.last_at DESC, c.chat LIMIT ?7 OFFSET ?8"
                ))?
                .query_map(
                    params![
                        device,
                        wanted.archived,
                        wanted.unread,
                        like,
                        wanted.with_files,
                        kinds,
                        wanted.limit.clamp(1, 500),
                        wanted.offset.max(0)
                    ],
                    chat,
                )?
                .collect::<rusqlite::Result<_>>()?;
            Ok((rows, total))
        };
        Ok(self.store.read(read).await?)
    }

    pub fn chat(&self, device: &str, id: &str) -> Result<Chat, ApiError> {
        let id = &self.known_as(device, id.to_owned())?;
        let sql = format!("SELECT {CHAT} WHERE c.device_id = ?1 AND c.chat = ?2");
        let found = self.store.read_now(|c| c.prepare_cached(&sql)?.query_row([device, id], chat).optional())?;
        found.ok_or_else(|| ApiError::new(404, "CHAT_NOT_FOUND", "This device has no such chat."))
    }

    pub async fn search(
        &self,
        device: &str,
        query: &str,
        chat: Option<String>,
        before: Option<i64>,
        limit: i64,
    ) -> Result<(Vec<Message>, Option<i64>, BTreeMap<String, String>), ApiError> {
        let chat = chat.map(|chat| self.known_as(device, chat)).transpose()?;
        let (device, find, limit) = (device.to_owned(), words(query), limit.clamp(1, 200));
        if find.is_empty() {
            return Err(ApiError::new(400, "VALIDATION_ERROR", "query: write at least one word."));
        }
        let sql = format!(
            "SELECT {MESSAGE} FROM messages WHERE seq IN (SELECT rowid FROM words WHERE words MATCH ?2)
                AND device_id = ?1 AND (?3 IS NULL OR chat = ?3) AND seq < ?4 AND deleted_at IS NULL
             ORDER BY seq DESC LIMIT ?5"
        );
        let read = move |c: &Connection| {
            let rows = c
                .prepare_cached(&sql)?
                .query_map(params![device, find, chat, before.unwrap_or(i64::MAX), limit], message)?
                .collect::<rusqlite::Result<Vec<Message>>>()?;
            let names = crate::outbox::names(c, device.into(), &rows)?;
            Ok((rows, names))
        };
        let (rows, names) = self.store.read(read).await?;
        let next = (rows.len() as i64 == limit).then(|| rows.last().map(|m| m.seq)).flatten();
        Ok((rows, next, names))
    }

    /// The status updates people can still see: WhatsApp shows them for a day.
    pub async fn statuses(&self, device: &str, who: Option<String>) -> Result<Vec<Message>, ApiError> {
        let device = device.to_owned();
        let sql = format!(
            "SELECT {MESSAGE} FROM messages WHERE device_id = ?1 AND chat = ?2 AND created_at > ?3 AND deleted_at IS NULL
                AND (?4 IS NULL OR sender = ?4) ORDER BY created_at DESC, seq DESC LIMIT 500"
        );
        let read = move |c: &Connection| {
            c.prepare_cached(&sql)?.query_map(params![device, STATUS, now() - 86_400, who], message)?.collect()
        };
        Ok(self.store.read(read).await?)
    }

    /// Who a status update went to.
    pub fn audience_of(&self, device: &str, id: &str) -> Result<Vec<Address>, ApiError> {
        let sql = "SELECT extras FROM messages WHERE device_id = ?1 AND id = ?2";
        let extras: String = self.store.read_now(|c| c.prepare_cached(sql)?.query_row([device, id], |r| r.get(0)))?;
        Ok(serde_json::from_str::<Extras>(&extras).map_err(anyhow::Error::from)?.audience)
    }

    /// The oldest message known of a chat, from where the phone continues backwards.
    pub fn oldest(&self, device: &str, chat: &str) -> Result<Option<(String, bool, i64)>, ApiError> {
        let sql = "SELECT id, from_me, created_at FROM messages WHERE device_id = ?1 AND chat = ?2 AND state >= 2
            ORDER BY seq LIMIT 1";
        let read = |r: &Row| Ok((r.get(0)?, r.get(1)?, r.get(2)?));
        Ok(self.store.read_now(|c| c.prepare_cached(sql)?.query_row([device, chat], read).optional())?)
    }

    /// A name to show for someone: the saved one, their own, or the number.
    pub(crate) fn shown(&self, device: &str, id: &str) -> String {
        self.name_of(device, id).unwrap_or_else(|| number(id))
    }

    pub(crate) fn name_of(&self, device: &str, id: &str) -> Option<String> {
        let sql = "SELECT coalesce(p.saved_name, p.own_name) FROM people p WHERE device_id = ?1 AND id = ?2";
        self.store
            .read_now(|c| c.prepare_cached(sql)?.query_row([device, id], |r| r.get(0)).optional())
            .ok()
            .flatten()
            .flatten()
    }
}
