//! What Wigwag needs from a WhatsApp connection. The linked-device engine, the planned Cloud API engine and the
//! fake one used in tests all sit behind these traits.

mod actions;
mod careful;
mod channel;
mod compose;
pub mod fake;
pub mod linked;
pub mod moved;
mod news;
pub mod proxy;
mod read;
mod voice;
mod world;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use async_channel::{Receiver, Sender};
use async_trait::async_trait;
use serde_json::Value;

use crate::content::{Content, Extras};
use crate::core::ApiError;
use crate::ops::types::{Address, Origin};
use crate::ops::whatsapp::Action;

pub use proxy::{Proxy, Reach};

#[derive(Debug, Clone)]
pub enum LinkEvent {
    /// A new code to scan. The previous one stops working.
    Qr {
        code: String,
        ttl: Duration,
    },
    /// A fault in the connection. A part of it may have stopped, so it has to be made anew.
    Broken,
    /// The code expired without a scan.
    QrExpired,
    /// A phone was just linked. `business` when it runs WhatsApp Business.
    Paired {
        business: bool,
    },
    /// The phone scanned the code and no link came of it. `reason` is a word for programs, `todo` a sentence for people.
    LinkFailed {
        reason: &'static str,
        message: String,
        todo: &'static str,
    },
    Online {
        jid: String,
        name: String,
    },
    Offline {
        reason: String,
    },
    LoggedOut {
        reason: String,
        code: i32,
        /// WhatsApp said so when this device tried to connect, not while it was online.
        on_connect: bool,
    },
    /// Another connection with the same login took the place of this one.
    Replaced,
    /// WhatsApp did not let this number in, and gave this number for the reason. The link itself still counts.
    Refused {
        code: i32,
        said: Option<String>,
    },
    /// WhatsApp does not let this number connect for a while.
    Banned {
        code: i32,
        reason: String,
        seconds: u64,
    },
    /// Somebody deleted a message on the phone, for themselves only.
    Removed {
        id: String,
    },
    /// WhatsApp refuses this version of the client. Wigwag needs an update.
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
        /// WhatsApp's hidden id of the same person.
        lid: Option<String>,
        read: bool,
        at: i64,
    },
    /// WhatsApp limits this number. `until` is unix seconds when WhatsApp says so. `None` in `reason` lifts it.
    Restricted {
        until: Option<i64>,
        reason: Option<String>,
    },
    /// A watched person came online or went away.
    Presence {
        who: String,
        online: bool,
        last_seen: Option<i64>,
    },
    /// `state` is `composing`, `recording` or `paused`.
    Typing {
        chat: String,
        who: String,
        lid: Option<String>,
        state: &'static str,
    },
    /// `event` is `group.participants`, `group.info` or `group.joined`, `data` what changed.
    Group {
        event: &'static str,
        data: Value,
    },
    Call(CallNews),
    People(Vec<Known>),
    Chat {
        chat: String,
        change: ChatChange,
        /// Part of what the phone lists after linking, and nothing that happens now.
        old: bool,
    },
    Past(Past),
    /// Linking this number needs a passkey that is registered with it.
    Passkey(Passkey),
    /// Views, reactions and votes of a channel that is followed live.
    Channel {
        event: &'static str,
        data: Value,
    },
    /// A person changed something about themselves, or a message was starred on the phone.
    Person {
        event: &'static str,
        data: Value,
    },
    /// A label or the chats that carry it changed on another device.
    Label {
        event: &'static str,
        data: Value,
    },
}

#[derive(Debug, Clone)]
pub enum Passkey {
    /// The browser has to answer this challenge, a `PublicKeyCredentialRequestOptions` in JSON.
    Asked(String),
    /// The person compares this code with the phone. Not needed when `known`.
    Compare {
        code: String,
        known: bool,
    },
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct CallNews {
    pub id: String,
    pub from: String,
    /// WhatsApp's own address of the one who started the call, needed to decline it.
    pub creator: String,
    pub by: String,
    pub group: Option<String>,
    /// `offer`, `accept`, `reject` or `terminate`.
    pub step: &'static str,
    pub video: bool,
    pub reason: Option<String>,
    pub platform: Option<String>,
    pub version: Option<String>,
    pub at: i64,
    /// It rang while this number was not connected.
    pub missed: bool,
}

/// What WhatsApp knows about the name of a person.
#[derive(Debug, Clone, Default)]
pub struct Known {
    pub id: String,
    pub lid: Option<String>,
    /// From the address book of the phone.
    pub saved_name: Option<String>,
    /// The name the person chose.
    pub own_name: Option<String>,
    pub username: Option<String>,
    /// No longer in the address book.
    pub removed: bool,
}

/// Something done to a chat on the phone or on another linked device.
#[derive(Debug, Clone)]
pub enum ChatChange {
    Archived(bool),
    Pinned(bool),
    /// Unix seconds, 0 for not muted, -1 for always.
    Muted(i64),
    Read(bool),
    Cleared,
    Deleted,
}

/// Chats and messages from before this device was linked, or asked for later.
#[derive(Debug, Clone, Default)]
pub struct Past {
    pub chats: Vec<PastChat>,
    pub messages: Vec<Inbound>,
    pub people: Vec<Known>,
    /// 0 to 100 while the phone sends the first copy.
    pub progress: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct PastChat {
    pub id: String,
    pub name: Option<String>,
    pub last_at: Option<i64>,
    pub unread: u32,
    pub archived: bool,
    pub pinned_at: Option<i64>,
    pub muted_until: Option<i64>,
    pub disappearing: u32,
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
    /// The sharper copy of a picture or video, which comes right after the first one.
    Finer {
        target: String,
        content: Box<Content>,
    },
    /// Somebody pinned a message for everybody in the chat, or took the pin off.
    Pin {
        target: String,
        on: bool,
    },
    /// Somebody set the disappearing messages of the chat. 0 is off.
    Timer {
        seconds: u32,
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
    /// WhatsApp's hidden id of the writer, when the message names both.
    pub sender_lid: Option<String>,
    pub origin: Option<Origin>,
    /// WhatsApp's own form of the message, for its files and for quoting it.
    pub raw: Option<Vec<u8>>,
    pub at: i64,
}

impl Inbound {
    /// The same message, when nobody here can know what it says.
    pub fn unreadable(&self, reason: &str) -> Self {
        let content = Content::Unreadable { reason: reason.into() };
        Self { content, change: None, reply_to: None, mentions: Vec::new(), origin: None, raw: None, ..self.clone() }
    }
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

/// 60 ms of sound, 16 kHz and mono. Every frame of a call has this many samples.
pub const FRAME: usize = 960;

/// One picture of a video call.
#[derive(Debug, Clone)]
pub struct Picture {
    /// Quarter turns, 0 to 3.
    pub turns: u8,
    /// A complete H.264 access unit with its start codes.
    pub data: Vec<u8>,
}

/// The ends of a call that Wigwag holds.
pub struct Wires {
    /// What the other side hears.
    pub mic: Receiver<Vec<i16>>,
    pub speaker: Sender<Vec<i16>>,
    /// Pictures to and from the other side, for a video call.
    pub camera: Option<(Receiver<Picture>, Sender<Picture>)>,
}

#[derive(Debug, Clone)]
pub enum TalkNews {
    /// Both sides agreed and the sound can flow.
    Connected,
    /// The other side needs a complete picture to go on.
    Keyframe,
    PeerMuted(bool),
    Failed(String),
}

/// A call this device takes part in.
#[async_trait]
pub trait Talk: Send + Sync {
    fn id(&self) -> &str;
    /// Nothing once the call is over.
    async fn news(&self) -> Option<TalkNews>;
    async fn hang_up(&self);
    async fn mute(&self, on: bool) -> Result<()>;
    /// Asks the other side for a complete picture.
    fn ask_keyframe(&self);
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
    async fn dial(&self, to: &str, wires: Wires) -> Result<Arc<dyn Talk>, ApiError>;
    /// Answers a call that is ringing.
    async fn pick_up(&self, call: &str, wires: Wires) -> Result<Arc<dyn Talk>, ApiError>;
    async fn pair_code(&self, phone: &str) -> Result<String>;
    /// Hands over what the browser answered to the challenge, with the id of the passkey it used.
    async fn answer_passkey(&self, answer: Vec<u8>, credential: Vec<u8>) -> Result<()>;
    /// The person confirmed the code.
    async fn confirm_passkey(&self) -> Result<()>;
    /// Whether WhatsApp confirmed that the phone no longer lists this device.
    async fn logout(&self) -> bool;
    async fn stop(&self);
}

#[async_trait]
pub trait Engine: Send + Sync {
    async fn create(&self) -> Result<i32>;
    /// Makes a session from the keys of another gateway.
    async fn adopt(&self, keys: &moved::Keys) -> Result<moved::Adopted>;
    /// `shown` is the name the phone lists under Linked devices. It counts when a number is linked.
    async fn open(
        &self,
        device: &str,
        session: i32,
        proxy: Option<&Proxy>,
        shown: &str,
        sink: Arc<dyn Sink>,
    ) -> Result<Arc<dyn Link>>;
    async fn remove(&self, session: i32) -> Result<()>;
    /// Whether WhatsApp answers, through this proxy or directly.
    async fn reach(&self, proxy: Option<&Proxy>) -> Reach {
        proxy::reach(proxy).await
    }

    /// Asks WhatsApp which version it serves now. True when links opened from here on use a newer one than before.
    async fn renew(&self) -> Result<bool> {
        Ok(false)
    }
}
