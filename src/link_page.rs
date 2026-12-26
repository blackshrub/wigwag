//! A page where somebody links their own number, without a key and without the dashboard. The link to it is for one
//! device, ends by itself and is used up once a number was linked.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, Row, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::{Instant, timeout_at};

use crate::access::{Hash, hash};
use crate::core::{ApiError, Core, now};

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS link_pages (
    device_id TEXT PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    hash BLOB NOT NULL UNIQUE,
    name TEXT,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    tries_left INTEGER NOT NULL,
    problem TEXT,
    linked_at INTEGER
) STRICT, WITHOUT ROWID;
";

const HOURS: i64 = 24;
const TRIES: i64 = 5;
/// How long one question waits for news. Shorter than the patience of the usual proxies.
const PATIENCE: Duration = Duration::from_secs(25);
const GAP: i64 = 10;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewLinkPage {
    /// Who asks for the number, such as the name of your company. The page shows it.
    #[schemars(length(max = 60))]
    pub name: Option<String>,
    /// How long the link works, from 1 to 168 hours. 24 when you leave it out.
    #[schemars(range(min = 1, max = 168))]
    pub hours: Option<i64>,
    /// How many times somebody may ask for codes, from 1 to 20. 5 when you leave it out.
    #[schemars(range(min = 1, max = 20))]
    pub tries: Option<i64>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct LinkPage {
    pub device: String,
    /// Put the address of your gateway in front of it. Told only once, when the link is made.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub name: Option<String>,
    pub created_at: i64,
    pub expires_at: i64,
    pub tries_left: i64,
    /// When a number was linked with it. The link is used up then.
    pub linked_at: Option<i64>,
    #[serde(skip)]
    problem: Option<Value>,
}

const PAGE: &str = "SELECT device_id, name, created_at, expires_at, tries_left, linked_at, problem FROM link_pages";

fn read(r: &Row<'_>) -> rusqlite::Result<LinkPage> {
    let problem: Option<String> = r.get(6)?;
    Ok(LinkPage {
        device: r.get(0)?,
        path: None,
        name: r.get(1)?,
        created_at: r.get(2)?,
        expires_at: r.get(3)?,
        tries_left: r.get(4)?,
        linked_at: r.get(5)?,
        problem: problem.and_then(|p| serde_json::from_str(&p).ok()),
    })
}

fn within(field: &str, value: i64, most: i64) -> Result<i64, ApiError> {
    if (1..=most).contains(&value) {
        return Ok(value);
    }
    Err(ApiError::new(400, "VALIDATION_ERROR", format!("{field}: Choose a number from 1 to {most}.")))
}

impl Core {
    /// A new link ends the one before it.
    pub async fn new_link_page(&self, device: &str, wish: NewLinkPage) -> Result<LinkPage, ApiError> {
        if self.device(device).await?.jid.is_some() {
            return Err(ApiError::new(409, "ALREADY_LOGGED_IN", "This device is already linked."));
        }
        let name = wish.name.map(|n| n.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|n| !n.is_empty());
        if name.as_ref().is_some_and(|n| n.chars().count() > 60) {
            return Err(ApiError::new(400, "VALIDATION_ERROR", "name: Use at most 60 characters."));
        }
        let hours = within("hours", wish.hours.unwrap_or(HOURS), 168)?;
        let tries = within("tries", wish.tries.unwrap_or(TRIES), 20)?;
        let code = crate::session::random();
        let at = now();
        // The answer is what was written, also when somebody ends the link in the same moment.
        let page = LinkPage {
            device: device.to_owned(),
            // Behind the # it stays in the browser, and out of the log of every server on the way.
            path: Some(format!("{}/link#{code}", self.settings.base_path)),
            name,
            created_at: at,
            expires_at: at + hours * 3600,
            tries_left: tries,
            linked_at: None,
            problem: None,
        };
        let (row, id, name, until) = (page.device.clone(), hash(&code), page.name.clone(), page.expires_at);
        self.store
            .write(move |c| {
                let sql =
                    "INSERT OR REPLACE INTO link_pages (device_id, hash, name, created_at, expires_at, tries_left)
                    VALUES (?1, ?2, ?3, ?4, ?5, ?6)";
                c.execute(sql, params![row, id, name, at, until, tries])
            })
            .await?;
        // An open page of the earlier link hears that it ended.
        self.tell("device.link_page", device, vec![], json!({}));
        Ok(page)
    }

    pub fn link_page(&self, device: &str) -> Result<LinkPage, ApiError> {
        self.line(device)?;
        let sql = format!("{PAGE} WHERE device_id = ?1 AND expires_at > ?2");
        let found = self.store.read_now(|c| c.query_row(&sql, params![device, now()], read).optional())?;
        found.ok_or_else(|| ApiError::new(404, "NO_LINK_PAGE", "This device has no link that works now."))
    }

    pub async fn end_link_page(&self, device: &str) -> Result<(), ApiError> {
        self.line(device)?;
        let row = device.to_owned();
        self.store.write(move |c| c.execute("DELETE FROM link_pages WHERE device_id = ?1", [row])).await?;
        self.tell("device.link_page", device, vec![], json!({}));
        Ok(())
    }

    /// Whoever holds this code may link the device, and nothing else.
    pub(crate) fn invited(&self, code: &str) -> Result<LinkPage, ApiError> {
        let id: Hash = hash(code);
        let sql = format!("{PAGE} WHERE hash = ?1 AND expires_at > ?2");
        let found = self.store.read_now(|c| c.query_row(&sql, params![id, now()], read).optional())?;
        let text = "This link does not work any more. Ask the person who sent it for a new one.";
        found.ok_or_else(|| ApiError::new(404, "LINK_ENDED", text))
    }

    pub(crate) async fn could_not_link(&self, device: &str, data: Value) -> anyhow::Result<()> {
        let (row, problem) = (device.to_owned(), data.to_string());
        let sql = "UPDATE link_pages SET problem = ?2 WHERE device_id = ?1 AND linked_at IS NULL";
        self.store.write(move |c| c.execute(sql, [row, problem])).await?;
        self.device_event(device, "device.link_failed", data).await
    }

    /// One try, taken before WhatsApp is asked, so that two presses at once are two tries.
    async fn take_try(&self, device: &str) -> Result<(), ApiError> {
        let row = device.to_owned();
        let sql =
            "UPDATE link_pages SET tries_left = tries_left - 1, problem = NULL WHERE device_id = ?1 AND tries_left > 0";
        if self.store.write(move |c| c.execute(sql, [row])).await? == 1 {
            return Ok(());
        }
        let text = "Every try of this link is used. Ask the person who sent it for a new one.";
        Err(ApiError::new(409, "NO_TRIES_LEFT", text))
    }

    async fn give_try_back(&self, device: &str) -> Result<(), ApiError> {
        let row = device.to_owned();
        let sql = "UPDATE link_pages SET tries_left = tries_left + 1 WHERE device_id = ?1";
        Ok(self.store.write(move |c| c.execute(sql, [row])).await.map(drop)?)
    }

    fn standing(&self, code: &str) -> Result<(String, Standing), ApiError> {
        let page = self.invited(code)?;
        let line = self.line(&page.device)?;
        let at = now();
        // One code follows the other with a moment between them.
        let qr = line.qr.lock().clone().filter(|q| q.expires_at + GAP > at && page.linked_at.is_none());
        let state = match (&page.linked_at, &qr) {
            (Some(_), _) => "linked",
            (None, Some(_)) => "codes",
            (None, None) => "ready",
        };
        let picture = |token| format!("{}/statics/qrcode/{token}.png", self.settings.base_path);
        let mut standing = Standing {
            state,
            picture: qr.filter(|q| q.expires_at > at).map(|q| picture(q.token)),
            name: page.name,
            until: page.expires_at,
            tries_left: page.tries_left,
            shown_as: self.device_settings(&page.device)?.name_on_phone.unwrap_or_else(|| self.name_on_phone.clone()),
            problem: page.problem.and_then(|p| p["reason"].as_str().map(str::to_owned)),
            mark: String::new(),
        };
        standing.mark = hex::encode(&hash(&json!(standing).to_string())[..8]);
        Ok((page.device, standing))
    }
}

/// What the page knows. Nothing of the device, its number or its chats.
#[derive(Debug, Serialize)]
struct Standing {
    /// `ready` before codes are asked for and when they ended, `codes` while they work, `linked` when it is done.
    state: &'static str,
    picture: Option<String>,
    name: Option<String>,
    until: i64,
    tries_left: i64,
    /// Why the last scan did not work, as a word.
    problem: Option<String>,
    /// The name in the list of linked devices on the phone, to find it there again.
    shown_as: String,
    /// Sent back with the next question, which is answered when something is different.
    mark: String,
}

#[derive(Deserialize)]
pub(crate) struct Look {
    code: String,
    mark: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct Begin {
    code: String,
    /// Asks for a code to type on this phone. Without it there are codes to scan.
    phone: Option<String>,
}

const FRESH: [(header::HeaderName, &str); 1] = [(header::CACHE_CONTROL, "no-store")];

/// How it stands, at once or when it changes.
pub(crate) async fn look(State(core): State<Arc<Core>>, Json(wish): Json<Look>) -> Result<Response, ApiError> {
    // Listens before it looks, so that nothing falls between the two.
    let mut notices = core.subscribe();
    let (device, mut standing) = core.standing(&wish.code)?;
    let deadline = Instant::now() + PATIENCE;
    while wish.mark.as_ref() == Some(&standing.mark) {
        match timeout_at(deadline, notices.recv()).await {
            // A code can also end without a word about it.
            Err(_) => return Ok((FRESH, Json(core.standing(&wish.code)?.1)).into_response()),
            Ok(Ok(notice)) if notice.device_id != device || !notice.event.starts_with("device.") => continue,
            Ok(_) => (_, standing) = core.standing(&wish.code)?,
        }
    }
    Ok((FRESH, Json(standing)).into_response())
}

/// Asks WhatsApp for codes, or for one to type.
pub(crate) async fn begin(State(core): State<Arc<Core>>, Json(wish): Json<Begin>) -> Result<Response, ApiError> {
    let (device, standing) = core.standing(&wish.code)?;
    let phone = wish.phone.as_deref().map(str::trim).filter(|p| !p.is_empty());
    if standing.state == "linked" || (standing.picture.is_some() && phone.is_none()) {
        return Ok((FRESH, Json(json!({ "pair_code": null, "now": standing }))).into_response());
    }
    if let Some(phone) = phone {
        crate::core::address(phone)?;
    }
    core.take_try(&device).await?;
    let pair_code = match phone {
        Some(phone) => core.pair_code(&device, phone).await.map(Some),
        None => core.login(&device).await.map(|_| None),
    };
    let pair_code = match pair_code {
        Ok(code) => code,
        Err(e) if e.code == "PAIR_CODE_REFUSED" => {
            tracing::warn!(device, error = e.message, "a link page got no code to type");
            let text = "WhatsApp gave no code for this number. Check the number, or scan a code from another screen.";
            return Err(ApiError::new(409, "PAIR_CODE_REFUSED", text));
        }
        Err(e) => {
            // The words for the owner of the gateway are of no use to a visitor.
            tracing::warn!(device, error = e.message, "a link page could not reach WhatsApp");
            core.give_try_back(&device).await?;
            let text =
                "WhatsApp cannot be reached from here right now. Try again in a minute. This did not use up a try.";
            return Err(ApiError::new(409, "NOT_NOW", text));
        }
    };
    let (_, standing) = core.standing(&wish.code)?;
    Ok((FRESH, Json(json!({ "pair_code": pair_code, "now": standing }))).into_response())
}
