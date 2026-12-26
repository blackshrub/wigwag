//! `/call/*`. The two sockets are in `http`, because they are no answers.

use std::sync::Arc;

use axum::http::HeaderMap;
use serde_json::{Value, json};
use subtle::ConstantTimeEq;

use super::{Answer, Ask, Reply, Route, done, routes, time, wrong};
use crate::core::{ApiError, now};
use crate::ops::Scope;
use crate::talk::{Live, LiveCall, State};

pub(super) fn routes() -> Vec<Route> {
    routes! {
        POST "/call/start" start;
        POST "/call/answer" answer;
        POST "/call/hangup" hang_up;
        GET "/call/status" status;
        POST "/call/media" media;
        GET "/call/recording" recording;
        POST "/call/reject" reject_call;
        GET "/call/logs" calls;
    }
}

/// GOWA counts nothing as zero and leaves false flags out only where the contract allows it.
fn shape(call: &LiveCall) -> Value {
    json!({
        "call_id": call.id, "peer_jid": call.peer, "video": call.video, "direction": call.direction,
        "state": call.state, "received_frames": call.received_frames,
        "received_video_frames": call.received_pictures, "audio_detected": call.sound_heard,
        "playing": call.playing, "recording": call.recording, "recording_ready": call.recording_id.is_some(),
    })
}

/// The answer of start and answer, the only place with the tokens.
fn opened(ask: &Ask, live: &Live) -> Value {
    let call = live.opened();
    let mut shown = shape(&call);
    if ask.is("browser_audio") {
        shown["audio_token"] = json!(call.audio_token);
        shown["video_token"] = json!(call.video_token);
    }
    if ask.is("media_control") {
        shown["media_token"] = json!(live.control);
    }
    shown
}

fn wish(ask: &Ask) -> Result<Value, ApiError> {
    let (tone, browser, video) = (ask.is("test_tone"), ask.is("browser_audio"), ask.is("video"));
    if video && !browser {
        return Err(wrong("video: needs browser_audio."));
    }
    if tone && browser {
        return Err(wrong("test_tone: cannot be used together with browser_audio."));
    }
    let sound = if browser {
        "client"
    } else if tone {
        "tone"
    } else {
        "silence"
    };
    Ok(json!({ "sound": sound, "video": video }))
}

fn current(ask: &Ask, call: &str) -> Result<Arc<Live>, ApiError> {
    ask.core.talk(&ask.device()?, call)
}

async fn start(ask: Ask) -> Answer {
    let mut input = wish(&ask)?;
    input["to"] = ask.need("target")?.into();
    let call = ask.call("calls.start", input).await?;
    let live = current(&ask, call["id"].as_str().unwrap_or_default())?;
    done("Call started", opened(&ask, &live))
}

async fn answer(ask: Ask) -> Answer {
    let (mut input, id) = (wish(&ask)?, ask.need("call_id")?);
    input["call"] = id.as_str().into();
    ask.call("calls.answer", input).await?;
    done("Call answered", opened(&ask, &*current(&ask, &id)?))
}

async fn hang_up(ask: Ask) -> Answer {
    let id = ask.need("call_id")?;
    let live = current(&ask, &id)?;
    ask.call("calls.hang_up", json!({ "call": id })).await?;
    done("Call ended", shape(&LiveCall { state: State::Ended, ..live.about() }))
}

async fn status(ask: Ask) -> Answer {
    let device = ask.device()?;
    let call = ask.call("calls.current", json!({})).await?;
    let live = ask.core.live_call(&device)?.filter(|_| call["call"].is_object()).map(|live| live.about());
    if let Some(call) = live.as_ref().filter(|call| call.state != State::Ended) {
        return done("Call status", shape(call));
    }
    // A call that rings is not one this device takes part in yet.
    let list = ask.call("calls.list", json!({ "direction": "incoming", "limit": 20 })).await?;
    let rings =
        |call: &&Value| call["state"] == "ringing" && call["started_at"].as_i64().is_some_and(|at| now() - at < 60);
    if let Some(last) = list["calls"].as_array().and_then(|calls| calls.iter().find(rings)) {
        let ringing = json!({
            "call_id": last["id"], "peer_jid": last["from"], "video": last["video"], "direction": "incoming",
            "state": "ringing", "received_frames": 0, "audio_detected": false,
        });
        return done("Call status", ringing);
    }
    let idle = json!({ "state": "idle", "received_frames": 0, "audio_detected": false });
    done("Call status", live.as_ref().map_or(idle, shape))
}

/// The call, when the request carries the token that start or answer gave.
fn controlled(ask: &Ask) -> Result<Arc<Live>, ApiError> {
    let live = current(ask, &ask.need("call_id")?)?;
    let given = ask.call_token.as_deref().unwrap_or_default();
    if bool::from(live.control.as_bytes().ct_eq(given.as_bytes())) {
        return Ok(live);
    }
    Err(ApiError::new(403, "CALL_TOKEN_INVALID", "Send the media_token of this call as X-Call-Token."))
}

async fn media(ask: Ask) -> Answer {
    let live = controlled(&ask)?;
    let id = live.about().id;
    match ask.need("action")?.as_str() {
        "play" => {
            if live.about().playing {
                return Err(ApiError::new(409, "CALL_IS_PLAYING", "Stop the file that plays now first."));
            }
            let file = ask.file("audio").ok_or_else(|| wrong("audio: a file is needed."))?;
            ask.call("calls.play", json!({ "call": id, "file": file })).await?;
        }
        "stop_playback" => drop(ask.call("calls.stop_playing", json!({ "call": id })).await?),
        "start_recording" => {
            ask.call("calls.record", json!({ "call": id, "consent": ask.is("consent") })).await?;
        }
        "stop_recording" => drop(ask.call("calls.stop_recording", json!({ "call": id })).await?),
        "discard_recording" => drop(ask.call("calls.delete_recording", json!({ "call": id })).await?),
        _ => return Err(wrong("action: must be a valid value.")),
    }
    done("Call media updated", shape(&live.about()))
}

async fn recording(ask: Ask) -> Answer {
    let live = controlled(&ask)?;
    let file = ask.call("calls.recording", json!({ "call": live.about().id })).await?;
    Ok(Reply::Raw(crate::ops::rest::file(&ask.core, &file, &HeaderMap::new()).await))
}

/// The call a socket of GOWA's contract belongs to.
pub fn socket(
    core: &crate::core::Core,
    caller: &crate::ops::Caller,
    device: &str,
    call: &str,
) -> Result<Arc<Live>, ApiError> {
    caller.may(Scope::Send)?;
    caller.is_free()?;
    let device = core.pick_device(Some(device).filter(|d| !d.is_empty()))?;
    caller.may_use(&device)?;
    core.talk(&device, call)
}

async fn reject_call(ask: Ask) -> Answer {
    ask.need("caller_jid")?;
    ask.call("calls.reject", json!({ "call": ask.need("call_id")? })).await?;
    done("Call rejected successfully", Value::Null)
}

async fn calls(ask: Ask) -> Answer {
    let (limit, offset) = (ask.limit(50)?, ask.offset()?);
    let input = json!({ "limit": limit, "offset": offset, "chat": ask.text("chat_jid"), "direction": "incoming" });
    let found = ask.call("calls.list", input).await?;
    let one = |c: &Value| {
        let chat = if c["group"].is_string() { &c["group"] } else { &c["from"] };
        json!({
            "id": c["id"], "chat_jid": chat, "sender_jid": c["from"], "timestamp": time(&c["started_at"]),
            "is_from_me": false,
            "call_metadata": {
                "call_id": c["id"], "auto_rejected": c["auto_rejected"], "remote_platform": c["platform"],
                "remote_version": c["version"], "group_jid": c["group"],
            },
        })
    };
    let data: Vec<Value> = found["calls"].as_array().into_iter().flatten().map(one).collect();
    let pagination = json!({ "limit": limit, "offset": offset, "total": found["total"] });
    done("Success get call logs", json!({ "data": data, "pagination": pagination }))
}
