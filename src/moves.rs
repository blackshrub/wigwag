//! Moving here from another gateway: finds it, reads what it keeps, and takes over its numbers without a new QR code.
//!
//! The old folder is only read, from a copy. One session never runs in two programs: WhatsApp would end it for both.

mod docker;
mod gowa;
mod signal;
mod wuzapi;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rusqlite::types::FromSql;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;

use crate::access::{Access, Key};
use crate::core::{ApiError, Core, now};
use crate::engine::moved::{self, Adopted, Keys};
use crate::engine::{Known, Past};
use crate::ops::Scope;
use crate::webhook::{self, Wish};

pub use docker::containers;
pub use gowa::settings;
#[cfg(test)]
pub(crate) use wuzapi::tests::folder as wuzapi_folder;

/// Another gateway, and everything it keeps that can come along.
pub struct Old {
    pub name: &'static str,
    pub folder: PathBuf,
    /// The container it runs in, and whether it runs now.
    pub container: Option<(String, bool)>,
    pub numbers: Vec<Number>,
    /// Our settings that keep the user's app working without a change.
    pub settings: Vec<(&'static str, String)>,
    /// What it had that has no place here yet, in words a person can act on.
    pub left: Vec<String>,
    /// What of it is newer than we tested. The move could lose something without anybody seeing it.
    pub newer: Vec<String>,
}

/// One WhatsApp number of the old gateway.
#[derive(Default)]
pub struct Number {
    /// The name requests use for it, kept as it was.
    pub id: String,
    pub keys: Keys,
    pub business: bool,
    pub linked_at: Option<i64>,
    pub webhook: Option<Wish>,
    pub proxy: Option<String>,
    pub past: Past,
    /// The secret its app sends. It opens this number and no other.
    pub token: Option<String>,
}

/// What became of one number.
#[derive(Debug, Serialize)]
pub struct Moved {
    pub id: String,
    pub phone: String,
    pub conversations: usize,
    /// Conversations and group writers whose keys could not be read. Their next message sets up new ones.
    pub unreadable: usize,
    pub chats: usize,
    pub messages: usize,
}

impl Number {
    pub fn phone(&self) -> &str {
        self.keys.jid.split([':', '@']).next().unwrap_or_default()
    }

    /// How many conversations and group writers have keys that cannot be read.
    pub fn unreadable(&self) -> (usize, usize) {
        moved::unreadable(&self.keys)
    }

    pub fn conversations(&self) -> usize {
        self.keys.sessions.len() + self.keys.strangers
    }
}

impl Old {
    /// Reasons to stop before anything moves.
    pub fn doubts(&self) -> Vec<String> {
        let lost = |n: &&Number| n.conversations() > 0 && n.unreadable().0 == n.conversations();
        let lost = self.numbers.iter().filter(lost);
        let lost = lost.map(|n| format!("None of the conversations of {} has keys that can be read.", n.phone()));
        self.newer.iter().cloned().chain(lost).collect()
    }
}

/// A database of the old gateway, opened from a copy so that nothing in its folder changes.
struct Copy {
    conn: Connection,
    _folder: Temporary,
}

struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl std::ops::Deref for Copy {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.conn
    }
}

impl Copy {
    /// `scratch` is a folder only this user can read, because the copy holds the keys of the numbers.
    fn open(path: &Path, scratch: &Path) -> Result<Self> {
        let folder = scratch.join(format!("move-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&folder)?;
        let folder = Temporary(folder);
        let name = path.file_name().context("no file name")?;
        let to = folder.0.join(name);
        std::fs::copy(path, &to).with_context(|| format!("read {}", path.display()))?;
        // The newest changes may still be in the log beside the file.
        let mut log = path.as_os_str().to_owned();
        log.push("-wal");
        if Path::new(&log).exists() {
            let mut beside = to.as_os_str().to_owned();
            beside.push("-wal");
            std::fs::copy(&log, beside)?;
        }
        let conn = Connection::open(&to)?;
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))
            .with_context(|| format!("{} is no SQLite database", path.display()))?;
        Ok(Self { conn, _folder: folder })
    }

    fn has(&self, table: &str) -> Result<bool> {
        let sql = "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1";
        Ok(self.conn.query_row(sql, [table], |_| Ok(())).optional()?.is_some())
    }

    fn has_column(&self, table: &str, column: &str) -> Result<bool> {
        let sql = "SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2";
        Ok(self.conn.query_row(sql, [table, column], |_| Ok(())).optional()?.is_some())
    }

    /// Reads rows of a table that may be missing or older than the columns we ask for.
    fn all<T>(&self, table: &str, rest: &str, by: &str, row: impl Fn(&Row) -> rusqlite::Result<T>) -> Result<Vec<T>> {
        if !self.has(table)? {
            return Ok(Vec::new());
        }
        let mut query = self.conn.prepare(&format!("SELECT * FROM {table} {rest}"))?;
        let rows = query.query_map(params![by], |r| row(r))?.collect::<rusqlite::Result<_>>();
        rows.with_context(|| format!("read {table}"))
    }
}

/// A column that older versions of the other gateway do not have yet.
fn maybe<T: FromSql>(row: &Row, column: &str) -> Option<T> {
    row.get::<_, Option<T>>(column).ok().flatten()
}

/// Reads the folder of another gateway. `scratch` is where the copies live for a moment.
pub fn read(folder: &Path, scratch: &Path) -> Result<Old> {
    if let Some(old) = gowa::read(folder, scratch)? {
        return Ok(old);
    }
    if let Some(old) = wuzapi::read(folder, scratch)? {
        return Ok(old);
    }
    let named = folder.display();
    bail!("There is no gateway in {named} that Wigwag can read. Name the folder that holds whatsapp.db or main.db.")
}

/// The databases of the gateway in this folder.
fn files(folder: &Path) -> Vec<PathBuf> {
    let gowa = gowa::files(folder);
    if gowa.is_empty() { wuzapi::files(folder) } else { gowa }
}

/// Whether another program has this file open now. Nothing when the system does not tell.
pub fn in_use(folder: &Path) -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        // By file number, because a container sees the same file under another path.
        let same = |m: &std::fs::Metadata| (m.dev(), m.ino());
        let ours: Vec<_> = files(folder).iter().filter_map(|f| std::fs::metadata(f).ok()).map(|m| same(&m)).collect();
        let mut blind = false;
        for process in std::fs::read_dir("/proc").ok()?.flatten() {
            if !process.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            match std::fs::read_dir(process.path().join("fd")) {
                Ok(open) => {
                    let found = open
                        .flatten()
                        .filter_map(|f| std::fs::metadata(f.path()).ok())
                        .any(|m| ours.contains(&same(&m)));
                    if found {
                        return Some(true);
                    }
                }
                Err(e) => blind |= e.kind() == std::io::ErrorKind::PermissionDenied,
            }
        }
        (!blind).then_some(false)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Fails while another program has the file open.
        let alone = |f: &PathBuf| std::fs::OpenOptions::new().read(true).share_mode(0).open(f).is_ok();
        Some(!files(folder).iter().all(alone))
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = folder;
        None
    }
}

impl Core {
    /// Takes over one number: its keys, its history and where its events go. The connection opens afterwards.
    pub async fn take(&self, number: Number) -> Result<Moved, ApiError> {
        let taken = |message: String| ApiError::new(409, "DEVICE_ALREADY_EXISTS", message);
        if self.line(&number.id).is_ok() {
            return Err(taken(format!("The device \"{}\" is here already.", number.id)));
        }
        let phone = number.phone().to_owned();
        let jid = format!("{phone}@s.whatsapp.net");
        if let Some(there) = self.devices().await?.into_iter().find(|d| d.jid.as_ref() == Some(&jid)) {
            return Err(taken(format!("The number {phone} is linked here already, as \"{}\".", there.id)));
        }
        if let Some(webhook) = &number.webhook {
            webhook::check(webhook)?;
        }
        let Adopted { session, conversations, unreadable } = self.engine().adopt(&number.keys).await?;
        let row =
            (number.id.clone(), jid, Some(number.keys.name.clone()).filter(|n| !n.is_empty()), number.proxy.clone());
        let (business, linked_at) = (number.business, number.linked_at);
        self.store
            .write(move |c| {
                c.execute(
                    "INSERT INTO devices (id, session, jid, name, proxy, business, linked_at, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![row.0, session, row.1, row.2, row.3, business, linked_at, now()],
                )
            })
            .await?;
        self.add_line(&number.id, session);
        if let Some(webhook) = number.webhook {
            self.save_webhook(webhook::own(&number.id), Some(number.id.clone()), webhook).await?;
        }
        if let Some(token) = &number.token {
            let key = Key {
                id: uuid::Uuid::new_v4().to_string(),
                name: number.id.clone(),
                permissions: vec![
                    Scope::Read,
                    Scope::Send,
                    Scope::Manage,
                    Scope::Privacy,
                    Scope::Delete,
                    Scope::Session,
                ],
                devices: vec![number.id.clone()],
                created_at: now(),
                expires_at: None,
                limits: None,
            };
            Access::default().keep(&self.store, key, token).await?;
        }
        let (chats, messages) = (number.past.chats.len(), number.past.messages.len());
        self.remember(&number.id, number.past).await?;
        Ok(Moved { id: number.id, phone, conversations, unreadable, chats, messages })
    }
}

/// Adds what the phone knows about a person to the list, once per person.
fn know(people: &mut Vec<Known>, person: Known) {
    if !people.iter().any(|p| p.id == person.id) {
        people.push(person);
    }
}
