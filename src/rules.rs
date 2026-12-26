//! What a device does by itself: its settings, and answers to messages that match a rule.

use std::time::Duration;

use jiff::civil::Time;
use jiff::{Timestamp, tz::TimeZone};
use rusqlite::{Connection, OptionalExtension, Row, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::content::{Content, Extras};
use crate::core::{ApiError, Core, NewMessage, now};
use crate::engine::Inbound;
use crate::ops::types::{Address, Key, Typing};
use crate::ops::whatsapp::{ChatTyping, LabelAdd, MarkRead, React};
use crate::schedule::zone;
use crate::template::{self, Variables};

/// Messages older than this came from the time the gateway was off. Answering them now would surprise people.
const FRESH: i64 = 600;

fn words(all: &[&str]) -> Vec<String> {
    all.iter().map(|w| (*w).to_owned()).collect()
}

/// How one device behaves. Send only the fields that change.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct DeviceSettings {
    /// Whoever sends exactly one of these words gets no more blasts.
    pub opt_out_words: Vec<String>,
    /// Whoever sends exactly one of these words gets blasts again.
    pub opt_in_words: Vec<String>,
    /// Sent once to a person who opts out.
    pub opt_out_reply: Option<String>,
    /// Send read receipts for every message that arrives.
    pub mark_read: bool,
    /// Do not store messages of groups, and send no webhooks for them.
    pub ignore_groups: bool,
    pub ignore_channels: bool,
    pub ignore_statuses: bool,
    /// Decline every incoming call.
    pub reject_calls: bool,
    /// Sent to the caller after a declined call.
    pub reject_call_reply: Option<String>,
    /// New chats this device may start per minute. The server's setting counts when left out. 0 means no limit.
    pub new_chats_per_minute: Option<i64>,
    /// New chats this device may start per day. When left out it grows with the age of the link: 20 on the first day,
    /// no limit after a month. 0 means no limit.
    pub new_chats_per_day: Option<i64>,
    /// Every so many hours the number sends a message to itself, which deletes itself again. When WhatsApp does not
    /// answer it, the connection is opened anew. 0 means never.
    pub self_test_hours: u32,
    /// Show this number as online all the time. Its phone stays silent for new messages then.
    pub show_online: bool,
    /// Seconds a number may be away before `device.disconnected` tells your programs. A cut that ends sooner stays quiet.
    /// 0 tells every cut at once.
    pub tell_offline_after: u32,
    /// The name your phone shows for Wigwag under Linked devices. It counts the next time the number is linked.
    pub name_on_phone: Option<String>,
    /// Let another number take over this device with its chats and history. Without it, Wigwag unlinks the other number again,
    /// so the chats of two numbers never mix.
    pub allow_other_number: bool,
}

impl Default for DeviceSettings {
    fn default() -> Self {
        Self {
            opt_out_words: words(&["stop", "unsubscribe"]),
            opt_in_words: words(&["start"]),
            opt_out_reply: None,
            mark_read: false,
            ignore_groups: false,
            ignore_channels: false,
            ignore_statuses: false,
            reject_calls: false,
            reject_call_reply: None,
            new_chats_per_minute: None,
            new_chats_per_day: None,
            self_test_hours: 0,
            show_online: false,
            tell_offline_after: 0,
            name_on_phone: None,
            allow_other_number: false,
        }
    }
}

/// WhatsApp publishes no numbers. These are careful, and `new_chats_per_day` changes them.
pub fn daily_limit(chosen: Option<i64>, linked_at: Option<i64>, at: i64) -> Option<i64> {
    if let Some(chosen) = chosen {
        return (chosen > 0).then_some(chosen);
    }
    match (at - linked_at.unwrap_or(at)) / 86_400 {
        ..1 => Some(20),
        1..3 => Some(40),
        3..7 => Some(80),
        7..14 => Some(160),
        14..30 => Some(400),
        _ => None,
    }
}

pub(crate) fn settings(c: &Connection, device: &str) -> rusqlite::Result<DeviceSettings> {
    let text: Option<String> =
        c.prepare_cached("SELECT settings FROM devices WHERE id = ?1")?.query_row([device], |r| r.get(0)).optional()?;
    Ok(text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default())
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Match {
    /// One of the words stands in the message.
    #[default]
    Contains,
    /// The message is one of the words and nothing else.
    Exact,
    StartsWith,
    /// The words are regular expressions.
    Pattern,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Where {
    #[default]
    Direct,
    Groups,
    Everywhere,
}

/// Opening hours on the clock of a place.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Hours {
    /// Such as `Asia/Jakarta`.
    pub timezone: String,
    /// 0 is Sunday, 6 is Saturday. Every day when left out.
    #[serde(default)]
    pub days: Vec<i8>,
    /// Such as `09:00`.
    pub from: String,
    /// Such as `17:00`. Earlier than `from` means the next morning.
    pub until: String,
    /// Turns it around: every time but these hours. For an away message.
    #[serde(default)]
    pub outside: bool,
}

/// When a message arrives that fits, do this. Rules are tried in the order they were made.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Wish {
    pub name: String,
    pub paused: bool,
    /// Upper and lower case count as the same. Empty means every message.
    pub words: Vec<String>,
    #[serde(rename = "match")]
    pub how: Match,
    pub chats: Where,
    /// Only messages from these people.
    pub from: Vec<Address>,
    /// Only the first message a person ever sends, for a welcome.
    pub first_only: bool,
    pub hours: Option<Hours>,
    /// `{{name}}`, `{{phone}}` and `{{text}}` are filled in.
    pub reply: Option<Content>,
    /// Quote the message in the reply.
    pub quote: bool,
    pub react: Option<String>,
    pub mark_read: bool,
    pub forward_to: Option<Address>,
    /// Put this label on the chat.
    pub label: Option<String>,
    /// Show "typing" for this long before the reply. At most 30.
    pub typing_seconds: u64,
    /// The same person sets this rule off once in this time. 60 when left out, so two robots cannot chat for ever.
    pub cooldown_seconds: Option<i64>,
    /// Try the rules after this one too.
    pub go_on: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Rule {
    pub id: String,
    #[serde(flatten)]
    pub wish: Wish,
    pub hits: i64,
    pub last_at: Option<i64>,
    pub created_at: i64,
}

fn bad(text: impl Into<String>) -> ApiError {
    ApiError::new(400, "VALIDATION_ERROR", text)
}

fn clock(text: &str) -> Result<Time, ApiError> {
    text.parse().map_err(|_| bad(format!("hours: \"{text}\" is not a time. Write it like 09:00.")))
}

impl Hours {
    pub fn open(&self, zone: TimeZone, at: i64) -> Result<bool, ApiError> {
        let (from, until) = (clock(&self.from)?, clock(&self.until)?);
        let local = Timestamp::from_second(at).map_err(anyhow::Error::from)?.to_zoned_datetime(zone);
        let time = local.time();
        let overnight = until <= from;
        let early = overnight && time < until;
        let day = local.weekday().to_sunday_zero_offset();
        // Two in the morning still belongs to the evening before.
        let day = if early { (day + 6) % 7 } else { day };
        let within = if overnight { time >= from || early } else { time >= from && time < until };
        Ok(within && (self.days.is_empty() || self.days.contains(&day)))
    }
}

impl Wish {
    fn check(&self) -> Result<(), ApiError> {
        let acts = self.reply.is_some()
            || self.react.is_some()
            || self.mark_read
            || self.forward_to.is_some()
            || self.label.is_some();
        if !acts {
            return Err(bad("Say what to do: reply, react, mark_read, forward_to or label."));
        }
        if self.how == Match::Pattern {
            for word in &self.words {
                regex::Regex::new(word).map_err(|e| bad(format!("words: {e}")))?;
            }
        }
        if let Some(hours) = &self.hours {
            hours.open(zone(Some(&hours.timezone))?, now())?;
        }
        if self.typing_seconds > 30 {
            return Err(bad("typing_seconds: at most 30."));
        }
        self.reply.as_ref().map_or(Ok(()), Content::check)
    }

    fn fits(&self, m: &Inbound, at: i64) -> bool {
        let group = m.chat.ends_with("@g.us");
        let place = match self.chats {
            Where::Direct => !group,
            Where::Groups => group,
            Where::Everywhere => true,
        };
        if self.paused || !place || !(self.from.is_empty() || self.from.iter().any(|f| f.0 == m.sender)) {
            return false;
        }
        if let Some(hours) = &self.hours {
            let open = zone(Some(&hours.timezone)).and_then(|z| hours.open(z, at)).unwrap_or(hours.outside);
            if open == hours.outside {
                return false;
            }
        }
        let text = m.content.text().unwrap_or_default();
        let low = text.trim().to_lowercase();
        self.words.is_empty()
            || self.words.iter().any(|word| match self.how {
                Match::Contains => low.contains(&word.to_lowercase()),
                Match::Exact => low == word.trim().to_lowercase(),
                Match::StartsWith => low.starts_with(&word.to_lowercase()),
                Match::Pattern => {
                    let built = regex::RegexBuilder::new(word).case_insensitive(true).build();
                    built.is_ok_and(|p| p.is_match(text))
                }
            })
    }
}

fn rule(r: &Row) -> rusqlite::Result<Rule> {
    let wish = serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or(Wish { paused: true, ..Wish::default() });
    Ok(Rule { id: r.get(0)?, wish, hits: r.get(2)?, last_at: r.get(3)?, created_at: r.get(4)? })
}

/// Opting out and in by a word. Returns the event to tell, if something changed.
pub(crate) fn heard(
    c: &Connection,
    device: &str,
    m: &Inbound,
    s: &DeviceSettings,
) -> rusqlite::Result<Option<&'static str>> {
    if m.from_me || !(m.chat.ends_with("@s.whatsapp.net") || m.chat.ends_with("@lid")) {
        return Ok(None);
    }
    let text = m.content.text().unwrap_or_default().trim().to_lowercase();
    let is = |words: &[String]| !text.is_empty() && words.iter().any(|w| w.trim().to_lowercase() == text);
    if is(&s.opt_out_words) {
        return Ok(crate::blast::opt_out(c, device, &m.chat, "message", true)?.then_some("contact.opted_out"));
    }
    if is(&s.opt_in_words) {
        return Ok(crate::blast::opt_out(c, device, &m.chat, "message", false)?.then_some("contact.opted_in"));
    }
    Ok(None)
}

impl Core {
    pub fn device_settings(&self, device: &str) -> Result<DeviceSettings, ApiError> {
        self.line(device)?;
        Ok(self.store.read_now(|c| settings(c, device))?)
    }

    pub async fn set_device_settings(&self, device: &str, new: DeviceSettings) -> Result<DeviceSettings, ApiError> {
        let line = self.line(device)?;
        if new.name_on_phone.as_ref().is_some_and(|n| n.trim().is_empty() || n.chars().count() > 40) {
            return Err(ApiError::new(400, "VALIDATION_ERROR", "name_on_phone: 1 to 40 characters."));
        }
        for (name, most) in
            [("new_chats_per_minute", new.new_chats_per_minute), ("new_chats_per_day", new.new_chats_per_day)]
        {
            if most.is_some_and(|n| n < 0) {
                return Err(ApiError::new(400, "VALIDATION_ERROR", format!("{name}: 0 or more. 0 means no limit.")));
            }
        }
        let old = self.device_settings(device)?;
        let renamed = old.name_on_phone != new.name_on_phone;
        self.keep_settings(device, &new).await?;
        line.wake.notify_one();
        if old.show_online != new.show_online && self.is_online(device) {
            self.appear(device, new.show_online).await?;
        }
        // A code that waits for its scan carries the old name.
        if renamed && line.qr.lock().is_some() {
            self.reconnect(device).await?;
        }
        Ok(new)
    }

    pub(crate) async fn keep_settings(&self, device: &str, new: &DeviceSettings) -> anyhow::Result<()> {
        let (row, text) = (device.to_owned(), serde_json::to_string(new)?);
        self.store.write(move |c| c.execute("UPDATE devices SET settings = ?2 WHERE id = ?1", [row, text])).await?;
        Ok(())
    }

    pub fn rules(&self, device: &str) -> Result<Vec<Rule>, ApiError> {
        let sql =
            "SELECT id, config, hits, last_at, created_at FROM rules WHERE device_id = ?1 ORDER BY created_at, rowid";
        Ok(self.store.read_now(|c| c.prepare_cached(sql)?.query_map([device], rule)?.collect())?)
    }

    pub fn rule(&self, device: &str, id: &str) -> Result<Rule, ApiError> {
        let found = self.rules(device)?.into_iter().find(|r| r.id == id);
        found.ok_or_else(|| ApiError::new(404, "RULE_NOT_FOUND", format!("There is no rule \"{id}\".")))
    }

    pub async fn save_rule(&self, device: &str, id: Option<String>, mut wish: Wish) -> Result<Rule, ApiError> {
        self.line(device)?;
        if let Some(id) = &id {
            self.rule(device, id)?;
        }
        wish.check()?;
        if let Some(reply) = &mut wish.reply {
            self.keep_files(reply).await?;
        }
        let id = id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let text = serde_json::to_string(&wish).map_err(anyhow::Error::from)?;
        let (row, owner) = (id.clone(), device.to_owned());
        self.store
            .write(move |c| {
                c.execute(
                    "INSERT INTO rules (id, device_id, config, created_at) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT DO UPDATE SET config = ?3",
                    params![row, owner, text, now()],
                )
            })
            .await?;
        self.rule(device, &id)
    }

    pub async fn remove_rule(&self, device: &str, id: &str) -> Result<(), ApiError> {
        self.rule(device, id)?;
        let id = id.to_owned();
        self.store.write(move |c| c.execute("DELETE FROM rules WHERE id = ?1", [id])).await?;
        Ok(())
    }

    /// Runs after a message is on disk. A problem here never stops messages from arriving.
    pub(crate) async fn react_to(&self, device: &str, m: Inbound) {
        if let Err(e) = self.follow_rules(device, &m).await {
            tracing::warn!(device, message = m.id, error = e.message, "a rule could not finish");
        }
    }

    async fn follow_rules(&self, device: &str, m: &Inbound) -> Result<(), ApiError> {
        let person = m.chat.ends_with("@s.whatsapp.net") || m.chat.ends_with("@lid");
        if m.from_me || m.at < now() - FRESH || !(person || m.chat.ends_with("@g.us")) {
            return Ok(());
        }
        let settings = self.device_settings(device)?;
        if settings.mark_read {
            self.seen(device, m).await?;
        }
        for rule in self.rules(device)?.into_iter().filter(|r| r.wish.fits(m, now())) {
            if rule.wish.first_only {
                let sql = "SELECT count(*) FROM (SELECT 1 FROM messages WHERE device_id = ?1 AND chat = ?2 LIMIT 2)";
                let known: i64 = self.store.read_now(|c| c.query_row(sql, [device, &m.chat], |r| r.get(0)))?;
                if known > 1 {
                    continue;
                }
            }
            if !self.may_fire(&rule, &m.chat).await? {
                continue;
            }
            self.follow(device, m, &rule).await?;
            if !rule.wish.go_on {
                break;
            }
        }
        Ok(())
    }

    async fn may_fire(&self, rule: &Rule, chat: &str) -> Result<bool, ApiError> {
        let (id, chat, pause) = (rule.id.clone(), chat.to_owned(), rule.wish.cooldown_seconds.unwrap_or(60).max(0));
        let fired = self.store.write(move |c| {
            let at = now();
            let fired = c.execute(
                "INSERT INTO rule_uses (rule_id, chat, at) VALUES (?1, ?2, ?3)
                 ON CONFLICT DO UPDATE SET at = ?3 WHERE at <= ?3 - ?4",
                params![id, chat, at, pause],
            )?;
            if fired > 0 {
                c.execute("UPDATE rules SET hits = hits + 1, last_at = ?2 WHERE id = ?1", params![id, at])?;
            }
            Ok(fired > 0)
        });
        Ok(fired.await?)
    }

    async fn seen(&self, device: &str, m: &Inbound) -> Result<(), ApiError> {
        let sender = m.chat.ends_with("@g.us").then(|| m.sender.clone());
        self.act(device, MarkRead { chat: m.chat.clone(), sender, ids: vec![m.id.clone()], played: false }).await?;
        Ok(())
    }

    async fn follow(&self, device: &str, m: &Inbound, rule: &Rule) -> Result<(), ApiError> {
        let wish = &rule.wish;
        if wish.mark_read {
            self.seen(device, m).await?;
        }
        if let Some(emoji) = &wish.react {
            let key = Key { chat: m.chat.clone(), id: m.id.clone(), sender: Some(m.sender.clone()), from_me: false };
            self.act(device, React { key, emoji: emoji.clone() }).await?;
        }
        if let Some(label) = &wish.label {
            self.act(device, LabelAdd { label: label.clone(), chat: Address(m.chat.clone()) }).await?;
        }
        let new = |to: &str, content, what: &str| NewMessage {
            device: device.into(),
            chat: to.into(),
            content,
            extras: Extras::default(),
            reply_to: None,
            idempotency_key: Some(format!("{what}:{}:{}", rule.id, m.id)),
            send_at: None,
            metadata: Some(serde_json::json!({ "rule": rule.id })),
        };
        if let Some(to) = &wish.forward_to {
            let mut content = m.content.clone();
            if content.file().is_some() {
                let media = self.message_file(device, &m.id).await?;
                if let Some(file) = content.files().into_iter().next() {
                    *file = media;
                }
            }
            let mut forward = new(&to.0, content, "forward");
            forward.extras.forwarded = true;
            self.send(forward).await?;
        }
        if let Some(reply) = &wish.reply {
            let phone = m.sender.split('@').next().unwrap_or_default().to_owned();
            let with = Variables::from([
                ("name".into(), if m.name.is_empty() { phone.clone() } else { m.name.clone() }),
                ("phone".into(), phone),
                ("text".into(), m.content.text().unwrap_or_default().to_owned()),
            ]);
            if wish.typing_seconds > 0 {
                let typing = |state| ChatTyping { chat: Address(m.chat.clone()), state };
                self.act(device, typing(Typing::Typing)).await?;
                tokio::time::sleep(Duration::from_secs(wish.typing_seconds)).await;
            }
            let mut answer = new(&m.chat, template::fill(reply, &with)?, "rule");
            answer.reply_to = wish.quote.then(|| m.id.clone());
            self.send(answer).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_hours_may_pass_midnight() {
        let hours = |from: &str, until: &str, days: &[i8]| Hours {
            timezone: "UTC".into(),
            days: days.into(),
            from: from.into(),
            until: until.into(),
            outside: false,
        };
        // 1 January 2026 was a Thursday.
        let at = |text: &str| crate::schedule::moment(text, None).unwrap();
        let open = |h: &Hours, text: &str| h.open(TimeZone::UTC, at(text)).unwrap();
        let day = hours("09:00", "17:00", &[4]);
        assert!(open(&day, "2026-01-01T09:00") && !open(&day, "2026-01-01T17:00") && !open(&day, "2026-01-02T10:00"));
        let night = hours("22:00", "02:00", &[4]);
        assert!(open(&night, "2026-01-01T23:00") && open(&night, "2026-01-02T01:00"));
        assert!(!open(&night, "2026-01-01T01:00") && !open(&night, "2026-01-02T23:00"));
    }

    #[test]
    fn the_daily_limit_grows_with_age_until_it_ends() {
        let day = 86_400;
        assert_eq!(daily_limit(None, Some(0), 100), Some(20));
        assert_eq!(daily_limit(None, Some(0), 5 * day), Some(80));
        assert_eq!(daily_limit(None, Some(0), 40 * day), None);
        assert_eq!((daily_limit(Some(0), Some(0), 1), daily_limit(Some(9), None, 1)), (None, Some(9)));
    }
}
