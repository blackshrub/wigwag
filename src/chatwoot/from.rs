//! From Chatwoot to WhatsApp. An answer is on disk before Chatwoot hears that it arrived, and is sent after that,
//! because Chatwoot waits only five seconds.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use hmac::{Hmac, KeyInit, Mac};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use tokio::task::JoinSet;

use super::client::Chatwoot;
use super::{RECEIVER, SOURCE, Wish, words};
use crate::content::{Content, Extras};
use crate::core::{ApiError, Core, address, now};
use crate::engine::Change;
use crate::guard;
use crate::link_page::{LinkPage, NewLinkPage};
use crate::ops::types::{Address, Key, Media};
use crate::ops::whatsapp::{ChatRead, MarkRead, Revoke};
use crate::outbox::{DELIVERED, NewMessage, READ};

/// After trouble that may pass. Then the agent is told.
const WAITS: [i64; 4] = [3, 15, 60, 300];
/// How old a signed request may be.
const FRESH: i64 = 300;
const LANES: usize = 16;
/// A shorter break than this is not worth a word.
const MOMENT: Duration = Duration::from_secs(5);

fn proven(wish: &Wish, headers: &HeaderMap, query: &BTreeMap<String, String>, body: &[u8]) -> bool {
    let Some(secret) = wish.secret.as_deref().filter(|s| !s.is_empty()) else { return false };
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::trim);
    let signed = |given: &str, parts: &[&[u8]]| {
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes a key of any length");
        parts.iter().for_each(|p| mac.update(p));
        let given = hex::decode(given.trim_start_matches("sha256=")).unwrap_or_default();
        mac.verify_slice(&given).is_ok()
    };
    if let (Some(at), Some(given)) = (header("x-chatwoot-timestamp"), header("x-chatwoot-signature")) {
        let fresh = at.parse::<i64>().is_ok_and(|at| (now() - at).abs() <= FRESH);
        return fresh && signed(given, &[at.as_bytes(), b".", body]);
    }
    if let Some(given) = header("x-hub-signature-256") {
        return signed(given, &[body]);
    }
    let plain = header("x-chatwoot-webhook-secret").or(header("x-gowa-chatwoot-secret"));
    let plain = plain.or(query.get("secret").map(String::as_str)).unwrap_or_default();
    bool::from(plain.as_bytes().ct_eq(secret.as_bytes()))
}

enum Wanted {
    Send,
    Again,
    Remove,
}

/// What the gateway has to do for a webhook. Most of them ask for nothing.
fn wanted(body: &Value) -> Option<Wanted> {
    let kind = body["message_type"].as_str().unwrap_or_default();
    // A greeting, an absence notice and a survey are "template". A person on WhatsApp gets them as well.
    let ours = body["source_id"].as_str().is_some_and(|s| s.starts_with(SOURCE));
    if body["private"] == true || ours || !matches!(kind, "outgoing" | "template") {
        return None;
    }
    match body["event"].as_str()? {
        "message_created" => Some(Wanted::Send),
        "message_updated" if body["content_attributes"]["deleted"] == true => Some(Wanted::Remove),
        "message_updated" if body["status"] == "sent" => Some(Wanted::Again),
        _ => None,
    }
}

pub async fn knock(
    State(core): State<Arc<Core>>,
    device: Option<Path<String>>,
    Query(query): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Json<Value>, ApiError> {
    let done = |text: &str| Ok(Json(json!({ "code": "SUCCESS", "message": text })));
    let invalid = |_| ApiError::new(400, "BAD_REQUEST", "This is not a webhook of Chatwoot.");
    let body: Value = serde_json::from_slice(&bytes).map_err(invalid)?;
    let number = |v: &Value| v.as_i64().or(v.as_str().and_then(|t| t.parse().ok())).unwrap_or_default();
    let (account, inbox) = (number(&body["account"]["id"]), &body["conversation"]["inbox_id"]);
    let inbox = if inbox.is_null() { number(&body["inbox"]["id"]) } else { number(inbox) };
    let unknown = || ApiError::new(404, "CHATWOOT_NOT_CONNECTED", "No device is connected to this inbox.");
    let device = match device {
        Some(Path(device)) => device,
        None => core.bridges().device_of(account, inbox).ok_or_else(unknown)?,
    };
    let device = if device.is_empty() { core.pick_device(None)? } else { device };
    let wish = core.bridges().wish(&device).ok_or_else(unknown)?;
    if !proven(&wish, &headers, &query, &bytes) {
        let text = "This request is not signed with the secret of the inbox.";
        return Err(ApiError::new(401, "UNAUTHORIZED", text));
    }
    let Some(wanted) = wanted(&body) else { return done("Nothing to do") };
    if wish.account_id != account || wish.inbox_id != Some(inbox) {
        return Err(ApiError::new(401, "UNAUTHORIZED", "This device is connected to another inbox."));
    }
    // Chatwoot marks the message as failed for any answer but 2xx, so the agent sees that it went nowhere.
    if wish.paused {
        return Err(ApiError::new(503, "CHATWOOT_PAUSED", "The connection with WhatsApp is paused."));
    }
    let remove = matches!(wanted, Wanted::Remove);
    if remove && wish.keep_deleted {
        return done("Nothing to do");
    }
    let (message, conversation) = (number(&body["id"]), number(&body["conversation"]["id"]));
    let (row, text) = (device.clone(), body.to_string());
    // Only a message that was marked as failed has this field.
    let was_failed = body["content_attributes"].get("external_error").is_some();
    let taken = core.store.write(move |c| {
        if matches!(wanted, Wanted::Again)
            && !clear_failure(c, &row, message)?
            && (!was_failed || is_known(c, &row, message)?)
        {
            return Ok(false);
        }
        c.execute(
            "INSERT OR IGNORE INTO chatwoot_jobs (device_id, conversation, message, remove, body, next_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![row, conversation, message, remove, text, now()],
        )?;
        Ok(true)
    });
    if !taken.await? {
        // The person has it already, so the agent gets the ticks back.
        if was_failed {
            tokio::spawn(async move { core.show_again(Some((device, message))).await });
        }
        return done("Nothing to do");
    }
    core.bridges().due.notify_one();
    done("Taken")
}

/// Name of the row that remembers that a message never left.
fn refused(message: i64) -> String {
    format!("refused:{message}")
}

/// An agent deleted it, so nobody has to tell them.
pub(super) fn removed(id: &str) -> String {
    format!("removed:{id}")
}

/// An agent pressed "retry". Says whether the message had failed, and makes it possible to send it again.
fn clear_failure(c: &Connection, device: &str, message: i64) -> rusqlite::Result<bool> {
    let never = "DELETE FROM chatwoot_messages WHERE device_id = ?1 AND id = ?2";
    let never = c.execute(never, params![device, refused(message)])?;
    let failed = c.execute(
        "UPDATE messages SET idempotency_key = NULL, metadata = json_remove(metadata, '$.chatwoot')
         WHERE device_id = ?1 AND state = -1 AND from_me = 1
            AND id IN (SELECT id FROM chatwoot_messages WHERE device_id = ?1 AND message = ?2)",
        params![device, message],
    )?;
    if failed > 0 {
        c.execute(
            "DELETE FROM chatwoot_messages WHERE device_id = ?1 AND message = ?2
                AND id IN (SELECT id FROM messages WHERE device_id = ?1 AND state = -1)",
            params![device, message],
        )?;
    }
    Ok(never + failed > 0)
}

/// Whether a message of an agent arrived here before.
fn is_known(c: &Connection, device: &str, message: i64) -> rusqlite::Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM chatwoot_messages WHERE device_id = ?1 AND message = ?2)
        OR EXISTS (SELECT 1 FROM chatwoot_jobs WHERE device_id = ?1 AND message = ?2 AND remove = 0)";
    c.query_row(sql, params![device, message], |r| r.get(0))
}

/// Settings without an inbox ask for one to be made. The device may come later than they do.
async fn from_environment(core: Arc<Core>) {
    let Some((named, wish)) = core.bridges().server.clone().filter(|(_, w)| w.inbox_id.is_none()) else { return };
    loop {
        if let Ok(device) = core.pick_device(named.as_deref()) {
            if core.bridges().all.read().contains_key(&device) {
                return;
            }
            match core.connect_chatwoot(&device, wish.clone(), false).await {
                Ok(_) => return,
                Err(e) => tracing::warn!(device, error = e.message, "could not connect to Chatwoot"),
            }
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

#[derive(Debug)]
struct Job {
    seq: i64,
    device: String,
    conversation: i64,
    message: i64,
    remove: bool,
    body: Value,
    attempts: i64,
}

type Lane = (String, i64);

fn due(c: &Connection) -> rusqlite::Result<BTreeMap<Lane, Vec<Job>>> {
    let sql = "SELECT seq, device_id, conversation, message, remove, body, attempts FROM chatwoot_jobs
        WHERE next_at <= ?1 ORDER BY seq LIMIT 512";
    let read = |r: &rusqlite::Row| {
        Ok(Job {
            seq: r.get(0)?,
            device: r.get(1)?,
            conversation: r.get(2)?,
            message: r.get(3)?,
            remove: r.get(4)?,
            body: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
            attempts: r.get(6)?,
        })
    };
    let mut lanes: BTreeMap<Lane, Vec<Job>> = BTreeMap::new();
    for job in c.prepare_cached(sql)?.query_map([now()], read)? {
        let job = job?;
        lanes.entry((job.device.clone(), job.conversation)).or_default().push(job);
    }
    Ok(lanes)
}

/// Sends what the agents wrote. The messages of one conversation stay in order, and a large file holds up only its own.
pub async fn serve(core: Arc<Core>) {
    tokio::spawn(from_environment(core.clone()));
    let again = core.clone();
    tokio::spawn(async move { again.show_again(None).await });
    let mut busy: HashSet<Lane> = HashSet::new();
    let mut working: JoinSet<Lane> = JoinSet::new();
    loop {
        let lanes = core.store.read(due).await.unwrap_or_else(|e| {
            tracing::error!(error = %format!("{e:#}"), "could not read what Chatwoot sent");
            BTreeMap::new()
        });
        for (lane, jobs) in lanes {
            if working.len() >= LANES || busy.contains(&lane) {
                continue;
            }
            busy.insert(lane.clone());
            let core = core.clone();
            working.spawn(async move {
                for job in jobs {
                    match guard::task(core.do_job(&job)).await {
                        Ok(true) => {}
                        Ok(false) => break,
                        Err(_) => {
                            tokio::time::sleep(Duration::from_secs(30)).await;
                            break;
                        }
                    }
                }
                lane
            });
        }
        tokio::select! {
            () = core.bridges().due.notified() => {}
            () = tokio::time::sleep(Duration::from_secs(3)) => {}
            Some(done) = working.join_next() => match done {
                Ok(lane) => { busy.remove(&lane); }
                Err(_) => busy.clear(),
            }
        }
    }
}

impl Core {
    /// Says whether the next message of the conversation may go.
    async fn do_job(&self, job: &Job) -> bool {
        let Some(wish) = self.bridges().wish(&job.device) else { return false };
        let result = if job.remove { self.take_back(job).await } else { self.answer(&wish, job).await };
        let (seq, device, message, conversation) = (job.seq, job.device.clone(), job.message, job.conversation);
        if result.is_ok() && !job.remove {
            self.say_when_away(&job.device, conversation);
        }
        let saved = match result {
            Ok(()) => self.store.write(move |c| c.execute("DELETE FROM chatwoot_jobs WHERE seq = ?1", [seq])).await,
            Err(e) if e.status >= 500 && WAITS.get(job.attempts as usize).is_some() => {
                let next = now() + WAITS[job.attempts as usize];
                let sql = "UPDATE chatwoot_jobs SET attempts = attempts + 1, next_at = ?2 WHERE seq = ?1";
                let _ = self.store.write(move |c| c.execute(sql, [seq, next])).await;
                return false;
            }
            // Deleting too late or twice changes nothing for the agent.
            Err(_) if job.remove => {
                self.store.write(move |c| c.execute("DELETE FROM chatwoot_jobs WHERE seq = ?1", [seq])).await
            }
            Err(e) => {
                let hooks = self.webhooks.clone();
                let saved = self.store.write(move |c| {
                    c.prepare_cached("INSERT OR REPLACE INTO chatwoot_messages VALUES (?1, ?2, ?3, ?4)")?
                        .execute(params![device, refused(message), message, conversation])?;
                    let payload = json!({
                        "message": message, "conversation": conversation, "error": e.message, "error_code": e.code,
                    });
                    crate::webhook::address(c, &hooks, &device, "message.refused", &payload, now(), Some(RECEIVER))?;
                    c.execute("DELETE FROM chatwoot_jobs WHERE seq = ?1", [seq])
                });
                let saved = saved.await;
                self.hooks_due.notify_one();
                saved
            }
        };
        saved.is_ok()
    }

    /// Shows the ticks of a message once more, or of what changed just before the last stop. Chatwoot tells us about
    /// each tick that we give it, and marks the message as failed when nobody listens, though the person has it.
    pub async fn show_again(&self, one: Option<(String, i64)>) {
        let found = self.store.read(move |c| {
            let row = |r: &rusqlite::Row| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?));
            let sql = "SELECT m.device_id, t.conversation, t.message, m.state FROM messages m
                JOIN chatwoot_messages t ON t.device_id = m.device_id AND t.id = m.id
                WHERE m.from_me = 1 AND m.state >= ?1 AND m.metadata ->> '$.chatwoot.message' IS NOT NULL";
            if let Some((device, message)) = one {
                let sql = format!("{sql} AND t.device_id = ?2 AND t.message = ?3");
                return c.prepare(&sql)?.query_map(params![DELIVERED, device, message], row)?.collect();
            }
            let sql = format!(
                "{sql} AND m.seq > (SELECT max(seq) FROM messages) - 1000
                    AND m.updated_at > (SELECT max(updated_at) FROM (SELECT updated_at FROM messages ORDER BY seq DESC LIMIT 1000)) - 120"
            );
            c.prepare(&sql)?.query_map([DELIVERED], row)?.collect()
        });
        let found: Vec<(String, i64, i64, i64)> = found.await.unwrap_or_default();
        for (device, conversation, message, state) in found {
            let Some(wish) = self.bridges().wish(&device).filter(|w| !w.paused) else { continue };
            let there = Chatwoot { http: self.bridges().http(), wish: &wish };
            let status = if state >= READ { "read" } else { "delivered" };
            if let Err(e) = self.show_progress(&there, conversation, message, status, None).await {
                tracing::warn!(device, error = e.text, "could not show Chatwoot what became of a message");
            }
        }
    }

    async fn take_back(&self, job: &Job) -> Result<(), ApiError> {
        let (row, message) = (job.device.clone(), job.message);
        let sent: Vec<String> = self
            .store
            .write(move |c| {
                // A message that waits here has not left yet.
                c.execute(
                    "DELETE FROM chatwoot_jobs WHERE device_id = ?1 AND message = ?2 AND remove = 0",
                    params![row, message],
                )?;
                let sql =
                    "SELECT id FROM chatwoot_messages WHERE device_id = ?1 AND message = ?2 AND id NOT LIKE '%:%'";
                c.prepare_cached(sql)?.query_map(params![row, message], |r| r.get(0))?.collect()
            })
            .await?;
        for id in sent {
            let m = self.message(&job.device, &id).await?;
            if m.deleted_at.is_some() || !m.from_me {
                continue;
            }
            let (row, mark) = (job.device.clone(), removed(&id));
            self.store
                .write(move |c| {
                    let sql = "INSERT OR IGNORE INTO chatwoot_messages (device_id, id, conversation, message)
                        SELECT device_id, ?2, conversation, message FROM chatwoot_messages WHERE device_id = ?1 AND id = ?3";
                    c.execute(sql, params![row, mark, mark.trim_start_matches("removed:")])
                })
                .await?;
            let key = Key { chat: m.chat.clone(), id: id.clone(), sender: None, from_me: true };
            let done = self.act(&job.device, Revoke { key }).await?;
            self.note_change(&job.device, done.id, &m.chat, Change::Revoke { target: id, by_admin: false }).await?;
        }
        Ok(())
    }

    async fn answer(&self, wish: &Wish, job: &Job) -> Result<(), ApiError> {
        let body = &job.body;
        let chat = self.chat_of(job).await?;
        let about = &body["content_attributes"];
        let reply_to = match about["in_reply_to_external_id"].as_str().and_then(|s| s.strip_prefix(SOURCE)) {
            Some(id) => Some(id.to_owned()),
            None => match about["in_reply_to"].as_i64() {
                Some(message) => self.here(&job.device, message).await?,
                None => None,
            },
        };
        let agent = body["sender"]["name"].as_str().filter(|n| !n.trim().is_empty());
        // A bot does not sign, because people are not to take it for somebody of the team.
        let signs = wish.sign && body["sender"]["type"] != "agent_bot";
        let mut text = words::from_markdown(body["content"].as_str().unwrap_or_default()).trim().to_owned();
        if let Some(agent) = agent.filter(|_| signs) {
            text = format!("*{}*\n{text}", agent.replace(['*', '\n'], "")).trim_end().to_owned();
        }
        let mut mentions = Vec::new();
        if chat.ends_with("@g.us") && text.contains('@') {
            (text, mentions) = words::called(&text, &self.writers(&job.device, &chat).await?);
        }
        // A person wrote this now, so it does not wait for the sending hours.
        let mut extras =
            Extras { mentions: mentions.into_iter().map(Address).collect(), any_hour: true, ..Extras::default() };
        let files = body["attachments"].as_array().map_or(&[][..], Vec::as_slice);
        let files: Vec<&Value> = files.iter().filter(|a| a["data_url"].is_string()).collect();
        let mut parts: Vec<Content> = Vec::new();
        for file in files {
            let url = file["data_url"].as_str().unwrap_or_default();
            let last = url.split(['?', '#']).next().unwrap_or_default().rsplit('/').next().unwrap_or_default();
            let name = percent_encoding::percent_decode_str(last).decode_utf8_lossy().into_owned();
            let id = self.media.fetch_from(&wish.url, url).await?;
            let media = Media { id: Some(id), name: Some(name).filter(|n| !n.is_empty()), ..Media::default() };
            let kind = file["file_type"].as_str().unwrap_or_default();
            let captioned = matches!(kind, "image" | "video" | "file");
            let caption = (captioned && !text.is_empty()).then(|| std::mem::take(&mut text));
            parts.push(match kind {
                "image" => Content::Image { file: media, caption, view_once: false, compress: false },
                "video" => Content::Video { file: media, caption, view_once: false, compress: false },
                "audio" => Content::Voice { file: media, view_once: false },
                _ => Content::Document { file: media, caption },
            });
        }
        if !text.is_empty() {
            parts.insert(0, Content::Text { text, link_preview: !wish.no_previews });
        }
        if parts.is_empty() {
            return Err(ApiError::new(
                400,
                "NOTHING_TO_SEND",
                "There is nothing in this message that WhatsApp can show.",
            ));
        }
        if !wish.keep_unread {
            // Whether that works or not, the answer goes out.
            let _ = tokio::time::timeout(Duration::from_secs(5), self.has_read(&job.device, &chat)).await;
        }
        for (index, content) in parts.into_iter().enumerate() {
            // What WhatsApp cannot play still arrives, as a file.
            let instead = match &content {
                Content::Image { file, caption, .. } | Content::Video { file, caption, .. } => {
                    Some(Content::Document { file: file.clone(), caption: caption.clone() })
                }
                Content::Voice { file, .. } => Some(Content::Document { file: file.clone(), caption: None }),
                _ => None,
            };
            let new = |content: Content| NewMessage {
                device: job.device.clone(),
                chat: chat.clone(),
                content,
                extras: extras.clone(),
                reply_to: reply_to.clone().filter(|_| index == 0),
                idempotency_key: Some(format!("chatwoot-{}-{}-{index}", wish.account_id, job.message)),
                send_at: None,
                metadata: Some(json!({
                    "chatwoot": { "message": job.message, "conversation": job.conversation, "agent": agent },
                })),
            };
            let sent = match (self.send(new(content)).await, instead) {
                (Err(e), Some(instead)) if matches!(e.status, 400 | 415 | 422) => {
                    self.send(new(instead)).await.map_err(|_| e)?
                }
                (sent, _) => sent?,
            };
            self.link_with_chatwoot(&job.device, &sent.id, (job.message, job.conversation)).await?;
            // The words are in the first part.
            extras.mentions.clear();
        }
        Ok(())
    }

    /// Who wrote in a group, with the name that agents see there.
    async fn writers(&self, device: &str, chat: &str) -> Result<Vec<(String, String)>, ApiError> {
        let (row, chat) = (device.to_owned(), chat.to_owned());
        let sql = "SELECT DISTINCT m.sender, coalesce(p.saved_name, p.own_name, '') FROM messages m
            LEFT JOIN people p ON p.device_id = m.device_id AND p.id = m.sender
            WHERE m.device_id = ?1 AND m.chat = ?2 AND m.from_me = 0 AND m.sender IS NOT NULL";
        let found = self
            .store
            .read(move |c| c.prepare_cached(sql)?.query_map([row, chat], |r| Ok((r.get(0)?, r.get(1)?)))?.collect());
        Ok(found.await?)
    }

    /// Whoever answers has read what was written before. The person sees that, and so does the phone of this number.
    async fn has_read(&self, device: &str, chat: &str) -> Result<(), ApiError> {
        if !self.is_online(device) {
            return Ok(());
        }
        let (row, wanted) = (device.to_owned(), chat.to_owned());
        let found = self.store.read(move |c| {
            let sql = "SELECT unread FROM chats WHERE device_id = ?1 AND chat = ?2";
            let unread: Option<i64> = c.prepare_cached(sql)?.query_row([&row, &wanted], |r| r.get(0)).optional()?;
            let sql = "SELECT id, coalesce(sender, '') FROM messages WHERE device_id = ?1 AND chat = ?2 AND from_me = 0
                ORDER BY seq DESC LIMIT ?3";
            c.prepare_cached(sql)?
                .query_map(params![row, wanted, unread.unwrap_or_default().clamp(0, 100)], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?
                .collect::<rusqlite::Result<Vec<(String, String)>>>()
        });
        let mut writers: BTreeMap<Option<String>, Vec<String>> = BTreeMap::new();
        for (id, sender) in found.await? {
            writers.entry(chat.ends_with("@g.us").then_some(sender)).or_default().push(id);
        }
        if writers.is_empty() {
            return Ok(());
        }
        for (sender, ids) in writers {
            self.act(device, MarkRead { chat: chat.into(), sender, ids, played: false }).await?;
        }
        self.act(device, ChatRead { chat: Address(chat.into()) }).await.map(drop)
    }

    /// An answer waits while WhatsApp is away. The agent hears it once, when that takes longer than a moment.
    fn say_when_away(&self, device: &str, conversation: i64) {
        let place = (device.to_owned(), conversation);
        let told = &self.bridges().told_away;
        if self.is_online(device) {
            return told.lock().retain(|(d, _)| d != device);
        }
        if !told.lock().insert(place.clone()) {
            return;
        }
        let core = self.arc();
        tokio::spawn(async move {
            tokio::time::sleep(MOMENT).await;
            let device = &place.0;
            if core.is_online(device) {
                core.bridges().told_away.lock().remove(&place);
                return;
            }
            let Some(wish) = core.bridges().wish(device).filter(|w| !w.paused) else { return };
            let Ok(now) = core.device(device).await else { return };
            let why = match now.state {
                _ if now.jid.is_none() => "This number is no longer linked with WhatsApp.",
                "stopped" => "This number is stopped in Wigwag.",
                _ => "This number is not connected to WhatsApp right now.",
            };
            let mut text = format!("{why} Answers wait and go out when it is back.");
            if now.jid.is_none()
                && wish.link_page
                && let Some(gateway) = &wish.gateway
                && let Some(code) = core.page_for_agents(device, conversation).await
            {
                // A path in front of every address is part of `gateway` already.
                let link = format!("{}/link#{code}", gateway.trim_end_matches('/'));
                text +=
                    &format!("\n\nTo link it again, open {link} next to the phone. The link works once, for a day.");
            }
            core.note(device, &wish, conversation, &text).await;
        });
    }

    async fn note(&self, device: &str, wish: &Wish, conversation: i64, text: &str) {
        let note = json!({ "content": text, "message_type": "outgoing", "private": true });
        let there = Chatwoot { http: self.bridges().http(), wish };
        if let Err(e) = there.post(conversation, &note, None).await {
            tracing::warn!(device, error = e.text, "could not leave a note for the agents");
        }
    }

    /// One link for all conversations of a device. A link that somebody made by hand stays as it is, and out of here.
    async fn page_for_agents(&self, device: &str, conversation: i64) -> Option<String> {
        let mut shared = self.bridges().shared.lock().await;
        let works = |p: &LinkPage| p.linked_at.is_none() && p.tries_left > 0;
        if let Some((code, told)) = shared.get_mut(device)
            && self.invited(code).is_ok_and(|p| works(&p))
        {
            told.push(conversation);
            return Some(code.clone());
        }
        if self.link_page(device).is_ok_and(|p| works(&p)) {
            return None;
        }
        let made = self.new_link_page(device, NewLinkPage::default()).await;
        let path = made.inspect_err(|e| tracing::warn!(device, error = e.message, "no link page")).ok()?.path?;
        let code = path.split_once('#')?.1.to_owned();
        // Whoever read of an earlier link wants to know it too.
        let ours = shared.entry(device.to_owned()).or_default();
        ours.0.clone_from(&code);
        ours.1.push(conversation);
        Some(code)
    }

    /// The agents who were given a link hear that it worked.
    pub(crate) fn say_when_linked(&self, device: &str) {
        let (core, device) = (self.arc(), device.to_owned());
        tokio::spawn(async move {
            let Some((_, told)) = core.bridges().shared.lock().await.remove(&device) else { return };
            core.bridges().told_away.lock().retain(|(d, _)| *d != device);
            let Some(wish) = core.bridges().wish(&device).filter(|w| !w.paused) else { return };
            for conversation in told {
                let text = "This number is linked with WhatsApp again. The answers that waited go out now.";
                core.note(&device, &wish, conversation, text).await;
            }
        });
    }

    /// The WhatsApp message that belongs to one in Chatwoot.
    async fn here(&self, device: &str, message: i64) -> Result<Option<String>, ApiError> {
        let row = device.to_owned();
        let sql = "SELECT id FROM chatwoot_messages WHERE device_id = ?1 AND message = ?2 AND id NOT LIKE '%:%'";
        let found = self.store.read(move |c| {
            let mut found = c.prepare_cached(sql)?;
            let ids =
                found.query_map(params![row, message], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
            Ok(ids.into_iter().next())
        });
        Ok(found.await?)
    }

    /// Whom an answer is for. An agent may also begin: then the contact says it.
    async fn chat_of(&self, job: &Job) -> Result<String, ApiError> {
        let (row, conversation) = (job.device.clone(), job.conversation);
        let sql = "SELECT chat FROM chatwoot_chats WHERE device_id = ?1 AND conversation = ?2";
        let known = self.store.read(move |c| {
            let mut found = c.prepare_cached(sql)?;
            let chats = found.query_map(params![row, conversation], |r| r.get(0))?;
            Ok(chats.collect::<rusqlite::Result<Vec<String>>>()?.into_iter().next())
        });
        if let Some(chat) = known.await? {
            return Ok(chat);
        }
        let there = &job.body["conversation"];
        let person = &there["meta"]["sender"];
        let more = &person["custom_attributes"];
        let named = [&more["whatsapp_jid"], &more["gowa_whatsapp_jid"], &person["identifier"]];
        let known = named.iter().filter_map(|v| v.as_str()).find(|v| v.contains('@') && address(v).is_ok());
        let phone = person["phone_number"].as_str().filter(|p| !p.is_empty());
        let chat = known.or(phone).ok_or_else(|| {
            ApiError::new(422, "NO_PHONE_NUMBER", "This contact has no phone number, so there is nobody to send it to.")
        })?;
        let chat = self.true_number(&job.device, address(chat)?).await;
        let (row, kept) = (job.device.clone(), chat.clone());
        self.store
            .write(move |c| {
                c.execute("INSERT OR IGNORE INTO chatwoot_chats VALUES (?1, ?2, ?3)", params![row, kept, conversation])
            })
            .await?;
        Ok(chat)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_chatwoot_can_speak_for_an_agent() {
        let wish = Wish { secret: Some("key".into()), ..Wish::default() };
        let sign = |parts: &[&[u8]]| {
            let mut mac = Hmac::<Sha256>::new_from_slice(b"key").unwrap();
            parts.iter().for_each(|p| mac.update(p));
            format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
        };
        let try_with = |names: &[(&'static str, String)], secret: Option<&str>| {
            let headers = names.iter().map(|(n, v)| (n.parse().unwrap(), v.parse().unwrap())).collect::<HeaderMap>();
            let query = secret.map(|s| ("secret".to_owned(), s.to_owned())).into_iter().collect();
            proven(&wish, &headers, &query, b"{}")
        };
        let signed = |at: i64| {
            let good = sign(&[at.to_string().as_bytes(), b".", b"{}"]);
            [("x-chatwoot-timestamp", at.to_string()), ("x-chatwoot-signature", good)]
        };
        assert!(try_with(&signed(now()), None));
        assert!(!try_with(&signed(now() - 600), None), "an old request may be a repeated one");
        assert!(!try_with(&[signed(now())[0].clone(), ("x-chatwoot-signature", "sha256=00".into())], Some("key")));
        assert!(try_with(&[("x-hub-signature-256", sign(&[b"{}"]))], None));
        assert!(try_with(&[("x-gowa-chatwoot-secret", "key".into())], None));
        assert!(try_with(&[], Some("key")) && !try_with(&[], Some("no")) && !try_with(&[], None));
        assert!(
            !proven(&Wish::default(), &HeaderMap::new(), &BTreeMap::new(), b""),
            "without a secret nobody is let in"
        );
    }
}
