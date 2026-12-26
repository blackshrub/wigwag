//! One message to many people, slowly: a pause between two people, an own text for each, and a stop as soon as
//! WhatsApp limits the number.

use std::collections::HashSet;

use rusqlite::{OptionalExtension, Row, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::content::{Content, Extras};
use crate::core::{ApiError, Core, NewMessage, address, now};
use crate::ops::types::Address;
use crate::ops::whatsapp::ContactCheck;
use crate::template::{self, Variables};

const MOST_PEOPLE: usize = 100_000;
/// This many failures in a row mean that something is wrong with the number or the message, not with the people.
const FAILURES_IN_A_ROW: i64 = 5;

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Person {
    pub to: String,
    /// Values for the places in the message, such as `{"name": "Ana"}`.
    #[serde(default)]
    pub variables: Variables,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewBlast {
    pub name: String,
    /// Every text in it may hold places such as `{{name}}`. `{{phone}}` always works.
    pub content: Content,
    /// The people, or use `csv`.
    #[serde(default)]
    pub recipients: Vec<Person>,
    /// A table with a header line. The column `phone` is needed, every other column fills the place of its name.
    pub csv: Option<String>,
    /// The pause between two people, 1 to 86400. 5 when left out. Some variation is added.
    pub interval_seconds: Option<i64>,
    /// Unix time in seconds. Starts now when left out.
    pub starts_at: Option<i64>,
    /// Leave out numbers that are not on WhatsApp instead of trying them.
    #[serde(default)]
    pub check_numbers: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct RowError {
    /// The line in the CSV, or the place in `recipients` counted from 1.
    pub row: usize,
    pub phone: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Sample {
    pub to: String,
    pub content: Content,
}

/// What a blast would do, without sending anything.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Preview {
    pub total: usize,
    pub valid: usize,
    pub invalid: usize,
    pub opted_out: usize,
    pub estimated_seconds: i64,
    pub variables: Vec<String>,
    /// The first three messages as the people would get them.
    pub samples: Vec<Sample>,
    /// At most 100.
    pub errors: Vec<RowError>,
}

#[derive(Debug, Clone, Default, Serialize, JsonSchema)]
pub struct Counts {
    pub total: i64,
    pub pending: i64,
    /// Given to WhatsApp, no answer yet.
    pub sending: i64,
    /// Accepted by WhatsApp, also counting the delivered and read ones.
    pub sent: i64,
    pub delivered: i64,
    pub read: i64,
    pub failed: i64,
    /// Left out: opted out, or not on WhatsApp.
    pub skipped: i64,
    pub cancelled: i64,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Blast {
    pub id: String,
    pub name: String,
    pub content: Content,
    /// `waiting`, `running`, `paused`, `completed` or `cancelled`.
    pub status: String,
    pub interval_seconds: i64,
    pub starts_at: i64,
    pub counts: Counts,
    /// Why it stopped by itself, or the last problem.
    pub last_error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Recipient {
    pub n: i64,
    pub to: String,
    pub variables: Variables,
    /// `pending`, `sending`, `sent`, `delivered`, `read`, `failed`, `skipped` or `cancelled`.
    pub status: String,
    pub message_id: Option<String>,
    pub error: Option<String>,
    /// When it went to WhatsApp.
    pub sent_at: Option<i64>,
}

type Line = (usize, String, Variables);

/// Reads CSV the way spreadsheets write it: quotes, commas or semicolons, and a byte order mark.
pub fn read_csv(text: &str) -> Result<Vec<Line>, ApiError> {
    let text = text.trim_start_matches('\u{feff}');
    let first = text.lines().next().unwrap_or_default();
    let mark = if first.matches(';').count() > first.matches(',').count() { ';' } else { ',' };
    let mut rows: Vec<(usize, Vec<String>)> = Vec::new();
    let (mut row, mut cell, mut quoted, mut line, mut start) = (Vec::new(), String::new(), false, 1, 1);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if quoted || cell.trim().is_empty() => {
                quoted = !quoted;
                if quoted {
                    cell.clear();
                }
            }
            _ if c == mark && !quoted => row.push(std::mem::take(&mut cell)),
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push((start, std::mem::take(&mut row)));
                line += 1;
                start = line;
            }
            '\r' if !quoted => {}
            _ => {
                line += usize::from(c == '\n');
                cell.push(c);
            }
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push((start, row));
    }
    let mut rows = rows.into_iter().filter(|(_, r)| r.iter().any(|c| !c.trim().is_empty()));
    let bad = |text: &str| ApiError::new(400, "INVALID_CSV", text);
    let (_, head) = rows.next().ok_or_else(|| bad("The CSV is empty."))?;
    let head: Vec<String> = head.iter().map(|h| h.trim().to_lowercase()).collect();
    let known = ["phone", "number", "to", "whatsapp", "phone_number"];
    let phone = head.iter().position(|h| known.contains(&h.as_str()));
    let phone = phone.ok_or_else(|| bad("The first line needs a column called phone."))?;
    Ok(rows
        .map(|(line, cells)| {
            let to = cells.get(phone).map(|c| c.trim().to_owned()).unwrap_or_default();
            let named = head.iter().enumerate().filter(|(i, h)| *i != phone && !h.is_empty());
            let values = named.map(|(i, h)| (h.clone(), cells.get(i).map(|c| c.trim().to_owned()).unwrap_or_default()));
            (line, to, values.collect())
        })
        .collect())
}

struct Sorted {
    preview: Preview,
    people: Vec<(String, Variables)>,
}

fn blast(r: &Row) -> rusqlite::Result<Blast> {
    let broken = |_| Content::Other { kind: "broken".into(), text: None };
    Ok(Blast {
        id: r.get(0)?,
        name: r.get(1)?,
        content: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_else(broken),
        interval_seconds: r.get(3)?,
        status: r.get(4)?,
        starts_at: r.get(5)?,
        last_error: r.get(6)?,
        created_at: r.get(7)?,
        updated_at: r.get(8)?,
        counts: Counts::default(),
    })
}

const SELECT: &str =
    "SELECT id, name, content, interval_seconds, status, starts_at, last_error, created_at, updated_at FROM blasts";

/// How far each message got decides the state of its person, so there is one truth.
const PEOPLE: &str = "SELECT p.n, p.chat, p.variables, CASE WHEN p.status <> 'handed' THEN p.status ELSE
        CASE m.state WHEN 2 THEN 'sent' WHEN 3 THEN 'delivered' WHEN 4 THEN 'read' WHEN -1 THEN 'failed' ELSE 'sending' END END AS status,
        p.message_id, coalesce(p.error, m.error), iif(m.state >= 2, m.created_at, NULL)
    FROM blast_people p JOIN blasts b ON b.id = p.blast_id
    LEFT JOIN messages m ON m.device_id = b.device_id AND m.id = p.message_id AND m.chat = p.chat
    WHERE p.blast_id = ?1";

fn counts(c: &rusqlite::Connection, id: &str) -> rusqlite::Result<Counts> {
    let mut all = Counts::default();
    let sql = format!("SELECT status, count(*) FROM ({PEOPLE}) GROUP BY status");
    let mut rows = c.prepare_cached(&sql)?;
    let mut rows = rows.query([id])?;
    while let Some(r) = rows.next()? {
        let count: i64 = r.get(1)?;
        all.total += count;
        match r.get::<_, String>(0)?.as_str() {
            "pending" => all.pending = count,
            "sending" => all.sending = count,
            "sent" => all.sent += count,
            "delivered" => (all.sent, all.delivered) = (all.sent + count, all.delivered + count),
            "read" => (all.sent, all.delivered, all.read) = (all.sent + count, all.delivered + count, count),
            "failed" => all.failed = count,
            "skipped" => all.skipped = count,
            _ => all.cancelled = count,
        }
    }
    Ok(all)
}

/// Why a blast rests. It waits for everyone, because a blast during a restriction makes the restriction longer.
fn limited(until: i64) -> String {
    format!(
        "WhatsApp limits this number until {}, so a blast waits for everyone, also for people it knows.",
        crate::webhook::rfc3339(until)
    )
}

impl Core {
    async fn sort_out(&self, device: &str, new: &NewBlast) -> Result<Sorted, ApiError> {
        let rows: Vec<Line> = match &new.csv {
            Some(text) => read_csv(text)?,
            None => {
                new.recipients.iter().enumerate().map(|(i, p)| (i + 1, p.to.clone(), p.variables.clone())).collect()
            }
        };
        if rows.is_empty() || rows.len() > MOST_PEOPLE {
            let text = format!("Give 1 to {MOST_PEOPLE} people, in recipients or in csv.");
            return Err(ApiError::new(400, "VALIDATION_ERROR", text));
        }
        let total = rows.len();
        let out: HashSet<String> = self.opt_outs(device).await?.into_iter().map(|o| o.chat).collect();
        let (mut people, mut errors, mut samples, mut seen) = (Vec::new(), Vec::new(), Vec::new(), HashSet::new());
        let (mut invalid, mut opted_out) = (0, 0);
        for (row, phone, mut variables) in rows {
            let ready = address(&phone).and_then(|to| {
                variables.entry("phone".into()).or_insert_with(|| to.split('@').next().unwrap_or_default().to_owned());
                if !seen.insert(to.clone()) {
                    return Err(ApiError::new(400, "DUPLICATE", "This number is in the list more than once."));
                }
                let content = template::fill(&new.content, &variables)?;
                content.check()?;
                Ok((to, content))
            });
            match ready {
                Ok((to, _)) if out.contains(&to) => opted_out += 1,
                Ok((to, content)) => {
                    if samples.len() < 3 {
                        samples.push(Sample { to: to.clone(), content });
                    }
                    people.push((to, variables));
                }
                Err(e) => {
                    invalid += 1;
                    if errors.len() < 100 {
                        errors.push(RowError { row, phone, error: e.message });
                    }
                }
            }
        }
        let pause = new.interval_seconds.unwrap_or(5);
        let preview = Preview {
            total,
            valid: people.len(),
            invalid,
            opted_out,
            estimated_seconds: pause * (people.len() as i64 - 1).max(0),
            variables: template::names(&new.content),
            samples,
            errors,
        };
        Ok(Sorted { preview, people })
    }

    pub async fn preview_blast(&self, device: &str, new: NewBlast) -> Result<Preview, ApiError> {
        Ok(self.sort_out(device, &new).await?.preview)
    }

    pub async fn add_blast(&self, device: &str, mut new: NewBlast, key: Option<String>) -> Result<Blast, ApiError> {
        self.line(device)?;
        if let Some(key) = &key {
            let sql = "SELECT id FROM blasts WHERE device_id = ?1 AND request_key = ?2";
            let known: Option<String> =
                self.store.read_now(|c| c.query_row(sql, [device, key], |r| r.get(0)).optional())?;
            if let Some(id) = known {
                return self.blast(device, &id);
            }
        }
        let bad = |text: &str| ApiError::new(400, "VALIDATION_ERROR", text);
        if new.name.trim().is_empty() || new.name.len() > 200 {
            return Err(bad("name: 1 to 200 characters."));
        }
        let pause = new.interval_seconds.unwrap_or(5);
        if !(1..=86_400).contains(&pause) {
            return Err(bad("interval_seconds: 1 to 86400."));
        }
        let sorted = self.sort_out(device, &new).await?;
        if let Some(first) = sorted.preview.errors.first() {
            let text = format!(
                "{} of {} people cannot get this message. Row {}: {} Preview the blast to see all of them.",
                sorted.preview.invalid, sorted.preview.total, first.row, first.error
            );
            return Err(ApiError::new(422, "INVALID_RECIPIENTS", text));
        }
        if sorted.people.is_empty() {
            return Err(ApiError::new(422, "NO_RECIPIENTS", "Everyone in this list has opted out."));
        }
        self.keep_files(&mut new.content).await?;
        let content = serde_json::to_string(&new.content).map_err(anyhow::Error::from)?;
        let (id, row, at) = (uuid::Uuid::new_v4().to_string(), device.to_owned(), now());
        let made = id.clone();
        self.store
            .write(move |c| {
                let starts = new.starts_at.unwrap_or(at).max(at);
                c.execute(
                    "INSERT INTO blasts (id, device_id, name, content, interval_seconds, check_numbers, status, next_at,
                        starts_at, request_key, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9, ?10, ?10)",
                    params![
                        id, row, new.name, content, pause, new.check_numbers,
                        if starts > at { "waiting" } else { "running" }, starts, key, at
                    ],
                )?;
                let mut add = c.prepare_cached(
                    "INSERT INTO blast_people (blast_id, n, chat, variables) VALUES (?1, ?2, ?3, ?4)",
                )?;
                for (n, (to, variables)) in sorted.people.iter().enumerate() {
                    add.execute(params![id, n as i64 + 1, to, serde_json::to_string(variables).unwrap_or_default()])?;
                }
                Ok(())
            })
            .await?;
        self.clock.notify_one();
        self.blast(device, &made)
    }

    pub fn blast(&self, device: &str, id: &str) -> Result<Blast, ApiError> {
        let found = self.store.read_now(|c| {
            let sql = format!("{SELECT} WHERE device_id = ?1 AND id = ?2");
            let Some(mut found) = c.prepare_cached(&sql)?.query_row([device, id], blast).optional()? else {
                return Ok(None);
            };
            found.counts = counts(c, id)?;
            Ok(Some(found))
        })?;
        found.ok_or_else(|| ApiError::new(404, "BLAST_NOT_FOUND", format!("There is no blast \"{id}\".")))
    }

    pub async fn blasts(&self, device: &str, status: Option<String>) -> Result<Vec<Blast>, ApiError> {
        let device = device.to_owned();
        let found = self.store.read(move |c| {
            let sql = format!(
                "{SELECT} WHERE device_id = ?1 AND (?2 IS NULL OR status = ?2) ORDER BY created_at DESC LIMIT 200"
            );
            let mut all: Vec<Blast> =
                c.prepare_cached(&sql)?.query_map(params![device, status], blast)?.collect::<rusqlite::Result<_>>()?;
            for one in &mut all {
                one.counts = counts(c, &one.id)?;
            }
            Ok(all)
        });
        Ok(found.await?)
    }

    pub async fn blast_people(
        &self,
        device: &str,
        id: &str,
        status: Option<String>,
        after: i64,
        limit: i64,
    ) -> Result<Vec<Recipient>, ApiError> {
        self.blast(device, id)?;
        let id = id.to_owned();
        let found = self.store.read(move |c| {
            let sql =
                format!("SELECT * FROM ({PEOPLE}) WHERE n > ?2 AND (?3 IS NULL OR status = ?3) ORDER BY n LIMIT ?4");
            c.prepare_cached(&sql)?
                .query_map(params![id, after, status, limit.clamp(1, 1000)], |r| {
                    Ok(Recipient {
                        n: r.get(0)?,
                        to: r.get(1)?,
                        variables: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default(),
                        status: r.get(3)?,
                        message_id: r.get(4)?,
                        error: r.get(5)?,
                        sent_at: r.get(6)?,
                    })
                })?
                .collect()
        });
        Ok(found.await?)
    }

    /// Pauses, resumes or cancels a blast.
    pub async fn set_blast(&self, device: &str, id: &str, to: &'static str) -> Result<Blast, ApiError> {
        let current = self.blast(device, id)?;
        let allowed = match to {
            "paused" => matches!(current.status.as_str(), "running" | "waiting"),
            "running" => current.status == "paused",
            _ => matches!(current.status.as_str(), "running" | "waiting" | "paused"),
        };
        if !allowed {
            let text = format!("This blast is {}, so it cannot become {to}.", current.status);
            return Err(ApiError::new(409, "BLAST_STATE", text));
        }
        if to == "running"
            && let Some(until) = self.device(device).await?.restricted_until
        {
            return Err(ApiError::new(409, "NUMBER_LIMITED", limited(until)));
        }
        self.mark_blast(id, to, None).await?;
        self.clock.notify_one();
        self.blast(device, id)
    }

    async fn mark_blast(&self, id: &str, to: &'static str, why: Option<String>) -> anyhow::Result<()> {
        let id = id.to_owned();
        self.store
            .write(move |c| {
                c.execute(
                    "UPDATE blasts SET status = ?2, last_error = ?3, updated_at = ?4,
                        next_at = CASE WHEN ?2 = 'running' THEN max(starts_at, ?4) END WHERE id = ?1",
                    params![id, to, why, now()],
                )?;
                if to == "cancelled" {
                    c.execute(
                        "UPDATE blast_people SET status = 'cancelled' WHERE blast_id = ?1 AND status = 'pending'",
                        [id],
                    )?;
                }
                Ok(())
            })
            .await
    }

    pub(crate) async fn run_blasts(&self) -> anyhow::Result<()> {
        let sql = "SELECT id, device_id FROM blasts WHERE next_at <= ?1 AND status IN ('running', 'waiting') LIMIT 100";
        let due: Vec<(String, String)> = self
            .store
            .read(move |c| c.prepare_cached(sql)?.query_map([now()], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .await?;
        for (id, device) in due {
            self.next_of_blast(&device, &id).await?;
        }
        Ok(())
    }

    async fn next_of_blast(&self, device: &str, id: &str) -> anyhow::Result<()> {
        let later = |seconds: i64| {
            let id = id.to_owned();
            let sql =
                "UPDATE blasts SET next_at = ?2, status = 'running' WHERE id = ?1 AND status IN ('running', 'waiting')";
            self.store.write(move |c| c.execute(sql, params![id, now() + seconds]))
        };
        // Nothing piles up in the queue while the number is offline.
        if !self.is_online(device) {
            later(15).await?;
            return Ok(());
        }
        if let Ok(d) = self.device(device).await
            && let Some(until) = d.restricted_until
        {
            return self.stop_blast(device, id, limited(until)).await;
        }
        // A whole list that waited for the morning would go out in one burst, so the blast itself rests.
        if let Some(opens) = self.device_settings(device).ok().and_then(|own| own.opens(now())) {
            later(opens - now()).await?;
            return Ok(());
        }
        type Next = (i64, String, String, String, i64, bool);
        let (row, key) = (id.to_owned(), device.to_owned());
        let (next, failures): (Option<Next>, i64) = self
            .store
            .read(move |c| {
                let next = c
                    .prepare_cached(
                        "SELECT p.n, p.chat, p.variables, b.content, b.interval_seconds, b.check_numbers
                         FROM blast_people p JOIN blasts b ON b.id = p.blast_id
                         WHERE p.blast_id = ?1 AND p.status = 'pending' ORDER BY p.n LIMIT 1",
                    )?
                    .query_row([&row], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))
                    .optional()?;
                let failures = c
                    .prepare_cached(
                        "SELECT count(*) FROM (SELECT m.state AS state FROM blast_people p JOIN messages m
                            ON m.device_id = ?2 AND m.id = p.message_id AND m.chat = p.chat
                         WHERE p.blast_id = ?1 AND p.status = 'handed' ORDER BY p.n DESC LIMIT ?3) WHERE state = -1",
                    )?
                    .query_row(params![row, key, FAILURES_IN_A_ROW], |r| r.get(0))?;
                Ok((next, failures))
            })
            .await?;
        let Some((n, chat, variables, content, pause, check)) = next else {
            self.mark_blast(id, "completed", None).await?;
            return self.device_event(device, "blast.completed", json!({ "id": id })).await;
        };
        if failures >= FAILURES_IN_A_ROW {
            let why = format!("The last {FAILURES_IN_A_ROW} messages failed. Look at their errors before it goes on.");
            return self.stop_blast(device, id, why).await;
        }
        let result = self.send_one(device, id, n, &chat, &variables, &content, check).await;
        let (status, message, error) = match result {
            Ok(Some(message)) => ("handed", Some(message), None),
            Ok(None) => ("skipped", None, Some("This number is not on WhatsApp, or opted out.".to_owned())),
            Err(e) if e.status >= 500 || e.status == 409 => {
                tracing::warn!(device, blast = id, error = e.message, "a blast waits a moment");
                later(15).await?;
                return Ok(());
            }
            Err(e) => ("failed", None, Some(e.message)),
        };
        // Up to a fifth more or less, because nobody writes like a clock.
        let wait = if status == "skipped" { 0 } else { spread(pause) };
        let row = id.to_owned();
        self.store
            .write(move |c| {
                c.execute(
                    "UPDATE blast_people SET status = ?3, message_id = ?4, error = ?5 WHERE blast_id = ?1 AND n = ?2 AND status = 'pending'",
                    params![row, n, status, message, error],
                )?;
                c.execute(
                    "UPDATE blasts SET next_at = ?2, status = 'running', updated_at = ?3 WHERE id = ?1 AND status IN ('running', 'waiting')",
                    params![row, now() + wait, now()],
                )
            })
            .await?;
        Ok(())
    }

    async fn stop_blast(&self, device: &str, id: &str, why: String) -> anyhow::Result<()> {
        self.mark_blast(id, "paused", Some(why.clone())).await?;
        self.device_event(device, "blast.paused", json!({ "id": id, "reason": why })).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_one(
        &self,
        device: &str,
        id: &str,
        n: i64,
        chat: &str,
        variables: &str,
        content: &str,
        check: bool,
    ) -> Result<Option<String>, ApiError> {
        // Someone may have opted out after the blast was made.
        let sql = "SELECT EXISTS (SELECT 1 FROM opt_outs WHERE device_id = ?1 AND chat = ?2)";
        if self.store.read_now(|c| c.prepare_cached(sql)?.query_row([device, chat], |r| r.get::<_, bool>(0)))? {
            return Ok(None);
        }
        if check && chat.ends_with("@s.whatsapp.net") {
            let known = self.act(device, ContactCheck { phones: vec![Address(chat.into())] }).await?;
            if known.iter().all(|k| !k.on_whatsapp) {
                return Ok(None);
            }
        }
        let content: Content = serde_json::from_str(content).map_err(anyhow::Error::from)?;
        let variables: Variables = serde_json::from_str(variables).unwrap_or_default();
        let message = NewMessage {
            device: device.into(),
            chat: chat.into(),
            content: template::fill(&content, &variables)?,
            extras: Extras::default(),
            reply_to: None,
            idempotency_key: Some(format!("blast:{id}:{n}")),
            send_at: None,
            metadata: Some(json!({ "blast": id })),
        };
        self.send(message).await.map(|m| Some(m.id))
    }

    // People who do not want blasts

    pub async fn opt_outs(&self, device: &str) -> Result<Vec<OptOut>, ApiError> {
        let device = device.to_owned();
        let sql = "SELECT chat, source, at FROM opt_outs WHERE device_id = ?1 ORDER BY at DESC, chat";
        let found = self.store.read(move |c| {
            c.prepare_cached(sql)?
                .query_map([device], |r| Ok(OptOut { chat: r.get(0)?, source: r.get(1)?, at: r.get(2)? }))?
                .collect()
        });
        Ok(found.await?)
    }

    pub async fn set_opt_out(&self, device: &str, chat: String, out: bool) -> Result<(), ApiError> {
        let device = device.to_owned();
        self.store.write(move |c| opt_out(c, &device, &chat, "api", out)).await?;
        Ok(())
    }
}

pub(crate) fn opt_out(
    c: &rusqlite::Connection,
    device: &str,
    chat: &str,
    source: &str,
    out: bool,
) -> rusqlite::Result<bool> {
    let changed = if out {
        c.prepare_cached("INSERT OR IGNORE INTO opt_outs (device_id, chat, source, at) VALUES (?1, ?2, ?3, ?4)")?
            .execute(params![device, chat, source, now()])?
    } else {
        c.prepare_cached("DELETE FROM opt_outs WHERE device_id = ?1 AND chat = ?2")?.execute([device, chat])?
    };
    Ok(changed > 0)
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct OptOut {
    pub chat: String,
    /// `message` when the person asked for it, `api` when you set it.
    pub source: String,
    pub at: i64,
}

fn spread(pause: i64) -> i64 {
    let part = pause / 5;
    if part == 0 { pause } else { pause - part + (uuid::Uuid::new_v4().as_u128() % (2 * part as u128 + 1)) as i64 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spreadsheets_are_read_as_people_save_them() {
        let text =
            "\u{feff}Name;Phone;Note\r\n\"Ana; Maria\";62812;\"says \"\"hi\"\"\r\ntwice\"\r\n\r\nBudi;+62 813;\r\n";
        let rows = read_csv(text).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].0, rows[0].1.as_str(), rows[0].2["name"].as_str()), (2, "62812", "Ana; Maria"));
        assert_eq!(rows[0].2["note"], "says \"hi\"\r\ntwice");
        assert_eq!((rows[1].0, rows[1].1.as_str()), (5, "+62 813"));
        assert!(read_csv("a,b\n1,2").is_err());
    }
}
