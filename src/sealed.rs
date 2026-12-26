//! A file that only its password opens, in the format of `age` (age-encryption.org/v1), so that program opens it too.

use std::io::{BufRead, Error, ErrorKind, Read, Result, Write};

use aws_lc_rs::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

const CHUNK: usize = 64 * 1024;
const TAG: usize = 16;
const FIRST: &str = "age-encryption.org/v1";
/// The work to try one password: 128 MB of memory and about a third of a second.
pub const WORK: u8 = 17;
/// More than this is a file made to exhaust the memory.
const MOST_WORK: u8 = 22;

fn wrong(text: &str) -> Error {
    Error::new(ErrorKind::InvalidData, text)
}

fn mac(key: &[u8], parts: &[&[u8]]) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("any length is a key");
    parts.iter().for_each(|part| mac.update(part));
    mac
}

fn sum(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    mac(key, parts).finalize().into_bytes().into()
}

/// HKDF for the one block that is needed here.
fn derived(secret: &[u8], salt: &[u8], what: &[u8]) -> [u8; 32] {
    sum(&sum(salt, &[secret]), &[what, &[1]])
}

fn from_password(password: &str, salt: &[u8], work: u8) -> Result<LessSafeKey> {
    let salt = [b"age-encryption.org/v1/scrypt", salt].concat();
    let how = scrypt::Params::new(work, 8, 1).map_err(|_| wrong("The work factor of this file is not possible."))?;
    let mut key = [0; 32];
    scrypt::scrypt(password.as_bytes(), &salt, &how, &mut key).expect("32 bytes is a possible length");
    Ok(cipher(&key))
}

fn cipher(key: &[u8; 32]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, key).expect("32 bytes is a key"))
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    aws_lc_rs::rand::fill(&mut bytes).expect("the system has random numbers");
    bytes
}

/// The number of the chunk, and whether it is the last one.
fn nonce(n: u64, last: bool) -> Nonce {
    let mut bytes = [0; 12];
    bytes[3..11].copy_from_slice(&n.to_be_bytes());
    bytes[11] = u8::from(last);
    Nonce::assume_unique_for_key(bytes)
}

/// Seals everything written to it. Without `finish` the file is not complete, and `Opened` says so.
pub struct Sealer<W: Write> {
    to: W,
    key: LessSafeKey,
    n: u64,
    chunk: Vec<u8>,
}

impl<W: Write> Sealer<W> {
    pub fn new(mut to: W, password: &str, work: u8) -> Result<Self> {
        let (file_key, salt, start) = (random::<16>(), random::<16>(), random::<16>());
        let mut wrapped = file_key.to_vec();
        from_password(password, &salt, work)?
            .seal_in_place_append_tag(Nonce::assume_unique_for_key([0; 12]), Aad::empty(), &mut wrapped)
            .expect("a short text can be sealed");
        let (salt, wrapped) = (STANDARD_NO_PAD.encode(salt), STANDARD_NO_PAD.encode(wrapped));
        let head = format!("{FIRST}\n-> scrypt {salt} {work}\n{wrapped}\n---");
        let proof = sum(&derived(&file_key, &[], b"header"), &[head.as_bytes()]);
        writeln!(to, "{head} {}", STANDARD_NO_PAD.encode(proof))?;
        to.write_all(&start)?;
        let key = cipher(&derived(&file_key, &start, b"payload"));
        Ok(Self { to, key, n: 0, chunk: Vec::with_capacity(CHUNK + TAG) })
    }

    fn seal(&mut self, last: bool) -> Result<()> {
        self.key
            .seal_in_place_append_tag(nonce(self.n, last), Aad::empty(), &mut self.chunk)
            .map_err(|_| wrong("A part could not be sealed."))?;
        self.to.write_all(&self.chunk)?;
        self.chunk.clear();
        self.n += 1;
        Ok(())
    }

    pub fn finish(mut self) -> Result<W> {
        self.seal(true)?;
        Ok(self.to)
    }
}

impl<W: Write> Write for Sealer<W> {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        // A full chunk waits for more, because the last one is marked as such.
        if self.chunk.len() == CHUNK && !bytes.is_empty() {
            self.seal(false)?;
        }
        let taken = bytes.len().min(CHUNK - self.chunk.len());
        self.chunk.extend_from_slice(&bytes[..taken]);
        Ok(taken)
    }

    fn flush(&mut self) -> Result<()> {
        self.to.flush()
    }
}

/// Reads what `Sealer` or `age --passphrase` wrote.
pub struct Opened<R: BufRead> {
    from: R,
    key: LessSafeKey,
    n: u64,
    chunk: Vec<u8>,
    at: usize,
    over: bool,
}

impl<R: BufRead> std::fmt::Debug for Opened<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Opened")
    }
}

impl<R: BufRead> Opened<R> {
    pub fn new(mut from: R, password: &str) -> Result<Self> {
        let mut line = || -> Result<String> {
            let mut text = Vec::new();
            (&mut from).take(200).read_until(b'\n', &mut text)?;
            let text = String::from_utf8(text).ok().and_then(|t| t.strip_suffix('\n').map(str::to_owned));
            text.ok_or_else(|| wrong("This is not a backup of Wigwag."))
        };
        if line()? != FIRST {
            return Err(wrong("This is not a backup of Wigwag."));
        }
        let (stanza, wrapped, end) = (line()?, line()?, line()?);
        let other =
            || wrong("This file is not locked with a password. Open it with the program age and its key first.");
        let (salt, work) = stanza.strip_prefix("-> scrypt ").and_then(|s| s.split_once(' ')).ok_or_else(other)?;
        let work = work.parse().ok().filter(|w| (1..=MOST_WORK).contains(w)).ok_or_else(other)?;
        let bytes = |text: &str| STANDARD_NO_PAD.decode(text).map_err(|_| wrong("The start of this file is damaged."));
        let proof = bytes(end.strip_prefix("--- ").ok_or_else(other)?)?;
        let (salt, mut sealed) = (bytes(salt)?, bytes(&wrapped)?);
        let file_key = from_password(password, &salt, work)?
            .open_in_place(Nonce::assume_unique_for_key([0; 12]), Aad::empty(), &mut sealed)
            .map_err(|_| Error::new(ErrorKind::PermissionDenied, "The password is wrong."))?;
        let head = format!("{FIRST}\n{stanza}\n{wrapped}\n---");
        mac(&derived(file_key, &[], b"header"), &[head.as_bytes()])
            .verify_slice(&proof)
            .map_err(|_| wrong("The start of this file is damaged."))?;
        let mut start = [0; 16];
        from.read_exact(&mut start)?;
        let key = cipher(&derived(file_key, &start, b"payload"));
        Ok(Self { from, key, n: 0, chunk: Vec::with_capacity(CHUNK + TAG), at: 0, over: false })
    }

    fn next(&mut self) -> Result<()> {
        self.chunk.clear();
        self.at = 0;
        (&mut self.from).take((CHUNK + TAG) as u64).read_to_end(&mut self.chunk)?;
        let last = self.from.fill_buf()?.is_empty();
        let damaged = || wrong("The file is damaged, or its end is missing.");
        let open = self.key.open_in_place(nonce(self.n, last), Aad::empty(), &mut self.chunk);
        let size = open.map_err(|_| damaged())?.len();
        if size == 0 && self.n > 0 {
            return Err(damaged());
        }
        self.chunk.truncate(size);
        (self.n, self.over) = (self.n + 1, last);
        Ok(())
    }
}

impl<R: BufRead> Read for Opened<R> {
    fn read(&mut self, into: &mut [u8]) -> Result<usize> {
        if self.at == self.chunk.len() && !self.over {
            self.next()?;
        }
        let size = into.len().min(self.chunk.len() - self.at);
        into[..size].copy_from_slice(&self.chunk[self.at..self.at + size]);
        self.at += size;
        Ok(size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sealed(text: &[u8], password: &str) -> Vec<u8> {
        let mut to = Sealer::new(Vec::new(), password, 4).unwrap();
        to.write_all(text).unwrap();
        to.finish().unwrap()
    }

    fn opened(file: &[u8], password: &str) -> Result<Vec<u8>> {
        let mut text = Vec::new();
        Opened::new(file, password)?.read_to_end(&mut text)?;
        Ok(text)
    }

    #[test]
    fn what_is_sealed_opens_with_its_password_only() {
        // Around the size of a chunk is where a mistake would be.
        for size in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 2 * CHUNK, 3 * CHUNK + 7] {
            let text: Vec<u8> = (0..size).map(|n| (n % 251) as u8).collect();
            let file = sealed(&text, "one of my passwords");
            assert!(opened(&file, "one of my passwords").unwrap() == text, "{size} bytes");
            assert_eq!(opened(&file, "another").unwrap_err().kind(), ErrorKind::PermissionDenied);
        }
    }

    #[test]
    fn a_file_that_was_cut_or_changed_does_not_open() {
        let file = sealed(&vec![7; 2 * CHUNK + 5], "secret");
        for end in [0, 10, 60, 150, file.len() - 21, file.len() - 1, file.len() - 21 - CHUNK - TAG] {
            assert!(opened(&file[..end], "secret").is_err(), "cut at {end}");
        }
        for at in [30, 70, 130, 170, 5000, file.len() - 1] {
            let mut changed = file.clone();
            changed[at] ^= 1;
            assert!(opened(&changed, "secret").is_err(), "changed at {at}");
        }
        assert!(opened(b"SQLite format 3\0", "secret").unwrap_err().to_string().contains("not a backup"));
    }

    /// Made with `age --passphrase` 1.1.1.
    #[test]
    fn a_file_of_the_program_age_opens_here() {
        let file = include_bytes!("../tests/backup/age-1.1.1.age");
        assert_eq!(opened(file, "made with the program age").unwrap(), b"Two people and one password.\n");
    }
}
