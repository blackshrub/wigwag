//! Files in a bucket. The server here checks every signature the way Amazon describes it, with its own code.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::json;
use sha2::{Digest, Sha256};
use wigwag::bucket::Place;
use wigwag::core::now;
use wigwag::engine::fake::Fake;
use wigwag::keep::Keep;

use crate::common::Api;

const SECRET: &str = "not/a+real=secret";

#[derive(Default)]
struct Server {
    files: Mutex<HashMap<String, Vec<u8>>>,
    down: AtomicBool,
}

fn signed(method: &Method, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> bool {
    let of = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    let (time, hash) = (of("x-amz-date"), of("x-amz-content-sha256"));
    if time.len() != 16 || hash != hex::encode(Sha256::digest(body)) {
        return false;
    }
    let mac = |key: &[u8], text: &str| {
        let mut mac = Hmac::<Sha256>::new_from_slice(key).unwrap();
        mac.update(text.as_bytes());
        mac.finalize().into_bytes().to_vec()
    };
    let names = "host;x-amz-content-sha256;x-amz-date";
    let host = of("host");
    let path = uri.path();
    let request =
        format!("{method}\n{path}\n\nhost:{host}\nx-amz-content-sha256:{hash}\nx-amz-date:{time}\n\n{names}\n{hash}");
    let scope = format!("{}/here/s3/aws4_request", &time[..8]);
    let text = format!("AWS4-HMAC-SHA256\n{time}\n{scope}\n{}", hex::encode(Sha256::digest(request.as_bytes())));
    let mut key = mac(format!("AWS4{SECRET}").as_bytes(), &time[..8]);
    for part in ["here", "s3", "aws4_request"] {
        key = mac(&key, part);
    }
    let proof = hex::encode(mac(&key, &text));
    of("authorization") == format!("AWS4-HMAC-SHA256 Credential=me/{scope}, SignedHeaders={names}, Signature={proof}")
}

async fn serve(
    State(server): State<Arc<Server>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, Vec<u8>) {
    if server.down.load(Ordering::Relaxed) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            b"<Error><Code>SlowDown</Code><Message>Later.</Message></Error>".into(),
        );
    }
    if !signed(&method, &uri, &headers, &body) {
        return (StatusCode::FORBIDDEN, b"<Error><Code>SignatureDoesNotMatch</Code></Error>".into());
    }
    let name = uri.path().strip_prefix("/files/wa/").expect("the bucket and the prefix").to_owned();
    let mut files = server.files.lock().unwrap();
    match method {
        Method::PUT => {
            files.insert(name, body.to_vec());
            (StatusCode::OK, vec![])
        }
        Method::DELETE => {
            files.remove(&name);
            (StatusCode::NO_CONTENT, vec![])
        }
        _ => files.get(&name).map_or((StatusCode::NOT_FOUND, vec![]), |f| (StatusCode::OK, f.clone())),
    }
}

async fn start() -> (Arc<Server>, Place) {
    let server = Arc::new(Server::default());
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let place = Place {
        bucket: "files".into(),
        endpoint: Some(format!("http://{}", socket.local_addr().unwrap())),
        region: Some("here".into()),
        prefix: "wa".into(),
        key_id: "me".into(),
        secret: SECRET.into(),
    };
    let app = Router::new().fallback(serve).with_state(server.clone());
    tokio::spawn(async { axum::serve(socket, app).await });
    (server, place)
}

async fn until(what: &str, mut done: impl AsyncFnMut() -> bool) {
    for _ in 0..1000 {
        if done().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("never: {what}");
}

#[tokio::test]
async fn a_file_moves_to_the_bucket_and_comes_back() {
    let (server, place) = start().await;
    let mut api = Api::set(Arc::<Fake>::default(), |s| s.bucket = Some(place)).await.link().await;
    let text = "a price list";
    let base64 = base64::Engine::encode(&base64::prelude::BASE64_STANDARD, text);
    let id = api.call("media.upload", json!({ "file": { "base64": base64 } })).await["id"].as_str().unwrap().to_owned();
    let bucket = api.core.media.bucket.clone().unwrap();
    until("the file is in the bucket", async || bucket.has(&id).await.unwrap()).await;
    assert_eq!(server.files.lock().unwrap()[&id], text.as_bytes());
    // The bucket has the file a moment before its answer is here.
    until("nothing waits", async || serde_json::to_value(bucket.metrics()).unwrap() == json!({ "waiting": 0 })).await;

    // The copy on the disk is gone. Reading it and sending it bring it back.
    let path = api.core.media.path(&id).unwrap();
    std::fs::remove_file(&path).unwrap();
    let get = || api.http.get(format!("{}/v1/media/{id}", api.base)).bearer_auth("owner").send();
    assert_eq!(get().await.unwrap().text().await.unwrap(), text);
    assert!(path.is_file());
    std::fs::remove_file(&path).unwrap();
    let file = json!({ "to": "6281200000031", "file": { "id": id }, "wait_seconds": 5 });
    let sent = api.call("messages.send_document", file).await;
    assert_eq!(sent["error_code"], serde_json::Value::Null, "{sent}");
    assert!(path.is_file());

    // Without the bucket the answer says so, and does not claim that there is no such file.
    std::fs::remove_file(&path).unwrap();
    server.down.store(true, Ordering::Relaxed);
    let (status, answer) = api.ask("owner", "GET", &format!("/v1/media/{id}"), json!(null)).await;
    assert_eq!((status, &answer["error"]["code"]), (502, &json!("BUCKET_UNREACHABLE")), "{answer}");
}

#[tokio::test]
async fn a_bucket_that_does_not_answer_holds_up_nothing() {
    let (server, place) = start().await;
    server.down.store(true, Ordering::Relaxed);
    let mut api = Api::set(Arc::<Fake>::default(), |s| s.bucket = Some(place)).await.link().await;
    let file = json!({ "to": "6281200000031", "file": { "base64": "aGVsbG8=" }, "wait_seconds": 5 });
    let sent = api.call("messages.send_document", file).await;
    assert!(["accepted", "delivered", "read"].contains(&sent["state"].as_str().unwrap()), "{sent}");
    let bucket = api.core.media.bucket.clone().unwrap();
    until("the trouble is told", async || bucket.metrics().error.is_some()).await;
    let told = serde_json::to_value(bucket.metrics()).unwrap();
    assert_eq!(told, json!({ "waiting": 1, "error": "the bucket refused it: SlowDown, Later." }));
    assert!(api.core.media.here(&hex::encode(Sha256::digest("hello"))).await.unwrap().is_some());
}

#[tokio::test]
async fn what_is_removed_here_is_removed_there() {
    let (server, place) = start().await;
    let keep = Keep::days(30, 90, None, false);
    let mut api = Api::set(Arc::<Fake>::default(), |s| (s.bucket, s.keep) = (Some(place), keep)).await.link().await;
    let old = api.core.media.put(b"unused").await.unwrap();
    let wanted = api.core.media.put(b"in a template").await.unwrap();
    let erased = api.core.media.put(b"about a person").await.unwrap();
    let content = json!({ "type": "document", "file": { "id": wanted } });
    api.call("templates.save", json!({ "id": "price", "content": content })).await;
    until("all three are there", async || server.files.lock().unwrap().len() == 3).await;

    assert!(api.core.media.remove(&erased).await.unwrap());
    until("the erased one is gone", async || !server.files.lock().unwrap().contains_key(&erased)).await;
    assert!(api.core.media.here(&erased).await.unwrap().is_none());

    // Both left the disk long ago. Only the one that nothing needs leaves the bucket as well.
    until("the rows are there", async || api.core.media.bucket.as_ref().unwrap().has(&wanted).await.unwrap()).await;
    for id in [&old, &wanted] {
        std::fs::remove_file(api.core.media.path(id).unwrap()).unwrap();
    }
    let long_ago = now() - 91 * 86_400;
    api.core.store.write(move |c| c.execute("UPDATE bucket_files SET used_at = ?1", [long_ago])).await.unwrap();
    assert_eq!(api.core.sweep(now()).await.unwrap().files, 1);
    until("the old one is gone", async || server.files.lock().unwrap().len() == 1).await;
    assert!(server.files.lock().unwrap().contains_key(&wanted));
}

#[tokio::test]
async fn files_from_before_the_bucket_go_there_and_old_copies_leave_the_disk() {
    let (server, place) = start().await;
    let dir = tempfile::tempdir().unwrap();
    let open = async |bucket: Option<Place>| {
        let store = wigwag::store::Store::open(&dir.path().join("wigwag.db")).unwrap();
        let settings = wigwag::core::Settings { bucket, ..Default::default() };
        wigwag::core::Core::start(store, Arc::<Fake>::default(), settings).await.unwrap()
    };
    let core = open(None).await;
    let id = core.media.put(b"from before").await.unwrap();
    let path = core.media.path(&id).unwrap();
    let days_ago = SystemTime::now() - Duration::from_secs(3 * 86_400);
    std::fs::File::open(&path).unwrap().set_modified(days_ago).unwrap();
    drop(core);

    let core = open(Some(place.clone())).await;
    let bucket = core.media.bucket.clone().unwrap();
    until("it went to the bucket", async || bucket.has(&id).await.unwrap()).await;
    assert_eq!(server.files.lock().unwrap()[&id], b"from before");
    assert!(path.is_file(), "it stays until the next look");
    drop((core, bucket));

    let core = open(Some(place)).await;
    until("the old copy left the disk", async || !path.is_file()).await;
    assert!(core.media.here(&id).await.unwrap().is_some());
}
