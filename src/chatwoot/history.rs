//! What was said before a number was connected.

use rusqlite::params;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::client::Chatwoot;
use super::to::Told;
use super::{Wish, missing};
use crate::core::{ApiError, Core, now};

const DAY: i64 = 86_400;

/// What to bring over.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct History {
    /// 1 to 365, 3 when left out.
    pub days: Option<i64>,
    /// Leave pictures, videos, sounds and documents out. Their names are written instead.
    pub skip_files: bool,
    pub skip_groups: bool,
    /// Whose clock tells the days apart, such as `Asia/Jakarta`. UTC when left out.
    pub timezone: Option<String>,
}

/// Which messages come along, and how.
#[derive(Clone)]
struct Plan {
    since: i64,
    with_file: bool,
    zone: jiff::tz::TimeZone,
}

#[derive(Debug, Clone, Default, Serialize, JsonSchema)]
pub struct Progress {
    /// `idle`, `running`, `completed` or `failed`.
    pub state: &'static str,
    pub chats: i64,
    pub chats_done: i64,
    pub chats_failed: i64,
    pub messages: i64,
    pub messages_done: i64,
    pub messages_failed: i64,
    pub current_chat: Option<String>,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub error: Option<String>,
}

impl Core {
    pub fn chatwoot_history(&self, device: &str) -> Progress {
        let known = self.bridges().history.lock().get(device).cloned();
        known.unwrap_or(Progress { state: "idle", ..Progress::default() })
    }

    /// Starts bringing the messages of the last days to Chatwoot. What is there already is left alone.
    pub async fn bring_history(&self, device: &str, wanted: History) -> Result<Progress, ApiError> {
        let wish = self.bridges().wish(device).filter(|w| !w.paused).ok_or_else(missing)?;
        let since = now() - wanted.days.unwrap_or(3).clamp(1, 365) * DAY;
        let zone = crate::schedule::zone(wanted.timezone.as_deref())?;
        let plan = Plan { since, with_file: !wanted.skip_files, zone };
        let row = device.to_owned();
        let mut chats: Vec<(String, i64)> = self
            .store
            .read(move |c| {
                c.prepare(
                    "SELECT chat, count(*) FROM messages WHERE device_id = ?1 AND created_at >= ?2 AND content IS NOT NULL
                        AND state >= 1 GROUP BY chat ORDER BY max(created_at)",
                )?
                .query_map(params![row, since], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
            })
            .await?;
        chats.retain(|(chat, _)| wish.takes(chat) && !(wanted.skip_groups && chat.ends_with("@g.us")));
        let progress = Progress {
            state: "running",
            chats: chats.len() as i64,
            messages: chats.iter().map(|(_, count)| count).sum(),
            started_at: Some(now()),
            ..Progress::default()
        };
        {
            let mut all = self.bridges().history.lock();
            if all.get(device).is_some_and(|p| p.state == "running") {
                let text = "The messages from before are already on their way to Chatwoot.";
                return Err(ApiError::new(409, "SYNC_ALREADY_RUNNING", text));
            }
            all.insert(device.into(), progress.clone());
        }
        let (core, device) = (self.arc(), device.to_owned());
        tokio::spawn(async move {
            let mut failure = None;
            for (chat, _) in chats {
                core.note_history(&device, |p| p.current_chat = Some(chat.clone()));
                let result = core.bring_chat(&wish, &device, &chat, &plan).await;
                core.note_history(&device, |p| match &result {
                    Ok(()) => p.chats_done += 1,
                    Err(_) => p.chats_failed += 1,
                });
                failure = result.err().map(|e| e.message).or(failure);
                if core.bridges().wish(&device).is_none_or(|w| w.paused) {
                    failure = Some("The connection was removed or paused.".into());
                    break;
                }
            }
            core.note_history(&device, |p| {
                p.state = if failure.is_some() && p.messages_done == 0 { "failed" } else { "completed" };
                (p.current_chat, p.ended_at, p.error) = (None, Some(now()), failure);
            });
        });
        Ok(progress)
    }

    fn note_history(&self, device: &str, change: impl FnOnce(&mut Progress)) {
        if let Some(progress) = self.bridges().history.lock().get_mut(device) {
            change(progress);
        }
    }

    async fn bring_chat(&self, wish: &Wish, device: &str, chat: &str, plan: &Plan) -> Result<(), ApiError> {
        let (row, wanted, since) = (device.to_owned(), chat.to_owned(), plan.since);
        let sql =
            "SELECT id FROM messages WHERE device_id = ?1 AND chat = ?2 AND created_at >= ?3 AND content IS NOT NULL
            AND state >= 1 ORDER BY created_at, seq";
        let ids: Vec<String> = self
            .store
            .read(move |c| c.prepare(sql)?.query_map(params![row, wanted, since], |r| r.get(0))?.collect())
            .await?;
        let there = Chatwoot { http: self.bridges().http(), wish };
        let (mut failure, mut day) = (None, None);
        for id in ids {
            let m = self.message(device, &id).await?;
            let Some(content) = m.content else { continue };
            let writer = match &m.sender {
                Some(_) if m.from_me => Some("You".to_owned()),
                Some(sender) => Some(self.shown(device, sender)),
                None => None,
            };
            let told = Told {
                id,
                chat: m.chat,
                from_me: m.from_me,
                writer: writer.filter(|_| chat.ends_with("@g.us")),
                content,
                reply_to: m.reply_to,
                mentions: m.mentions,
                origin: m.origin,
                by_hand: false,
                at: Some(m.created_at),
                with_file: plan.with_file,
            };
            let turn = self.bridges().turn(device);
            let result = {
                let _turn = turn.lock().await;
                // Chatwoot shows the time of the import at each message, so a line above them names the day.
                let this = jiff::Timestamp::from_second(m.created_at)
                    .ok()
                    .map(|at| at.to_zoned_datetime(plan.zone.clone()).date());
                match self.there(device, &told.id).await {
                    Ok(None) if this != day => {
                        day = this;
                        let line = this.map(|d| d.strftime("**%A, %-d %B %Y**").to_string()).unwrap_or_default();
                        let note = json!({
                            "content": line, "message_type": "outgoing", "private": true,
                            "external_created_at": m.created_at,
                        });
                        match self.deposit(&there, device, chat, &|_| note.clone(), None, false).await {
                            Ok(_) => self.carry(&there, device, &told, 0).await,
                            Err(e) => Err(e),
                        }
                    }
                    _ => self.carry(&there, device, &told, 0).await,
                }
            };
            match result {
                Ok(_) => self.note_history(device, |p| p.messages_done += 1),
                Err(e) => {
                    self.note_history(device, |p| p.messages_failed += 1);
                    // The next ones would fail in the same way.
                    let stop = matches!(e.status, None | Some(401 | 403));
                    let e = ApiError::from(e);
                    if stop {
                        return Err(e);
                    }
                    failure = Some(e);
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }
}
