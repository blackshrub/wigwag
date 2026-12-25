//! The webhook outbox. A webhook is stored in the same transaction as the event it reports, then delivered until the
//! receiver answers 2xx.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::Sha256;

use crate::core::{Core, Settings, now};

const WAITS: [i64; 10] = [5, 15, 60, 300, 900, 3600, 7200, 14400, 28800, 28800];

pub fn rfc3339(at: i64) -> String {
    jiff::Timestamp::from_second(at).map(|t| t.to_string()).unwrap_or_default()
}

fn wants(filter: Option<&str>, event: &str) -> bool {
    match filter.map(str::trim).filter(|f| !f.is_empty()) {
        Some(list) => list.split(',').any(|e| e.trim().eq_ignore_ascii_case(event)),
        None => true,
    }
}

pub fn enqueue(c: &Connection, global: &Settings, device: &str, event: &str, payload: Value) -> rusqlite::Result<()> {
    type Target = (Option<String>, Option<String>, Option<String>);
    let target: Option<Target> = c
        .prepare_cached("SELECT webhook_url, webhook_events, jid FROM devices WHERE id = ?1")?
        .query_row([device], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    let Some((url, events, jid)) = target else { return Ok(()) };
    let Some(urls) = url.as_deref().filter(|u| !u.is_empty()).or(global.webhook_url.as_deref()) else { return Ok(()) };
    if !wants(events.as_deref().filter(|e| !e.is_empty()).or(global.webhook_events.as_deref()), event) {
        return Ok(());
    }
    let mut body = json!({ "event": event, "device_id": device, "timestamp": rfc3339(now()), "payload": payload });
    if let Some(jid) = jid {
        body["device_jid"] = jid.into();
    }
    let body = body.to_string();
    for url in urls.split(',').map(str::trim).filter(|u| !u.is_empty()) {
        c.prepare_cached(
            "INSERT INTO hooks (request_id, device_id, url, event, body, next_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?
        .execute(params![uuid::Uuid::new_v4().to_string(), device, url, event, body, now()])?;
    }
    Ok(())
}

struct Hook {
    seq: i64,
    request_id: String,
    url: String,
    body: String,
    attempts: i64,
    secret: Option<String>,
}

fn sign(secret: &str, parts: &[&[u8]]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes a key of any length");
    parts.iter().for_each(|p| mac.update(p));
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

async fn post(http: &reqwest::Client, hook: &Hook, global_secret: &str) -> Result<(), String> {
    let secret = hook.secret.as_deref().filter(|s| !s.is_empty()).unwrap_or(global_secret);
    let at = now().to_string();
    let answer = http
        .post(&hook.url)
        .header("Content-Type", "application/json")
        .header("X-Hub-Signature-256", sign(secret, &[hook.body.as_bytes()]))
        .header("X-Webhook-Request-Id", &hook.request_id)
        .header("X-Webhook-Attempt", (hook.attempts + 1).to_string())
        .header("X-Webhook-Signature-256", sign(secret, &[at.as_bytes(), b".", hook.body.as_bytes()]))
        .header("X-Webhook-Timestamp", at)
        .body(hook.body.clone())
        .send()
        .await
        .map_err(|e| e.without_url().to_string())?;
    if answer.status().is_success() { Ok(()) } else { Err(format!("the receiver answered {}", answer.status())) }
}

pub async fn deliver(core: Arc<Core>) {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("the HTTP client starts");
    loop {
        let due = core
            .store
            .read(|c| {
                let mut lanes: BTreeMap<(String, String), Vec<Hook>> = BTreeMap::new();
                let mut rows = c.prepare_cached(
                    "SELECT h.seq, h.request_id, h.url, h.body, h.attempts, d.webhook_secret, h.device_id
                     FROM hooks h JOIN devices d ON d.id = h.device_id
                     WHERE h.done_at IS NULL AND h.next_at <= ?1 ORDER BY h.next_at, h.seq LIMIT 256",
                )?;
                let mut rows = rows.query([now()])?;
                while let Some(r) = rows.next()? {
                    let hook = Hook {
                        seq: r.get(0)?,
                        request_id: r.get(1)?,
                        url: r.get(2)?,
                        body: r.get(3)?,
                        attempts: r.get(4)?,
                        secret: r.get(5)?,
                    };
                    lanes.entry((r.get(6)?, hook.url.clone())).or_default().push(hook);
                }
                Ok(lanes)
            })
            .await
            .unwrap_or_else(|e| {
                tracing::error!(error = %format!("{e:#}"), "could not read the webhook outbox");
                BTreeMap::new()
            });
        if due.is_empty() {
            let _ = tokio::time::timeout(Duration::from_secs(2), core.hooks_due.notified()).await;
            continue;
        }
        // One lane per device and receiver: events of one device arrive in order, and a slow receiver holds up only itself.
        let mut lanes = tokio::task::JoinSet::new();
        for hooks in due.into_values() {
            let (core, http) = (core.clone(), http.clone());
            lanes.spawn(async move {
                for hook in hooks {
                    let result = post(&http, &hook, &core.settings.webhook_secret).await;
                    let failed = result.is_err();
                    let wait = WAITS.get(hook.attempts as usize).copied();
                    let saved = core
                        .store
                        .write(move |c| match result {
                            Ok(()) => c.execute("UPDATE hooks SET done_at = ?2, attempts = attempts + 1 WHERE seq = ?1", [hook.seq, now()]),
                            Err(e) => c.execute(
                                "UPDATE hooks SET attempts = attempts + 1, last_error = ?2, next_at = ?3 WHERE seq = ?1",
                                params![hook.seq, e, wait.map_or(i64::MAX, |w| now() + w)],
                            ),
                        })
                        .await;
                    if failed || saved.is_err() {
                        break;
                    }
                }
            });
        }
        while lanes.join_next().await.is_some() {}
    }
}
