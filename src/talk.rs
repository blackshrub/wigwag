//! Calls this device takes part in. One task per call mixes what the other side hears (a file, a tone or a connected
//! client), passes on what they say, and records both on request.

use std::collections::VecDeque;
use std::io::SeekFrom;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::Result;
use async_channel::Sender;
use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, WebSocket};
use rusqlite::params;
use schemars::JsonSchema;
use serde::Serialize;
use serde_json::json;
use subtle::ConstantTimeEq;
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::sync::{Notify, mpsc};
use tokio::time::timeout;

use crate::convert;
use crate::core::{ApiError, Core, now};
use crate::engine::{FRAME, Picture, Talk, TalkNews, Wires};
use crate::ops::types::Media;

const RATE: usize = 16_000;
/// How long a phone rings, and how long the sound may take to arrive.
const PATIENCE: Duration = Duration::from_secs(60);
/// A client that promised the sound must connect within this time.
const CONNECT: Duration = Duration::from_secs(15);
const TOKEN: Duration = Duration::from_secs(5);
/// A client that carries the call and sends nothing for this long is gone.
const SILENT: Duration = Duration::from_secs(30);
const LONGEST_FILE: usize = 600;
const LONGEST_TAPE: usize = 2 * 3600 * RATE / FRAME;
/// Sound from a client waits here. More makes a conversation slow, less makes it break off.
const WAITING_MS: usize = 300;
const LONGEST_WAIT_MS: usize = 60_000;
const BIGGEST_PICTURE: usize = 184_321;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// The other phone rings.
    Calling,
    /// Someone calls this number.
    Ringing,
    /// Answered, and no sound yet.
    Connecting,
    /// Sound or pictures arrive.
    Active,
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Sound,
    Pictures,
}

/// The call a device is in, or the last one it was in.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct LiveCall {
    pub id: String,
    pub peer: String,
    /// `incoming` or `outgoing`.
    pub direction: String,
    pub video: bool,
    pub state: State,
    pub started_at: i64,
    pub answered_at: Option<i64>,
    pub ended_at: Option<i64>,
    /// Why it ended: `hung_up`, `peer_hung_up`, `declined`, `no_answer`, `no_media`, `file_ended`, `socket_closed` or `failed`.
    pub reason: Option<String>,
    pub muted: bool,
    /// The other side muted their microphone.
    pub peer_muted: bool,
    /// A file is playing.
    pub playing: bool,
    pub recording: bool,
    /// The finished recording, a stored file.
    pub recording_id: Option<String>,
    /// Frames of 60 ms that arrived.
    pub received_frames: u64,
    pub received_pictures: u64,
    /// Something louder than silence was heard in either direction.
    pub sound_heard: bool,
    /// Opens the sound socket once, for clients that cannot send an API key. Only in the answer that starts the call.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_token: Option<String>,
}

struct Clip {
    samples: Vec<i16>,
    at: usize,
    then_hang_up: bool,
}

struct Tape {
    to: mpsc::Sender<Vec<i16>>,
    frames: usize,
}

struct Now {
    about: LiveCall,
    connected: bool,
    clip: Option<Clip>,
    tape: Option<Tape>,
    /// What the other side said and is not on the tape yet.
    said: VecDeque<i16>,
    /// Sound from the client, waiting for its turn.
    mouth: VecDeque<i16>,
    most_waiting: usize,
    spoke: Instant,
    ear: Option<mpsc::Sender<Message>>,
    screen: Option<mpsc::Sender<Message>>,
    tokens: [Option<String>; 2],
}

pub struct Live {
    /// The call ends with its client.
    carried: bool,
    engine: OnceLock<Arc<dyn Talk>>,
    camera: Option<Sender<Picture>>,
    now: Mutex<Now>,
    stop: Notify,
    since: Instant,
    /// Lets a client of GOWA's contract play and record.
    pub control: String,
}

/// What the caller wants of a call from its first second.
#[derive(Default)]
pub struct Plan {
    pub video: bool,
    pub tone: bool,
    pub play: Option<Media>,
    pub hang_up_after: bool,
    pub record: bool,
    pub carried: bool,
}

fn token() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

/// Two short beeps.
fn beeps() -> Vec<i16> {
    let beep = (0..RATE * 3 / 10).map(|i| {
        let turn = i as f32 * 440.0 * std::f32::consts::TAU / RATE as f32;
        (turn.sin() * 6000.0) as i16
    });
    let pause = std::iter::repeat_n(0, RATE / 5);
    pause.clone().chain(beep.clone()).chain(pause).chain(beep).collect()
}

fn loud(frame: &[i16]) -> bool {
    frame.iter().any(|s| s.unsigned_abs() > 327)
}

fn bytes(samples: &[i16]) -> Vec<u8> {
    samples.iter().flat_map(|s| s.to_le_bytes()).collect()
}

/// The start of a stereo WAV file with this many bytes of sound.
fn header(size: u32) -> [u8; 44] {
    let mut h = [0u8; 44];
    let mut put = |at: usize, bytes: &[u8]| h[at..at + bytes.len()].copy_from_slice(bytes);
    put(0, b"RIFF");
    put(4, &(36 + size).to_le_bytes());
    put(8, b"WAVEfmt ");
    put(16, &16u32.to_le_bytes());
    put(20, &1u16.to_le_bytes());
    put(22, &2u16.to_le_bytes());
    put(24, &(RATE as u32).to_le_bytes());
    put(28, &(RATE as u32 * 4).to_le_bytes());
    put(32, &4u16.to_le_bytes());
    put(34, &16u16.to_le_bytes());
    put(36, b"data");
    put(40, &size.to_le_bytes());
    h
}

fn no_live(what: &str) -> ApiError {
    ApiError::new(409, "CALL_NOT_ACTIVE", format!("This call is not connected, so {what}."))
}

impl Live {
    fn new(peer: String, incoming: bool, plan: &Plan, clip: Option<Clip>, camera: Option<Sender<Picture>>) -> Self {
        let (state, direction) = if incoming { (State::Connecting, "incoming") } else { (State::Calling, "outgoing") };
        let about = LiveCall {
            id: String::new(),
            peer,
            direction: direction.into(),
            video: plan.video,
            state,
            started_at: now(),
            answered_at: incoming.then(now),
            ended_at: None,
            reason: None,
            muted: false,
            peer_muted: false,
            playing: clip.is_some(),
            recording: false,
            recording_id: None,
            received_frames: 0,
            received_pictures: 0,
            sound_heard: false,
            audio_token: None,
            video_token: None,
        };
        let now = Now {
            about,
            connected: false,
            clip,
            tape: None,
            said: VecDeque::new(),
            mouth: VecDeque::new(),
            most_waiting: WAITING_MS * RATE / 1000,
            spoke: Instant::now(),
            ear: None,
            screen: None,
            tokens: [Some(token()), plan.video.then(token)],
        };
        Self {
            carried: plan.carried,
            engine: OnceLock::new(),
            camera,
            now: Mutex::new(now),
            stop: Notify::new(),
            since: Instant::now(),
            control: token(),
        }
    }

    pub fn about(&self) -> LiveCall {
        self.now.lock().unwrap().about.clone()
    }

    /// With the tokens, for the one who started or answered the call.
    pub fn opened(&self) -> LiveCall {
        let now = self.now.lock().unwrap();
        let [audio_token, video_token] = now.tokens.clone();
        LiveCall { audio_token, video_token, ..now.about.clone() }
    }

    fn is_over(&self) -> bool {
        self.now.lock().unwrap().about.state == State::Ended
    }

    pub(crate) fn note(&self, step: &str, reason: Option<&str>) {
        let mut now = self.now.lock().unwrap();
        match step {
            "accept" if now.about.state == State::Calling => {
                now.about.state = State::Connecting;
                now.about.answered_at = Some(crate::core::now());
            }
            "reject" => now.about.reason = Some("declined".into()),
            "terminate" if now.about.reason.is_none() => {
                now.about.reason = Some(reason.unwrap_or("peer_hung_up").into());
            }
            _ => {}
        }
    }

    /// The first reason stays.
    pub fn hang_up(&self, reason: &str) {
        self.now.lock().unwrap().about.reason.get_or_insert_with(|| reason.into());
        self.stop.notify_one();
    }

    /// The next 60 ms for the other side.
    fn speak(&self) -> Vec<i16> {
        let mut now = self.now.lock().unwrap();
        let mut frame = vec![0i16; FRAME];
        let mut done = false;
        if let Some(clip) = &mut now.clip {
            let part = &clip.samples[clip.at..clip.samples.len().min(clip.at + FRAME)];
            frame[..part.len()].copy_from_slice(part);
            clip.at += part.len();
            done = clip.at == clip.samples.len();
        } else if now.mouth.len() >= FRAME {
            let muted = now.about.muted;
            for (to, from) in frame.iter_mut().zip(now.mouth.drain(..FRAME)) {
                *to = if muted { 0 } else { from };
            }
        }
        if done {
            now.about.playing = false;
            if now.clip.take().is_some_and(|c| c.then_hang_up) {
                now.about.reason.get_or_insert_with(|| "file_ended".into());
                self.stop.notify_one();
            }
        }
        now.about.sound_heard |= loud(&frame);
        let full = now.tape.as_mut().is_some_and(|tape| {
            tape.frames += 1;
            tape.frames >= LONGEST_TAPE
        });
        if now.tape.is_some() {
            let mut both = Vec::with_capacity(FRAME * 2);
            for sample in &frame {
                both.push(*sample);
                both.push(now.said.pop_front().unwrap_or(0));
            }
            if let Some(tape) = &now.tape {
                let _ = tape.to.try_send(both);
            }
        }
        if full {
            now.tape = None;
        }
        frame
    }

    fn hear(&self, frame: Vec<i16>) {
        let mut now = self.now.lock().unwrap();
        now.about.received_frames += 1;
        now.about.sound_heard |= loud(&frame);
        if now.about.state != State::Ended {
            now.about.state = State::Active;
        }
        if now.tape.is_some() {
            now.said.extend(&frame);
            // Never more than a second behind the other channel.
            let late = now.said.len().saturating_sub(RATE);
            now.said.drain(..late);
        }
        if let Some(ear) = &now.ear {
            let _ = ear.try_send(Message::Binary(bytes(&frame).into()));
        }
    }

    fn see(&self, picture: Picture) {
        let mut now = self.now.lock().unwrap();
        now.about.received_pictures += 1;
        if now.about.state != State::Ended {
            now.about.state = State::Active;
        }
        if let Some(screen) = &now.screen {
            let mut whole = Vec::with_capacity(picture.data.len() + 1);
            whole.push(picture.turns);
            whole.extend(picture.data);
            let _ = screen.try_send(Message::Binary(whole.into()));
        }
    }

    /// Why this call should not go on.
    fn problem(&self) -> Option<&'static str> {
        let now = self.now.lock().unwrap();
        let age = self.since.elapsed();
        if now.about.state != State::Active && age > PATIENCE {
            return Some(if now.about.answered_at.is_some() { "no_media" } else { "no_answer" });
        }
        if !self.carried {
            return None;
        }
        let gone = |there: bool| !there && age > CONNECT;
        let absent = gone(now.ear.is_some()) || (now.about.video && gone(now.screen.is_some()));
        let silent = now.connected && now.ear.is_some() && now.spoke.elapsed() > SILENT;
        (absent || silent).then_some("socket_closed")
    }

    fn say(&self, data: &[u8]) -> bool {
        if !data.len().is_multiple_of(2) {
            return false;
        }
        let mut now = self.now.lock().unwrap();
        now.spoke = Instant::now();
        // Sound from before the answer would only come late.
        if now.connected {
            now.mouth.extend(data.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
            let late = now.mouth.len().saturating_sub(now.most_waiting);
            now.mouth.drain(..late);
        }
        true
    }

    fn show(&self, data: &[u8]) -> bool {
        let Some((turns @ 0..=3, picture)) = data.split_first() else { return false };
        if picture.is_empty() || data.len() > BIGGEST_PICTURE {
            return false;
        }
        if self.now.lock().unwrap().connected
            && let Some(camera) = &self.camera
        {
            let _ = camera.try_send(Picture { turns: *turns, data: picture.to_vec() });
        }
        true
    }

    fn open_with(&self, kind: Kind, given: &str) -> bool {
        let mut now = self.now.lock().unwrap();
        let slot = &mut now.tokens[kind as usize];
        let fits = slot.as_ref().is_some_and(|t| bool::from(t.as_bytes().ct_eq(given.trim().as_bytes())));
        if fits {
            *slot = None;
        }
        fits
    }

    /// Carries one socket until the client or the call is gone. `trusted` when an API key already opened it.
    pub async fn attach(self: Arc<Self>, kind: Kind, mut socket: WebSocket, trusted: bool, waiting_ms: Option<usize>) {
        let close = |code, why: &'static str| Message::Close(Some(CloseFrame { code, reason: why.into() }));
        if !trusted {
            let first = timeout(TOKEN, socket.recv()).await;
            let fits = matches!(&first, Ok(Some(Ok(Message::Text(text)))) if self.open_with(kind, text));
            if !fits {
                let _ = socket.send(close(1008, "The first message must be the token of this call.")).await;
                return;
            }
        }
        let (to_client, mut out) = mpsc::channel(16);
        {
            let mut now = self.now.lock().unwrap();
            if now.about.state != State::Ended {
                let place = if kind == Kind::Sound { &mut now.ear } else { &mut now.screen };
                *place = Some(to_client.clone());
            }
            if let Some(ms) = waiting_ms {
                now.most_waiting = ms.clamp(60, LONGEST_WAIT_MS) * RATE / 1000;
            }
            now.spoke = Instant::now();
        }
        // Only the call holds the other end, so its end closes this socket.
        let mine = to_client.downgrade();
        drop(to_client);
        let mut beat = tokio::time::interval(Duration::from_secs(20));
        let mut open = socket.send(Message::text("ready")).await.is_ok();
        while open {
            tokio::select! {
                message = out.recv() => match message {
                    Some(message) => open = socket.send(message).await.is_ok(),
                    None => {
                        let _ = socket.send(close(1000, "The call is over.")).await;
                        return;
                    }
                },
                _ = beat.tick() => open = socket.send(Message::Ping(Bytes::new())).await.is_ok(),
                message = socket.recv() => match message {
                    Some(Ok(Message::Binary(data))) => {
                        let fits = if kind == Kind::Sound { self.say(&data) } else { self.show(&data) };
                        if !fits {
                            let _ = socket.send(close(1003, "This is not a frame of this socket.")).await;
                            open = false;
                        }
                    }
                    Some(Ok(Message::Text(word))) => match word.trim() {
                        // Stops what is still waiting, for when the other side interrupts.
                        "clear" => self.now.lock().unwrap().mouth.clear(),
                        "keyframe" => if let Some(engine) = self.engine.get() { engine.ask_keyframe() },
                        _ => {}
                    },
                    Some(Ok(Message::Close(_)) | Err(_)) | None => open = false,
                    Some(Ok(_)) => {}
                },
            }
        }
        {
            let mut now = self.now.lock().unwrap();
            // Another client may have taken over by now.
            let place = if kind == Kind::Sound { &mut now.ear } else { &mut now.screen };
            if let (Some(mine), Some(there)) = (mine.upgrade(), &place)
                && there.same_channel(&mine)
            {
                *place = None;
            }
        }
        if self.carried && !self.is_over() {
            self.hang_up("socket_closed");
        }
    }
}

impl Core {
    /// The call this device is in, or was in last.
    pub fn live_call(&self, device: &str) -> Result<Option<Arc<Live>>, ApiError> {
        Ok(self.line(device)?.talk.lock().unwrap().clone())
    }

    /// The running call with this id.
    pub fn talk(&self, device: &str, call: &str) -> Result<Arc<Live>, ApiError> {
        let found = self.live_call(device)?.filter(|live| live.about().id == call);
        found.ok_or_else(|| ApiError::new(404, "CALL_NOT_FOUND", "This device is not in a call with this id."))
    }

    async fn sound(&self, media: Option<Media>) -> Result<Option<Vec<i16>>, ApiError> {
        let Some(mut media) = media else { return Ok(None) };
        self.media.fill(&mut media).await?;
        Ok(Some(convert::sound(&self.media, &media, LONGEST_FILE).await?))
    }

    pub async fn start_call(&self, device: &str, to: String, plan: Plan) -> Result<Arc<Live>, ApiError> {
        if !to.ends_with("@s.whatsapp.net") && !to.ends_with("@lid") {
            return Err(ApiError::new(400, "INVALID_JID", "Only a person can be called, not a group or a channel."));
        }
        if self.device(device).await?.restricted_until.is_some() {
            let why = "WhatsApp restricts this number now. A call could make that worse, so it was not placed.";
            return Err(ApiError::new(409, "DEVICE_RESTRICTED", why));
        }
        self.begin(device, None, to, plan).await
    }

    pub async fn answer_call(&self, device: &str, call: &str, plan: Plan) -> Result<Arc<Live>, ApiError> {
        let known = self.call(device, call)?;
        if known.state != "ringing" {
            let why = format!("This call is not ringing any more: {}.", known.state);
            return Err(ApiError::new(409, "CALL_OVER", why));
        }
        if plan.video && !known.video {
            return Err(ApiError::new(409, "CALL_HAS_NO_VIDEO", "This is a voice call. Answer it without video."));
        }
        self.begin(device, Some(known.id), known.from, plan).await
    }

    async fn begin(
        &self,
        device: &str,
        answers: Option<String>,
        peer: String,
        plan: Plan,
    ) -> Result<Arc<Live>, ApiError> {
        let core = self.me.upgrade().ok_or_else(|| anyhow::anyhow!("the gateway is closing"))?;
        let link = self.online_link(device).await?;
        let line = self.line(device)?;
        let samples = if plan.tone { Some(beeps()) } else { self.sound(plan.play.clone()).await? };
        let clip = samples.map(|samples| Clip { samples, at: 0, then_hang_up: plan.hang_up_after });
        let ((to_peer, mic), (speaker, heard)) = (async_channel::bounded(5), async_channel::bounded(50));
        let (camera, pictures, filmed) = if plan.video {
            let ((send, out), (show, shown)) = (async_channel::bounded(8), async_channel::bounded(16));
            (Some((out, show)), Some(shown), Some(send))
        } else {
            (None, None, None)
        };
        let live = Arc::new(Live::new(peer.clone(), answers.is_some(), &plan, clip, filmed));
        {
            let mut place = line.talk.lock().unwrap();
            if place.as_ref().is_some_and(|other| !other.is_over()) {
                return Err(ApiError::new(409, "DEVICE_IN_CALL", "This device is in a call already. Hang up first."));
            }
            *place = Some(live.clone());
        }
        let wires = Wires { mic, speaker, camera };
        let setup = async {
            match &answers {
                Some(call) => link.pick_up(call, wires).await,
                None => link.dial(&peer, wires).await,
            }
        };
        let slow = |_| ApiError::new(504, "WA_NO_ANSWER", "WhatsApp did not answer in time. Try again.");
        let engine = match timeout(PATIENCE, setup).await.map_err(slow).and_then(|r| r) {
            Ok(engine) => engine,
            Err(e) => {
                live.now.lock().unwrap().about.state = State::Ended;
                *line.talk.lock().unwrap() = None;
                return Err(e);
            }
        };
        live.now.lock().unwrap().about.id = engine.id().to_owned();
        let _ = live.engine.set(engine.clone());
        let about = live.about();
        let row = device.to_owned();
        self.store
            .write(move |c| {
                c.execute(
                    "INSERT INTO calls (device_id, id, caller, creator, video, state, auto_rejected, started_at, direction)
                     VALUES (?1, ?2, ?3, ?3, ?4, 'calling', 0, ?5, ?6)
                     ON CONFLICT DO UPDATE SET state = 'answered', answered_at = ?5, direction = ?6, caller = ?3",
                    params![row, about.id, about.peer, about.video, about.started_at, about.direction],
                )
            })
            .await?;
        if plan.record {
            self.record(device, &live).await?;
        }
        tokio::spawn(run(core, device.to_owned(), live.clone(), engine, to_peer, heard, pictures));
        Ok(live)
    }

    pub async fn mute_call(&self, live: &Live, on: bool) -> Result<LiveCall, ApiError> {
        let engine = live.engine.get().filter(|_| !live.is_over());
        engine.ok_or_else(|| no_live("its microphone cannot be changed"))?.mute(on).await?;
        live.now.lock().unwrap().about.muted = on;
        Ok(live.about())
    }

    /// Plays a file instead of the microphone. It starts when the call is answered.
    pub async fn play(&self, live: &Live, file: Media, then_hang_up: bool) -> Result<LiveCall, ApiError> {
        let samples = self.sound(Some(file)).await?.unwrap_or_default();
        let mut now = live.now.lock().unwrap();
        if now.about.state == State::Ended {
            return Err(no_live("nothing can be played"));
        }
        now.clip = Some(Clip { samples, at: 0, then_hang_up });
        now.about.playing = true;
        Ok(now.about.clone())
    }

    pub fn stop_playing(&self, live: &Live) -> LiveCall {
        let mut now = live.now.lock().unwrap();
        now.clip = None;
        now.about.playing = false;
        now.about.clone()
    }

    /// Records both sides from the answer on. Your own side is left, the other side is right.
    pub async fn record(&self, device: &str, live: &Arc<Live>) -> Result<LiveCall, ApiError> {
        let core = self.me.upgrade().ok_or_else(|| anyhow::anyhow!("the gateway is closing"))?;
        let mut now = live.now.lock().unwrap();
        if now.about.state == State::Ended {
            return Err(no_live("it cannot be recorded"));
        }
        if now.tape.is_none() {
            let (to, frames) = mpsc::channel(500);
            now.tape = Some(Tape { to, frames: 0 });
            now.said.clear();
            now.about.recording = true;
            now.about.recording_id = None;
            let (device, live) = (device.to_owned(), live.clone());
            tokio::spawn(async move {
                if let Err(e) = keep_tape(&core, &device, &live, frames).await {
                    tracing::error!(device, error = %e, "a recording was lost");
                    live.now.lock().unwrap().about.recording = false;
                }
            });
        }
        Ok(now.about.clone())
    }

    pub fn stop_recording(&self, live: &Live) -> LiveCall {
        let mut now = live.now.lock().unwrap();
        now.tape = None;
        now.about.clone()
    }

    /// Removes the file of a recording. The call stays in the list.
    pub async fn delete_recording(&self, device: &str, call: &str) -> Result<(), ApiError> {
        let gone = || ApiError::new(404, "NO_RECORDING", "This call has no finished recording.");
        let id = self.call(device, call)?.recording_id.ok_or_else(gone)?;
        if let Ok(live) = self.talk(device, call) {
            live.now.lock().unwrap().about.recording_id = None;
        }
        let (row, call) = (device.to_owned(), call.to_owned());
        let sql = "UPDATE calls SET recording = NULL WHERE device_id = ?1 AND id = ?2";
        self.store.write(move |c| c.execute(sql, params![row, call])).await?;
        if let Some(path) = self.media.path(&id) {
            let _ = tokio::fs::remove_file(path).await;
        }
        Ok(())
    }
}

/// Writes a recording while it is made, so a long one takes no memory.
async fn keep_tape(core: &Core, device: &str, live: &Live, mut frames: mpsc::Receiver<Vec<i16>>) -> Result<()> {
    let part = core.media.part();
    let mut file = tokio::io::BufWriter::new(tokio::fs::File::create(&part).await?);
    file.write_all(&header(0)).await?;
    let mut size = 0u32;
    while let Some(frame) = frames.recv().await {
        let data = bytes(&frame);
        file.write_all(&data).await?;
        size += data.len() as u32;
    }
    file.seek(SeekFrom::Start(0)).await?;
    file.write_all(&header(size)).await?;
    file.flush().await?;
    drop(file);
    let id = core.media.adopt(part).await.map_err(|e| anyhow::anyhow!(e.message))?;
    let call = live.about().id;
    let (row, one, media) = (device.to_owned(), call.clone(), id.clone());
    let sql = "UPDATE calls SET recording = ?3 WHERE device_id = ?1 AND id = ?2";
    core.store.write(move |c| c.execute(sql, params![row, one, media])).await?;
    {
        // Only now, so whoever sees that it is ready can also get it.
        let mut now = live.now.lock().unwrap();
        now.about.recording = now.tape.is_some();
        now.about.recording_id = Some(id.clone());
    }
    let seconds = size as usize / (RATE * 4);
    core.device_event(device, "call.recording", json!({ "call_id": call, "media_id": id, "seconds": seconds })).await
}

async fn run(
    core: Arc<Core>,
    device: String,
    live: Arc<Live>,
    engine: Arc<dyn Talk>,
    mic: Sender<Vec<i16>>,
    heard: async_channel::Receiver<Vec<i16>>,
    pictures: Option<async_channel::Receiver<Picture>>,
) {
    // Late ticks are made up for, because the other side counts frames and not time.
    let mut beat = tokio::time::interval(Duration::from_millis(60));
    let watch = async |shown: &Option<async_channel::Receiver<Picture>>| match shown {
        Some(shown) => shown.recv().await.ok(),
        None => std::future::pending().await,
    };
    let mut listening = true;
    loop {
        tokio::select! {
            news = engine.news() => match news {
                None => break,
                Some(TalkNews::Connected) => {
                    let about = {
                        let mut now = live.now.lock().unwrap();
                        (now.connected, now.spoke) = (true, Instant::now());
                        if now.about.state == State::Calling {
                            now.about.state = State::Connecting;
                            now.about.answered_at = Some(crate::core::now());
                        }
                        now.about.clone()
                    };
                    let payload = json!({ "call_id": about.id, "peer": about.peer, "direction": about.direction, "video": about.video });
                    if let Err(e) = core.device_event(&device, "call.connected", payload).await {
                        tracing::error!(device, error = %e, "could not store a call event");
                    }
                }
                Some(TalkNews::Keyframe) => {
                    if let Some(screen) = &live.now.lock().unwrap().screen {
                        let _ = screen.try_send(Message::text("keyframe"));
                    }
                }
                Some(TalkNews::PeerMuted(on)) => live.now.lock().unwrap().about.peer_muted = on,
                Some(TalkNews::Failed(why)) => {
                    tracing::warn!(device, why, "a call has no sound");
                    live.hang_up("failed");
                }
            },
            frame = heard.recv(), if listening => match frame {
                Ok(frame) => live.hear(frame),
                Err(_) => listening = false,
            },
            Some(picture) = watch(&pictures) => live.see(picture),
            _ = beat.tick() => {
                if live.now.lock().unwrap().connected {
                    // A full line means the other side is behind. The oldest sound goes.
                    let _ = mic.force_send(live.speak());
                }
                if let Some(why) = live.problem() {
                    live.hang_up(why);
                }
            }
            () = live.stop.notified() => {
                let _ = timeout(Duration::from_secs(10), engine.hang_up()).await;
                break;
            }
        }
    }
    if let Err(e) = finish(&core, &device, &live).await {
        tracing::error!(device, error = %e, "could not store the end of a call");
    }
}

async fn finish(core: &Core, device: &str, live: &Live) -> Result<()> {
    let about = {
        let mut now = live.now.lock().unwrap();
        now.about.state = State::Ended;
        now.about.ended_at = Some(crate::core::now());
        now.about.playing = false;
        now.about.reason.get_or_insert_with(|| "peer_hung_up".into());
        (now.ear, now.screen, now.tape, now.clip) = (None, None, None, None);
        now.tokens = [None, None];
        now.about.clone()
    };
    let (row, end) = (device.to_owned(), about.clone());
    core.store
        .write(move |c| {
            c.execute(
                "UPDATE calls SET ended_at = coalesce(ended_at, ?3), reason = coalesce(reason, ?4),
                    answered_at = coalesce(answered_at, ?5),
                    state = CASE WHEN state = 'declined' THEN state WHEN ?5 IS NULL THEN 'unanswered' ELSE 'ended' END
                 WHERE device_id = ?1 AND id = ?2",
                params![row, end.id, end.ended_at, end.reason, end.answered_at],
            )
        })
        .await?;
    let seconds = about.answered_at.zip(about.ended_at).map_or(0, |(from, to)| to - from);
    let payload = json!({
        "call_id": about.id, "peer": about.peer, "direction": about.direction, "video": about.video,
        "seconds": seconds, "reason": about.reason,
    });
    core.device_event(device, "call.ended", payload).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_beeps_are_two_and_the_header_names_the_size() {
        let sound = beeps();
        let quiet: Vec<bool> = sound.chunks(800).map(|part| !loud(part)).collect();
        let starts = quiet.windows(2).filter(|w| w[0] && !w[1]).count();
        assert_eq!((starts, sound.len()), (2, RATE));
        let head = header(3840);
        assert_eq!(u32::from_le_bytes(head[40..44].try_into().unwrap()), 3840);
        assert_eq!(&head[8..16], b"WAVEfmt ");
    }
}
