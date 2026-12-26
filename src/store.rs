//! SQLite with one writer thread. Writes that arrive together share one commit, so each caller gets a durable
//! answer without paying for its own fsync.

use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use anyhow::{Context, Result, anyhow};
use parking_lot::Mutex;
use rusqlite::Connection;
use tokio::sync::oneshot;

use crate::guard;

const MAX_GROUP: usize = 512;

type Done = Box<dyn FnOnce(Result<(), String>) + Send>;
type Job = Box<dyn FnOnce(&Connection) -> Done + Send>;

#[derive(Clone)]
pub struct Store {
    /// Everything the gateway keeps lives in this one folder.
    pub folder: PathBuf,
    writer: mpsc::Sender<Job>,
    readers: Arc<Readers>,
}

struct Readers {
    path: PathBuf,
    idle: Mutex<Vec<Connection>>,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS devices (
    id TEXT PRIMARY KEY,
    session INTEGER NOT NULL UNIQUE,
    jid TEXT,
    name TEXT,
    business INTEGER NOT NULL DEFAULT 0,
    settings TEXT NOT NULL DEFAULT '{}',
    proxy TEXT,
    linked_at INTEGER,
    restricted_until INTEGER,
    restricted_reason TEXT,
    created_at INTEGER NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS messages (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    chat TEXT NOT NULL,
    sender TEXT,
    from_me INTEGER NOT NULL,
    kind TEXT NOT NULL,
    body TEXT,
    content TEXT,
    extras TEXT,
    raw BLOB,
    metadata TEXT,
    reply_to TEXT,
    state INTEGER NOT NULL,
    error_code TEXT,
    error TEXT,
    idempotency_key TEXT,
    request_hash BLOB,
    send_at INTEGER,
    edited_at INTEGER,
    deleted_at INTEGER,
    not_before INTEGER NOT NULL DEFAULT 0,
    attempts INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (device_id, id, chat)
) STRICT;
CREATE INDEX IF NOT EXISTS messages_queue ON messages (device_id, not_before, seq) WHERE from_me = 1 AND state IN (0, 1);
CREATE INDEX IF NOT EXISTS messages_failed ON messages (device_id, seq) WHERE state = -1;
CREATE INDEX IF NOT EXISTS messages_chat ON messages (device_id, chat, seq DESC);
CREATE UNIQUE INDEX IF NOT EXISTS messages_key ON messages (device_id, idempotency_key) WHERE idempotency_key IS NOT NULL;
CREATE TABLE IF NOT EXISTS chats (
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    chat TEXT NOT NULL,
    name TEXT,
    first_out_at INTEGER,
    last_in_at INTEGER,
    last_out_at INTEGER,
    last_at INTEGER,
    unread INTEGER NOT NULL DEFAULT 0,
    archived INTEGER NOT NULL DEFAULT 0,
    pinned_at INTEGER,
    muted_until INTEGER,
    disappearing INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (device_id, chat)
) STRICT, WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS people (
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    lid TEXT,
    saved_name TEXT,
    own_name TEXT,
    username TEXT,
    note TEXT,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (device_id, id)
) STRICT, WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS calls (
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    id TEXT NOT NULL,
    caller TEXT NOT NULL,
    creator TEXT NOT NULL,
    group_id TEXT,
    video INTEGER NOT NULL,
    state TEXT NOT NULL,
    auto_rejected INTEGER NOT NULL,
    reason TEXT,
    platform TEXT,
    version TEXT,
    started_at INTEGER NOT NULL,
    answered_at INTEGER,
    ended_at INTEGER,
    direction TEXT NOT NULL DEFAULT 'incoming',
    recording TEXT,
    PRIMARY KEY (device_id, id)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS calls_recent ON calls (device_id, started_at DESC);
-- The words of messages, for search. It holds only the index and reads the text from the messages themselves.
CREATE VIRTUAL TABLE IF NOT EXISTS words USING fts5(body, content='messages', content_rowid='seq',
    tokenize='unicode61 remove_diacritics 2');
CREATE TRIGGER IF NOT EXISTS words_new AFTER INSERT ON messages WHEN new.body IS NOT NULL BEGIN
    INSERT INTO words (rowid, body) VALUES (new.seq, new.body);
END;
CREATE TRIGGER IF NOT EXISTS words_gone AFTER DELETE ON messages WHEN old.body IS NOT NULL BEGIN
    INSERT INTO words (words, rowid, body) VALUES ('delete', old.seq, old.body);
END;
CREATE TRIGGER IF NOT EXISTS words_changed AFTER UPDATE OF body ON messages BEGIN
    INSERT INTO words (words, rowid, body) SELECT 'delete', old.seq, old.body WHERE old.body IS NOT NULL;
    INSERT INTO words (rowid, body) SELECT new.seq, new.body WHERE new.body IS NOT NULL;
END;
CREATE TABLE IF NOT EXISTS reactions (
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    message TEXT NOT NULL,
    sender TEXT NOT NULL,
    emoji TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (device_id, message, sender)
) STRICT, WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS votes (
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    message TEXT NOT NULL,
    voter TEXT NOT NULL,
    options TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (device_id, message, voter)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS chats_recent ON chats (device_id, last_at DESC);
CREATE TABLE IF NOT EXISTS webhooks (
    id TEXT PRIMARY KEY,
    device_id TEXT REFERENCES devices(id) ON DELETE CASCADE,
    config TEXT NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS deliveries (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    request_id TEXT NOT NULL,
    webhook_id TEXT NOT NULL,
    url TEXT NOT NULL,
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    event TEXT NOT NULL,
    body TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_at INTEGER,
    done_at INTEGER,
    status INTEGER,
    error TEXT,
    took_ms INTEGER,
    created_at INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS deliveries_due ON deliveries (next_at, seq) WHERE next_at IS NOT NULL;
CREATE INDEX IF NOT EXISTS deliveries_log ON deliveries (webhook_id, seq DESC);
CREATE TABLE IF NOT EXISTS events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    device_id TEXT NOT NULL,
    event TEXT NOT NULL,
    data TEXT NOT NULL,
    at INTEGER NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS templates (
    id TEXT PRIMARY KEY,
    content TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS schedules (
    id TEXT PRIMARY KEY,
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    plan TEXT NOT NULL,
    status TEXT NOT NULL,
    next_run_at INTEGER,
    runs INTEGER NOT NULL DEFAULT 0,
    last_run_at INTEGER,
    last_message_id TEXT,
    last_error TEXT,
    request_key TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS schedules_due ON schedules (next_run_at) WHERE next_run_at IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS schedules_key ON schedules (device_id, request_key) WHERE request_key IS NOT NULL;
CREATE TABLE IF NOT EXISTS blasts (
    id TEXT PRIMARY KEY,
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    content TEXT NOT NULL,
    interval_seconds INTEGER NOT NULL,
    check_numbers INTEGER NOT NULL,
    status TEXT NOT NULL,
    next_at INTEGER,
    starts_at INTEGER NOT NULL,
    last_error TEXT,
    request_key TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS blasts_due ON blasts (next_at) WHERE next_at IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS blasts_key ON blasts (device_id, request_key) WHERE request_key IS NOT NULL;
CREATE TABLE IF NOT EXISTS blast_people (
    blast_id TEXT NOT NULL REFERENCES blasts(id) ON DELETE CASCADE,
    n INTEGER NOT NULL,
    chat TEXT NOT NULL,
    variables TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    message_id TEXT,
    error TEXT,
    PRIMARY KEY (blast_id, n)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS blast_waiting ON blast_people (blast_id, n) WHERE status = 'pending';
CREATE TABLE IF NOT EXISTS opt_outs (
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    chat TEXT NOT NULL,
    source TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (device_id, chat)
) STRICT, WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS rules (
    id TEXT PRIMARY KEY,
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    config TEXT NOT NULL,
    hits INTEGER NOT NULL DEFAULT 0,
    last_at INTEGER,
    created_at INTEGER NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS rule_uses (
    rule_id TEXT NOT NULL REFERENCES rules(id) ON DELETE CASCADE,
    chat TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (rule_id, chat)
) STRICT, WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS live_channels (
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    channel TEXT NOT NULL,
    since INTEGER NOT NULL,
    renewed_at INTEGER,
    next_at INTEGER NOT NULL,
    error TEXT,
    PRIMARY KEY (device_id, channel)
) STRICT, WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS keys (
    id TEXT PRIMARY KEY,
    hash BLOB NOT NULL UNIQUE,
    name TEXT NOT NULL,
    scopes TEXT NOT NULL,
    devices TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER
) STRICT;
CREATE TABLE IF NOT EXISTS key_uses (
    key_id TEXT PRIMARY KEY REFERENCES keys(id) ON DELETE CASCADE,
    at INTEGER NOT NULL
) STRICT;
";

fn connect(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON;")?;
    conn.set_prepared_statement_cache_capacity(64);
    Ok(conn)
}

/// The writer has set up the file. Doing it again here takes a lock, and the first readers would wait for each other.
fn reader(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update(None, "query_only", true)?;
    conn.set_prepared_statement_cache_capacity(64);
    Ok(conn)
}

/// Two programs on one folder would both send what waits in it, and WhatsApp would throw one of them out again and again.
/// The folder is free again when the returned file is closed, also after a crash.
pub fn alone(folder: &Path) -> Result<std::fs::File> {
    let path = folder.join("wigwag.lock");
    let file = std::fs::OpenOptions::new().write(true).create(true).truncate(false).open(&path)?;
    match file.try_lock() {
        Err(std::fs::TryLockError::WouldBlock) => anyhow::bail!(
            "Another Wigwag works with the data folder {}. Stop that one, or give this one its own folder with WIGWAG_DATA.",
            folder.display()
        ),
        // Some network disks know no locks. Then nobody can tell, and it starts as before.
        Err(std::fs::TryLockError::Error(e)) => {
            tracing::warn!(error = %e, "this disk cannot keep a second Wigwag away")
        }
        Ok(()) => {}
    }
    Ok(file)
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = connect(path).with_context(|| format!("open {}", path.display()))?;
        // One transaction, because each statement alone would wait for the disk: 35 waits instead of one.
        conn.execute_batch(&format!(
            "BEGIN IMMEDIATE; {SCHEMA} {} {} {} {} {} {} {} {} {} {} COMMIT;",
            crate::story::SCHEMA,
            crate::limits::SCHEMA,
            crate::session::SCHEMA,
            crate::condition::SCHEMA,
            crate::away::SCHEMA,
            crate::chatwoot::SCHEMA,
            crate::bucket::SCHEMA,
            crate::mirror::SCHEMA,
            crate::link_page::SCHEMA,
            crate::person::SCHEMA
        ))?;
        let (writer, jobs) = mpsc::channel();
        std::thread::Builder::new().name("store-writer".into()).spawn(move || write_loop(&conn, &jobs))?;
        let folder = path.parent().unwrap_or(Path::new(".")).to_owned();
        Ok(Self { folder, writer, readers: Arc::new(Readers { path: path.into(), idle: Mutex::default() }) })
    }

    /// Runs `f` in a transaction shared with other waiting writes. Returns after the commit is on disk.
    /// An error undoes only this caller's changes.
    pub async fn write<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
    {
        let (reply, answer) = oneshot::channel();
        let job: Job = Box::new(move |conn| {
            let result = in_savepoint(conn, f);
            Box::new(move |committed| {
                let _ = reply.send(match committed {
                    Ok(()) => result,
                    Err(e) => Err(anyhow!("commit failed: {e}")),
                });
            })
        });
        self.writer.send(job).map_err(|_| anyhow!("the store is closed"))?;
        answer.await.map_err(|_| anyhow!("the store could not start a transaction"))?
    }

    pub async fn read<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> rusqlite::Result<T> + Send + 'static,
    {
        let readers = self.readers.clone();
        tokio::task::spawn_blocking(move || guard::work(|| readers.run(f))).await??
    }

    /// Moves everything from the log into the database file and empties the log, so that nothing removed stays in it.
    pub async fn settle(&self) -> Result<()> {
        let path = self.readers.path.clone();
        let empty = move || {
            let conn = Connection::open(path)?;
            conn.busy_timeout(std::time::Duration::from_secs(2))?;
            conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        };
        Ok(tokio::task::spawn_blocking(empty).await??)
    }

    /// For a handful of rows found through an index: moving that to another thread costs more than the read itself.
    pub fn read_now<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        self.readers.run(f)
    }
}

impl Readers {
    fn run<T>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let idle = self.idle.lock().pop();
        let conn = match idle {
            Some(conn) => conn,
            None => reader(&self.path)?,
        };
        let result = f(&conn);
        self.idle.lock().push(conn);
        Ok(result?)
    }
}

fn in_savepoint<T>(conn: &Connection, f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
    conn.execute_batch("SAVEPOINT job")?;
    let result = guard::work(|| f(conn));
    let fine = matches!(result, Ok(Ok(_)));
    conn.execute_batch(if fine { "RELEASE job" } else { "ROLLBACK TO job; RELEASE job" })?;
    Ok(result??)
}

fn write_loop(conn: &Connection, jobs: &mpsc::Receiver<Job>) {
    while let Ok(first) = jobs.recv() {
        if let Err(e) = conn.execute_batch("BEGIN IMMEDIATE") {
            // Dropping the job closes its reply channel, which the caller sees as an error.
            tracing::error!(error = %e, "could not start a transaction");
            continue;
        }
        let mut done = vec![first(conn)];
        while done.len() < MAX_GROUP
            && let Ok(job) = jobs.try_recv()
        {
            done.push(job(conn));
        }
        let committed = conn.execute_batch("COMMIT").map_err(|e| e.to_string());
        if committed.is_err() {
            let _ = conn.execute_batch("ROLLBACK");
        }
        for reply in done {
            reply(committed.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_program_is_kept_off_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let first = alone(dir.path()).unwrap();
        let refused = alone(dir.path()).unwrap_err().to_string();
        assert!(refused.starts_with("Another Wigwag works with the data folder"), "{refused}");
        drop(first);
        // A program that another test starts holds the lock for a moment, until it runs.
        let free = (0..100).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            alone(dir.path()).is_ok()
        });
        assert!(free);
    }

    #[tokio::test]
    async fn a_failed_write_does_not_undo_its_neighbours() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db")).unwrap();
        let add = |id: &'static str| {
            store.write(move |c| {
                c.execute("INSERT INTO keys (id, hash, name, scopes, devices, created_at) VALUES (?1, CAST(?1 AS BLOB), 'n', '[]', '[]', 0)", [id])
            })
        };
        let (a, b, c) = tokio::join!(add("a"), add("a"), add("c"));
        assert!(a.is_ok() && b.is_err() && c.is_ok());
        let n: i64 = store.read(|c| c.query_row("SELECT count(*) FROM keys", [], |r| r.get(0))).await.unwrap();
        assert_eq!(n, 2);
    }
}
