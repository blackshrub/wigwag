//! Calls over the protocol library: its events and its sound and picture channels, in Wigwag's words.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use async_channel::{Receiver, Sender};
use async_trait::async_trait;
use whatsapp_rust::prelude::Client;
use whatsapp_rust::types::call::CallAction;
use whatsapp_rust::types::events::Event;
use whatsapp_rust::voip::{
    CallEvent, CallEvents, CallHandle, KeyframeUrgency, TimedVideoFrame, VideoFrame, VideoSink, VideoSource,
};
use whatsapp_rust::{CallError, Jid};

use super::{Picture, Talk, TalkNews, Wires};
use crate::core::ApiError;

/// A call rings for at most a minute. The key inside its offer is needed to answer it.
const RINGS: Duration = Duration::from_secs(90);

/// The offers of the calls that ring now.
#[derive(Default)]
pub(super) struct Offers(Mutex<HashMap<String, (Instant, Arc<Event>)>>);

impl Offers {
    pub(super) fn note(&self, event: &Arc<Event>) {
        let Event::IncomingCall(call) = &**event else { return };
        let mut offers = self.0.lock().unwrap();
        offers.retain(|_, (since, _)| since.elapsed() < RINGS);
        match &call.action {
            CallAction::Offer { call_id, .. } if !call.offline => {
                offers.insert(call_id.clone(), (Instant::now(), event.clone()));
            }
            CallAction::Reject { call_id, .. } | CallAction::Terminate { call_id, .. } => {
                offers.remove(call_id);
            }
            _ => {}
        }
    }

    fn take(&self, call: &str) -> Option<Arc<Event>> {
        self.0.lock().unwrap().remove(call).map(|(_, event)| event)
    }
}

pub(super) fn direct(proxied: bool) -> Result<(), ApiError> {
    if !proxied {
        return Ok(());
    }
    let why = "This device uses a proxy, and the sound of a call would go around it. Remove the proxy to use calls.";
    Err(ApiError::new(409, "CALL_NEEDS_DIRECT", why))
}

fn failed(e: CallError) -> ApiError {
    match e {
        CallError::NoDevices => {
            ApiError::new(404, "NOT_ON_WHATSAPP", "This number has no phone or computer that WhatsApp can ring.")
        }
        CallError::VideoNotOffered => {
            ApiError::new(409, "CALL_HAS_NO_VIDEO", "This is a voice call. Answer it without video.")
        }
        CallError::CallEndedDuringSetup => {
            ApiError::new(409, "CALL_OVER", "The call ended while it was being answered.")
        }
        e => ApiError::new(502, "CALL_FAILED", format!("WhatsApp could not set up the call: {e}")),
    }
}

/// Pictures leave with the time they were taken, so a camera may use any pace.
struct Camera {
    timed: Receiver<TimedVideoFrame>,
    unused: Receiver<Vec<u8>>,
}

impl VideoSource for Camera {
    fn frames(&self) -> Receiver<Vec<u8>> {
        self.unused.clone()
    }

    fn timed_frames(&self) -> Option<Receiver<TimedVideoFrame>> {
        Some(self.timed.clone())
    }
}

struct Screen(Sender<VideoFrame>);

impl VideoSink for Screen {
    fn playout(&self) -> Sender<VideoFrame> {
        self.0.clone()
    }
}

fn film((from, to): (Receiver<Picture>, Sender<Picture>)) -> (Camera, Screen) {
    let ((send, timed), (_, unused)) = (async_channel::bounded(8), async_channel::bounded(1));
    let (show, shown) = async_channel::bounded::<VideoFrame>(8);
    tokio::spawn(async move {
        let start = Instant::now();
        while let Ok(picture) = from.recv().await {
            // The clock of video in RTP runs at 90 kHz and may wrap around.
            let timestamp = (start.elapsed().as_micros() * 9 / 100) as u32;
            let frame = TimedVideoFrame::builder().data(picture.data).timestamp(timestamp).orientation(picture.turns);
            if send.send(frame.build()).await.is_err() {
                return;
            }
        }
    });
    tokio::spawn(async move {
        while let Ok(frame) = shown.recv().await {
            let _ = to.try_send(Picture { turns: frame.orientation & 3, data: frame.data });
        }
    });
    (Camera { timed, unused }, Screen(show))
}

pub(super) async fn dial(client: &Client, to: &str, wires: Wires) -> Result<Arc<dyn Talk>, ApiError> {
    let bad = |_| ApiError::new(400, "INVALID_JID", "This address cannot be called.");
    let to: Jid = to.parse().map_err(bad)?;
    let voip = client.voip();
    let mut call = voip.call(&to);
    if let Some(camera) = wires.camera {
        let (camera, screen) = film(camera);
        call = call.video(camera, screen);
    }
    // With WhatsApp's own codec the first second of an answer can go missing. Every phone understands Opus too.
    let handle = call.audio_opus(wires.mic, wires.speaker).start().await.map_err(failed)?;
    Ok(Arc::new(Live::new(handle)))
}

pub(super) async fn pick_up(
    client: &Client,
    offers: &Offers,
    call: &str,
    wires: Wires,
) -> Result<Arc<dyn Talk>, ApiError> {
    let gone = || ApiError::new(409, "CALL_OVER", "This call is not ringing any more.");
    let event = offers.take(call).ok_or_else(gone)?;
    let Event::IncomingCall(offer) = &*event else { return Err(gone()) };
    let voip = client.voip();
    let mut answer = voip.accept(offer);
    if let Some(camera) = wires.camera {
        let (camera, screen) = film(camera);
        answer = answer.video(camera, screen);
    }
    let handle = answer.audio_opus(wires.mic, wires.speaker).start().await.map_err(failed)?;
    Ok(Arc::new(Live::new(handle)))
}

struct Live {
    events: tokio::sync::Mutex<Option<CallEvents>>,
    handle: CallHandle,
}

impl Live {
    fn new(handle: CallHandle) -> Self {
        Self { events: tokio::sync::Mutex::new(handle.take_events()), handle }
    }
}

#[async_trait]
impl Talk for Live {
    fn id(&self) -> &str {
        self.handle.call_id()
    }

    async fn news(&self) -> Option<TalkNews> {
        let mut events = self.events.lock().await;
        let events = events.as_mut()?;
        loop {
            let event = tokio::select! {
                biased;
                event = events.recv() => event.ok()?,
                () = self.handle.wait_ended() => return None,
            };
            return Some(match event {
                CallEvent::MediaConnected => TalkNews::Connected,
                CallEvent::VideoKeyframeNeeded => TalkNews::Keyframe,
                CallEvent::PeerMuteChanged { muted, .. } => TalkNews::PeerMuted(muted),
                CallEvent::MediaSetupFailed(why) => TalkNews::Failed(why),
                CallEvent::RelayAllocateFailed(code) => {
                    TalkNews::Failed(format!("the media server refused it: {code}"))
                }
                CallEvent::RelayAllocateTimedOut | CallEvent::RelayReconnectTimedOut => {
                    TalkNews::Failed("the media server did not answer".into())
                }
                CallEvent::Closed(_) => return None,
                _ => continue,
            });
        }
    }

    async fn hang_up(&self) {
        let told = self.handle.terminate().await;
        if !told.peer_notified() {
            tracing::debug!(?told, "a call ended without telling every phone");
        }
    }

    async fn mute(&self, on: bool) -> Result<()> {
        self.handle.set_muted(on).await.map_err(|e| anyhow!("{e}"))
    }

    fn ask_keyframe(&self) {
        self.handle.request_peer_keyframe(KeyframeUrgency::Coalesced);
    }
}
