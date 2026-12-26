//! An input that changes only the fields it names, checked against the full type.

use std::borrow::Cow;
use std::marker::PhantomData;

use schemars::generate::SchemaGenerator;
use schemars::{JsonSchema, Schema, json_schema};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::core::ApiError;
use crate::webhook::Wish;

/// The one field next to the fields of the type.
pub trait Beside {
    const NAME: &'static str;
    const NEEDED: bool;
    const ABOUT: &'static str;
}

pub struct Id;
impl Beside for Id {
    const NAME: &'static str = "id";
    const NEEDED: bool = true;
    const ABOUT: &'static str = "";
}

pub struct ForDevice;
impl Beside for ForDevice {
    const NAME: &'static str = "device";
    const NEEDED: bool = false;
    const ABOUT: &'static str = "The device to listen to. Every device when left out.";
}

/// Nothing next to the fields.
pub struct Alone;
impl Beside for Alone {
    const NAME: &'static str = "";
    const NEEDED: bool = false;
    const ABOUT: &'static str = "";
}

pub struct Patch<T, B = Id> {
    pub beside: Option<String>,
    fields: Map<String, Value>,
    /// A function of the types and not a value of them, so it can always go to another thread.
    kind: PhantomData<fn() -> (T, B)>,
}

impl<'de, T, B: Beside> Deserialize<'de> for Patch<T, B> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut fields = Map::deserialize(d)?;
        let beside = fields.remove(B::NAME).and_then(|v| v.as_str().map(str::to_owned));
        if B::NEEDED && beside.is_none() {
            return Err(serde::de::Error::missing_field(B::NAME));
        }
        Ok(Self { beside, fields, kind: PhantomData })
    }
}

impl<T: JsonSchema, B: Beside> JsonSchema for Patch<T, B> {
    fn schema_name() -> Cow<'static, str> {
        format!("Change{}", T::schema_name()).into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(g: &mut SchemaGenerator) -> Schema {
        let mut schema = T::json_schema(g);
        let about = json_schema!({ "type": "string", "description": B::ABOUT });
        if let Some(Value::Object(fields)) = schema.get_mut("properties") {
            if !B::NAME.is_empty() {
                fields.insert(B::NAME.into(), about.to_value());
            }
            for field in fields.values_mut().filter_map(Value::as_object_mut) {
                field.remove("default");
            }
        }
        schema.remove("required");
        if B::NEEDED {
            schema.insert("required".into(), serde_json::json!([B::NAME]));
        }
        schema
    }
}

impl<B> Patch<Wish, B> {
    /// A new address does not get the secret and headers meant for the old one, unless they are sent again.
    pub fn webhook(self, known: &Wish) -> Result<Wish, ApiError> {
        let (secret, headers) = (self.fields.contains_key("secret"), self.fields.contains_key("headers"));
        let mut wish = self.apply(known)?;
        if wish.url.trim() != known.url.trim() {
            wish.secret = wish.secret.filter(|_| secret);
            if !headers {
                wish.headers.clear();
            }
        }
        Ok(wish)
    }
}

impl<B> Patch<crate::chatwoot::Wish, B> {
    /// Another server does not get the token of the old one, unless it is sent again.
    pub fn chatwoot(self, known: &crate::chatwoot::Wish) -> Result<crate::chatwoot::Wish, ApiError> {
        let (token, secret) = (self.fields.contains_key("token"), self.fields.contains_key("secret"));
        let mut wish = self.apply(known)?;
        if wish.url.trim().trim_end_matches('/') != known.url {
            wish.token = wish.token.filter(|_| token);
            wish.secret = wish.secret.filter(|_| secret);
        }
        Ok(wish)
    }
}

impl<T: Serialize + DeserializeOwned, B> Patch<T, B> {
    pub fn apply(self, to: &T) -> Result<T, ApiError> {
        let mut all = serde_json::to_value(to).map_err(anyhow::Error::from)?;
        if let Value::Object(all) = &mut all {
            all.extend(self.fields);
        }
        super::parse(all)
    }
}
