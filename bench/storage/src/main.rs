//! Which storage engine should hold the queue? The same writer loop, data and durability for every candidate:
//! a write is confirmed only after it is on disk.
//!
//! cargo run --release -- <folder on the disk to test> [engine ...]

mod journal;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use journal::{Journal, Write};

#[derive(Clone)]
enum Op {
    Insert { seq: u32, id: String, chat: String, body: Vec<u8> },
    State { seq: u32, state: u8 },
}

trait Engine: Send + Sync {
    fn commit(&self, ops: &[Op]);
    fn get(&self, id: &str) -> Option<(u8, Vec<u8>)>;
    fn page(&self, chat: &str, limit: usize) -> usize;
}

// ---- ours

impl Engine for Journal {
    fn commit(&self, ops: &[Op]) {
        Journal::commit(self, ops.iter().map(|op| match op {
            Op::Insert { id, chat, body, .. } => Write::Insert { id, chat, body },
            Op::State { seq, state } => Write::State { seq: *seq, state: *state },
        }))
        .unwrap();
    }
    fn get(&self, id: &str) -> Option<(u8, Vec<u8>)> {
        Journal::get(self, id).unwrap()
    }
    fn page(&self, chat: &str, limit: usize) -> usize {
        Journal::page(self, chat, limit).unwrap().len()
    }
}

// ---- SQLite

struct Sqlite {
    path: PathBuf,
    writer: Mutex<rusqlite::Connection>,
    readers: Mutex<Vec<rusqlite::Connection>>,
}

impl Sqlite {
    fn connect(path: &Path) -> rusqlite::Connection {
        let c = rusqlite::Connection::open(path).unwrap();
        c.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA mmap_size = 1073741824;
             PRAGMA cache_size = -262144; PRAGMA wal_autocheckpoint = 20000;").unwrap();
        c
    }
    fn open(dir: &Path) -> Self {
        let path = dir.join("s.db");
        let c = Self::connect(&path);
        c.execute_batch(
            "CREATE TABLE IF NOT EXISTS m (seq INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, chat TEXT NOT NULL,
                state INTEGER NOT NULL, body BLOB NOT NULL) STRICT;
             CREATE INDEX IF NOT EXISTS m_chat ON m (chat, seq DESC);",
        )
        .unwrap();
        Self { path, writer: c.into(), readers: Mutex::default() }
    }
    fn read<T>(&self, f: impl FnOnce(&rusqlite::Connection) -> T) -> T {
        let c = self.readers.lock().unwrap().pop();
        let c = c.unwrap_or_else(|| Self::connect(&self.path));
        let out = f(&c);
        self.readers.lock().unwrap().push(c);
        out
    }
}

impl Engine for Sqlite {
    fn commit(&self, ops: &[Op]) {
        let mut c = self.writer.lock().unwrap();
        let t = c.transaction().unwrap();
        for op in ops {
            match op {
                Op::Insert { seq, id, chat, body } => t
                    .prepare_cached("INSERT INTO m (seq, id, chat, state, body) VALUES (?1, ?2, ?3, 0, ?4)")
                    .unwrap()
                    .execute(rusqlite::params![seq, id, chat, body]),
                Op::State { seq, state } => t
                    .prepare_cached("UPDATE m SET state = max(state, ?2) WHERE seq = ?1")
                    .unwrap()
                    .execute(rusqlite::params![seq, state]),
            }
            .unwrap();
        }
        t.commit().unwrap();
    }
    fn get(&self, id: &str) -> Option<(u8, Vec<u8>)> {
        self.read(|c| {
            c.prepare_cached("SELECT state, body FROM m WHERE id = ?1")
                .unwrap()
                .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
                .ok()
        })
    }
    fn page(&self, chat: &str, limit: usize) -> usize {
        self.read(|c| {
            let mut s = c.prepare_cached("SELECT state, body FROM m WHERE chat = ?1 ORDER BY seq DESC LIMIT ?2").unwrap();
            let rows = s.query_map(rusqlite::params![chat, limit as i64], |r| Ok((r.get::<_, u8>(0)?, r.get::<_, Vec<u8>>(1)?)));
            rows.unwrap().map(|r| std::hint::black_box(r.unwrap())).count()
        })
    }
}

// ---- key-value engines share one layout: message, id, chat and state each in their own table

fn chat_key(chat: &str, seq: u32) -> Vec<u8> {
    let mut k = Vec::with_capacity(chat.len() + 5);
    k.extend_from_slice(chat.as_bytes());
    k.push(0);
    k.extend_from_slice(&seq.to_be_bytes());
    k
}

struct Redb(redb::Database);
const R_MSG: redb::TableDefinition<&[u8], &[u8]> = redb::TableDefinition::new("m");
const R_ID: redb::TableDefinition<&[u8], &[u8]> = redb::TableDefinition::new("i");
const R_CHAT: redb::TableDefinition<&[u8], &[u8]> = redb::TableDefinition::new("c");
const R_STATE: redb::TableDefinition<&[u8], &[u8]> = redb::TableDefinition::new("s");

impl Redb {
    fn open(dir: &Path) -> Self {
        let me = Self(redb::Database::create(dir.join("r.db")).unwrap());
        me.commit(&[]);
        me
    }
}

impl Engine for Redb {
    fn commit(&self, ops: &[Op]) {
        let t = self.0.begin_write().unwrap();
        {
            let (mut m, mut i) = (t.open_table(R_MSG).unwrap(), t.open_table(R_ID).unwrap());
            let (mut c, mut s) = (t.open_table(R_CHAT).unwrap(), t.open_table(R_STATE).unwrap());
            for op in ops {
                match op {
                    Op::Insert { seq, id, chat, body } => {
                        let k = seq.to_be_bytes();
                        m.insert(&k[..], &body[..]).unwrap();
                        i.insert(id.as_bytes(), &k[..]).unwrap();
                        c.insert(&chat_key(chat, *seq)[..], &[][..]).unwrap();
                        s.insert(&k[..], &[0u8][..]).unwrap();
                    }
                    Op::State { seq, state } => {
                        s.insert(&seq.to_be_bytes()[..], &[*state][..]).unwrap();
                    }
                }
            }
        }
        t.commit().unwrap();
    }
    fn get(&self, id: &str) -> Option<(u8, Vec<u8>)> {
        use redb::{ReadableDatabase, ReadableTable};
        let t = self.0.begin_read().unwrap();
        let k = t.open_table(R_ID).unwrap().get(id.as_bytes()).unwrap()?.value().to_vec();
        let body = t.open_table(R_MSG).unwrap().get(&k[..]).unwrap()?.value().to_vec();
        Some((t.open_table(R_STATE).unwrap().get(&k[..]).unwrap()?.value()[0], body))
    }
    fn page(&self, chat: &str, limit: usize) -> usize {
        use redb::{ReadableDatabase, ReadableTable};
        let t = self.0.begin_read().unwrap();
        let (c, m, s) = (t.open_table(R_CHAT).unwrap(), t.open_table(R_MSG).unwrap(), t.open_table(R_STATE).unwrap());
        let (from, to) = (chat_key(chat, 0), chat_key(chat, u32::MAX));
        c.range(&from[..]..=&to[..])
            .unwrap()
            .rev()
            .take(limit)
            .map(|e| {
                let key = e.unwrap().0.value().to_vec();
                let k = &key[key.len() - 4..];
                std::hint::black_box((m.get(k).unwrap().unwrap().value().to_vec(), s.get(k).unwrap().unwrap().value()[0]));
            })
            .count()
    }
}

struct Fjall {
    db: fjall::Database,
    m: fjall::Keyspace,
    i: fjall::Keyspace,
    c: fjall::Keyspace,
    s: fjall::Keyspace,
}

impl Fjall {
    fn open(dir: &Path) -> Self {
        let db = fjall::Database::builder(dir.join("f")).open().unwrap();
        let ks = |n: &str| db.keyspace(n, fjall::KeyspaceCreateOptions::default).unwrap();
        Self { m: ks("m"), i: ks("i"), c: ks("c"), s: ks("s"), db }
    }
}

impl Engine for Fjall {
    fn commit(&self, ops: &[Op]) {
        let mut b = self.db.batch();
        for op in ops {
            match op {
                Op::Insert { seq, id, chat, body } => {
                    let k = seq.to_be_bytes();
                    b.insert(&self.m, k, &body[..]);
                    b.insert(&self.i, id.as_bytes(), k);
                    b.insert(&self.c, chat_key(chat, *seq), []);
                    b.insert(&self.s, k, [0u8]);
                }
                Op::State { seq, state } => b.insert(&self.s, seq.to_be_bytes(), [*state]),
            }
        }
        b.commit().unwrap();
        self.db.persist(fjall::PersistMode::SyncData).unwrap();
    }
    fn get(&self, id: &str) -> Option<(u8, Vec<u8>)> {
        let k = self.i.get(id).unwrap()?;
        Some((self.s.get(&k).unwrap()?[0], self.m.get(&k).unwrap()?.to_vec()))
    }
    fn page(&self, chat: &str, limit: usize) -> usize {
        self.c
            .prefix(&chat_key(chat, 0)[..chat.len() + 1])
            .rev()
            .take(limit)
            .map(|g| {
                let key = g.key().unwrap();
                let k = &key[key.len() - 4..];
                std::hint::black_box((self.m.get(k).unwrap().unwrap().to_vec(), self.s.get(k).unwrap().unwrap()[0]));
            })
            .count()
    }
}

type Db = heed::Database<heed::types::Bytes, heed::types::Bytes>;
struct Lmdb {
    env: heed::Env,
    m: Db,
    i: Db,
    c: Db,
    s: Db,
}

impl Lmdb {
    fn open(dir: &Path) -> Self {
        // SAFETY: no other process opens this file.
        let env = unsafe { heed::EnvOpenOptions::new().map_size(8 << 30).max_dbs(4).open(dir) }.unwrap();
        let mut w = env.write_txn().unwrap();
        let mut db = |n| env.create_database(&mut w, Some(n)).unwrap();
        let (m, i, c, s) = (db("m"), db("i"), db("c"), db("s"));
        w.commit().unwrap();
        Self { env, m, i, c, s }
    }
}

impl Engine for Lmdb {
    fn commit(&self, ops: &[Op]) {
        let mut w = self.env.write_txn().unwrap();
        for op in ops {
            match op {
                Op::Insert { seq, id, chat, body } => {
                    let k = seq.to_be_bytes();
                    self.m.put(&mut w, &k, body).unwrap();
                    self.i.put(&mut w, id.as_bytes(), &k).unwrap();
                    self.c.put(&mut w, &chat_key(chat, *seq), &[]).unwrap();
                    self.s.put(&mut w, &k, &[0]).unwrap();
                }
                Op::State { seq, state } => self.s.put(&mut w, &seq.to_be_bytes(), &[*state]).unwrap(),
            }
        }
        w.commit().unwrap();
    }
    fn get(&self, id: &str) -> Option<(u8, Vec<u8>)> {
        let r = self.env.read_txn().unwrap();
        let k = self.i.get(&r, id.as_bytes()).unwrap()?;
        Some((self.s.get(&r, k).unwrap()?[0], self.m.get(&r, k).unwrap()?.to_vec()))
    }
    fn page(&self, chat: &str, limit: usize) -> usize {
        let r = self.env.read_txn().unwrap();
        self.c
            .rev_prefix_iter(&r, &chat_key(chat, 0)[..chat.len() + 1])
            .unwrap()
            .take(limit)
            .map(|e| {
                let key = e.unwrap().0;
                let k = &key[key.len() - 4..];
                std::hint::black_box((self.m.get(&r, k).unwrap().unwrap().to_vec(), self.s.get(&r, k).unwrap().unwrap()[0]));
            })
            .count()
    }
}

// ---- the test

struct Job {
    op: Op,
    done: Arc<AtomicBool>,
    who: std::thread::Thread,
}

fn new_message(seq: u32) -> Op {
    let body = format!("Hi Sam, order number {seq} was shipped today and should arrive by Friday. Thank you for shopping with us.");
    Op::Insert { seq, id: id_of(seq), chat: chat_of(seq), body: body.into() }
}
fn id_of(seq: u32) -> String {
    format!("3EB0{:018X}", u64::from(seq).wrapping_mul(0x9E37_79B9_7F4A_7C15))
}
fn chat_of(seq: u32) -> String {
    format!("62812{:08}@s.whatsapp.net", seq.wrapping_mul(2_654_435_761) % 2000)
}

/// `clients` callers, each waiting for its write to be on disk before the next one. A message is written four times:
/// queued, sending, accepted, delivered.
fn clients(engine: &dyn Engine, clients: u32, first: u32, time: Duration) -> (f64, Vec<u64>, u32) {
    let (tx, rx) = mpsc::channel::<Job>();
    let next = AtomicU32::new(first);
    // Sequence numbers must reach the journal in order, so taking one and queueing it is one step.
    let order = Mutex::new(());
    let started = Instant::now();
    let mut times: Vec<u64> = Vec::new();
    std::thread::scope(|s| {
        s.spawn(|| {
            let rx = rx;
            while let Ok(job) = rx.recv() {
                let mut jobs = vec![job];
                while jobs.len() < 512 && let Ok(job) = rx.try_recv() {
                    jobs.push(job);
                }
                let ops: Vec<Op> = jobs.iter().map(|j| j.op.clone()).collect();
                engine.commit(&ops);
                for j in jobs {
                    j.done.store(true, Ordering::Release);
                    j.who.unpark();
                }
            }
        });
        let workers: Vec<_> = (0..clients)
            .map(|_| {
                let (tx, next, order) = (tx.clone(), &next, &order);
                s.spawn(move || {
                    let done = Arc::new(AtomicBool::new(false));
                    let mut times = Vec::new();
                    while started.elapsed() < time {
                        let mut seq = 0;
                        for state in 0..4u8 {
                            let at = Instant::now();
                            done.store(false, Ordering::Relaxed);
                            let job = |op| Job { op, done: done.clone(), who: std::thread::current() };
                            if state == 0 {
                                let _in_order = order.lock().unwrap();
                                seq = next.fetch_add(1, Ordering::Relaxed);
                                tx.send(job(new_message(seq))).unwrap();
                            } else {
                                tx.send(job(Op::State { seq, state })).unwrap();
                            }
                            while !done.load(Ordering::Acquire) {
                                std::thread::park();
                            }
                            times.push(at.elapsed().as_nanos() as u64);
                        }
                    }
                    times
                })
            })
            .collect();
        drop(tx);
        workers.into_iter().for_each(|w| times.extend(w.join().unwrap()));
    });
    let rate = times.len() as f64 / started.elapsed().as_secs_f64();
    times.sort_unstable();
    (rate, times, next.into_inner())
}

fn cpu() -> f64 {
    // SAFETY: getrusage fills the struct we pass.
    let u = unsafe { let mut u = std::mem::zeroed(); libc::getrusage(libc::RUSAGE_SELF, &mut u); u };
    let s = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    s(u.ru_utime) + s(u.ru_stime)
}

fn folder_size(dir: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    std::fs::read_dir(dir).unwrap().flatten().map(|e| if e.path().is_dir() { folder_size(&e.path()) } else { e.metadata().unwrap().blocks() * 512 }).sum()
}

fn reads(threads: u64, time: Duration, f: impl Fn(u32) + Sync) -> f64 {
    let n = std::sync::atomic::AtomicU64::new(0);
    let started = Instant::now();
    std::thread::scope(|s| {
        for t in 0..threads {
            let (f, n) = (&f, &n);
            s.spawn(move || {
                let (mut x, mut mine) = (t as u32 + 1, 0);
                while started.elapsed() < time {
                    for _ in 0..16 {
                        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        f(x >> 4);
                        mine += 1;
                    }
                }
                n.fetch_add(mine, Ordering::Relaxed);
            });
        }
    });
    n.into_inner() as f64 / started.elapsed().as_secs_f64()
}

fn open(name: &str, dir: &Path) -> Box<dyn Engine> {
    match name {
        "journal" => Box::new(Journal::open(dir).unwrap()),
        "sqlite" => Box::new(Sqlite::open(dir)),
        "redb" => Box::new(Redb::open(dir)),
        "fjall" => Box::new(Fjall::open(dir)),
        "lmdb" => Box::new(Lmdb::open(dir)),
        other => panic!("no engine called {other}"),
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let base = PathBuf::from(args.next().expect("a folder to test in"));
    let mut names: Vec<String> = args.collect();
    if names.is_empty() {
        names = ["journal", "sqlite", "redb", "fjall", "lmdb"].map(String::from).to_vec();
    }
    const LOADED: u32 = 100_000;
    println!("engine   | 1 client: writes/s  p50 us  p99 us | 64 clients: writes/s  p50 us  p99 us p99.9 us cpu us/write | get/s     pages/s | load s  reopen ms  MB on disk");
    for name in names {
        let dir = base.join(format!("bench-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let e = open(&name, &dir);
        let at = Instant::now();
        for from in (0..LOADED).step_by(500) {
            e.commit(&(from..from + 500).map(new_message).collect::<Vec<_>>());
        }
        let load = at.elapsed().as_secs_f64();
        let (one, t1, next) = clients(&*e, 1, LOADED, Duration::from_secs(1));
        let used = cpu();
        let (many, t64, end) = clients(&*e, 64, next, Duration::from_secs(3));
        let used = (cpu() - used) * 1e6 / t64.len() as f64;
        let p = |t: &[u64], q: f64| t[((t.len() - 1) as f64 * q) as usize] / 1000;
        let get = reads(8, Duration::from_millis(500), |x| assert!(e.get(&id_of(x % end)).is_some()));
        let page = reads(8, Duration::from_millis(500), |x| assert!(e.page(&chat_of(x % LOADED), 50) == 50));
        drop(e);
        let at = Instant::now();
        let e = open(&name, &dir);
        let reopen = at.elapsed().as_millis();
        assert_eq!(e.get(&id_of(end - 1)).unwrap().0, 3, "the last message kept its last state");
        println!(
            "{name:<8} | {one:>19.0} {:>7} {:>7} | {many:>20.0} {:>7} {:>7} {:>8} {used:>12.1} | {get:>9.0} {page:>7.0} | {load:>6.1} {reopen:>10} {:>11.0}",
            p(&t1, 0.5), p(&t1, 0.99), p(&t64, 0.5), p(&t64, 0.99), p(&t64, 0.999), folder_size(&dir) as f64 / 1e6
        );
        drop(e);
        std::thread::sleep(Duration::from_millis(300));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
