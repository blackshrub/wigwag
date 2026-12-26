//! Operations for the connection with Chatwoot.

use super::patch::{Alone, Patch};
use super::{Context, DONE, Nothing, Op, Scope, Verb, op};
use crate::chatwoot::{History, Wish};

pub fn ops() -> Vec<Op> {
    use Scope::Admin;
    use Verb::{Delete, Get, Patch as Change, Post};
    vec![
        op(
            "chatwoot.list",
            Get,
            "/chatwoot",
            Admin,
            "List the devices that are connected to Chatwoot.",
            |cx: Context, _: Nothing| async move { cx.core.chatwoot_connections(&cx.caller).await },
        ),
        op(
            "chatwoot.get",
            Get,
            "/devices/{device}/chatwoot",
            Admin,
            "Read how a device is connected to Chatwoot.",
            |cx, _: Nothing| async move { cx.core.chatwoot(&cx.device).await },
        ),
        op(
            "chatwoot.connect",
            Change,
            "/devices/{device}/chatwoot",
            Admin,
            "Connect a device to Chatwoot, or change the connection. Give url, account_id, token and gateway, and an inbox is made. Only the fields you send change. A new url clears the token.",
            |cx, i: Patch<Wish, Alone>| async move {
                let known = cx.core.chatwoot_wish(&cx.device).unwrap_or_default();
                let wish = i.chatwoot(&known)?;
                cx.core.connect_chatwoot(&cx.device, wish, false).await
            },
        ),
        op(
            "chatwoot.disconnect",
            Delete,
            "/devices/{device}/chatwoot",
            Admin,
            "Disconnect a device from Chatwoot. The inbox and its conversations stay there.",
            |cx, _: Nothing| async move {
                cx.core.disconnect_chatwoot(&cx.device).await?;
                Ok(DONE)
            },
        ),
        op(
            "chatwoot.bring_history",
            Post,
            "/devices/{device}/chatwoot/history",
            Admin,
            "Bring the messages of the last days to Chatwoot. Messages that are there already are left alone. It goes on after the answer.",
            |cx, i: History| async move { cx.core.bring_history(&cx.device, i).await },
        ),
        op(
            "chatwoot.history",
            Get,
            "/devices/{device}/chatwoot/history",
            Admin,
            "Read how far the messages from before are.",
            |cx, _: Nothing| async move {
                cx.core.line(&cx.device)?;
                Ok(cx.core.chatwoot_history(&cx.device))
            },
        ),
    ]
}
