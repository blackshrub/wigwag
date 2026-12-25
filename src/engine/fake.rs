//! An engine without WhatsApp, for tests and for trying the dashboard with `--demo`.
//! Numbers that end in 463 are refused the way WhatsApp refuses a new chat from a restricted number.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;

use crate::content::Content;
use crate::core::ApiError;
use crate::ops::whatsapp::Action;

use super::world::World;
use super::{
    Engine, Inbound, Link, LinkEvent, Outgoing, Passkey, Past, PastChat, Proxy, Reach, Sealed, SendFailure, Sink,
};

#[derive(Default)]
pub struct Fake {
    next: AtomicI32,
    /// How many times each message id reached "WhatsApp". WhatsApp itself drops repeats of an id.
    pub seen: Arc<Mutex<HashMap<String, u32>>>,
    /// When set, messages reach WhatsApp but its answer is lost, like a crash or a dead socket.
    pub lose_answers: Arc<AtomicBool>,
    pub world: Arc<Mutex<World>>,
    /// Everything "WhatsApp" accepted, in order.
    pub sent: Arc<Mutex<Vec<Outgoing>>>,
    /// How long an upload takes, in milliseconds.
    pub upload_ms: Arc<AtomicU64>,
    sinks: Arc<Mutex<HashMap<String, Arc<dyn Sink>>>>,
    /// When set, "WhatsApp" refuses this version until it is renewed.
    pub outdated: AtomicBool,
}

impl Fake {
    /// A new process talking to the same "WhatsApp".
    pub fn remembering(earlier: &Fake) -> Self {
        Self { seen: earlier.seen.clone(), world: earlier.world.clone(), ..Self::default() }
    }

    /// Anything else "WhatsApp" can tell a device.
    pub async fn tell(&self, device: &str, event: LinkEvent) {
        let sink = self.sinks.lock().unwrap().get(device).cloned();
        if let Some(sink) = sink {
            sink.event(device, event).await;
        }
    }

    /// Lets something arrive on a device, as if someone had sent it.
    pub async fn deliver(&self, device: &str, message: Inbound) -> Result<()> {
        let sink = self.sinks.lock().unwrap().get(device).cloned();
        match sink {
            Some(sink) => sink.inbound(device, vec![message]).await,
            None => anyhow::bail!("the device {device} was never opened"),
        }
    }
}

struct FakeLink {
    device: String,
    jid: String,
    world: Arc<Mutex<World>>,
    sink: Arc<dyn Sink>,
    seen: Arc<Mutex<HashMap<String, u32>>>,
    sent: Arc<Mutex<Vec<Outgoing>>>,
    upload_ms: Arc<AtomicU64>,
    lose_answers: Arc<AtomicBool>,
}

#[async_trait]
impl Engine for Fake {
    async fn create(&self) -> Result<i32> {
        Ok(self.next.fetch_add(1, Ordering::Relaxed) + 1)
    }

    async fn reach(&self, proxy: Option<&Proxy>) -> Reach {
        let refused = proxy.is_some_and(|p| p.whole().contains("unreachable"));
        let error = refused.then(|| "connection refused".to_owned());
        Reach { reachable: !refused, status: (!refused).then_some(200), took_ms: 1, error }
    }

    async fn open(
        &self,
        device: &str,
        session: i32,
        _proxy: Option<&Proxy>,
        sink: Arc<dyn Sink>,
    ) -> Result<Arc<dyn Link>> {
        let link = Arc::new(FakeLink {
            device: device.into(),
            jid: format!("62800000{session:04}@s.whatsapp.net"),
            world: self.world.clone(),
            sink: sink.clone(),
            seen: self.seen.clone(),
            sent: self.sent.clone(),
            upload_ms: self.upload_ms.clone(),
            lose_answers: self.lose_answers.clone(),
        });
        self.sinks.lock().unwrap().insert(device.into(), sink.clone());
        let device = device.to_owned();
        let outdated = self.outdated.load(Ordering::Relaxed);
        tokio::spawn(async move {
            if outdated {
                return sink.event(&device, LinkEvent::Outdated).await;
            }
            let code = format!("kabar-demo-{session}");
            sink.event(&device, LinkEvent::Qr { code, ttl: Duration::from_secs(20) }).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            let jid = format!("62800000{session:04}@s.whatsapp.net");
            sink.event(&device, LinkEvent::Paired { business: true }).await;
            sink.event(&device, LinkEvent::Online { jid, name: "Demo".into() }).await;
        });
        Ok(link)
    }

    async fn remove(&self, _session: i32) -> Result<()> {
        Ok(())
    }

    async fn renew(&self) -> Result<bool> {
        Ok(self.outdated.swap(false, Ordering::Relaxed))
    }
}

#[async_trait]
impl Link for FakeLink {
    async fn prepare(&self, message: &Outgoing) -> Result<Vec<u8>, SendFailure> {
        tokio::time::sleep(Duration::from_millis(self.upload_ms.load(Ordering::Relaxed))).await;
        let mut content = message.content.clone();
        for media in content.files() {
            let there = media.file.as_ref().is_some_and(|path| path.is_file());
            if !there {
                return Err(SendFailure::Permanent { code: "MEDIA_NOT_FOUND", reason: "The file is gone.".into() });
            }
        }
        Ok(serde_json::to_vec(&content).unwrap_or_default())
    }

    /// The raw form of a simulated message is the file itself.
    async fn download(&self, raw: &[u8], to: PathBuf) -> Result<(), ApiError> {
        tokio::fs::write(to, raw).await.map_err(|e| anyhow::Error::from(e).into())
    }

    /// A simulated vote is not encrypted: it is the numbers of the chosen options.
    async fn unseal(&self, vote: Sealed) -> Option<Vec<String>> {
        if vote.is_event {
            return String::from_utf8(vote.sealed).ok().map(|word| vec![word]);
        }
        Some(vote.sealed.iter().filter_map(|i| vote.options.get(usize::from(*i))).cloned().collect())
    }

    async fn send(&self, message: &Outgoing) -> Result<(), SendFailure> {
        *self.seen.lock().unwrap().entry(message.id.clone()).or_default() += 1;
        if self.lose_answers.load(Ordering::Relaxed) {
            return Ok(());
        }
        let refused = message.chat.split('@').next().is_some_and(|n| n.ends_with("463")).then(|| "463".to_owned());
        let accepted = refused.is_none();
        if accepted {
            self.sent.lock().unwrap().push(message.clone());
        }
        self.sink.event(&self.device, LinkEvent::Ack { id: message.id.clone(), refused }).await;
        if accepted {
            let (sink, device, id, chat) =
                (self.sink.clone(), self.device.clone(), message.id.clone(), message.chat.clone());
            tokio::spawn(async move {
                for read in [false, true] {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    let event = LinkEvent::Receipt {
                        ids: vec![id.clone()],
                        chat: chat.clone(),
                        from: chat.clone(),
                        lid: None,
                        read,
                        at: crate::core::now(),
                    };
                    sink.event(&device, event).await;
                }
            });
        }
        Ok(())
    }

    async fn act(&self, action: Action) -> Result<Value, ApiError> {
        if let Action::AskHistory(ask) = &action {
            // The phone knows one message from a minute earlier.
            let (sink, device, chat, at) = (self.sink.clone(), self.device.clone(), ask.chat.clone(), ask.at - 60);
            let earlier = Inbound {
                id: format!("BEFORE-{}", ask.id),
                sender: chat.clone(),
                chat: chat.clone(),
                from_me: false,
                name: String::new(),
                content: Content::Text { text: "An older message".into(), link_preview: false },
                change: None,
                reply_to: None,
                mentions: vec![],
                sender_lid: None,
                origin: None,
                raw: None,
                at,
            };
            let chat = PastChat { id: chat, last_at: Some(at), ..PastChat::default() };
            let past = Past { chats: vec![chat], messages: vec![earlier], ..Past::default() };
            tokio::spawn(async move { sink.event(&device, LinkEvent::Past(past)).await });
        }
        self.world.lock().unwrap().act(&self.jid, action)
    }

    async fn pair_code(&self, _phone: &str) -> Result<String> {
        Ok("DEMO2345".into())
    }

    async fn answer_passkey(&self, _answer: Vec<u8>, _credential: Vec<u8>) -> Result<()> {
        let (sink, device) = (self.sink.clone(), self.device.clone());
        let compare = Passkey::Compare { code: "DEMO-2345".into(), known: false };
        tokio::spawn(async move { sink.event(&device, LinkEvent::Passkey(compare)).await });
        Ok(())
    }

    async fn confirm_passkey(&self) -> Result<()> {
        let (sink, device, jid) = (self.sink.clone(), self.device.clone(), self.jid.clone());
        tokio::spawn(async move { sink.event(&device, LinkEvent::Online { jid, name: "Demo".into() }).await });
        Ok(())
    }

    async fn logout(&self) {}
    async fn stop(&self) {}
}
