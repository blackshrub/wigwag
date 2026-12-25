//! Files to channels, and status updates. Channels take files without encryption, which the library cannot upload, so
//! the upload and the message around it are made here.

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use whatsapp_rust::features::StatusSendOptions;
use whatsapp_rust::http::HttpRequest;
use whatsapp_rust::prelude::*;
use whatsapp_rust::request::{InfoQuery, IqError};
use whatsapp_rust::wacore::send::{media_type_from_message, stanza_type_from_message};
use whatsapp_rust::wacore_binary::builder::NodeBuilder;
use whatsapp_rust::wacore_binary::{NodeContent, NodeRef};
use whatsapp_rust::waproto::codec::message_to_vec;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{Jid, SendError};

use crate::ops::types::{ChannelMessage, Count};
use crate::ops::whatsapp::ChannelCounts;

use super::compose::{Place, Uploaded, again, compose, permanent};
use super::{Outgoing, SendFailure};

#[derive(Deserialize)]
struct Stored {
    url: String,
    direct_path: String,
    handle: String,
}

/// Uploads a file the way channels want it. `kind` is `image`, `video`, `audio` or `document`.
pub(super) async fn upload(client: &Client, bytes: Vec<u8>, kind: &str) -> Result<Place, SendFailure> {
    let hash = Sha256::digest(&bytes).to_vec();
    let token = URL_SAFE_NO_PAD.encode(&hash);
    let (length, body) = (bytes.len() as u64, axum::body::Bytes::from(bytes));
    let mut last = again("WhatsApp named no server for files.");
    for attempt in 0..2 {
        // The second round asks for a new pass, because the first one may have expired.
        let servers = client.refresh_media_conn(attempt > 0).await.map_err(again)?;
        for host in servers.hosts.iter().take(3) {
            let auth = serde_urlencoded::to_string([("auth", &servers.auth), ("token", &token)]).map_err(again)?;
            let url = format!("https://{}/newsletter/newsletter-{kind}/{token}?{auth}", host.hostname);
            let request = HttpRequest::post(url)
                .with_header("Origin", "https://web.whatsapp.com")
                .with_header("Referer", "https://web.whatsapp.com/")
                .with_body(body.clone());
            let sent = tokio::time::timeout(Duration::from_secs(300), client.http_client().execute(request));
            match sent.await {
                Ok(Ok(answer)) if answer.status_code == 200 => {
                    let stored: Stored = serde_json::from_slice(&answer.body).map_err(again)?;
                    return Ok(Place {
                        url: stored.url,
                        direct_path: stored.direct_path,
                        file_sha256: hash,
                        file_length: length,
                        handle: Some(stored.handle),
                        ..Place::default()
                    });
                }
                Ok(Ok(answer)) if answer.status_code == 413 => {
                    return Err(permanent("FILE_TOO_LARGE", "WhatsApp says this file is too large for a channel."));
                }
                Ok(Ok(answer)) => last = again(format!("the file server answered {}", answer.status_code)),
                Ok(Err(e)) => last = again(e),
                Err(_) => last = again("the file server did not answer in time"),
            }
        }
    }
    Err(last)
}

pub(super) async fn send(
    client: &Client,
    uploaded: &Uploaded,
    message: &Outgoing,
    to: Jid,
    body: wa::Message,
) -> Result<(), SendFailure> {
    // The number of the upload is not part of the message. After a restart it is gone and the file goes up again.
    let (body, handle) = match uploaded.handle(&body) {
        Some(handle) => (body, handle),
        None => {
            let body = compose(client, uploaded, message).await?;
            let handle = uploaded.handle(&body).ok_or_else(|| again("the uploaded file has no number"))?;
            (body, handle)
        }
    };
    let mut plain = NodeBuilder::new("plaintext");
    if let Some(kind) = media_type_from_message(&body) {
        plain = plain.attr("mediatype", kind);
    }
    let stanza = NodeBuilder::new("message")
        .attr("to", to)
        .attr("type", stanza_type_from_message(&body))
        .attr("id", message.id.as_str())
        .attr("media_id", handle)
        .children([plain.bytes(message_to_vec(&body)).build()])
        .build();
    client.send_node(stanza).await.map_err(again)
}

/// A status update goes to the people named in the message, because WhatsApp leaves choosing them to the sender.
pub(super) async fn status(client: &Client, message: &Outgoing, body: wa::Message) -> Result<(), SendFailure> {
    let people: Vec<Jid> = message.extras.audience.iter().filter_map(|a| a.0.parse().ok()).collect();
    if people.is_empty() {
        return Err(permanent("NO_AUDIENCE", "No contact can see this status. Name people in \"audience\"."));
    }
    let id = message.id.clone().try_into().map_err(|_| permanent("INVALID_ID", "The message id is empty."))?;
    let options = StatusSendOptions::default().with_message_id(id);
    match client.status().send_raw(body, &people, options).await {
        Ok(_) => Ok(()),
        Err(
            e @ (SendError::InvalidRequest(_) | SendError::PrimaryDeviceRejected(_) | SendError::NoRecipientDevice(_)),
        ) => Err(permanent("WA_REFUSED", e.to_string())),
        Err(e) => Err(again(e)),
    }
}

/// Views, forwards and reactions of the messages after one of them.
pub(super) async fn counts(
    client: &Client,
    channel: &Jid,
    ask: &ChannelCounts,
) -> Result<Vec<ChannelMessage>, IqError> {
    let count = ask.limit.unwrap_or(50).clamp(1, 100);
    let mut node = NodeBuilder::new("message_updates").attr("count", count).attr("after", ask.after);
    if let Some(since) = ask.since {
        node = node.attr("since", since);
    }
    let question = InfoQuery::get("newsletter", channel.clone(), Some(NodeContent::Nodes(vec![node.build()])));
    let answer = client.send_iq(question).await?;
    let updates = answer.get().get_optional_child("message_updates");
    let messages = updates.and_then(|u| u.get_optional_child("messages")).and_then(|m| m.children());
    let number = |node: &NodeRef<'_>, name: &str| node.get_attr(name).and_then(|v| v.as_str().parse::<u64>().ok());
    let one = |m: &NodeRef<'_>| {
        let total = |name: &str| m.get_optional_child(name).and_then(|n| number(n, "count"));
        let reactions = m.get_optional_child("reactions").and_then(|r| r.children()).unwrap_or_default();
        let reaction = |r: &NodeRef<'_>| {
            Some(Count { name: r.get_attr("code")?.as_str().into_owned(), count: number(r, "count").unwrap_or(0) })
        };
        Some(ChannelMessage {
            id: m.get_attr("id").map(|v| v.as_str().into_owned()).filter(|id| !id.is_empty()),
            server_id: number(m, "server_id")?,
            timestamp: number(m, "t").unwrap_or(0),
            kind: m.get_attr("type").map_or_else(|| "text".into(), |v| v.as_str().into_owned()),
            text: None,
            views: total("views_count"),
            forwards: total("forwards_count"),
            reactions: reactions.iter().filter_map(reaction).collect(),
        })
    };
    Ok(messages.unwrap_or_default().iter().filter_map(one).collect())
}
