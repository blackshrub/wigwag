//! How long things stay, and everything about one person: handed over or erased on request.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Weak;
use std::time::{Duration, SystemTime};

use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use schemars::JsonSchema;
use serde::Serialize;

use crate::calls::Call;
use crate::core::{ApiError, Core, Message, now};
use crate::outbox::{MESSAGE, message};
use crate::people::Contact;

const DAY: i64 = 86_400;
/// How long a text stays when the owner wants none kept. An answer that got lost is sent again within this time.
const SHORT: i64 = 600;
/// Rows removed in one transaction, so that a message never waits long for the cleaning.
const AT_ONCE: usize = 500;

/// Seconds. Nothing means forever.
#[derive(Debug, Clone, Copy, Default)]
pub struct Keep {
    /// Events and finished deliveries, for a receiver that wants them again.
    pub events: Option<i64>,
    pub messages: Option<i64>,
    pub files: Option<i64>,
    /// Texts and files go ten minutes after a message was sent or received. Its id, chat and state stay.
    pub no_content: bool,
}

impl Keep {
    /// From days as the owner writes them, where 0 means forever.
    pub fn days(events: i64, messages: i64, files: Option<i64>, no_content: bool) -> Self {
        let time = |days: i64| (days > 0).then_some(days.saturating_mul(DAY));
        let mut keep =
            Self { events: time(events), messages: time(messages), files: time(files.unwrap_or(messages)), no_content };
        if no_content {
            keep.events = Some(SHORT);
            keep.files = Some(SHORT);
        }
        keep
    }
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Swept {
    pub events: usize,
    pub messages: usize,
    pub contents: usize,
    pub files: usize,
}

/// Everything stored about one person.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Dossier {
    pub contact: Option<Contact>,
    /// Newest first: the chat with this person, and what they wrote in groups.
    pub messages: Vec<Message>,
    /// Give it as `before` for the messages that come next. Missing at the end.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<i64>,
    pub reactions: Vec<Mark>,
    pub votes: Vec<Mark>,
    pub calls: Vec<Call>,
    /// They asked for no more bulk messages.
    pub opted_out: bool,
}

/// A reaction or a vote.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Mark {
    pub message: String,
    /// The emoji, or the chosen options.
    pub value: String,
    pub at: i64,
}

#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct Erased {
    pub messages: usize,
    pub reactions: usize,
    pub votes: usize,
    pub calls: usize,
    /// Events, and deliveries to webhooks, that named this person.
    pub events: usize,
    pub files: usize,
}

/// The ids of stored files in a text: 64 hexadecimal digits in quotes.
fn files_in(text: &str, into: &mut HashSet<String>) {
    let ids = text.split('"').filter(|p| p.len() == 64 && p.bytes().all(|b| b.is_ascii_hexdigit()));
    into.extend(ids.map(str::to_owned));
}

/// Files that something still to be sent needs.
fn needed(c: &Connection) -> rusqlite::Result<HashSet<String>> {
    let mut found = HashSet::new();
    let mut sql = c.prepare_cached(
        "SELECT content FROM templates UNION ALL SELECT plan FROM schedules UNION ALL SELECT config FROM rules
         UNION ALL SELECT content FROM blasts UNION ALL SELECT settings FROM devices
         UNION ALL SELECT content FROM messages WHERE from_me = 1 AND state IN (0, 1) AND content IS NOT NULL
         UNION ALL SELECT body FROM deliveries WHERE next_at IS NOT NULL AND webhook_id = 'chatwoot'",
    )?;
    let mut rows = sql.query([])?;
    while let Some(row) = rows.next()? {
        files_in(row.get_ref(0)?.as_str()?, &mut found);
    }
    Ok(found)
}

fn unused_since(folder: &Path, before: SystemTime, needed: &HashSet<String>) -> std::io::Result<usize> {
    let mut gone = 0;
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let about = entry.metadata()?;
        if about.is_dir() {
            gone += unused_since(&entry.path(), before, needed)?;
        } else if about.modified()? < before && !entry.file_name().to_str().is_some_and(|n| needed.contains(n)) {
            std::fs::remove_file(entry.path())?;
            gone += 1;
        }
    }
    Ok(gone)
}

/// The indexes that finding old messages needs. Without a limit they would only cost time at every message.
fn prepare(c: &Connection, keep: Keep) -> rusqlite::Result<()> {
    c.execute_batch(if keep.messages.is_some() {
        "CREATE INDEX IF NOT EXISTS messages_age ON messages (created_at);"
    } else {
        "DROP INDEX IF EXISTS messages_age;"
    })?;
    if !keep.no_content {
        return c.execute_batch("DROP INDEX IF EXISTS messages_full;");
    }
    c.execute_batch(
        "CREATE INDEX IF NOT EXISTS messages_full ON messages (updated_at)
            WHERE body IS NOT NULL OR content IS NOT NULL OR raw IS NOT NULL OR extras IS NOT NULL;",
    )?;
    overwrite(c)
}

/// Removed text is overwritten in the file from now on, also in the search index.
fn overwrite(c: &Connection) -> rusqlite::Result<()> {
    c.pragma_update(None, "secure_delete", true)?;
    c.execute("INSERT INTO words (words, rank) VALUES ('secure-delete', 1)", []).map(drop)
}

/// Removes the oldest rows of a log until one is young enough.
async fn shorten(
    core: &Core,
    table: &'static str,
    at: &'static str,
    done: &'static str,
    cut: i64,
) -> anyhow::Result<usize> {
    let (mut after, mut gone) = (0i64, 0);
    loop {
        let (last, removed) = core
            .store
            .write(move |c| {
                let last: Option<i64> = c
                    .prepare_cached(&format!(
                        "SELECT max(seq) FROM (SELECT seq, {at} AS at FROM {table} WHERE seq > ?1 ORDER BY seq LIMIT ?3) WHERE at < ?2"
                    ))?
                    .query_row(params![after, cut, AT_ONCE as i64], |r| r.get(0))?;
                let Some(last) = last else { return Ok((None, 0)) };
                let sql = format!("DELETE FROM {table} WHERE seq > ?1 AND seq <= ?2 AND {at} < ?3 AND {done}");
                Ok((Some(last), c.prepare_cached(&sql)?.execute(params![after, last, cut])?))
            })
            .await?;
        gone += removed;
        let Some(last) = last else { return Ok(gone) };
        after = last;
    }
}

/// Repeats a change that touches at most `AT_ONCE` rows until nothing is left to change.
async fn repeat(core: &Core, sql: &'static str, cut: i64) -> anyhow::Result<usize> {
    let mut all = 0;
    loop {
        let changed = core.store.write(move |c| c.prepare_cached(sql)?.execute(params![cut, AT_ONCE as i64])).await?;
        all += changed;
        if changed < AT_ONCE {
            return Ok(all);
        }
    }
}

impl Core {
    /// Removes what is older than the owner wants.
    pub async fn sweep(&self, at: i64) -> anyhow::Result<Swept> {
        let keep = self.settings.keep;
        let mut swept = Swept::default();
        self.store.write(crate::limits::forget).await?;
        if let Some(time) = keep.events {
            swept.events = shorten(self, "events", "at", "1", at - time).await?;
            swept.events += shorten(self, "deliveries", "created_at", "next_at IS NULL", at - time).await?;
        }
        if let Some(time) = keep.messages {
            let sql = "DELETE FROM messages WHERE seq IN (SELECT seq FROM messages WHERE created_at < ?1
                AND NOT (from_me = 1 AND state IN (0, 1)) ORDER BY created_at LIMIT ?2)";
            swept.messages = repeat(self, sql, at - time).await?;
            if swept.messages > 0 {
                let sql = "DELETE FROM chatwoot_messages AS there WHERE id NOT LIKE '%:%' AND NOT EXISTS
                    (SELECT 1 FROM messages WHERE device_id = there.device_id AND id = there.id)";
                self.store.write(move |c| c.execute(sql, [])).await?;
            }
        }
        if keep.no_content {
            let sql = "UPDATE messages SET body = NULL, content = NULL, raw = NULL, extras = NULL WHERE seq IN (
                SELECT seq FROM messages WHERE (body IS NOT NULL OR content IS NOT NULL OR raw IS NOT NULL OR extras IS NOT NULL)
                AND updated_at < ?1 AND NOT (from_me = 1 AND state IN (0, 1)) LIMIT ?2)";
            swept.contents = repeat(self, sql, at - SHORT).await?;
        }
        if let Some(time) = if keep.no_content { Some(SHORT) } else { keep.messages } {
            self.store
                .write(move |c| {
                    c.execute("DELETE FROM reactions WHERE at < ?1", [at - time])?;
                    c.execute("DELETE FROM votes WHERE at < ?1", [at - time])
                })
                .await?;
        }
        if let Some(time) = keep.files {
            let needed = self.store.read(needed).await?;
            let folder = self.store.folder.join("media");
            let before = SystemTime::now() - Duration::from_secs(time.unsigned_abs());
            swept.files = tokio::task::spawn_blocking(move || unused_since(&folder, before, &needed)).await??;
        }
        if keep.no_content && swept != Swept::default() {
            self.store.settle().await?;
        }
        Ok(swept)
    }

    /// The person under every id this device knows them by.
    fn ids_of(&self, device: &str, contact: &str) -> Result<Vec<String>, ApiError> {
        let sql = "SELECT id, lid FROM people WHERE device_id = ?1 AND (id = ?2 OR lid = ?2)";
        let known: Option<(String, Option<String>)> = self.store.read_now(|c| {
            c.prepare_cached(sql)?.query_row([device, contact], |r| Ok((r.get(0)?, r.get(1)?))).optional()
        })?;
        let mut ids = vec![contact.to_owned()];
        ids.extend(known.into_iter().flat_map(|(id, lid)| std::iter::once(id).chain(lid)));
        ids.sort();
        ids.dedup();
        ids.resize(3, contact.to_owned());
        Ok(ids)
    }

    pub async fn dossier(
        &self,
        device: &str,
        contact: &str,
        before: Option<i64>,
        limit: i64,
    ) -> Result<Dossier, ApiError> {
        let ids = self.ids_of(device, contact)?;
        let mut about = None;
        for id in &ids {
            about = about.or(self.contact(device, id)?);
        }
        let limit = limit.clamp(1, 1000);
        let mut calls = Vec::new();
        for id in ids.iter().collect::<HashSet<_>>() {
            calls.extend(self.calls(device, Some(id.clone()), None, 1000, 0).await?.0);
        }
        let device = device.to_owned();
        let read = move |c: &Connection| {
            let who = [&device, &ids[0], &ids[1], &ids[2]];
            let sql = format!(
                "SELECT {MESSAGE} FROM messages WHERE device_id = ?1 AND (chat IN (?2, ?3, ?4) OR sender IN (?2, ?3, ?4))
                    AND seq < {} ORDER BY seq DESC LIMIT {limit}",
                before.unwrap_or(i64::MAX)
            );
            let messages: Vec<Message> = c.prepare(&sql)?.query_map(who, message)?.collect::<rusqlite::Result<_>>()?;
            let marks = |sql: &str| -> rusqlite::Result<Vec<Mark>> {
                c.prepare(sql)?
                    .query_map(who, |r| Ok(Mark { message: r.get(0)?, value: r.get(1)?, at: r.get(2)? }))?
                    .collect()
            };
            Ok(Dossier {
                contact: about,
                next: messages.last().filter(|_| messages.len() as i64 == limit).map(|m| m.seq),
                messages,
                reactions: marks(
                    "SELECT message, emoji, at FROM reactions WHERE device_id = ?1 AND sender IN (?2, ?3, ?4)",
                )?,
                votes: marks("SELECT message, options, at FROM votes WHERE device_id = ?1 AND voter IN (?2, ?3, ?4)")?,
                calls,
                opted_out: c
                    .prepare("SELECT 1 FROM opt_outs WHERE device_id = ?1 AND chat IN (?2, ?3, ?4)")?
                    .exists(who)?,
            })
        };
        Ok(self.store.read(read).await?)
    }

    /// Forgets a person. Only the wish to get no more bulk messages stays, because it protects them.
    pub async fn erase(&self, device: &str, contact: &str) -> Result<Erased, ApiError> {
        let ids = self.ids_of(device, contact)?;
        let who: Vec<String> = std::iter::once(device.to_owned()).chain(ids).collect();
        let named = who.clone();
        // The character in front keeps a longer number that ends the same out of it.
        // Reading comes first and apart, because looking through every event would keep new messages waiting.
        let find = move |c: &Connection| {
            let rows = |sql: &str| -> rusqlite::Result<Vec<i64>> {
                c.prepare(sql)?.query_map(params_from_iter(&named), |r| r.get(0))?.collect()
            };
            Ok((
                rows(
                    "SELECT seq FROM messages WHERE device_id = ?1 AND (chat IN (?2, ?3, ?4) OR sender IN (?2, ?3, ?4))",
                )?,
                rows(
                    "SELECT seq FROM events WHERE device_id = ?1 AND (data GLOB '*[^0-9]' || ?2 || '*' OR data GLOB '*[^0-9]' || ?3 || '*' OR data GLOB '*[^0-9]' || ?4 || '*')",
                )?,
                rows(
                    "SELECT seq FROM deliveries WHERE device_id = ?1 AND (body GLOB '*[^0-9]' || ?2 || '*' OR body GLOB '*[^0-9]' || ?3 || '*' OR body GLOB '*[^0-9]' || ?4 || '*')",
                )?,
            ))
        };
        let (messages, events, deliveries) = self.store.read(find).await?;
        let mut erased =
            Erased { messages: messages.len(), events: events.len() + deliveries.len(), ..Erased::default() };
        let mut files = HashSet::new();
        for (table, rows) in [("messages", messages), ("events", events), ("deliveries", deliveries)] {
            for some in rows.chunks(AT_ONCE) {
                let some = some.to_vec();
                let found = self.store.write(move |c| {
                    overwrite(c)?;
                    let mut found = HashSet::new();
                    for seq in some {
                        if table == "messages" {
                            let sql = "SELECT content FROM messages WHERE seq = ?1";
                            let content: Option<Option<String>> =
                                c.prepare_cached(sql)?.query_row([seq], |r| r.get(0)).optional()?;
                            files_in(content.flatten().as_deref().unwrap_or_default(), &mut found);
                            let sql = "DELETE FROM chatwoot_messages WHERE (device_id, id) IN
                                (SELECT device_id, id FROM messages WHERE seq = ?1)";
                            c.prepare_cached(sql)?.execute([seq])?;
                        }
                        c.prepare_cached(&format!("DELETE FROM {table} WHERE seq = ?1"))?.execute([seq])?;
                    }
                    Ok(found)
                });
                files.extend(found.await?);
            }
        }
        (erased.reactions, erased.votes, erased.calls) = self
            .store
            .write(move |c| {
                let gone = |sql: &str| c.execute(sql, params_from_iter(&who));
                let reactions = gone("DELETE FROM reactions WHERE device_id = ?1 AND sender IN (?2, ?3, ?4)")?;
                let votes = gone("DELETE FROM votes WHERE device_id = ?1 AND voter IN (?2, ?3, ?4)")?;
                let calls = gone("DELETE FROM calls WHERE device_id = ?1 AND (caller IN (?2, ?3, ?4) OR creator IN (?2, ?3, ?4))")?;
                gone("DELETE FROM chats WHERE device_id = ?1 AND chat IN (?2, ?3, ?4)")?;
                gone("DELETE FROM people WHERE device_id = ?1 AND (id IN (?2, ?3, ?4) OR lid IN (?2, ?3, ?4))")?;
                gone("DELETE FROM schedules WHERE device_id = ?1 AND json_extract(plan, '$.to') IN (?2, ?3, ?4)")?;
                gone("DELETE FROM rule_uses WHERE rule_id IN (SELECT id FROM rules WHERE device_id = ?1) AND chat IN (?2, ?3, ?4)")?;
                gone("DELETE FROM blast_people WHERE blast_id IN (SELECT id FROM blasts WHERE device_id = ?1) AND chat IN (?2, ?3, ?4)")?;
                for table in ["chatwoot_messages", "chatwoot_jobs"] {
                    gone(&format!("DELETE FROM {table} WHERE device_id = ?1 AND conversation IN
                        (SELECT conversation FROM chatwoot_chats WHERE device_id = ?1 AND chat IN (?2, ?3, ?4))"))?;
                }
                gone("DELETE FROM chatwoot_chats WHERE device_id = ?1 AND chat IN (?2, ?3, ?4)")?;
                Ok((reactions, votes, calls))
            })
            .await?;
        erased.files = self.drop_files(files).await?;
        self.store.settle().await?;
        Ok(erased)
    }

    /// Removes files that no other message and nothing planned uses.
    async fn drop_files(&self, mut files: HashSet<String>) -> Result<usize, ApiError> {
        if files.is_empty() {
            return Ok(0);
        }
        let unused = self.store.read(move |c| {
            let mut used = needed(c)?;
            let mut sql = c.prepare("SELECT content FROM messages WHERE instr(content, '\"file\"')")?;
            let mut rows = sql.query([])?;
            while let Some(row) = rows.next()? {
                files_in(row.get_ref(0)?.as_str()?, &mut used);
            }
            files.retain(|f| !used.contains(f));
            Ok(files)
        });
        let mut gone = 0;
        for id in unused.await? {
            if let Some(path) = self.media.path(&id) {
                gone += usize::from(tokio::fs::remove_file(path).await.is_ok());
            }
        }
        Ok(gone)
    }
}

pub async fn run(core: Weak<Core>) {
    let Some(first) = core.upgrade() else { return };
    let keep = first.settings.keep;
    if let Err(e) = first.store.write(move |c| prepare(c, keep)).await {
        tracing::warn!(error = %e, "could not prepare the cleaning");
    }
    drop(first);
    if keep.events.or(keep.messages).or(keep.files).is_none() {
        return;
    }
    let mut beat = tokio::time::interval(Duration::from_secs(if keep.no_content { 60 } else { 3600 }));
    loop {
        beat.tick().await;
        let Some(core) = core.upgrade() else { return };
        match core.sweep(now()).await {
            Ok(swept) if swept != Swept::default() => tracing::debug!(?swept, "removed what is too old"),
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "could not remove what is too old"),
        }
    }
}
