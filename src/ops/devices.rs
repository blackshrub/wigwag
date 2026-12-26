//! The connection of a device, and the state of the server.

use base64::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::patch::{Alone, Patch};
use super::types::Address;
use super::{Context, DONE, Nothing, Op, Scope, Verb, op};
use crate::core::{ApiError, PasskeyStep};
use crate::engine::{Proxy, Reach};
use crate::webhook::{self, Webhook, Wish};

#[derive(Debug, Serialize, JsonSchema)]
struct ProxyInfo {
    /// The device's own proxy, without its name and password.
    proxy: Option<String>,
    /// The proxy it goes through: its own, or the one for the whole server.
    in_use: Option<String>,
    /// Whether the device was connected and now connects again.
    reconnected: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Checked {
    /// The proxy that was tried, without its name and password. Nothing for a direct connection.
    through: Option<String>,
    #[serde(flatten)]
    reach: Reach,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetProxy {
    /// Such as `socks5://user:password@host:1080`. Also http and https. Nothing removes it.
    proxy: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CheckProxy {
    /// Try this address instead of the one in use.
    proxy: Option<String>,
}

/// What `navigator.credentials.get()` gave, with its bytes in base64url.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct PasskeyAnswer {
    id: String,
    raw_id: String,
    #[serde(rename = "type")]
    kind: String,
    response: PasskeyProof,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct PasskeyProof {
    #[serde(rename = "clientDataJSON")]
    client_data: String,
    authenticator_data: String,
    signature: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    user_handle: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OneChannel {
    channel: Address,
}

#[derive(Debug, Serialize, JsonSchema)]
struct ServerInfo {
    version: &'static str,
    os: &'static str,
    /// The largest file it takes, in bytes.
    max_file_bytes: u64,
}

fn proxy_info(cx: &Context, reconnected: bool) -> Result<ProxyInfo, ApiError> {
    let own = cx.core.own_proxy(&cx.device)?;
    let used = cx.core.proxy(&cx.device)?;
    Ok(ProxyInfo { proxy: own.map(|p| p.shown()), in_use: used.map(|p| p.shown()), reconnected })
}

/// The device's own webhook. An empty one when it has none.
async fn own_webhook(cx: &Context) -> Result<Webhook, ApiError> {
    let id = webhook::own(&cx.device);
    if let Ok(webhook) = cx.core.webhook(&id) {
        return Ok(webhook);
    }
    let created_at = cx.core.device(&cx.device).await?.created_at;
    Ok(Webhook {
        id,
        device: Some(cx.device.clone()),
        wish: Wish::default(),
        has_secret: false,
        created_at,
        last: None,
    })
}

pub fn ops() -> Vec<Op> {
    use Scope::{Admin, Read, Session};
    use Verb::{Delete, Get, Patch as Change, Post, Put};
    vec![
        op(
            "devices.reconnect",
            Post,
            "/devices/{device}/reconnect",
            Admin,
            "Close the connection to WhatsApp and open a new one.",
            |cx, _: Nothing| async move { cx.core.reconnect(&cx.device).await.map(|()| DONE) },
        ),
        op(
            "devices.stop",
            Post,
            "/devices/{device}/stop",
            Session,
            "Close the connection and leave the device stopped, also after a restart. The number stays linked, and messages wait until it is started.",
            |cx, _: Nothing| async move { cx.core.stop_device(&cx.device).await.map(|()| DONE) },
        ),
        op(
            "devices.start",
            Post,
            "/devices/{device}/start",
            Session,
            "Connect a stopped device again.",
            |cx, _: Nothing| async move { cx.core.start_device(&cx.device).await.map(|()| DONE) },
        ),
        op(
            "devices.proxy",
            Get,
            "/devices/{device}/proxy",
            Admin,
            "Read which proxy a device goes through.",
            |cx, _: Nothing| async move { proxy_info(&cx, false) },
        ),
        op(
            "devices.set_proxy",
            Put,
            "/devices/{device}/proxy",
            Admin,
            "Give a device its own proxy, or take it away. A connected device connects again.",
            |cx, i: SetProxy| async move {
                let reconnected = cx.core.set_proxy(&cx.device, i.proxy.as_deref()).await?;
                proxy_info(&cx, reconnected)
            },
        ),
        op(
            "devices.check_proxy",
            Post,
            "/devices/{device}/proxy/check",
            Admin,
            "Check whether WhatsApp can be reached through a proxy.",
            |cx, i: CheckProxy| async move {
                let given = i.proxy.filter(|p| !p.trim().is_empty()).map(|p| Proxy::parse(&p)).transpose()?;
                let way = if given.is_some() { given } else { cx.core.proxy(&cx.device)? };
                let reach = cx.core.reach(way.as_ref()).await;
                Ok::<_, ApiError>(Checked { through: way.map(|p| p.shown()), reach })
            },
        ),
        op(
            "devices.passkey",
            Get,
            "/devices/{device}/passkey",
            Admin,
            "Read whether linking waits for a passkey, with the challenge for the browser.",
            |cx, _: Nothing| async move { Ok::<PasskeyStep, ApiError>(cx.core.line(&cx.device)?.passkey()) },
        ),
        op(
            "devices.answer_passkey",
            Post,
            "/devices/{device}/passkey",
            Admin,
            "Pass on what the browser answered to the passkey challenge.",
            |cx, i: PasskeyAnswer| async move {
                let bad = |_| ApiError::new(400, "VALIDATION_ERROR", "rawId: this is not base64url.");
                let credential = BASE64_URL_SAFE_NO_PAD.decode(i.raw_id.trim_end_matches('=')).map_err(bad)?;
                let answer = serde_json::to_vec(&i).map_err(anyhow::Error::from)?;
                cx.core.answer_passkey(&cx.device, answer, credential).await.map(|()| DONE)
            },
        )
        .not_a_tool(),
        op(
            "devices.confirm_passkey",
            Post,
            "/devices/{device}/passkey/confirm",
            Admin,
            "Confirm that the phone shows the same code.",
            |cx, _: Nothing| async move { cx.core.confirm_passkey(&cx.device).await.map(|()| DONE) },
        )
        .not_a_tool(),
        op(
            "devices.webhook",
            Get,
            "/devices/{device}/webhook",
            Admin,
            "Read the device's own webhook.",
            |cx, _: Nothing| async move { own_webhook(&cx).await },
        ),
        op(
            "devices.set_webhook",
            Change,
            "/devices/{device}/webhook",
            Admin,
            "Change the device's own webhook. An empty url turns it off. A new url clears the secret and headers unless you send them too.",
            |cx, i: Patch<Wish, Alone>| async move {
                let id = webhook::own(&cx.device);
                let wish = i.webhook(&cx.core.webhook_wish(&id).unwrap_or_default())?;
                if !wish.url.trim().is_empty() {
                    return cx.core.save_webhook(id, Some(cx.device.clone()), wish).await;
                }
                if cx.core.webhook(&id).is_ok() {
                    cx.core.remove_webhook(&id).await?;
                }
                own_webhook(&cx).await
            },
        ),
        op(
            "devices.health",
            Get,
            "/devices/{device}/health",
            Read,
            "Read how a number is doing, in words: the connection, a restriction, what failed, how many people answer, and what to do about it.",
            |cx, _: Nothing| async move { cx.core.condition(&cx.device).await },
        ),
        op(
            "devices.test",
            Post,
            "/devices/{device}/test",
            Session,
            "Test a number: it sends a message to itself, which deletes itself again. When WhatsApp does not answer, the connection is opened anew.",
            |cx, _: Nothing| async move { cx.core.test_device(&cx.device).await },
        ),
        op(
            "channels.live",
            Post,
            "/devices/{device}/channels/{channel}/live",
            Read,
            "Follow the views and reactions of a channel live, until you stop it.",
            |cx, i: OneChannel| async move { cx.core.follow_live(&cx.device, &i.channel.0).await },
        ),
        op(
            "channels.live_list",
            Get,
            "/devices/{device}/live-channels",
            Read,
            "List the channels that are followed live.",
            |cx, _: Nothing| async move { cx.core.live_channels(&cx.device).await },
        ),
        op(
            "channels.live_stop",
            Delete,
            "/devices/{device}/channels/{channel}/live",
            Read,
            "Stop following a channel live.",
            |cx, i: OneChannel| async move { cx.core.stop_live(&cx.device, &i.channel.0).await.map(|()| DONE) },
        ),
        op(
            "server.info",
            Get,
            "/server",
            Read,
            "Read the version and the limits of this server.",
            |_, _: Nothing| async move {
                Ok::<_, ApiError>(ServerInfo {
                    version: env!("CARGO_PKG_VERSION"),
                    os: std::env::consts::OS,
                    max_file_bytes: crate::media::LARGEST,
                })
            },
        ),
        op(
            "server.metrics",
            Get,
            "/server/metrics",
            Admin,
            "Read what the server handled since its start, and the memory and disk it uses.",
            |cx, _: Nothing| async move { cx.core.metrics().await },
        ),
    ]
}
