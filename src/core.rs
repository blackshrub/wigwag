//! Devices and number health.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use parking_lot::{Mutex, RwLock};
use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast, oneshot};
use tokio::task::AbortHandle;
use tokio::time::{Instant, timeout, timeout_at};

use crate::access::Access;
use crate::away::Away;
use crate::bucket::Bucket;
use crate::engine::{Engine, Inbound, Link, LinkEvent, Passkey, Proxy, Reach, Sink};
use crate::guard;
use crate::health::{Counts, Health};
use crate::media::MediaStore;
use crate::ops::types::{NewChatLimit, Presence};
use crate::ops::whatsapp::{Act, Action, ContactBlocked, DeviceNewChatLimit};
use crate::outbox::{ACCEPTED, DELIVERED, READ, run_queue};
pub use crate::outbox::{Message, NewMessage};
use crate::people::{self, Echo};
use crate::rules::DeviceSettings;
use crate::store::Store;
use crate::talk::Live;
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

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ApiError {}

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
    /// A connection with Chatwoot, for the device that is named or for the only one there is.
    pub chatwoot: crate::chatwoot::FromEnvironment,
    pub new_chats_per_minute: i64,
    /// Nothing means that it grows with the age of the link.
    pub new_chats_per_day: Option<i64>,
    /// How long to wait for WhatsApp's answer before the same id is sent again.
    pub answer_within: i64,
    /// Hosts inside the own network that files may be fetched from, such as `minio`.
    pub media_hosts: Vec<String>,
    /// Where files stay, when that is not the disk of this server.
    pub bucket: Option<crate::bucket::Place>,
    /// Where a live copy goes for reports.
    pub postgres: Option<crate::mirror::Place>,
    /// The proxy of every device that has none of its own.
    pub proxy: Option<String>,
    /// How many visitors a `--demo` server takes at once. None means that it is no playground.
    pub guests: usize,
    /// What phones show under Linked devices, for devices without a name of their own.
    pub name_on_phone: Option<String>,
    /// No message leaves, and the people of `PEOPLE` answer.
    pub demo: bool,
    pub keep: crate::keep::Keep,
    /// In front of every address, such as `/whatsapp`, for a server behind a proxy that shares its name. Empty for none.
    pub base_path: String,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Device {
    pub id: String,
    pub jid: Option<String>,
    /// WhatsApp's hidden id of this number. Others may mention it by this one.
    pub lid: Option<String>,
    pub name: Option<String>,
    /// The number uses WhatsApp Business.
    pub is_business: bool,
    /// `logged_in` when it works, `connecting` while a QR code waits, `stopped` when somebody stopped it, otherwise `disconnected`.
    pub state: &'static str,
    pub restricted_until: Option<i64>,
    pub restricted_reason: Option<String>,
    pub waiting: i64,
    pub created_at: i64,
}

#[derive(Debug, Default)]
pub struct NewDevice {
    pub id: Option<String>,
    pub proxy: Option<String>,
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

/// Where linking with a passkey stands.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct PasskeyStep {
    /// `none`, `awaiting_response` or `awaiting_confirmation`.
    pub status: &'static str,
    /// The options for `navigator.credentials.get()` in the browser, on a page of web.whatsapp.com.
    pub challenge: Option<Value>,
    /// Compare it with the phone.
    pub code: Option<String>,
    /// True when WhatsApp needs no comparison.
    pub skip_code: bool,
    /// Why the last try failed.
    pub error: Option<String>,
}

pub(crate) const NO_PASSKEY: PasskeyStep =
    PasskeyStep { status: "none", challenge: None, code: None, skip_code: false, error: None };

pub enum Login {
    Scan(Qr),
    AlreadyLinked,
}

pub(crate) struct Line {
    /// Names the keys. A link that ended leaves them behind and the next one gets new ones.
    pub(crate) session: AtomicI32,
    pub(crate) link: tokio::sync::Mutex<Option<Arc<dyn Link>>>,
    pub(crate) online: AtomicBool,
    /// Somebody stopped it.
    pub(crate) stopped: AtomicBool,
    pub(crate) away: Mutex<Away>,
    pub(crate) qr: Mutex<Option<Qr>>,
    /// The call this device is in, or was in last.
    pub(crate) talk: Mutex<Option<Arc<Live>>>,
    pub(crate) passkey: Mutex<PasskeyStep>,
    /// Counts the connections, so that news from an earlier one is not taken for news from this one.
    pub(crate) turn: AtomicU64,
    pub(crate) wake: Notify,
    pub(crate) counts: Counts,
    /// When WhatsApp last said anything on this connection.
    pub(crate) heard: AtomicI64,
    /// When this number last showed that it is in use.
    pub(crate) shown: AtomicI64,
    /// When a connection without an answer was last replaced.
    pub(crate) revived: AtomicI64,
    /// When a fault last broke this connection, and how many did shortly after each other.
    faults: Mutex<(i64, u32)>,
    /// The message to the own number that waits for its answer: nothing, or the code of a refusal.
    pub(crate) test: Mutex<Option<(String, oneshot::Sender<Option<String>>)>>,
    /// One test at a time.
    pub(crate) testing: Arc<tokio::sync::Mutex<()>>,
    /// What WhatsApp last said about new chats, and when it was asked.
    pub(crate) new_chats: Mutex<(i64, Option<NewChatLimit>)>,
    /// Chats that show "typing" before their next message.
    pub(crate) typers: AtomicUsize,
    /// Chats in which somebody asked to keep "typing" on.
    pub(crate) typing: Mutex<HashMap<String, AbortHandle>>,
}

impl Line {
    pub(crate) fn passkey(&self) -> PasskeyStep {
        self.passkey.lock().clone()
    }
}

/// What one connection reports to. Closing a connection takes a moment, and the next one may be open by then.
struct Ear {
    core: Arc<Core>,
    line: Weak<Line>,
    turn: u64,
}

#[async_trait]
impl Sink for Ear {
    async fn event(&self, device: &str, event: LinkEvent) {
        use LinkEvent::*;
        // About the connection itself. A goodbye that comes late must not end the next link.
        let own = matches!(
            event,
            Broken
                | Online { .. }
                | Offline { .. }
                | Qr { .. }
                | QrExpired
                | Passkey(_)
                | LinkFailed { .. }
                | LoggedOut { .. }
                | Replaced
                | Refused { .. }
                | Outdated
        );
        let current = self.line.upgrade().is_some_and(|l| l.turn.load(Ordering::Relaxed) == self.turn);
        if current || !own {
            self.core.event(device, event).await;
        }
    }

    async fn inbound(&self, device: &str, batch: Vec<Inbound>) -> Result<()> {
        self.core.inbound(device, batch).await
    }
}

pub struct Core {
    pub store: Store,
    pub settings: Settings,
    pub hooks_due: Notify,
    pub(crate) webhooks: Arc<Webhooks>,
    /// Wakes the clock that starts schedules and blasts.
    pub(crate) clock: Arc<Notify>,
    /// Wakes the renewal of live channels.
    pub(crate) live_due: Arc<Notify>,
    pub(crate) health: Health,
    pub media: MediaStore,
    pub mirror: Option<Arc<crate::mirror::Mirror>>,
    pub access: Access,
    proxy: Option<Proxy>,
    pub(crate) name_on_phone: String,
    engine: Arc<dyn Engine>,
    lines: RwLock<HashMap<String, Arc<Line>>>,
    notices: broadcast::Sender<Arc<Notice>>,
    pub(crate) me: Weak<Core>,
}

/// The chat every status update belongs to.
pub const STATUS: &str = "status@broadcast";

/// Turns what people type into a WhatsApp address, the way GOWA does.
pub fn address(phone: &str) -> Result<String, ApiError> {
    let phone = phone.trim();
    let bad = || ApiError::new(400, "INVALID_JID", format!("\"{phone}\" is not a phone number or a WhatsApp address."));
    if let Some((user, server)) = phone.split_once('@') {
        // Other gateways write `c.us` for a person, and an id can name one device of theirs, as in `62812:7@…`.
        let server = if server == "c.us" { "s.whatsapp.net" } else { server };
        if ["s.whatsapp.net", "lid"].contains(&server) {
            let digits = user.split(['.', ':']).next().unwrap_or_default().trim_start_matches('+');
            let fits = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
            return if fits { Ok(format!("{digits}@{server}")) } else { Err(bad()) };
        }
        let known = ["g.us", "newsletter", "broadcast"].contains(&server);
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

/// The same for a message, which can also go to a username. WhatsApp says later who that is.
pub fn recipient(text: &str) -> Result<String, ApiError> {
    let text = text.trim();
    let Some(name) = text.strip_prefix('@') else { return address(text) };
    let fits = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_');
    if !(3..=35).contains(&name.len()) || !name.bytes().all(fits) {
        return Err(ApiError::new(400, "INVALID_JID", format!("\"{text}\" is not a WhatsApp username.")));
    }
    Ok(text.to_ascii_lowercase())
}

impl Core {
    pub async fn start(store: Store, engine: Arc<dyn Engine>, settings: Settings) -> Result<Arc<Self>> {
        let access = Access::open(&store, &settings.owner_secrets).await?;
        let files = store.folder.join("media");
        let bucket = settings.bucket.as_ref().map(|b| Bucket::open(b, store.clone(), files.clone())).transpose()?;
        let media = MediaStore::open(files, settings.media_hosts.clone(), bucket)?;
        let mirror = crate::mirror::Mirror::open(settings.postgres.clone(), &store).await?;
        let proxy = settings.proxy.as_deref().map(Proxy::parse).transpose()?;
        let name_on_phone = settings.name_on_phone.clone().unwrap_or_else(|| "Wigwag".into());
        let wanted = settings.clone();
        let webhooks = Arc::new(store.read(move |c| Webhooks::open(c, &wanted)).await?);
        let core = Arc::new_cyclic(|me| Self {
            store,
            media,
            mirror,
            access,
            settings,
            hooks_due: Notify::new(),
            webhooks,
            clock: Arc::default(),
            live_due: Arc::default(),
            health: Health::default(),
            proxy,
            name_on_phone,
            engine,
            lines: RwLock::default(),
            notices: broadcast::channel(4096).0,
            me: me.clone(),
        });
        let known: Vec<(String, i32, bool, bool)> = core
            .store
            .read(|c| {
                c.prepare("SELECT id, session, jid IS NOT NULL, id IN (SELECT device_id FROM stopped) FROM devices")?
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                    .collect()
            })
            .await?;
        // Calls of this process ended with it.
        let sql = "UPDATE calls SET ended_at = ?1, reason = 'gateway_stopped',
            state = iif(answered_at IS NULL, 'unanswered', 'ended') WHERE direction = 'outgoing' AND ended_at IS NULL";
        core.store.write(|c| c.execute(sql, [now()])).await?;
        let mut linked = Vec::new();
        for (id, session, is_linked, stopped) in known {
            let line = core.add_line(&id, session);
            line.stopped.store(stopped, Ordering::Relaxed);
            match (is_linked, stopped) {
                (true, false) => linked.push((id, line)),
                (true, true) => tracing::info!(device = id, "stays stopped, as somebody wished"),
                _ => {}
            }
        }
        core.open_all(linked).await;
        guard::lasting(core.clone(), webhook::deliver);
        guard::lasting(core.clone(), crate::chatwoot::serve);
        if let Some(bucket) = &core.media.bucket {
            guard::lasting(Arc::downgrade(bucket), crate::bucket::run);
        }
        core.mirror.as_ref().map_or(Ok(()), crate::mirror::run)?;
        guard::lasting(core.me.clone(), crate::schedule::run_clock);
        guard::lasting(core.me.clone(), crate::live::run);
        guard::lasting(core.me.clone(), crate::keep::run);
        guard::lasting(core.me.clone(), crate::access::run);
        guard::lasting(core.me.clone(), crate::condition::run);
        if core.settings.guests > 0 {
            guard::lasting(core.me.clone(), crate::guests::clean);
        }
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

    pub(crate) fn engine(&self) -> &dyn Engine {
        &*self.engine
    }

    pub(crate) fn add_line(&self, id: &str, session: i32) -> Arc<Line> {
        let line = Arc::new(Line {
            session: session.into(),
            link: tokio::sync::Mutex::new(None),
            online: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            away: Mutex::default(),
            qr: Mutex::new(None),
            talk: Mutex::default(),
            passkey: Mutex::new(NO_PASSKEY),
            turn: AtomicU64::new(0),
            wake: Notify::new(),
            counts: Counts::default(),
            heard: AtomicI64::new(0),
            shown: AtomicI64::new(0),
            revived: AtomicI64::new(0),
            faults: Mutex::default(),
            test: Mutex::default(),
            testing: Arc::default(),
            new_chats: Mutex::default(),
            typers: AtomicUsize::new(0),
            typing: Mutex::default(),
        });
        self.lines.write().insert(id.into(), line.clone());
        guard::lasting((self.me.clone(), id.to_owned(), Arc::downgrade(&line)), run_queue);
        line
    }

    pub(crate) fn line_ids(&self) -> Vec<String> {
        self.lines.read().keys().cloned().collect()
    }

    pub(crate) fn line(&self, id: &str) -> Result<Arc<Line>, ApiError> {
        self.lines.read().get(id).cloned().ok_or_else(|| {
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
        let lines = self.lines.read();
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
        link.ok_or_else(|| self.not_ready(device))
    }

    /// Asks WhatsApp one thing and gives its answer the promised shape.
    pub async fn act<A: Act>(&self, device: &str, input: A) -> Result<A::Output, ApiError> {
        let link = self.online_link(device).await?;
        let mut action = input.action();
        if let Some(media) = action.media() {
            self.media.fill(media).await?;
        }
        let name = action.name();
        let shows = match &action {
            Action::ProfilePresence(p) => Some(matches!(p.presence, Presence::Online)),
            _ => None,
        };
        let typing = match &action {
            Action::ChatTyping(t) if t.seconds.is_some_and(|s| s > crate::typing::LONGEST) => {
                let text = format!("seconds: at most {}.", crate::typing::LONGEST);
                return Err(ApiError::new(400, "VALIDATION_ERROR", text));
            }
            Action::ChatTyping(t) => Some(t.clone()),
            _ => None,
        };
        let block = match &action {
            Action::ContactBlock(b) => Some((b.contact.0.clone(), true)),
            Action::ContactUnblock(b) => Some((b.contact.0.clone(), false)),
            _ => None,
        };
        let echo = people::echo(&action);
        let answer = timeout(Duration::from_secs(60), link.act(action))
            .await
            .map_err(|_| ApiError::new(504, "WA_NO_ANSWER", "WhatsApp did not answer in time. Try again."))??;
        if let Some(echo) = echo {
            self.apply_echo(device, echo).await?;
        }
        if let Some(show_online) = shows {
            let own = self.device_settings(device)?;
            if own.show_online != show_online {
                self.keep_settings(device, &DeviceSettings { show_online, ..own }).await?;
            }
        }
        if let Some(typing) = typing {
            self.keep_typing(device, typing);
        }
        if let Some((contact, on)) = block {
            self.note_block(device, contact, on).await?;
        }
        if name == "contacts.blocked" {
            self.note_blocked(device, serde_json::from_value(answer.clone()).map_err(anyhow::Error::from)?).await?;
        }
        if name == "devices.new_chat_limit" {
            self.heard_limit(device, serde_json::from_value(answer.clone()).map_err(anyhow::Error::from)?).await?;
        }
        // A group that was made with a timer, or that had one before this number came in.
        if let (Some(group), Some(seconds)) =
            (answer["id"].as_str(), answer["settings"]["disappearing_seconds"].as_u64())
            && group.ends_with("@g.us")
        {
            self.apply_echo(device, Echo::Timer(group.to_owned(), seconds.try_into().unwrap_or_default())).await?;
        }
        serde_json::from_value(answer).map_err(|e| anyhow::Error::from(e).context(name).into())
    }

    /// WhatsApp's own word about new chats counts more than what a refused message made us think.
    async fn heard_limit(&self, device: &str, limit: NewChatLimit) -> Result<()> {
        *self.line(device).map_err(|e| anyhow::anyhow!(e.message))?.new_chats.lock() = (now(), Some(limit.clone()));
        let row = device.to_owned();
        let sql = "SELECT restricted_until, restricted_reason FROM devices WHERE id = ?1";
        let (until, why): (Option<i64>, Option<String>) =
            self.store.read(move |c| c.query_row(sql, [row], |r| Ok((r.get(0)?, r.get(1)?)))).await?;
        let banned = why.as_deref().is_some_and(|w| w.starts_with("temporary ban"));
        let known = until.filter(|at| *at > now());
        match limit.held_back_until.filter(|_| limit.held_back) {
            _ if banned => Ok(()),
            Some(at) if known != Some(at) => {
                self.restrict(device, Some(at), limit.held_back_reason.or(Some("REACHOUT_TIMELOCK".into()))).await
            }
            // Right after a refusal the refusal counts, or a blast would run into one after the other.
            None if !limit.held_back
                && known.is_some_and(|at| why.as_deref() != Some("463") || at - now() < PROBE_AFTER - 600) =>
            {
                self.restrict(device, None, None).await
            }
            _ => Ok(()),
        }
    }

    /// Asks again when the last answer is an hour old, as WhatsApp Web does, and never waits long for it.
    pub(crate) async fn known_limit(&self, device: &str, line: &Line) -> Option<NewChatLimit> {
        let asked = line.new_chats.lock().0;
        if self.is_online(device) && now() - asked > 3600 {
            line.new_chats.lock().0 = now();
            let _ = timeout(Duration::from_secs(2), self.act(device, DeviceNewChatLimit {})).await;
        }
        line.new_chats.lock().1.clone()
    }

    /// Nothing happens to a device that is connected or stopped.
    pub(crate) async fn connect(&self, id: &str, line: &Arc<Line>) -> Result<(), ApiError> {
        let mut link = line.link.lock().await;
        if link.is_none() && !line.stopped.load(Ordering::Relaxed) {
            line.away.lock().trying();
            let turn = line.turn.fetch_add(1, Ordering::Relaxed) + 1;
            let ear = Ear { core: self.arc(), line: Arc::downgrade(line), turn };
            let proxy = self.proxy(id)?;
            let shown = self.device_settings(id)?.name_on_phone.unwrap_or_else(|| self.name_on_phone.clone());
            *link = Some(
                self.engine
                    .open(id, line.session.load(Ordering::Relaxed), proxy.as_ref(), &shown, Arc::new(ear))
                    .await?,
            );
        }
        Ok(())
    }

    /// The proxy set for this device alone.
    pub(crate) fn own_proxy(&self, id: &str) -> Result<Option<Proxy>, ApiError> {
        let sql = "SELECT proxy FROM devices WHERE id = ?1";
        let own: Option<String> = self.store.read_now(|c| c.query_row(sql, [id], |r| r.get(0)))?;
        own.as_deref().map(Proxy::parse).transpose()
    }

    /// The proxy a device goes through.
    pub(crate) fn proxy(&self, id: &str) -> Result<Option<Proxy>, ApiError> {
        Ok(self.own_proxy(id)?.or_else(|| self.proxy.clone()))
    }

    pub(crate) async fn reach(&self, proxy: Option<&Proxy>) -> Reach {
        self.engine.reach(proxy).await
    }

    pub(crate) async fn set_proxy(&self, id: &str, proxy: Option<&str>) -> Result<bool, ApiError> {
        let line = self.line(id)?;
        let proxy = proxy.filter(|p| !p.trim().is_empty()).map(Proxy::parse).transpose()?;
        let (row, address) = (id.to_owned(), proxy.map(|p| p.whole().to_owned()));
        let sql = "UPDATE devices SET proxy = ?2 WHERE id = ?1 AND proxy IS NOT ?2";
        let changed = self.store.write(move |c| c.execute(sql, params![row, address])).await? > 0;
        let open = line.link.lock().await.is_some();
        if changed && open {
            self.reconnect(id).await?;
        }
        Ok(changed && open)
    }

    /// Closes the connection and opens a new one. It starts a device that was stopped.
    pub async fn reconnect(&self, id: &str) -> Result<(), ApiError> {
        self.allow(id, &*self.line(id)?).await?;
        self.reconnect_for(id, "reconnect").await
    }

    pub async fn reconnect_for(&self, id: &str, reason: &str) -> Result<(), ApiError> {
        let line = self.line(id)?;
        self.close(id, &line, reason, true).await?;
        self.connect(id, &line).await
    }

    /// The connection, when linking waits for this step.
    async fn linking(&self, id: &str, status: &str) -> Result<Arc<dyn Link>, ApiError> {
        let line = self.line(id)?;
        let link = line.link.lock().await.clone().filter(|_| line.passkey().status == status);
        link.ok_or_else(|| ApiError::new(409, "NO_PASSKEY_STEP", "Linking does not wait for this step now."))
    }

    pub(crate) async fn answer_passkey(&self, id: &str, answer: Vec<u8>, credential: Vec<u8>) -> Result<(), ApiError> {
        let link = self.linking(id, "awaiting_response").await?;
        let refused = |e| ApiError::new(409, "PASSKEY_REFUSED", format!("WhatsApp did not take the passkey: {e}"));
        link.answer_passkey(answer, credential).await.map_err(refused)
    }

    pub(crate) async fn confirm_passkey(&self, id: &str) -> Result<(), ApiError> {
        let link = self.linking(id, "awaiting_confirmation").await?;
        let refused = |e| ApiError::new(409, "PASSKEY_REFUSED", format!("WhatsApp did not take the code: {e}"));
        link.confirm_passkey().await.map_err(refused)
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
        let proxy = new.proxy.as_deref().filter(|p| !p.trim().is_empty()).map(Proxy::parse).transpose()?;
        let proxy = proxy.map(|p| p.whole().to_owned());
        let session = self.engine.create().await?;
        let row = id.clone();
        self.store
            .write(move |c| {
                c.execute(
                    "INSERT INTO devices (id, session, proxy, created_at) VALUES (?1, ?2, ?3, ?4)",
                    params![row, session, proxy, now()],
                )
            })
            .await?;
        self.add_line(&id, session);
        if let Some(webhook) = new.webhook {
            self.save_webhook(webhook::own(&id), Some(id.clone()), webhook).await?;
        }
        self.device_event(&id, "device.created", json!({})).await?;
        self.device(&id).await
    }

    pub async fn devices(&self) -> Result<Vec<Device>, ApiError> {
        let rows: Vec<Device> = self
            .store
            .read_now(|c| {
                c.prepare_cached(
                    "SELECT id, jid, name, restricted_until, restricted_reason, created_at,
                        (SELECT count(*) FROM messages m WHERE m.device_id = d.id AND m.from_me = 1 AND m.state IN (0, 1)),
                        business, (SELECT lid FROM people p WHERE p.device_id = d.id AND p.id = d.jid)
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
                        is_business: r.get(7)?,
                        lid: r.get(8)?,
                    })
                })?
                .collect()
            })?;
        Ok(rows
            .into_iter()
            .map(|mut d| {
                if self.is_online(&d.id) {
                    d.state = "logged_in";
                } else if d.jid.is_some() && self.line(&d.id).is_ok_and(|l| l.stopped.load(Ordering::Relaxed)) {
                    d.state = "stopped";
                } else if self.line(&d.id).is_ok_and(|l| l.qr.lock().is_some()) {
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
        if line.stopped.load(Ordering::Relaxed) {
            return Err(self.not_ready(id));
        }
        let mut notices = self.subscribe();
        self.connect(id, &line).await?;
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if line.online.load(Ordering::Relaxed) {
                return Ok(Login::AlreadyLinked);
            }
            if let Some(qr) = line.qr.lock().clone().filter(|q| q.expires_at > now()) {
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
        let lines = self.lines.read();
        lines.values().find_map(|l| l.qr.lock().clone().filter(|q| q.token == token && q.expires_at > now()))
    }

    /// Says goodbye. Whether the number was linked, and whether the phone still lists it because WhatsApp did not
    /// confirm that.
    async fn unlink(&self, id: &str, line: &Line) -> Result<(bool, bool), ApiError> {
        let sql = "SELECT jid IS NOT NULL FROM devices WHERE id = ?1";
        let linked: bool = self.store.read_now(|c| c.query_row(sql, [id], |r| r.get(0)))?;
        let mut listed = linked;
        line.turn.fetch_add(1, Ordering::Relaxed);
        if let Some(link) = line.link.lock().await.take() {
            if link.logout().await {
                listed = false;
            }
            link.stop().await;
        }
        line.online.store(false, Ordering::Relaxed);
        *line.qr.lock() = None;
        *line.passkey.lock() = NO_PASSKEY;
        Ok((linked, listed))
    }

    /// Whether the phone still lists this device. Chats, settings and webhooks stay for the next link.
    pub async fn logout(&self, id: &str) -> Result<bool, ApiError> {
        let line = self.line(id)?;
        let (linked, listed) = self.unlink(id, &line).await?;
        self.allow(id, &line).await?;
        if linked {
            self.new_keys(id, &line).await?;
            let message = "Somebody logged this device out here.";
            let data = json!({ "reason": "requested", "code": 401, "on_connect": false, "message": message });
            self.device_event(id, "device.logged_out", data).await?;
        }
        Ok(listed)
    }

    /// Like `logout`, it tells whether the phone still lists the device.
    pub async fn remove_device(&self, id: &str) -> Result<bool, ApiError> {
        let line = self.line(id)?;
        let (_, listed) = self.unlink(id, &line).await?;
        self.lines.write().remove(id);
        let row = id.to_owned();
        self.store.write(move |c| c.execute("DELETE FROM devices WHERE id = ?1", [row])).await?;
        self.forget_webhooks_of(id);
        // Its queue is gone with it, so only the live stream can tell.
        self.tell("device.removed", id, vec![], json!({}));
        self.engine.remove(line.session.load(Ordering::Relaxed)).await?;
        Ok(listed)
    }

    async fn restrict(&self, device: &str, until: Option<i64>, reason: Option<String>) -> Result<()> {
        let (row, hooks) = (device.to_owned(), self.webhooks.clone());
        let until = reason.is_some().then(|| until.unwrap_or(now() + PROBE_AFTER));
        let payload =
            json!({ "is_active": reason.is_some(), "ends_at": until.map(webhook::rfc3339), "reason": reason });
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
        if !matches!(event, LinkEvent::Offline { .. }) {
            line.heard.store(now(), Ordering::Relaxed);
        }
        if let LinkEvent::Ack { id, refused } = &event {
            let test = line.test.lock().take_if(|(sent, _)| sent == id);
            if let Some((_, reply)) = test {
                let _ = reply.send(refused.clone());
                return Ok(());
            }
        }
        match event {
            LinkEvent::Broken => {
                let pause = {
                    let mut faults = line.faults.lock();
                    let again = now() - faults.0 < 3600;
                    *faults = (now(), if again { faults.1 + 1 } else { 0 });
                    Duration::from_secs(5 << faults.1.min(6))
                };
                let (core, device, turn) = (self.arc(), device.to_owned(), line.turn.load(Ordering::Relaxed));
                tokio::spawn(async move {
                    tokio::time::sleep(pause).await;
                    // Several parts can break at once, and one new connection cures them all.
                    let same = core.line(&device).is_ok_and(|line| line.turn.load(Ordering::Relaxed) == turn);
                    if same && let Err(e) = core.reconnect_for(&device, "fault").await {
                        tracing::warn!(device, error = e.message, "could not connect after a fault");
                    }
                });
            }
            LinkEvent::Qr { code, ttl } => {
                let token = uuid::Uuid::new_v4().to_string();
                let expires_at = now() + ttl.as_secs() as i64;
                *line.qr.lock() = Some(Qr { code, token, expires_at });
                self.tell("device.qr", device, vec![], json!({ "expires_at": expires_at }));
            }
            LinkEvent::QrExpired => {
                *line.qr.lock() = None;
                if let Some(link) = line.link.lock().await.take() {
                    link.stop().await;
                }
                self.tell("device.qr_expired", device, vec![], Value::Null);
            }
            LinkEvent::Paired { business } => {
                let row = device.to_owned();
                let sql = "UPDATE devices SET business = ?2 WHERE id = ?1";
                self.store.write(move |c| c.execute(sql, params![row, business])).await?;
            }
            LinkEvent::LinkFailed { reason, message, todo } => {
                let data = json!({ "reason": reason, "message": message, "todo": todo });
                self.could_not_link(device, data).await?;
            }
            LinkEvent::Online { jid, name } => {
                let row = device.to_owned();
                let sql = "SELECT jid FROM device_numbers WHERE device_id = ?1 AND jid <> ?2";
                let other =
                    self.store.read_now(|c| c.query_row(sql, [device, &jid], |r| r.get::<_, String>(0)).optional())?;
                if other.is_some() && !self.device_settings(device)?.allow_other_number {
                    let data = json!({
                        "reason": "other_number",
                        "message": "This device holds the chats of another number, so the new one was unlinked again.",
                        "todo": "Make a new device for this number. To hand this device over with its chats, first allow another number in its settings (allow_other_number).",
                    });
                    self.could_not_link(device, data).await?;
                    // Not in here: the connection waits for this event before it hears the answer to the goodbye.
                    let (core, device) = (self.arc(), device.to_owned());
                    tokio::spawn(async move {
                        if let Err(e) = core.logout(&device).await {
                            tracing::warn!(device, error = e.message, "could not unlink the other number");
                        }
                    });
                    return Ok(());
                }
                let (jid_, name_) = (jid.clone(), name.clone());
                self.store
                    .write(move |c| {
                        c.execute(
                            "UPDATE devices SET linked_at = CASE WHEN jid = ?2 AND linked_at IS NOT NULL THEN linked_at ELSE ?4 END,
                                jid = ?2, name = coalesce(nullif(?3, ''), name) WHERE id = ?1",
                            params![row, jid_, name_, now()],
                        )?;
                        c.execute("INSERT OR REPLACE INTO device_numbers (device_id, jid) VALUES (?1, ?2)", [&row, &jid_])?;
                        let used = "UPDATE link_pages SET linked_at = ?2, problem = NULL WHERE device_id = ?1 AND linked_at IS NULL";
                        c.execute(used, params![row, now()])?;
                        // Handed over before the connection dropped, never answered: send the same id again now. The lost
                        // connection is not the message's fault, so that try does not count. One stays, since the limits for new
                        // chats have counted it. After an hour tries count again, so a message that breaks the program itself
                        // cannot do so for ever.
                        c.execute(
                            "UPDATE messages SET updated_at = 0,
                                attempts = iif(created_at > ?2 - 3600, max(attempts - 1, 1), attempts)
                             WHERE device_id = ?1 AND from_me = 1 AND state = 1",
                            params![row, now()],
                        )
                    })
                    .await?;
                if line.stopped.load(Ordering::Relaxed) {
                    return Ok(());
                }
                *line.qr.lock() = None;
                *line.passkey.lock() = NO_PASSKEY;
                let missed = line.away.lock().back();
                line.online.store(true, Ordering::Relaxed);
                line.wake.notify_one();
                self.renew_live(device).await?;
                self.say_when_linked(device);
                // Somebody may have blocked people on the phone in the meantime.
                let (core, row) = (self.arc(), device.to_owned());
                tokio::spawn(async move { core.act(&row, ContactBlocked {}).await });
                if self.device_settings(device)?.show_online {
                    let (core, device) = (self.arc(), device.to_owned());
                    tokio::spawn(async move { core.appear(&device, true).await });
                }
                let data = json!({ "jid": jid, "name": name });
                if missed {
                    self.device_event(device, "device.connected", data).await?;
                } else {
                    self.tell("device.connected", device, vec![], data);
                }
            }
            LinkEvent::Offline { reason } => self.lost(device, &line, reason).await?,
            LinkEvent::Replaced => self.replaced(device, &line).await?,
            LinkEvent::Refused { code, said } => self.refused(device, &line, code, said).await?,
            LinkEvent::Banned { code, reason, seconds } => {
                line.online.store(false, Ordering::Relaxed);
                let until = now() + seconds as i64;
                line.away.lock().until(until + 60);
                self.restrict(device, Some(until), Some(format!("temporary ban: {reason}"))).await?;
                let data = json!({
                    "code": code, "reason": reason, "expires_in_seconds": seconds, "expires_at": webhook::rfc3339(until),
                });
                self.device_event(device, "device.temporary_ban", data).await?;
                let (core, device) = (self.arc(), device.to_owned());
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(seconds)).await;
                    let away = core.line(&device).is_ok_and(|line| !line.online.load(Ordering::Relaxed));
                    if away && let Err(e) = core.reconnect(&device).await {
                        tracing::warn!(device, error = e.message, "could not connect after the ban ended");
                    }
                });
            }
            LinkEvent::Removed { id } => self.removed(device, id).await?,
            LinkEvent::LoggedOut { reason, code, on_connect } => {
                line.online.store(false, Ordering::Relaxed);
                line.turn.fetch_add(1, Ordering::Relaxed);
                if let Some(link) = line.link.lock().await.take() {
                    link.stop().await;
                }
                let sql = "SELECT jid IS NOT NULL FROM devices WHERE id = ?1";
                let linked: bool = self.store.read_now(|c| c.query_row(sql, [device], |r| r.get(0)))?;
                self.new_keys(device, &line).await?;
                if !linked {
                    // Somebody wants a code, and only the keys of an earlier link stood in the way.
                    return Ok(self.connect(device, &line).await?);
                }
                let data = json!({
                    "reason": reason, "code": code, "on_connect": on_connect, "message": crate::away::ended(code),
                });
                self.device_event(device, "device.logged_out", data).await?;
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
                // First the number, so whoever sees the message fail also sees why.
                self.restrict(device, None, Some("463".into())).await?;
                self.fail(device, &id, "WA_REACHOUT_TIMELOCK", reason).await?;
                // WhatsApp knows when it ends.
                let (core, device) = (self.arc(), device.to_owned());
                tokio::spawn(async move { core.act(&device, DeviceNewChatLimit {}).await });
            }
            LinkEvent::Ack { id, refused: Some(code) } => {
                let why = match code.as_str() {
                    "403" => ": this number may not write in this chat",
                    "479" => ": it does not take a message of this form",
                    _ => "",
                };
                self.fail(device, &id, "WA_REFUSED", &format!("WhatsApp refused the message with code {code}{why}."))
                    .await?;
            }
            LinkEvent::Receipt { ids, chat, from, lid, read, at } => {
                let kind = if read { "read" } else { "delivered" };
                let means = if read {
                    "the user opened the chat and saw the message."
                } else {
                    "means the message was delivered to the device (but the user might not have noticed)."
                };
                let mut payload = json!({
                    "ids": ids, "chat_id": chat, "from": from, "sender_display_name": self.shown(device, &from),
                    "receipt_type": kind, "receipt_type_description": means, "at": webhook::rfc3339(at),
                });
                if let Some(lid) = lid {
                    payload["from_lid"] = lid.into();
                }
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
            LinkEvent::Typing { .. } if self.device_settings(device)?.only_send => {}
            LinkEvent::Typing { chat, who, lid, state } => {
                let name = self.shown(device, &who);
                let media = if state == "recording" { "audio" } else { "" };
                let state = if state == "recording" { "composing" } else { state };
                let mut data = json!({
                    "from": who, "sender_display_name": name, "chat_id": chat, "state": state, "media": media,
                    "is_group": chat.ends_with("@g.us"),
                });
                if let Some(lid) = lid {
                    data["from_lid"] = lid.into();
                }
                self.device_event(device, "chat_presence", data).await?;
            }
            LinkEvent::Group { event, data } => {
                let timer = data["disappearing_timer"].as_u64().and_then(|s| u32::try_from(s).ok());
                if let (Some(seconds), Some(chat)) = (timer, data["chat_id"].as_str()) {
                    self.apply_echo(device, Echo::Timer(chat.to_owned(), seconds)).await?;
                }
                self.device_event(device, event, data).await?;
            }
            LinkEvent::Person { event, mut data } => {
                self.note_from_phone(device, event, &mut data).await?;
                self.device_event(device, event, data).await?;
            }
            LinkEvent::Channel { event, data } | LinkEvent::Label { event, data } => {
                self.device_event(device, event, data).await?;
            }
            LinkEvent::Passkey(news) => {
                let step = match news {
                    Passkey::Asked(options) => PasskeyStep {
                        status: "awaiting_response",
                        challenge: serde_json::from_str(&options).ok(),
                        ..NO_PASSKEY
                    },
                    Passkey::Compare { code, known } => PasskeyStep {
                        status: "awaiting_confirmation",
                        code: Some(code),
                        skip_code: known,
                        ..NO_PASSKEY
                    },
                    Passkey::Failed(error) => PasskeyStep { error: Some(error), ..NO_PASSKEY },
                };
                let data = json!({ "status": step.status, "code": step.code, "error": step.error });
                *line.passkey.lock() = step;
                self.device_event(device, "device.passkey", data).await?;
            }
            LinkEvent::Call(news) => self.call_news(device, news).await?,
            LinkEvent::People(people) => self.learn_people(device, people).await?,
            LinkEvent::Chat { chat, change, old: true } => self.apply_old(device, chat, change).await?,
            LinkEvent::Chat { chat, change, old: false } => self.apply_echo(device, Echo::Chat(chat, change)).await?,
            LinkEvent::Past(past) => self.remember(device, past).await?,
        }
        Ok(())
    }
}

/// Whether taking in messages met a fault, here or in the store.
fn broke(done: &Result<Result<()>, guard::Broken>) -> bool {
    done.as_ref().map_or(true, |done| done.as_ref().is_err_and(|e| e.is::<guard::Broken>()))
}

#[async_trait]
impl Sink for Core {
    async fn event(&self, device: &str, event: LinkEvent) {
        match guard::task(self.handle(device, event)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::error!(device, error = %format!("{e:#}"), "could not store a WhatsApp event"),
            Err(_) => tracing::error!(device, "a WhatsApp event was left out"),
        }
    }

    async fn inbound(&self, device: &str, batch: Vec<Inbound>) -> Result<()> {
        if let Ok(line) = self.line(device) {
            line.heard.store(now(), Ordering::Relaxed);
        }
        let batch = Arc::new(batch);
        let done = guard::task(self.receive(device, batch.clone())).await;
        if !broke(&done) {
            return done?;
        }
        // WhatsApp brings what is not accepted again and again, so one message must not hold up the others for ever.
        for m in batch.iter() {
            let done = guard::task(self.receive(device, Arc::new(vec![m.clone()]))).await;
            if !broke(&done) {
                done??;
                continue;
            }
            tracing::error!(device, id = m.id, "this message broke Wigwag, so only its place is kept");
            let done = guard::task(self.receive(device, Arc::new(vec![m.unreadable("fault")]))).await;
            if !broke(&done) {
                done??;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_ids_are_read_as_people_write_them() {
        let read = |text: &str| address(text).map_err(|e| e.message);
        for same in [
            "+62 812-3456 (7890)",
            "6281234567890",
            "6281234567890@c.us",
            "+6281234567890@s.whatsapp.net",
            "6281234567890:12@s.whatsapp.net",
            "6281234567890.0:3@s.whatsapp.net",
        ] {
            assert_eq!(read(same).unwrap(), "6281234567890@s.whatsapp.net", "{same}");
        }
        // Wigwag has no list of lengths. WhatsApp decides which short number exists.
        assert_eq!(read("62811234").unwrap(), "62811234@s.whatsapp.net");
        assert_eq!(read("12345678901234@lid").unwrap(), "12345678901234@lid", "also one of 14 digits");
        assert_eq!(read("12345678901234:5@lid").unwrap(), "12345678901234@lid");
        assert_eq!(read("120363000000000000@g.us").unwrap(), read("120363000000000000").unwrap());
        for wrong in ["", "Ana", "Ana@c.us", "@s.whatsapp.net", "6281234567890@c.us@c.us", "6281234567890@example.com"]
        {
            assert!(read(wrong).unwrap_err().contains("is not a phone number"), "{wrong}");
        }
        assert!(read("081234567890").unwrap_err().contains("country code"));
        assert_eq!(recipient(" @Demo.Shop ").unwrap(), "@demo.shop");
    }
}
