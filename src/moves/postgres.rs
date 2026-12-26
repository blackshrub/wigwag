//! Reads tables of a PostgreSQL server, for gateways that keep their numbers there.
//!
//! It asks in one transaction that may only read, so every table is from the same moment and nothing there changes.

use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use hmac::{Hmac, KeyInit, Mac};
use md5::Md5;
use percent_encoding::percent_decode_str;
use rusqlite::types::Value;
use sha2::{Digest, Sha256};
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::{ClientConnection, StreamOwned};

use crate::tls;

/// Where a database is and who may open it.
#[derive(Clone, PartialEq)]
pub struct Address {
    pub host: String,
    pub port: u16,
    user: String,
    password: Option<String>,
    database: String,
    tls: Tls,
    /// A file with the certificates to trust, in place of the ones of the system.
    roots: Option<String>,
    /// Settings for the connection, such as `-csearch_path=gowa`.
    options: Option<String>,
}

/// How much the connection is protected, with the names PostgreSQL gives it.
#[derive(Clone, Copy, PartialEq)]
enum Tls {
    Disable,
    Prefer,
    Require,
    Verify,
}

/// Never with the password, because this text ends up on screens and in logs.
impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "postgres://{}@{}:{}/{}", self.user, self.host, self.port, self.database)
    }
}

impl fmt::Debug for Address {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{self}")
    }
}

impl Address {
    pub fn is(text: &str) -> bool {
        text.starts_with("postgres://") || text.starts_with("postgresql://")
    }

    /// Reads `postgres://user:password@host:port/database`.
    pub fn parse(text: &str) -> Result<Self> {
        let wrong = "write the address as postgres://user:password@host:5432/database";
        let (_, rest) = text.split_once("://").filter(|_| Self::is(text)).context(wrong)?;
        let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
        // The last one, because people forget to encode an @ in a password.
        let (who, place) = rest.rsplit_once('@').unwrap_or(("", rest));
        let (user, password) = who.split_once(':').map_or((who, None), |(user, password)| (user, Some(password)));
        let (host, database) = place.split_once('/').unwrap_or((place, ""));
        let host = host.split(',').next().unwrap_or_default();
        let (host, port) = match host.rsplit_once(':').filter(|(_, port)| !port.ends_with(']')) {
            Some((host, port)) => (host, port.parse().context(wrong)?),
            None => (host, 5432),
        };
        let plain = |t: &str| percent_decode_str(t).decode_utf8().map(|t| t.into_owned()).context(wrong);
        let mut address = Self::new(
            plain(host.trim_matches(['[', ']']))?,
            port,
            plain(user)?,
            password.map(plain).transpose()?,
            plain(database)?,
        );
        for (name, value) in serde_urlencoded::from_str::<Vec<(String, String)>>(query).context(wrong)? {
            match name.as_str() {
                "sslmode" => address = address.protected(&value),
                "sslrootcert" => address.roots = Some(value).filter(|v| v != "system"),
                "host" => address.host = value,
                "user" => address.user = value,
                "password" => address.password = Some(value),
                "options" => address.options = Some(value),
                "search_path" => address.options = Some(format!("-csearch_path={value}")),
                _ => {}
            }
        }
        Ok(address)
    }

    pub fn new(host: String, port: u16, user: String, password: Option<String>, database: String) -> Self {
        let or = |text: String, other: &str| if text.is_empty() { other.to_owned() } else { text };
        let user = or(user, "postgres");
        let database = or(database, &user);
        let password = password.filter(|p| !p.is_empty()).or_else(|| std::env::var("PGPASSWORD").ok());
        Self {
            host: or(host, "localhost"),
            port,
            user,
            password,
            database,
            tls: Tls::Prefer,
            roots: None,
            options: None,
        }
    }

    /// Takes the protection from its name in an address or a setting.
    pub fn protected(mut self, mode: &str) -> Self {
        self.tls = match mode {
            "disable" | "false" => Tls::Disable,
            "require" | "true" => Tls::Require,
            "verify-ca" | "verify-full" => Tls::Verify,
            _ => Tls::Prefer,
        };
        self
    }
}

trait Link: Read + Write {}
impl<T: Read + Write> Link for T {}

/// One open connection.
pub(super) struct Server {
    link: BufReader<Box<dyn Link>>,
    body: Vec<u8>,
}

/// The name of a column and the number of its type.
pub(super) type Column = (String, u32);

impl Server {
    pub fn connect(address: &Address) -> Result<Self> {
        let link = open(address).with_context(|| format!("cannot reach {address}"))?;
        let mut server = Self { link: BufReader::with_capacity(1 << 16, link), body: Vec::new() };
        server.enter(address).with_context(|| format!("{address} did not let us in"))?;
        Ok(server)
    }

    fn enter(&mut self, address: &Address) -> Result<()> {
        let mut hello = 196_608_u32.to_be_bytes().to_vec();
        let mut say = |name: &str, value: &str| hello.extend([name, "\0", value, "\0"].concat().bytes());
        say("user", &address.user);
        say("database", &address.database);
        say("client_encoding", "UTF8");
        say("application_name", "wigwag");
        address.options.iter().for_each(|o| say("options", o));
        hello.push(0);
        self.send(None, &hello)?;
        let password = || address.password.as_deref().context("it asks for a password. Put it in PGPASSWORD");
        loop {
            match self.next()? {
                b'R' => {}
                b'Z' => return Ok(()),
                _ => continue,
            }
            let (kind, rest) = self.body.split_first_chunk::<4>().context("an answer without a kind")?;
            match u32::from_be_bytes(*kind) {
                0 => {}
                3 => self.send(Some(b'p'), &[password()?.as_bytes(), b"\0"].concat())?,
                5 => {
                    let salt = rest.to_vec();
                    let first = hex::encode(Md5::digest([password()?, &address.user].concat()));
                    let second = hex::encode(Md5::digest([first.as_bytes(), &salt].concat()));
                    self.send(Some(b'p'), format!("md5{second}\0").as_bytes())?;
                }
                10 => {
                    ensure!(
                        rest.split(|b| *b == 0).any(|m| m == b"SCRAM-SHA-256"),
                        "it asks for a login we do not know"
                    );
                    self.scram(password()?)?;
                }
                _ => bail!("it asks for a login we do not know"),
            }
        }
    }

    /// Shows that we know the password without sending it, and checks that the server knows it too.
    fn scram(&mut self, password: &str) -> Result<()> {
        let nonce = [uuid::Uuid::new_v4(), uuid::Uuid::new_v4()].map(|u| u.simple().to_string()).concat();
        let first = format!("n=,r={nonce}");
        let length = (first.len() as u32 + 3).to_be_bytes();
        self.send(Some(b'p'), &[b"SCRAM-SHA-256\0", &length[..], b"n,,", first.as_bytes()].concat())?;
        let challenge = self.sasl(11)?;
        let (answer, proof) = answer(password, &first, &challenge)?;
        self.send(Some(b'p'), answer.as_bytes())?;
        ensure!(self.sasl(12)? == format!("v={proof}"), "it does not know this password itself");
        Ok(())
    }

    fn sasl(&mut self, kind: u32) -> Result<String> {
        ensure!(self.next()? == b'R', "an answer out of turn");
        let rest = self.body.strip_prefix(&kind.to_be_bytes()).context("an answer out of turn")?;
        Ok(String::from_utf8(rest.to_vec())?)
    }

    fn send(&mut self, kind: Option<u8>, body: &[u8]) -> Result<()> {
        let length = (body.len() as u32 + 4).to_be_bytes();
        let kind = kind.into_iter().collect::<Vec<_>>();
        self.link.get_mut().write_all(&[&kind, &length[..], body].concat())?;
        Ok(self.link.get_mut().flush()?)
    }

    /// Reads one message into `body` and returns its kind. An error of the server becomes ours.
    fn next(&mut self) -> Result<u8> {
        let mut head = [0; 5];
        self.link.read_exact(&mut head).context("it closed the connection")?;
        let length = u32::from_be_bytes([head[1], head[2], head[3], head[4]]);
        let length = u64::from(length.checked_sub(4).context("a message without a length")?);
        self.body.clear();
        // Not all at once, because a wrong length must not ask for a gigabyte of memory.
        let read = (&mut self.link).take(length).read_to_end(&mut self.body)?;
        ensure!(read as u64 == length, "it closed the connection");
        if head[0] == b'E' {
            let part = |kind: u8| self.body.split(|b| *b == 0).find_map(|p| p.strip_prefix(&[kind]));
            bail!("{}", String::from_utf8_lossy(part(b'M').unwrap_or(b"it reports an error")));
        }
        Ok(head[0])
    }

    /// Asks one or more questions and hands over each row. An error ends the connection, so nothing is asked after it.
    pub fn ask(
        &mut self,
        sql: &str,
        mut columns: impl FnMut(&[Column]) -> Result<()>,
        mut row: impl FnMut(Vec<Value>) -> Result<()>,
    ) -> Result<()> {
        self.send(Some(b'Q'), &[sql.as_bytes(), b"\0"].concat())?;
        let mut types = Vec::new();
        loop {
            match self.next()? {
                b'T' => {
                    let mut body = self.body.get(2..).context("a table without columns")?;
                    types.clear();
                    while !body.is_empty() {
                        let mut name = Vec::new();
                        body.read_until(0, &mut name)?;
                        name.pop();
                        // The number of its table, its place there, its type, and three facts about its form.
                        let (facts, rest) = body.split_first_chunk::<18>().context("a column without a type")?;
                        let kind = u32::from_be_bytes([facts[6], facts[7], facts[8], facts[9]]);
                        types.push((String::from_utf8(name)?, kind));
                        body = rest;
                    }
                    columns(&types)?;
                }
                b'D' => {
                    let mut body = self.body.get(2..).context("a row without values")?;
                    let mut values = Vec::with_capacity(types.len());
                    for (_, kind) in &types {
                        let (length, rest) = body.split_first_chunk::<4>().context("a row that ends early")?;
                        let length = i32::from_be_bytes(*length);
                        let (text, rest) = match usize::try_from(length) {
                            Ok(length) => rest.split_at_checked(length).context("a row that ends early")?,
                            Err(_) => (&[][..], rest),
                        };
                        values.push(if length < 0 { Value::Null } else { value(*kind, text)? });
                        body = rest;
                    }
                    row(values)?;
                }
                b'Z' => return Ok(()),
                _ => {}
            }
        }
    }

    /// The first column of every row, as text.
    pub fn list(&mut self, sql: &str) -> Result<Vec<String>> {
        let mut all = Vec::new();
        self.ask(
            sql,
            |_| Ok(()),
            |row| {
                all.extend(row.into_iter().next().and_then(|v| match v {
                    Value::Text(text) => Some(text),
                    Value::Integer(n) => Some(n.to_string()),
                    _ => None,
                }));
                Ok(())
            },
        )?;
        Ok(all)
    }
}

/// A value as SQLite keeps it, from the text PostgreSQL sends.
fn value(kind: u32, text: &[u8]) -> Result<Value> {
    if kind == 17 {
        return Ok(Value::Blob(hex::decode(text.strip_prefix(b"\\x").context("bytes in an old form")?)?));
    }
    let text = std::str::from_utf8(text)?;
    Ok(match kind {
        16 => Value::Integer((text == "t").into()),
        20 | 21 | 23 | 26 => Value::Integer(text.parse()?),
        700 | 701 => Value::Real(text.parse()?),
        _ => Value::Text(text.into()),
    })
}

/// What we answer to a challenge, and what the server has to answer to that.
fn answer(password: &str, first: &str, challenge: &str) -> Result<(String, String)> {
    let part =
        |name: &str| challenge.split(',').find_map(|p| p.strip_prefix(name)).context("a challenge we cannot read");
    let (nonce, salt, rounds) = (part("r=")?, BASE64_STANDARD.decode(part("s=")?)?, part("i=")?.parse::<u32>()?);
    ensure!(nonce.starts_with(first.rsplit("r=").next().unwrap_or_default()), "a challenge for somebody else");
    // The default is 4,096. A server that asks for a thousand times more only wants to keep us busy.
    ensure!((1..=4_000_000).contains(&rounds), "a challenge with {rounds} rounds");
    let mac = |key: &[u8], text: &[u8]| -> [u8; 32] {
        let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
        mac.update(text);
        mac.finalize().into_bytes().into()
    };
    let both = |a: [u8; 32], b: [u8; 32]| -> [u8; 32] { std::array::from_fn(|i| a[i] ^ b[i]) };
    let mut round = mac(password.as_bytes(), &[&salt[..], &[0, 0, 0, 1]].concat());
    let mut salted = round;
    for _ in 1..rounds {
        round = mac(password.as_bytes(), &round);
        salted = both(salted, round);
    }
    let last = format!("c=biws,r={nonce}");
    let all = format!("{first},{challenge},{last}");
    let client = mac(&salted, b"Client Key");
    let stored: [u8; 32] = Sha256::digest(client).into();
    let proof = both(client, mac(&stored, all.as_bytes()));
    let server = mac(&mac(&salted, b"Server Key"), all.as_bytes());
    Ok((format!("{last},p={}", BASE64_STANDARD.encode(proof)), BASE64_STANDARD.encode(server)))
}

fn open(address: &Address) -> Result<Box<dyn Link>> {
    let (long, short) = (Some(Duration::from_secs(120)), Duration::from_secs(10));
    #[cfg(unix)]
    if address.host.starts_with('/') {
        let socket = format!("{}/.s.PGSQL.{}", address.host, address.port);
        let link = std::os::unix::net::UnixStream::connect(socket)?;
        link.set_read_timeout(long)?;
        return Ok(Box::new(link));
    }
    let places: Vec<_> = (address.host.as_str(), address.port).to_socket_addrs()?.collect();
    let mut tried = places.iter().map(|place| TcpStream::connect_timeout(place, short));
    let mut link = match tried.find_map(Result::ok) {
        Some(link) => link,
        None => TcpStream::connect(&places[..])?,
    };
    link.set_read_timeout(long)?;
    link.set_nodelay(true)?;
    if address.tls == Tls::Disable {
        return Ok(Box::new(link));
    }
    link.write_all(&[8_u32.to_be_bytes(), 80_877_103_u32.to_be_bytes()].concat())?;
    let mut says = [0];
    link.read_exact(&mut says)?;
    if says != *b"S" {
        ensure!(address.tls == Tls::Prefer, "it has no TLS, and the address asks for it");
        return Ok(Box::new(link));
    }
    let config = match (address.tls, &address.roots) {
        (Tls::Verify, None) => tls::trusting(),
        (Tls::Verify, Some(file)) => {
            let read = CertificateDer::pem_file_iter(file).and_then(Iterator::collect::<Result<Vec<_>, _>>);
            tls::trusting_only(read.with_context(|| format!("read {file}"))?)
        }
        _ => tls::accepting_anything(),
    };
    let name = ServerName::try_from(address.host.clone()).context("no name for a certificate")?;
    let mut link = StreamOwned::new(ClientConnection::new(Arc::new(config), name)?, link);
    // Now, so that a certificate nobody trusts is the error a person sees.
    link.flush()?;
    Ok(Box::new(link))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_as_people_write_them() {
        let read = |text: &str| Address::parse(text).unwrap();
        let full = read("postgresql://go%40wa:p%2Fss:w@rd@db.example.com:5433/whats?sslmode=disable&search_path=gowa");
        assert_eq!(full.to_string(), "postgres://go@wa@db.example.com:5433/whats", "and never the password");
        assert_eq!(full.password.as_deref(), Some("p/ss:w@rd"));
        assert!(full.tls == Tls::Disable && full.options.as_deref() == Some("-csearch_path=gowa"));
        let short = read("postgres://gowa@db");
        assert_eq!((short.to_string().as_str(), short.port), ("postgres://gowa@db:5432/gowa", 5432));
        assert_eq!(read("postgres://[::1]:6000/x").host, "::1");
        assert_eq!(read("postgres://a:b@/x?host=/run/postgresql").host, "/run/postgresql");
        for (mode, tls) in [("verify-full", Tls::Verify), ("require", Tls::Require), ("prefer", Tls::Prefer)] {
            assert!(read(&format!("postgres://h/x?sslmode={mode}")).tls == tls, "{mode}");
        }
        for wrong in ["mysql://h/x", "postgres://h:port/x", "host=db user=x"] {
            assert!(Address::parse(wrong).is_err(), "{wrong}");
        }
    }

    /// The example of RFC 7677.
    #[test]
    fn the_password_is_proved_and_never_sent() {
        let challenge = "r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096";
        let first = "n=user,r=rOprNGfwEbeRWgbNEkqO";
        let (ours, theirs) = answer("pencil", first, challenge).unwrap();
        assert!(ours.ends_with(",p=dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ="), "{ours}");
        assert_eq!(theirs, "6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=");
        assert!(answer("pencil", "n=,r=another", challenge).is_err(), "a challenge for somebody else");
        assert!(answer("pencil", first, &challenge.replace("i=4096", "i=4000000000")).is_err());
    }

    #[test]
    fn values_keep_their_kind() {
        let read = |kind, text: &str| value(kind, text.as_bytes()).unwrap();
        assert_eq!(read(17, "\\x00ff"), Value::Blob(vec![0, 255]));
        assert_eq!((read(16, "t"), read(16, "f")), (Value::Integer(1), Value::Integer(0)));
        assert_eq!((read(20, "-5"), read(701, "0.5")), (Value::Integer(-5), Value::Real(0.5)));
        assert_eq!(read(1184, "2026-12-20 08:10:00+00"), Value::Text("2026-12-20 08:10:00+00".into()));
        assert!(value(17, b"\\000").is_err());
    }

    /// A server that sends these bytes to whoever connects.
    fn saying(bytes: Vec<u8>) -> Address {
        let door = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = door.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut link, _) = door.accept().unwrap();
            link.write_all(&bytes).unwrap();
            let _ = link.shutdown(std::net::Shutdown::Write);
            let _ = std::io::copy(&mut link, &mut std::io::sink());
        });
        Address::parse(&format!("postgres://a:b@127.0.0.1:{port}/x?sslmode=disable")).unwrap()
    }

    fn message(kind: u8, body: &[u8]) -> Vec<u8> {
        [&[kind], &(body.len() as u32 + 4).to_be_bytes()[..], body].concat()
    }

    #[test]
    fn nonsense_from_a_server_is_an_error() {
        let welcome = [message(b'R', &[0; 4]), message(b'Z', b"I")].concat();
        let refused = message(b'E', b"SFATAL\0Mno such user\0\0");
        for bytes in
            [&b""[..], b"HTTP/1.1 400 Bad Request\r\n\r\n", &[b'R', 0, 0, 0, 1], &message(b'R', &[0, 0, 0, 99])]
        {
            assert!(Server::connect(&saying(bytes.to_vec())).is_err(), "{bytes:?}");
        }
        let said = format!("{:#}", Server::connect(&saying(refused)).err().unwrap());
        assert!(said.ends_with("no such user") && !said.contains(":b@"), "{said}");
        let column = [&b"n\0"[..], &[0; 18]].concat();
        for table in [
            message(b'T', b""),
            message(b'T', b"\0\x01n"),
            [message(b'T', &[b"\0\x01", &column[..]].concat()), message(b'D', b"\0\x01\0\0\0\x09abc")].concat(),
            [message(b'T', &[b"\0\x01", &column[..]].concat()), message(b'D', b"\0\x01")].concat(),
        ] {
            let mut server = Server::connect(&saying([welcome.clone(), table].concat())).unwrap();
            assert!(server.list("SELECT 1").is_err());
        }
    }
}
