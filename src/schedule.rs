//! Messages for later and messages that repeat, and the one clock that starts them and the blasts.

use std::sync::Weak;
use std::time::Duration;

use jiff::civil::Time;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, ZonedDateTime};
use rusqlite::{OptionalExtension, Row, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::content::{Content, Extras};
use crate::core::{ApiError, Core, NewMessage, now};
use crate::ops::types::Destination;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Repeat {
    #[default]
    Once,
    Hourly,
    Daily,
    Weekly,
    Monthly,
}

/// What to send and when.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    /// Your own name for it.
    #[serde(default)]
    pub name: Option<String>,
    pub to: Destination,
    pub content: Content,
    #[serde(default)]
    pub extras: Extras,
    /// The first time, in Unix seconds.
    pub first_at: i64,
    #[serde(default)]
    pub repeat: Repeat,
    /// The clock the repeats follow, such as `Asia/Jakarta`. Summer time is taken into account. UTC when left out.
    #[serde(default)]
    pub timezone: Option<String>,
    /// For a weekly repeat: 0 or 7 is Sunday, 6 is Saturday. The day of `first_at` when left out.
    #[serde(default)]
    pub weekdays: Vec<i8>,
    /// For a monthly repeat, 1 to 31. A shorter month uses its last day.
    #[serde(default)]
    pub day_of_month: Option<i8>,
    /// No more after this moment, in Unix seconds.
    #[serde(default)]
    pub ends_at: Option<i64>,
    /// Stop after this many messages.
    #[serde(default)]
    pub most: Option<i64>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Schedule {
    pub id: String,
    #[serde(flatten)]
    pub plan: Plan,
    /// `active`, `paused`, `completed`, `failed` or `cancelled`.
    pub status: String,
    pub next_run_at: Option<i64>,
    pub runs: i64,
    pub last_run_at: Option<i64>,
    pub last_message_id: Option<String>,
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

fn bad(text: impl Into<String>) -> ApiError {
    ApiError::new(400, "VALIDATION_ERROR", text)
}

pub fn zone(name: Option<&str>) -> Result<TimeZone, ApiError> {
    let name = name.filter(|n| !n.is_empty()).unwrap_or("UTC");
    TimeZone::get(name).map_err(|_| bad(format!("timezone: \"{name}\" is unknown. Write it like Asia/Jakarta.")))
}

/// `2026-12-31T09:00:00+07:00`, or without an offset a time on the clock of `timezone`.
pub fn moment(text: &str, timezone: Option<&str>) -> Result<i64, ApiError> {
    if let Ok(at) = text.parse::<Timestamp>() {
        return Ok(at.as_second());
    }
    let local: jiff::civil::DateTime =
        text.parse().map_err(|_| bad(format!("\"{text}\" is not a time. Write it like 2026-12-31T09:00:00+07:00.")))?;
    let zoned = local.to_zoned_datetime(zone(timezone)?).map_err(|e| bad(e.to_string()))?;
    Ok(zoned.timestamp().as_second())
}

impl Plan {
    fn check(&self) -> Result<(), ApiError> {
        zone(self.timezone.as_deref())?;
        if self.weekdays.iter().any(|d| !(0..=7).contains(d)) {
            return Err(bad("weekdays: use 0 to 7. Both 0 and 7 are Sunday."));
        }
        if self.day_of_month.is_some_and(|d| !(1..=31).contains(&d)) {
            return Err(bad("day_of_month: use 1 to 31."));
        }
        if self.most.is_some_and(|m| m < 1) {
            return Err(bad("most: use 1 or more."));
        }
        if self.ends_at.is_some_and(|e| e <= self.first_at) {
            return Err(bad("ends_at: must be later than first_at."));
        }
        Ok(())
    }

    /// The first repeat after `after`, on the clock of its timezone.
    pub(crate) fn next(&self, after: i64) -> Option<i64> {
        let zone = zone(self.timezone.as_deref()).ok()?;
        let first = Timestamp::from_second(self.first_at).ok()?.to_zoned_datetime(zone.clone());
        let after = Timestamp::from_second(after).ok()?.to_zoned_datetime(zone);
        if after < first {
            return Some(self.first_at);
        }
        let time = first.time();
        let next = match self.repeat {
            Repeat::Once => None,
            Repeat::Hourly => {
                let passed = after.timestamp().as_second() - self.first_at;
                Timestamp::from_second(self.first_at + (passed / 3600 + 1) * 3600)
                    .ok()
                    .map(|t| t.to_zoned_datetime(first.time_zone().clone()))
            }
            Repeat::Daily => days(&after, time, |_| true),
            Repeat::Weekly => {
                let own = [first.weekday().to_sunday_zero_offset()];
                let wanted = if self.weekdays.is_empty() { &own[..] } else { &self.weekdays };
                days(&after, time, |day| wanted.iter().any(|d| d % 7 == day.weekday().to_sunday_zero_offset()))
            }
            Repeat::Monthly => {
                let wanted = self.day_of_month.unwrap_or(first.day());
                days(&after, time, |day| day.day() == wanted.min(day.days_in_month()))
            }
        };
        let at = next?.timestamp().as_second();
        self.ends_at.is_none_or(|end| at <= end).then_some(at)
    }

    /// The first moment, which for chosen days may be later than `first_at`.
    fn start(&self) -> Option<i64> {
        let chosen = match self.repeat {
            Repeat::Weekly => !self.weekdays.is_empty(),
            Repeat::Monthly => self.day_of_month.is_some(),
            _ => false,
        };
        if !chosen {
            return Some(self.first_at);
        }
        let zone = zone(self.timezone.as_deref()).ok()?;
        let first = Timestamp::from_second(self.first_at).ok()?.to_zoned_datetime(zone);
        let fits = match self.repeat {
            Repeat::Weekly => self.weekdays.contains(&first.weekday().to_sunday_zero_offset()),
            _ => self.day_of_month.is_some_and(|d| first.day() == d.min(first.days_in_month())),
        };
        if fits { Some(self.first_at) } else { self.next(self.first_at) }
    }
}

fn days(after: &ZonedDateTime, time: Time, fits: impl Fn(&ZonedDateTime) -> bool) -> Option<ZonedDateTime> {
    (0..=62).find_map(|n| {
        let date = after.date().checked_add(n.days()).ok()?;
        let day = date.to_datetime(time).to_zoned_datetime(after.time_zone().clone()).ok()?;
        (day > *after && fits(&day)).then_some(day)
    })
}

const SELECT: &str = "SELECT id, plan, status, next_run_at, runs, last_run_at, last_message_id, last_error, created_at, updated_at FROM schedules";

fn schedule(r: &Row) -> rusqlite::Result<Schedule> {
    let plan = serde_json::from_str(&r.get::<_, String>(1)?)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(e)))?;
    Ok(Schedule {
        id: r.get(0)?,
        plan,
        status: r.get(2)?,
        next_run_at: r.get(3)?,
        runs: r.get(4)?,
        last_run_at: r.get(5)?,
        last_message_id: r.get(6)?,
        last_error: r.get(7)?,
        created_at: r.get(8)?,
        updated_at: r.get(9)?,
    })
}

impl Core {
    pub async fn add_schedule(&self, device: &str, mut plan: Plan, key: Option<String>) -> Result<Schedule, ApiError> {
        self.line(device)?;
        plan.check()?;
        plan.content.check()?;
        if plan.first_at < now() - 60 {
            return Err(bad("first_at: this moment has passed."));
        }
        let first = plan.start().ok_or_else(|| bad("There is no moment that fits before ends_at."))?;
        // A username can change hands before the last run, so the plan keeps the person who has it now.
        plan.to.0 = self.person_behind(device, &plan.to.0).await?;
        self.keep_files(&mut plan.content).await?;
        let text = serde_json::to_string(&plan).map_err(anyhow::Error::from)?;
        let (id, row) = (uuid::Uuid::new_v4().to_string(), device.to_owned());
        let made = self.store.write(move |c| {
            c.execute(
                "INSERT INTO schedules (id, device_id, plan, status, next_run_at, request_key, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 'active', ?4, ?5, ?6, ?6) ON CONFLICT DO NOTHING",
                params![id, row, text, first, key, now()],
            )?;
            // The same key again: the caller gets what it made the first time.
            c.query_row(
                "SELECT id FROM schedules WHERE id = ?1 OR (device_id = ?2 AND request_key = ?3)",
                params![id, row, key],
                |r| r.get::<_, String>(0),
            )
        });
        let id = made.await?;
        self.clock.notify_one();
        self.schedule(device, &id)
    }

    pub fn schedule(&self, device: &str, id: &str) -> Result<Schedule, ApiError> {
        let found = self.store.read_now(|c| {
            c.prepare_cached(&format!("{SELECT} WHERE device_id = ?1 AND id = ?2"))?
                .query_row([device, id], schedule)
                .optional()
        })?;
        found.ok_or_else(|| ApiError::new(404, "SCHEDULE_NOT_FOUND", format!("There is no schedule \"{id}\".")))
    }

    pub async fn schedules(&self, device: &str, status: Option<String>) -> Result<Vec<Schedule>, ApiError> {
        let device = device.to_owned();
        let found = self.store.read(move |c| {
            c.prepare_cached(&format!(
                "{SELECT} WHERE device_id = ?1 AND (?2 IS NULL OR status = ?2)
                 ORDER BY next_run_at IS NULL, next_run_at, created_at DESC LIMIT 1000"
            ))?
            .query_map(params![device, status], schedule)?
            .collect()
        });
        Ok(found.await?)
    }

    /// Pauses, resumes or cancels a schedule.
    pub async fn set_schedule(&self, device: &str, id: &str, to: &'static str) -> Result<Schedule, ApiError> {
        let current = self.schedule(device, id)?;
        let allowed = match to {
            "paused" => current.status == "active",
            "active" => current.status == "paused",
            _ => matches!(current.status.as_str(), "active" | "paused"),
        };
        if !allowed {
            let text = format!("This schedule is {}, so it cannot become {to}.", current.status);
            return Err(ApiError::new(409, "SCHEDULE_STATE", text));
        }
        let next = match to {
            // What passed during the pause is not sent afterwards.
            "active" if current.plan.repeat == Repeat::Once => Some(current.plan.first_at.max(now())),
            "active" => current.plan.next(now()),
            _ => None,
        };
        let row = id.to_owned();
        self.store
            .write(move |c| {
                c.execute(
                    "UPDATE schedules SET status = ?2, next_run_at = ?3, updated_at = ?4 WHERE id = ?1",
                    params![row, if to == "active" && next.is_none() { "completed" } else { to }, next, now()],
                )
            })
            .await?;
        self.clock.notify_one();
        self.schedule(device, id)
    }

    async fn run_schedule(&self, device: String, due: Schedule) -> anyhow::Result<()> {
        let run = due.runs + 1;
        let sent = self
            .send(NewMessage {
                device: device.clone(),
                chat: due.plan.to.0.clone(),
                content: due.plan.content.clone(),
                extras: due.plan.extras.clone(),
                reply_to: None,
                // A crash right here cannot send the same run twice.
                idempotency_key: Some(format!("schedule:{}:{run}", due.id)),
                send_at: None,
                metadata: Some(serde_json::json!({ "schedule": due.id })),
            })
            .await;
        let full = due.plan.most.is_some_and(|most| run >= most);
        // Runs missed while the server was off are not made up for one by one.
        let next = if full { None } else { due.plan.next(now().max(due.next_run_at.unwrap_or(0))) };
        let status = match (&next, &sent) {
            (Some(_), _) => "active",
            (None, Err(_)) if due.plan.repeat == Repeat::Once => "failed",
            (None, _) => "completed",
        };
        let (message, error) = match sent {
            Ok(m) => (Some(m.id), None),
            Err(e) => (None, Some(e.message)),
        };
        self.store
            .write(move |c| {
                c.execute(
                    "UPDATE schedules SET runs = ?2, last_run_at = ?3, last_message_id = coalesce(?4, last_message_id),
                        last_error = ?5, next_run_at = ?6, status = ?7, updated_at = ?3 WHERE id = ?1 AND status = 'active'",
                    params![due.id, run, now(), message, error, next, status],
                )
            })
            .await?;
        Ok(())
    }

    async fn due_schedules(&self) -> anyhow::Result<Vec<(String, Schedule)>> {
        let sql = "SELECT s.id, s.device_id FROM schedules s WHERE s.next_run_at <= ?1 AND s.status = 'active' ORDER BY s.next_run_at LIMIT 100";
        let ids: Vec<(String, String)> = self
            .store
            .read(move |c| c.prepare_cached(sql)?.query_map([now()], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .await?;
        Ok(ids
            .into_iter()
            .filter_map(|(id, device)| Some((device.clone(), self.schedule(&device, &id).ok()?)))
            .collect())
    }
}

/// Starts what is due: schedules and blasts.
pub(crate) async fn run_clock(core: Weak<Core>) {
    loop {
        let Some(core) = core.upgrade() else { return };
        let work = async {
            for (device, due) in core.due_schedules().await? {
                core.run_schedule(device, due).await?;
            }
            core.run_blasts().await?;
            let next = "SELECT min(at) FROM (SELECT min(next_run_at) AS at FROM schedules UNION ALL SELECT min(next_at) FROM blasts)";
            anyhow::Ok(core.store.read_now(|c| c.query_row(next, [], |r| r.get::<_, Option<i64>>(0)))?)
        };
        let pause = match work.await {
            Ok(Some(at)) => Duration::from_secs((at - now()).clamp(0, 60) as u64).max(Duration::from_millis(100)),
            Ok(None) => Duration::from_secs(60),
            Err(e) => {
                tracing::error!(error = %format!("{e:#}"), "the clock stopped for a moment");
                Duration::from_secs(5)
            }
        };
        let clock = core.clock.clone();
        drop(core);
        let _ = tokio::time::timeout(pause, clock.notified()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(repeat: &str, first: &str, more: serde_json::Value) -> Plan {
        let mut all = serde_json::json!({
            "to": "6281234567890", "content": { "type": "text", "text": "x" }, "repeat": repeat, "timezone": "Europe/Berlin",
            "first_at": moment(first, Some("Europe/Berlin")).unwrap(),
        });
        all.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        serde_json::from_value(all).unwrap()
    }

    fn runs(plan: &Plan, count: usize) -> Vec<String> {
        let zone = zone(plan.timezone.as_deref()).unwrap();
        let mut at = plan.start();
        let mut all = Vec::new();
        while let (Some(moment), true) = (at, all.len() < count) {
            all.push(
                Timestamp::from_second(moment)
                    .unwrap()
                    .to_zoned_datetime(zone.clone())
                    .strftime("%m-%d %H:%M")
                    .to_string(),
            );
            at = plan.next(moment);
        }
        all
    }

    #[test]
    fn repeats_keep_the_local_time_and_know_short_months() {
        let none = serde_json::json!({});
        // Summer time starts on 29 March 2026.
        assert_eq!(
            runs(&plan("daily", "2026-03-28T09:00", none.clone()), 3),
            ["03-28 09:00", "03-29 09:00", "03-30 09:00"]
        );
        assert_eq!(runs(&plan("monthly", "2026-01-31T08:00", none), 3), ["01-31 08:00", "02-28 08:00", "03-31 08:00"]);
        let days = serde_json::json!({ "weekdays": [1, 5] });
        assert_eq!(runs(&plan("weekly", "2026-01-01T07:00", days), 3), ["01-02 07:00", "01-05 07:00", "01-09 07:00"]);
        let ends = serde_json::json!({ "ends_at": moment("2026-01-02T12:00", Some("Europe/Berlin")).unwrap() });
        assert_eq!(runs(&plan("daily", "2026-01-01T07:00", ends), 9).len(), 2);
    }
}
