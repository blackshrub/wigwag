//! Files that are sent or received, stored once by the hash of their content.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime};

use axum::body::Bytes;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::{Stream, StreamExt};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::bucket::Bucket;
use crate::convert::kind_in;
use crate::core::ApiError;
use crate::ops::types::Media;

/// WhatsApp takes documents up to 2 GB. A gateway that fetches them for others needs a lower bound.
pub(crate) const LARGEST: u64 = 512 * 1024 * 1024;

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::new(400, "MEDIA_INVALID", message)
}

/// Addresses inside this machine or its network. A caller must not reach them through the gateway.
fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_multicast()
                || v4 == Ipv4Addr::UNSPECIFIED
                || a == 0
                || a >= 240
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && b == 0)
                || (a == 198 && (18..20).contains(&b))
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            let inner = v6.to_ipv4_mapped().or_else(|| match v6.segments() {
                // Carriers and 6to4 put an IPv4 address inside an IPv6 one.
                [0x64, 0xff9b, 0, 0, 0, 0, a, b] | [0x2002, a, b, ..] => {
                    Some(Ipv4Addr::from((u32::from(a) << 16) | u32::from(b)))
                }
                _ => None,
            });
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80
                || inner.is_some_and(|v4| is_private(v4.into()))
        }
    }
}

/// The hosts inside the own network that the owner allows by name.
type Trusted = Arc<Vec<String>>;

/// Looks names up like the system does and drops private answers, so the check and the connection use one address.
struct PublicOnly(Trusted);

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        let trusted = self.0.iter().any(|h| h.eq_ignore_ascii_case(name.as_str()));
        Box::pin(async move {
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let public: Vec<SocketAddr> = found.filter(|a| trusted || !is_private(a.ip())).collect();
            if public.is_empty() {
                return Err(format!("{} is inside a private network", name.as_str()).into());
            }
            Ok(Box::new(public.into_iter()) as Addrs)
        })
    }
}

fn allowed(url: &reqwest::Url, trusted: &Trusted) -> Result<(), String> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err("only http and https addresses work".into());
    }
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    match host.parse::<IpAddr>() {
        Ok(ip) if is_private(ip) && !trusted.iter().any(|h| h == host) => {
            Err(format!("{host} is inside a private network"))
        }
        _ => Ok(()),
    }
}

/// An HTTP client for addresses that callers choose.
fn outside(trusted: &Trusted) -> reqwest::Client {
    let known = trusted.clone();
    let hops = reqwest::redirect::Policy::custom(move |hop| match allowed(hop.url(), &known) {
        _ if hop.previous().len() > 5 => hop.error("too many redirects"),
        Ok(()) => hop.follow(),
        Err(why) => hop.error(why),
    });
    crate::tls::client(crate::tls::trusting())
        .dns_resolver(Arc::new(PublicOnly(trusted.clone())))
        .redirect(hops)
        .no_proxy()
        // Some hosts refuse a program that does not say its name.
        .user_agent(concat!("Wigwag/", env!("CARGO_PKG_VERSION"), " (+https://wigwag.tesarg.com)"))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(300))
        .build()
        .expect("the HTTP client starts")
}

/// The type of a file from its first bytes, because names and headers are often wrong.
pub fn kind_of(head: &[u8]) -> Option<&'static str> {
    let at = |offset: usize, magic: &[u8]| head.get(offset..offset + magic.len()) == Some(magic);
    Some(match head {
        _ if at(0, b"\xff\xd8\xff") => "image/jpeg",
        _ if at(0, b"\x89PNG") => "image/png",
        _ if at(0, b"GIF8") => "image/gif",
        _ if at(0, b"RIFF") && at(8, b"WEBP") => "image/webp",
        _ if at(0, b"RIFF") && at(8, b"WAVE") => "audio/wav",
        _ if at(0, b"OggS") => "audio/ogg; codecs=opus",
        _ if at(0, b"ID3") => "audio/mpeg",
        _ if at(0, b"\xff") && head.get(1).is_some_and(|b| b & 0xe6 == 0xe2) => "audio/mpeg",
        _ if at(0, b"\xff\xf1") || at(0, b"\xff\xf9") => "audio/aac",
        _ if at(0, b"#!AMR") => "audio/amr",
        _ if at(0, b"fLaC") => "audio/flac",
        _ if at(4, b"ftypM4A") => "audio/mp4",
        _ if at(4, b"ftypqt") => "video/quicktime",
        _ if at(4, b"ftyp3g") => "video/3gpp",
        _ if at(4, b"ftyp") => "video/mp4",
        _ if at(0, b"\x1aE\xdf\xa3") => "video/webm",
        _ if at(0, b"%PDF") => "application/pdf",
        _ if at(0, b"PK\x03\x04") => "application/zip",
        _ => return None,
    })
}

pub struct MediaStore {
    folder: PathBuf,
    /// Made for the first file that comes from a link.
    http: OnceLock<reqwest::Client>,
    /// For the files of a connected program, which may be next to this one.
    home: OnceLock<reqwest::Client>,
    trusted: Trusted,
    /// What web pages said about themselves.
    pub(crate) pages: crate::preview::Pages,
    /// Where files stay when they are not kept on this disk.
    pub bucket: Option<Arc<Bucket>>,
}

impl MediaStore {
    /// Files are never fetched from inside the own network, except from the hosts named in `trusted`.
    pub fn open(folder: PathBuf, trusted: Vec<String>, bucket: Option<Bucket>) -> anyhow::Result<Self> {
        std::fs::create_dir_all(&folder)?;
        let trusted = Arc::new(trusted);
        let (http, home, pages) = Default::default();
        Ok(Self { folder, http, home, trusted, pages, bucket: bucket.map(Arc::new) })
    }

    fn http(&self) -> &reqwest::Client {
        self.http.get_or_init(|| outside(&self.trusted))
    }

    pub fn path(&self, id: &str) -> Option<PathBuf> {
        is_id(id).then(|| place(&self.folder, id))
    }

    /// The file on this disk, brought from the bucket when it is only there. Nothing means that there is no such file.
    pub async fn here(&self, id: &str) -> Result<Option<PathBuf>, ApiError> {
        let Some(path) = self.path(id) else { return Ok(None) };
        let used = tokio::fs::metadata(&path).await.and_then(|m| m.modified()).ok();
        let Some(bucket) = &self.bucket else { return Ok(used.map(|_| path)) };
        if let Some(used) = used {
            // The copy leaves a day after its last use, and it must not leave now.
            if used.elapsed().is_ok_and(|age| age > Duration::from_secs(3600)) {
                touch(&path);
            }
            return Ok(Some(path));
        }
        if !bucket.has(id).await? {
            return Ok(None);
        }
        let failed = |e: anyhow::Error| {
            ApiError::new(
                502,
                "BUCKET_UNREACHABLE",
                format!("The file did not come: {}.", format!("{e:#}").trim_end_matches('.')),
            )
        };
        let Some(answer) = bucket.get(id).await.map_err(failed)? else { return Ok(None) };
        let pieces = answer.bytes_stream().map(|piece| piece.map_err(|e| failed(e.into())));
        let got = self.receive(pieces).await?;
        if got != id {
            self.remove(&got).await?;
            return Err(failed(anyhow::anyhow!("the bucket holds something else under its name")));
        }
        Ok(Some(path))
    }

    /// Removes a file for good, here and in the bucket. True when it was on this disk.
    pub async fn remove(&self, id: &str) -> Result<bool, ApiError> {
        let Some(path) = self.path(id) else { return Ok(false) };
        if let Some(bucket) = &self.bucket {
            bucket.forget(id).await?;
        }
        Ok(tokio::fs::remove_file(path).await.is_ok())
    }

    /// Removes the files that nobody used since `before` and nothing needs. Returns how many.
    pub async fn remove_unused(&self, before: SystemTime, needed: HashSet<String>) -> anyhow::Result<usize> {
        let (folder, needed) = (self.folder.clone(), Arc::new(needed));
        let still = needed.clone();
        let gone = tokio::task::spawn_blocking(move || unused_since(&folder, before, &still)).await??;
        let Some(bucket) = &self.bucket else { return Ok(gone) };
        let before = before.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        bucket.forget_unused(before, Arc::unwrap_or_clone(needed)).await
    }

    pub async fn put(&self, bytes: &[u8]) -> Result<String, ApiError> {
        let id = hex::encode(Sha256::digest(bytes));
        let part = self.part();
        let written = tokio::fs::write(&part, bytes).await;
        self.keep(part, written.map(|()| id)).await
    }

    pub fn part(&self) -> PathBuf {
        self.folder.join(format!("{}.part", uuid::Uuid::new_v4().simple()))
    }

    /// Takes over a file that was written next to the stored ones.
    pub async fn adopt(&self, part: PathBuf) -> Result<String, ApiError> {
        let from = part.clone();
        let hashed = tokio::task::spawn_blocking(move || {
            let (mut hash, mut file) = (Sha256::new(), std::fs::File::open(from)?);
            let mut piece = vec![0u8; 256 * 1024];
            loop {
                match std::io::Read::read(&mut file, &mut piece)? {
                    0 => break,
                    read => hash.update(&piece[..read]),
                }
            }
            Ok(hex::encode(hash.finalize()))
        });
        let hashed = hashed.await.map_err(anyhow::Error::from)?;
        self.keep(part, hashed).await
    }

    /// A file appears under its hash only when it is complete.
    async fn keep(&self, part: PathBuf, hashed: std::io::Result<String>) -> Result<String, ApiError> {
        let moved = async {
            let id = hashed?;
            let path = self.path(&id).unwrap_or_default();
            tokio::fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).await?;
            tokio::fs::rename(&part, &path).await?;
            Ok::<_, std::io::Error>(id)
        };
        let result = moved.await;
        if let (Ok(id), Some(bucket)) = (&result, &self.bucket) {
            bucket.arrived(id);
        }
        if result.is_err() {
            let _ = tokio::fs::remove_file(&part).await;
        }
        result.map_err(|e| anyhow::Error::from(e).context("could not store a file").into())
    }

    async fn fetch(&self, url: &str) -> Result<String, ApiError> {
        let url: reqwest::Url = url.parse().map_err(|_| bad(format!("\"{url}\" is not a web address.")))?;
        allowed(&url, &self.trusted).map_err(|why| bad(format!("This file cannot be fetched: {why}.")))?;
        let host = url.host_str().unwrap_or_default().to_owned();
        let unreachable = |e: reqwest::Error| {
            let mut why: &dyn std::error::Error = &e;
            while let Some(inner) = why.source() {
                why = inner;
            }
            ApiError::new(422, "MEDIA_UNREACHABLE", format!("The file could not be fetched from {host}: {why}."))
        };
        let answer = self.http().get(url).send().await.and_then(|r| r.error_for_status()).map_err(&unreachable)?;
        self.receive(answer.bytes_stream().map(|piece| piece.map_err(&unreachable))).await
    }

    /// A file of a program that the owner connected. That program may be inside the own network, other hosts may not.
    pub async fn fetch_from(&self, program: &str, url: &str) -> Result<String, ApiError> {
        let home: reqwest::Url = program.parse().map_err(|_| bad(format!("\"{program}\" is not a web address.")))?;
        let mut next: reqwest::Url = url.parse().map_err(|_| bad("This file has no web address."))?;
        // Its own files are reached the way the program is, whatever name it gives itself to the world.
        let homeward = |url: &mut reqwest::Url| {
            if url.path().starts_with("/rails/active_storage/") {
                let (path, query) = (url.path().to_owned(), url.query().map(str::to_owned));
                *url = home.clone();
                url.set_path(&path);
                url.set_query(query.as_deref());
            }
        };
        let unreachable = |e: reqwest::Error| {
            let why = crate::webhook::cause(&e);
            ApiError::new(502, "MEDIA_UNREACHABLE", format!("The file could not be fetched. {why}"))
        };
        for _ in 0..5 {
            homeward(&mut next);
            if next.origin() != home.origin() {
                return self.fetch(next.as_str()).await;
            }
            let answer = self.home().get(next.clone()).send().await.map_err(&unreachable)?;
            let to = answer.headers().get("location").and_then(|v| v.to_str().ok()).and_then(|to| next.join(to).ok());
            match to.filter(|_| answer.status().is_redirection()) {
                Some(to) => next = to,
                None => {
                    let answer = answer.error_for_status().map_err(&unreachable)?;
                    return self.receive(answer.bytes_stream().map(|piece| piece.map_err(&unreachable))).await;
                }
            }
        }
        Err(bad("The file could not be fetched: too many redirects."))
    }

    fn home(&self) -> &reqwest::Client {
        self.home.get_or_init(|| {
            crate::tls::client(crate::tls::trusting())
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(300))
                .build()
                .expect("the HTTP client starts")
        })
    }

    /// Writes a file to disk while it arrives.
    pub async fn receive(&self, body: impl Stream<Item = Result<Bytes, ApiError>>) -> Result<String, ApiError> {
        let mut body = std::pin::pin!(body);
        let part = self.part();
        let mut file = tokio::fs::File::create(&part).await.map_err(anyhow::Error::from)?;
        let (mut hash, mut size) = (Sha256::new(), 0u64);
        while let Some(piece) = body.next().await {
            let problem = match piece {
                Err(e) => Some(e),
                Ok(piece) => {
                    size += piece.len() as u64;
                    hash.update(&piece);
                    let full = file.write_all(&piece).await.err().map(|e| anyhow::Error::from(e).into());
                    full.or((size > LARGEST)
                        .then(|| ApiError::new(413, "MEDIA_TOO_LARGE", "The file is larger than 512 MB.")))
                }
            };
            if let Some(problem) = problem {
                let _ = tokio::fs::remove_file(&part).await;
                return Err(problem);
            }
        }
        let flushed = file.flush().await;
        self.keep(part, flushed.map(|()| hex::encode(hash.finalize()))).await
    }

    /// A web page up to the end of its head, for its title and picture.
    pub async fn page(&self, url: &str) -> Result<(reqwest::Url, String), ApiError> {
        let address: reqwest::Url = url.parse().map_err(|_| bad(format!("\"{url}\" is not a web address.")))?;
        allowed(&address, &self.trusted).map_err(|why| bad(format!("This page cannot be read: {why}.")))?;
        let unread = |_| ApiError::new(422, "PAGE_UNREACHABLE", "The page could not be read.");
        // YouTube, Shopee, X and TikTok describe a page only to programs they know. A preview for WhatsApp is one.
        let ask = self.http().get(address).header("user-agent", "WhatsApp/2.23.20.0 Wigwag");
        let answer = ask.send().await.and_then(|r| r.error_for_status()).map_err(unread)?;
        let at = answer.url().clone();
        let mut body = answer.bytes_stream();
        let mut text: Vec<u8> = Vec::new();
        let (mut titled, mut ended) = (false, false);
        while let Some(piece) = body.next().await {
            let from = text.len().saturating_sub(16);
            text.extend_from_slice(&piece.map_err(unread)?);
            let has = |word: &[u8]| text[from..].windows(word.len()).any(|w| w.eq_ignore_ascii_case(word));
            (titled, ended) = (titled || has(b"og:title"), ended || has(b"</head"));
            // Some pages describe themselves only after the head.
            if (titled && ended) || text.len() > 2 << 20 {
                break;
            }
        }
        // An old page that is not UTF-8 is nearly always Latin.
        let text = String::from_utf8(text).unwrap_or_else(|e| match e.utf8_error().error_len() {
            None => String::from_utf8_lossy(e.as_bytes()).into_owned(),
            Some(_) => e.as_bytes().iter().map(|b| char::from(*b)).collect(),
        });
        Ok((at, text))
    }

    /// Brings the file of a request here and fills in its id, place and type.
    pub async fn fill(&self, media: &mut Media) -> Result<(), ApiError> {
        media.facts = None;
        let id = match (media.url.take(), media.base64.take(), media.id.take()) {
            (None, None, Some(id)) => id,
            (Some(url), None, None) => {
                if media.name.is_none() {
                    let last = url.split(['?', '#']).next().unwrap_or_default().rsplit('/').next().unwrap_or_default();
                    media.name = Some(last.to_owned()).filter(|n| n.contains('.'));
                }
                self.fetch(&url).await?
            }
            (None, Some(text), None) => {
                // A data URL carries its type in front of the comma.
                let text = text.rsplit_once(',').map_or(text.as_str(), |(_, data)| data);
                let bytes = STANDARD.decode(text.trim()).map_err(|_| bad("base64: the text is not valid base64."))?;
                self.put(&bytes).await?
            }
            _ => return Err(bad("Give the file as one of url, base64 or id.")),
        };
        let gone = || ApiError::new(404, "MEDIA_NOT_FOUND", "There is no file with this id. Upload it again.");
        let path = self.here(&id).await?.ok_or_else(gone)?;
        // A file in use counts as new, so the cleaning lets it stay.
        touch(&path);
        if media.mime.is_none() {
            let named = || media.name.as_deref().and_then(by_name);
            media.mime = Some(kind(&path).await?.or_else(named).unwrap_or("application/octet-stream").into());
        }
        media.id = Some(id);
        media.file = Some(path);
        Ok(())
    }
}

/// Other names in the folder are notes about a file, or files that are still arriving.
pub fn is_id(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Two letters of the hash as a folder keeps every folder small.
pub fn place(folder: &Path, id: &str) -> PathBuf {
    folder.join(&id[..2]).join(id)
}

fn touch(path: &Path) {
    let _ = std::fs::File::open(path).and_then(|f| f.set_modified(SystemTime::now()));
}

pub async fn kind(path: &Path) -> anyhow::Result<Option<&'static str>> {
    let mut head = [0u8; 64];
    let mut file = tokio::fs::File::open(path).await?;
    let read = tokio::io::AsyncReadExt::read(&mut file, &mut head).await?;
    Ok(kind_in(&head[..read]))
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

/// Text says nothing about its kind inside, so its name decides.
fn by_name(name: &str) -> Option<&'static str> {
    Some(match name.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "txt" | "log" => "text/plain",
        "csv" => "text/csv",
        "md" => "text/markdown",
        "html" | "htm" => "text/html",
        "json" => "application/json",
        "xml" => "application/xml",
        "vcf" => "text/vcard",
        "ics" => "text/calendar",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_inside_a_network_are_private() {
        for ip in [
            "127.0.0.1",
            "10.0.0.8",
            "169.254.169.254",
            "100.64.0.1",
            "::1",
            "fd00::1",
            "::ffff:10.0.0.1",
            "64:ff9b::a00:1",
            "2002:a00:1::",
            "0.0.0.0",
        ] {
            assert!(is_private(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "2606:4700::1111", "100.128.0.1", "64:ff9b::101:101"] {
            assert!(!is_private(ip.parse().unwrap()), "{ip}");
        }
    }

    #[tokio::test]
    async fn a_file_is_kept_once_and_private_addresses_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = MediaStore::open(dir.path().join("media"), Vec::new(), None).unwrap();
        let mut first = Media { base64: Some("data:image/png;base64,iVBORw0KGgo=".into()), ..Media::default() };
        store.fill(&mut first).await.unwrap();
        assert_eq!(first.mime.as_deref(), Some("image/png"));
        let name = Some("Prices.CSV".into());
        let mut text = Media { base64: Some("YSxiCg==".into()), name, ..Media::default() };
        store.fill(&mut text).await.unwrap();
        assert_eq!(text.mime.as_deref(), Some("text/csv"));
        let mut again = Media { id: first.id.clone(), ..Media::default() };
        store.fill(&mut again).await.unwrap();
        assert_eq!(again.file, first.file);
        for url in ["http://127.0.0.1:9/a.png", "http://localhost:9/a.png", "http://[::1]/a.png", "file:///etc/passwd"]
        {
            let mut media = Media { url: Some(url.into()), ..Media::default() };
            let refused = store.fill(&mut media).await.unwrap_err();
            assert!(
                refused.message.contains("private") || refused.message.contains("only http"),
                "{url}: {}",
                refused.message
            );
        }
        let mut climbing = Media { id: Some("../../wigwag.db".into()), ..Media::default() };
        assert_eq!(store.fill(&mut climbing).await.unwrap_err().code, "MEDIA_NOT_FOUND");
    }
}
