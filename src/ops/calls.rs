//! Calls this device takes part in: placing, answering, playing files, recording.

use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::types::{Address, Media};
use super::{Context, DONE, Done, Op, Scope, Verb, op};
use crate::core::ApiError;
use crate::talk::{Live, LiveCall, Plan};

/// What the other side hears from the first second.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Sound {
    /// Nothing, until a file is played or a client connects.
    #[default]
    Silence,
    /// Two beeps, to try the line.
    Tone,
    /// A client on the sound socket. The call ends when it does not connect within 15 seconds, or leaves.
    Client,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Start {
    to: Address,
    /// Pictures need a client on both sockets, so `sound` must be `client`.
    #[serde(default)]
    video: bool,
    #[serde(default)]
    sound: Sound,
    /// A sound file that plays once the call is answered, at most 10 minutes.
    play: Option<Media>,
    /// Hang up when the file is over.
    #[serde(default)]
    hang_up_after: bool,
    /// Record both sides from the answer on. Set it only when everyone on the call agreed.
    #[serde(default)]
    record_with_consent: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Answer {
    call: String,
    /// Pictures need a client on both sockets, so `sound` must be `client`.
    #[serde(default)]
    video: bool,
    #[serde(default)]
    sound: Sound,
    /// A sound file to play, at most 10 minutes.
    play: Option<Media>,
    /// Hang up when the file is over.
    #[serde(default)]
    hang_up_after: bool,
    /// Record both sides. Set it only when everyone on the call agreed.
    #[serde(default)]
    record_with_consent: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OneCall {
    call: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Mute {
    call: String,
    muted: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Play {
    call: String,
    /// At most 10 minutes. It plays instead of the microphone.
    file: Media,
    /// Hang up when the file is over.
    #[serde(default)]
    hang_up_after: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Record {
    call: String,
    /// True when everyone on the call agreed to the recording.
    consent: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Current {
    /// Nothing when this device was in no call since the gateway started.
    call: Option<LiveCall>,
}

/// REST answers with the WAV file itself.
#[derive(Debug, Serialize, JsonSchema)]
struct Recording {
    id: String,
    mime: String,
    name: String,
}

fn plan(video: bool, sound: Sound, play: Option<Media>, after: bool, record: bool) -> Result<Plan, ApiError> {
    if video && sound != Sound::Client {
        let why = "sound: a video call needs a client on both sockets. Set it to \"client\".";
        return Err(ApiError::new(400, "VALIDATION_ERROR", why));
    }
    let tone = sound == Sound::Tone;
    if play.is_some() && tone {
        return Err(ApiError::new(400, "VALIDATION_ERROR", "play: choose a file or the tone, not both."));
    }
    let carried = sound == Sound::Client;
    Ok(Plan { video, tone, play, hang_up_after: after, record, carried })
}

fn live(cx: &Context, call: &str) -> Result<Arc<Live>, ApiError> {
    cx.core.talk(&cx.device, call)
}

pub fn ops() -> Vec<Op> {
    use Scope::{Delete as Remove, Read, Send};
    use Verb::{Delete, Get, Post, Put};
    vec![
        op(
            "calls.start",
            Post,
            "/devices/{device}/calls",
            Send,
            "Call someone. It can play a file and hang up, or carry the voice of a connected client.",
            |cx, i: Start| async move {
                let plan = plan(i.video, i.sound, i.play, i.hang_up_after, i.record_with_consent)?;
                Ok(cx.core.start_call(&cx.device, i.to.0, plan).await?.opened())
            },
        )
        .status(201),
        op(
            "calls.current",
            Get,
            "/devices/{device}/calls/current",
            Read,
            "Read the call this device is in, or was in last.",
            |cx, _: super::Nothing| async move {
                Ok(Current { call: cx.core.live_call(&cx.device)?.map(|live| live.about()) })
            },
        ),
        op(
            "calls.answer",
            Post,
            "/devices/{device}/calls/{call}/answer",
            Send,
            "Answer a call that is ringing.",
            |cx, i: Answer| async move {
                let plan = plan(i.video, i.sound, i.play, i.hang_up_after, i.record_with_consent)?;
                Ok(cx.core.answer_call(&cx.device, &i.call, plan).await?.opened())
            },
        ),
        op(
            "calls.hang_up",
            Post,
            "/devices/{device}/calls/{call}/hangup",
            Send,
            "End a call, or stop calling before it is answered.",
            |cx, i: OneCall| async move {
                live(&cx, &i.call)?.hang_up("hung_up");
                Ok(DONE)
            },
        ),
        op(
            "calls.mute",
            Put,
            "/devices/{device}/calls/{call}/mute",
            Send,
            "Mute or unmute your side of a call.",
            |cx, i: Mute| async move { cx.core.mute_call(&*live(&cx, &i.call)?, i.muted).await },
        ),
        op(
            "calls.play",
            Post,
            "/devices/{device}/calls/{call}/play",
            Send,
            "Play a sound file into a call.",
            |cx, i: Play| async move { cx.core.play(&*live(&cx, &i.call)?, i.file, i.hang_up_after).await },
        ),
        op(
            "calls.stop_playing",
            Delete,
            "/devices/{device}/calls/{call}/play",
            Send,
            "Stop the file that plays in a call.",
            |cx, i: OneCall| async move { Ok(cx.core.stop_playing(&*live(&cx, &i.call)?)) },
        ),
        op(
            "calls.record",
            Post,
            "/devices/{device}/calls/{call}/record",
            Send,
            "Record both sides of a call as a stereo WAV file, your side left.",
            |cx, i: Record| async move {
                if !i.consent {
                    let why = "consent: ask everyone on the call first, then send true.";
                    return Err(ApiError::new(400, "VALIDATION_ERROR", why));
                }
                cx.core.record(&cx.device, &live(&cx, &i.call)?).await
            },
        ),
        op(
            "calls.stop_recording",
            Post,
            "/devices/{device}/calls/{call}/record/stop",
            Send,
            "Finish a recording and go on with the call.",
            |cx, i: OneCall| async move { Ok(cx.core.stop_recording(&*live(&cx, &i.call)?)) },
        ),
        op(
            "calls.recording",
            Get,
            "/devices/{device}/calls/{call}/recording",
            Read,
            "Download the recording of a call.",
            |cx, i: OneCall| async move {
                let gone = || ApiError::new(404, "NO_RECORDING", "This call has no finished recording.");
                let id = cx.core.call(&cx.device, &i.call)?.recording_id.ok_or_else(gone)?;
                Ok(Recording { id, mime: "audio/wav".into(), name: format!("call-{}.wav", i.call) })
            },
        )
        .file(),
        op(
            "calls.delete_recording",
            Delete,
            "/devices/{device}/calls/{call}/recording",
            Remove,
            "Delete the recording of a call.",
            |cx, i: OneCall| async move {
                cx.core.delete_recording(&cx.device, &i.call).await?;
                Ok::<Done, ApiError>(DONE)
            },
        ),
    ]
}
