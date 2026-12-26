//! What people see between two messages: "typing", and whether somebody is online.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use schemars::JsonSchema;
use serde::Serialize;
use tokio::time::{Instant, sleep, timeout_at};

use crate::content::Content;
use crate::core::{ApiError, Core, Line, STATUS};
use crate::engine::{Link, Outgoing};
use crate::ops::types::{Address, Typing};
use crate::ops::whatsapp::{Action, ChatTyping, ContactWatch};

/// WhatsApp stops showing it after some twenty seconds.
const AGAIN: Duration = Duration::from_secs(10);
/// How long WhatsApp has to say whether somebody is online. It says nothing about people who hide it.
const PATIENCE: Duration = Duration::from_secs(5);
pub const LONGEST: u32 = 600;

/// Counts a chat that shows "typing", also when its work ends in a fault.
struct Typer<'a>(&'a AtomicUsize);

impl Drop for Typer<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Shows it until the time is over. A connection that breaks in between ends it earlier.
async fn show(link: &dyn Link, chat: &str, state: Typing, time: Duration) -> Result<(), ApiError> {
    let end = Instant::now() + time;
    loop {
        link.act(Action::ChatTyping(ChatTyping { chat: Address(chat.into()), state, seconds: None })).await?;
        let left = end.saturating_duration_since(Instant::now());
        sleep(left.min(AGAIN)).await;
        if left <= AGAIN {
            return Ok(());
        }
    }
}

impl Line {
    /// What a person sees before a message comes.
    pub(crate) async fn type_first(&self, link: &dyn Link, out: &Outgoing, seconds: u32) {
        if out.chat == STATUS || out.chat.ends_with("@newsletter") {
            return;
        }
        let state = if matches!(out.content, Content::Voice { .. }) { Typing::Recording } else { Typing::Typing };
        self.typers.fetch_add(1, Ordering::Relaxed);
        let _typer = Typer(&self.typers);
        // Its place in the queue is free for another chat.
        self.wake.notify_one();
        if let Err(e) = show(link, &out.chat, state, Duration::from_secs(seconds.into())).await {
            tracing::debug!(error = e.message, "could not show typing");
        }
    }
}

/// Whether somebody is online now.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Seen {
    /// `online`, `offline`, or `unknown` when WhatsApp says nothing: the person hides it, or never wrote with this number.
    pub state: &'static str,
    /// Unix time in seconds. Empty when the person hides it.
    pub last_seen: Option<i64>,
}

impl Core {
    /// Keeps "typing" on for the time that was asked for, or ends it. The answer to the caller does not wait for this.
    pub(crate) fn keep_typing(&self, device: &str, wish: ChatTyping) {
        let Ok(line) = self.line(device) else { return };
        let mut all = line.typing.lock();
        if let Some(earlier) = all.remove(&wish.chat.0) {
            earlier.abort();
        }
        let Some(seconds) = wish.seconds.filter(|s| *s > 0 && wish.state != Typing::Stopped) else { return };
        let (core, device, chat) = (self.arc(), device.to_owned(), wish.chat.0.clone());
        let task = tokio::spawn(async move {
            let Ok(link) = core.online_link(&device).await else { return };
            if show(link.as_ref(), &chat, wish.state, Duration::from_secs(seconds.into())).await.is_ok() {
                let stop = ChatTyping { chat: Address(chat.clone()), state: Typing::Stopped, seconds: None };
                let _ = link.act(Action::ChatTyping(stop)).await;
            }
            if let Ok(line) = core.line(&device) {
                let own = tokio::task::id();
                let mut all = line.typing.lock();
                if all.get(&chat).is_some_and(|task| task.id() == own) {
                    all.remove(&chat);
                }
            }
        });
        all.insert(wish.chat.0, task.abort_handle());
    }

    /// Asks WhatsApp whether a person is online. It tells this only to a number that shows as online itself.
    pub async fn seen_online(&self, device: &str, contact: Address) -> Result<Seen, ApiError> {
        let contact = Address(self.known_as(device, contact.0)?);
        let hidden = self.lid_of(device, &contact.0)?;
        let always = self.device_settings(device)?.show_online;
        if !always {
            self.appear(device, true).await?;
        }
        let mut notices = self.subscribe();
        let asked = self.act(device, ContactWatch { contact: contact.clone() }).await;
        let end = Instant::now() + PATIENCE;
        let mut seen = Seen { state: "unknown", last_seen: None };
        while asked.is_ok()
            && let Ok(Ok(news)) = timeout_at(end, notices.recv()).await
        {
            let who = news.data["from"].as_str();
            let this = who == Some(contact.0.as_str()) || (who.is_some() && who == hidden.as_deref());
            if news.event == "presence" && news.device_id == device && this {
                seen.state = if news.data["state"] == "available" { "online" } else { "offline" };
                seen.last_seen = news.data["last_seen"].as_str().and_then(|t| crate::schedule::moment(t, None).ok());
                break;
            }
        }
        if !always {
            self.appear(device, false).await?;
        }
        asked.map(|_| seen)
    }
}
