//! A gateway without WhatsApp behind it, reached over HTTP.

use std::collections::BTreeSet;
use std::sync::Arc;

use serde_json::{Value, json};
use tempfile::TempDir;
use wigwag::core::{Core, Settings};
use wigwag::engine::fake::Fake;
use wigwag::http::router;
use wigwag::store::Store;

/// What a gateway of these tests is set to.
pub fn settings() -> Settings {
    Settings {
        owner_secrets: vec!["owner".into()],
        new_chats_per_minute: 100,
        answer_within: 30,
        media_hosts: vec!["127.0.0.1".into()],
        ..Default::default()
    }
}

pub struct Api {
    pub base: String,
    pub http: reqwest::Client,
    pub called: BTreeSet<String>,
    pub whatsapp: Arc<Fake>,
    pub core: Arc<Core>,
    _dir: TempDir,
}

impl Api {
    pub async fn start() -> Self {
        Self::with(Arc::new(Fake::default()), 0).await
    }

    pub async fn with(whatsapp: Arc<Fake>, guests: usize) -> Self {
        Self::set(whatsapp, |s| s.guests = guests).await
    }

    pub async fn set(whatsapp: Arc<Fake>, wish: impl FnOnce(&mut Settings)) -> Self {
        wigwag::health::more_open_files();
        let dir = tempfile::tempdir().unwrap();
        let mut settings = settings();
        wish(&mut settings);
        let store = Store::open(&dir.path().join("wigwag.db")).unwrap();
        let core = Core::start(store, whatsapp.clone(), settings).await.unwrap();
        let shared = core.clone();
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", socket.local_addr().unwrap());
        tokio::spawn(async { axum::serve(socket, router(shared)).await });
        Self { base, http: reqwest::Client::new(), called: BTreeSet::new(), whatsapp, core, _dir: dir }
    }

    pub fn folder(&self) -> &std::path::Path {
        self._dir.path()
    }

    pub async fn ask(&self, key: &str, method: &str, path: &str, body: Value) -> (u16, Value) {
        let method = method.parse().unwrap();
        let request = self.http.request(method, format!("{}{path}", self.base)).bearer_auth(key);
        let request = if body.is_null() { request } else { request.json(&body) };
        let answer = request.send().await.unwrap();
        (answer.status().as_u16(), answer.json().await.unwrap_or_default())
    }

    /// With the device `shop` linked.
    pub async fn linked() -> Self {
        Self::start().await.link().await
    }

    pub async fn link(self) -> Self {
        let mut api = self;
        api.call("devices.create", json!({ "id": "shop" })).await;
        api.call("devices.pair_code", json!({ "phone": "6281234567890" })).await;
        for _ in 0..500 {
            if api.call("devices.get", json!({})).await["state"] == "logged_in" {
                return api;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the device did not come online");
    }

    /// Calls an operation by name, with the route taken from the registry.
    pub async fn call(&mut self, name: &str, mut input: Value) -> Value {
        let registry = wigwag::ops::all();
        let op = registry.find(name).unwrap_or_else(|| panic!("no operation {name}"));
        let mut path = format!("/v1{}", op.path.replace("{device}", "shop"));
        let mut body = input.as_object_mut().map(std::mem::take).unwrap_or_default();
        for field in op.path.split('{').skip(1).filter_map(|p| p.split('}').next()).filter(|f| *f != "device") {
            let value = body.remove(field).unwrap_or_else(|| panic!("{name} needs {field}"));
            let text = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
            path = path.replace(&format!("{{{field}}}"), &text);
        }
        let bare = matches!(op.verb.name(), "get" | "delete");
        if bare && !body.is_empty() {
            let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
            let query: Vec<(String, String)> = body.iter().map(|(k, v)| (k.clone(), text(v))).collect();
            path = format!("{path}?{}", serde_urlencoded::to_string(query).unwrap());
        }
        let body = if bare { Value::Null } else { Value::Object(body) };
        let (status, answer) = self.ask("owner", &op.verb.name().to_uppercase(), &path, body).await;
        assert_eq!(status, op.status, "{name}: {answer}");
        self.called.insert(name.into());
        answer
    }
}
