//! Moving here from another gateway: finds it, reads what it keeps, and takes over its numbers without a new QR code.
//!
//! The old folder is only read, from a copy. One session never runs in two programs: WhatsApp would end it for both.

mod docker;
mod evolution;
mod gowa;
pub(crate) mod postgres;
mod signal;
mod wuzapi;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rusqlite::types::{FromSql, Value};
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};
use serde::Serialize;

use crate::access::{Access, Key};
use crate::core::{ApiError, Core, now};
use crate::engine::moved::{self, Adopted, Keys};
use crate::engine::{Known, Past};
use crate::ops::Scope;
use crate::schedule::Plan;
use crate::webhook::{self, Wish};

pub use docker::containers;
pub use postgres::Address;
#[cfg(test)]
pub(crate) use wuzapi::tests::folder as wuzapi_folder;

/// Where another gateway keeps its data: a folder, databases on a server, or both.
#[derive(Debug, Default)]
pub struct Place {
    pub folder: Option<PathBuf>,
    /// Databases by their address. They replace the ones its settings name, in the same order.
    pub servers: Vec<Address>,
    /// Its settings. Left empty, they come from the file `.env` in its folder.
    pub env: HashMap<String, String>,
    /// The container it runs in, and whether it runs now.
    pub container: Option<(String, bool)>,
}

/// Another gateway, and everything it keeps that can come along.
#[derive(Default)]
pub struct Old {
    pub name: &'static str,
    pub place: Place,
    /// Connections of others to its databases, which mean that it still runs.
    pub busy: Vec<String>,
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
    pub chatwoot: Option<crate::chatwoot::Wish>,
    pub proxy: Option<String>,
    pub past: Past,
    /// The secret its app sends. It opens this number and no other.
    pub token: Option<String>,
    /// Messages for later.
    pub plans: Vec<Plan>,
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
    /// Messages for later that go on here.
    pub plans: usize,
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

impl From<&Path> for Place {
    fn from(folder: &Path) -> Self {
        Self { folder: Some(folder.into()), ..Self::default() }
    }
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let folder = self.folder.iter().map(|folder| folder.display().to_string());
        let all: Vec<_> = folder.chain(self.servers.iter().map(Address::to_string)).collect();
        f.write_str(&all.join(" and "))
    }
}

impl Place {
    /// The places a person named: one folder, addresses of databases, or both.
    pub fn named(names: &[&str]) -> Result<Self> {
        let mut place = Self::default();
        for name in names {
            if Address::is(name) {
                place.servers.push(Address::parse(name)?);
            } else if place.folder.replace(name.into()).is_some() {
                bail!("Name one folder, and next to it only addresses of databases.");
            }
        }
        Ok(place)
    }

    /// A folder nobody named. Settings that could be of any program do not make it a gateway.
    pub fn near(folder: &Path) -> Option<Self> {
        let env = settings(folder);
        let ours = !files(folder).is_empty() || (is_gateway(&env) && !servers(&env).ok()?.is_empty());
        ours.then(|| Self { env, ..Self::from(folder) })
    }
}

/// Whether these settings belong to a gateway we know, because `DB_URI` and `DB_HOST` alone could be of anybody.
fn is_gateway(env: &HashMap<String, String>) -> bool {
    let marks = ["WHATSAPP_", "WUZAPI_", "CHAT_STORAGE_", "DB_KEYS_URI", "POSTGRES_AUTH_DB", "POSTGRES_USERS_DB"];
    env.keys().any(|name| marks.iter().any(|mark| name.starts_with(mark)))
}

/// The settings file of a gateway, which lies in the folder, in `src`, or above the folder with its databases.
fn settings(folder: &Path) -> HashMap<String, String> {
    let above = folder.file_name().is_some_and(|name| name == "storages" || name == "dbdata")
        || ["whatsapp.db", "main.db"].iter().any(|file| folder.join(file).is_file());
    let places = [Some(folder.join(".env")), Some(folder.join("src/.env")), above.then(|| folder.join("../.env"))];
    let text = places.into_iter().flatten().find_map(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    pairs(text.lines())
}

/// `NAME=value` lines, the way a settings file and a container write them.
fn pairs<'a>(lines: impl Iterator<Item = &'a str>) -> HashMap<String, String> {
    let pair = |line: &str| {
        let (name, value) = line.trim().trim_start_matches("export ").split_once('=')?;
        if name.starts_with('#') {
            return None;
        }
        let value = value.trim();
        let bare = value.strip_prefix('"').and_then(|v| v.strip_suffix('"'));
        let bare = bare.or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')));
        Some((name.trim().to_owned(), bare.unwrap_or(value).to_owned()))
    };
    lines.filter_map(pair).collect()
}

/// The databases these settings name, and whether one holds nothing but the keys of conversations.
fn servers(env: &HashMap<String, String>) -> Result<Vec<(Address, bool)>> {
    let get = |name: &str| env.get(name).map(|v| v.trim()).filter(|v| !v.is_empty());
    let mut found: Vec<(Address, bool)> = Vec::new();
    // GOWA, and Evolution Go with its two databases.
    for name in ["DB_URI", "CHAT_STORAGE_URI", "POSTGRES_AUTH_DB", "POSTGRES_USERS_DB", "DB_KEYS_URI"] {
        if let Some(uri) = get(name).filter(|uri| Address::is(uri)) {
            let address = Address::parse(uri).with_context(|| format!("read {name}"))?;
            if !found.iter().any(|(other, _)| *other == address) {
                found.push((address, name == "DB_KEYS_URI"));
            }
        }
    }
    let mut parts = |names: [&str; 5], tls: &str| -> Result<()> {
        let [Some(host), Some(port), Some(user), Some(password), Some(database)] = names.map(get) else {
            return Ok(());
        };
        let port = port.parse().with_context(|| format!("read {}", names[1]))?;
        let address = Address::new(host.into(), port, user.into(), Some(password.into()), database.into());
        found.push((address.protected(tls), false));
        Ok(())
    };
    // WuzAPI.
    let tls = get("DB_SSLMODE").unwrap_or("disable");
    parts(["DB_HOST", "DB_PORT", "DB_USER", "DB_PASSWORD", "DB_NAME"], tls)?;
    if get("POSTGRES_USERS_DB").is_none() {
        let names = ["POSTGRES_HOST", "POSTGRES_PORT", "POSTGRES_USER", "POSTGRES_PASSWORD", "POSTGRES_DB"];
        parts(names, "disable")?;
    }
    Ok(found)
}

/// Every database of one gateway, as copies.
struct Stores {
    all: Vec<Copy>,
    /// The keys of conversations, when they lie in a database of their own.
    conversations: Option<Copy>,
}

impl Stores {
    fn open(place: &Place, scratch: &Path) -> Result<Self> {
        let mut servers = servers(&place.env)?;
        for (at, named) in place.servers.iter().enumerate() {
            match servers.get_mut(at) {
                Some(server) => server.0 = named.clone(),
                None => servers.push((named.clone(), false)),
            }
        }
        let mut stores = Self { all: Vec::new(), conversations: None };
        for (address, conversations) in &servers {
            let copy = Copy::fetch(address, scratch)?;
            if *conversations { stores.conversations = Some(copy) } else { stores.all.push(copy) }
        }
        // Two addresses named by hand: the one with the keys of conversations is the last that has any.
        if stores.conversations.is_none()
            && stores.all.iter().filter(|copy| copy.has("whatsmeow_device").unwrap_or_default()).count() > 1
            && let Some(at) = stores.all.iter().rposition(|copy| copy.filled("whatsmeow_pre_keys"))
        {
            stores.conversations = Some(stores.all.remove(at));
        }
        // The keys in a file are old when the gateway keeps them on a server now.
        let moved_out = stores.with("whatsmeow_device").is_some();
        let folder = place.folder.as_deref();
        let mut named = Vec::new();
        for file in folder.map(files).unwrap_or_default() {
            let history = place.env.get("CHAT_STORAGE_URI").is_some_and(|uri| Address::is(uri));
            if !(history && file.ends_with("chatstorage.db")) {
                named.push(Copy::open(&file, scratch)?);
            }
        }
        named.retain(|copy| !(moved_out && copy.has("whatsmeow_device").unwrap_or_default()));
        // A history in a file is the one in use, also when the keys are on a server.
        stores.all.splice(0..0, named);
        let own = place.env.get("DB_KEYS_URI").and_then(|uri| uri.strip_prefix("file:"));
        if let Some((folder, own)) = folder.zip(own) {
            let name = Path::new(own.split(['?', '#']).next().unwrap_or_default());
            let near = [folder.join(name), folder.join("..").join(name), folder.join("src").join(name)];
            let near = near.into_iter().find(|f| f.is_file());
            let file =
                near.with_context(|| format!("The keys are in {}. Name the folder above it.", name.display()))?;
            stores.conversations = Some(Copy::open(&file, scratch)?);
        }
        Ok(stores)
    }

    /// The first database with this table.
    fn with(&self, table: &str) -> Option<&Copy> {
        self.all.iter().find(|copy| copy.has(table).unwrap_or_default())
    }

    fn each(&self) -> impl Iterator<Item = &Copy> {
        self.all.iter().chain(&self.conversations)
    }
}

impl Old {
    /// Reasons to stop before anything moves.
    pub fn doubts(&self) -> Vec<String> {
        let lost = |n: &&Number| n.conversations() > 0 && n.unreadable().0 == n.conversations();
        let lost = self.numbers.iter().filter(lost);
        let lost = lost.map(|n| format!("None of the conversations of {} has keys that can be read.", n.phone()));
        // A linked number always has these. Without them they lie somewhere we did not look.
        let bare = self.numbers.iter().filter(|n| n.conversations() == 0 && n.keys.pre_keys.is_empty());
        let bare = bare.map(|n| format!("The keys of {} are not here. They may be in another database.", n.phone()));
        self.newer.iter().cloned().chain(lost).chain(bare).collect()
    }
}

pub fn counted(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// The databases of tests/moves/postgres on the server that WIGWAG_TEST_POSTGRES names, by the name of their file.
#[cfg(test)]
pub fn on_a_server() -> Option<impl Fn(&str) -> String> {
    let server = std::env::var("WIGWAG_TEST_POSTGRES").ok()?;
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/moves/postgres");
    let named = |name: &str| format!("{server}/wigwag_test_{}", name.replace('-', "_"));
    let run = |database: &str, sql: &str| {
        let mut there = postgres::Server::connect(&Address::parse(database).unwrap()).unwrap();
        there.ask(sql, |_| Ok(()), |_| Ok(())).unwrap_or_else(|e| panic!("{database}: {e:#}"));
    };
    for file in std::fs::read_dir(from).unwrap() {
        let file = file.unwrap().path();
        let name = file.file_stem().unwrap().to_str().unwrap();
        let database = named(name);
        let short = database.rsplit('/').next().unwrap();
        run(&format!("{server}/postgres"), &format!("DROP DATABASE IF EXISTS {short} WITH (FORCE)"));
        run(&format!("{server}/postgres"), &format!("CREATE DATABASE {short}"));
        run(&database, &std::fs::read_to_string(&file).unwrap());
    }
    let server = server.clone();
    Some(move |name: &str| format!("{server}/wigwag_test_{}", name.replace('-', "_")))
}

/// A database of the old gateway, opened from a copy so that nothing of it changes.
struct Copy {
    /// Where it comes from, for people.
    name: String,
    server: bool,
    /// Other connections to it.
    busy: Vec<String>,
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

impl Temporary {
    /// `scratch` is a folder only this user can read, because the copy holds the keys of the numbers.
    fn new(scratch: &Path) -> Result<Self> {
        let folder = scratch.join(format!("move-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&folder)?;
        Ok(Self(folder))
    }
}

/// The tables of a server that belong to a gateway, and not to another program that shares the database.
fn wanted(found: &BTreeMap<String, Vec<String>>) -> Vec<&str> {
    let has = |table: &str, columns: &[&str]| {
        found.get(table).is_some_and(|there| columns.iter().all(|c| there.iter().any(|t| t == c)))
    };
    // Only for messages on their way, and they can be large.
    let passing = ["whatsmeow_event_buffer", "whatsmeow_retry_buffer"];
    let keys = found.keys().map(String::as_str).filter(|t| t.starts_with("whatsmeow_") && !passing.contains(t));
    let mut tables: Vec<&str> = keys.collect();
    let mut add = |yes: bool, more: &[&'static str]| {
        tables.extend(more.iter().filter(|t| yes && found.contains_key(**t)));
    };
    add(has("chats", &["jid", "last_message_time"]), gowa::TABLES);
    add(has("users", &["token", "jid", "events"]), wuzapi::TABLES);
    add(has("instances", &["token", "jid", "events"]), evolution::TABLES);
    tables
}

impl Copy {
    /// Whether this table is there and has a row.
    fn filled(&self, table: &str) -> bool {
        let row = || self.conn.query_row(&format!("SELECT EXISTS (SELECT 1 FROM {table})"), [], |r| r.get(0));
        self.has(table).unwrap_or_default() && row().unwrap_or_default()
    }

    /// Brings the tables of a gateway here from a server.
    fn fetch(address: &Address, scratch: &Path) -> Result<Self> {
        let folder = Temporary::new(scratch)?;
        let mut conn = Connection::open(folder.0.join("copy.db"))?;
        // It lives for a moment, so nothing has to survive a crash.
        conn.execute_batch("PRAGMA journal_mode = OFF; PRAGMA synchronous = OFF")?;
        let mut server = postgres::Server::connect(address)?;
        let ended = || format!("read {address}");
        server
            .list(
                "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; SET LOCAL TimeZone = 'UTC'; SET LOCAL DateStyle = 'ISO';
                 SET LOCAL bytea_output = 'hex'",
            )
            .with_context(ended)?;
        let mut found = BTreeMap::<String, Vec<String>>::new();
        let columns =
            "SELECT c.relname::text, a.attname::text FROM pg_class c JOIN pg_attribute a ON a.attrelid = c.oid
            WHERE c.relkind IN ('r', 'p') AND pg_table_is_visible(c.oid) AND a.attnum > 0 AND NOT a.attisdropped
              AND c.relnamespace <> 'pg_catalog'::regnamespace";
        server
            .ask(
                columns,
                |_| Ok(()),
                |row| {
                    if let [Value::Text(table), Value::Text(column)] = &row[..] {
                        found.entry(table.clone()).or_default().push(column.clone());
                    }
                    Ok(())
                },
            )
            .with_context(ended)?;
        let copy = conn.transaction()?;
        for table in wanted(&found) {
            let insert = std::cell::RefCell::new(None);
            let columns = |columns: &[postgres::Column]| {
                let names: Vec<_> =
                    columns.iter().map(|(name, _)| format!("\"{}\"", name.replace('"', "\"\""))).collect();
                copy.execute_batch(&format!("CREATE TABLE {table} ({})", names.join(", ")))?;
                let places = vec!["?"; names.len()].join(", ");
                insert.replace(Some(copy.prepare(&format!("INSERT INTO {table} VALUES ({places})"))?));
                Ok(())
            };
            let row = |row: Vec<Value>| {
                insert.borrow_mut().as_mut().context("a row before its columns")?.execute(params_from_iter(row))?;
                Ok(())
            };
            server.ask(&format!("SELECT * FROM {table}"), columns, row).with_context(|| format!("read {table}"))?;
        }
        copy.commit()?;
        // Tools for people give themselves a name. The gateways do not.
        let busy = server.list(
            "SELECT count(*) || ' from ' || coalesce(host(client_addr), 'its own machine') FROM pg_stat_activity
             WHERE datname = current_database() AND pid <> pg_backend_pid() AND coalesce(application_name, '') = ''
               AND coalesce(backend_type, 'client backend') = 'client backend' GROUP BY client_addr ORDER BY 1",
        )?;
        Ok(Self { name: address.to_string(), server: true, busy, conn, _folder: folder })
    }

    fn open(path: &Path, scratch: &Path) -> Result<Self> {
        let folder = Temporary::new(scratch)?;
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
        Ok(Self { name: path.display().to_string(), server: false, busy: Vec::new(), conn, _folder: folder })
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

/// Reads what another gateway keeps. `scratch` is where the copies live for a moment.
pub fn read(place: impl Into<Place>, scratch: &Path) -> Result<Old> {
    let mut place = place.into();
    if let (true, Some(folder)) = (place.env.is_empty(), &place.folder) {
        place.env = settings(folder);
    }
    let stores = Stores::open(&place, scratch)?;
    let readers = [evolution::read, wuzapi::read, gowa::read];
    let Some(mut old) = readers.iter().find_map(|read| read(&stores, &place.env).transpose()).transpose()? else {
        bail!(
            "There is no gateway in {place} that Wigwag can read. Name the folder that holds whatsapp.db or main.db, \
             or the address of its database."
        )
    };
    let busy = |copy: &Copy| copy.busy.iter().map(|who| format!("{}: {who}", copy.name)).collect::<Vec<_>>();
    old.busy = stores.each().flat_map(busy).collect();
    if place.servers.is_empty() {
        place.servers = servers(&place.env)?.into_iter().map(|(address, _)| address).collect();
    }
    Ok(Old { place, ..old })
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
        if let Some(wish) = number.chatwoot {
            self.keep_chatwoot(&number.id, wish, now()).await?;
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
                last_used_at: None,
            };
            Access::default().keep(&self.store, key, token).await?;
        }
        let (chats, messages) = (number.past.chats.len(), number.past.messages.len());
        self.remember(&number.id, number.past).await?;
        let mut plans = 0;
        for plan in number.plans {
            match self.add_schedule(&number.id, plan, None).await {
                Ok(_) => plans += 1,
                Err(e) => tracing::warn!(device = %number.id, error = %e, "a message for later did not come along"),
            }
        }
        Ok(Moved { id: number.id, phone, conversations, unreadable, chats, messages, plans })
    }
}

/// Adds what the phone knows about a person to the list, once per person.
fn know(people: &mut Vec<Known>, person: Known) {
    if !people.iter().any(|p| p.id == person.id) {
        people.push(person);
    }
}
