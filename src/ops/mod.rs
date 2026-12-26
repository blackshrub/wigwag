//! Every operation of the gateway, written once. The REST routes, the OpenAPI file, the MCP tools, the API explorer and
//! the command line all come from this list, so they cannot drift apart.

pub mod automation;
pub mod calls;
pub mod chatwoot;
pub mod devices;
pub mod gateway;
pub mod openapi;
pub mod patch;
pub mod people;
pub mod rest;
pub mod types;
pub mod whatsapp;

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use schemars::generate::SchemaGenerator;
use schemars::{JsonSchema, Schema};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::core::{ApiError, Core};
use crate::limits::Bound;

/// What a key may do. A key holds any set of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// Look at devices, chats, messages, contacts and groups.
    Read,
    /// Send messages, reactions, statuses and calls.
    Send,
    /// Change groups, labels, contacts, templates, schedules and webhooks.
    Manage,
    /// Change the profile, privacy settings and the block list.
    Privacy,
    /// Delete messages, chats and media.
    Delete,
    /// Link, restart and log out devices.
    Session,
    /// API keys, server settings and the audit log.
    Admin,
}

impl Scope {
    pub const ALL: [Self; 7] =
        [Self::Read, Self::Send, Self::Manage, Self::Privacy, Self::Delete, Self::Session, Self::Admin];

    pub fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Send => "send",
            Self::Manage => "manage",
            Self::Privacy => "privacy",
            Self::Delete => "delete",
            Self::Session => "session",
            Self::Admin => "admin",
        }
    }
}

/// Who is calling: one API key, or the owner's login.
#[derive(Debug, Clone)]
pub struct Caller {
    pub name: String,
    pub scopes: Vec<Scope>,
    /// The only devices this caller may use. Empty means all of them.
    pub devices: Vec<String>,
    /// What a limited key may send.
    pub bound: Option<Arc<Bound>>,
}

impl Caller {
    pub fn owner() -> Self {
        Self { name: "owner".into(), scopes: Scope::ALL.into(), devices: Vec::new(), bound: None }
    }

    pub fn may(&self, scope: Scope) -> Result<(), ApiError> {
        if self.scopes.contains(&scope) {
            return Ok(());
        }
        let text =
            format!("This API key has no \"{}\" permission. Use another key, or add it to this one.", scope.name());
        Err(ApiError::new(403, "MISSING_PERMISSION", text))
    }

    /// For everything a key with limits must leave alone, because nobody counts or approves it there.
    pub fn is_free(&self) -> Result<(), ApiError> {
        if self.bound.is_none() {
            return Ok(());
        }
        let text = "This API key has limits, so it can send messages and nothing else. Use another key for this.";
        Err(ApiError::new(403, "KEY_HAS_LIMITS", text))
    }

    pub fn may_run(&self, op: &Op) -> Result<(), ApiError> {
        self.may(op.scope)?;
        if op.scope == Scope::Send && !op.keeps_limits { self.is_free() } else { Ok(()) }
    }

    pub fn may_use(&self, device: &str) -> Result<(), ApiError> {
        if self.devices.is_empty() || self.devices.iter().any(|d| d == device) {
            return Ok(());
        }
        Err(ApiError::new(403, "DEVICE_NOT_ALLOWED", format!("This API key may not use the device \"{device}\".")))
    }
}

/// What a handler gets next to its input.
#[derive(Clone)]
pub struct Context {
    pub core: Arc<Core>,
    pub caller: Caller,
    /// Filled and checked for every operation whose path names a device.
    pub device: String,
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl Verb {
    pub fn name(self) -> &'static str {
        match self {
            Self::Get => "get",
            Self::Post => "post",
            Self::Put => "put",
            Self::Patch => "patch",
            Self::Delete => "delete",
        }
    }
}

type Run = Box<dyn Fn(Context, Value) -> BoxFuture<'static, Result<Value, ApiError>> + Send + Sync>;
type Describe = fn(&mut SchemaGenerator) -> Schema;

pub struct Op {
    /// `area.action`, also the name of the MCP tool.
    pub name: &'static str,
    pub verb: Verb,
    /// Below `/v1`. `{device}` is taken out before the handler sees the input.
    pub path: &'static str,
    pub scope: Scope,
    pub summary: &'static str,
    /// The status of a successful answer.
    pub status: u16,
    pub input: Describe,
    pub output: Describe,
    /// REST answers with the bytes of the file, and everything else with the description of it.
    pub is_file: bool,
    /// Offered to language models. One tool must not repeat what others do better.
    pub is_tool: bool,
    /// A key with limits may use it, because it sends through `Core::send_by`.
    pub keeps_limits: bool,
    run: Run,
}

impl Op {
    pub fn status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }

    pub fn file(mut self) -> Self {
        self.is_file = true;
        self
    }

    pub fn not_a_tool(mut self) -> Self {
        self.is_tool = false;
        self
    }

    pub fn keeps_limits(mut self) -> Self {
        self.keeps_limits = true;
        self
    }

    pub fn takes_device(&self) -> bool {
        self.path.contains("{device}")
    }

    pub fn area(&self) -> &'static str {
        self.name.split('.').next().unwrap_or(self.name)
    }
}

/// An input without fields.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct Nothing {}

/// The answer of operations that have nothing to tell besides success.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Done {
    pub ok: bool,
}

pub const DONE: Done = Done { ok: true };

/// What is wrong with the JSON of a request. A text with a real line break in it is the usual case.
pub(crate) fn json_fault(e: &serde_json::Error) -> String {
    let hint = if e.to_string().starts_with("control character") {
        ". A line break inside a text is written as \\n, and a tab as \\t"
    } else {
        ""
    };
    format!("{e}{hint}")
}

pub fn op<I, O, F, Fut>(
    name: &'static str,
    verb: Verb,
    path: &'static str,
    scope: Scope,
    summary: &'static str,
    handler: F,
) -> Op
where
    I: DeserializeOwned + JsonSchema + Send + 'static,
    O: Serialize + JsonSchema + 'static,
    F: Fn(Context, I) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<O, ApiError>> + Send + 'static,
{
    let run: Run = Box::new(move |cx, input| {
        let parsed = parse::<I>(input).map(|input| handler(cx, input));
        Box::pin(async move {
            let output = parsed?.await?;
            serde_json::to_value(output).map_err(|e| ApiError::from(anyhow::Error::from(e)))
        })
    });
    Op {
        name,
        verb,
        path,
        scope,
        summary,
        status: 200,
        input: |g| g.subschema_for::<I>(),
        output: |g| g.subschema_for::<O>(),
        is_file: false,
        is_tool: true,
        keeps_limits: false,
        run,
    }
}

/// One readable error that names the field.
fn parse<T: DeserializeOwned>(input: Value) -> Result<T, ApiError> {
    serde_path_to_error::deserialize(input).map_err(|e| {
        let field = e.path().to_string();
        let problem = e.into_inner().to_string();
        let text = if field == "." { problem } else { format!("{field}: {problem}") };
        ApiError::new(400, "VALIDATION_ERROR", text)
    })
}

/// Every operation there is.
pub fn all() -> Registry {
    Registry::new(
        [
            gateway::ops(),
            devices::ops(),
            automation::ops(),
            chatwoot::ops(),
            people::ops(),
            calls::ops(),
            whatsapp::ops(),
        ]
        .into_iter()
        .flatten()
        .collect(),
    )
}

pub struct Registry {
    ops: Vec<Op>,
    names: HashMap<&'static str, usize>,
}

impl Registry {
    pub fn new(ops: Vec<Op>) -> Self {
        let mut names = HashMap::new();
        for (index, op) in ops.iter().enumerate() {
            assert!(names.insert(op.name, index).is_none(), "two operations are called {}", op.name);
        }
        Self { ops, names }
    }

    pub fn ops(&self) -> &[Op] {
        &self.ops
    }

    pub fn find(&self, name: &str) -> Option<&Op> {
        self.names.get(name).map(|index| &self.ops[*index])
    }

    /// The one door to every operation: permission, device, input, then the handler.
    pub async fn call(
        &self,
        op: &Op,
        core: Arc<Core>,
        caller: Caller,
        idempotency_key: Option<String>,
        mut input: Map<String, Value>,
    ) -> Result<Value, ApiError> {
        caller.may_run(op)?;
        let mut device = String::new();
        if op.takes_device() {
            let named = input.remove("device").and_then(|v| v.as_str().map(str::to_owned));
            device = core.pick_device(named.as_deref().filter(|d| !d.is_empty() && *d != "default"))?;
            caller.may_use(&device)?;
        }
        (op.run)(Context { core, caller, device, idempotency_key }, Value::Object(input)).await
    }
}
