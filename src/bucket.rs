//! Keeps files in a bucket of Amazon S3, or of a server that speaks its language, such as MinIO, R2 or SeaweedFS.
//!
//! A file is on the disk first and goes to the bucket right after that. The copy on the disk leaves a day after its last use
//! and comes back when somebody asks for it. So a bucket that does not answer holds up no message and loses no file.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, stream};
use hmac::{Hmac, KeyInit, Mac};
use reqwest::{Method, Response, StatusCode, Url};
use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::sync::Notify;

use crate::core::now;
use crate::media;
use crate::store::Store;

/// Which files the bucket has. One with `gone` still has to be removed there.
pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS bucket_files (
    id TEXT PRIMARY KEY,
    used_at INTEGER NOT NULL,
    gone INTEGER NOT NULL DEFAULT 0
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS bucket_gone ON bucket_files (id) WHERE gone = 1;
";

/// How long the disk keeps a copy of a file nobody asked for again.
const COPY_STAYS: Duration = Duration::from_secs(86_400);

/// Where the bucket is and who may use it.
#[derive(Clone, Default)]
pub struct Place {
    pub bucket: String,
    /// The address of the server. None means Amazon.
    pub endpoint: Option<String>,
    pub region: Option<String>,
    /// In front of the name of every file.
    pub prefix: String,
    pub key_id: String,
    pub secret: String,
}

/// Never with the secret, because this text ends up in logs.
impl std::fmt::Debug for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "the bucket {}", self.bucket)
    }
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct BucketMetrics {
    /// Files that are only on the disk so far.
    pub waiting: usize,
    /// Why the last attempt failed. Missing while all is well.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The bucket itself, reached over the network.
pub struct Remote {
    /// The bucket and the prefix, ready for the name of a file.
    base: Url,
    region: String,
    key_id: String,
    secret: String,
    client: reqwest::Client,
}

pub struct Bucket {
    remote: Remote,
    store: Store,
    folder: PathBuf,
    /// Files that came since the last round.
    fresh: Mutex<HashSet<String>>,
    wake: Arc<Notify>,
    trouble: Mutex<Option<String>>,
}

fn mac(key: &[u8], text: &str) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(text.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// The headers that prove who asks, by version 4 of Amazon's signature.
fn signature(to: &Remote, method: &str, url: &Url, hash: &str, at: jiff::Timestamp) -> [(&'static str, String); 3] {
    let time = at.strftime("%Y%m%dT%H%M%SZ").to_string();
    let day = &time[..8];
    let host = url.host_str().unwrap_or_default();
    let host = url.port().map_or(host.to_owned(), |port| format!("{host}:{port}"));
    let names = "host;x-amz-content-sha256;x-amz-date";
    let request = format!(
        "{method}\n{}\n\nhost:{host}\nx-amz-content-sha256:{hash}\nx-amz-date:{time}\n\n{names}\n{hash}",
        url.path()
    );
    let scope = format!("{day}/{}/s3/aws4_request", to.region);
    let text = format!("AWS4-HMAC-SHA256\n{time}\n{scope}\n{}", hex::encode(Sha256::digest(request)));
    let key = [day, &to.region, "s3", "aws4_request"]
        .iter()
        .fold(format!("AWS4{}", to.secret).into_bytes(), |key, part| mac(&key, part));
    let proof = hex::encode(mac(&key, &text));
    let who = format!("AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={names}, Signature={proof}", to.key_id);
    [("x-amz-content-sha256", hash.to_owned()), ("x-amz-date", time), ("authorization", who)]
}

/// What the server says about a refusal, in its own words.
async fn refusal(answer: Response) -> anyhow::Error {
    let status = answer.status();
    let text = answer.text().await.unwrap_or_default();
    let part = |name: &str| {
        let (_, rest) = text.split_once(&format!("<{name}>"))?;
        rest.split_once("</").map(|(value, _)| value.to_owned())
    };
    match (part("Code"), part("Message")) {
        (Some(code), Some(message)) => anyhow::anyhow!("the bucket refused it: {code}, {message}"),
        (Some(code), None) => anyhow::anyhow!("the bucket refused it: {code}"),
        _ => anyhow::anyhow!("the bucket answered with {status}"),
    }
}

fn hash_of(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

impl Remote {
    pub fn open(place: &Place) -> Result<Self> {
        let plain = |t: &str| t.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c));
        let name = place.bucket.trim_matches('/');
        ensure!(!name.is_empty() && plain(name), "WIGWAG_S3_BUCKET is the name of a bucket, such as my-files");
        ensure!(plain(&place.prefix), "WIGWAG_S3_PREFIX takes letters, digits and - _ . /");
        ensure!(!place.key_id.is_empty(), "WIGWAG_S3_KEY_ID is missing");
        ensure!(!place.secret.is_empty(), "WIGWAG_S3_SECRET is missing");
        let region = place.region.clone().unwrap_or_else(|| "us-east-1".into());
        let mut base = match &place.endpoint {
            None => format!("https://{name}.s3.{region}.amazonaws.com"),
            Some(at) => {
                let at = if at.contains("://") { at.clone() } else { format!("https://{at}") };
                let at = at.trim_end_matches('/').to_owned();
                // Some servers want the bucket in the name of the host, and then it is there already.
                let there = at.split_once("://").is_some_and(|(_, host)| host.starts_with(&format!("{name}.")));
                if there { at } else { format!("{at}/{name}") }
            }
        };
        let prefix = place.prefix.trim_matches('/');
        base.push('/');
        if !prefix.is_empty() {
            base.push_str(prefix);
            base.push('/');
        }
        let base: Url = base.parse().context("WIGWAG_S3_ENDPOINT is a web address, such as https://minio:9000")?;
        let client = crate::tls::client(crate::tls::trusting())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self { base, region, key_id: place.key_id.clone(), secret: place.secret.clone(), client })
    }

    async fn ask(
        &self,
        method: Method,
        name: &str,
        hash: &str,
        body: Option<(reqwest::Body, u64, &str)>,
    ) -> Result<Response> {
        let url = self.base.join(name)?;
        let mut request = self.client.request(method.clone(), url.clone());
        for (name, value) in signature(self, method.as_str(), &url, hash, jiff::Timestamp::now()) {
            request = request.header(name, value);
        }
        if let Some((body, size, kind)) = body {
            request = request.header("content-length", size).header("content-type", kind).body(body);
        }
        request.send().await.map_err(|e| anyhow::anyhow!("the bucket cannot be reached. {}", crate::webhook::cause(&e)))
    }

    /// The name of a file is the hash of what is in it, which is what the signature needs. So the bucket checks it on arrival.
    async fn put(&self, id: &str, path: &Path) -> Result<()> {
        let kind = media::kind(path).await?.unwrap_or("application/octet-stream");
        let file = tokio::fs::File::open(path).await?;
        let size = file.metadata().await?.len();
        let answer = self.ask(Method::PUT, id, id, Some((file.into(), size, kind))).await?;
        if answer.status().is_success() { Ok(()) } else { Err(refusal(answer).await) }
    }

    /// Nothing means that the bucket has no such file.
    pub async fn get(&self, id: &str) -> Result<Option<Response>> {
        let answer = self.ask(Method::GET, id, &hash_of(b""), None).await?;
        match answer.status() {
            StatusCode::NOT_FOUND => {
                let why = refusal(answer).await;
                // A bucket that is not there at all must not look like a file that is not there.
                if why.to_string().contains("NoSuchBucket") { Err(why) } else { Ok(None) }
            }
            status if status.is_success() => Ok(Some(answer)),
            _ => Err(refusal(answer).await),
        }
    }

    async fn delete(&self, id: &str) -> Result<()> {
        let answer = self.ask(Method::DELETE, id, &hash_of(b""), None).await?;
        if answer.status().is_success() || answer.status() == StatusCode::NOT_FOUND {
            return Ok(());
        }
        Err(refusal(answer).await)
    }

    /// Writes, reads and removes a small file, for `wigwag doctor`.
    pub async fn try_it(&self) -> Result<()> {
        let text = format!("wigwag doctor {}", uuid::Uuid::new_v4());
        let (name, size) = (format!("doctor-{}", uuid::Uuid::new_v4().simple()), text.len() as u64);
        let body = Some((text.clone().into(), size, "text/plain"));
        let answer = self.ask(Method::PUT, &name, &hash_of(text.as_bytes()), body).await?;
        if !answer.status().is_success() {
            return Err(refusal(answer).await).context("it cannot write");
        }
        let read = match self.get(&name).await.context("it cannot read")? {
            Some(answer) => answer.text().await?,
            None => bail!("it cannot read what it wrote"),
        };
        self.delete(&name).await.context("it cannot remove")?;
        ensure!(read == text, "it reads something else than it wrote");
        Ok(())
    }
}

impl Bucket {
    pub fn open(place: &Place, store: Store, folder: PathBuf) -> Result<Self> {
        let remote = Remote::open(place)?;
        Ok(Self { remote, store, folder, fresh: Mutex::default(), wake: Arc::default(), trouble: Mutex::default() })
    }

    pub async fn get(&self, id: &str) -> Result<Option<Response>> {
        self.remote.get(id).await
    }

    /// A file is complete on the disk.
    pub fn arrived(&self, id: &str) {
        self.fresh.lock().unwrap_or_else(|e| e.into_inner()).insert(id.to_owned());
        self.wake.notify_one();
    }

    pub async fn has(&self, id: &str) -> Result<bool> {
        let id = id.to_owned();
        let sql = "SELECT 1 FROM bucket_files WHERE id = ?1 AND gone = 0";
        self.store.read(move |c| c.prepare_cached(sql)?.exists([id])).await
    }

    /// Has a file removed from the bucket, also when it is on its way there or the bucket does not answer now.
    pub async fn forget(&self, id: &str) -> Result<()> {
        self.fresh.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
        let id = id.to_owned();
        let sql =
            "INSERT INTO bucket_files (id, used_at, gone) VALUES (?1, 0, 1) ON CONFLICT (id) DO UPDATE SET gone = 1";
        self.store.write(move |c| c.execute(sql, [id])).await?;
        self.wake.notify_one();
        Ok(())
    }

    /// Has the files removed that nobody used since `before` and nothing needs. Returns how many.
    pub async fn forget_unused(&self, before: i64, needed: HashSet<String>) -> Result<usize> {
        let sql = "SELECT id FROM bucket_files WHERE gone = 0 AND used_at < ?1";
        let old: Vec<String> =
            self.store.read(move |c| c.prepare(sql)?.query_map([before], |r| r.get(0))?.collect()).await?;
        // A copy on the disk was used after the time in the table.
        let old: Vec<String> =
            old.into_iter().filter(|id| !needed.contains(id) && !media::place(&self.folder, id).is_file()).collect();
        let count = old.len();
        for some in old.chunks(500).map(<[String]>::to_vec) {
            let sql = "UPDATE bucket_files SET gone = 1 WHERE id = ?1";
            self.store.write(move |c| some.iter().try_for_each(|id| c.execute(sql, [id]).map(drop))).await?;
        }
        if count > 0 {
            self.wake.notify_one();
        }
        Ok(count)
    }

    pub fn metrics(&self) -> BucketMetrics {
        BucketMetrics {
            waiting: self.fresh.lock().unwrap_or_else(|e| e.into_inner()).len(),
            error: self.trouble.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        }
    }

    /// Looks through the disk: what the bucket does not have goes there, and an old copy of what it has is removed.
    async fn look(&self) -> Result<()> {
        let folder = self.folder.clone();
        let found = tokio::task::spawn_blocking(move || {
            let mut found = Vec::new();
            for entry in std::fs::read_dir(&folder)?.flatten().filter(|e| e.path().is_dir()) {
                for file in std::fs::read_dir(entry.path())?.flatten() {
                    let used = file.metadata().and_then(|m| m.modified());
                    if let (Ok(used), Ok(id)) = (used, file.file_name().into_string())
                        && media::is_id(&id)
                    {
                        found.push((id, used));
                    }
                }
            }
            Ok::<_, std::io::Error>(found)
        })
        .await??;
        let known: HashMap<String, bool> = self
            .store
            .read(move |c| {
                let mut sql = c.prepare("SELECT gone FROM bucket_files WHERE id = ?1")?;
                let one = |(id, used): (String, SystemTime)| {
                    let gone = sql.query_row([&id], |r| r.get::<_, bool>(0)).optional()?;
                    let old = used.elapsed().is_ok_and(|age| age > COPY_STAYS);
                    Ok(match gone {
                        None => Some((id, false)),
                        Some(false) if old => Some((id, true)),
                        Some(_) => None,
                    })
                };
                found.into_iter().map(one).filter_map(Result::transpose).collect()
            })
            .await?;
        for (id, old) in known {
            if !old {
                self.fresh.lock().unwrap_or_else(|e| e.into_inner()).insert(id);
                continue;
            }
            let path = media::place(&self.folder, &id);
            let used = std::fs::metadata(&path).and_then(|m| m.modified()).unwrap_or(SystemTime::now());
            let used = used.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
            let sql = "UPDATE bucket_files SET used_at = max(used_at, ?2) WHERE id = ?1";
            self.store.write(move |c| c.execute(sql, params![id, used])).await?;
            let _ = tokio::fs::remove_file(path).await;
        }
        Ok(())
    }

    /// Removes what has to go and brings what is new, four at a time. Stops at the first failure.
    async fn carry(&self) -> Result<()> {
        loop {
            let sql = "SELECT id FROM bucket_files WHERE gone = 1 LIMIT 500";
            let gone: Vec<String> =
                self.store.read(move |c| c.prepare_cached(sql)?.query_map([], |r| r.get(0))?.collect()).await?;
            if gone.is_empty() {
                break;
            }
            let mut work = stream::iter(gone)
                .map(|id| async move { self.remote.delete(&id).await.map(|()| id) })
                .buffer_unordered(4);
            while let Some(id) = work.next().await {
                let id = id?;
                self.store.write(move |c| c.execute("DELETE FROM bucket_files WHERE id = ?1", [id])).await?;
            }
        }
        let fresh: Vec<String> = self.fresh.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned().collect();
        let bring = |id: String| async move {
            let path = media::place(&self.folder, &id);
            // It may have been removed again in the meantime.
            if path.is_file() && !self.has(&id).await? {
                self.remote.put(&id, &path).await?;
                let row = id.clone();
                // A file that was given up while it was on its way keeps its mark, and the next round removes it there.
                let sql = "INSERT INTO bucket_files (id, used_at) VALUES (?1, ?2) ON CONFLICT (id) DO NOTHING";
                self.store.write(move |c| c.execute(sql, params![row, now()])).await?;
            }
            self.fresh.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            Ok::<_, anyhow::Error>(())
        };
        let mut work = stream::iter(fresh).map(bring).buffer_unordered(4);
        while let Some(done) = work.next().await {
            done?;
        }
        Ok(())
    }
}

pub async fn run(bucket: Weak<Bucket>) {
    let Some(wake) = bucket.upgrade().map(|b| b.wake.clone()) else { return };
    let mut looked: Option<std::time::Instant> = None;
    let mut pause = 1;
    loop {
        let Some(here) = bucket.upgrade() else { return };
        let round = async {
            if looked.is_none_or(|at| at.elapsed() > Duration::from_secs(3600)) {
                here.look().await?;
                looked = Some(std::time::Instant::now());
            }
            here.carry().await
        };
        let trouble = round.await.err().map(|e| format!("{e:#}"));
        let before = std::mem::replace(&mut *here.trouble.lock().unwrap_or_else(|e| e.into_inner()), trouble.clone());
        drop(here);
        match (&before, &trouble) {
            (None, Some(why)) => {
                tracing::warn!(error = why, "files wait on the disk, because the bucket does not take them")
            }
            (Some(_), None) => tracing::info!("the bucket takes files again"),
            _ => {}
        }
        // After a failure a new file is no reason to hurry.
        if trouble.is_some() {
            tokio::time::sleep(Duration::from_secs(pause)).await;
            pause = (pause * 2).min(60);
        } else {
            pause = 1;
            let _ = tokio::time::timeout(Duration::from_secs(60), wake.notified()).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_signed_the_way_amazon_shows_it() {
        let place = Place {
            bucket: "examplebucket".into(),
            key_id: "AKIAIOSFODNN7EXAMPLE".into(),
            secret: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
            ..Place::default()
        };
        let open = Remote::open;
        let bucket = open(&place).unwrap();
        assert_eq!(bucket.base.as_str(), "https://examplebucket.s3.us-east-1.amazonaws.com/");
        let near = Place { endpoint: Some("http://minio:9000/".into()), prefix: "/wa/".into(), ..place.clone() };
        assert_eq!(open(&near).unwrap().base.as_str(), "http://minio:9000/examplebucket/wa/");
        let inside = Place { endpoint: Some("examplebucket.oss.example.com".into()), ..place.clone() };
        assert_eq!(open(&inside).unwrap().base.as_str(), "https://examplebucket.oss.example.com/");
        assert!(open(&Place { secret: String::new(), ..place }).is_err());

        let at = "2013-05-24T00:00:00Z".parse().unwrap();
        let url = bucket.base.join("test.txt").unwrap();
        let headers = signature(&bucket, "GET", &url, &hash_of(b""), at);
        // Made by another program, which also makes the signature in Amazon's example.
        let proof = "2e46714501b0d9bc603dc14b792d5c58689e101d7de843b268d12fa638eb4bda";
        assert!(headers[2].1.ends_with(&format!("/20130524/us-east-1/s3/aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature={proof}")), "{headers:?}");
    }
    /// Against a real server: `WIGWAG_TEST_S3=http://key:secret@host:port/bucket`, with a bucket that is there.
    #[tokio::test]
    async fn a_real_server_takes_a_file_and_gives_it_back() {
        let Ok(at) = std::env::var("WIGWAG_TEST_S3") else { return };
        let mut url: Url = at.parse().unwrap();
        let plain = |t: &str| percent_encoding::percent_decode_str(t).decode_utf8().unwrap().into_owned();
        let mut place = Place {
            key_id: plain(url.username()),
            secret: plain(url.password().unwrap()),
            bucket: url.path().trim_matches('/').into(),
            prefix: "a/b".into(),
            ..Place::default()
        };
        url.set_username("").unwrap();
        url.set_password(None).unwrap();
        url.set_path("");
        place.endpoint = Some(url.into());
        let remote = Remote::open(&place).unwrap();
        remote.try_it().await.unwrap();

        // More than one piece of a stream, so its size has to be told up front.
        let dir = tempfile::tempdir().unwrap();
        let (bytes, path) = (vec![7u8; 9_000_000], dir.path().join("f"));
        let id = hash_of(&bytes);
        std::fs::write(&path, &bytes).unwrap();
        remote.put(&id, &path).await.unwrap();
        assert!(remote.get(&id).await.unwrap().unwrap().bytes().await.unwrap() == bytes);
        assert!(remote.put(&hash_of(b"other"), &path).await.is_err(), "a file that is not what its name says");
        remote.delete(&id).await.unwrap();
        assert!(remote.get(&id).await.unwrap().is_none());

        let wrong = Remote::open(&Place { secret: "wrong".into(), ..place.clone() }).unwrap();
        println!("wrong secret: {:#}", wrong.try_it().await.unwrap_err());
        let nowhere = Remote::open(&Place { bucket: "not-there".into(), ..place }).unwrap();
        println!("no such bucket: {:#}", nowhere.get(&id).await.unwrap_err());
    }
}
