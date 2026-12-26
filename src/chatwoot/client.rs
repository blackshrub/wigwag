//! Chatwoot's own API, as far as the bridge needs it.

use std::path::Path;
use std::time::Duration;

use reqwest::Method;
use serde_json::{Value, json};

use super::Wish;
use crate::core::ApiError;

/// Chatwoot takes files up to 40 MB when nobody changed that.
pub const LARGEST_FILE: u64 = 40 * 1024 * 1024;

/// Why a request failed. Without a status nobody answered.
#[derive(Debug)]
pub struct Trouble {
    pub status: Option<u16>,
    pub text: String,
}

impl Trouble {
    pub fn is(&self, status: u16) -> bool {
        self.status == Some(status)
    }
}

impl From<Trouble> for ApiError {
    fn from(e: Trouble) -> Self {
        match e.status {
            Some(401 | 403) => {
                let text = "Chatwoot refused the token. Use the access token of an administrator of this account.";
                ApiError::new(400, "CHATWOOT_UNAUTHORIZED", text)
            }
            Some(404) => ApiError::new(400, "CHATWOOT_NOT_FOUND", "Chatwoot does not know this account or inbox."),
            _ => ApiError::new(502, "CHATWOOT_UNAVAILABLE", e.text),
        }
    }
}

pub struct File<'a> {
    pub path: &'a Path,
    pub name: &'a str,
    pub mime: &'a str,
}

pub struct Chatwoot<'a> {
    pub http: &'a reqwest::Client,
    pub wish: &'a Wish,
}

pub fn http() -> reqwest::Client {
    crate::tls::client(crate::tls::trusting())
        .timeout(Duration::from_secs(60))
        .connect_timeout(Duration::from_secs(10))
        // The token must not follow a redirect to another host.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("the HTTP client starts")
}

/// A contact that is there already.
pub struct Found {
    pub id: i64,
    pub pictured: bool,
}

/// The number of a person as Chatwoot writes it, and the other way to write it when there is one.
fn phones(chat: &str) -> Vec<String> {
    let Some(digits) = chat.strip_suffix("@s.whatsapp.net") else { return Vec::new() };
    [Some(digits.to_owned()), crate::numbers::other_form(digits)]
        .into_iter()
        .flatten()
        .map(|n| format!("+{n}"))
        .collect()
}

/// Chatwoot refuses a longer name, and the message with it.
fn short(name: &str) -> String {
    name.chars().take(255).collect()
}

fn quoted(name: &str) -> String {
    name.chars().filter(|c| !c.is_control() && *c != '"' && *c != '\\').collect()
}

impl Chatwoot<'_> {
    async fn call(&self, method: Method, path: &str, body: Option<(String, Vec<u8>)>) -> Result<Value, Trouble> {
        let url = format!("{}/api/v1/accounts/{}/{path}", self.wish.url, self.wish.account_id);
        let token = self.wish.token.as_deref().unwrap_or_default();
        // With an underscore in its name, as Chatwoot writes it, nginx and other proxies drop the header.
        let mut request = self.http.request(method, url).header("api-access-token", token);
        if let Some((kind, body)) = body {
            request = request.header("content-type", kind).body(body);
        }
        let silent = |e: reqwest::Error| {
            let slow = "Chatwoot did not answer in a minute.".to_owned();
            Trouble { status: None, text: if e.is_timeout() { slow } else { crate::webhook::cause(&e) } }
        };
        let answer = request.send().await.map_err(silent)?;
        let status = answer.status();
        let body = answer.bytes().await.map_err(silent)?;
        if status.is_success() {
            return Ok(serde_json::from_slice(&body).unwrap_or_default());
        }
        let said: Value = serde_json::from_slice(&body).unwrap_or_default();
        let why = ["error", "message"].iter().find_map(|name| said[name].as_str()).unwrap_or_default();
        let text = format!("Chatwoot answered {status}. {}", why.chars().take(300).collect::<String>());
        Err(Trouble { status: Some(status.as_u16()), text: text.trim_end().into() })
    }

    async fn json(&self, method: Method, path: &str, body: Value) -> Result<Value, Trouble> {
        self.call(method, path, Some(("application/json".into(), body.to_string().into_bytes()))).await
    }

    async fn get(&self, path: &str) -> Result<Value, Trouble> {
        self.call(Method::GET, path, None).await
    }

    fn inbox(&self) -> i64 {
        self.wish.inbox_id.unwrap_or_default()
    }

    /// The contact of a chat. People are known by their number, in either way to write it. Groups and hidden numbers are
    /// known by their address.
    pub async fn find_contact(&self, chat: &str, name: &str) -> Result<Option<Found>, Trouble> {
        let phones = phones(chat);
        let wanted: &[String] = if phones.is_empty() { &[chat.to_owned()] } else { &phones };
        let same = |c: &&Value| {
            if !phones.is_empty() {
                return phones.iter().any(|p| c["phone_number"] == p.as_str());
            }
            let known = &c["custom_attributes"];
            [&c["identifier"], &known["whatsapp_jid"], &known["gowa_whatsapp_jid"]].iter().any(|v| **v == chat)
        };
        for wanted in wanted {
            let query = serde_urlencoded::to_string([("q", wanted)]).unwrap_or_default();
            let found = self.get(&format!("contacts/search?{query}")).await?;
            let Some(contact) = found["payload"].as_array().into_iter().flatten().find(same) else { continue };
            let id = contact["id"].as_i64().unwrap_or_default();
            // A name that somebody typed in Chatwoot stays. The name of a group follows WhatsApp.
            let old = contact["name"].as_str().unwrap_or_default();
            let digits = |text: &str| text.chars().filter(char::is_ascii_digit).collect::<String>();
            let bare = old.trim().is_empty() || phones.iter().any(|p| digits(p) == digits(old));
            let name = short(name);
            if (bare || phones.is_empty()) && old != name && !name.is_empty() {
                self.change_contact(id, json!({ "name": name })).await?;
            }
            return Ok(Some(Found { id, pictured: contact["thumbnail"].as_str().is_some_and(|t| !t.is_empty()) }));
        }
        Ok(None)
    }

    pub async fn make_contact(&self, chat: &str, name: &str, picture: Option<&str>) -> Result<i64, Trouble> {
        let mut new = json!({ "inbox_id": self.inbox(), "name": short(name) });
        match phones(chat).into_iter().next() {
            Some(phone) => new["phone_number"] = phone.into(),
            None => new["identifier"] = chat.into(),
        }
        if let Some(picture) = picture {
            new["avatar_url"] = picture.into();
        }
        match self.json(Method::POST, "contacts", new).await {
            Ok(made) => {
                let places = [&made["payload"]["contact"]["id"], &made["payload"]["id"], &made["id"]];
                places.iter().find_map(|id| id.as_i64()).ok_or_else(|| Trouble {
                    status: None,
                    text: "Chatwoot made a contact and did not say which.".into(),
                })
            }
            // Somebody else made it at the same moment.
            Err(e) if e.is(422) => self.find_contact(chat, name).await?.map(|found| found.id).ok_or(e),
            Err(e) => Err(e),
        }
    }

    pub async fn change_contact(&self, contact: i64, change: Value) -> Result<(), Trouble> {
        self.json(Method::PUT, &format!("contacts/{contact}"), change).await.map(drop)
    }

    pub async fn drop_picture(&self, contact: i64) -> Result<(), Trouble> {
        self.call(Method::DELETE, &format!("contacts/{contact}/avatar"), None).await.map(drop)
    }

    /// The conversation that new messages go to. Chatwoot itself opens a resolved one again when somebody writes.
    pub async fn conversation(&self, contact: i64, chat: &str) -> Result<i64, Trouble> {
        let all = self.get(&format!("contacts/{contact}/conversations")).await?;
        let ours = all["payload"].as_array().into_iter().flatten().filter(|c| c["inbox_id"] == self.inbox());
        let open = |c: &&Value| c["status"] != "resolved";
        let found: Vec<&Value> = ours.collect();
        let latest = found.iter().copied().max_by_key(|c| c["id"].as_i64());
        let chosen = found.iter().copied().find(open).or(latest.filter(|_| !self.wish.new_conversation));
        if let Some(id) = chosen.and_then(|c| c["id"].as_i64()) {
            return Ok(id);
        }
        let status = if self.wish.pending { "pending" } else { "open" };
        let new = json!({ "inbox_id": self.inbox(), "contact_id": contact, "status": status, "source_id": chat });
        let made = self.json(Method::POST, "conversations", new).await?;
        made["id"]
            .as_i64()
            .or(made["payload"]["id"].as_i64())
            .ok_or_else(|| Trouble { status: None, text: "Chatwoot made a conversation and did not say which.".into() })
    }

    /// Nobody has to open a conversation that was answered on the phone.
    pub async fn is_read(&self, conversation: i64) -> Result<(), Trouble> {
        self.json(Method::POST, &format!("conversations/{conversation}/update_last_seen"), json!({})).await.map(drop)
    }

    pub async fn is_resolved(&self, conversation: i64) -> Result<bool, Trouble> {
        Ok(self.get(&format!("conversations/{conversation}")).await?["status"] == "resolved")
    }

    /// Looks for a message that was sent before, when the answer to that request never came.
    pub async fn find_message(&self, conversation: i64, source: &str) -> Result<Option<i64>, Trouble> {
        let found = self.get(&format!("conversations/{conversation}/messages")).await?;
        let mut all = found["payload"].as_array().into_iter().flatten();
        Ok(all.find(|m| m["source_id"] == source).and_then(|m| m["id"].as_i64()))
    }

    /// Posts a message and gives back its number.
    pub async fn post(&self, conversation: i64, message: &Value, file: Option<&File<'_>>) -> Result<i64, Trouble> {
        let path = format!("conversations/{conversation}/messages");
        let made = match file {
            None => self.json(Method::POST, &path, message.clone()).await?,
            Some(file) => {
                let bytes =
                    tokio::fs::read(file.path).await.map_err(|e| Trouble { status: None, text: e.to_string() })?;
                let edge = uuid::Uuid::new_v4().simple().to_string();
                let mut form = Vec::with_capacity(bytes.len() + 1024);
                for (name, value) in message.as_object().into_iter().flatten().filter(|(_, v)| !v.is_null()) {
                    let value = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
                    let head =
                        format!("--{edge}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n");
                    form.extend(head.into_bytes());
                }
                let (name, mime) = (quoted(file.name), quoted(file.mime));
                let head = format!(
                    "--{edge}\r\nContent-Disposition: form-data; name=\"attachments[]\"; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\n"
                );
                form.extend(head.into_bytes());
                form.extend(bytes);
                form.extend(format!("\r\n--{edge}--\r\n").into_bytes());
                self.call(Method::POST, &path, Some((format!("multipart/form-data; boundary={edge}"), form))).await?
            }
        };
        Ok(made["id"].as_i64().unwrap_or_default())
    }

    pub async fn set_status(
        &self,
        conversation: i64,
        message: i64,
        status: &str,
        why: Option<&str>,
    ) -> Result<(), Trouble> {
        let path = format!("conversations/{conversation}/messages/{message}");
        self.json(Method::PATCH, &path, json!({ "status": status, "external_error": why })).await.map(drop)
    }

    pub async fn inboxes(&self) -> Result<Vec<Value>, Trouble> {
        let all = self.get("inboxes").await?;
        Ok(all["payload"].as_array().cloned().unwrap_or_default())
    }

    pub async fn make_inbox(&self, name: &str, webhook: &str) -> Result<Value, Trouble> {
        let made = json!({ "name": name, "channel": { "type": "api", "webhook_url": webhook } });
        let made = self.json(Method::POST, "inboxes", made).await?;
        Ok(if made["id"].is_i64() { made } else { made["payload"].clone() })
    }

    pub async fn point_inbox(&self, inbox: i64, webhook: &str) -> Result<Value, Trouble> {
        self.json(Method::PATCH, &format!("inboxes/{inbox}"), json!({ "channel": { "webhook_url": webhook } })).await
    }
}
