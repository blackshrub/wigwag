//! The linked-device engine. Only this file, `actions`, `compose` and `read` know the WhatsApp protocol library.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::mpsc;
use whatsapp_rust::client::DeregistrationOutcome;
use whatsapp_rust::http::{HttpClient, UreqHttpClient};
use whatsapp_rust::pair_code::PairCodeOptions;
use whatsapp_rust::passkey::Assertion;
use whatsapp_rust::prelude::*;
use whatsapp_rust::store::{SqliteDatabase, SqliteDatabaseConfig};
use whatsapp_rust::types::events::{DecryptFailMode, Event, EventKind, InboundMessage, UnavailableType};
use whatsapp_rust::types::message::{EditAttribute, MessageInfo, MessageSource};
use whatsapp_rust::types::presence::ReceiptType;
use whatsapp_rust::version::fetch_latest_app_version;
use whatsapp_rust::wacore::store::DevicePropsOverride;
use whatsapp_rust::wacore::version::WA_WEB_VERSION_STR;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::waproto::whatsapp::device_props::PlatformType;
use whatsapp_rust::{CacheConfig, InboundDurabilityHook, Jid, PresencePolicy};
use whatsapp_rust_tokio_transport::TokioWebSocketTransportFactory;

use crate::content::Content;
use crate::core::ApiError;
use crate::guard;
use crate::ops::whatsapp::Action;

use super::careful::Careful;
use super::compose::{Uploaded, compose};
use super::moved::{Adopted, Keys};
use super::voice::{self, Offers};
use super::{Change, Engine, Inbound, Link, LinkEvent, Outgoing, Proxy, Sealed, SendFailure, Sink, Talk, Wires};

const WATCHED: [EventKind; 45] = [
    EventKind::NoteEditUpdate,
    EventKind::FavoritesUpdate,
    EventKind::StreamReplaced,
    EventKind::ConnectFailure,
    EventKind::SelfPushNameUpdated,
    EventKind::PictureUpdate,
    EventKind::UserAboutUpdate,
    EventKind::ContactNumberChanged,
    EventKind::StarUpdate,
    EventKind::UndecryptableMessage,
    EventKind::PairingQrCode,
    EventKind::PairingQrCodesExhausted,
    EventKind::Connected,
    EventKind::Disconnected,
    EventKind::LoggedOut,
    EventKind::ClientOutdated,
    EventKind::ServerAck,
    EventKind::Receipt,
    EventKind::ReachoutTimelockUpdate,
    EventKind::TemporaryBan,
    EventKind::Presence,
    EventKind::ChatPresence,
    EventKind::GroupUpdate,
    EventKind::IncomingCall,
    EventKind::MissedCall,
    EventKind::CallEndedElsewhere,
    EventKind::ContactUpdate,
    EventKind::ContactRemoved,
    EventKind::HistorySync,
    EventKind::ArchiveUpdate,
    EventKind::PinUpdate,
    EventKind::MuteUpdate,
    EventKind::MarkChatAsReadUpdate,
    EventKind::ClearChatUpdate,
    EventKind::DeleteChatUpdate,
    EventKind::DeleteMessageForMeUpdate,
    EventKind::PairSuccess,
    EventKind::PairError,
    EventKind::QrScannedWithoutMultidevice,
    EventKind::PairPasskeyRequest,
    EventKind::PairPasskeyConfirmation,
    EventKind::PairPasskeyError,
    EventKind::NewsletterLiveUpdate,
    EventKind::LabelEditUpdate,
    EventKind::LabelAssociationUpdate,
];

type Version = (u32, u32, u32);

pub struct Linked {
    pub(super) db: SqliteDatabase,
    http: Arc<dyn HttpClient>,
    /// Set once WhatsApp refused a version. Until then the library reads the current one each day by itself.
    version: Mutex<Option<Version>>,
    /// Seconds in which a sent message can go out again for a phone that could not open it.
    resend_for: u64,
}

/// A phone that was off for days asks for a message again when it is back. WhatsApp itself drops a linked device after
/// two weeks without its phone.
const RESEND_FOR: i64 = 14 * 86_400;

impl Linked {
    pub async fn open(path: &Path) -> Result<Self> {
        let path = path.to_str().context("the data folder needs a UTF-8 path")?;
        let db = SqliteDatabase::open(path, SqliteDatabaseConfig::default()).await?;
        Ok(Self { db, http: Arc::new(UreqHttpClient::new()), version: Mutex::default(), resend_for: RESEND_FOR as u64 })
    }

    /// Sent messages stay here for a repeat, but never longer than the owner keeps messages.
    pub fn keeping(mut self, keep: crate::keep::Keep) -> Self {
        let most = if keep.no_content { Some(crate::keep::SHORT) } else { keep.messages };
        self.resend_for = most.unwrap_or(RESEND_FOR).min(RESEND_FOR).unsigned_abs();
        self
    }

    /// What the library remembers, and for how long.
    fn memory(&self) -> CacheConfig {
        let mut memory = CacheConfig::default();
        memory.sent_message_ttl_secs = self.resend_for;
        memory
    }
}

/// What a real connection to WhatsApp showed. No number is linked for it.
#[derive(Debug, Serialize)]
pub struct Check {
    pub ok: bool,
    /// The version WhatsApp Web serves right now, and the one this build's protocol tables were made from.
    pub live_version: Option<String>,
    pub built_for: &'static str,
    pub qr_after_ms: Option<u128>,
    pub problem: Option<String>,
}

struct Probe(mpsc::UnboundedSender<LinkEvent>);

#[async_trait]
impl Sink for Probe {
    async fn event(&self, _device: &str, event: LinkEvent) {
        let _ = self.0.send(event);
    }

    async fn inbound(&self, _device: &str, _batch: Vec<Inbound>) -> Result<()> {
        Ok(())
    }
}

/// Connects with the version WhatsApp Web serves now and waits for a QR code. Getting one means the version was
/// accepted, the encrypted handshake works and the pairing request is still understood.
pub async fn check(folder: &Path, wait: Duration) -> Result<Check> {
    let engine = Linked::open(&folder.join("check.db")).await?;
    let mut report =
        Check { ok: false, live_version: None, built_for: WA_WEB_VERSION_STR, qr_after_ms: None, problem: None };
    match fetch_latest_app_version(&engine.http).await {
        Ok((a, b, c)) => {
            report.live_version = Some(format!("{a}.{b}.{c}"));
            *engine.version.lock() = Some((a, b, c));
        }
        Err(e) => {
            report.problem = Some(format!("could not read the WhatsApp Web version: {e:#}"));
            return Ok(report);
        }
    }
    let started = Instant::now();
    let (tx, mut events) = mpsc::unbounded_channel();
    let link = engine.open("check", engine.create().await?, None, "Wigwag", Arc::new(Probe(tx))).await?;
    let answer = tokio::time::timeout(wait, events.recv()).await;
    link.stop().await;
    match answer {
        Ok(Some(LinkEvent::Qr { .. })) => (report.ok, report.qr_after_ms) = (true, Some(started.elapsed().as_millis())),
        Ok(other) => report.problem = Some(format!("WhatsApp answered {other:?} instead of a QR code")),
        Err(_) => report.problem = Some(format!("no QR code within {} seconds", wait.as_secs())),
    }
    Ok(report)
}

struct Session {
    client: Arc<Client>,
    uploaded: Uploaded,
    offers: Arc<Offers>,
    /// Sound goes over UDP, which a proxy for the connection does not carry.
    proxied: bool,
    handle: tokio::sync::Mutex<Option<BotHandle>>,
}

struct Durable {
    device: String,
    sink: Arc<dyn Sink>,
}

/// WhatsApp names one person by phone number or by a hidden id (LID). Wigwag uses the number whenever it is known, so
/// one person stays one chat.
pub(super) fn person(jid: &Jid, other: Option<&Jid>) -> String {
    let plain = jid.to_non_ad().to_string();
    match other {
        Some(other) if plain.ends_with("@lid") => other.to_non_ad().to_string(),
        _ => plain,
    }
}

pub(super) fn readable(body: &wa::Message) -> Option<String> {
    super::read::content(body).text().map(str::to_owned)
}

/// One message as WhatsApp sent it, now or long ago.
pub(super) struct Raw<'a> {
    pub id: String,
    pub chat: String,
    pub sender: String,
    pub from_me: bool,
    pub name: String,
    pub at: i64,
    pub body: &'a wa::Message,
}

/// Nothing for what people never see.
pub(super) fn read(raw: Raw) -> Option<Inbound> {
    let change = super::read::change(raw.body);
    if matches!(change, Some(Change::Nothing)) {
        return None;
    }
    let (reply_to, mentions) = super::read::reply_to(raw.body);
    Some(Inbound {
        id: raw.id,
        chat: raw.chat,
        sender: raw.sender,
        from_me: raw.from_me,
        name: raw.name,
        content: super::read::content(raw.body),
        change,
        reply_to,
        mentions,
        sender_lid: None,
        origin: super::read::origin(raw.body),
        raw: Some(raw.body.encode_to_vec()),
        at: raw.at,
    })
}

/// The chat a message belongs to. What somebody sends through a broadcast list belongs to the chat with that person.
fn place(source: &MessageSource) -> String {
    let chat = source.chat.to_string();
    if !source.is_from_me && chat.ends_with("@broadcast") && chat != "status@broadcast" {
        return person(&source.sender, source.sender_alt.as_ref());
    }
    let other = if source.is_from_me { source.recipient_alt.as_ref() } else { source.sender_alt.as_ref() };
    person(&source.chat, other.filter(|_| !source.is_group))
}

/// The hidden id of the writer, when WhatsApp names it.
pub(super) fn hidden(source: &MessageSource) -> Option<String> {
    let both = [Some(&source.sender), source.sender_alt.as_ref()];
    both.into_iter().flatten().map(|id| id.to_non_ad().to_string()).find(|id| id.ends_with("@lid"))
}

fn inbound(m: &InboundMessage) -> Inbound {
    let source = &m.info.source;
    let (reply_to, mentions) = super::read::reply_to(&m.message);
    let mut change = super::read::change(&m.message);
    if let Some(Change::Revoke { by_admin, .. }) = &mut change {
        *by_admin = m.info.edit == EditAttribute::AdminRevoke;
    }
    Inbound {
        id: m.info.id.to_string(),
        chat: place(source),
        sender: person(&source.sender, source.sender_alt.as_ref()),
        from_me: source.is_from_me,
        name: m.info.push_name.to_string(),
        content: super::read::content(&m.message),
        change,
        reply_to,
        mentions,
        sender_lid: hidden(source),
        origin: super::read::origin(&m.message),
        raw: Some(m.message.encode_to_vec()),
        at: m.info.timestamp.as_secs(),
    }
}

/// The place of a message nobody here can read.
fn lost(info: &MessageInfo, reason: &str) -> Inbound {
    let source = &info.source;
    Inbound {
        id: info.id.to_string(),
        chat: place(source),
        sender: person(&source.sender, source.sender_alt.as_ref()),
        from_me: source.is_from_me,
        name: info.push_name.to_string(),
        content: Content::Unreadable { reason: reason.into() },
        change: None,
        reply_to: None,
        mentions: Vec::new(),
        sender_lid: hidden(source),
        origin: None,
        raw: None,
        at: info.timestamp.as_secs(),
    }
}

#[async_trait]
impl InboundDurabilityHook for Durable {
    async fn on_messages(
        &self,
        _client: Arc<Client>,
        batch: &[InboundMessage],
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let batch = batch.iter().map(|m| guard::work(|| inbound(m)).unwrap_or_else(|_| lost(&m.info, "fault")));
        let batch = batch.collect();
        self.sink.inbound(&self.device, batch).await.map_err(|e| e.into())
    }
}

fn translate(event: &Event, client: &Client) -> Option<LinkEvent> {
    Some(match event {
        Event::PairingQrCode(qr) => LinkEvent::Qr { code: qr.code.clone(), ttl: qr.timeout },
        Event::PairingQrCodesExhausted(_) => LinkEvent::QrExpired,
        Event::PairSuccess(p) => {
            // The phone says `smba` or `smbi` for WhatsApp Business.
            LinkEvent::Paired { business: !p.business_name.is_empty() || p.platform.starts_with("smb") }
        }
        Event::PairError(e) => LinkEvent::LinkFailed {
            reason: "refused",
            message: format!("The phone scanned the code, and linking stopped: {}", e.error),
            todo: "Scan the new code. When it fails again, open WhatsApp on the phone, update it, and look under Linked devices whether four devices are linked already.",
        },
        Event::QrScannedWithoutMultidevice(_) => LinkEvent::LinkFailed {
            reason: "old_whatsapp",
            message: "The WhatsApp on this phone is too old to link devices.".into(),
            todo: "Update WhatsApp on the phone, then scan the new code.",
        },
        Event::Connected(_) => {
            LinkEvent::Online { jid: client.pn()?.to_non_ad().to_string(), name: client.push_name() }
        }
        Event::Disconnected(d) => LinkEvent::Offline { reason: d.reason.to_string() },
        Event::StreamReplaced(_) => LinkEvent::Replaced,
        Event::ConnectFailure(f) => LinkEvent::Refused { code: f.reason.code(), said: f.message.clone() },
        Event::LoggedOut(l) => {
            LinkEvent::LoggedOut { reason: format!("{:?}", l.reason), code: l.reason.code(), on_connect: l.on_connect }
        }
        Event::ClientOutdated(_) => LinkEvent::Outdated,
        Event::ServerAck(a) if a.class.as_deref() == Some("message") => {
            LinkEvent::Ack { id: a.id.clone(), refused: a.error.clone() }
        }
        Event::Receipt(r) if matches!(r.r#type, ReceiptType::Delivered | ReceiptType::Read) => LinkEvent::Receipt {
            ids: r.message_ids.iter().map(ToString::to_string).collect(),
            chat: person(&r.source.chat, r.source.sender_alt.as_ref().filter(|_| !r.source.is_group)),
            from: person(&r.source.sender, r.source.sender_alt.as_ref()),
            lid: hidden(&r.source),
            read: matches!(r.r#type, ReceiptType::Read),
            at: r.timestamp.as_secs(),
        },
        Event::ReachoutTimelockUpdate(u) => {
            let active = u.state.is_active.unwrap_or(false);
            let kind = u.state.enforcement_type.as_ref().map_or_else(|| "463".into(), |k| k.to_string());
            LinkEvent::Restricted {
                until: u.state.time_enforcement_ends.as_ref().and_then(|t| t.parse().ok()),
                reason: active.then_some(kind),
            }
        }
        Event::TemporaryBan(b) => {
            LinkEvent::Banned { code: b.code.code(), reason: b.code.to_string(), seconds: b.expire.as_secs() }
        }
        other => return super::news::translate(other),
    })
}

#[async_trait]
impl Engine for Linked {
    async fn create(&self) -> Result<i32> {
        Ok(self.db.create_device().await?.device_id())
    }

    async fn adopt(&self, keys: &Keys) -> Result<Adopted> {
        let store = self.db.create_device().await?;
        let session = store.device_id();
        match super::moved::store(keys, &store).await {
            Ok((conversations, unreadable)) => Ok(Adopted { session, conversations, unreadable }),
            Err(e) => {
                self.db.remove_device(session).await?;
                Err(e)
            }
        }
    }

    async fn open(
        &self,
        device: &str,
        session: i32,
        proxy: Option<&Proxy>,
        shown: &str,
        sink: Arc<dyn Sink>,
    ) -> Result<Arc<dyn Link>> {
        Ok(Arc::new(self.session(device, session, proxy, shown, sink).await?))
    }

    async fn remove(&self, session: i32) -> Result<()> {
        Ok(self.db.remove_device(session).await?)
    }

    async fn renew(&self) -> Result<bool> {
        let live = fetch_latest_app_version(&self.http).await?;
        Ok(self.version.lock().replace(live) != Some(live))
    }
}

impl Linked {
    async fn session(
        &self,
        device: &str,
        session: i32,
        proxy: Option<&Proxy>,
        shown: &str,
        sink: Arc<dyn Sink>,
    ) -> Result<Session> {
        let durable = Durable { device: device.into(), sink: sink.clone() };
        let device: Arc<str> = device.into();
        let offers = Arc::new(Offers::default());
        let ringing = offers.clone();
        let (whose, whom, here) = (device.clone(), sink.clone(), tokio::runtime::Handle::current());
        let broken = Arc::new(move || {
            let (device, sink) = (whose.clone(), whom.clone());
            here.spawn(async move { sink.event(&device, LinkEvent::Broken).await });
        });
        let mut builder = Bot::builder().with_runtime(Careful { broken });
        if let Some(version) = *self.version.lock() {
            builder = builder.with_version(version);
        }
        let mut http = self.http.clone();
        if let Some(proxy) = proxy {
            http = Arc::new(proxy.http()?);
            let way = TokioWebSocketTransportFactory::new().with_dialer(proxy.clone());
            builder = builder.with_transport_factory(way);
        }
        let bot = builder
            .with_cache_config(self.memory())
            .with_http_client_arc(http)
            .with_backend(self.db.store(session))
            .with_inbound_durability_hook(durable)
            // While a linked device shows itself as online, WhatsApp keeps the phone silent for new messages.
            .with_presence_policy(PresencePolicy::Manual)
            // WhatsApp Web speaks as a browser, and an iPhone files a kind it does not know under "other devices".
            .with_device_props(DevicePropsOverride::new().with_os(shown).with_platform_type(PlatformType::CHROME))
            .on_event_for(&WATCHED, move |event, client| {
                let (device, sink) = (device.clone(), sink.clone());
                ringing.note(&event);
                async move {
                    // Others see the name of this number only after it was told once, which goes without being online.
                    if matches!(&*event, Event::Connected(_) | Event::SelfPushNameUpdated(_)) {
                        let _ = client.presence().set_unavailable().await;
                    }
                    if let Event::UndecryptableMessage(m) = &*event {
                        let reason = match m.unavailable_type {
                            // Reactions, votes and the like, whose loss no phone shows either.
                            _ if m.decrypt_fail_mode == DecryptFailMode::Hide => return,
                            UnavailableType::ViewOnce => "view_once",
                            UnavailableType::Hosted | UnavailableType::Bot => "phone_only",
                            _ => "waiting",
                        };
                        if let Err(e) = sink.inbound(&device, vec![lost(&m.info, reason)]).await {
                            tracing::error!(device = %device, error = %format!("{e:#}"), "could not store a WhatsApp event");
                        }
                        return;
                    }
                    let connected = matches!(&*event, Event::Connected(_));
                    if let Ok(Some(event)) = guard::work(|| translate(&event, &client)) {
                        sink.event(&device, event).await;
                    }
                    if connected && let (Some(own), Some(lid)) = (client.pn(), client.lid()) {
                        let (id, lid) = (own.to_non_ad().to_string(), Some(lid.to_non_ad().to_string()));
                        sink.event(&device, LinkEvent::People(vec![super::Known { id, lid, ..super::Known::default() }])).await;
                    }
                }
            })
            .build()
            .await?;
        let client = bot.client();
        Ok(Session {
            client,
            uploaded: Uploaded::default(),
            offers,
            proxied: proxy.is_some(),
            handle: tokio::sync::Mutex::new(Some(bot.spawn())),
        })
    }
}

#[async_trait]
impl Link for Session {
    async fn prepare(&self, message: &Outgoing) -> Result<Vec<u8>, SendFailure> {
        Ok(compose(&self.client, &self.uploaded, message).await?.encode_to_vec())
    }

    async fn download(&self, raw: &[u8], to: PathBuf) -> Result<(), ApiError> {
        super::read::download(&self.client, raw, to).await
    }

    async fn unseal(&self, vote: Sealed) -> Option<Vec<String>> {
        super::read::unseal(&self.client, vote).await
    }

    async fn send(&self, message: &Outgoing) -> Result<(), SendFailure> {
        let permanent = |code, reason: String| SendFailure::Permanent { code, reason };
        let to: Jid = message.chat.parse().map_err(|_| permanent("INVALID_JID", "The address is not valid.".into()))?;
        let id =
            message.id.clone().try_into().map_err(|_| permanent("INVALID_ID", "The message id is empty.".into()))?;
        let body = match &message.raw {
            Some(raw) => wa::Message::decode_from_slice(raw).map_err(|e| permanent("BROKEN_MESSAGE", e.to_string()))?,
            None => compose(&self.client, &self.uploaded, message).await?,
        };
        if message.chat.ends_with("@newsletter") && !message.content.clone().files().is_empty() {
            return super::channel::send(&self.client, &self.uploaded, message, to, body).await;
        }
        if message.chat == "status@broadcast" {
            return super::channel::status(&self.client, message, body).await;
        }
        let mut options = SendOptions::default().with_message_id(id);
        if let Some(seconds) = message.extras.disappearing_seconds.filter(|s| *s > 0) {
            options = options.with_ephemeral_expiration(seconds);
        }
        let request = SendRequest::new(&to, body).with_options(options);
        match self.client.send(request).await {
            Ok(_) => Ok(()),
            Err(e @ SendError::NoRecipientDevice(_)) => Err(permanent("NOT_ON_WHATSAPP", e.to_string())),
            Err(e @ (SendError::InvalidRequest(_) | SendError::PrimaryDeviceRejected(_))) => {
                Err(permanent("WA_REFUSED", e.to_string()))
            }
            Err(e) => Err(SendFailure::Retry(e.to_string())),
        }
    }

    async fn act(&self, action: Action) -> Result<Value, ApiError> {
        super::actions::run(&self.client, action).await
    }

    async fn dial(&self, to: &str, wires: Wires) -> Result<Arc<dyn Talk>, ApiError> {
        voice::direct(self.proxied)?;
        voice::dial(&self.client, to, wires).await
    }

    async fn pick_up(&self, call: &str, wires: Wires) -> Result<Arc<dyn Talk>, ApiError> {
        voice::direct(self.proxied)?;
        voice::pick_up(&self.client, &self.offers, call, wires).await
    }

    async fn pair_code(&self, phone: &str) -> Result<String> {
        let options = PairCodeOptions { phone_number: phone.into(), ..Default::default() };
        self.client.pair_with_code(options).await.map_err(|e| anyhow!("{e}"))
    }

    async fn answer_passkey(&self, answer: Vec<u8>, credential: Vec<u8>) -> Result<()> {
        self.client.send_passkey_response(Assertion::new(answer, credential)).await.map_err(|e| anyhow!("{e}"))
    }

    async fn confirm_passkey(&self) -> Result<()> {
        self.client.send_passkey_confirmation().await.map_err(|e| anyhow!("{e}"))
    }

    async fn logout(&self) -> bool {
        let report = self.client.logout().await;
        tracing::debug!(?report, "logged out");
        matches!(report.deregistration, DeregistrationOutcome::Confirmed)
    }

    async fn stop(&self) {
        if let Some(handle) = self.handle.lock().await.take() {
            // Called from inside this session's own event handler too, so it must not wait for that handler.
            tokio::spawn(async move { handle.shutdown().await });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Proxies and routers forget a connection that says nothing, many of them after a minute.
    #[test]
    fn a_quiet_connection_gives_a_sign_of_life_twice_a_minute() {
        assert!(whatsapp_rust::wacore::protocol::keepalive::KEEP_ALIVE_INTERVAL_MAX.as_secs() <= 30);
    }

    /// Such a phone asks for the messages it could not open when it is back.
    #[tokio::test]
    async fn sent_messages_stay_two_weeks_for_a_phone_that_was_off() {
        let folder = tempfile::tempdir().unwrap();
        for (messages, no_content, seconds) in [(0, false, 14 * 86_400), (3, false, 3 * 86_400), (0, true, 600)] {
            let keep = crate::keep::Keep::days(30, messages, None, no_content);
            let engine = Linked::open(&folder.path().join("keys.db")).await.unwrap().keeping(keep);
            assert_eq!(engine.memory().sent_message_ttl_secs, seconds);
        }
    }

    /// The phone goes silent for new messages while a linked device shows itself as online.
    #[tokio::test]
    async fn a_linked_number_leaves_the_phone_ringing() {
        let folder = tempfile::tempdir().unwrap();
        let engine = Linked::open(&folder.path().join("keys.db")).await.unwrap();
        let session = engine.create().await.unwrap();
        // Nothing listens there, so this test never reaches WhatsApp.
        let nowhere = Proxy::parse("socks5://127.0.0.1:9").unwrap();
        let sink = Arc::new(Probe(mpsc::unbounded_channel().0));
        let link = engine.session("shop", session, Some(&nowhere), "Wigwag", sink).await.unwrap();
        assert_eq!(link.client.presence_policy(), PresencePolicy::Manual);
        link.stop().await;
    }

    #[test]
    fn a_message_of_a_broadcast_list_belongs_to_its_writer() {
        let from = |chat: &str| MessageSource {
            chat: chat.parse().unwrap(),
            sender: "111222333@lid".parse().unwrap(),
            sender_alt: Some("6281234567890@s.whatsapp.net".parse().unwrap()),
            is_group: true,
            ..Default::default()
        };
        assert_eq!(place(&from("1700000000@broadcast")), "6281234567890@s.whatsapp.net");
        assert_eq!(place(&from("status@broadcast")), "status@broadcast");
        assert_eq!(place(&from("120363000000000001@g.us")), "120363000000000001@g.us");
    }

    /// The library sends only what is asked for, and a simulation cannot show that one is missing.
    #[test]
    fn every_event_we_read_is_asked_for() {
        let asked: Vec<String> = WATCHED.iter().map(|kind| format!("{kind:?}")).collect();
        for source in [include_str!("linked.rs"), include_str!("news.rs")] {
            for part in source.split(" Event::").skip(1) {
                let name: String = part.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
                assert!(name.is_empty() || asked.contains(&name), "{name} is read but not in WATCHED");
            }
        }
    }
}
