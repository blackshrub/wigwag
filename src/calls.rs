//! Calls: who rang, what became of it, and declining them.

use anyhow::Result;
use rusqlite::{OptionalExtension, Row, params};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::json;

use crate::core::{ApiError, Core, now};
use crate::engine::CallNews;
use crate::ops::whatsapp::Decline;
use crate::{outbox, rules, webhook};

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Call {
    pub id: String,
    /// The other side: who called, or who was called.
    pub from: String,
    /// `incoming` or `outgoing`.
    pub direction: String,
    pub group: Option<String>,
    pub video: bool,
    /// `ringing`, `answered`, `declined`, `missed` or `ended`, and `calling` or `unanswered` for an outgoing one.
    pub state: String,
    /// Wigwag declined it, because the device is set to do that.
    pub auto_rejected: bool,
    pub reason: Option<String>,
    pub platform: Option<String>,
    pub version: Option<String>,
    pub started_at: i64,
    pub answered_at: Option<i64>,
    pub ended_at: Option<i64>,
    /// The recording, a stored file.
    pub recording_id: Option<String>,
    #[serde(skip)]
    pub creator: String,
}

const CALL: &str =
    "id, caller, group_id, video, state, auto_rejected, reason, platform, version, started_at, ended_at, creator,
    direction, answered_at, recording";

fn call(r: &Row) -> rusqlite::Result<Call> {
    Ok(Call {
        id: r.get(0)?,
        from: r.get(1)?,
        group: r.get(2)?,
        video: r.get(3)?,
        state: r.get(4)?,
        auto_rejected: r.get(5)?,
        reason: r.get(6)?,
        platform: r.get(7)?,
        version: r.get(8)?,
        started_at: r.get(9)?,
        ended_at: r.get(10)?,
        creator: r.get(11)?,
        direction: r.get(12)?,
        answered_at: r.get(13)?,
        recording_id: r.get(14)?,
    })
}

impl Core {
    pub(crate) async fn call_news(&self, device: &str, mut news: CallNews) -> Result<()> {
        if let Ok(Some(live)) = self.live_call(device) {
            let about = live.about();
            if about.id == news.id {
                live.note(news.step, news.reason.as_deref());
                // WhatsApp names the one who started the call, which is this number itself for an outgoing one.
                news.from = about.peer;
            }
        }
        let settings = self.device_settings(device).map_err(|e| anyhow::anyhow!(e.message))?;
        // A call that rang while this number was away is over by now.
        let decline = settings.reject_calls && news.step == "offer" && !news.missed;
        if decline {
            let ask = Decline { call: news.id.clone(), from: news.creator.clone(), creator: news.creator.clone() };
            if let Err(e) = self.act(device, ask).await {
                tracing::warn!(device, error = e.message, "could not decline a call");
            }
        }
        let name = self.shown(device, &news.from);
        let (row, hooks) = (device.to_owned(), self.webhooks.clone());
        let told = self
            .store
            .write(move |c| {
                let state = match (news.step, decline) {
                    (_, true) | ("reject", _) => "declined",
                    ("offer", _) if news.missed => "missed",
                    ("offer", _) => "ringing",
                    ("accept", _) => "answered",
                    // Somebody took it, or declined it, on the phone itself.
                    _ if news.reason.as_deref() == Some("accepted_elsewhere") => "answered",
                    _ if news.reason.as_deref() == Some("rejected_elsewhere") => "declined",
                    _ if news.missed => "missed",
                    _ => "ended",
                };
                let over = !matches!(state, "ringing" | "answered");
                // A call that ends while it still rings was missed. One that was declined stays declined.
                c.prepare_cached(
                    "INSERT INTO calls (device_id, id, caller, creator, group_id, video, state, auto_rejected, reason, platform,
                        version, started_at, ended_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, iif(?13, ?12, NULL))
                     ON CONFLICT DO UPDATE SET reason = coalesce(excluded.reason, reason),
                        ended_at = coalesce(ended_at, excluded.ended_at),
                        answered_at = coalesce(answered_at, iif(excluded.state = 'answered', excluded.started_at, NULL)),
                        state = CASE WHEN state = 'declined' OR excluded.state = 'ringing' THEN state
                            WHEN state = 'ringing' AND excluded.state = 'ended' THEN 'missed'
                            WHEN state = 'calling' AND excluded.state = 'ended' THEN 'unanswered' ELSE excluded.state END",
                )?
                .execute(params![
                    row, news.id, news.from, news.creator, news.group, news.video, state, decline, news.reason,
                    news.platform, news.version, news.at, over
                ])?;
                let sql = "SELECT state, video FROM calls WHERE device_id = ?1 AND id = ?2";
                let (state, video): (String, bool) =
                    c.prepare_cached(sql)?.query_row([&row, &news.id], |r| Ok((r.get(0)?, r.get(1)?)))?;
                let mut payload = json!({
                    "call_id": news.id, "from": news.from, "sender_display_name": name,
                    "timestamp": webhook::rfc3339(news.at), "state": state, "video": video,
                });
                let event = match news.step {
                    "offer" => "call.offer",
                    "accept" => "call.accept",
                    "reject" => "call.reject",
                    _ => "call.terminate",
                };
                if event == "call.offer" {
                    payload["auto_rejected"] = decline.into();
                } else {
                    payload["by"] = news.by.into();
                }
                let more = [
                    ("group_jid", news.group),
                    ("reason", news.reason),
                    ("remote_platform", news.platform),
                    ("remote_version", news.version),
                ];
                for (name, value) in more {
                    if let Some(value) = value {
                        payload[name] = value.into();
                    }
                }
                webhook::enqueue(c, &hooks, &row, event, &payload)?;
                if decline && let Some(reply) = rules::settings(c, &row)?.reject_call_reply {
                    outbox::quick_text(c, &row, &news.from, &reply)?;
                }
                Ok((event, payload))
            })
            .await?;
        self.tell(told.0, device, vec![], told.1);
        self.hooks_due.notify_one();
        if let Ok(line) = self.line(device) {
            line.wake.notify_one();
        }
        Ok(())
    }

    pub async fn calls(
        &self,
        device: &str,
        chat: Option<String>,
        direction: Option<&'static str>,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<Call>, i64), ApiError> {
        let device = device.to_owned();
        let fits =
            "WHERE device_id = ?1 AND (?2 IS NULL OR caller = ?2 OR group_id = ?2) AND (?3 IS NULL OR direction = ?3)";
        let read = move |c: &rusqlite::Connection| {
            let total = c
                .prepare_cached(&format!("SELECT count(*) FROM calls {fits}"))?
                .query_row(params![device, chat, direction], |r| r.get(0))?;
            let sql = format!("SELECT {CALL} FROM calls {fits} ORDER BY started_at DESC, id LIMIT ?4 OFFSET ?5");
            let rows = c
                .prepare_cached(&sql)?
                .query_map(params![device, chat, direction, limit.clamp(1, 500), offset.max(0)], call)?
                .collect::<rusqlite::Result<_>>()?;
            Ok((rows, total))
        };
        Ok(self.store.read(read).await?)
    }

    pub fn call(&self, device: &str, id: &str) -> Result<Call, ApiError> {
        let sql = format!("SELECT {CALL} FROM calls WHERE device_id = ?1 AND id = ?2");
        let found = self.store.read_now(|c| c.prepare_cached(&sql)?.query_row([device, id], call).optional())?;
        found.ok_or_else(|| ApiError::new(404, "CALL_NOT_FOUND", "This device knows no such call."))
    }

    pub async fn decline(&self, device: &str, id: &str) -> Result<Call, ApiError> {
        let known = self.call(device, id)?;
        if known.state != "ringing" {
            return Err(ApiError::new(
                409,
                "CALL_OVER",
                format!("This call is not ringing any more: {}.", known.state),
            ));
        }
        let ask = Decline { call: known.id, from: known.creator.clone(), creator: known.creator };
        self.act(device, ask).await?;
        let (row, call) = (device.to_owned(), id.to_owned());
        let sql = "UPDATE calls SET state = 'declined', ended_at = ?3 WHERE device_id = ?1 AND id = ?2";
        self.store.write(move |c| c.execute(sql, params![row, call, now()])).await?;
        self.call(device, id)
    }
}
