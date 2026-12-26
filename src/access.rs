//! Who may use the API: the owner's secrets from the configuration, and API keys with permissions and devices.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::sync::{Arc, RwLock, Weak};
use std::time::Duration;

use axum::http::{HeaderMap, header};
use base64::Engine as _;
use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::core::{ApiError, Core, now};
use crate::limits::{self, Bound, Limits};
use crate::ops::{Caller, Scope};
use crate::session::Sessions;
use crate::store::Store;

pub(crate) type Hash = [u8; 32];

struct Known {
    id: Option<String>,
    caller: Caller,
    expires_at: Option<i64>,
    /// When it was used last, in seconds. 0 for never.
    used: AtomicI64,
}

/// Holds hashes only. Looking up a hash does not leak the secret through timing.
#[derive(Default)]
pub struct Access {
    known: RwLock<HashMap<Hash, Known>>,
    /// Browsers that signed in, see `session.rs`.
    pub(crate) sessions: Sessions,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Key {
    pub id: String,
    pub name: String,
    pub permissions: Vec<Scope>,
    /// The only devices this key may use. Empty means all.
    pub devices: Vec<String>,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    /// What it may send, for a key that may not send everything.
    pub limits: Option<Limits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct NewKey {
    #[serde(flatten)]
    pub key: Key,
    /// Shown once. Only a hash is stored.
    pub secret: String,
}

pub(crate) fn hash(secret: &str) -> Hash {
    Sha256::digest(secret).into()
}

fn key(r: &rusqlite::Row) -> rusqlite::Result<(Hash, Key)> {
    let list = |text: String| serde_json::from_str(&text).unwrap_or_default();
    let permissions: String = r.get(3)?;
    let found = Key {
        id: r.get(1)?,
        name: r.get(2)?,
        permissions: serde_json::from_str(&permissions).unwrap_or_default(),
        devices: list(r.get(4)?),
        created_at: r.get(5)?,
        expires_at: r.get(6)?,
        limits: None,
        last_used_at: r.get(7)?,
    };
    Ok((r.get(0)?, found))
}

const KEY: &str = "hash, id, name, scopes, devices, created_at, expires_at";
const USED: &str = "(SELECT at FROM key_uses WHERE key_id = keys.id)";

impl Access {
    pub async fn open(store: &Store, owner: &[String]) -> anyhow::Result<Self> {
        let mut access = Self::default();
        for secret in owner {
            let known = Known { id: None, caller: Caller::owner(), expires_at: None, used: AtomicI64::new(0) };
            access.known.write().unwrap().insert(hash(secret), known);
        }
        for (hash, key) in Self::rows(store).await? {
            access.learn(hash, &key);
        }
        access.sessions.open(store).await?;
        Ok(access)
    }

    async fn rows(store: &Store) -> anyhow::Result<Vec<(Hash, Key)>> {
        store
            .read(|c| {
                let mut found: Vec<(Hash, Key)> = c
                    .prepare(&format!("SELECT {KEY}, {USED} FROM keys ORDER BY created_at DESC, rowid DESC"))?
                    .query_map([], key)?
                    .collect::<rusqlite::Result<_>>()?;
                for (_, key) in &mut found {
                    key.limits = limits::of(c, &key.id)?;
                }
                Ok(found)
            })
            .await
    }

    fn learn(&self, hash: Hash, key: &Key) {
        let bound = |limits| Arc::new(Bound { key: key.id.clone(), name: key.name.clone(), limits });
        let caller = Caller {
            name: key.name.clone(),
            scopes: key.permissions.clone(),
            devices: key.devices.clone(),
            bound: key.limits.clone().map(bound),
        };
        let used = AtomicI64::new(key.last_used_at.unwrap_or(0));
        let known = Known { id: Some(key.id.clone()), caller, expires_at: key.expires_at, used };
        self.known.write().unwrap().insert(hash, known);
    }

    fn find(&self, secret: &str) -> Option<Caller> {
        self.behind(&hash(secret)).map(|(caller, _)| caller)
    }

    /// Who has the secret with this hash, and until when.
    pub(crate) fn behind(&self, hash: &Hash) -> Option<(Caller, Option<i64>)> {
        let known = self.known.read().unwrap();
        let found = known.get(hash)?;
        let at = now();
        // Once a second at most, so that many calls at the same time do not wait for one another here.
        if found.expires_at.is_some_and(|end| end <= at) {
            return None;
        }
        if found.used.load(Relaxed) < at {
            found.used.store(at, Relaxed);
        }
        Some((found.caller.clone(), found.expires_at))
    }

    /// Takes `Bearer key`, or Basic with `user:password` as configured, or any user with an API key as password.
    pub fn caller(&self, headers: &HeaderMap) -> Option<Caller> {
        let value = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok())?;
        if let Some(key) = value.strip_prefix("Bearer ") {
            return self.find(key.trim());
        }
        let decoded = base64::prelude::BASE64_STANDARD.decode(value.strip_prefix("Basic ")?.trim()).ok()?;
        let pair = String::from_utf8(decoded).ok()?;
        self.find(&pair).or_else(|| self.find(pair.split_once(':')?.1))
    }

    pub async fn list(&self, store: &Store) -> Result<Vec<Key>, ApiError> {
        let rows = Self::rows(store).await?;
        let known = self.known.read().unwrap();
        let used = |hash: &Hash| known.get(hash).map(|k| k.used.load(Relaxed)).filter(|at| *at > 0);
        Ok(rows.into_iter().map(|(hash, key)| Key { last_used_at: used(&hash), ..key }).collect())
    }

    /// Writes down when each key was used last. A gateway that loses power forgets a minute of it.
    pub async fn remember(&self, store: &Store) -> Result<(), ApiError> {
        let used: Vec<(String, i64)> = {
            let known = self.known.read().unwrap();
            known
                .values()
                .filter_map(|k| Some((k.id.clone()?, k.used.load(Relaxed))))
                .filter(|(_, at)| *at > 0)
                .collect()
        };
        if used.is_empty() {
            return Ok(());
        }
        let sql = "INSERT INTO key_uses (key_id, at) SELECT id, ?2 FROM keys WHERE id = ?1
            ON CONFLICT DO UPDATE SET at = excluded.at WHERE at < excluded.at";
        let write = store.write(move |c| {
            let mut keep = c.prepare_cached(sql)?;
            used.iter().try_for_each(|(id, at)| keep.execute(params![id, at]).map(drop))
        });
        Ok(write.await?)
    }

    pub async fn create(&self, store: &Store, new: Key) -> Result<NewKey, ApiError> {
        let random = [uuid::Uuid::new_v4(), uuid::Uuid::new_v4()].map(|u| u.simple().to_string()).concat();
        let secret = format!("wigwag_{random}");
        self.keep(store, new.clone(), &secret).await?;
        Ok(NewKey { key: new, secret })
    }

    /// Stores a key under a secret that exists already, such as the token of another gateway.
    pub async fn keep(&self, store: &Store, new: Key, secret: &str) -> Result<(), ApiError> {
        let (hash, row) = (hash(secret), new.clone());
        store
            .write(move |c| {
                let list = |v: serde_json::Result<String>| v.unwrap_or_else(|_| "[]".into());
                c.execute(
                    &format!("INSERT INTO keys ({KEY}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"),
                    params![
                        hash,
                        row.id,
                        row.name,
                        list(serde_json::to_string(&row.permissions)),
                        list(serde_json::to_string(&row.devices)),
                        row.created_at,
                        row.expires_at,
                    ],
                )?;
                if let Some(limits) = &row.limits {
                    let sql = "INSERT INTO key_limits (key_id, limits) VALUES (?1, ?2)";
                    c.execute(sql, params![row.id, list(serde_json::to_string(limits))])?;
                }
                Ok(())
            })
            .await?;
        self.learn(hash, &new);
        Ok(())
    }

    pub async fn revoke(&self, store: &Store, id: String) -> Result<(), ApiError> {
        let row = id.clone();
        let gone = store
            .write(move |c| {
                c.query_row("DELETE FROM keys WHERE id = ?1 RETURNING id", [row], |r| r.get::<_, String>(0)).optional()
            })
            .await?;
        self.known.write().unwrap().retain(|_, known| known.id.as_deref() != Some(&id));
        gone.map(drop).ok_or_else(|| ApiError::new(404, "KEY_NOT_FOUND", format!("There is no API key \"{id}\".")))
    }
}

pub async fn run(core: Weak<Core>) {
    let mut beat = tokio::time::interval(Duration::from_secs(60));
    loop {
        beat.tick().await;
        let Some(core) = core.upgrade() else { return };
        if let Err(e) = core.access.remember(&core.store).await {
            tracing::warn!(error = %e, "could not write down when the keys were used");
        }
    }
}
