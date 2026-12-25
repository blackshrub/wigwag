//! What Kabar needs from a WhatsApp connection. The linked-device engine, the planned Cloud API engine and the
//! fake one used in tests all sit behind these traits.

mod actions;
mod compose;
pub mod fake;
pub mod linked;
mod read;
mod world;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;

use crate::content::{Content, Extras};
use crate::core::ApiError;
use crate::ops::types::Address;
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

/// A change to an earlier message.
#[derive(Debug, Clone)]
pub enum Change {
    /// An empty emoji takes the reaction back.
    Reaction {
        target: String,
        emoji: String,
    },
    Edit {
        target: String,
        content: Box<Content>,
    },
    /// `by_admin` when WhatsApp says that an admin of the group did it.
    Revoke {
        target: String,
        by_admin: bool,
    },
    /// Encrypted with the secret that came with the poll.
    Vote {
        target: String,
        sealed: Vec<u8>,
        nonce: Vec<u8>,
    },
    /// An answer to an event, encrypted the same way.
    Answer {
        target: String,
        sealed: Vec<u8>,
        nonce: Vec<u8>,
    },
    /// Something between WhatsApp programs that people never see.
    Nothing,
}

#[derive(Debug, Clone)]
pub struct Inbound {
    pub id: String,
    pub chat: String,
    pub sender: String,
    pub from_me: bool,
    pub name: String,
    pub content: Content,
    /// When set, this is no message of its own.
    pub change: Option<Change>,
    pub reply_to: Option<String>,
    pub mentions: Vec<Address>,
    /// WhatsApp's own form of the message, for its files and for quoting it.
    pub raw: Option<Vec<u8>>,
    pub at: i64,
}

/// The message an outgoing one answers.
#[derive(Debug, Clone)]
pub struct Quote {
    pub id: String,
    pub author: String,
    pub raw: Option<Vec<u8>>,
    pub text: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Outgoing {
    pub id: String,
    pub chat: String,
    pub content: Content,
    pub extras: Extras,
    pub reply: Option<Quote>,
    /// What `Link::prepare` made of it earlier.
    pub raw: Option<Vec<u8>>,
}

/// A vote and what is needed to open it.
#[derive(Debug, Clone)]
pub struct Sealed {
    pub message: String,
    /// Nothing when this number asked the question.
    pub author: Option<String>,
    pub voter: String,
    pub secret: Option<String>,
    pub raw: Option<Vec<u8>>,
    pub options: Vec<String>,
    pub is_event: bool,
    pub sealed: Vec<u8>,
    pub nonce: Vec<u8>,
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
    /// Uploads the files of a message and returns WhatsApp's own form of it.
    async fn prepare(&self, message: &Outgoing) -> Result<Vec<u8>, SendFailure>;
    async fn send(&self, message: &Outgoing) -> Result<(), SendFailure>;
    /// Fetches the file of a message into `to`.
    async fn download(&self, raw: &[u8], to: PathBuf) -> Result<(), ApiError>;
    /// The chosen options of a vote, or `going`, `not_going` or `maybe` for an event.
    async fn unseal(&self, vote: Sealed) -> Option<Vec<String>>;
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
