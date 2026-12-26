//! Operations of the gateway itself: devices, messages, files and API keys.

use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::types::{Address, Destination, Going, Key as MessageKey, Media, Question, Sent};
use super::whatsapp::{AnswerEvent, DeleteForMe, Edit, MarkRead, PinMessage, React, Revoke, Star, Vote};
use super::{Context, DONE, Done, Nothing, Op, Scope, Verb, op};
use crate::access::{Key, NewKey};
use crate::content::{self, Content, Extras, SendAny};
use crate::core::{ApiError, Device, Login, Message, NewDevice, NewMessage, STATUS, now};
use crate::engine::Change;
use crate::limits::Limits;
use crate::link_page::NewLinkPage;
use crate::outbox::Which;
use crate::webhook::Wish;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateDevice {
    /// Your own name for it, such as `shop`. One is made up when you leave it out.
    id: Option<String>,
    /// Where to send the events of this device. More webhooks can be added later.
    webhook: Option<Wish>,
    /// Go to WhatsApp through this proxy, such as `socks5://user:password@host:1080`.
    proxy: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Scan {
    /// True when the number is linked and there is nothing to scan.
    linked: bool,
    /// The text to draw as a QR code.
    code: Option<String>,
    /// A picture of the code that needs no API key, until the code expires.
    picture: Option<String>,
    expires_at: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Phone {
    /// The number to link, with country code.
    phone: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct PairCode {
    /// Type it on the phone under Linked devices, Link with phone number.
    code: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Forward {
    id: String,
    /// Phone number with country code, a username such as `@demo`, or the address of a group or channel.
    to: Destination,
    /// Your own data about the new message.
    metadata: Option<serde_json::Value>,
    /// Do not wait for the sending hours of the device.
    #[serde(default)]
    any_hour: bool,
    /// Wait up to this many seconds for WhatsApp's answer.
    #[serde(default)]
    wait_seconds: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OneFile {
    id: String,
}

#[derive(Debug, Serialize, JsonSchema)]
struct FileInfo {
    id: String,
    name: Option<String>,
    mime: String,
    size: u64,
    /// Where to download it, with the same API key.
    url: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ChannelFile {
    channel: Address,
    server_id: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OneMessage {
    id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EditMessage {
    id: String,
    text: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReactToMessage {
    id: String,
    emoji: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct VoteFor {
    id: String,
    /// The answers, written exactly like in the poll. None takes the vote back.
    options: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AnswerInvitation {
    id: String,
    answer: Going,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PinThis {
    id: String,
    /// 86400, 604800 or 2592000. One week when left out.
    seconds: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeleteHere {
    id: String,
    #[serde(default)]
    keep_media: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Upload {
    file: Media,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Stored {
    /// Use it as `{"id": ...}` wherever an operation takes a file.
    id: String,
    mime: String,
    size: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateKey {
    name: String,
    /// What the key may do. Give each key only what it needs.
    permissions: Vec<Scope>,
    /// The only devices this key may use. All devices when left out.
    #[serde(default)]
    devices: Vec<String>,
    /// Unix time in seconds. The key never expires when left out.
    expires_at: Option<i64>,
    /// For a script or an AI agent: whom it may write to, how much, when, and whether a person approves each message.
    limits: Option<Limits>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Refusal {
    id: String,
    /// For whoever wrote it. The answer of the API and the webhook carry it.
    reason: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct KeyId {
    id: String,
}

/// The device's own view of a stored message, as WhatsApp needs it to act on it.
async fn target(cx: &Context, id: &str) -> Result<(MessageKey, Message), ApiError> {
    let m = cx.core.message(&cx.device, id).await?;
    let key = MessageKey { chat: m.chat.clone(), id: m.id.clone(), sender: m.sender.clone(), from_me: m.from_me };
    Ok((key, m))
}

/// A poll or an event with what is needed to answer it.
async fn question(cx: &Context, id: &str) -> Result<(Question, Option<Content>), ApiError> {
    let (key, m) = target(cx, id).await?;
    let secret = cx.core.secret_of(&cx.device, id)?;
    Ok((Question { key, secret, raw: cx.core.raw_message(&cx.device, id)? }, m.content))
}

async fn vote(cx: &Context, i: VoteFor) -> Result<Sent, ApiError> {
    let wrong = |text: String| ApiError::new(400, "VALIDATION_ERROR", text);
    let (question, content) = question(cx, &i.id).await?;
    let (options, most) = match content {
        Some(Content::Poll { options, choices, .. }) => (options, choices as usize),
        Some(Content::Quiz { options, .. }) => (options, 1),
        _ => return Err(ApiError::new(400, "NOT_A_POLL", "This message is not a poll or a quiz.")),
    };
    if let Some(unknown) = i.options.iter().find(|o| !options.contains(o)) {
        return Err(wrong(format!("options: \"{unknown}\" is not an answer of this poll.")));
    }
    // WhatsApp writes 0 for a poll where every answer may be picked.
    if most > 0 && i.options.len() > most {
        return Err(wrong(format!("options: this poll takes at most {most}.")));
    }
    let sent = cx.core.act(&cx.device, Vote { question, options: i.options.clone() }).await?;
    cx.core.note_answer(&cx.device, &i.id, &i.options).await?;
    Ok(sent)
}

async fn answer_event(cx: &Context, i: AnswerInvitation) -> Result<Sent, ApiError> {
    let (question, content) = question(cx, &i.id).await?;
    if !matches!(content, Some(Content::Event { .. })) {
        return Err(ApiError::new(400, "NOT_AN_EVENT", "This message is not an event."));
    }
    let word = match i.answer {
        Going::Going => "going",
        Going::NotGoing => "not_going",
        Going::Maybe => "maybe",
    };
    let sent = cx.core.act(&cx.device, AnswerEvent { question, answer: i.answer }).await?;
    cx.core.note_answer(&cx.device, &i.id, &[word.into()]).await?;
    Ok(sent)
}

async fn mark(cx: Context, id: String, played: bool) -> Result<Done, ApiError> {
    let (key, _) = target(&cx, &id).await?;
    if key.from_me {
        return Err(ApiError::new(
            400,
            "OWN_MESSAGE",
            "This number sent the message itself, so there is nothing to mark.",
        ));
    }
    let sender = key.sender.filter(|_| key.chat.ends_with("@g.us"));
    cx.core.act(&cx.device, MarkRead { chat: key.chat, sender, ids: vec![key.id], played }).await
}

/// WhatsApp does not send our own changes back to us, so they are written down here.
async fn note(cx: &Context, sent: &Sent, m: &Message, change: Change) -> Result<(), ApiError> {
    cx.core.note_change(&cx.device, sent.id.clone(), &m.chat, change).await
}

async fn react(cx: &Context, id: String, emoji: String) -> Result<Sent, ApiError> {
    let (key, m) = target(cx, &id).await?;
    let sent = cx.core.act(&cx.device, React { key, emoji: emoji.clone() }).await?;
    note(cx, &sent, &m, Change::Reaction { target: id, emoji }).await?;
    Ok(sent)
}

async fn forward(cx: &Context, i: Forward) -> Result<Message, ApiError> {
    let refuse = |text: &str| ApiError::new(422, "CANNOT_FORWARD", text);
    let m = cx.core.message(&cx.device, &i.id).await?;
    let mut content = m.content.ok_or_else(|| refuse("The content of this message is gone."))?;
    match &content {
        Content::Image { view_once: true, .. } | Content::Video { view_once: true, .. } => {
            return Err(refuse("A view once message cannot be forwarded."));
        }
        Content::Unreadable { .. } => return Err(refuse("Nobody here knows what this message says.")),
        Content::Other { .. } | Content::Choice { .. } | Content::Order { .. } | Content::Album { .. } => {
            return Err(refuse("This kind of message cannot be forwarded. The pictures of an album can, one by one."));
        }
        _ => {}
    }
    if content.file().is_some() {
        let media = cx.core.message_file(&cx.device, &i.id).await?;
        if let Some(file) = content.files().into_iter().next() {
            *file = media;
        }
    }
    let new = NewMessage {
        device: cx.device.clone(),
        chat: i.to.0,
        content,
        extras: Extras { forwarded: true, any_hour: i.any_hour, ..Extras::default() },
        reply_to: None,
        idempotency_key: cx.idempotency_key.clone(),
        send_at: None,
        metadata: i.metadata,
    };
    deliver(cx, new, i.wait_seconds).await
}

async fn described(cx: &Context, media: Media) -> Result<FileInfo, ApiError> {
    let none = || ApiError::new(404, "MEDIA_NOT_FOUND", "There is no such file.");
    let id = media.id.ok_or_else(none)?;
    let path = cx.core.media.here(&id).await?.ok_or_else(none)?;
    let size = tokio::fs::metadata(&path).await.map_err(|_| none())?.len();
    let mime = match media.mime {
        Some(mime) => mime,
        None => crate::media::kind(&path).await?.unwrap_or("application/octet-stream").into(),
    };
    Ok(FileInfo { url: format!("{}/v1/media/{id}", cx.core.settings.base_path), id, name: media.name, mime, size })
}

fn devices() -> Vec<Op> {
    use Scope::{Read, Session};
    use Verb::{Delete, Get, Post};
    vec![
        op(
            "devices.list",
            Get,
            "/devices",
            Read,
            "List the devices and how each one is doing.",
            |cx, i: FindDevices| async move {
                let word = i.search.unwrap_or_default().trim().to_lowercase();
                let named = |d: &Device| {
                    let all = [Some(&d.id), d.name.as_ref(), d.jid.as_ref()];
                    all.into_iter().flatten().any(|text| text.to_lowercase().contains(&word))
                };
                let fits = |d: &Device| cx.caller.may_use(&d.id).is_ok() && named(d);
                let all = cx.core.devices().await?.into_iter();
                Ok(all.filter(|d| fits(d) && i.state.as_ref().is_none_or(|s| s == d.state)).collect::<Vec<Device>>())
            },
        ),
        op(
            "devices.stop_many",
            Post,
            "/devices/stop",
            Session,
            "Stop several devices in one step. They stay linked, and messages wait until they are started.",
            |cx, i: Several| async move {
                let mut all = Vec::new();
                for id in several(&cx, i).await? {
                    all.push(Switched::from(cx.core.stop_device(&id).await, id));
                }
                Ok(all)
            },
        ),
        op(
            "devices.start_many",
            Post,
            "/devices/start",
            Session,
            "Start several devices in one step, one after another.",
            |cx, i: Several| async move {
                let mut all = Vec::new();
                for id in several(&cx, i).await? {
                    all.push(Switched::from(cx.core.start_device(&id).await, id));
                }
                Ok(all)
            },
        ),
        op(
            "devices.create",
            Post,
            "/devices",
            Session,
            "Add a device. Link a number to it with the QR code or a pairing code.",
            |cx, i: CreateDevice| async move {
                match &i.id {
                    Some(id) => cx.caller.may_use(id)?,
                    None if cx.caller.devices.is_empty() => {}
                    None => {
                        let reason = "This API key is limited to some devices. Name one of them in `id`.";
                        return Err(ApiError::new(403, "DEVICE_NOT_ALLOWED", reason));
                    }
                }
                cx.core.add_device(NewDevice { id: i.id, webhook: i.webhook, proxy: i.proxy }).await
            },
        )
        .status(201),
        op("devices.get", Get, "/devices/{device}", Read, "Read one device.", |cx, _: Nothing| async move {
            cx.core.device(&cx.device).await
        }),
        op(
            "devices.delete",
            Delete,
            "/devices/{device}",
            Session,
            "Log a device out and delete it with its messages.",
            |cx, _: Nothing| async move { cx.core.remove_device(&cx.device).await.map(unlinked) },
        ),
        op(
            "devices.qr",
            Get,
            "/devices/{device}/qr",
            Session,
            "Get the QR code that links a number to this device.",
            |cx, _: Nothing| async move {
                Ok(match cx.core.login(&cx.device).await? {
                    Login::AlreadyLinked => Scan { linked: true, code: None, picture: None, expires_at: None },
                    Login::Scan(qr) => Scan {
                        linked: false,
                        code: Some(qr.code),
                        picture: Some(format!("{}/statics/qrcode/{}.png", cx.core.settings.base_path, qr.token)),
                        expires_at: Some(qr.expires_at),
                    },
                })
            },
        ),
        op(
            "devices.pair_code",
            Post,
            "/devices/{device}/pair-code",
            Session,
            "Get a code to type on the phone instead of scanning.",
            |cx, i: Phone| async move { cx.core.pair_code(&cx.device, &i.phone).await.map(|code| PairCode { code }) },
        ),
        op(
            "devices.make_link_page",
            Post,
            "/devices/{device}/link-page",
            Session,
            "Make a link that somebody opens to link their own number here, without a key. It works once, and a new one ends the one before it.",
            |cx, i: NewLinkPage| async move { cx.core.new_link_page(&cx.device, i).await },
        )
        .status(201),
        op(
            "devices.link_page",
            Get,
            "/devices/{device}/link-page",
            Session,
            "Read until when the link for linking works, how many tries are left and whether a number was linked with it.",
            |cx, _: Nothing| async move { cx.core.link_page(&cx.device) },
        ),
        op(
            "devices.end_link_page",
            Delete,
            "/devices/{device}/link-page",
            Session,
            "End the link for linking before its time.",
            |cx, _: Nothing| async move { cx.core.end_link_page(&cx.device).await.map(|()| DONE) },
        ),
        op(
            "devices.logout",
            Post,
            "/devices/{device}/logout",
            Session,
            "Unlink the number and keep the device.",
            |cx, _: Nothing| async move { cx.core.logout(&cx.device).await.map(unlinked) },
        ),
    ]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Several {
    /// The ids. Leave it out for every device that this key may use.
    devices: Option<Vec<String>>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Switched {
    id: String,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl Switched {
    fn from(result: Result<(), ApiError>, id: String) -> Self {
        let error = result.err().map(|e| e.message);
        Self { id, ok: error.is_none(), error }
    }
}

/// One that this key may not use refuses the whole request, before anything happens.
async fn several(cx: &Context, i: Several) -> Result<Vec<String>, ApiError> {
    if let Some(ids) = i.devices {
        ids.iter().try_for_each(|id| cx.caller.may_use(id))?;
        return Ok(ids);
    }
    let all = cx.core.devices().await?.into_iter();
    Ok(all.filter(|d| d.jid.is_some() && cx.caller.may_use(&d.id).is_ok()).map(|d| d.id).collect())
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FindDevices {
    /// A part of the id, the name or the number.
    search: Option<String>,
    /// Such as `logged_in` or `disconnected`.
    state: Option<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Unlinked {
    ok: bool,
    /// WhatsApp did not confirm the goodbye, because the device was offline for example. The phone goes on listing it.
    still_on_phone: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    todo: Option<&'static str>,
}

fn unlinked(still_on_phone: bool) -> Unlinked {
    let todo = "On the phone, open WhatsApp, Linked devices, tap this device and log it out there.";
    Unlinked { ok: true, still_on_phone, todo: still_on_phone.then_some(todo) }
}

async fn deliver(cx: &Context, new: NewMessage, wait: u64) -> Result<Message, ApiError> {
    let sent = cx.core.send_by(cx.caller.bound.clone(), new).await?;
    if wait == 0 {
        return Ok(sent);
    }
    let parts = sent.parts;
    let done = cx.core.settle(&cx.device, &sent.id, Duration::from_secs(wait.min(60))).await?;
    Ok(Message { parts, ..done })
}

/// One operation for every kind of message.
fn sending() -> Vec<Op> {
    macro_rules! send {
        ($name:literal, $path:literal, $summary:literal, $Send:ident) => {
            op($name, Verb::Post, $path, Scope::Send, $summary.trim_ascii(), |cx, i: content::$Send| async move {
                let (new, wait) = i.split(cx.device.clone(), cx.idempotency_key.clone());
                deliver(&cx, new, wait).await
            })
            .keeps_limits()
            .status(202)
        };
    }
    content::each_kind!(send)
}

fn messages() -> Vec<Op> {
    use Scope::{Delete as Remove, Manage, Read, Send};
    use Verb::{Delete, Get, Post, Put};
    vec![
        op(
            "messages.send",
            Post,
            "/devices/{device}/messages",
            Send,
            "Send a message of any kind. `type` says which one.",
            |cx, i: SendAny| async move {
                let (new, wait) = i.split(cx.device.clone(), cx.idempotency_key.clone());
                deliver(&cx, new, wait).await
            },
        )
        .keeps_limits()
        .status(202)
        .not_a_tool(),
        op(
            "messages.waiting",
            Get,
            "/approvals",
            Manage,
            "List the messages that wait until a person approves them, the oldest first.",
            |cx, _: Nothing| async move {
                let all = cx.core.devices().await?.into_iter().map(|d| d.id);
                cx.core.waiting(all.filter(|id| cx.caller.may_use(id).is_ok()).collect()).await
            },
        ),
        op(
            "messages.approve",
            Post,
            "/devices/{device}/messages/{id}/approve",
            Manage,
            "Send a message that waits for a person.",
            |cx, i: OneMessage| async move { cx.core.approve(&cx.device, &i.id).await },
        ),
        op(
            "messages.refuse",
            Post,
            "/devices/{device}/messages/{id}/refuse",
            Manage,
            "End a message that waits for a person, so that it is never sent.",
            |cx, i: Refusal| async move { cx.core.refuse(&cx.device, &i.id, i.reason).await },
        ),
        op(
            "messages.cancel",
            Post,
            "/devices/{device}/messages/{id}/cancel",
            Send,
            "Take back a message that is still waiting to be sent.",
            |cx, i: OneMessage| async move { cx.core.cancel(&cx.device, &i.id).await },
        ),
        op(
            "messages.forward",
            Post,
            "/devices/{device}/messages/{id}/forward",
            Send,
            "Forward a message with its files to another chat.",
            |cx, i: Forward| async move { forward(&cx, i).await },
        )
        .keeps_limits()
        .status(202),
        op(
            "messages.file",
            Get,
            "/devices/{device}/messages/{id}/file",
            Read,
            "Download the file of a message.",
            |cx, i: OneMessage| async move {
                let media = cx.core.message_file(&cx.device, &i.id).await?;
                described(&cx, media).await
            },
        )
        .file(),
        op(
            "channels.file",
            Get,
            "/devices/{device}/channels/{channel}/messages/{server_id}/file",
            Read,
            "Download the file of a message in a channel.",
            |cx, i: ChannelFile| async move {
                let media = cx.core.channel_file(&cx.device, i.channel, i.server_id).await?;
                described(&cx, media).await
            },
        )
        .file(),
        op(
            "messages.reactions",
            Get,
            "/devices/{device}/messages/{id}/reactions",
            Read,
            "List who reacted to a message and with what.",
            |cx, i: OneMessage| async move {
                cx.core.message(&cx.device, &i.id).await?;
                cx.core.reactions(&cx.device, &i.id)
            },
        ),
        op(
            "messages.votes",
            Get,
            "/devices/{device}/messages/{id}/votes",
            Read,
            "Count the votes of a poll or quiz, or the answers to an event.",
            |cx, i: OneMessage| async move { cx.core.votes(&cx.device, &i.id).await },
        ),
        op(
            "messages.vote",
            Put,
            "/devices/{device}/messages/{id}/vote",
            Send,
            "Vote in a poll or a quiz. The options replace an earlier vote.",
            |cx, i: VoteFor| async move { vote(&cx, i).await },
        ),
        op(
            "messages.answer_event",
            Put,
            "/devices/{device}/messages/{id}/answer",
            Send,
            "Answer an invitation to an event.",
            |cx, i: AnswerInvitation| async move { answer_event(&cx, i).await },
        ),
        op(
            "messages.list",
            Get,
            "/devices/{device}/messages",
            Read,
            "List messages, newest first, of one chat or of all, with filters and search.",
            |cx, i: Which| async move { cx.core.messages(&cx.device, i).await },
        ),
        op(
            "messages.get",
            Get,
            "/devices/{device}/messages/{id}",
            Read,
            "Read one message and how far it got.",
            |cx, i: OneMessage| async move {
                let mut found = cx.core.message(&cx.device, &i.id).await?;
                found.reactions = cx.core.reactions(&cx.device, &i.id)?;
                Ok(found)
            },
        ),
        op(
            "messages.story",
            Get,
            "/devices/{device}/messages/{id}/story",
            Read,
            "Read every step of a message with its time, what your webhooks were told, and what you can do now.",
            |cx, i: OneMessage| async move { cx.core.story(&cx.device, &i.id).await },
        ),
        op(
            "messages.edit",
            Put,
            "/devices/{device}/messages/{id}",
            Send,
            "Change the text of a sent message. WhatsApp allows this for 15 minutes.",
            |cx, i: EditMessage| async move {
                let (key, m) = target(&cx, &i.id).await?;
                if !key.from_me {
                    let text = "Only messages sent by this number can be edited.";
                    return Err(ApiError::new(403, "NOT_YOUR_MESSAGE", text));
                }
                let caption = m.content.as_ref().and_then(Content::file).is_some();
                let raw = if caption { cx.core.raw_message(&cx.device, &i.id)? } else { None };
                let sent = cx.core.act(&cx.device, Edit { key, text: i.text.clone(), raw }).await?;
                let content = Box::new(Content::Text { text: i.text, link_preview: false });
                note(&cx, &sent, &m, Change::Edit { target: i.id, content }).await?;
                Ok(sent)
            },
        ),
        op(
            "messages.revoke",
            Delete,
            "/devices/{device}/messages/{id}",
            Remove,
            "Delete a message for everyone. Group admins can delete messages of others.",
            |cx, i: OneMessage| async move {
                let (key, m) = target(&cx, &i.id).await?;
                if m.chat == STATUS {
                    return super::people::revoke_status(&cx, i.id).await;
                }
                let by_admin = !key.from_me;
                let sent = cx.core.act(&cx.device, Revoke { key }).await?;
                note(&cx, &sent, &m, Change::Revoke { target: i.id, by_admin }).await?;
                Ok(sent)
            },
        ),
        op(
            "messages.delete_for_me",
            Post,
            "/devices/{device}/messages/{id}/delete-for-me",
            Remove,
            "Delete a message on the devices of this number only.",
            |cx, i: DeleteHere| async move {
                let (key, m) = target(&cx, &i.id).await?;
                let ask = DeleteForMe { key, sent_at: m.created_at, keep_media: i.keep_media };
                let done = cx.core.act(&cx.device, ask).await?;
                cx.core.removed(&cx.device, i.id).await?;
                Ok(done)
            },
        ),
        op(
            "messages.react",
            Put,
            "/devices/{device}/messages/{id}/reaction",
            Send,
            "React to a message with an emoji.",
            |cx, i: ReactToMessage| async move { react(&cx, i.id, i.emoji).await },
        ),
        op(
            "messages.unreact",
            Delete,
            "/devices/{device}/messages/{id}/reaction",
            Send,
            "Take a reaction back.",
            |cx, i: OneMessage| async move { react(&cx, i.id, String::new()).await },
        ),
        op(
            "messages.star",
            Post,
            "/devices/{device}/messages/{id}/star",
            Manage,
            "Star a message.",
            |cx, i: OneMessage| async move {
                let (key, _) = target(&cx, &i.id).await?;
                cx.core.act(&cx.device, Star { key, on: true }).await
            },
        ),
        op(
            "messages.unstar",
            Delete,
            "/devices/{device}/messages/{id}/star",
            Manage,
            "Remove the star from a message.",
            |cx, i: OneMessage| async move {
                let (key, _) = target(&cx, &i.id).await?;
                cx.core.act(&cx.device, Star { key, on: false }).await
            },
        ),
        op(
            "messages.pin",
            Post,
            "/devices/{device}/messages/{id}/pin",
            Send,
            "Pin a message in its chat for everyone.",
            |cx, i: PinThis| async move {
                let (key, _) = target(&cx, &i.id).await?;
                cx.core.act(&cx.device, PinMessage { key, seconds: Some(i.seconds.unwrap_or(604_800)) }).await
            },
        ),
        op(
            "messages.unpin",
            Delete,
            "/devices/{device}/messages/{id}/pin",
            Send,
            "Unpin a message.",
            |cx, i: OneMessage| async move {
                let (key, _) = target(&cx, &i.id).await?;
                cx.core.act(&cx.device, PinMessage { key, seconds: None }).await as Result<Sent, _>
            },
        ),
        op(
            "messages.read",
            Post,
            "/devices/{device}/messages/{id}/read",
            Send,
            "Send the read receipt of a received message.",
            |cx, i: OneMessage| mark(cx, i.id, false),
        ),
        op(
            "messages.played",
            Post,
            "/devices/{device}/messages/{id}/played",
            Send,
            "Tell the sender that a voice note was played.",
            |cx, i: OneMessage| mark(cx, i.id, true),
        ),
    ]
}

fn files_and_keys() -> Vec<Op> {
    use Scope::{Admin, Read, Send};
    use Verb::{Delete, Get, Post};
    vec![
        op(
            "media.upload",
            Post,
            "/media",
            Send,
            "Store a file once and use its id in later requests.",
            |cx, mut i: Upload| async move {
                cx.core.media.fill(&mut i.file).await?;
                let path = i.file.file.unwrap_or_default();
                let size = tokio::fs::metadata(path).await.map_err(anyhow::Error::from)?.len();
                Ok(Stored { id: i.file.id.unwrap_or_default(), mime: i.file.mime.unwrap_or_default(), size })
            },
        )
        .keeps_limits().status(201),
        op("media.get", Get, "/media/{id}", Read, "Download a stored file.", |cx, i: OneFile| async move {
            let media = Media { id: Some(i.id), ..Media::default() };
            described(&cx, media).await
        })
        .file(),
        op(
            "keys.list",
            Get,
            "/keys",
            Admin,
            "List the API keys. Their secrets are not stored.",
            |cx, _: Nothing| async move { cx.core.access.list(&cx.core.store).await },
        ),
        op(
            "keys.create",
            Post,
            "/keys",
            Admin,
            "Create an API key with its own permissions and devices.",
            |cx, i: CreateKey| async move {
                if i.permissions.is_empty() {
                    return Err(ApiError::new(
                        400,
                        "VALIDATION_ERROR",
                        "permissions: give the key at least one permission.",
                    ));
                }
                for scope in &i.permissions {
                    cx.caller.may(*scope)?;
                }
                if i.devices.is_empty() && !cx.caller.devices.is_empty() {
                    let text = "devices: your own key is limited to some devices, so name the devices of the new key.";
                    return Err(ApiError::new(403, "DEVICE_NOT_ALLOWED", text));
                }
                for device in &i.devices {
                    cx.caller.may_use(device)?;
                }
                let id = format!("key_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
                let CreateKey { name, permissions, devices, expires_at, mut limits } = i;
                if let Some(limits) = &mut limits {
                    limits.check()?;
                    if permissions.iter().any(|p| !matches!(p, Scope::Read | Scope::Send)) {
                        let text = "limits: such a key can only read and send. Other permissions would lead around the limits.";
                        return Err(ApiError::new(400, "VALIDATION_ERROR", text));
                    }
                }
                let key = Key { id, name, permissions, devices, created_at: now(), expires_at, limits, last_used_at: None };
                cx.core.access.create(&cx.core.store, key).await as Result<NewKey, _>
            },
        )
        .status(201),
        op(
            "keys.revoke",
            Delete,
            "/keys/{id}",
            Admin,
            "Revoke an API key. It stops working at once.",
            |cx, i: KeyId| async move { cx.core.access.revoke(&cx.core.store, i.id).await.map(|()| DONE) },
        ),
    ]
}

pub fn ops() -> Vec<Op> {
    [devices(), sending(), messages(), files_and_keys()].into_iter().flatten().collect()
}
