//! Our own engine: an append-only journal with its index in memory.
//!
//! Every group of writes becomes one frame, written with one `pwrite` and one `fdatasync` into a file whose blocks
//! already exist on disk, so the file system has no metadata of its own to flush. Each checksum continues from the
//! previous one. A frame left over from before a crash can therefore never be mistaken for a new one.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock, mpsc};

use hashbrown::HashTable;
use memmap2::Mmap;

#[cfg(not(test))]
pub const SEGMENT: u64 = 64 << 20;
#[cfg(test)]
pub const SEGMENT: u64 = 1 << 20;
const HEAD: usize = 8;
const NONE: u32 = u32::MAX;

pub enum Write<'a> {
    Insert { id: &'a str, chat: &'a str, body: &'a [u8] },
    State { seq: u32, state: u8 },
}

#[derive(Clone, Copy)]
struct Entry {
    hash: u64,
    at: u64,
    len: u32,
    previous_in_chat: u32,
    state: u8,
}

#[derive(Default)]
struct Index {
    entries: Vec<Entry>,
    by_id: HashTable<u32>,
    chats: HashMap<Box<str>, u32>,
}

struct Tail {
    file: File,
    segment: u64,
    at: u64,
    sum: u32,
    frame: Vec<u8>,
    spare: mpsc::Receiver<io::Result<File>>,
    /// Set after a failed write. The kernel may have dropped the data, so nothing is confirmed from then on.
    broken: bool,
}

pub struct Journal {
    dir: PathBuf,
    index: RwLock<Index>,
    files: RwLock<Vec<Mmap>>,
    tail: Mutex<Tail>,
    hasher: RandomState,
}

fn segment_path(dir: &Path, n: u64) -> PathBuf {
    dir.join(format!("{n:08}.journal"))
}

/// Makes the next file in the background, with every block written, so switching files costs nothing.
fn prepare(dir: &Path, n: u64) -> mpsc::Receiver<io::Result<File>> {
    let (tx, rx) = mpsc::channel();
    let dir = dir.to_owned();
    std::thread::spawn(move || {
        let make = || {
            let file = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(segment_path(&dir, n))?;
            let zeros = vec![0u8; 1 << 20];
            for i in 0..SEGMENT >> 20 {
                file.write_all_at(&zeros, i << 20)?;
            }
            file.sync_all()?;
            File::open(&dir)?.sync_all()?;
            Ok(file)
        };
        let _ = tx.send(make());
    });
    rx
}

fn map(file: &File) -> io::Result<Mmap> {
    // SAFETY: a journal file has its full size from the start and is never cut, and only this process writes to it.
    unsafe { Mmap::map(file) }
}

/// The frame at `at`: its payload, its checksum, and whether that checksum continues from `sum`.
fn frame_at(bytes: &[u8], at: usize, sum: u32) -> Option<(&[u8], u32, bool)> {
    let head = bytes.get(at..at + HEAD)?;
    let len = u32::from_le_bytes(head[..4].try_into().ok()?) as usize;
    let check = u32::from_le_bytes(head[4..].try_into().ok()?);
    let payload = bytes.get(at + HEAD..at + HEAD + len).filter(|p| !p.is_empty())?;
    Some((payload, check, crc32c::crc32c_append(sum, payload) == check))
}

fn put(frame: &mut Vec<u8>, bytes: &[u8]) {
    frame.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    frame.extend_from_slice(bytes);
}

fn take<'a>(from: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (len, rest) = from.split_at_checked(4)?;
    let (bytes, rest) = rest.split_at_checked(u32::from_le_bytes(len.try_into().ok()?) as usize)?;
    *from = rest;
    Some(bytes)
}

impl Index {
    fn insert(&mut self, hasher: &RandomState, id: &str, chat: &str, at: u64, len: u32) {
        let seq = self.entries.len() as u32;
        let hash = hasher.hash_one(id);
        let previous = match self.chats.get_mut(chat) {
            Some(last) => std::mem::replace(last, seq),
            None => {
                self.chats.insert(chat.into(), seq);
                NONE
            }
        };
        self.entries.push(Entry { hash, at, len, previous_in_chat: previous, state: 0 });
        let entries = &self.entries;
        self.by_id.insert_unique(hash, seq, |&s| entries[s as usize].hash);
    }

    /// Applies one frame's payload. `base` is where the payload starts in the journal.
    fn apply(&mut self, hasher: &RandomState, payload: &[u8], base: u64) -> Option<()> {
        let mut rest = payload;
        while let Some((&kind, after)) = rest.split_first() {
            rest = after;
            if kind == 0 {
                let at = base + (payload.len() - rest.len()) as u64;
                let before = rest.len();
                let id = std::str::from_utf8(take(&mut rest)?).ok()?;
                let chat = std::str::from_utf8(take(&mut rest)?).ok()?;
                take(&mut rest)?;
                self.insert(hasher, id, chat, at, (before - rest.len()) as u32);
            } else {
                let (seq, after) = rest.split_at_checked(4)?;
                let (&state, after) = after.split_first()?;
                rest = after;
                let entry = self.entries.get_mut(u32::from_le_bytes(seq.try_into().ok()?) as usize)?;
                entry.state = entry.state.max(state);
            }
        }
        Some(())
    }
}

impl Journal {
    pub fn open(dir: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let hasher = RandomState::new();
        let (mut index, mut files) = (Index::default(), Vec::new());
        let (mut at, mut sum) = (0u64, 0u32);
        let mut segment = 0;
        loop {
            let path = segment_path(dir, segment);
            if !path.exists() {
                break;
            }
            let file = OpenOptions::new().read(true).write(true).open(&path)?;
            let size = file.metadata()?.len();
            let mut bytes = vec![0u8; size as usize];
            file.read_exact_at(&mut bytes, 0)?;
            let mut offset = 0usize;
            while let Some((payload, check, good)) = frame_at(&bytes, offset, sum) {
                let after = offset + HEAD + payload.len();
                if !good {
                    // Only the very last frame can be torn. One that a good frame builds on was confirmed once.
                    if frame_at(&bytes, after, check).is_some_and(|f| f.2) {
                        return Err(io::Error::other(format!("{} is damaged at byte {offset}", path.display())));
                    }
                    break;
                }
                let base = segment * SEGMENT + (offset + HEAD) as u64;
                index.apply(&hasher, payload, base).ok_or_else(|| io::Error::other("a valid frame does not parse"))?;
                (sum, offset) = (check, after);
            }
            let next_has_data = File::open(segment_path(dir, segment + 1))
                .and_then(|f| { let mut b = [0u8; 4]; f.read_exact_at(&mut b, 0)?; Ok(b != [0; 4]) })
                .unwrap_or(false);
            if next_has_data && bytes[offset..].iter().any(|b| *b != 0) {
                return Err(io::Error::other(format!("{} is damaged at byte {offset}", path.display())));
            }
            if !next_has_data {
                // The end. Whatever a crash left behind it is wiped before anything new is written there.
                if bytes[offset..].iter().any(|b| *b != 0) || size < SEGMENT {
                    file.write_all_at(&vec![0u8; SEGMENT as usize - offset], offset as u64)?;
                    file.sync_all()?;
                }
                files.push(map(&file)?);
                at = offset as u64;
                let tail = Tail { file, segment, at, sum, frame: Vec::new(), spare: prepare(dir, segment + 1), broken: false };
                return Ok(Self { dir: dir.into(), index: index.into(), files: files.into(), tail: tail.into(), hasher });
            }
            files.push(map(&file)?);
            segment += 1;
        }
        if segment > 0 {
            return Err(io::Error::other("a journal file is missing"));
        }
        let file = prepare(dir, 0).recv().map_err(io::Error::other)??;
        files.push(map(&file)?);
        let tail = Tail { file, segment: 0, at, sum, frame: Vec::new(), spare: prepare(dir, 1), broken: false };
        Ok(Self { dir: dir.into(), index: index.into(), files: files.into(), tail: tail.into(), hasher })
    }

    /// Returns once every write in the group is on disk. All of them survive a crash, or none does.
    pub fn commit<'a>(&self, writes: impl IntoIterator<Item = Write<'a>>) -> io::Result<()> {
        let mut tail = self.tail.lock().unwrap();
        if tail.broken {
            return Err(io::Error::other("an earlier write failed, restart to recover"));
        }
        let mut frame = std::mem::take(&mut tail.frame);
        frame.clear();
        frame.extend_from_slice(&[0; HEAD]);
        for write in writes {
            match write {
                Write::Insert { id, chat, body } => {
                    frame.push(0);
                    put(&mut frame, id.as_bytes());
                    put(&mut frame, chat.as_bytes());
                    put(&mut frame, body);
                }
                Write::State { seq, state } => {
                    frame.push(1);
                    frame.extend_from_slice(&seq.to_le_bytes());
                    frame.push(state);
                }
            }
        }
        if frame.len() as u64 > SEGMENT {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "this group is larger than a journal file"));
        }
        tail.broken = true;
        let sum = crc32c::crc32c_append(tail.sum, &frame[HEAD..]);
        let len = (frame.len() - HEAD) as u32;
        frame[..4].copy_from_slice(&len.to_le_bytes());
        frame[4..HEAD].copy_from_slice(&sum.to_le_bytes());
        if tail.at + frame.len() as u64 > SEGMENT {
            let next = tail.spare.recv().map_err(io::Error::other)??;
            self.files.write().unwrap().push(map(&next)?);
            (tail.file, tail.segment, tail.at) = (next, tail.segment + 1, 0);
            tail.spare = prepare(&self.dir, tail.segment + 1);
        }
        tail.file.write_all_at(&frame, tail.at)?;
        tail.file.sync_data()?;
        let base = tail.segment * SEGMENT + tail.at + HEAD as u64;
        self.index.write().unwrap().apply(&self.hasher, &frame[HEAD..], base).expect("we wrote this frame");
        tail.at += frame.len() as u64;
        tail.sum = sum;
        tail.frame = frame;
        tail.broken = false;
        Ok(())
    }

    fn load<T>(&self, entry: Entry, f: impl FnOnce(&[u8]) -> T) -> T {
        let files = self.files.read().unwrap();
        let at = (entry.at % SEGMENT) as usize;
        f(&files[(entry.at / SEGMENT) as usize][at..at + entry.len as usize])
    }

    pub fn get(&self, id: &str) -> io::Result<Option<(u8, Vec<u8>)>> {
        let hash = self.hasher.hash_one(id);
        let found = {
            let index = self.index.read().unwrap();
            index.by_id.find(hash, |&s| index.entries[s as usize].hash == hash).map(|&s| index.entries[s as usize])
        };
        let Some(entry) = found else { return Ok(None) };
        Ok(self.load(entry, |mut rest| {
            let same = take(&mut rest) == Some(id.as_bytes());
            take(&mut rest);
            same.then(|| take(&mut rest)).flatten().map(|b| (entry.state, b.to_vec()))
        }))
    }

    /// Newest first.
    pub fn page(&self, chat: &str, limit: usize) -> io::Result<Vec<(u8, Vec<u8>)>> {
        let mut found = Vec::with_capacity(limit);
        {
            let index = self.index.read().unwrap();
            let mut next = index.chats.get(chat).copied().unwrap_or(NONE);
            while next != NONE && found.len() < limit {
                let entry = index.entries[next as usize];
                found.push(entry);
                next = entry.previous_in_chat;
            }
        }
        let body = |mut rest: &[u8]| {
            take(&mut rest);
            take(&mut rest);
            take(&mut rest).unwrap_or_default().to_vec()
        };
        Ok(found.into_iter().map(|e| (e.state, self.load(e, body))).collect())
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.index.read().unwrap().entries.len()
    }
}

impl Drop for Journal {
    /// Waits for the next file, so nobody finds a half-made one while it is still being written.
    fn drop(&mut self) {
        let _ = self.tail.get_mut().map(|t| t.spare.recv());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rng(seed: &mut u64) -> u64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed
    }

    /// The power fails during a write: any subset of its 512-byte sectors reached the disk. Every group that was
    /// confirmed before must be there, and the broken one must be all there or not at all, also after writing on.
    #[test]
    fn a_power_cut_keeps_every_confirmed_group_and_no_half_group() {
        let mut seed = 0x9E37_79B9_7F4A_7C15;
        for round in 0..60 {
            let dir = std::env::temp_dir().join(format!("journal-test-{}-{round}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let confirmed = 1 + rng(&mut seed) % 20;
            let group = 1 + rng(&mut seed) % 40;
            let write = |j: &Journal, g: u64| {
                let ids: Vec<String> = (0..group).map(|n| format!("g{g}n{n}")).collect();
                j.commit(ids.iter().map(|id| Write::Insert { id, chat: "c", body: &[b'x'; 90] })).unwrap();
            };
            let (before, after) = {
                let j = Journal::open(&dir).unwrap();
                (0..confirmed).for_each(|g| write(&j, g));
                let before = std::fs::read(segment_path(&dir, 0)).unwrap();
                write(&j, confirmed);
                (before, std::fs::read(segment_path(&dir, 0)).unwrap())
            };
            let mut disk = before.clone();
            for (sector, new) in disk.chunks_mut(512).zip(after.chunks(512)) {
                if sector != new && rng(&mut seed) % 2 == 0 {
                    sector.copy_from_slice(new);
                }
            }
            let whole = disk == after;
            std::fs::write(segment_path(&dir, 0), &disk).unwrap();
            let expected = (confirmed + u64::from(whole)) * group;
            {
                let j = Journal::open(&dir).unwrap();
                assert_eq!(j.len() as u64, expected, "round {round}");
                write(&j, 1000);
            }
            let j = Journal::open(&dir).unwrap();
            assert_eq!(j.len() as u64, expected + group);
            assert!(j.get("g1000n0").unwrap().is_some());
            drop(j);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn files_follow_each_other_and_damage_is_reported_not_wiped() {
        let dir = std::env::temp_dir().join(format!("journal-roll-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let fill = |from: u32, to: u32| {
            let j = Journal::open(&dir).unwrap();
            for n in from..to {
                j.commit([Write::Insert { id: &format!("m{n}"), chat: "c", body: &[b'y'; 9000] }]).unwrap();
                j.commit([Write::State { seq: n, state: 3 }]).unwrap();
            }
        };
        fill(0, 300);
        fill(300, 350);
        assert!(segment_path(&dir, 2).exists());
        let j = Journal::open(&dir).unwrap();
        assert!((0..350).all(|n| j.get(&format!("m{n}")).unwrap().unwrap().0 == 3));
        assert_eq!(j.page("c", 500).unwrap().len(), 350);
        drop(j);
        for file in [0, 3] {
            let path = segment_path(&dir, file);
            let good = std::fs::read(&path).unwrap();
            let mut bad = good.clone();
            bad[5000] ^= 1;
            std::fs::write(&path, &bad).unwrap();
            assert!(Journal::open(&dir).is_err(), "file {file}");
            assert_eq!(std::fs::read(&path).unwrap(), bad, "the damaged file is left alone");
            std::fs::write(&path, &good).unwrap();
        }
        assert_eq!(Journal::open(&dir).unwrap().len(), 350);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
