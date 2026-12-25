//! The keys of a conversation as whatsmeow keeps them. It writes JSON, everybody else the protobuf of Signal.
//!
//! Only the form changes here. No key is made or derived.

use anyhow::{Context, Result};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Deserializer, de};

/// Bytes the way Go writes them: base64, or `null` for none.
#[derive(Default)]
struct Bytes(Option<Vec<u8>>);

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let text = Option::<String>::deserialize(from)?.filter(|t| !t.is_empty());
        text.map(|t| STANDARD.decode(t)).transpose().map(Self).map_err(|_| de::Error::custom("a key is not base64"))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Session {
    session_state: Option<State>,
    previous_states: Option<Vec<State>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct State {
    local_identity_public: Bytes,
    #[serde(rename = "LocalRegistrationID")]
    local_registration_id: u32,
    #[serde(default)]
    needs_refresh: bool,
    pending_pre_key: Option<Pending>,
    previous_counter: u32,
    receiver_chains: Option<Vec<Chain>>,
    remote_identity_public: Bytes,
    #[serde(rename = "RemoteRegistrationID")]
    remote_registration_id: u32,
    root_key: Bytes,
    sender_base_key: Bytes,
    sender_chain: Option<Chain>,
    session_version: u32,
}

#[derive(Deserialize)]
struct Pending {
    #[serde(rename = "PreKeyID")]
    pre_key: Option<Maybe>,
    #[serde(rename = "SignedPreKeyID")]
    signed_pre_key: u32,
    #[serde(rename = "BaseKey")]
    base_key: Bytes,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Maybe {
    value: u32,
    is_empty: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Chain {
    sender_ratchet_key_public: Bytes,
    sender_ratchet_key_private: Bytes,
    chain_key: Option<ChainKey>,
    message_keys: Option<Vec<MessageKey>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ChainKey {
    key: Bytes,
    index: u32,
}

#[derive(Deserialize)]
struct MessageKey {
    #[serde(rename = "CipherKey")]
    cipher: Bytes,
    #[serde(rename = "MacKey")]
    mac: Bytes,
    #[serde(rename = "IV")]
    iv: Bytes,
    #[serde(rename = "Index")]
    index: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Group {
    sender_key_states: Option<Vec<GroupState>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct GroupState {
    keys: Option<Vec<GroupKey>>,
    #[serde(rename = "KeyID")]
    key_id: u32,
    sender_chain_key: GroupChain,
    signing_key_private: Bytes,
    signing_key_public: Bytes,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct GroupKey {
    iteration: u32,
    seed: Bytes,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct GroupChain {
    iteration: u32,
    chain_key: Bytes,
}

/// A protobuf message in the making.
#[derive(Default)]
struct Message(Vec<u8>);

impl Message {
    fn varint(&mut self, mut n: u64) {
        while n > 127 {
            self.0.push(n as u8 | 128);
            n >>= 7;
        }
        self.0.push(n as u8);
    }

    fn number(mut self, field: u32, n: u32) -> Self {
        self.varint(u64::from(field << 3));
        self.varint(n.into());
        self
    }

    fn bytes(mut self, field: u32, bytes: &[u8]) -> Self {
        self.varint(u64::from(field << 3 | 2));
        self.varint(bytes.len() as u64);
        self.0.extend_from_slice(bytes);
        self
    }

    fn key(self, field: u32, key: &Bytes) -> Self {
        match &key.0 {
            Some(bytes) => self.bytes(field, bytes),
            None => self,
        }
    }

    fn all<T>(self, field: u32, parts: &[T], write: impl Fn(&T) -> Self) -> Self {
        parts.iter().fold(self, |to, part| to.bytes(field, &write(part).0))
    }
}

fn chain(from: &Chain) -> Message {
    let to = Message::default().key(1, &from.sender_ratchet_key_public).key(2, &from.sender_ratchet_key_private);
    let to = to.all(3, from.chain_key.as_slice(), |k| Message::default().number(1, k.index).key(2, &k.key));
    to.all(4, from.message_keys.as_deref().unwrap_or_default(), |k| {
        Message::default().number(1, k.index).key(2, &k.cipher).key(3, &k.mac).key(4, &k.iv)
    })
}

fn state(from: &State) -> Message {
    Message::default()
        .number(1, from.session_version)
        .key(2, &from.local_identity_public)
        .key(3, &from.remote_identity_public)
        .key(4, &from.root_key)
        .number(5, from.previous_counter)
        .all(6, from.sender_chain.as_slice(), chain)
        .all(7, from.receiver_chains.as_deref().unwrap_or_default(), chain)
        .all(9, from.pending_pre_key.as_slice(), |p| {
            let to = Message::default();
            let to = match p.pre_key.as_ref().filter(|k| !k.is_empty) {
                Some(key) => to.number(1, key.value),
                None => to,
            };
            to.key(2, &p.base_key).number(3, p.signed_pre_key)
        })
        .number(10, from.remote_registration_id)
        .number(11, from.local_registration_id)
        .number(12, from.needs_refresh.into())
        .key(13, &from.sender_base_key)
}

/// The keys of one conversation. A record that is no JSON is in the common form already.
pub(super) fn session(record: &[u8]) -> Result<Vec<u8>> {
    if record.first() != Some(&b'{') {
        return Ok(record.to_vec());
    }
    let from: Session = serde_json::from_slice(record).context("read the keys of a conversation")?;
    let to = Message::default().all(1, from.session_state.as_slice(), state);
    Ok(to.all(2, from.previous_states.as_deref().unwrap_or_default(), state).0)
}

/// The keys of one writer in one group.
pub(super) fn group(record: &[u8]) -> Result<Vec<u8>> {
    if record.first() != Some(&b'{') {
        return Ok(record.to_vec());
    }
    let from: Group = serde_json::from_slice(record).context("read the keys of a group")?;
    let to = Message::default().all(1, from.sender_key_states.as_deref().unwrap_or_default(), |s| {
        let chain = Message::default().number(1, s.sender_chain_key.iteration).key(2, &s.sender_chain_key.chain_key);
        let signing = Message::default().key(1, &s.signing_key_public).key(2, &s.signing_key_private);
        let to = Message::default().number(1, s.key_id).bytes(2, &chain.0).bytes(3, &signing.0);
        to.all(4, s.keys.as_deref().unwrap_or_default(), |k| Message::default().number(1, k.iteration).key(2, &k.seed))
    });
    Ok(to.0)
}
