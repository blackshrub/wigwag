//! What Kabar needs from a WhatsApp connection. The linked-device engine, the planned Cloud API engine and the
//! fake one used in tests all sit behind these traits.

mod actions;
pub mod fake;
pub mod linked;
mod world;

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;

use crate::core::ApiError;
use crate::ops::whatsapp::Action;

#[derive(Debug, Clone)]
pub enum LinkEvent {
    /// A new code to scan. The previous one stops working.
    Qr {
        code: String,
        ttl: Duration,
    },
    /// The code expired without a scan.
    QrExpired,
    Online {
        jid: String,
        name: String,
    },
    Offline {
        reason: String,
    },
    LoggedOut {
        reason: String,
    },
    /// WhatsApp refuses this version of the client. Kabar needs an update.
    Outdated,
    /// WhatsApp answered an outgoing message: accepted, or refused with a code.
    Ack {
        id: String,
        refused: Option<String>,
    },
    Receipt {
        ids: Vec<String>,
        chat: String,
        from: String,
        read: bool,
        at: i64,
    },
    /// WhatsApp limits this number. `until` is unix seconds when WhatsApp says so. `None` in `reason` lifts it.
    Restricted {
        until: Option<i64>,
        reason: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct Inbound {
    pub id: String,
    pub chat: String,
    pub sender: String,
    pub from_me: bool,
    pub name: String,
    pub kind: String,
    pub text: Option<String>,
    pub at: i64,
}

#[derive(Debug, Clone)]
pub struct Outgoing {
    pub id: String,
    pub chat: String,
    pub text: String,
    pub reply_to: Option<(String, String)>,
}

#[derive(Debug)]
pub enum SendFailure {
    /// Nothing is wrong with the message. Try the same id again later.
    Retry(String),
    /// Trying again cannot help.
    Permanent { code: &'static str, reason: String },
}

#[async_trait]
pub trait Sink: Send + Sync {
    async fn event(&self, device: &str, event: LinkEvent);
    /// Returns only after the messages are on disk. An error makes WhatsApp deliver them again.
    async fn inbound(&self, device: &str, batch: Vec<Inbound>) -> Result<()>;
}

#[async_trait]
pub trait Link: Send + Sync {
    async fn send(&self, message: &Outgoing) -> Result<(), SendFailure>;
    /// One question to WhatsApp, such as creating a group. The answer has the shape the action promises.
    async fn act(&self, action: Action) -> Result<Value, ApiError>;
    async fn pair_code(&self, phone: &str) -> Result<String>;
    async fn logout(&self);
    async fn stop(&self);
}

#[async_trait]
pub trait Engine: Send + Sync {
    async fn create(&self) -> Result<i32>;
    async fn open(&self, device: &str, session: i32, sink: Arc<dyn Sink>) -> Result<Arc<dyn Link>>;
    async fn remove(&self, session: i32) -> Result<()>;

    /// Asks WhatsApp which version it serves now. True when links opened from here on use a newer one than before.
    async fn renew(&self) -> Result<bool> {
        Ok(false)
    }
}
