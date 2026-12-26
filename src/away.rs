//! A number without a connection: when it is tried again, when it is left alone, and what people hear about it.
//!
//! The protocol library tries again by itself after a cut, and gives up without a word when WhatsApp turns the number
//! away or lets another program take its place. So Wigwag keeps its own clock for every linked number.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use rusqlite::params;
use serde_json::{Value, json};

use crate::core::{ApiError, Core, Line, NO_PASSKEY, now};
use crate::ops::types::Presence;
use crate::ops::whatsapp::{Action, ProfilePresence};

pub const SCHEMA: &str = "
-- Devices that somebody stopped. They stay so after a restart.
CREATE TABLE IF NOT EXISTS stopped (
    device_id TEXT PRIMARY KEY REFERENCES devices(id) ON DELETE CASCADE,
    at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;
";

/// Seconds until the first try. Each one after it waits twice as long.
const FIRST: i64 = 60;
const LONGEST: i64 = 3600;
/// A connection that held this long was a good one, and the pauses begin anew.
const HELD: i64 = 600;
/// Pushed out twice within this time means that two programs use one login, and neither would ever keep it.
const TWICE: i64 = 3600;
/// What an old connection still writes while it closes must not bring its keys back.
const CLOSING: Duration = Duration::from_secs(5);
/// WhatsApp ends the link of a device that looks forgotten, and only one that shows itself as online counts as used.
/// The phone is silent while it does, so it is short.
const SHOWN_EVERY: i64 = 24 * 3600;
const SHOWN_FOR: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(crate) struct Away {
    tries: u32,
    /// When Wigwag looks after it again.
    next: i64,
    online_at: i64,
    replaced_at: i64,
    /// Why there is no connection, in words.
    pub why: Option<String>,
    /// It went away, and nobody was told yet.
    untold: bool,
}

impl Away {
    /// Each opening that brought nothing doubles the pause.
    fn wait(&mut self) {
        self.next = now() + (FIRST << self.tries.saturating_sub(1).min(10)).min(LONGEST);
    }

    /// A new connection is being opened.
    pub fn trying(&mut self) {
        self.tries += 1;
        self.wait();
    }

    /// Whether people heard that it was away.
    pub fn back(&mut self) -> bool {
        self.online_at = now();
        self.why = None;
        !std::mem::take(&mut self.untold)
    }

    pub fn lost(&mut self, why: String) {
        if now() - self.online_at > HELD {
            self.tries = 0;
        }
        self.why = Some(why);
        self.wait();
    }

    pub fn until(&mut self, at: i64) {
        self.next = at;
    }

    /// Whether it may try again.
    fn replaced(&mut self) -> bool {
        let twice = now() - self.replaced_at < TWICE;
        self.replaced_at = now();
        let why = "Another program took over the login of this device.";
        self.lost(why.into());
        if twice {
            self.next = i64::MAX;
        }
        !twice
    }

    pub fn gave_up(&self) -> bool {
        self.next == i64::MAX
    }

    /// Minutes until the next try, for a number that WhatsApp turned away.
    pub fn minutes(&self) -> i64 {
        (self.next.saturating_sub(now()).max(0) + 59) / 60
    }
}

/// What people read when WhatsApp gives a number.
fn words(code: i32) -> &'static str {
    match code {
        400 => "WhatsApp did not accept the login of this device.",
        429 => "Too many connections came from this internet address.",
        500 | 501 | 503 => "WhatsApp has trouble of its own.",
        _ => "WhatsApp turned this device away.",
    }
}

impl Core {
    /// Closes the connection. `again` says whether a new one comes by itself.
    pub(crate) async fn close(&self, id: &str, line: &Line, reason: &str, again: bool) -> Result<(), ApiError> {
        // From here on the old connection has nothing more to say.
        line.turn.fetch_add(1, Ordering::Relaxed);
        if let Some(link) = line.link.lock().await.take() {
            link.stop().await;
        }
        *line.qr.lock() = None;
        *line.passkey.lock() = NO_PASSKEY;
        let late = !again && std::mem::take(&mut line.away.lock().untold);
        if line.online.swap(false, Ordering::Relaxed) || late {
            self.device_event(id, "device.disconnected", json!({ "reason": reason, "auto_reconnect": again })).await?;
        }
        Ok(())
    }

    /// No connection until somebody starts it again, also not after a restart. The number stays linked.
    pub async fn stop_device(&self, id: &str) -> Result<(), ApiError> {
        let line = self.line(id)?;
        line.stopped.store(true, Ordering::Relaxed);
        let row = id.to_owned();
        let sql = "INSERT OR IGNORE INTO stopped (device_id, at) VALUES (?1, ?2)";
        self.store.write(move |c| c.execute(sql, params![row, now()])).await?;
        self.close(id, &line, "stopped", false).await
    }

    /// Whether it was stopped.
    pub(crate) async fn allow(&self, id: &str, line: &Line) -> Result<bool, ApiError> {
        let was = line.stopped.swap(false, Ordering::Relaxed);
        if was {
            let row = id.to_owned();
            self.store.write(move |c| c.execute("DELETE FROM stopped WHERE device_id = ?1", [row])).await?;
        }
        Ok(was)
    }

    /// Does nothing to a device that is connected.
    pub async fn start_device(&self, id: &str) -> Result<(), ApiError> {
        let line = self.line(id)?;
        self.allow(id, &line).await?;
        if line.online.load(Ordering::Relaxed) {
            return Ok(());
        }
        self.reconnect(id).await
    }

    /// WhatsApp refuses the keys of a link that ended for ever. The next link begins with new ones, and everything else
    /// of the device stays.
    pub(crate) async fn new_keys(&self, id: &str, line: &Line) -> anyhow::Result<()> {
        let session = self.engine().create().await?;
        let row = id.to_owned();
        let sql = "UPDATE devices SET jid = NULL, session = ?2 WHERE id = ?1";
        self.store.write(move |c| c.execute(sql, params![row, session])).await?;
        let (old, core) = (line.session.swap(session, Ordering::Relaxed), self.arc());
        tokio::spawn(async move {
            tokio::time::sleep(CLOSING).await;
            if let Err(e) = core.engine().remove(old).await {
                tracing::debug!(error = %format!("{e:#}"), "the old keys were gone already");
            }
        });
        Ok(())
    }

    /// The connection was lost and the library tries again.
    pub(crate) async fn lost(&self, device: &str, line: &Arc<Line>, reason: String) -> anyhow::Result<()> {
        if !line.online.swap(false, Ordering::Relaxed) {
            return Ok(());
        }
        line.away.lock().lost(reason.clone());
        let data = json!({ "reason": reason, "auto_reconnect": true });
        let patience = self.device_settings(device).map_or(0, |s| s.tell_offline_after);
        if patience == 0 {
            return self.device_event(device, "device.disconnected", data).await;
        }
        line.away.lock().untold = true;
        // A page that somebody looks at shows it at once.
        self.tell("device.disconnected", device, vec![], data.clone());
        let (core, line, device) = (self.arc(), line.clone(), device.to_owned());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(patience.into())).await;
            let still = std::mem::take(&mut line.away.lock().untold);
            if still && let Err(e) = core.device_event(&device, "device.disconnected", data).await {
                tracing::error!(device, error = %format!("{e:#}"), "could not tell that a number is away");
            }
        });
        Ok(())
    }

    /// Another connection with the same login took over: a copy of this folder, or an old server that still runs.
    pub(crate) async fn replaced(&self, device: &str, line: &Line) -> anyhow::Result<()> {
        let again = line.away.lock().replaced();
        tracing::warn!(device, again, "another program uses the login of this device");
        self.close(device, line, "replaced", again).await.map_err(|e| anyhow::anyhow!(e.message))
    }

    /// WhatsApp did not let the number in, and did not end the link either.
    pub(crate) async fn refused(
        &self,
        device: &str,
        line: &Line,
        code: i32,
        said: Option<String>,
    ) -> anyhow::Result<()> {
        let said = said.map(|s| format!(" It said: {s}")).unwrap_or_default();
        let why = format!("{} (code {code}).{said}", words(code).trim_end_matches('.'));
        let new = line.away.lock().why.as_ref() != Some(&why);
        line.away.lock().lost(why.clone());
        line.online.store(false, Ordering::Relaxed);
        line.turn.fetch_add(1, Ordering::Relaxed);
        if let Some(link) = line.link.lock().await.take() {
            link.stop().await;
        }
        tracing::warn!(device, code, "WhatsApp did not let this number in");
        if new {
            let data = json!({ "reason": "refused", "code": code, "message": why, "auto_reconnect": true });
            self.device_event(device, "device.disconnected", data).await?;
        }
        Ok(())
    }

    pub(crate) async fn appear(&self, device: &str, online: bool) -> Result<(), ApiError> {
        let presence = if online { Presence::Online } else { Presence::Offline };
        self.online_link(device).await?.act(Action::ProfilePresence(ProfilePresence { presence })).await?;
        Ok(())
    }

    /// Shows every number once a day that would never be seen online.
    pub(crate) fn show_use(self: &Arc<Self>) {
        for device in self.line_ids() {
            let (Ok(line), Ok(own)) = (self.line(&device), self.device_settings(&device)) else { continue };
            let due = line.shown.load(Ordering::Relaxed) + SHOWN_EVERY <= now();
            if own.show_online || !due || !line.online.load(Ordering::Relaxed) {
                continue;
            }
            line.shown.store(now(), Ordering::Relaxed);
            let core = self.clone();
            tokio::spawn(async move {
                if let Err(e) = core.appear(&device, true).await {
                    return tracing::warn!(device, error = e.message, "could not show that the number is in use");
                }
                tokio::time::sleep(SHOWN_FOR).await;
                // Somebody may have asked for more in the meantime. A new connection begins offline.
                if core.device_settings(&device).is_ok_and(|own| !own.show_online) {
                    let _ = core.appear(&device, false).await;
                }
            });
        }
    }

    /// Linked numbers that nobody stopped and that are away for too long get a new connection, as soon as WhatsApp can
    /// be reached.
    pub(crate) async fn bring_back(self: &Arc<Self>) -> anyhow::Result<()> {
        let sql = "SELECT id FROM devices WHERE jid IS NOT NULL";
        let linked: Vec<String> =
            self.store.read(|c| c.prepare_cached(sql)?.query_map([], |r| r.get(0))?.collect()).await?;
        for id in linked {
            let Ok(line) = self.line(&id) else { continue };
            let busy = line.online.load(Ordering::Relaxed) || line.stopped.load(Ordering::Relaxed);
            {
                let mut away = line.away.lock();
                if busy || away.next > now() {
                    continue;
                }
                // Looked at again soon when WhatsApp cannot be reached now.
                away.next = now() + 20;
            }
            let core = self.clone();
            tokio::spawn(async move {
                let proxy = core.proxy(&id).ok().flatten();
                if !core.reach(proxy.as_ref()).await.reachable {
                    return;
                }
                if let Err(e) = core.reconnect_for(&id, "away").await {
                    tracing::warn!(device = id, error = e.message, "could not connect again");
                }
            });
        }
        Ok(())
    }

    /// Opens the connections of a server that starts. All at once would look like an attack from one address.
    pub(crate) async fn open_all(&self, linked: Vec<(String, Arc<Line>)>) {
        const TOGETHER: usize = 10;
        const APART: Duration = Duration::from_millis(200);
        let open = async |core: &Core, id: &str, line: &Arc<Line>| {
            if let Err(e) = core.connect(id, line).await {
                tracing::error!(device = id, error = %format!("{e:#}"), "could not open the device");
            }
        };
        let mut waiting = linked.into_iter();
        for (id, line) in waiting.by_ref().take(TOGETHER) {
            open(self, &id, &line).await;
        }
        let core = self.arc();
        tokio::spawn(async move {
            for (id, line) in waiting {
                tokio::time::sleep(APART).await;
                open(&core, &id, &line).await;
            }
        });
    }

    /// Tests do not wait for the next try.
    #[doc(hidden)]
    pub fn hurry(&self, id: &str) {
        if let Ok(line) = self.line(id) {
            let mut away = line.away.lock();
            away.next = if away.gave_up() { away.next } else { 0 };
        }
    }

    /// Why a device that is asked for something has no connection.
    pub(crate) fn not_ready(&self, device: &str) -> ApiError {
        let line = self.line(device);
        if line.as_ref().is_ok_and(|l| l.stopped.load(Ordering::Relaxed)) {
            let text = format!("The device \"{device}\" is stopped. Start it with POST /v1/devices/{device}/start.");
            return ApiError::new(409, "DEVICE_STOPPED", text);
        }
        let why = line.ok().and_then(|l| l.away.lock().why.clone()).map(|w| format!(" {w}")).unwrap_or_default();
        let text = format!("The device \"{device}\" is not connected to WhatsApp.{why}");
        ApiError::new(409, "DEVICE_NOT_READY", text)
    }
}

/// Words for the end of a link. WhatsApp gives a number and no reason.
pub(crate) fn ended(code: i32) -> Value {
    match code {
        403 => "WhatsApp locked this account. Open WhatsApp on the phone, it says what to do. Then link it again.",
        _ => "The phone removed this device, or WhatsApp did, as it does when a phone was not used for 14 days.",
    }
    .into()
}
