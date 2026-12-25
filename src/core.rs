//! Devices, the send queue and number health.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use rusqlite::{Connection, OptionalExtension, Row, params};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast};
use tokio::time::{Instant, timeout, timeout_at};

use crate::access::Access;
use crate::engine::{Engine, Inbound, Link, LinkEvent, Outgoing, SendFailure, Sink};
use crate::media::MediaStore;
use crate::ops::whatsapp::Act;
use crate::store::Store;
use crate::webhook;

const FAILED: i64 = -1;
const QUEUED: i64 = 0;
const SENDING: i64 = 1;
const ACCEPTED: i64 = 2;
const DELIVERED: i64 = 3;
const READ: i64 = 4;

const BATCH: i64 = 64;
const MAX_ATTEMPTS: i64 = 6;
/// WhatsApp gives no end time with error 463, so one new chat is tried again after this long.
const PROBE_AFTER: i64 = 3600;

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn state_name(state: i64) -> &'static str {
    match state {
        FAILED => "failed",
        QUEUED => "queued",
        SENDING => "sending",
        ACCEPTED => "accepted",
        DELIVERED => "delivered",
        _ => "read",
    }
}

#[derive(Debug)]
pub struct ApiError {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
}

impl ApiError {
    pub fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self { status, code, message: message.into() }
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        tracing::error!(error = %format!("{e:#}"), "request failed");
        Self::new(500, "INTERNAL_ERROR", "The gateway could not finish this request. Its log has the cause.")
    }
}

#[derive(Debug, Clone, Default)]
pub struct Settings {
    /// `user:password` pairs and keys from the configuration. They may do everything.
    pub owner_secrets: Vec<String>,
    pub webhook_url: Option<String>,
    pub webhook_secret: String,
    pub webhook_events: Option<String>,
    pub new_chats_per_minute: i64,
    /// How long to wait for WhatsApp's answer before the same id is sent again.
    pub answer_within: i64,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Message {
    pub id: String,
    pub device_id: String,
    pub chat: String,
    pub sender: Option<String>,
    pub from_me: bool,
    pub kind: String,
    pub text: Option<String>,
    pub state: &'static str,
    pub error_code: Option<String>,
    pub error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(skip)]
    seq: i64,
}

const MESSAGE: &str =
    "id, device_id, chat, sender, from_me, kind, body, state, error_code, error, created_at, updated_at, seq";

fn message(r: &Row) -> rusqlite::Result<Message> {
    Ok(Message {
        id: r.get(0)?,
        device_id: r.get(1)?,
        chat: r.get(2)?,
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
    })
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Device {
    pub id: String,
    pub jid: Option<String>,
    pub name: Option<String>,
    pub state: &'static str,
    pub restricted_until: Option<i64>,
    pub restricted_reason: Option<String>,
    pub waiting: i64,
    pub created_at: i64,
}

#[derive(Debug, Default)]
pub struct NewDevice {
    pub id: Option<String>,
    pub webhook_url: Option<String>,
    pub webhook_secret: Option<String>,
    pub webhook_events: Option<String>,
}

#[derive(Debug)]
pub struct NewMessage {
    pub device: String,
    pub chat: String,
    pub text: String,
    pub reply_to: Option<String>,
    pub idempotency_key: Option<String>,
}

/// Something that happened, for the live stream and for callers waiting on a message.
#[derive(Debug, Clone, Serialize)]
pub struct Notice {
    pub event: &'static str,
    pub device_id: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<String>,
    pub data: Value,
}

#[derive(Debug, Clone)]
pub struct Qr {
    pub code: String,
    /// Names the picture of this code. It cannot be guessed and dies with the code.
    pub token: String,
    pub expires_at: i64,
}

pub enum Login {
    Scan(Qr),
    AlreadyLinked,
}

struct Line {
    session: i32,
    link: tokio::sync::Mutex<Option<Arc<dyn Link>>>,
    online: AtomicBool,
    qr: Mutex<Option<Qr>>,
    wake: Notify,
}

pub struct Core {
    pub store: Store,
    pub settings: Settings,
    pub hooks_due: Notify,
    pub media: MediaStore,
    pub access: Access,
    engine: Arc<dyn Engine>,
    lines: RwLock<HashMap<String, Arc<Line>>>,
    notices: broadcast::Sender<Arc<Notice>>,
    me: Weak<Core>,
}

fn new_message_id() -> String {
    let random = uuid::Uuid::new_v4().simple().to_string().to_uppercase();
    format!("3EB0{}", &random[..18])
}

/// Turns what people type into a WhatsApp address, the way GOWA does.
pub fn address(phone: &str) -> Result<String, ApiError> {
    let phone = phone.trim();
    let bad = || ApiError::new(400, "INVALID_JID", format!("\"{phone}\" is not a phone number or a WhatsApp address."));
    if let Some((user, server)) = phone.split_once('@') {
        let known = ["s.whatsapp.net", "g.us", "lid", "newsletter", "broadcast"].contains(&server);
        return if user.is_empty() || !known { Err(bad()) } else { Ok(phone.into()) };
    }
    let digits: String = phone.chars().filter(|c| !matches!(c, '+' | ' ' | '-' | '(' | ')' | '.')).collect();
    if digits.len() < 5 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    if digits.starts_with('0') {
        return Err(ApiError::new(
            400,
            "INVALID_JID",
            "Write the number with its country code, for example 62812... and not 0812...",
        ));
    }
    Ok(format!("{digits}@{}", if digits.len() <= 15 { "s.whatsapp.net" } else { "g.us" }))
}

impl Core {
    pub async fn start(store: Store, engine: Arc<dyn Engine>, settings: Settings) -> Result<Arc<Self>> {
        let access = Access::open(&store, &settings.owner_secrets).await?;
        let media = MediaStore::open(store.folder.join("media"))?;
        let core = Arc::new_cyclic(|me| Self {
            store,
            media,
            access,
            settings,
            hooks_due: Notify::new(),
            engine,
            lines: RwLock::default(),
            notices: broadcast::channel(4096).0,
            me: me.clone(),
        });
        let known: Vec<(String, i32, bool)> = core
            .store
            .read(|c| {
                c.prepare("SELECT id, session, jid IS NOT NULL FROM devices")?
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect()
            })
            .await?;
        for (id, session, linked) in known {
            let line = core.add_line(&id, session);
            if linked && let Err(e) = core.connect(&id, &line).await {
                tracing::error!(device = id, error = %format!("{e:#}"), "could not open the device");
            }
        }
        tokio::spawn(webhook::deliver(core.clone()));
        Ok(core)
    }

    fn arc(&self) -> Arc<Core> {
        self.me.upgrade().expect("Core is only used through its Arc")
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Notice>> {
        self.notices.subscribe()
    }

    fn tell(&self, event: &'static str, device: &str, ids: Vec<String>, data: Value) {
        let _ = self.notices.send(Arc::new(Notice { event, device_id: device.into(), ids, data }));
    }

    fn add_line(&self, id: &str, session: i32) -> Arc<Line> {
        let line = Arc::new(Line {
            session,
            link: tokio::sync::Mutex::new(None),
            online: AtomicBool::new(false),
            qr: Mutex::new(None),
            wake: Notify::new(),
        });
        self.lines.write().unwrap().insert(id.into(), line.clone());
        tokio::spawn(run_queue(self.me.clone(), id.into(), Arc::downgrade(&line)));
        line
    }

    fn line(&self, id: &str) -> Result<Arc<Line>, ApiError> {
        self.lines.read().unwrap().get(id).cloned().ok_or_else(|| {
            ApiError::new(
                404,
                "DEVICE_NOT_FOUND",
                format!("There is no device \"{id}\". Create it with POST /devices."),
            )
        })
    }

    /// The device a request means: the named one, or the only one there is.
    pub fn pick_device(&self, named: Option<&str>) -> Result<String, ApiError> {
        if let Some(id) = named {
            return self.line(id).map(|_| id.to_owned());
        }
        let lines = self.lines.read().unwrap();
        match (lines.len(), lines.keys().next()) {
            (1, Some(only)) => Ok(only.clone()),
            (0, _) => Err(ApiError::new(404, "DEVICE_NOT_FOUND", "No device yet. Create one with POST /devices.")),
            _ => Err(ApiError::new(400, "DEVICE_ID_REQUIRED", "Name the device in the X-Device-Id header.")),
        }
    }

    pub fn is_online(&self, id: &str) -> bool {
        self.line(id).is_ok_and(|l| l.online.load(Ordering::Relaxed))
    }

    /// Asks WhatsApp one thing and gives its answer the promised shape.
    pub async fn act<A: Act>(&self, device: &str, input: A) -> Result<A::Output, ApiError> {
        let line = self.line(device)?;
        let offline =
            || ApiError::new(409, "DEVICE_NOT_READY", format!("The device \"{device}\" is not connected to WhatsApp."));
        if !line.online.load(Ordering::Relaxed) {
            return Err(offline());
        }
        let link = line.link.lock().await.clone().ok_or_else(offline)?;
        let mut action = input.action();
        if let Some(media) = action.media() {
            self.media.fill(media).await?;
        }
        let name = action.name();
        let answer = timeout(Duration::from_secs(60), link.act(action))
            .await
            .map_err(|_| ApiError::new(504, "WA_NO_ANSWER", "WhatsApp did not answer in time. Try again."))??;
        serde_json::from_value(answer).map_err(|e| anyhow::Error::from(e).context(name).into())
    }

    async fn connect(&self, id: &str, line: &Line) -> Result<()> {
        let mut link = line.link.lock().await;
        if link.is_none() {
            *link = Some(self.engine.open(id, line.session, self.arc()).await?);
        }
        Ok(())
    }

    pub async fn add_device(&self, new: NewDevice) -> Result<Device, ApiError> {
        let id = new.id.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        if id.len() > 128 || id.chars().any(|c| c.is_control() || c == '/') {
            return Err(ApiError::new(400, "VALIDATION_ERROR", "device_id: at most 128 characters, without a slash."));
        }
        if self.line(&id).is_ok() {
            return Err(ApiError::new(409, "DEVICE_ALREADY_EXISTS", format!("device {id} already exists")));
        }
        let session = self.engine.create().await?;
        let row = id.clone();
        self.store
            .write(move |c| {
                c.execute(
                    "INSERT INTO devices (id, session, webhook_url, webhook_secret, webhook_events, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![row, session, new.webhook_url, new.webhook_secret, new.webhook_events, now()],
                )
            })
            .await?;
        self.add_line(&id, session);
        self.device(&id).await
    }

    pub async fn devices(&self) -> Result<Vec<Device>, ApiError> {
        let rows: Vec<Device> = self
            .store
            .read_now(|c| {
                c.prepare_cached(
                    "SELECT id, jid, name, restricted_until, restricted_reason, created_at,
                        (SELECT count(*) FROM messages m WHERE m.device_id = d.id AND m.from_me = 1 AND m.state IN (0, 1))
                     FROM devices d ORDER BY created_at, id",
                )?
                .query_map([], |r| {
                    Ok(Device {
                        id: r.get(0)?,
                        jid: r.get(1)?,
                        name: r.get(2)?,
                        state: "disconnected",
                        restricted_until: r.get(3)?,
                        restricted_reason: r.get(4)?,
                        created_at: r.get(5)?,
                        waiting: r.get(6)?,
                    })
                })?
                .collect()
            })?;
        Ok(rows
            .into_iter()
            .map(|mut d| {
                if self.is_online(&d.id) {
                    d.state = "logged_in";
                } else if self.line(&d.id).is_ok_and(|l| l.qr.lock().unwrap().is_some()) {
                    d.state = "connecting";
                }
                if d.restricted_until.is_some_and(|t| t <= now()) {
                    (d.restricted_until, d.restricted_reason) = (None, None);
                }
                d
            })
            .collect())
    }

    pub async fn device(&self, id: &str) -> Result<Device, ApiError> {
        self.line(id)?;
        let found = self.devices().await?.into_iter().find(|d| d.id == id);
        found.ok_or_else(|| ApiError::new(404, "DEVICE_NOT_FOUND", format!("There is no device \"{id}\".")))
    }

    pub async fn login(&self, id: &str) -> Result<Login, ApiError> {
        let line = self.line(id)?;
        let mut notices = self.subscribe();
        self.connect(id, &line).await?;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if line.online.load(Ordering::Relaxed) {
                return Ok(Login::AlreadyLinked);
            }
            if let Some(qr) = line.qr.lock().unwrap().clone().filter(|q| q.expires_at > now()) {
                return Ok(Login::Scan(qr));
            }
            if timeout_at(deadline, notices.recv()).await.is_err() {
                return Err(ApiError::new(
                    409,
                    "DEVICE_NOT_READY",
                    "WhatsApp did not answer. Check the server's internet.",
                ));
            }
        }
    }

    pub async fn pair_code(&self, id: &str, phone: &str) -> Result<String, ApiError> {
        let phone = address(phone)?.split('@').next().unwrap_or_default().to_owned();
        if let Login::AlreadyLinked = self.login(id).await? {
            return Err(ApiError::new(409, "ALREADY_LOGGED_IN", "This device is already linked."));
        }
        let link = self.line(id)?.link.lock().await.clone();
        let link = link.ok_or_else(|| ApiError::new(409, "DEVICE_NOT_READY", "The device is not connected."))?;
        link.pair_code(&phone)
            .await
            .map_err(|e| ApiError::new(409, "PAIR_CODE_REFUSED", format!("WhatsApp gave no code: {e}")))
    }

    pub fn qr_by_token(&self, token: &str) -> Option<Qr> {
        let lines = self.lines.read().unwrap();
        lines.values().find_map(|l| l.qr.lock().unwrap().clone().filter(|q| q.token == token && q.expires_at > now()))
    }

    pub async fn logout(&self, id: &str) -> Result<(), ApiError> {
        let line = self.line(id)?;
        if let Some(link) = line.link.lock().await.take() {
            link.logout().await;
            link.stop().await;
        }
        line.online.store(false, Ordering::Relaxed);
        let row = id.to_owned();
        self.store.write(move |c| c.execute("UPDATE devices SET jid = NULL WHERE id = ?1", [row])).await?;
        Ok(())
    }

    pub async fn remove_device(&self, id: &str) -> Result<(), ApiError> {
        self.logout(id).await?;
        let line = self.lines.write().unwrap().remove(id);
        let row = id.to_owned();
        self.store.write(move |c| c.execute("DELETE FROM devices WHERE id = ?1", [row])).await?;
        if let Some(line) = line {
            self.engine.remove(line.session).await?;
        }
        Ok(())
    }

    /// Puts a message on disk and returns. The device's worker takes it from there.
    pub async fn send(&self, new: NewMessage) -> Result<Message, ApiError> {
        let line = self.line(&new.device)?;
        let chat = address(&new.chat)?;
        if new.text.trim().is_empty() {
            return Err(ApiError::new(400, "VALIDATION_ERROR", "message: cannot be blank."));
        }
        if new.text.chars().count() > 65_536 {
            return Err(ApiError::new(400, "VALIDATION_ERROR", "message: WhatsApp allows at most 65,536 characters."));
        }
        let (wanted_chat, wanted_text) = (chat.clone(), new.text.clone());
        let saved = self
            .store
            .write(move |c| {
                if let Some(key) = &new.idempotency_key {
                    let sql = format!("SELECT {MESSAGE} FROM messages WHERE device_id = ?1 AND idempotency_key = ?2");
                    let earlier = c.prepare_cached(&sql)?.query_row([&new.device, key], message).optional()?;
                    if let Some(earlier) = earlier {
                        return Ok(earlier);
                    }
                }
                let sql = format!(
                    "INSERT INTO messages (id, device_id, chat, from_me, kind, body, reply_to, state, idempotency_key,
                        created_at, updated_at) VALUES (?1, ?2, ?3, 1, 'text', ?4, ?5, 0, ?6, ?7, ?7) RETURNING {MESSAGE}"
                );
                c.prepare_cached(&sql)?.query_row(
                    params![new_message_id(), new.device, chat, new.text, new.reply_to, new.idempotency_key, now()],
                    message,
                )
            })
            .await?;
        if saved.chat != wanted_chat || saved.text.as_deref() != Some(&wanted_text) {
            return Err(ApiError::new(
                409,
                "IDEMPOTENCY_KEY_REUSED",
                "This idempotency key was already used for a different message.",
            ));
        }
        line.wake.notify_one();
        Ok(saved)
    }

    pub async fn message(&self, device: &str, id: &str) -> Result<Message, ApiError> {
        let sql = format!("SELECT {MESSAGE} FROM messages WHERE device_id = ?1 AND id = ?2");
        let found = self.store.read_now(|c| c.prepare_cached(&sql)?.query_row([device, id], message).optional())?;
        found.ok_or_else(|| ApiError::new(404, "MESSAGE_NOT_FOUND", format!("There is no message \"{id}\".")))
    }

    /// Newest first. `before` is the cursor returned with the previous page.
    pub async fn messages(
        &self,
        device: &str,
        chat: Option<String>,
        before: Option<i64>,
        limit: i64,
    ) -> Result<(Vec<Message>, Option<i64>), ApiError> {
        let device = device.to_owned();
        let limit = limit.clamp(1, 200);
        let sql = format!(
            "SELECT {MESSAGE} FROM messages WHERE device_id = ?1 AND (?2 IS NULL OR chat = ?2) AND seq < ?3
             ORDER BY seq DESC LIMIT ?4"
        );
        let rows: Vec<Message> = self
            .store
            .read(move |c| {
                c.prepare_cached(&sql)?
                    .query_map(params![device, chat, before.unwrap_or(i64::MAX), limit], message)?
                    .collect()
            })
            .await?;
        let next = (rows.len() as i64 == limit).then(|| rows.last().map(|m| m.seq)).flatten();
        Ok((rows, next))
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
    async fn advance(
        &self,
        device: &str,
        ids: Vec<String>,
        to: i64,
        hook: Option<(&'static str, Value)>,
    ) -> Result<()> {
        let (row, wanted, settings) = (device.to_owned(), ids.clone(), self.settings.clone());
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
                            "INSERT INTO chats (device_id, chat, first_out_at, last_out_at)
                             SELECT device_id, chat, ?3, ?3 FROM messages WHERE device_id = ?1 AND id = ?2 AND from_me = 1
                             ON CONFLICT DO UPDATE SET last_out_at = ?3, first_out_at = coalesce(first_out_at, ?3)",
                        )?
                        .execute(params![row, id, now()])?;
                    }
                }
                if changed > 0 && let Some((event, payload)) = hook {
                    webhook::enqueue(c, &settings, &row, event, payload)?;
                }
                Ok(changed)
            })
            .await?;
        if changed > 0 {
            self.tell("message.state", device, ids, json!({ "state": state_name(to) }));
            self.hooks_due.notify_one();
        }
        Ok(())
    }

    async fn fail(&self, device: &str, id: &str, code: &str, reason: &str) -> Result<()> {
        let (row, wanted, settings) = (device.to_owned(), id.to_owned(), self.settings.clone());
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
                    webhook::enqueue(c, &settings, &row, "message.failed", payload)?;
                }
                Ok(changed)
            })
            .await?;
        if changed > 0 {
            let data = json!({ "state": "failed", "error_code": code, "error": reason });
            self.tell("message.state", device, vec![id.into()], data);
            self.hooks_due.notify_one();
        }
        Ok(())
    }

    async fn restrict(&self, device: &str, until: Option<i64>, reason: Option<String>) -> Result<()> {
        let (row, settings) = (device.to_owned(), self.settings.clone());
        let until = reason.is_some().then(|| until.unwrap_or(now() + PROBE_AFTER));
        let payload = json!({ "is_active": reason.is_some(), "time_enforcement_ends": until, "reason": reason });
        let body = payload.clone();
        self.store
            .write(move |c| {
                c.execute(
                    "UPDATE devices SET restricted_until = ?2, restricted_reason = ?3 WHERE id = ?1",
                    params![row, until, reason],
                )?;
                webhook::enqueue(c, &settings, &row, "device.reachout_timelock", body)
            })
            .await?;
        self.tell("device.restricted", device, vec![], payload);
        self.hooks_due.notify_one();
        Ok(())
    }

    async fn device_event(&self, device: &str, event: &'static str, payload: Value) -> Result<()> {
        let (row, settings, body) = (device.to_owned(), self.settings.clone(), payload.clone());
        self.store.write(move |c| webhook::enqueue(c, &settings, &row, event, body)).await?;
        self.tell(event, device, vec![], payload);
        self.hooks_due.notify_one();
        Ok(())
    }

    async fn handle(&self, device: &str, event: LinkEvent) -> Result<()> {
        let Ok(line) = self.line(device) else { return Ok(()) };
        match event {
            LinkEvent::Qr { code, ttl } => {
                let token = uuid::Uuid::new_v4().to_string();
                let expires_at = now() + ttl.as_secs() as i64;
                *line.qr.lock().unwrap() = Some(Qr { code, token, expires_at });
                self.tell("device.qr", device, vec![], json!({ "expires_at": expires_at }));
            }
            LinkEvent::QrExpired => {
                *line.qr.lock().unwrap() = None;
                if let Some(link) = line.link.lock().await.take() {
                    link.stop().await;
                }
                self.tell("device.qr_expired", device, vec![], Value::Null);
            }
            LinkEvent::Online { jid, name } => {
                let row = device.to_owned();
                let (jid_, name_) = (jid.clone(), name.clone());
                self.store
                    .write(move |c| {
                        c.execute(
                            "UPDATE devices SET jid = ?2, name = coalesce(nullif(?3, ''), name) WHERE id = ?1",
                            params![row, jid_, name_],
                        )?;
                        // Handed over before the connection dropped, never answered: send the same id again now.
                        c.execute(
                            "UPDATE messages SET updated_at = 0 WHERE device_id = ?1 AND from_me = 1 AND state = 1",
                            [row],
                        )
                    })
                    .await?;
                *line.qr.lock().unwrap() = None;
                line.online.store(true, Ordering::Relaxed);
                line.wake.notify_one();
                self.device_event(device, "device.connected", json!({ "jid": jid, "name": name })).await?;
            }
            LinkEvent::Offline { reason } => {
                if line.online.swap(false, Ordering::Relaxed) {
                    self.device_event(device, "device.disconnected", json!({ "reason": reason })).await?;
                }
            }
            LinkEvent::LoggedOut { reason } => {
                line.online.store(false, Ordering::Relaxed);
                if let Some(link) = line.link.lock().await.take() {
                    link.stop().await;
                }
                let row = device.to_owned();
                self.store.write(move |c| c.execute("UPDATE devices SET jid = NULL WHERE id = ?1", [row])).await?;
                self.device_event(device, "device.logged_out", json!({ "reason": reason })).await?;
            }
            LinkEvent::Outdated => {
                line.online.store(false, Ordering::Relaxed);
                if let Some(link) = line.link.lock().await.take() {
                    link.stop().await;
                }
                // `renew` says true once per new version, so a refusal that a new version does not cure ends here.
                let renewed = self.engine.renew().await.unwrap_or_else(|e| {
                    tracing::error!(error = %format!("{e:#}"), "could not read the current WhatsApp version");
                    false
                });
                if renewed {
                    self.connect(device, &line).await?;
                }
                self.device_event(device, "device.outdated", json!({ "retrying": renewed })).await?;
            }
            LinkEvent::Ack { id, refused: None } => self.advance(device, vec![id], ACCEPTED, None).await?,
            LinkEvent::Ack { id, refused: Some(code) } if code == "463" => {
                let reason = "WhatsApp is not letting this number start new chats for now. Existing chats still work.";
                self.fail(device, &id, "WA_REACHOUT_TIMELOCK", reason).await?;
                self.restrict(device, None, Some("463".into())).await?;
            }
            LinkEvent::Ack { id, refused: Some(code) } => {
                self.fail(device, &id, "WA_REFUSED", &format!("WhatsApp refused the message with code {code}."))
                    .await?;
            }
            LinkEvent::Receipt { ids, chat, from, read, at } => {
                let kind = if read { "read" } else { "delivered" };
                let payload = json!({
                    "ids": ids, "chat_id": chat, "from": from, "receipt_type": kind, "at": webhook::rfc3339(at),
                });
                let to = if read { READ } else { DELIVERED };
                self.advance(device, ids, to, Some(("message.ack", payload))).await?;
            }
            LinkEvent::Restricted { until, reason } => self.restrict(device, until, reason).await?,
        }
        Ok(())
    }
}

#[async_trait]
impl Sink for Core {
    async fn event(&self, device: &str, event: LinkEvent) {
        if let Err(e) = self.handle(device, event).await {
            tracing::error!(device, error = %format!("{e:#}"), "could not store a WhatsApp event");
        }
    }

    async fn inbound(&self, device: &str, batch: Vec<Inbound>) -> Result<()> {
        let (row, settings) = (device.to_owned(), self.settings.clone());
        let stored = self
            .store
            .write(move |c| {
                let mut stored = Vec::new();
                for m in batch {
                    let new = c
                        .prepare_cached(
                            "INSERT OR IGNORE INTO messages (id, device_id, chat, sender, from_me, kind, body, state,
                                created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 2, ?8, ?8)",
                        )?
                        .execute(params![m.id, row, m.chat, m.sender, m.from_me, m.kind, m.text, m.at])?;
                    if new == 0 {
                        continue;
                    }
                    c.prepare_cached(
                        "INSERT INTO chats (device_id, chat, name, last_in_at) VALUES (?1, ?2, ?3, ?4)
                         ON CONFLICT DO UPDATE SET last_in_at = ?4, name = coalesce(?3, name)",
                    )?
                    .execute(params![row, m.chat, (!m.from_me).then_some(&m.name), m.at])?;
                    let payload = json!({
                        "id": m.id, "chat_id": m.chat, "from": m.sender, "from_name": m.name, "is_from_me": m.from_me,
                        "timestamp": webhook::rfc3339(m.at), "body": m.text, "type": m.kind,
                    });
                    webhook::enqueue(c, &settings, &row, "message", payload.clone())?;
                    stored.push((m.id, payload));
                }
                Ok(stored)
            })
            .await?;
        for (id, payload) in stored {
            self.tell("message", device, vec![id], payload);
        }
        self.hooks_due.notify_one();
        Ok(())
    }
}

struct Due {
    out: Outgoing,
    attempts: i64,
}

enum Plan {
    Send(Due),
    Refuse(String),
    GiveUp(String),
}

/// Claims the next messages of a device. They are marked on disk before anything is sent.
fn claim(c: &Connection, device: &str, settings: &Settings) -> rusqlite::Result<(Vec<Plan>, Option<i64>)> {
    let at = now();
    let blocked: bool = c.query_row(
        "SELECT coalesce(restricted_until, 0) > ?2 FROM devices WHERE id = ?1",
        params![device, at],
        |r| r.get(0),
    )?;
    let mut new_chats: i64 = c.query_row(
        "SELECT count(*) FROM chats WHERE device_id = ?1 AND first_out_at > ?2 AND coalesce(last_in_at, 0) = 0",
        params![device, at - 60],
        |r| r.get(0),
    )?;
    let rows: Vec<(Due, i64, bool)> = c
        .prepare_cached(
            "SELECT m.id, m.chat, m.body, m.reply_to, m.attempts, m.seq,
                (SELECT coalesce(sender, chat) FROM messages q WHERE q.device_id = m.device_id AND q.id = m.reply_to LIMIT 1),
                m.chat NOT LIKE '%@g.us' AND NOT EXISTS (SELECT 1 FROM chats k WHERE k.device_id = m.device_id AND k.chat = m.chat)
             FROM messages m
             WHERE m.device_id = ?1 AND m.from_me = 1 AND m.state IN (0, 1) AND m.not_before <= ?2
                AND (m.state = 0 OR m.updated_at <= ?3)
             ORDER BY m.seq LIMIT ?4",
        )?
        .query_map(params![device, at, at - settings.answer_within, BATCH], |r| {
            let reply_to: Option<String> = r.get(3)?;
            let author: Option<String> = r.get(6)?;
            let out = Outgoing { id: r.get(0)?, chat: r.get(1)?, text: r.get(2)?, reply_to: reply_to.zip(author) };
            Ok((Due { out, attempts: r.get(4)? }, r.get(5)?, r.get(7)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut plans = Vec::with_capacity(rows.len());
    for (due, seq, is_new) in rows {
        if due.attempts >= MAX_ATTEMPTS {
            plans.push(Plan::GiveUp(due.out.id));
        } else if is_new && blocked {
            plans.push(Plan::Refuse(due.out.id));
        } else if is_new && due.attempts == 0 && new_chats >= settings.new_chats_per_minute {
            c.prepare_cached("UPDATE messages SET not_before = ?2 WHERE seq = ?1")?.execute([seq, at + 15])?;
        } else {
            new_chats += i64::from(is_new && due.attempts == 0);
            c.prepare_cached("UPDATE messages SET state = 1, attempts = attempts + 1, updated_at = ?2 WHERE seq = ?1")?
                .execute([seq, at])?;
            plans.push(Plan::Send(due));
        }
    }
    let next: Option<i64> = c.query_row(
        "SELECT min(CASE state WHEN 0 THEN not_before ELSE updated_at + ?2 END) FROM messages
         WHERE device_id = ?1 AND from_me = 1 AND state IN (0, 1)",
        params![device, settings.answer_within],
        |r| r.get(0),
    )?;
    Ok((plans, next))
}

async fn run_queue(core: Weak<Core>, device: String, line: Weak<Line>) {
    loop {
        let (Some(core), Some(line)) = (core.upgrade(), line.upgrade()) else { return };
        let mut pause = Duration::from_secs(30);
        if line.online.load(Ordering::Relaxed) {
            match core.send_due(&device, &line).await {
                Ok(next) => {
                    if let Some(at) = next {
                        pause = Duration::from_secs((at - now()).clamp(0, 30) as u64).max(Duration::from_millis(20));
                    }
                }
                Err(e) => {
                    tracing::error!(device, error = %format!("{e:#}"), "the send queue stopped for a moment");
                    pause = Duration::from_secs(2);
                }
            }
        }
        drop(core);
        let _ = timeout(pause, line.wake.notified()).await;
    }
}

impl Core {
    async fn send_due(&self, device: &str, line: &Line) -> Result<Option<i64>> {
        let Some(link) = line.link.lock().await.clone() else { return Ok(None) };
        let (row, settings) = (device.to_owned(), self.settings.clone());
        let (plans, next) = self.store.write(move |c| claim(c, &row, &settings)).await?;
        for plan in plans {
            match plan {
                Plan::GiveUp(id) => {
                    self.fail(device, &id, "NO_ANSWER", "WhatsApp never confirmed this message. It may have arrived.")
                        .await?;
                }
                Plan::Refuse(id) => {
                    let reason = "This number may not start new chats right now, so Kabar did not try. Existing chats still work.";
                    self.fail(device, &id, "WA_REACHOUT_TIMELOCK", reason).await?;
                }
                Plan::Send(due) => match link.send(&due.out).await {
                    Ok(()) => {}
                    Err(SendFailure::Permanent { code, reason }) => {
                        self.fail(device, &due.out.id, code, &reason).await?
                    }
                    Err(SendFailure::Retry(reason)) => {
                        tracing::warn!(device, reason, "a message will be tried again");
                        let (row, id) = (device.to_owned(), due.out.id);
                        let at = now() + (2 << due.attempts.min(5));
                        self.store
                            .write(move |c| {
                                c.execute(
                                    "UPDATE messages SET state = 0, not_before = ?3
                                     WHERE device_id = ?1 AND id = ?2 AND state = 1",
                                    params![row, id, at],
                                )
                            })
                            .await?;
                    }
                },
            }
        }
        Ok(next)
    }
}
