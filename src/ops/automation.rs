//! Operations for what runs by itself: webhooks, events, templates, schedules, blasts, rules and device settings.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::patch::{ForDevice, Id, Patch};
use super::types::{Address, Destination};
use super::{Context, DONE, Nothing, Op, Scope, Verb, op};
use crate::blast::{Blast, NewBlast, OptOut, Recipient};
use crate::content::{Content, Extras};
use crate::core::{ApiError, NewMessage};
use crate::events::Event;
use crate::rules::{self, DeviceSettings};
use crate::schedule::{Plan, Schedule};
use crate::template::{self, Variables};
use crate::webhook::{self, Delivery, Webhook};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct One {
    id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OfDevice {
    /// Only the webhooks of this device.
    device: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListDeliveries {
    id: String,
    /// `delivered`, `waiting` or `failed`.
    state: Option<String>,
    /// Continue before the `id` of the last one you have.
    before: Option<i64>,
    /// 1 to 200, 50 when left out.
    limit: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OneDelivery {
    id: i64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Again {
    id: String,
    /// Unix seconds. Everything since then goes out once more, also what was accepted. Without it, only what failed.
    since: Option<i64>,
    /// Unix seconds. Now, when it is left out.
    until: Option<i64>,
    /// Only these events, such as `message`.
    #[serde(default)]
    events: Vec<String>,
}

#[derive(Debug, Serialize, JsonSchema)]
struct Resent {
    count: usize,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListEvents {
    /// The `id` of the last event you have. 0 starts at the oldest that is kept.
    #[serde(default)]
    after: i64,
    /// 1 to 1000, 100 when left out.
    limit: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SaveTemplate {
    /// Your own name for it, such as `welcome`.
    id: String,
    /// Any kind of message. Its texts may hold places such as `{{name}}`.
    content: Content,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SendTemplate {
    template: String,
    to: Destination,
    #[serde(default)]
    variables: Variables,
    /// Unix time in seconds. Sent now when left out.
    send_at: Option<i64>,
    /// Your own data about the message.
    metadata: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ByStatus {
    status: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListPeople {
    id: String,
    status: Option<String>,
    /// Continue after the `n` of the last one you have.
    #[serde(default)]
    after: i64,
    /// 1 to 1000, 100 when left out.
    limit: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OneContact {
    contact: Address,
}

/// A key that is limited to some devices sees and changes only what belongs to them.
fn may_touch(cx: &Context, device: Option<&str>) -> Result<(), ApiError> {
    match device {
        Some(device) => cx.caller.may_use(device),
        None if cx.caller.devices.is_empty() => Ok(()),
        None => Err(ApiError::new(
            403,
            "DEVICE_NOT_ALLOWED",
            "This belongs to every device, and this API key is limited to some of them.",
        )),
    }
}

fn one_webhook(cx: &Context, id: &str) -> Result<Webhook, ApiError> {
    let found = cx.core.webhook(id)?;
    may_touch(cx, found.device.as_deref())?;
    Ok(found)
}

fn webhooks() -> Vec<Op> {
    use Scope::{Manage, Read};
    use Verb::{Delete, Get, Patch as Change, Post};
    vec![
        op("webhooks.list", Get, "/webhooks", Manage, "List the webhooks.", |cx, i: OfDevice| async move {
            may_touch(&cx, i.device.as_deref())?;
            cx.core.list_webhooks(i.device.as_deref()).await
        }),
        op(
            "webhooks.create",
            Post,
            "/webhooks",
            Manage,
            "Send events to an address of yours, of one device or of all.",
            |cx, i: Patch<webhook::Wish, ForDevice>| async move {
                let device = i.beside.clone();
                may_touch(&cx, device.as_deref())?;
                if let Some(device) = &device {
                    cx.core.line(device)?;
                }
                let wish = i.apply(&webhook::Wish::default())?;
                cx.core.save_webhook(uuid::Uuid::new_v4().to_string(), device, wish).await
            },
        )
        .status(201),
        op("webhooks.get", Get, "/webhooks/{id}", Manage, "Read one webhook.", |cx, i: One| async move {
            one_webhook(&cx, &i.id)
        }),
        op(
            "webhooks.update",
            Change,
            "/webhooks/{id}",
            Manage,
            "Change a webhook. Only the fields you send change. A new url clears the secret and headers unless you send them too.",
            |cx, i: Patch<webhook::Wish, Id>| async move {
                let id = i.beside.clone().unwrap_or_default();
                let known = one_webhook(&cx, &id)?;
                let wish = i.webhook(&cx.core.webhook_wish(&id)?)?;
                cx.core.save_webhook(id, known.device, wish).await
            },
        ),
        op("webhooks.delete", Delete, "/webhooks/{id}", Manage, "Remove a webhook.", |cx, i: One| async move {
            one_webhook(&cx, &i.id)?;
            cx.core.remove_webhook(&i.id).await?;
            Ok(DONE)
        }),
        op(
            "webhooks.test",
            Post,
            "/webhooks/{id}/test",
            Manage,
            "Send a sample event now and read what the receiver answered.",
            |cx, i: One| async move {
                one_webhook(&cx, &i.id)?;
                cx.core.test_webhook(&i.id).await
            },
        ),
        op(
            "webhooks.deliveries",
            Get,
            "/webhooks/{id}/deliveries",
            Manage,
            "List what was sent to a webhook and how the receiver answered, newest first.",
            |cx, i: ListDeliveries| async move {
                // The receiver from the server's configuration gets events of every device.
                if i.id == "server" {
                    may_touch(&cx, None)?
                } else {
                    one_webhook(&cx, &i.id).map(drop)?
                }
                let found: Vec<Delivery> =
                    cx.core.deliveries(Some(i.id), i.state, i.before, i.limit.unwrap_or(50)).await?;
                Ok(found)
            },
        ),
        op(
            "webhooks.resend_failed",
            Post,
            "/webhooks/{id}/resend",
            Manage,
            "Send everything again that a webhook did not accept yet, or everything that happened since a moment.",
            |cx, i: Again| async move {
                one_webhook(&cx, &i.id)?;
                if let Some(since) = i.since {
                    return Ok(Resent { count: cx.core.replay(&i.id, since, i.until, i.events).await? });
                }
                if i.until.is_some() || !i.events.is_empty() {
                    let text = "\"until\" and \"events\" belong to \"since\".";
                    return Err(ApiError::new(400, "VALIDATION_ERROR", text));
                }
                Ok(Resent { count: cx.core.redeliver(Some(i.id), None).await? })
            },
        ),
        op(
            "webhooks.resend",
            Post,
            "/deliveries/{id}/resend",
            Manage,
            "Send one delivery again.",
            |cx, i: OneDelivery| async move {
                let device = cx.core.delivery_device(i.id)?;
                may_touch(&cx, Some(&device))?;
                Ok(Resent { count: cx.core.redeliver(None, Some(i.id)).await? })
            },
        ),
        op(
            "events.list",
            Get,
            "/events/log",
            Read,
            "Read what happened since the last event you know. The live stream is at `/v1/events`.",
            |cx, i: ListEvents| async move {
                let mut found: Vec<Event> = cx.core.events_after(i.after, i.limit.unwrap_or(100))?;
                found.retain(|e| cx.caller.may_use(&e.device).is_ok());
                Ok(found)
            },
        ),
    ]
}

fn settings_and_rules() -> Vec<Op> {
    use Scope::{Manage, Read};
    use Verb::{Delete, Get, Patch as Change, Post, Put};
    vec![
        op(
            "devices.settings",
            Get,
            "/devices/{device}/settings",
            Read,
            "Read how a device behaves: pace, opt-out words, calls and what it ignores.",
            |cx, _: Nothing| async move { cx.core.device_settings(&cx.device) },
        ),
        op(
            "devices.change_settings",
            Change,
            "/devices/{device}/settings",
            Manage,
            "Change how a device behaves. Only the fields you send change.",
            |cx, i: Patch<DeviceSettings, super::patch::Alone>| async move {
                let new = i.apply(&cx.core.device_settings(&cx.device)?)?;
                cx.core.set_device_settings(&cx.device, new).await
            },
        ),
        op(
            "rules.list",
            Get,
            "/devices/{device}/rules",
            Read,
            "List the automatic answers of a device.",
            |cx, _: Nothing| async move { cx.core.rules(&cx.device) },
        ),
        op(
            "rules.create",
            Post,
            "/devices/{device}/rules",
            Manage,
            "Answer, react, label or forward by itself when a message fits.",
            |cx, i: rules::Wish| async move { cx.core.save_rule(&cx.device, None, i).await },
        )
        .status(201),
        op("rules.get", Get, "/devices/{device}/rules/{id}", Read, "Read one rule.", |cx, i: One| async move {
            cx.core.rule(&cx.device, &i.id)
        }),
        op(
            "rules.update",
            Change,
            "/devices/{device}/rules/{id}",
            Manage,
            "Change a rule. Only the fields you send change.",
            |cx, i: Patch<rules::Wish, Id>| async move {
                let id = i.beside.clone().unwrap_or_default();
                let wish = i.apply(&cx.core.rule(&cx.device, &id)?.wish)?;
                cx.core.save_rule(&cx.device, Some(id), wish).await
            },
        ),
        op("rules.delete", Delete, "/devices/{device}/rules/{id}", Manage, "Remove a rule.", |cx, i: One| async move {
            cx.core.remove_rule(&cx.device, &i.id).await?;
            Ok(DONE)
        }),
        op("templates.list", Get, "/templates", Read, "List the templates.", |cx, _: Nothing| async move {
            cx.core.templates().await
        }),
        op("templates.get", Get, "/templates/{id}", Read, "Read one template.", |cx, i: One| async move {
            cx.core.template(&i.id)
        }),
        op(
            "templates.save",
            Put,
            "/templates/{id}",
            Manage,
            "Keep a message with places to fill in, such as `Hi {{name}}`.",
            |cx, i: SaveTemplate| async move {
                may_touch(&cx, None)?;
                cx.core.save_template(i.id, i.content).await
            },
        ),
        op("templates.delete", Delete, "/templates/{id}", Manage, "Delete a template.", |cx, i: One| async move {
            may_touch(&cx, None)?;
            cx.core.remove_template(i.id).await?;
            Ok(DONE)
        }),
        op(
            "templates.send",
            Post,
            "/devices/{device}/templates/{template}/send",
            Scope::Send,
            "Send a template with its places filled in.",
            |cx, i: SendTemplate| async move {
                let content = template::fill(&cx.core.template(&i.template)?.content, &i.variables)?;
                let new = NewMessage {
                    device: cx.device.clone(),
                    chat: i.to.0,
                    content,
                    extras: Extras::default(),
                    reply_to: None,
                    idempotency_key: cx.idempotency_key.clone(),
                    send_at: i.send_at,
                    metadata: i.metadata,
                };
                cx.core.send_by(cx.caller.bound.clone(), new).await
            },
        )
        .keeps_limits()
        .status(202),
    ]
}

fn schedules() -> Vec<Op> {
    use Scope::{Read, Send};
    use Verb::{Get, Post};
    let set = |name, path, about, to: &'static str| {
        op(name, Post, path, Send, about, move |cx: Context, i: One| async move {
            let done: Schedule = cx.core.set_schedule(&cx.device, &i.id, to).await?;
            Ok(done)
        })
    };
    vec![
        op(
            "schedules.list",
            Get,
            "/devices/{device}/schedules",
            Read,
            "List the messages planned for later, the next one first.",
            |cx, i: ByStatus| async move { cx.core.schedules(&cx.device, i.status).await },
        ),
        op(
            "schedules.create",
            Post,
            "/devices/{device}/schedules",
            Send,
            "Send a message later, once or every hour, day, week or month.",
            |cx, i: Plan| async move { cx.core.add_schedule(&cx.device, i, cx.idempotency_key.clone()).await },
        )
        .status(201),
        op(
            "schedules.get",
            Get,
            "/devices/{device}/schedules/{id}",
            Read,
            "Read one schedule.",
            |cx, i: One| async move { cx.core.schedule(&cx.device, &i.id) },
        ),
        set("schedules.pause", "/devices/{device}/schedules/{id}/pause", "Pause a schedule.", "paused"),
        set(
            "schedules.resume",
            "/devices/{device}/schedules/{id}/resume",
            "Continue a paused schedule. What it missed is not sent afterwards.",
            "active",
        ),
        set("schedules.cancel", "/devices/{device}/schedules/{id}/cancel", "End a schedule for good.", "cancelled"),
    ]
}

fn blasts() -> Vec<Op> {
    use Scope::{Manage, Read, Send};
    use Verb::{Delete, Get, Post, Put};
    let set = |name, path, about, to: &'static str| {
        op(name, Post, path, Send, about, move |cx: Context, i: One| async move {
            let done: Blast = cx.core.set_blast(&cx.device, &i.id, to).await?;
            Ok(done)
        })
    };
    vec![
        op(
            "blasts.preview",
            Post,
            "/devices/{device}/blasts/preview",
            Read,
            "Check a list of people and see the first messages, without sending anything.",
            |cx, i: NewBlast| async move { cx.core.preview_blast(&cx.device, i).await },
        ),
        op(
            "blasts.create",
            Post,
            "/devices/{device}/blasts",
            Send,
            "Send one message to many people with a pause between them. Only write to people who agreed to it.",
            |cx, i: NewBlast| async move { cx.core.add_blast(&cx.device, i, cx.idempotency_key.clone()).await },
        )
        .status(201),
        op(
            "blasts.list",
            Get,
            "/devices/{device}/blasts",
            Read,
            "List the blasts with how far they got, newest first.",
            |cx, i: ByStatus| async move { cx.core.blasts(&cx.device, i.status).await },
        ),
        op(
            "blasts.get",
            Get,
            "/devices/{device}/blasts/{id}",
            Read,
            "Read how far a blast got.",
            |cx, i: One| async move { cx.core.blast(&cx.device, &i.id) },
        ),
        op(
            "blasts.recipients",
            Get,
            "/devices/{device}/blasts/{id}/recipients",
            Read,
            "List the people of a blast and what happened to each message.",
            |cx, i: ListPeople| async move {
                let found: Vec<Recipient> =
                    cx.core.blast_people(&cx.device, &i.id, i.status, i.after, i.limit.unwrap_or(100)).await?;
                Ok(found)
            },
        ),
        set("blasts.pause", "/devices/{device}/blasts/{id}/pause", "Pause a blast.", "paused"),
        set("blasts.resume", "/devices/{device}/blasts/{id}/resume", "Continue a paused blast.", "running"),
        set("blasts.cancel", "/devices/{device}/blasts/{id}/cancel", "End a blast. Nobody else gets it.", "cancelled"),
        op(
            "opt_outs.list",
            Get,
            "/devices/{device}/opt-outs",
            Read,
            "List the people who get no blasts.",
            |cx, _: Nothing| async move {
                let found: Vec<OptOut> = cx.core.opt_outs(&cx.device).await?;
                Ok(found)
            },
        ),
        op(
            "opt_outs.add",
            Put,
            "/devices/{device}/opt-outs/{contact}",
            Manage,
            "Leave a person out of every blast.",
            |cx, i: OneContact| async move {
                cx.core.set_opt_out(&cx.device, i.contact.0, true).await?;
                Ok(DONE)
            },
        ),
        op(
            "opt_outs.remove",
            Delete,
            "/devices/{device}/opt-outs/{contact}",
            Manage,
            "Let a person get blasts again. Only do this when they agreed.",
            |cx, i: OneContact| async move {
                cx.core.set_opt_out(&cx.device, i.contact.0, false).await?;
                Ok(DONE)
            },
        ),
    ]
}

pub fn ops() -> Vec<Op> {
    [webhooks(), settings_and_rules(), schedules(), blasts()].into_iter().flatten().collect()
}
