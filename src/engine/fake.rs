//! An engine without WhatsApp, for tests and for trying the dashboard with `--demo`.
//! Numbers that end in 463 are refused the way WhatsApp refuses a new chat from a restricted number.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;

use crate::core::ApiError;
use crate::ops::whatsapp::Action;

use super::world::World;
use super::{Engine, Link, LinkEvent, Outgoing, SendFailure, Sink};

#[derive(Default)]
pub struct Fake {
    next: AtomicI32,
    /// How many times each message id reached "WhatsApp". WhatsApp itself drops repeats of an id.
    pub seen: Arc<Mutex<HashMap<String, u32>>>,
    /// When set, messages reach WhatsApp but its answer is lost, like a crash or a dead socket.
    pub lose_answers: Arc<AtomicBool>,
    pub world: Arc<Mutex<World>>,
    /// When set, "WhatsApp" refuses this version until it is renewed.
    pub outdated: AtomicBool,
}

impl Fake {
    /// A new process talking to the same "WhatsApp".
    pub fn remembering(earlier: &Fake) -> Self {
        Self { seen: earlier.seen.clone(), world: earlier.world.clone(), ..Self::default() }
    }
}

struct FakeLink {
    device: String,
    jid: String,
    world: Arc<Mutex<World>>,
    sink: Arc<dyn Sink>,
    seen: Arc<Mutex<HashMap<String, u32>>>,
    lose_answers: Arc<AtomicBool>,
}

#[async_trait]
impl Engine for Fake {
    async fn create(&self) -> Result<i32> {
        Ok(self.next.fetch_add(1, Ordering::Relaxed) + 1)
    }

    async fn open(&self, device: &str, session: i32, sink: Arc<dyn Sink>) -> Result<Arc<dyn Link>> {
        let link = Arc::new(FakeLink {
            device: device.into(),
            jid: format!("62800000{session:04}@s.whatsapp.net"),
            world: self.world.clone(),
            sink: sink.clone(),
            seen: self.seen.clone(),
            lose_answers: self.lose_answers.clone(),
        });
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
    async fn send(&self, message: &Outgoing) -> Result<(), SendFailure> {
        *self.seen.lock().unwrap().entry(message.id.clone()).or_default() += 1;
        if self.lose_answers.load(Ordering::Relaxed) {
            return Ok(());
        }
        let refused = message.chat.split('@').next().is_some_and(|n| n.ends_with("463")).then(|| "463".to_owned());
        let accepted = refused.is_none();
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
        self.world.lock().unwrap().act(&self.jid, action)
    }

    async fn pair_code(&self, _phone: &str) -> Result<String> {
        Ok("DEMO2345".into())
    }

    async fn logout(&self) {}
    async fn stop(&self) {}
}
