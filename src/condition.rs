//! How a number is doing, in words with the facts behind them, and the test that finds a connection which looks alive
//! and is dead.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OptionalExtension, params};
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::json;
use tokio::sync::oneshot;
use tokio::time::timeout;

use crate::content::Content;
use crate::core::{ApiError, Core, now};
use crate::engine::{Outgoing, SendFailure};
use crate::ops::types::{Key, NewChatLimit};
use crate::ops::whatsapp::{Action, DeleteForMe};
use crate::rules;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS self_tests (
    device_id TEXT PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    at INTEGER NOT NULL,
    ok INTEGER NOT NULL,
    took_ms INTEGER NOT NULL,
    reconnected INTEGER NOT NULL,
    error TEXT
) STRICT, WITHOUT ROWID;
-- The number whose chats a device holds, also while no phone is linked.
CREATE TABLE IF NOT EXISTS device_numbers (
    device_id TEXT PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    jid TEXT NOT NULL
) STRICT, WITHOUT ROWID;
INSERT OR IGNORE INTO device_numbers (device_id, jid) SELECT id, jid FROM devices WHERE jid IS NOT NULL;
CREATE INDEX IF NOT EXISTS events_device ON events (device_id, seq) WHERE event GLOB 'device.*';
";

const DAY: i64 = 86_400;
/// How often the timer looks at every number.
const LOOK: Duration = Duration::from_secs(30);
/// A new connection did not help. The next one waits this long, so a number never connects in a circle.
const AGAIN: i64 = 900;
/// Messages looked at for the last day. A busy server has more, and the newest ones tell enough.
const MOST: i64 = 50_000;
/// So many people have to be written to before their silence says something.
const ENOUGH: i64 = 10;

/// What came out of a message this number sent to itself.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct SelfTest {
    pub at: i64,
    pub ok: bool,
    /// Until WhatsApp answered.
    pub took_ms: i64,
    /// The first connection gave no answer, so a new one was opened.
    pub reconnected: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Mood {
    Good,
    /// It works, and somebody should look at it.
    Attention,
    /// It does not send or receive.
    Stopped,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Fact {
    /// `connection`, `restriction`, `queue`, `messages`, `new_chats`, `whatsapp_limit`, `answers`, `self_test` or
    /// `webhooks`.
    pub about: &'static str,
    pub state: Mood,
    pub text: String,
    /// What to do about it. Nothing when it is fine.
    pub next: Option<&'static str>,
    /// The moment the text speaks of: since when, or until when for a restriction.
    pub at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Condition {
    /// The worst of the facts.
    pub state: Mood,
    pub summary: String,
    pub next: Option<&'static str>,
    pub facts: Vec<Fact>,
}

/// Read from the database in one go.
#[derive(Default)]
struct Numbers {
    linked: bool,
    linked_at: Option<i64>,
    restricted: Option<(i64, String)>,
    connected_at: Option<i64>,
    lost_at: Option<i64>,
    logged_out: Option<(i64, String)>,
    drops: i64,
    sent: i64,
    failed: i64,
    reason: Option<String>,
    waiting: i64,
    oldest: Option<i64>,
    today: i64,
    asked: i64,
    answered: i64,
    test: Option<SelfTest>,
    whatsapp: Option<NewChatLimit>,
    undelivered: i64,
    now: Now,
}

/// What this process knows about the connection.
#[derive(Default)]
struct Now {
    online: bool,
    stopped: bool,
    /// Why it is away.
    why: Option<String>,
    /// Another program uses the login, so nothing is tried any more.
    gave_up: bool,
    /// Until the next try.
    minutes: i64,
}

fn read(c: &Connection, device: &str) -> rusqlite::Result<Numbers> {
    let at = now();
    let mut n = Numbers::default();
    let row = "SELECT jid IS NOT NULL, linked_at, restricted_until, coalesce(restricted_reason, '') FROM devices WHERE id = ?1";
    let until: (Option<i64>, String);
    (n.linked, n.linked_at, until) =
        c.prepare_cached(row)?.query_row([device], |r| Ok((r.get(0)?, r.get(1)?, (r.get(2)?, r.get(3)?))))?;
    n.restricted = until.0.filter(|t| *t > at).map(|t| (t, until.1));
    let last = |event: &str| -> rusqlite::Result<Option<(i64, String)>> {
        c.prepare_cached(
            "SELECT at, coalesce(json_extract(data, '$.message'), '') FROM events
             WHERE device_id = ?1 AND event GLOB 'device.*' AND event = ?2 ORDER BY seq DESC LIMIT 1",
        )?
        .query_row([device, event], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
    };
    n.connected_at = last("device.connected")?.map(|(at, _)| at);
    n.lost_at = last("device.disconnected")?.map(|(at, _)| at);
    n.logged_out = last("device.logged_out")?;
    n.drops = c
        .prepare_cached(
            "SELECT count(*) FROM events WHERE device_id = ?1 AND event GLOB 'device.*' AND event = 'device.disconnected'
                AND at > ?2 AND coalesce(json_extract(data, '$.reason'), '') <> 'reconnect'",
        )?
        .query_row(params![device, at - DAY], |r| r.get(0))?;
    (n.sent, n.failed) = c
        .prepare_cached(
            "SELECT count(*) FILTER (WHERE state >= 2), count(*) FILTER (WHERE state = -1 AND error_code NOT IN ('CANCELLED', 'REFUSED'))
             FROM messages WHERE seq > (SELECT coalesce(max(seq), 0) FROM messages) - ?3 AND device_id = ?1 AND from_me = 1
                AND updated_at > ?2",
        )?
        .query_row(params![device, at - DAY, MOST], |r| Ok((r.get(0)?, r.get(1)?)))?;
    n.reason = c
        .prepare_cached(
            "SELECT error FROM messages WHERE device_id = ?1 AND state = -1 AND updated_at > ?2
                AND error_code NOT IN ('CANCELLED', 'REFUSED') GROUP BY error_code ORDER BY count(*) DESC LIMIT 1",
        )?
        .query_row(params![device, at - DAY], |r| r.get(0))
        .optional()?
        .flatten();
    // What waits for its own time or for a person is not late.
    (n.waiting, n.oldest) = c
        .prepare_cached(
            "SELECT count(*), min(created_at) FROM messages WHERE device_id = ?1 AND from_me = 1 AND state IN (0, 1)
                AND not_before <= ?2 AND send_at IS NULL",
        )?
        .query_row(params![device, at], |r| Ok((r.get(0)?, r.get(1)?)))?;
    (n.today, n.asked, n.answered) = c
        .prepare_cached(
            "SELECT count(*) FILTER (WHERE first_out_at > ?3 AND coalesce(last_in_at, 0) = 0), count(*),
                count(*) FILTER (WHERE last_in_at > 0)
             FROM chats WHERE device_id = ?1 AND first_out_at > ?2 AND chat LIKE '%@s.whatsapp.net'",
        )?
        .query_row(params![device, at - 7 * DAY, at - DAY], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    n.test = c
        .prepare_cached("SELECT at, ok, took_ms, reconnected, error FROM self_tests WHERE device_id = ?1")?
        .query_row([device], |r| {
            let (at, ok, took_ms) = (r.get(0)?, r.get(1)?, r.get(2)?);
            Ok(SelfTest { at, ok, took_ms, reconnected: r.get(3)?, error: r.get(4)? })
        })
        .optional()?;
    n.undelivered = c
        .prepare_cached(
            "SELECT count(*) FROM deliveries WHERE next_at IS NOT NULL AND attempts > 0 AND device_id = ?1 AND created_at < ?2",
        )?
        .query_row(params![device, at - 600], |r| r.get(0))?;
    Ok(n)
}

fn many(n: i64, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

fn facts(n: Numbers, limit: Option<i64>) -> Vec<Fact> {
    use Mood::{Attention, Good, Stopped};
    let mut all = Vec::new();
    let mut add = |about, state, text: String, next: Option<&'static str>, at| {
        all.push(Fact { about, state, text, next, at });
    };
    if !n.linked {
        let (at, why) = n.logged_out.unwrap_or_default();
        let text = match (at, why.is_empty()) {
            (0, _) => "No phone is linked yet.".into(),
            (_, true) => "The link with the phone ended.".into(),
            (_, false) => format!("The link with the phone ended. {why}"),
        };
        add(
            "connection",
            Stopped,
            text,
            Some("Link it with a QR code or a pairing code."),
            Some(at).filter(|a| *a > 0),
        );
        return all;
    }
    if n.now.stopped {
        let next = "Start it when it should work again. What waits is sent then.";
        add("connection", Stopped, "Somebody stopped this device.".into(), Some(next), n.lost_at);
    } else if n.now.gave_up {
        let text = "Another program uses the login of this device, and WhatsApp allows one at a time.".into();
        let next = "Stop the other program, such as an old server or a copy of this data folder. Then connect this device again.";
        add("connection", Stopped, text, Some(next), n.lost_at);
    } else if !n.now.online {
        let next = "Look whether this server reaches the internet, and the number's proxy when it has one. It connects again by itself.";
        let why = n.now.why.map(|w| format!(" {w}")).unwrap_or_default();
        let soon = many(n.now.minutes.max(1), "minute");
        let text = format!("Not connected to WhatsApp.{why} The next try is within {soon}.");
        add("connection", Stopped, text, Some(next), n.lost_at);
    } else if n.drops >= 5 {
        let text = format!("Connected, but the connection was lost {} in the last day.", many(n.drops, "time"));
        add(
            "connection",
            Attention,
            text,
            Some("Look at the network of this server, or at the number's proxy."),
            n.connected_at,
        );
    } else {
        add("connection", Good, "Connected to WhatsApp.".into(), None, n.connected_at);
    }
    if let Some((until, why)) = n.restricted {
        if why.starts_with("temporary ban") {
            let next = "Wait until it ends. After that write only to people who expect it.";
            add("restriction", Stopped, "WhatsApp banned this number for a while.".into(), Some(next), Some(until));
        } else {
            let text = "WhatsApp does not let this number start new chats. Chats that exist still work.".into();
            let next = "Answer people who write to you, and use another number for new people until it ends. Blasts wait until then.";
            add("restriction", Attention, text, Some(next), Some(until));
        }
    }
    if n.waiting > 0 {
        let late = n.oldest.is_some_and(|at| now() - at > 600);
        let text = format!("{} not sent yet.", many(n.waiting, "message"));
        let next = late.then_some("Open the oldest one in the outbox. It says what it waits for.");
        add("queue", if late { Attention } else { Good }, text, next, n.oldest);
    }
    match (n.sent, n.failed) {
        (0, 0) => add("messages", Good, "Nothing was sent in the last day.".into(), None, None),
        (sent, 0) => {
            add("messages", Good, format!("{} sent in the last day, none failed.", many(sent, "message")), None, None)
        }
        (sent, failed) => {
            let much = failed * 10 >= sent + failed;
            let why = n.reason.map(|r| format!(" Mostly: {r}")).unwrap_or_default();
            let text = format!("{} sent in the last day, {failed} failed.{why}", many(sent, "message"));
            let next = much.then_some("Open the failed ones in the outbox. Each has its reason and what to do.");
            add("messages", if much { Attention } else { Good }, text, next, None);
        }
    }
    match limit {
        Some(most) if n.today >= most => {
            let text = format!("All {most} new chats of today are used. More go out tomorrow.");
            let next = "Nothing, unless you are sure. The setting new_chats_per_day changes it, and WhatsApp may restrict the number.";
            add("new_chats", Attention, text, Some(next), None);
        }
        Some(most) => add("new_chats", Good, format!("{} of {most} new chats used today.", n.today), None, None),
        None => add(
            "new_chats",
            Good,
            format!("{} started today. This number has no limit.", many(n.today, "new chat")),
            None,
            None,
        ),
    }
    if let Some((allowed, left)) = n.whatsapp.as_ref().and_then(|w| w.allowed.zip(w.left)) {
        let few = left * 5 <= allowed || n.whatsapp.as_ref().is_some_and(|w| w.warning.is_some());
        let text = format!("WhatsApp lets this number start {left} more new chats, of {allowed}.");
        let next =
            few.then_some("Wait for the date shown before you write to new people. Chats that exist still work.");
        let until = n.whatsapp.as_ref().and_then(|w| w.renews_at);
        add("whatsapp_limit", if few { Attention } else { Good }, text, next, until);
    }
    if n.asked >= ENOUGH {
        let few = n.answered * 5 < n.asked;
        let back = if n.answered == 1 { "has" } else { "have" };
        let text = format!(
            "{} of {} people this number first wrote to in the last week {back} written back.",
            n.answered, n.asked
        );
        let next = few
            .then_some("Write first only to people who expect it. WhatsApp restricts numbers that few people answer.");
        add("answers", if few { Attention } else { Good }, text, next, None);
    }
    if let Some(test) = n.test {
        let seconds = test.took_ms as f64 / 1000.0;
        let (state, text) = match (test.ok, test.reconnected) {
            (true, false) => (Good, format!("The last test message was answered in {seconds:.1} seconds.")),
            (true, true) => (Good, "The last test found a dead connection. A new one works.".into()),
            (false, _) => (Attention, format!("The last test failed: {}", test.error.unwrap_or_default())),
        };
        let next = (!test.ok).then_some("Test again. If it fails twice, look at the phone and link the number again.");
        add("self_test", state, text, next, Some(test.at));
    }
    if n.undelivered > 0 {
        let text = format!("{} wait because a webhook does not accept them.", many(n.undelivered, "event"));
        add(
            "webhooks",
            Attention,
            text,
            Some("Open the webhook. Its deliveries say what the receiver answered."),
            None,
        );
    }
    all
}

/// What came back for the message to the own number.
enum Heard {
    Answer(i64),
    Refused(String),
    Silence,
}

impl Core {
    pub async fn condition(&self, device: &str) -> Result<Condition, ApiError> {
        let line = self.line(device)?;
        let own = self.device_settings(device)?.new_chats_per_day.or(self.settings.new_chats_per_day);
        let row = device.to_owned();
        let whatsapp = self.known_limit(device, &line).await;
        let mut numbers = self.store.read(move |c| read(c, &row)).await?;
        numbers.whatsapp = whatsapp;
        numbers.now = {
            let away = line.away.lock();
            Now {
                online: self.is_online(device),
                stopped: line.stopped.load(Ordering::Relaxed),
                why: away.why.clone(),
                gave_up: away.gave_up(),
                minutes: away.minutes(),
            }
        };
        let limit = rules::daily_limit(own, numbers.linked_at, now());
        let facts = facts(numbers, limit);
        let state = facts.iter().map(|f| f.state).max().unwrap_or(Mood::Good);
        let worst = facts.iter().find(|f| f.state == state).filter(|_| state != Mood::Good);
        let (summary, next) = worst.map_or(("Works. Nothing needs you.".into(), None), |f| (f.text.clone(), f.next));
        Ok(Condition { state, summary, next, facts })
    }

    /// Sends a message to the own number and waits for WhatsApp to answer it. It is not kept in the inbox, and it is
    /// deleted on the phone again.
    async fn ask_myself(&self, device: &str) -> Result<Heard, ApiError> {
        let link = self.online_link(device).await?;
        let line = self.line(device)?;
        let sql = "SELECT jid FROM devices WHERE id = ?1";
        let jid: Option<String> = self.store.read_now(|c| c.query_row(sql, [device], |r| r.get(0)))?;
        let chat = jid.ok_or_else(|| ApiError::new(409, "DEVICE_NOT_READY", "No phone is linked."))?;
        let id = crate::outbox::new_message_id();
        let (reply, answer) = oneshot::channel();
        *line.test.lock() = Some((id.clone(), reply));
        let text = "A test from Wigwag: this number works. It deletes itself.".into();
        let message = Outgoing {
            id: id.clone(),
            chat: chat.clone(),
            content: Content::Text { text, link_preview: false },
            extras: Default::default(),
            reply: None,
            raw: None,
        };
        let (start, sent_at) = (Instant::now(), now());
        let wait = Duration::from_secs(self.settings.answer_within.max(1).unsigned_abs());
        let heard = timeout(wait, async {
            match link.send(&message).await {
                Ok(()) => match answer.await {
                    Ok(None) => Heard::Answer(start.elapsed().as_millis() as i64),
                    Ok(Some(code)) => Heard::Refused(format!("WhatsApp refused it with code {code}.")),
                    Err(_) => Heard::Silence,
                },
                Err(SendFailure::Permanent { reason, .. }) => Heard::Refused(reason),
                Err(SendFailure::Retry(_)) => Heard::Silence,
            }
        });
        let heard = heard.await.unwrap_or(Heard::Silence);
        *line.test.lock() = None;
        if matches!(heard, Heard::Answer(_)) {
            let key = Key { chat, id, sender: None, from_me: true };
            let action = Action::DeleteForMe(DeleteForMe { key, sent_at, keep_media: false });
            tokio::spawn(async move { timeout(Duration::from_secs(60), link.act(action)).await });
        }
        Ok(heard)
    }

    /// Opens a new connection and waits until it stands.
    async fn revive(&self, device: &str) -> Result<bool, ApiError> {
        let line = self.line(device)?;
        line.revived.store(now(), Ordering::Relaxed);
        tracing::warn!(device, "WhatsApp gives no answer, so a new connection is opened");
        self.reconnect_for(device, "no_answer").await?;
        for _ in 0..600 {
            if line.online.load(Ordering::Relaxed) {
                return Ok(true);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Ok(false)
    }

    pub async fn test_device(&self, device: &str) -> Result<SelfTest, ApiError> {
        let _alone = self.line(device)?.testing.clone().try_lock_owned().map_err(|_| {
            ApiError::new(
                409,
                "TEST_RUNS",
                "This number is being tested right now. The outcome stands in its health in a moment.",
            )
        })?;
        let mut heard = self.ask_myself(device).await?;
        let reconnected = matches!(heard, Heard::Silence);
        if reconnected && self.revive(device).await? {
            heard = self.ask_myself(device).await.unwrap_or(Heard::Silence);
        }
        let (took_ms, error) = match heard {
            Heard::Answer(took) => (took, None),
            Heard::Refused(why) => (0, Some(why)),
            Heard::Silence => (0, Some("WhatsApp gave no answer, also not over a new connection.".into())),
        };
        let test = SelfTest { at: now(), ok: error.is_none(), took_ms, reconnected, error };
        let (row, kept) = (device.to_owned(), test.clone());
        self.store
            .write(move |c| {
                c.execute(
                    "INSERT OR REPLACE INTO self_tests (device_id, at, ok, took_ms, reconnected, error)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![row, kept.at, kept.ok, kept.took_ms, kept.reconnected, kept.error],
                )
            })
            .await?;
        self.device_event(device, "device.self_test", json!(test)).await?;
        Ok(test)
    }

    /// Numbers with a message that was handed over three times without any sign of WhatsApp since.
    async fn silent(&self) -> anyhow::Result<Vec<String>> {
        let wait = self.settings.answer_within;
        let sql = "SELECT DISTINCT device_id FROM messages WHERE from_me = 1 AND state IN (0, 1) AND state = 1 AND attempts > 2";
        let found: Vec<String> =
            self.store.read(move |c| c.prepare_cached(sql)?.query_map([], |r| r.get(0))?.collect()).await?;
        let silent = |device: &String| {
            self.line(device).is_ok_and(|line| {
                line.online.load(Ordering::Relaxed)
                    && now() - line.heard.load(Ordering::Relaxed) > wait
                    && now() - line.revived.load(Ordering::Relaxed) > AGAIN
            })
        };
        Ok(found.into_iter().filter(silent).collect())
    }

    /// Numbers whose own timer says that it is time for a test.
    async fn due_for_test(&self) -> anyhow::Result<Vec<String>> {
        let found: Vec<(String, i64)> = self
            .store
            .read(|c| {
                c.prepare_cached(
                    "SELECT d.id, coalesce(t.at, 0) + 3600 * json_extract(d.settings, '$.self_test_hours') AS due
                     FROM devices d LEFT JOIN self_tests t ON t.device_id = d.id
                     WHERE d.jid IS NOT NULL AND json_extract(d.settings, '$.self_test_hours') > 0",
                )?
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
            })
            .await?;
        Ok(found.into_iter().filter(|(id, due)| *due <= now() && self.is_online(id)).map(|(id, _)| id).collect())
    }

    /// One look at every number, as the timer does it.
    pub async fn look_after(self: &Arc<Self>) -> anyhow::Result<()> {
        self.bring_back().await?;
        self.show_use();
        for device in self.silent().await? {
            let core = self.clone();
            tokio::spawn(async move {
                if let Err(e) = core.revive(&device).await {
                    tracing::error!(device, error = e.message, "could not open a new connection");
                }
            });
        }
        for device in self.due_for_test().await? {
            let core = self.clone();
            tokio::spawn(async move {
                if let Err(e) = core.test_device(&device).await {
                    tracing::warn!(device, error = e.message, "could not test the number");
                }
            });
        }
        Ok(())
    }
}

pub(crate) async fn run(core: Weak<Core>) {
    loop {
        tokio::time::sleep(LOOK).await;
        let Some(core) = core.upgrade() else { return };
        if let Err(e) = core.look_after().await {
            tracing::error!(error = %format!("{e:#}"), "could not look after the numbers");
        }
    }
}
