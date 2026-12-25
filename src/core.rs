//! Devices and number health.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use rusqlite::params;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast};
use tokio::time::{Instant, timeout, timeout_at};

use crate::access::Access;
use crate::engine::{Engine, Inbound, Link, LinkEvent, Sink};
use crate::media::MediaStore;
use crate::ops::whatsapp::Act;
use crate::outbox::{ACCEPTED, DELIVERED, READ, run_queue};
pub use crate::outbox::{Message, NewMessage};
use crate::people::{self, Echo};
use crate::store::Store;
use crate::webhook::{self, Webhooks};

/// WhatsApp gives no end time with error 463, so one new chat is tried again after this long.
const PROBE_AFTER: i64 = 3600;

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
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
    /// Nothing means that it grows with the age of the link.
    pub new_chats_per_day: Option<i64>,
    /// How long to wait for WhatsApp's answer before the same id is sent again.
    pub answer_within: i64,
    /// Hosts inside the own network that files may be fetched from, such as `minio`.
    pub media_hosts: Vec<String>,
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
    pub webhook: Option<webhook::Wish>,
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

pub(crate) struct Line {
    session: i32,
    pub(crate) link: tokio::sync::Mutex<Option<Arc<dyn Link>>>,
    pub(crate) online: AtomicBool,
    qr: Mutex<Option<Qr>>,
    pub(crate) wake: Notify,
}

pub struct Core {
    pub store: Store,
    pub settings: Settings,
    pub hooks_due: Notify,
    pub(crate) webhooks: Arc<Webhooks>,
    /// Wakes the clock that starts schedules and blasts.
    pub(crate) clock: Arc<Notify>,
    pub media: MediaStore,
    pub access: Access,
    engine: Arc<dyn Engine>,
    lines: RwLock<HashMap<String, Arc<Line>>>,
    notices: broadcast::Sender<Arc<Notice>>,
    me: Weak<Core>,
}

/// The chat every status update belongs to.
pub const STATUS: &str = "status@broadcast";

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
        let media = MediaStore::open(store.folder.join("media"), settings.media_hosts.clone())?;
        let wanted = settings.clone();
        let webhooks = Arc::new(store.read(move |c| Webhooks::open(c, &wanted)).await?);
        let core = Arc::new_cyclic(|me| Self {
            store,
            media,
            access,
            settings,
            hooks_due: Notify::new(),
            webhooks,
            clock: Arc::default(),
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
        tokio::spawn(crate::schedule::run_clock(Arc::downgrade(&core)));
        Ok(core)
    }

    pub(crate) fn arc(&self) -> Arc<Core> {
        self.me.upgrade().expect("Core is only used through its Arc")
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Notice>> {
        self.notices.subscribe()
    }

    pub(crate) fn tell(&self, event: &'static str, device: &str, ids: Vec<String>, data: Value) {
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

    pub(crate) fn line(&self, id: &str) -> Result<Arc<Line>, ApiError> {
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

    pub(crate) async fn online_link(&self, device: &str) -> Result<Arc<dyn Link>, ApiError> {
        let line = self.line(device)?;
        let link = line.link.lock().await.clone().filter(|_| line.online.load(Ordering::Relaxed));
        link.ok_or_else(|| {
            ApiError::new(409, "DEVICE_NOT_READY", format!("The device \"{device}\" is not connected to WhatsApp."))
        })
    }

    /// Asks WhatsApp one thing and gives its answer the promised shape.
    pub async fn act<A: Act>(&self, device: &str, input: A) -> Result<A::Output, ApiError> {
        let link = self.online_link(device).await?;
        let mut action = input.action();
        if let Some(media) = action.media() {
            self.media.fill(media).await?;
        }
        let name = action.name();
        let echo = people::echo(&action);
        let answer = timeout(Duration::from_secs(60), link.act(action))
            .await
            .map_err(|_| ApiError::new(504, "WA_NO_ANSWER", "WhatsApp did not answer in time. Try again."))??;
        if let Some(echo) = echo {
            self.apply_echo(device, echo).await?;
        }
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
        if let Some(webhook) = &new.webhook {
            webhook::check(webhook)?;
        }
        let session = self.engine.create().await?;
        let row = id.clone();
        self.store
            .write(move |c| {
                c.execute(
                    "INSERT INTO devices (id, session, created_at) VALUES (?1, ?2, ?3)",
                    params![row, session, now()],
                )
            })
            .await?;
        self.add_line(&id, session);
        if let Some(webhook) = new.webhook {
            self.save_webhook(webhook::own(&id), Some(id.clone()), webhook).await?;
        }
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
        self.forget_webhooks_of(id);
        if let Some(line) = line {
            self.engine.remove(line.session).await?;
        }
        Ok(())
    }

    async fn restrict(&self, device: &str, until: Option<i64>, reason: Option<String>) -> Result<()> {
        let (row, hooks) = (device.to_owned(), self.webhooks.clone());
        let until = reason.is_some().then(|| until.unwrap_or(now() + PROBE_AFTER));
        let payload = json!({ "is_active": reason.is_some(), "time_enforcement_ends": until, "reason": reason });
        let body = payload.clone();
        self.store
            .write(move |c| {
                c.execute(
                    "UPDATE devices SET restricted_until = ?2, restricted_reason = ?3 WHERE id = ?1",
                    params![row, until, reason],
                )?;
                webhook::enqueue(c, &hooks, &row, "device.reachout_timelock", &body)
            })
            .await?;
        self.tell("device.reachout_timelock", device, vec![], payload);
        self.hooks_due.notify_one();
        Ok(())
    }

    pub(crate) async fn device_event(&self, device: &str, event: &'static str, payload: Value) -> Result<()> {
        let (row, hooks, body) = (device.to_owned(), self.webhooks.clone(), payload.clone());
        self.store.write(move |c| webhook::enqueue(c, &hooks, &row, event, &body)).await?;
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
                            "UPDATE devices SET linked_at = CASE WHEN jid = ?2 AND linked_at IS NOT NULL THEN linked_at ELSE ?4 END,
                                jid = ?2, name = coalesce(nullif(?3, ''), name) WHERE id = ?1",
                            params![row, jid_, name_, now()],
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
            LinkEvent::Presence { who, online, last_seen } => {
                let state = if online { "available" } else { "unavailable" };
                let mut data = json!({ "from": who, "state": state });
                if let Some(at) = last_seen {
                    data["last_seen"] = webhook::rfc3339(at).into();
                }
                self.device_event(device, "presence", data).await?;
            }
            LinkEvent::Typing { chat, who, state } => {
                let name = self.name_of(device, &who).unwrap_or_default();
                let media = if state == "recording" { "audio" } else { "" };
                let state = if state == "recording" { "composing" } else { state };
                let data = json!({
                    "from": who, "sender_display_name": name, "chat_id": chat, "state": state, "media": media,
                    "is_group": chat.ends_with("@g.us"),
                });
                self.device_event(device, "chat_presence", data).await?;
            }
            LinkEvent::Group { event, data } => self.device_event(device, event, data).await?,
            LinkEvent::Call(news) => self.call_news(device, news).await?,
            LinkEvent::People(people) => self.learn_people(device, people).await?,
            LinkEvent::Chat { chat, change } => self.apply_echo(device, Echo::Chat(chat, change)).await?,
            LinkEvent::Past(past) => self.remember(device, past).await?,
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
        self.receive(device, batch).await
    }
}
