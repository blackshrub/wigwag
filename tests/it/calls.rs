//! Calls with sound. The simulated other side says back what it hears.

use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use wigwag::engine::{CallNews, LinkEvent};

use crate::common::Api;
use crate::people::{ring, told};

const FRIEND: &str = "6281234567890";
const FRAME: usize = 960;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// A mono WAV file with a loud tone.
pub fn tone(ms: usize) -> Value {
    let samples: Vec<u8> =
        (0..16 * ms).flat_map(|i| (if i / 20 % 2 == 0 { 8000i16 } else { -8000 }).to_le_bytes()).collect();
    let size = samples.len() as u32;
    let mut wav = Vec::from(*b"RIFF");
    wav.extend((36 + size).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    for word in [16u32, 1 | 1 << 16, 16_000, 32_000, 2 | 16 << 16] {
        wav.extend(word.to_le_bytes());
    }
    wav.extend(b"data");
    wav.extend(size.to_le_bytes());
    wav.extend(samples);
    json!({ "base64": BASE64_STANDARD.encode(wav), "name": "tone.wav" })
}

pub async fn socket(api: &Api, path: &str, key: Option<&str>) -> Socket {
    let mut request = format!("{}{path}", api.base.replace("http", "ws")).into_client_request().unwrap();
    if let Some(key) = key {
        request.headers_mut().insert("authorization", format!("Bearer {key}").parse().unwrap());
    }
    tokio_tungstenite::connect_async(request).await.unwrap().0
}

pub async fn next(socket: &mut Socket) -> Option<Message> {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), socket.next()).await.expect("nothing arrived");
        match message {
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            Some(Ok(message)) => return Some(message),
            _ => return None,
        }
    }
}

pub async fn until(api: &mut Api, call: &str, state: &str) -> Value {
    for _ in 0..500 {
        let now = api.call("calls.current", json!({})).await["call"].clone();
        if now["id"] == call && now["state"] == state {
            return now;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the call {call} never became {state}");
}

async fn recorded(api: &mut Api, call: &str) -> Value {
    for _ in 0..500 {
        let row = api.call("calls.get", json!({ "call": call })).await;
        if row["recording_id"].is_string() {
            return row;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the recording of {call} never came");
}

#[tokio::test]
async fn a_call_plays_a_file_records_it_and_hangs_up() {
    let mut api = Api::linked().await;
    let wish = json!({ "to": FRIEND, "play": tone(500), "hang_up_after": true, "record_with_consent": true });
    let call = api.call("calls.start", wish).await;
    // On a busy machine the other side has already picked up.
    assert_eq!((call["state"] != "ended", &call["direction"]), (true, &json!("outgoing")));
    let id = call["id"].as_str().unwrap().to_owned();

    let over = until(&mut api, &id, "ended").await;
    assert_eq!((&over["reason"], &over["sound_heard"]), (&json!("file_ended"), &json!(true)));
    let row = recorded(&mut api, &id).await;
    assert_eq!(
        (&row["state"], &row["direction"], &row["reason"]),
        (&json!("ended"), &json!("outgoing"), &json!("file_ended"))
    );

    let url = format!("{}/v1/devices/shop/calls/{id}/recording", api.base);
    let answer = api.http.get(&url).bearer_auth("owner").send().await.unwrap();
    assert_eq!(answer.headers()["content-type"], "audio/wav");
    let wav = answer.bytes().await.unwrap();
    let size = u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize;
    assert_eq!(size, wav.len() - 44, "the header names the real size");
    let side = |at: usize| {
        let samples = wav[44..].chunks_exact(4).map(|both| i16::from_le_bytes([both[at], both[at + 1]]));
        samples.filter(|s| s.unsigned_abs() > 4000).count()
    };
    assert!(side(0) > 6000 && side(2) > 4000, "left {} and right {}", side(0), side(2));

    let connected = told(&mut api, "call.connected").await;
    while told(&mut api, "call.recording").await.is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (made, ended) = (told(&mut api, "call.recording").await, told(&mut api, "call.ended").await);
    assert_eq!((connected.len(), made.len(), ended.len()), (1, 1, 1));
    assert_eq!((&made[0]["media_id"], &ended[0]["reason"]), (&row["recording_id"], &json!("file_ended")));

    api.call("calls.delete_recording", json!({ "call": id })).await;
    let gone = api.http.get(&url).bearer_auth("owner").send().await.unwrap();
    assert_eq!(gone.status(), 404);
}

#[tokio::test]
async fn a_client_carries_sound_and_pictures() {
    let mut api = Api::linked().await;
    let call = api.call("calls.start", json!({ "to": FRIEND, "sound": "client", "video": true })).await;
    let id = call["id"].as_str().unwrap().to_owned();
    let path = format!("/v1/devices/shop/calls/{id}");

    for path in ["/v1/devices/shop/calls/NONE/audio", "/v1/devices/none/calls/NONE/video"] {
        let url = format!("{}{path}", api.base.replace("http", "ws"));
        let refused = tokio_tungstenite::connect_async(url).await.unwrap_err().to_string();
        assert!(refused.contains("401"), "{refused}");
    }
    let mut stranger = socket(&api, &format!("{path}/audio"), None).await;
    stranger.send(Message::text("wrong")).await.unwrap();
    assert!(matches!(next(&mut stranger).await, Some(Message::Close(Some(why))) if u16::from(why.code) == 1008));

    let mut sound = socket(&api, &format!("{path}/audio"), None).await;
    sound.send(Message::text(call["audio_token"].as_str().unwrap())).await.unwrap();
    assert_eq!(next(&mut sound).await, Some(Message::text("ready")));
    let mut film = socket(&api, &format!("{path}/video"), Some("owner")).await;
    assert_eq!(next(&mut film).await, Some(Message::text("ready")));

    // Used once, it opens nothing more.
    let mut again = socket(&api, &format!("{path}/audio"), None).await;
    again.send(Message::text(call["audio_token"].as_str().unwrap())).await.unwrap();
    assert!(matches!(next(&mut again).await, Some(Message::Close(_))));

    // Pieces of any length, as the services that make speech send them.
    let said: Vec<u8> = (0..FRAME as i16 * 2).flat_map(|i| (i + 1).to_le_bytes()).collect();
    let mut heard = Vec::new();
    until(&mut api, &id, "active").await;
    for piece in said.chunks(700) {
        sound.send(Message::binary(piece.to_vec())).await.unwrap();
    }
    while heard.len() < said.len() {
        let Some(Message::Binary(frame)) = next(&mut sound).await else { panic!("the sound stopped") };
        assert_eq!(frame.len(), FRAME * 2);
        if frame.iter().any(|b| *b != 0) {
            heard.extend(frame);
        }
    }
    assert_eq!(heard, said, "every sample came back in order");

    film.send(Message::binary(vec![1, 0, 0, 0, 1, 0x65])).await.unwrap();
    let mut seen = next(&mut film).await;
    if seen == Some(Message::text("keyframe")) {
        seen = next(&mut film).await;
    }
    assert_eq!(seen, Some(Message::binary(vec![1, 0, 0, 0, 1, 0x65])));

    sound.close(None).await.unwrap();
    let over = until(&mut api, &id, "ended").await;
    assert_eq!((&over["reason"], &over["received_pictures"]), (&json!("socket_closed"), &json!(1)));
    assert!(matches!(next(&mut film).await, Some(Message::Close(_))), "the other socket closes with the call");
}

#[tokio::test]
async fn one_call_at_a_time_and_the_other_side_can_end_it() {
    let mut api = Api::linked().await;
    let refused = api.ask("owner", "POST", "/v1/devices/shop/calls/NONE/answer", json!({})).await;
    assert_eq!(refused.1["error"]["code"], "CALL_NOT_FOUND");
    api.whatsapp.tell("shop", LinkEvent::Call(ring("IN1", "offer"))).await;
    let video = api
        .ask("owner", "POST", "/v1/devices/shop/calls/IN1/answer", json!({ "video": true, "sound": "client" }))
        .await;
    assert_eq!(video.1["error"]["code"], "CALL_HAS_NO_VIDEO");
    let call = api.call("calls.answer", json!({ "call": "IN1", "sound": "tone" })).await;
    assert_eq!((&call["direction"], call["state"] != "ended"), (&json!("incoming"), true));
    until(&mut api, "IN1", "active").await;

    let busy = api.ask("owner", "POST", "/v1/devices/shop/calls", json!({ "to": FRIEND })).await;
    assert_eq!((busy.0, &busy.1["error"]["code"]), (409, &json!("DEVICE_IN_CALL")));
    let group = api.ask("owner", "POST", "/v1/devices/shop/calls", json!({ "to": "120363@g.us" })).await;
    assert_eq!(group.0, 400);
    let secret = api.ask("owner", "POST", "/v1/devices/shop/calls/IN1/record", json!({ "consent": false })).await;
    assert_eq!(secret.0, 400);

    api.whatsapp
        .tell("shop", LinkEvent::Call(CallNews { reason: Some("timeout".into()), ..ring("IN1", "terminate") }))
        .await;
    api.whatsapp.hang_up("IN1");
    assert_eq!(until(&mut api, "IN1", "ended").await["reason"], "timeout");
    let row = api.call("calls.get", json!({ "call": "IN1" })).await;
    assert_eq!((&row["state"], row["answered_at"].is_i64()), (&json!("ended"), true));

    // Nobody picks up here, and the caller gives up.
    let quiet = api.call("calls.start", json!({ "to": "6281200000404" })).await["id"].as_str().unwrap().to_owned();
    api.call("calls.hang_up", json!({ "call": quiet })).await;
    until(&mut api, &quiet, "ended").await;
    let mut row = Value::Null;
    for _ in 0..100 {
        row = api.call("calls.get", json!({ "call": quiet })).await;
        if row["state"] == "unanswered" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!((&row["state"], &row["reason"]), (&json!("unanswered"), &json!("hung_up")));
    let made = api.call("calls.list", json!({ "direction": "outgoing" })).await;
    assert_eq!(made["total"], 1);
}

/// Every operation once, for the test that none is forgotten.
pub async fn every_operation(api: &mut Api) {
    api.whatsapp.tell("shop", LinkEvent::Call(ring("ALL1", "offer"))).await;
    api.call("calls.answer", json!({ "call": "ALL1" })).await;
    until(api, "ALL1", "active").await;
    assert_eq!(api.call("calls.mute", json!({ "call": "ALL1", "muted": true })).await["muted"], true);
    assert_eq!(api.call("calls.play", json!({ "call": "ALL1", "file": tone(5000) })).await["playing"], true);
    assert_eq!(api.call("calls.record", json!({ "call": "ALL1", "consent": true })).await["recording"], true);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(api.call("calls.stop_playing", json!({ "call": "ALL1" })).await["playing"], false);
    api.call("calls.stop_recording", json!({ "call": "ALL1" })).await;
    recorded(api, "ALL1").await;
    api.call("calls.recording", json!({ "call": "ALL1" })).await;
    api.call("calls.delete_recording", json!({ "call": "ALL1" })).await;
    api.call("calls.hang_up", json!({ "call": "ALL1" })).await;
    until(api, "ALL1", "ended").await;
    let call = api.call("calls.start", json!({ "to": FRIEND })).await["id"].as_str().unwrap().to_owned();
    api.call("calls.hang_up", json!({ "call": call })).await;
    until(api, &call, "ended").await;
}
