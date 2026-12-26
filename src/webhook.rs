//! Webhooks. Every event is stored in the same transaction as the change it reports, then delivered until the receiver
//! answers 2xx.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use hmac::{Hmac, KeyInit, Mac};
use parking_lot::RwLock;
use rusqlite::{Connection, OptionalExtension, Row, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Sha256;
use tokio::task::JoinSet;

use crate::chatwoot::{Bridges, RECEIVER};
use crate::core::{ApiError, Core, STATUS, Settings, now};
use crate::guard;
use crate::health::Counts;
use crate::ops::types::Address;

const WAITS: [i64; 10] = [5, 15, 60, 300, 900, 3600, 7200, 14400, 28800, 28800];
/// Receivers served at the same time.
const LANES: usize = 64;
/// The receiver from the server's configuration. It serves devices without a webhook of their own.
const CONFIGURED: &str = "server";
/// The event of a test.
const SAMPLE: &str = "test";
const REMOVED: &str = "The webhook or its address was removed.";

pub fn rfc3339(at: i64) -> String {
    jiff::Timestamp::from_second(at).map(|t| t.to_string()).unwrap_or_default()
}

/// What a webhook wants. Kept as JSON, so a new filter needs no change of the table.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Wish {
    /// Where to send the events. Several addresses are separated by commas.
    pub url: String,
    /// Signs every request. The server's own secret is used when you leave it out.
    pub secret: Option<String>,
    /// Event names, or `message.*` for a group of them. Empty means every event but `message.sent`, so that a bot that
    /// answers everything never answers itself.
    pub events: Vec<String>,
    /// Only events of these chats. Empty means every chat.
    pub chats: Vec<Address>,
    pub skip_groups: bool,
    /// Leave out chats with one person.
    pub skip_direct: bool,
    pub skip_channels: bool,
    pub skip_statuses: bool,
    /// Only messages of these kinds, such as `text` or `image`. Empty means every kind. Other events are not affected.
    pub kinds: Vec<String>,
    /// Put the file of a message into its event as base64 when it is at most this many megabytes. Zero puts in none.
    #[schemars(range(max = 50))]
    pub embed_files_mb: u32,
    /// Leave out what this number sent itself.
    pub skip_own: bool,
    /// Extra headers for the receiver, such as an authorization.
    pub headers: BTreeMap<String, String>,
    /// Accept a certificate that cannot be verified. Only for a receiver on your own network.
    pub accept_invalid_certificate: bool,
    pub paused: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Webhook {
    pub id: String,
    /// Nothing means every device.
    pub device: Option<String>,
    /// Without the secret and without the values of the headers.
    #[serde(flatten)]
    pub wish: Wish,
    pub has_secret: bool,
    pub created_at: i64,
    /// How the newest call that was tried went.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<Last>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Last {
    /// `delivered`, `waiting` or `failed`.
    pub state: &'static str,
    pub status: Option<i64>,
    pub error: Option<String>,
    pub at: i64,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Delivery {
    pub id: i64,
    /// Sent along as `X-Webhook-Request-Id`, the same for every attempt.
    pub request_id: String,
    pub webhook: String,
    /// Where it was sent, without a password and without what follows a question mark.
    pub url: String,
    pub device: String,
    /// The person or group it is about, when their name is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub event: String,
    /// `delivered`, `waiting` or `failed`.
    pub state: &'static str,
    pub attempts: i64,
    /// The status code of the last answer.
    pub status: Option<i64>,
    pub error: Option<String>,
    pub took_ms: Option<i64>,
    pub created_at: i64,
    pub next_at: Option<i64>,
    pub body: Value,
}

/// Every webhook, kept in memory because each event asks for them.
pub struct Webhooks {
    server: Wish,
    secret: String,
    all: RwLock<Vec<Webhook>>,
    pub chatwoot: Bridges,
    /// One that checks certificates and one that accepts any. Made at the first delivery.
    clients: [OnceLock<reqwest::Client>; 2],
}

fn urls(list: &str) -> impl Iterator<Item = &str> {
    list.split(',').map(str::trim).filter(|u| !u.is_empty())
}

fn matches(wish: &Wish, event: &str, payload: &Value) -> bool {
    let chat = payload["chat_id"].as_str().unwrap_or_default();
    let named = |wanted: &String| match wanted.trim().strip_suffix('*') {
        Some(start) => event.starts_with(start),
        None => event.eq_ignore_ascii_case(wanted.trim()),
    };
    !wish.paused
        // A bot that answers whatever it hears would answer itself, so what a program sent is told only when asked for.
        && ((wish.events.is_empty() && event != "message.sent") || wish.events.iter().any(named))
        && (wish.chats.is_empty() || wish.chats.iter().any(|c| c.0 == chat))
        && !(wish.skip_groups && chat.ends_with("@g.us"))
        && !(wish.skip_direct && (chat.ends_with("@s.whatsapp.net") || chat.ends_with("@lid")))
        && !(wish.skip_channels && (chat.ends_with("@newsletter") || event.starts_with("newsletter.")))
        && !(wish.skip_statuses && chat == STATUS)
        && (wish.kinds.is_empty()
            || payload["type"].is_null()
            || !matches!(event, "message" | "message.sent")
            || wish.kinds.iter().any(|kind| payload["type"] == kind.trim()))
        && !(wish.skip_own && payload["is_from_me"] == true)
}

impl Webhooks {
    pub fn open(c: &Connection, settings: &Settings) -> rusqlite::Result<Self> {
        let events = settings.webhook_events.iter().flat_map(|e| e.split(',')).map(|e| e.trim().to_owned());
        let server = Wish {
            url: settings.webhook_url.clone().unwrap_or_default(),
            events: events.filter(|e| !e.is_empty()).collect(),
            ..Wish::default()
        };
        let all = c
            .prepare("SELECT id, device_id, config, created_at FROM webhooks ORDER BY created_at, id")?
            .query_map([], |r| {
                let wish: Wish = serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default();
                Ok(Webhook {
                    id: r.get(0)?,
                    device: r.get(1)?,
                    has_secret: wish.secret.is_some(),
                    wish,
                    created_at: r.get(3)?,
                    last: None,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Self {
            server,
            secret: settings.webhook_secret.clone(),
            all: RwLock::new(all),
            chatwoot: Bridges::open(c, settings.chatwoot.clone())?,
            clients: Default::default(),
        })
    }

    fn http(&self, any_certificate: bool) -> &reqwest::Client {
        self.clients[usize::from(any_certificate)].get_or_init(|| client(any_certificate))
    }

    fn receivers(&self, device: &str, event: &str, payload: &Value) -> Vec<(String, String)> {
        let all = self.all.read();
        let has_own = all.iter().any(|w| w.device.as_deref() == Some(device));
        let mine = all.iter().filter(|w| w.device.as_deref().is_none_or(|d| d == device));
        let mut found: Vec<(&str, &Wish)> = mine.map(|w| (w.id.as_str(), &w.wish)).collect();
        if !has_own {
            found.push((CONFIGURED, &self.server));
        }
        found.retain(|(_, wish)| matches(wish, event, payload));
        let each = |(id, wish): (&str, &Wish)| -> Vec<(String, String)> {
            urls(&wish.url).map(|url| (id.to_owned(), url.to_owned())).collect()
        };
        let bridge = self.chatwoot.wants(device, event, payload).map(|url| (RECEIVER.to_owned(), url));
        found.into_iter().flat_map(each).chain(bridge).collect()
    }

    fn wish(&self, id: &str) -> Option<Wish> {
        if id == CONFIGURED {
            return Some(self.server.clone()).filter(|w| !w.url.is_empty());
        }
        self.all.read().iter().find(|w| w.id == id).map(|w| w.wish.clone())
    }
}

/// Stores an event and its deliveries.
pub fn enqueue(c: &Connection, hooks: &Webhooks, device: &str, event: &str, payload: &Value) -> rusqlite::Result<()> {
    let at = now();
    // The last events of a device may come after it was removed, and nothing of it stays then.
    let sql = "INSERT INTO events (device_id, event, data, at) SELECT ?1, ?2, ?3, ?4
        WHERE EXISTS (SELECT 1 FROM devices WHERE id = ?1)";
    if c.prepare_cached(sql)?.execute(params![device, event, payload.to_string(), at])? == 0 {
        return Ok(());
    }
    address(c, hooks, device, event, payload, at, None).map(drop)
}

/// Puts an event of the moment `at` into the queue of everyone who asked for it, or of `only` one of them.
pub fn address(
    c: &Connection,
    hooks: &Webhooks,
    device: &str,
    event: &str,
    payload: &Value,
    at: i64,
    only: Option<&str>,
) -> rusqlite::Result<usize> {
    let mut receivers = hooks.receivers(device, event, payload);
    receivers.retain(|(webhook, _)| only.is_none_or(|id| id == webhook));
    if receivers.is_empty() {
        return Ok(0);
    }
    let jid: Option<Option<String>> =
        c.prepare_cached("SELECT jid FROM devices WHERE id = ?1")?.query_row([device], |r| r.get(0)).optional()?;
    let Some(jid) = jid else { return Ok(0) };
    let mut body = json!({ "event": event, "device_id": device, "timestamp": rfc3339(at), "payload": payload });
    if event.starts_with("message")
        && let Some(place) = hooks.chatwoot.place(c, device, payload)?
    {
        body["payload"]["chatwoot"] = place;
    }
    if let Some(jid) = jid {
        body["device_jid"] = jid.into();
    }
    let (body, count) = (body.to_string(), receivers.len());
    for (webhook, url) in receivers {
        c.prepare_cached(
            "INSERT INTO deliveries (request_id, webhook_id, url, device_id, event, body, next_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
        )?
        .execute(params![uuid::Uuid::new_v4().to_string(), webhook, url, device, event, body, now()])?;
    }
    Ok(count)
}

/// The deliveries of the webhooks there are that name a message, newest first, among the last `most` since it was made.
pub fn about(c: &Connection, device: &str, id: &str, since: i64, most: i64) -> rusqlite::Result<Vec<Delivery>> {
    c.prepare_cached(&format!(
        "{DELIVERY} WHERE seq > (SELECT coalesce(max(seq), 0) FROM deliveries) - ?4 AND created_at >= ?3
            AND device_id = ?1 AND instr(body, ?2)
            AND (webhook_id IN ('{CONFIGURED}', '{RECEIVER}') OR webhook_id IN (SELECT id FROM webhooks)) ORDER BY seq DESC LIMIT 50"
    ))?
    .query_map(params![device, id, since, most], delivery)?
    .collect()
}

/// What still waits for an address that is gone goes to the one written in its place, or ends when there is none.
fn readdress(c: &Connection, webhook: &str, old: &str, new: &str) -> rusqlite::Result<()> {
    let mut instead = urls(new).filter(|url| !urls(old).any(|u| u == *url));
    for gone in urls(old).filter(|url| !urls(new).any(|u| u == *url)) {
        match instead.next() {
            Some(url) => c.execute(
                "UPDATE deliveries SET url = ?3 WHERE webhook_id = ?1 AND url = ?2",
                params![webhook, gone, url],
            )?,
            None => c.execute(
                "UPDATE deliveries SET next_at = NULL, error = ?3
                 WHERE webhook_id = ?1 AND url = ?2 AND next_at IS NOT NULL",
                params![webhook, gone, REMOVED],
            )?,
        };
    }
    Ok(())
}

struct Parcel {
    seq: i64,
    request_id: String,
    body: String,
    attempts: i64,
}

fn sign(secret: &str, parts: &[&[u8]]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes a key of any length");
    parts.iter().for_each(|p| mac.update(p));
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

async fn post(
    http: &reqwest::Client,
    url: &str,
    wish: &Wish,
    server_secret: &str,
    parcel: &Parcel,
) -> (Option<u16>, Option<String>) {
    let secret = wish.secret.as_deref().unwrap_or(server_secret);
    let at = now().to_string();
    let mut request = http
        .post(url)
        .header("Content-Type", "application/json")
        .header("X-Hub-Signature-256", sign(secret, &[parcel.body.as_bytes()]))
        .header("X-Webhook-Request-Id", &parcel.request_id)
        .header("X-Webhook-Attempt", (parcel.attempts + 1).to_string())
        .header("X-Webhook-Signature-256", sign(secret, &[at.as_bytes(), b".", parcel.body.as_bytes()]))
        .header("X-Webhook-Timestamp", at);
    for (name, value) in &wish.headers {
        request = request.header(name, value);
    }
    match request.body(parcel.body.clone()).send().await {
        Ok(answer) => {
            let status = answer.status();
            let error = (!status.is_success()).then(|| format!("The receiver answered {status}."));
            (Some(status.as_u16()), error)
        }
        Err(e) if e.is_timeout() => (None, Some("The receiver did not answer in 15 seconds.".into())),
        Err(e) => (None, Some(cause(&e))),
    }
}

/// The innermost reason, such as "connection refused". The address stays out of the log.
pub(crate) fn cause(e: &reqwest::Error) -> String {
    let mut inner: &dyn std::error::Error = e;
    while let Some(next) = inner.source() {
        inner = next;
    }
    let here = e.url().and_then(|u| u.host_str()).is_some_and(|h| matches!(h, "localhost" | "127.0.0.1" | "[::1]"));
    let boxed = || ["/.dockerenv", "/run/.containerenv"].iter().any(|mark| std::path::Path::new(mark).exists());
    explain(&inner.to_string(), here && boxed())
}

fn explain(why: &str, own_container: bool) -> String {
    if own_container {
        return "Nothing answers there. Inside a container, localhost is the container itself: use the name of the other \
                container, or host.docker.internal for a program on the server."
            .into();
    }
    if why.contains("invalid peer certificate") {
        return "The certificate of the receiver is not trusted. Renew it, or allow it with accept_invalid_certificate."
            .into();
    }
    format!("The receiver could not be reached: {why}")
}

fn client(any_certificate: bool) -> reqwest::Client {
    crate::tls::client(if any_certificate { crate::tls::accepting_anything() } else { crate::tls::trusting() })
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("the HTTP client starts")
}

/// Webhook, address and device.
type Lane = (String, String, String);

/// The next events per webhook and device, leaving out those that are being served.
fn due(c: &Connection, busy: &str) -> rusqlite::Result<BTreeMap<Lane, Vec<Parcel>>> {
    let mut lanes: BTreeMap<Lane, Vec<Parcel>> = BTreeMap::new();
    let mut rows = c.prepare_cached(
        "SELECT seq, request_id, body, attempts, webhook_id, url, device_id FROM deliveries
         WHERE next_at <= ?1 AND webhook_id || ' ' || url || ' ' || device_id NOT IN (SELECT value FROM json_each(?2))
         ORDER BY next_at, seq LIMIT 512",
    )?;
    let mut rows = rows.query(params![now(), busy])?;
    while let Some(r) = rows.next()? {
        let parcel = Parcel { seq: r.get(0)?, request_id: r.get(1)?, body: r.get(2)?, attempts: r.get(3)? };
        lanes.entry((r.get(4)?, r.get(5)?, r.get(6)?)).or_default().push(parcel);
    }
    Ok(lanes)
}

/// One lane per webhook and device: events of one device arrive in order, and a slow receiver holds up only itself.
pub async fn deliver(core: Arc<Core>) {
    let mut busy: HashSet<String> = HashSet::new();
    let mut working: JoinSet<String> = JoinSet::new();
    loop {
        if working.len() < LANES {
            let taken = serde_json::to_string(&busy).unwrap_or_else(|_| "[]".into());
            let lanes = core.store.read(move |c| due(c, &taken)).await.unwrap_or_else(|e| {
                tracing::error!(error = %format!("{e:#}"), "could not read the webhook outbox");
                BTreeMap::new()
            });
            for ((webhook, url, device), parcels) in lanes.into_iter().take(LANES - working.len()) {
                let lane = format!("{webhook} {url} {device}");
                busy.insert(lane.clone());
                let core = core.clone();
                working.spawn(async move {
                    if guard::task(core.serve_receiver(&webhook, &url, &device, parcels)).await.is_err() {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                    }
                    lane
                });
            }
        }
        tokio::select! {
            () = core.hooks_due.notified() => {}
            () = tokio::time::sleep(Duration::from_secs(2)) => {}
            Some(done) = working.join_next() => match done {
                Ok(lane) => { busy.remove(&lane); }
                Err(_) => busy.clear(),
            }
        }
    }
}

fn state(done: Option<i64>, next: Option<i64>) -> &'static str {
    match (done, next) {
        (Some(_), _) => "delivered",
        (None, Some(_)) => "waiting",
        (None, None) => "failed",
    }
}

/// An address as anybody may see it who may read messages.
fn place(url: &str) -> String {
    let Ok(mut url) = reqwest::Url::parse(url) else { return String::new() };
    let _ = (url.set_username(""), url.set_password(None));
    url.set_query(None);
    url.set_fragment(None);
    url.into()
}

fn delivery(r: &Row) -> rusqlite::Result<Delivery> {
    let (done, next): (Option<i64>, Option<i64>) = (r.get(7)?, r.get(8)?);
    Ok(Delivery {
        id: r.get(0)?,
        request_id: r.get(1)?,
        webhook: r.get(2)?,
        device: r.get(3)?,
        event: r.get(4)?,
        body: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
        attempts: r.get(6)?,
        state: state(done, next),
        next_at: next,
        status: r.get(9)?,
        error: r.get(10)?,
        took_ms: r.get(11)?,
        created_at: r.get(12)?,
        url: place(&r.get::<_, String>(13)?),
        name: r.get(14)?,
    })
}

const DELIVERY: &str = "SELECT seq, request_id, webhook_id, device_id, event, body, attempts, done_at, next_at, status,
    error, took_ms, created_at, url,
    (SELECT coalesce(p.saved_name, c.name, p.own_name) FROM chats c LEFT JOIN people p ON p.device_id = c.device_id
        AND p.id = c.chat WHERE c.device_id = deliveries.device_id AND c.chat = body ->> '$.payload.chat_id')
    FROM deliveries";

/// How it went with a receiver: the newest one that was tried, or the newest at all when a thousand wait behind a
/// receiver that is off.
pub(crate) fn last_of(c: &Connection, webhook: &str, device: Option<&str>) -> rusqlite::Result<Option<Last>> {
    let sql = "SELECT done_at, next_at, status, error, created_at FROM (SELECT * FROM deliveries WHERE webhook_id = ?1
        AND (?2 IS NULL OR device_id = ?2) ORDER BY seq DESC LIMIT 1000) ORDER BY attempts > 0 DESC, seq DESC LIMIT 1";
    let read = |r: &Row| {
        let done: Option<i64> = r.get(0)?;
        let at = done.map_or_else(|| r.get(4), Ok)?;
        Ok(Last { state: state(done, r.get(1)?), status: r.get(2)?, error: r.get(3)?, at })
    };
    c.prepare_cached(sql)?.query_row(params![webhook, device], read).optional()
}

fn missing(id: &str) -> ApiError {
    ApiError::new(404, "WEBHOOK_NOT_FOUND", format!("There is no webhook \"{id}\"."))
}

/// The webhook that belongs to a device from its creation, the only kind GOWA knows.
pub fn own(device: &str) -> String {
    format!("device:{device}")
}

pub fn check(wish: &Wish) -> Result<(), ApiError> {
    let bad = |text: String| Err(ApiError::new(400, "VALIDATION_ERROR", text));
    if urls(&wish.url).next().is_none() {
        return bad("url: write where to send the events.".into());
    }
    for url in urls(&wish.url) {
        if !reqwest::Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host()) {
            return bad(format!("url: \"{url}\" is not a web address."));
        }
    }
    for (name, value) in &wish.headers {
        let fine = reqwest::header::HeaderName::from_bytes(name.as_bytes()).is_ok()
            && reqwest::header::HeaderValue::from_str(value).is_ok();
        let ours =
            name.to_ascii_lowercase().starts_with("x-webhook-") || name.eq_ignore_ascii_case("x-hub-signature-256");
        if !fine || ours {
            return bad(format!("headers: \"{name}\" cannot be used."));
        }
    }
    Ok(())
}

impl Core {
    async fn serve_receiver(&self, webhook: &str, url: &str, device: &str, parcels: Vec<Parcel>) {
        for parcel in parcels {
            let (seq, attempts, start) = (parcel.seq, parcel.attempts, Instant::now());
            let answer = if webhook == RECEIVER {
                match self.webhooks.chatwoot.wish(device).filter(|w| w.url == url && !w.paused) {
                    Some(wish) => Some(self.tell_chatwoot(&wish, &parcel.body, parcel.attempts).await),
                    None => None,
                }
            } else {
                match self.webhooks.wish(webhook).filter(|w| urls(&w.url).any(|u| u == url)) {
                    Some(wish) => {
                        let parcel = self.with_file(device, wish.embed_files_mb, parcel).await;
                        let http = self.webhooks.http(wish.accept_invalid_certificate);
                        Some(post(http, url, &wish, &self.webhooks.secret, &parcel).await)
                    }
                    None => None,
                }
            };
            let Some((status, error)) = answer else {
                let sql = "UPDATE deliveries SET next_at = NULL, error = ?3 WHERE seq = ?1 AND url = ?2";
                let gone = url.to_owned();
                let _ = self.store.write(move |c| c.execute(sql, params![seq, gone, REMOVED])).await;
                continue;
            };
            let took = start.elapsed().as_millis() as i64;
            let failed = error.is_some();
            let health = &self.health;
            Counts::add(if failed { &health.webhooks_refused } else { &health.webhooks_delivered }, 1);
            let wait = WAITS.get(attempts as usize);
            let next = wait.filter(|_| failed).map(|w| now() + w);
            let done = (!failed).then(now);
            let saved = self.store.write(move |c| {
                c.prepare_cached(
                    "UPDATE deliveries SET attempts = attempts + 1, status = ?2, error = ?3, took_ms = ?4,
                        next_at = iif(next_at IS NULL, NULL, ?5), done_at = ?6 WHERE seq = ?1",
                )?
                .execute(params![seq, status, error, took, next, done])
            });
            if saved.await.is_err() || failed {
                break;
            }
        }
    }

    /// The event with the file of its message inside, when the receiver wants that. The queue holds it without the file.
    async fn with_file(&self, device: &str, most_mb: u32, mut parcel: Parcel) -> Parcel {
        if most_mb == 0 {
            return parcel;
        }
        let Ok(mut body) = serde_json::from_str::<Value>(&parcel.body) else { return parcel };
        let id = body["payload"]["id"].as_str().map(str::to_owned);
        let (true, Some(id)) = (matches!(body["event"].as_str(), Some("message" | "message.sent")), id) else {
            return parcel;
        };
        let holds = self.message(device, &id).await.ok().and_then(|m| m.content).is_some_and(|c| c.file().is_some());
        if !holds {
            return parcel;
        }
        let most = u64::from(most_mb) * 1024 * 1024;
        let found = async {
            let media = self.message_file(device, &id).await?;
            let path = self.media.here(media.id.as_deref().unwrap_or_default()).await?;
            let path = path.ok_or_else(|| ApiError::new(404, "MEDIA_NOT_FOUND", "The file is gone."))?;
            let size = tokio::fs::metadata(&path).await.map_err(anyhow::Error::from)?.len();
            if size > most {
                let text = format!("The file has {size} bytes, and this webhook takes {most}.");
                return Err(ApiError::new(413, "FILE_TOO_LARGE", text));
            }
            let bytes = tokio::fs::read(&path).await.map_err(anyhow::Error::from)?;
            let file = BASE64_STANDARD.encode(bytes);
            Ok::<_, ApiError>(json!({ "mime": media.mime, "name": media.name, "size": size, "base64": file }))
        };
        body["payload"]["file"] = found.await.unwrap_or_else(|e| json!({ "error_code": e.code, "error": e.message }));
        parcel.body = body.to_string();
        parcel
    }

    pub async fn list_webhooks(&self, device: Option<&str>) -> Result<Vec<Webhook>, ApiError> {
        let mut found: Vec<Webhook> = {
            let all = self.webhooks.all.read();
            all.iter().filter(|w| device.is_none() || w.device.as_deref() == device).cloned().map(shown).collect()
        };
        let with_last = self.store.read(move |c| {
            for one in &mut found {
                one.last = last_of(c, &one.id, None)?;
            }
            Ok(found)
        });
        Ok(with_last.await?)
    }

    pub fn webhook(&self, id: &str) -> Result<Webhook, ApiError> {
        let all = self.webhooks.all.read();
        all.iter().find(|w| w.id == id).cloned().map(shown).ok_or_else(|| missing(id))
    }

    /// With its secret, for changing only some of its fields.
    pub fn webhook_wish(&self, id: &str) -> Result<Wish, ApiError> {
        self.webhooks.wish(id).ok_or_else(|| missing(id))
    }

    pub async fn save_webhook(&self, id: String, device: Option<String>, mut wish: Wish) -> Result<Webhook, ApiError> {
        check(&wish)?;
        // An empty secret takes the own secret away. Signing with an empty key would protect nothing.
        wish.secret = wish.secret.filter(|s| !s.is_empty());
        let text = serde_json::to_string(&wish).map_err(anyhow::Error::from)?;
        let (row, owner, at) = (id.clone(), device.clone(), now());
        let before = self.webhooks.wish(&id).unwrap_or_default().url;
        let after = wish.url.clone();
        self.store
            .write(move |c| {
                readdress(c, &row, &before, &after)?;
                c.execute(
                    "INSERT INTO webhooks (id, device_id, config, created_at) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT DO UPDATE SET config = ?3",
                    params![row, owner, text, at],
                )
            })
            .await?;
        {
            let mut all = self.webhooks.all.write();
            match all.iter_mut().find(|w| w.id == id) {
                Some(known) => (known.has_secret, known.wish) = (wish.secret.is_some(), wish),
                None => {
                    let has_secret = wish.secret.is_some();
                    all.push(Webhook { id: id.clone(), device, wish, has_secret, created_at: at, last: None });
                }
            }
        }
        self.webhook(&id)
    }

    pub async fn remove_webhook(&self, id: &str) -> Result<(), ApiError> {
        self.webhook(id)?;
        let row = id.to_owned();
        self.store
            .write(move |c| {
                let waiting = "UPDATE deliveries SET next_at = NULL, error = ?2
                    WHERE webhook_id = ?1 AND next_at IS NOT NULL";
                c.execute(waiting, params![row, REMOVED])?;
                c.execute("DELETE FROM webhooks WHERE id = ?1", [row])
            })
            .await?;
        self.webhooks.all.write().retain(|w| w.id != id);
        Ok(())
    }

    pub(crate) fn forget_webhooks_of(&self, device: &str) {
        self.webhooks.all.write().retain(|w| w.device.as_deref() != Some(device));
        self.webhooks.chatwoot.forget(device);
    }

    /// Sends one sample event now and tells what the receiver answered. It stays in the list of deliveries.
    pub async fn test_webhook(&self, id: &str) -> Result<Tested, ApiError> {
        let wish = self.webhook_wish(id)?;
        let payload = json!({ "text": "This is a test from Wigwag." });
        let body = json!({ "event": SAMPLE, "device_id": null, "timestamp": rfc3339(now()), "payload": payload });
        let parcel =
            Parcel { seq: 0, request_id: uuid::Uuid::new_v4().to_string(), body: body.to_string(), attempts: 0 };
        let device = self.webhook(id)?.device;
        let (start, at) = (Instant::now(), now());
        let http = self.webhooks.http(wish.accept_invalid_certificate);
        let first = urls(&wish.url).next().unwrap_or_default().to_owned();
        let (status, error) = post(http, &first, &wish, &self.webhooks.secret, &parcel).await;
        let took_ms = start.elapsed().as_millis() as u64;
        let (row, why, done) = (id.to_owned(), error.clone(), error.is_none().then(now));
        // Each delivery belongs to a device. A gateway without one has nowhere to write the test down.
        let kept = self.store.write(move |c| {
            c.query_row(
                "INSERT INTO deliveries (request_id, webhook_id, url, device_id, event, body, attempts, done_at, status, error,
                    took_ms, created_at)
                 SELECT ?1, ?2, ?3, id, ?4, ?5, 1, ?6, ?7, ?8, ?9, ?10 FROM devices WHERE id = coalesce(?11, id)
                 ORDER BY created_at LIMIT 1 RETURNING seq",
                params![
                    parcel.request_id, row, first, SAMPLE, parcel.body, done, status, why, took_ms as i64, at, device
                ],
                |r| r.get(0),
            )
            .optional()
        });
        Ok(Tested { ok: error.is_none(), status, error, took_ms, delivery: kept.await? })
    }

    pub async fn deliveries(
        &self,
        webhook: Option<String>,
        state: Option<String>,
        before: Option<i64>,
        limit: i64,
    ) -> Result<Vec<Delivery>, ApiError> {
        let found = self.store.read(move |c| {
            c.prepare_cached(&format!(
                "{DELIVERY} WHERE seq < ?1 AND (?2 IS NULL OR webhook_id = ?2) AND (?3 IS NULL OR ?3 =
                    CASE WHEN done_at IS NOT NULL THEN 'delivered' WHEN next_at IS NOT NULL THEN 'waiting' ELSE 'failed' END)
                 ORDER BY seq DESC LIMIT ?4"
            ))?
            .query_map(params![before.unwrap_or(i64::MAX), webhook, state, limit.clamp(1, 200)], delivery)?
            .collect()
        });
        Ok(found.await?)
    }

    pub fn delivery_device(&self, id: i64) -> Result<String, ApiError> {
        let sql = "SELECT device_id FROM deliveries WHERE seq = ?1";
        let found: Option<String> = self.store.read_now(|c| c.query_row(sql, [id], |r| r.get(0)).optional())?;
        found.ok_or_else(|| ApiError::new(404, "DELIVERY_NOT_FOUND", "There is no such delivery."))
    }

    /// Sends one delivery again, or every failed one of a webhook except the tests.
    pub async fn redeliver(&self, webhook: Option<String>, id: Option<i64>) -> Result<usize, ApiError> {
        let changed = self.store.write(move |c| {
            c.execute(
                "UPDATE deliveries SET next_at = ?1, attempts = 0, done_at = NULL
                 WHERE (?2 IS NOT NULL AND seq = ?2)
                    OR (?2 IS NULL AND webhook_id = ?3 AND done_at IS NULL AND event <> ?4)",
                params![now(), id, webhook, SAMPLE],
            )
        });
        let changed = changed.await?;
        self.hooks_due.notify_one();
        Ok(changed)
    }
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct Tested {
    pub ok: bool,
    pub status: Option<u16>,
    pub error: Option<String>,
    pub took_ms: u64,
    /// Its place in the list of deliveries.
    pub delivery: Option<i64>,
}

fn shown(mut w: Webhook) -> Webhook {
    w.wish.secret = None;
    w.wish.headers.values_mut().for_each(|v| *v = "hidden".into());
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_receiver_that_does_not_answer_is_explained() {
        assert!(explain("connection refused", true).contains("name of the other container"));
        assert!(explain("invalid peer certificate: UnknownIssuer", false).contains("accept_invalid_certificate"));
        assert_eq!(explain("connection refused", false), "The receiver could not be reached: connection refused");
    }

    #[test]
    fn filters_choose_by_name_chat_and_sender() {
        let wish = Wish { events: vec!["message.*".into(), "message".into()], skip_own: true, ..Wish::default() };
        let mine = json!({ "chat_id": "1@s.whatsapp.net", "is_from_me": true });
        let theirs = json!({ "chat_id": "1@g.us", "is_from_me": false });
        assert!(matches(&wish, "message.reaction", &theirs) && matches(&wish, "message", &theirs));
        assert!(!matches(&wish, "message", &mine) && !matches(&wish, "device.connected", &theirs));
        assert!(!matches(&Wish { skip_groups: true, ..Wish::default() }, "message", &theirs));
        let one = Wish { chats: vec![Address("2@g.us".into())], ..Wish::default() };
        assert!(!matches(&one, "message", &theirs));
    }
}
