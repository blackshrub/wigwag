//! Signing in with a browser. The browser trades an API key, or the link from the first start, for a cookie that its own
//! scripts cannot read. A session ends with the key it was opened with.

use std::collections::HashMap;
use std::sync::{Mutex, RwLock};

use axum::extract::{Extension, State};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Json, body::Body};
use rusqlite::params;
use serde::Deserialize;
use serde_json::json;

use crate::access::{Access, Hash, hash};
use crate::core::{ApiError, Core, now};
use crate::ops::{Caller, Scope};
use crate::store::Store;

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sessions (
    hash BLOB PRIMARY KEY,
    key_hash BLOB NOT NULL,
    expires_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
";

const STAYS: i64 = 30 * 86_400;
/// How long the link of the first start works.
const LINK_STAYS: i64 = 3600;
/// Another site can make a browser send a request here, and never with this header.
const OURS: &str = "x-wigwag";

struct Session {
    key: Hash,
    expires_at: i64,
}

#[derive(Default)]
pub(crate) struct Sessions {
    open: RwLock<HashMap<Hash, Session>>,
    /// Works once: the hash of its code, and whom it signs in.
    link: Mutex<Option<(Hash, Session)>>,
    /// Several gateways on one computer share their cookies, because cookies do not know ports.
    cookie: String,
}

fn random() -> String {
    [uuid::Uuid::new_v4(), uuid::Uuid::new_v4()].map(|u| u.simple().to_string()).concat()
}

impl Sessions {
    pub(crate) async fn open(&mut self, store: &Store) -> anyhow::Result<()> {
        let folder = store.folder.canonicalize().unwrap_or_else(|_| store.folder.clone());
        self.cookie = format!("wigwag_{}", hex::encode(&hash(&folder.to_string_lossy())[..4]));
        let rows: Vec<(Hash, Hash, i64)> = store
            .read(|c| {
                c.prepare("SELECT hash, key_hash, expires_at FROM sessions WHERE expires_at > ?1")?
                    .query_map([now()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                    .collect()
            })
            .await?;
        let session = |(hash, key, expires_at)| (hash, Session { key, expires_at });
        self.open = RwLock::new(rows.into_iter().map(session).collect());
        Ok(())
    }

    fn named(&self, headers: &HeaderMap) -> Option<Hash> {
        let all = headers.get_all(header::COOKIE).into_iter().filter_map(|v| v.to_str().ok());
        let mut pairs = all.flat_map(|v| v.split(';')).filter_map(|pair| pair.trim().split_once('='));
        pairs.find(|(name, _)| *name == self.cookie).map(|(_, secret)| hash(secret))
    }
}

impl Access {
    /// Nobody has opened the dashboard of this gateway yet.
    pub fn is_new(&self) -> bool {
        self.sessions.open.read().unwrap().is_empty()
    }

    /// A code that signs in once as the owner of this secret.
    pub fn link(&self, owner: &str) -> String {
        let code = random();
        let whom = Session { key: hash(owner), expires_at: now() + LINK_STAYS };
        *self.sessions.link.lock().unwrap() = Some((hash(&code), whom));
        code
    }

    /// The caller behind the cookie of a browser. Only for the API of the dashboard, and never for a socket: a browser
    /// opens one to any address, and sends the cookie along.
    pub(crate) fn visitor(&self, request: &Request<Body>) -> Option<Caller> {
        let headers = request.headers();
        let looks = matches!(*request.method(), Method::GET | Method::HEAD);
        if !request.uri().path().starts_with("/v1/")
            || headers.contains_key(header::UPGRADE)
            || headers.contains_key(header::AUTHORIZATION)
            || !(looks || headers.contains_key(OURS))
        {
            return None;
        }
        let sessions = self.sessions.open.read().unwrap();
        let session = sessions.get(&self.sessions.named(headers)?)?;
        if session.expires_at <= now() {
            return None;
        }
        self.behind(&session.key).map(|(caller, _)| caller)
    }

    fn key_of(&self, wish: &Enter) -> Option<Hash> {
        if let Some(code) = &wish.code {
            let mut link = self.sessions.link.lock().unwrap();
            let fits = link.as_ref().is_some_and(|(known, whom)| *known == hash(code) && whom.expires_at > now());
            return if fits { link.take().map(|(_, whom)| whom.key) } else { None };
        }
        let secret = wish.key.as_deref()?.trim();
        // A login is known as a whole, and an API key also as the password of any user.
        let password = secret.split_once(':').map(|(_, password)| password);
        [Some(secret), password].into_iter().flatten().map(hash).find(|h| self.behind(h).is_some())
    }

    async fn enter(&self, store: &Store, key: Hash) -> Result<(String, i64), ApiError> {
        let (secret, until) = (random(), self.behind(&key).and_then(|(_, until)| until));
        let expires_at = until.unwrap_or(i64::MAX).min(now() + STAYS);
        let id = hash(&secret);
        store
            .write(move |c| {
                c.execute("DELETE FROM sessions WHERE expires_at <= ?1", [now()])?;
                c.execute("INSERT INTO sessions VALUES (?1, ?2, ?3)", params![id, key, expires_at])
            })
            .await?;
        self.sessions.open.write().unwrap().insert(id, Session { key, expires_at });
        Ok((secret, expires_at))
    }
}

#[derive(Deserialize)]
pub(crate) struct Enter {
    /// An API key, or `user:password`.
    key: Option<String>,
    /// From the link of the first start.
    code: Option<String>,
}

fn cookie(core: &Core, headers: &HeaderMap, secret: &str, seconds: i64) -> [(header::HeaderName, String); 1] {
    let secure = headers.get("x-forwarded-proto").is_some_and(|v| v.as_bytes().starts_with(b"https"));
    let (name, base) = (&core.access.sessions.cookie, &core.settings.base_path);
    let secure = if secure { "; Secure" } else { "" };
    let text = format!("{name}={secret}; Path={base}/; Max-Age={seconds}; HttpOnly; SameSite=Strict{secure}");
    [(header::SET_COOKIE, text)]
}

pub(crate) async fn enter(
    State(core): State<std::sync::Arc<Core>>,
    headers: HeaderMap,
    Json(wish): Json<Enter>,
) -> Result<Response, ApiError> {
    if !headers.contains_key(OURS) {
        return Err(ApiError::new(400, "NOT_THE_DASHBOARD", "This address is for the dashboard. Use your API key."));
    }
    let Some(key) = core.access.key_of(&wish) else {
        // Slower for somebody who guesses a password.
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        let text = match wish.code {
            Some(_) => "This link was used already, or it is older than an hour. Sign in with your API key.",
            None => "This key is not known here. Check that you copied all of it.",
        };
        return Err(ApiError::new(401, "UNKNOWN_KEY", text));
    };
    let (secret, until) = core.access.enter(&core.store, key).await?;
    let caller = core.access.behind(&key).map(|(caller, _)| caller).unwrap_or_else(Caller::owner);
    let about = about(&core, &caller).await?;
    Ok((StatusCode::CREATED, cookie(&core, &headers, &secret, until - now()), Json(about)).into_response())
}

/// Everything the first screen needs, in one answer.
async fn about(core: &Core, caller: &Caller) -> Result<serde_json::Value, ApiError> {
    let devices = if caller.may(Scope::Read).is_ok() { core.devices().await? } else { Vec::new() };
    let devices: Vec<_> = devices.into_iter().filter(|d| caller.may_use(&d.id).is_ok()).collect();
    let people = crate::engine::fake::PEOPLE.iter().map(|(phone, _, about)| json!({ "phone": phone, "about": about }));
    Ok(json!({
        "name": caller.name,
        "permissions": caller.scopes,
        "all_devices": caller.devices.is_empty(),
        "limited": caller.bound.is_some(),
        "version": env!("CARGO_PKG_VERSION"),
        "demo": core.settings.demo.then(|| people.collect::<Vec<_>>()),
        "devices": devices,
    }))
}

pub(crate) async fn look(
    State(core): State<std::sync::Arc<Core>>,
    Extension(caller): Extension<Caller>,
) -> Result<Response, ApiError> {
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(about(&core, &caller).await?)).into_response())
}

pub(crate) async fn leave(State(core): State<std::sync::Arc<Core>>, headers: HeaderMap) -> Result<Response, ApiError> {
    if let Some(id) = core.access.sessions.named(&headers) {
        core.access.sessions.open.write().unwrap().remove(&id);
        core.store.write(move |c| c.execute("DELETE FROM sessions WHERE hash = ?1", [id])).await?;
    }
    Ok((cookie(&core, &headers, "", 0), StatusCode::NO_CONTENT).into_response())
}
