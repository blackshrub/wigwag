//! Puts the session of another gateway into our own store, so a number keeps its link when it moves here. It reads and
//! writes records and makes no keys of its own.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use whatsapp_rust::Jid;
use whatsapp_rust::bytes::Bytes;
use whatsapp_rust::store::traits::{AppStateSyncKey, Backend, LidPnMappingEntry, MsgSecretEntry, TcTokenEntry};
use whatsapp_rust::wacore::appstate::hash::HashState;
use whatsapp_rust::wacore::appstate::processor::AppStateMutationMAC;
use whatsapp_rust::wacore::libsignal::protocol::{KeyPair, PrivateKey, SenderKeyRecord, SessionRecord};
use whatsapp_rust::wacore::libsignal::store::record_helpers::encode_pre_key_record_to;
use whatsapp_rust::wacore::store::Device;
use whatsapp_rust::wacore::types::jid::{JidExt, make_sender_key_name_for_jid};
use whatsapp_rust::waproto::protobuf::MessageField;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::waproto::whatsapp::message as part;

use super::Inbound;
use crate::core::now;

/// Everything another gateway knows about one linked number, free of the way it kept it.
#[derive(Default)]
pub struct Keys {
    /// The full address of the linked device, such as `6281100001001:7@s.whatsapp.net`.
    pub jid: String,
    pub lid: Option<String>,
    pub name: String,
    pub registration_id: u32,
    pub noise: [u8; 32],
    pub identity: [u8; 32],
    pub signed_pre_key: [u8; 32],
    pub signed_pre_key_id: u32,
    pub signed_pre_key_signature: Vec<u8>,
    pub adv_secret: Vec<u8>,
    /// What the phone signed when it linked this device.
    pub account: Signed,
    /// WhatsApp uses hidden ids for the private chats of this number.
    pub hidden_ids: bool,
    pub nct_salt: Option<Vec<u8>>,
    pub identities: Vec<(Peer, Vec<u8>)>,
    pub sessions: Vec<(Peer, Vec<u8>)>,
    /// Conversations left out because their address has a form we do not know.
    pub strangers: usize,
    /// The group, the writer and the record.
    pub sender_keys: Vec<(String, Peer, Vec<u8>)>,
    /// The number of the key, its private half, and whether WhatsApp has it.
    pub pre_keys: Vec<(u32, Vec<u8>, bool)>,
    pub sync_keys: Vec<SyncKey>,
    /// The name of a collection, its version and its hash.
    pub collections: Vec<(String, u64, Vec<u8>)>,
    /// The name of a collection, the version, the index and the value.
    pub macs: Vec<(String, u64, Vec<u8>, Vec<u8>)>,
    /// Hidden ids and the phone numbers behind them, without the server.
    pub hidden: Vec<(String, String)>,
    /// Chat, writer, message and the secret that opens its votes and edits.
    pub secrets: Vec<(String, String, String, Vec<u8>)>,
    /// The person, the token and since when.
    pub tokens: Vec<(String, Vec<u8>, i64)>,
}

#[derive(Default)]
pub struct Signed {
    pub details: Vec<u8>,
    pub account_signature: Vec<u8>,
    pub account_key: Vec<u8>,
    pub device_signature: Vec<u8>,
}

pub struct SyncKey {
    pub id: Vec<u8>,
    pub data: Vec<u8>,
    pub fingerprint: Vec<u8>,
    pub at: i64,
}

/// A message from the history of another gateway, with what it takes to fetch its file.
#[derive(Default)]
pub struct Earlier {
    pub id: String,
    pub chat: String,
    pub sender: String,
    pub from_me: bool,
    pub at: i64,
    pub text: Option<String>,
    /// `image`, `video`, `video_note`, `audio`, `ptt`, `document` or `sticker`.
    pub kind: Option<String>,
    pub file_name: Option<String>,
    pub url: Option<String>,
    pub path: Option<String>,
    pub key: Option<Vec<u8>>,
    pub sha256: Option<Vec<u8>>,
    pub sealed_sha256: Option<Vec<u8>>,
    pub size: u64,
}

/// The message in WhatsApp's own form, so its file can still be fetched here. Nothing for a message without content.
pub fn earlier(old: Earlier) -> Option<Inbound> {
    let mut body = wa::Message::default();
    let caption = old.text.clone();
    macro_rules! file {
        ($part:ident, $shape:ident, $mime:expr $(, $field:ident: $value:expr)*) => {{
            let mut file = part::$shape::default();
            (file.url, file.direct_path, file.media_key) = (old.url, old.path, old.key);
            (file.file_sha256, file.file_enc_sha256) = (old.sha256, old.sealed_sha256);
            (file.file_length, file.mimetype) = (Some(old.size), Some($mime.into()));
            $(file.$field = $value;)*
            body.$part = MessageField::some(file);
        }};
    }
    match old.kind.as_deref() {
        Some("image") => file!(image_message, ImageMessage, "image/jpeg", caption: caption),
        Some("video") => file!(video_message, VideoMessage, "video/mp4", caption: caption),
        Some("video_note") => file!(ptv_message, VideoMessage, "video/mp4"),
        Some("audio") => file!(audio_message, AudioMessage, "audio/mpeg"),
        Some("ptt") => file!(audio_message, AudioMessage, "audio/ogg; codecs=opus", ptt: Some(true)),
        Some("document") => {
            file!(document_message, DocumentMessage, "application/octet-stream", caption: caption, file_name: old.file_name)
        }
        Some("sticker") => file!(sticker_message, StickerMessage, "image/webp"),
        _ => body.conversation = Some(old.text?),
    }
    super::linked::read(super::linked::Raw {
        id: old.id,
        chat: old.chat,
        sender: old.sender,
        from_me: old.from_me,
        name: String::new(),
        at: old.at,
        body: &body,
    })
}

/// A session made from the keys of another gateway.
pub struct Adopted {
    pub session: i32,
    pub conversations: usize,
    /// Records that could not be read. WhatsApp sets up new keys with the next message.
    pub unreadable: usize,
}

/// One device of one person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub user: String,
    pub server: &'static str,
    pub device: u16,
}

impl Peer {
    /// Reads the address that Signal programs write as `user:device`, or `user_1:device` for a hidden id.
    pub fn from_signal(address: &str) -> Option<Self> {
        let (user, device) = address.rsplit_once(':')?;
        let (user, server) = match user.split_once('_') {
            None => (user, "s.whatsapp.net"),
            Some((user, "1")) => (user, "lid"),
            Some((user, "128")) => (user, "hosted"),
            Some((user, "129")) => (user, "hosted.lid"),
            Some(_) => return None,
        };
        Some(Self { user: user.into(), server, device: device.parse().ok()? })
    }

    fn jid(&self) -> Result<Jid> {
        let device = if self.device == 0 { String::new() } else { format!(":{}", self.device) };
        let text = format!("{}{device}@{}", self.user, self.server);
        text.parse().map_err(|_| anyhow::anyhow!("{text} is no address"))
    }
}

fn pair(private: &[u8]) -> Result<KeyPair> {
    let private = PrivateKey::deserialize(private)?;
    Ok(KeyPair::new(private.public_key()?, private))
}

fn sized<const N: usize>(bytes: &[u8], what: &str) -> Result<[u8; N]> {
    bytes.try_into().ok().with_context(|| format!("the {what} has {} bytes instead of {N}", bytes.len()))
}

fn device(keys: &Keys) -> Result<Device> {
    let mut device = Device::new();
    let number = |jid: &str| jid.parse::<Jid>().map_err(|_| anyhow::anyhow!("{jid} is no address"));
    device.pn = Some(number(&keys.jid)?);
    device.lid = keys.lid.as_deref().filter(|l| !l.is_empty()).map(number).transpose()?;
    device.registration_id = keys.registration_id;
    device.noise_key = pair(&keys.noise)?;
    device.identity_key = pair(&keys.identity)?;
    device.signed_pre_key = pair(&keys.signed_pre_key)?;
    device.signed_pre_key_id = keys.signed_pre_key_id;
    device.signed_pre_key_signature = sized(&keys.signed_pre_key_signature, "signature of the signed key")?;
    device.adv_secret_key = sized(&keys.adv_secret, "linking secret")?;
    let mut account = wa::ADVSignedDeviceIdentity::default();
    account.details = Some(keys.account.details.clone());
    account.account_signature = Some(keys.account.account_signature.clone());
    account.account_signature_key = Some(keys.account.account_key.clone());
    account.device_signature = Some(keys.account.device_signature.clone());
    device.account = Some(Arc::new(account));
    device.push_name.clone_from(&keys.name);
    device.lid_migrated = keys.hidden_ids;
    device.nct_salt.clone_from(&keys.nct_salt);
    device.server_has_prekeys = keys.pre_keys.iter().any(|(_, _, uploaded)| *uploaded);
    let next = keys.pre_keys.iter().map(|(id, ..)| id + 1).max().unwrap_or(1);
    device.next_pre_key_id = next;
    device.first_unupload_pre_key_id =
        keys.pre_keys.iter().filter(|(_, _, uploaded)| !uploaded).map(|(id, ..)| *id).min().unwrap_or(next);
    Ok(device)
}

/// Fails also for a record without any keys, because a form we do not know may read as nothing.
fn check_session(record: &[u8]) -> Result<()> {
    let record = SessionRecord::deserialize(record)?;
    ensure!(record.session_state().is_some() || record.previous_session_count() > 0, "there are no keys in it");
    Ok(())
}

fn check_writer(record: &[u8]) -> Result<()> {
    ensure!(!SenderKeyRecord::deserialize(record)?.is_empty(), "there are no keys in it");
    Ok(())
}

/// How many conversations and how many group writers have keys that cannot be read. Known before anything moves.
pub fn unreadable(keys: &Keys) -> (usize, usize) {
    let sessions = keys.sessions.iter().filter(|(_, record)| check_session(record).is_err()).count();
    let writers = keys.sender_keys.iter().filter(|(_, _, record)| check_writer(record).is_err()).count();
    (sessions + keys.strangers, writers)
}

/// Fills an empty session with the keys of another gateway. Returns how many conversations came along.
pub(super) async fn store(keys: &Keys, to: &dyn Backend) -> Result<(usize, usize)> {
    // The device comes last: until it is there, the session counts as empty and the move can start again.
    let ready = device(keys)?;
    let mut unreadable = keys.strangers;
    let mut sessions = Vec::with_capacity(keys.sessions.len());
    for (peer, record) in &keys.sessions {
        // A broken record would stop every message of that person. Without one, WhatsApp makes a new session by itself.
        match check_session(record) {
            Ok(()) => sessions.push((peer.jid()?.to_protocol_address_string().into(), Bytes::from(record.clone()))),
            Err(e) => {
                unreadable += 1;
                tracing::warn!(error = %e, "left out a conversation whose keys cannot be read");
            }
        }
    }
    to.put_sessions_batch(&sessions).await?;
    let mut identities = Vec::with_capacity(keys.identities.len());
    for (peer, key) in &keys.identities {
        identities.push((peer.jid()?.to_protocol_address_string().into(), sized(key, "identity key")?));
    }
    to.put_identities_batch(&identities).await?;
    let mut groups = Vec::with_capacity(keys.sender_keys.len());
    for (group, writer, record) in &keys.sender_keys {
        let Ok(group) = group.parse::<Jid>() else { continue };
        if let Err(e) = check_writer(record) {
            unreadable += 1;
            tracing::warn!(error = %e, "left out a group writer whose keys cannot be read");
            continue;
        }
        let name = make_sender_key_name_for_jid(&group, &writer.jid()?);
        groups.push((name.cache_key().into(), Bytes::from(record.clone())));
    }
    to.put_sender_keys_batch(&groups).await?;
    for uploaded in [true, false] {
        let mut some = Vec::new();
        for (id, private, _) in keys.pre_keys.iter().filter(|k| k.2 == uploaded) {
            let mut record = Vec::new();
            encode_pre_key_record_to(*id, &pair(private)?, &mut record);
            some.push((*id, Bytes::from(record)));
        }
        to.store_prekeys_batch(&some, uploaded).await?;
    }
    for key in &keys.sync_keys {
        let value =
            AppStateSyncKey { key_data: key.data.clone(), fingerprint: key.fingerprint.clone(), timestamp: key.at };
        to.set_sync_key(&key.id, value).await?;
    }
    for (name, version, hash) in &keys.collections {
        let mut state = HashState::default();
        (state.version, state.hash) = (*version, sized(hash, "collection hash")?);
        to.set_version(name, state).await?;
        let macs: Vec<_> = keys.macs.iter().filter(|m| m.0 == *name).collect();
        for part in macs.chunk_by(|a, b| a.1 == b.1) {
            let values: Vec<_> =
                part.iter().map(|m| AppStateMutationMAC { index_mac: m.2.clone(), value_mac: m.3.clone() }).collect();
            to.put_mutation_macs(name, part[0].1, &values).await?;
        }
    }
    let at = now();
    let hidden: Vec<_> = keys
        .hidden
        .iter()
        .map(|(lid, number)| LidPnMappingEntry {
            lid: lid.clone(),
            phone_number: number.clone(),
            created_at: at,
            updated_at: at,
            learning_source: "usync".into(),
        })
        .collect();
    to.put_lid_mappings(&hidden).await?;
    let mut secrets = Vec::new();
    for (chat, writer, message, secret) in &keys.secrets {
        let (Ok(chat), Ok(writer), Ok(secret)) = (chat.parse::<Jid>(), writer.parse::<Jid>(), sized(secret, "secret"))
        else {
            continue;
        };
        secrets.push(MsgSecretEntry::new(&chat, &writer, message, secret, 0, 0));
    }
    to.put_msg_secrets(secrets).await?;
    for (person, token, at) in &keys.tokens {
        to.put_tc_token(person, &TcTokenEntry { token: token.clone(), token_timestamp: *at, sender_timestamp: None })
            .await?;
    }
    to.save(&ready).await?;
    Ok((sessions.len(), unreadable))
}

/// Prepares the sessions of a backup. The old server may have used its keys after the backup was made, and a message
/// under a key that was used before counts as a repeat: the phone drops it and nobody sees it. So every conversation
/// starts sending with new keys. What others sealed with the old ones still opens.
pub async fn renew(file: &Path) -> Result<()> {
    let engine = super::linked::Linked::open(file).await?;
    let mut c = rusqlite::Connection::open(file)?;
    c.busy_timeout(std::time::Duration::from_secs(10))?;
    let numbers: Vec<i32> =
        c.prepare("SELECT id FROM device")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    let mut own = Vec::new();
    for number in numbers {
        let store = engine.db.store(number);
        let store: &dyn Backend = &store;
        store.clear_all_sender_key_devices().await?;
        if let Some(device) = store.load().await? {
            let ids = [device.pn, device.lid];
            own.extend(ids.into_iter().flatten().map(|jid| (number, jid.to_protocol_address_string())));
        }
    }
    let all = c.transaction()?;
    let sessions: Vec<(String, i32, Vec<u8>)> = all
        .prepare("SELECT address, device_id, record FROM sessions")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (address, number, record) in sessions {
        let Ok(mut record) = SessionRecord::deserialize(&record) else { continue };
        record.archive_current_state()?;
        all.execute(
            "UPDATE sessions SET record = ?3 WHERE address = ?1 AND device_id = ?2",
            rusqlite::params![address, number, record.serialize()?],
        )?;
    }
    for (number, writer) in own {
        // The name of a group key is the group, a colon and the writer.
        let sql = "DELETE FROM sender_keys WHERE device_id = ?1 AND substr(address, -length(?2)) = ?2";
        all.execute(sql, rusqlite::params![number, format!(":{writer}")])?;
    }
    Ok(all.commit()?)
}

#[cfg(test)]
mod tests {

    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde_json::Value;
    use whatsapp_rust::store::SqliteStore;
    use whatsapp_rust::store::persistence_manager::PersistenceManager;
    use whatsapp_rust::store::signal_adapter::SignalProtocolStoreAdapter;
    use whatsapp_rust::store::signal_cache::SignalStoreCache;
    use whatsapp_rust::wacore::libsignal::protocol::{
        CiphertextMessage, PreKeySignalMessage, SignalMessage, UsePQRatchet, group_decrypt, message_decrypt,
        message_encrypt,
    };

    use super::*;
    use crate::engine::Engine as _;
    use crate::engine::linked::Linked;

    /// A folder of the other gateway, made from the text in tests/moves.
    fn folder(at: &Path) -> std::path::PathBuf {
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/moves/gowa/storages");
        for name in ["whatsapp", "chatstorage"] {
            let sql = std::fs::read_to_string(from.join(name).with_extension("sql")).unwrap();
            rusqlite::Connection::open(at.join(name).with_extension("db")).unwrap().execute_batch(&sql).unwrap();
        }
        at.into()
    }

    /// Reads and writes messages the way the library does for a connected device.
    async fn hands(store: SqliteStore) -> SignalProtocolStoreAdapter {
        let keeper = PersistenceManager::new(Arc::new(store)).await.unwrap();
        SignalProtocolStoreAdapter::new(Arc::new(keeper), Arc::new(SignalStoreCache::new()))
    }

    async fn open(hands: &mut SignalProtocolStoreAdapter, from: &Jid, kind: &str, sealed: &[u8]) -> Vec<u8> {
        let message = match kind {
            "pkmsg" => CiphertextMessage::PreKeySignalMessage(PreKeySignalMessage::try_from(sealed).unwrap()),
            _ => CiphertextMessage::SignalMessage(SignalMessage::try_from(sealed).unwrap()),
        };
        let (who, mut random) = (from.to_protocol_address(), rand::rng());
        let (sessions, people) = (&mut hands.session_store, &mut hands.identity_store);
        let (once, signed) = (&mut hands.pre_key_store, &hands.signed_pre_key_store);
        let opened =
            message_decrypt(&message, &who, sessions, people, once, signed, &mut random, UsePQRatchet::No).await;
        opened.unwrap_or_else(|e| panic!("{kind} from {who:?}: {e:?}")).plaintext.to_vec()
    }

    /// The messages that waited for the shop while its old gateway was off.
    async fn open_all(shop: &mut SignalProtocolStoreAdapter, address: impl Fn(&str) -> String) {
        let sealed = include_str!("../../tests/moves/gowa/sealed.json");
        let sealed: Vec<Value> = serde_json::from_str(sealed).unwrap();
        assert_eq!(sealed.len(), 5);
        for message in &sealed {
            let from: Jid = address(message["from"].as_str().unwrap()).parse().unwrap();
            let bytes = STANDARD.decode(message["sealed"].as_str().unwrap()).unwrap();
            let opened = match message["group"].as_str() {
                Some(group) => {
                    let name = make_sender_key_name_for_jid(&group.parse().unwrap(), &from);
                    group_decrypt(&bytes, &mut shop.sender_key_store, &name).await.unwrap().to_vec()
                }
                None => open(shop, &from, message["kind"].as_str().unwrap(), &bytes).await,
            };
            assert_eq!(String::from_utf8(opened).unwrap(), message["text"].as_str().unwrap());
        }
    }

    /// The proof behind "without a new QR code": messages that whatsmeow sealed for the old gateway open here.
    #[tokio::test]
    async fn keys_of_whatsmeow_open_and_seal_messages_here() {
        let dir = tempfile::tempdir().unwrap();
        let old = crate::moves::read(&*folder(dir.path()), dir.path()).unwrap();
        assert_eq!(old.numbers.len(), 3);
        let engine = Linked::open(&dir.path().join("sessions.db")).await.unwrap();
        let mut stores = Vec::new();
        for number in &old.numbers {
            let adopted = engine.adopt(&number.keys).await.unwrap();
            assert_eq!((adopted.conversations, adopted.unreadable), (1, 0));
            stores.push(engine.db.store(adopted.session));
        }
        let mut shop = hands(stores.remove(0)).await;
        let mut office = hands(stores.remove(0)).await;

        open_all(&mut shop, |hidden| hidden.into()).await;

        // And the other way: what this side seals, the other side opens, again and again.
        let ids = |n: usize| old.numbers[n].keys.lid.as_deref().unwrap().parse::<Jid>().unwrap();
        for text in ["from the new home", "and once more"] {
            let (sessions, people) = (&mut shop.session_store, &mut shop.identity_store);
            let out = message_encrypt(text.as_bytes(), &ids(1).to_protocol_address(), sessions, people).await.unwrap();
            assert_eq!(open(&mut office, &ids(0), "msg", out.serialize()).await, text.as_bytes());
            let (sessions, people) = (&mut office.session_store, &mut office.identity_store);
            let back = message_encrypt(b"got it", &ids(0).to_protocol_address(), sessions, people).await.unwrap();
            assert_eq!(open(&mut shop, &ids(1), "msg", back.serialize()).await, b"got it");
        }
    }

    /// The danger of a backup that is older than the last message, and what `renew` does about it.
    #[tokio::test]
    async fn a_restored_number_does_not_send_under_a_used_key() {
        let dir = tempfile::tempdir().unwrap();
        let old = crate::moves::read(&*folder(dir.path()), dir.path()).unwrap();
        let live = dir.path().join("sessions.db");
        let engine = Linked::open(&live).await.unwrap();
        let mut numbers = Vec::new();
        for number in &old.numbers[..2] {
            numbers.push(engine.adopt(&number.keys).await.unwrap().session);
        }
        let ids = |n: usize| old.numbers[n].keys.lid.as_deref().unwrap().parse::<Jid>().unwrap();
        let group: Jid = "120363000000000001@g.us".parse().unwrap();
        let writers = [ids(0), ids(1)].map(|id| make_sender_key_name_for_jid(&group, &id));
        let direct = rusqlite::Connection::open(&live).unwrap();
        for writer in &writers {
            let sql = "INSERT OR REPLACE INTO sender_keys (address, device_id, record) VALUES (?1, ?2, x'00')";
            direct.execute(sql, rusqlite::params![writer.cache_key(), numbers[0]]).unwrap();
        }
        let backups = ["as-it-was.db", "renewed.db"].map(|name| dir.path().join(name));
        for backup in &backups {
            direct.execute("VACUUM INTO ?1", [backup.to_str().unwrap()]).unwrap();
        }
        renew(&backups[1]).await.unwrap();

        async fn seal(from: &mut SignalProtocolStoreAdapter, to: &Jid, text: &[u8]) -> Option<Vec<u8>> {
            let (sessions, people) = (&mut from.session_store, &mut from.identity_store);
            let sealed = message_encrypt(text, &to.to_protocol_address(), sessions, people).await;
            sealed.ok().map(|m| m.serialize().to_vec())
        }
        let mut office = hands(engine.db.store(numbers[1])).await;
        let mut shop = hands(engine.db.store(numbers[0])).await;
        let last = seal(&mut shop, &ids(1), b"after the backup").await.unwrap();
        assert_eq!(open(&mut office, &ids(0), "msg", &last).await, b"after the backup");

        // The backup as it was seals its next message under the key of the last one, and the phone drops it.
        let stale = Linked::open(&backups[0]).await.unwrap();
        let lost = seal(&mut hands(stale.db.store(numbers[0])).await, &ids(1), b"lost").await.unwrap();
        let (who, mut random) = (ids(0).to_protocol_address(), rand::rng());
        let (sessions, people) = (&mut office.session_store, &mut office.identity_store);
        let (once, signed) = (&mut office.pre_key_store, &office.signed_pre_key_store);
        let message = CiphertextMessage::SignalMessage(SignalMessage::try_from(&*lost).unwrap());
        let opened =
            message_decrypt(&message, &who, sessions, people, once, signed, &mut random, UsePQRatchet::No).await;
        let refused = opened.err().map(|e| format!("{e:?}")).unwrap_or_default();
        assert!(refused.contains("duplicate"), "{refused}");

        // The renewed one has no key to send with, so the library asks WhatsApp for new ones. It still reads.
        let renewed = Linked::open(&backups[1]).await.unwrap();
        let mut shop = hands(renewed.db.store(numbers[0])).await;
        assert!(seal(&mut shop, &ids(1), b"needs new keys").await.is_none());
        open_all(&mut shop, |hidden| hidden.into()).await;
        let left = rusqlite::Connection::open(&backups[1]).unwrap();
        let mut left = left.prepare("SELECT address FROM sender_keys WHERE record = x'00'").unwrap();
        let left: Vec<String> = left.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
        assert_eq!(left, [writers[1].cache_key()], "only the own key of the group goes");
    }

    /// The folder of an old release: its own tables, with what they can hold of the made-up rows.
    fn old_folder(tables: &str, at: &Path) -> std::path::PathBuf {
        let (newest, old) = (at.join("newest"), at.join("old"));
        std::fs::create_dir_all(&newest).unwrap();
        std::fs::create_dir_all(&old).unwrap();
        folder(&newest);
        let (keys, history) = tables.split_once("-- chatstorage.db").map_or((tables, None), |(k, h)| (k, Some(h)));
        for (name, sql) in [("whatsapp.db", Some(keys)), ("chatstorage.db", history)] {
            let Some(sql) = sql else { continue };
            let db = rusqlite::Connection::open(old.join(name)).unwrap();
            db.execute_batch(&format!("PRAGMA foreign_keys = OFF; {sql}")).unwrap();
            db.execute("ATTACH ?1 AS newest", [newest.join(name).to_str().unwrap()]).unwrap();
            let names = |sql: &str, table: &str| -> Vec<String> {
                let mut query = db.prepare(sql).unwrap();
                query.query_map([table], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
            };
            let versions = "'whatsmeow_version', 'schema_info'";
            for table in names(
                &format!(
                    "SELECT name FROM main.sqlite_master WHERE type = 'table' AND ?1 = '' AND name NOT IN ({versions})"
                ),
                "",
            ) {
                let both = "SELECT name FROM pragma_table_info(?1, 'main')
                            WHERE name IN (SELECT name FROM pragma_table_info(?1, 'newest'))";
                let both = names(both, &table).join(", ");
                if !both.is_empty() {
                    let copy = format!("INSERT INTO main.{table} ({both}) SELECT {both} FROM newest.{table}");
                    db.execute_batch(&copy).unwrap_or_else(|e| panic!("{table}: {e}"));
                }
            }
            // Before there were hidden ids, every address was a phone number.
            if name == "whatsapp.db" && !tables.contains("whatsmeow_lid_map") {
                for (table, column) in
                    [("identity_keys", "their_id"), ("sessions", "their_id"), ("sender_keys", "sender_id")]
                {
                    let phone = format!("replace(replace({column}, '100000000001', '6281100001'), '_1:', ':')");
                    db.execute_batch(&format!("UPDATE whatsmeow_{table} SET {column} = {phone}")).unwrap();
                }
            }
        }
        old
    }

    #[tokio::test]
    async fn keys_of_wuzapi_open_messages_here() {
        for two_files in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let old = crate::moves::read(&*crate::moves::wuzapi_folder(dir.path(), two_files), dir.path()).unwrap();
            let engine = Linked::open(&dir.path().join("sessions.db")).await.unwrap();
            let adopted = engine.adopt(&old.numbers[0].keys).await.unwrap();
            assert_eq!((adopted.conversations, adopted.unreadable), (1, 0));
            open_all(&mut hands(engine.db.store(adopted.session)).await, str::to_owned).await;
        }
    }

    /// The tables that the three gateways made themselves, with the same made-up numbers in them.
    /// Runs with a server to fill: WIGWAG_TEST_POSTGRES=postgres://postgres:password@127.0.0.1:5432
    #[tokio::test]
    async fn keys_from_postgres_open_messages_here() {
        let Some(at) = crate::moves::on_a_server() else {
            println!("skipped: WIGWAG_TEST_POSTGRES names no server");
            return;
        };
        let (gowa, keys) = (at("gowa"), at("gowa-keys"));
        let (auth, users, wuzapi) = (at("evolution-auth"), at("evolution-users"), at("wuzapi"));
        let settings = format!("DB_URI={gowa}\nDB_KEYS_URI={keys}\n");
        let mut cases = vec![
            ("GOWA", vec![&*gowa, &*keys], 3, (2, 4)),
            ("GOWA", vec![&*keys, &*gowa], 3, (2, 4)),
            ("WuzAPI", vec![&*wuzapi], 2, (2, 4)),
            ("Evolution Go", vec![&*auth, &*users], 2, (1, 0)),
            ("Evolution Go", vec![&*users, &*auth], 2, (1, 0)),
        ];
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join(".env"), settings).unwrap();
        let only_settings = folder.path().to_str().unwrap();
        cases.push(("GOWA", vec![only_settings], 3, (2, 4)));
        for (name, named, numbers, past) in cases {
            let dir = tempfile::tempdir().unwrap();
            let old = crate::moves::read(crate::moves::Place::named(&named).unwrap(), dir.path()).unwrap();
            assert_eq!((old.name, old.numbers.len(), old.doubts()), (name, numbers, Vec::new()));
            assert!(old.busy.is_empty(), "{:?}", old.busy);
            let shop = &old.numbers[0];
            assert_eq!((shop.past.chats.len(), shop.past.messages.len()), past, "{name}");
            assert_eq!(shop.plans.len(), usize::from(name == "GOWA"), "{:?}", old.left);
            assert_eq!(shop.token.is_some(), name != "GOWA");
            assert!(shop.webhook.is_some(), "{name}");
            let engine = Linked::open(&dir.path().join("sessions.db")).await.unwrap();
            let adopted = engine.adopt(&shop.keys).await.unwrap();
            assert_eq!((adopted.conversations, adopted.unreadable), (1, 0));
            open_all(&mut hands(engine.db.store(adopted.session)).await, str::to_owned).await;
        }
    }

    #[tokio::test]
    async fn every_old_release_moves() {
        let kept = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/moves/gowa/tables");
        let mut kept: Vec<_> = std::fs::read_dir(kept).unwrap().map(|f| f.unwrap().path()).collect();
        kept.sort();
        assert!(!kept.is_empty());
        let mut failed = Vec::new();
        for file in kept {
            let release = file.file_stem().unwrap().to_string_lossy().into_owned();
            let tables = std::fs::read_to_string(&file).unwrap();
            // One release that fails must not hide the next.
            let one = async { tokio::task::spawn_local(async move { moves(&tables).await }).await };
            if let Err(e) = tokio::task::LocalSet::new().run_until(one).await {
                let said = e.into_panic();
                let plain = said.downcast_ref::<&str>().map(ToString::to_string);
                failed.push(format!(
                    "{release}: {}",
                    said.downcast_ref::<String>().cloned().or(plain).unwrap_or_default()
                ));
            }
        }
        assert!(failed.is_empty(), "{}", failed.join("\n"));
    }

    async fn moves(tables: &str) {
        let dir = tempfile::tempdir().unwrap();
        let old = crate::moves::read(&*old_folder(tables, dir.path()), dir.path());
        let old = old.unwrap_or_else(|e| panic!("{e:#}"));
        assert_eq!((old.numbers.len(), old.doubts()), (3, Vec::new()));
        let past = |n: usize| (old.numbers[n].past.chats.len(), old.numbers[n].past.messages.len());
        // Without a history of its own, whatsmeow still knows the pinned chat.
        let expected = if tables.contains("-- chatstorage.db") { (2, 4) } else { (1, 0) };
        assert_eq!((past(0), past(1), past(2)), (expected, (0, 0), (0, 0)));
        let engine = Linked::open(&dir.path().join("sessions.db")).await.unwrap();
        let mut stores = Vec::new();
        for number in &old.numbers {
            let adopted = engine.adopt(&number.keys).await.unwrap();
            assert_eq!((adopted.conversations, adopted.unreadable), (1, 0));
            stores.push(engine.db.store(adopted.session));
        }
        let phones = !tables.contains("whatsmeow_lid_map");
        let address = |hidden: &str| match phones {
            true => hidden.replace("100000000001", "6281100001").replace("@lid", "@s.whatsapp.net"),
            false => hidden.into(),
        };
        open_all(&mut hands(stores.remove(0)).await, address).await;
    }

    #[tokio::test]
    async fn the_device_keeps_everything_whatsapp_knows_it_by() {
        let dir = tempfile::tempdir().unwrap();
        let old = crate::moves::read(&*folder(dir.path()), dir.path()).unwrap();
        let engine = Linked::open(&dir.path().join("sessions.db")).await.unwrap();
        let keys = &old.numbers[0].keys;
        let store = engine.db.store(engine.adopt(keys).await.unwrap().session);
        let there: &dyn Backend = &store;
        let device = there.load().await.unwrap().unwrap();
        assert_eq!(device.pn.unwrap().to_string(), "6281100001001:7@s.whatsapp.net");
        assert_eq!(device.lid.unwrap().to_string(), "100000000001001:7@lid");
        assert_eq!((device.registration_id, device.push_name.as_str()), (keys.registration_id, "Kopi Senja"));
        assert_eq!(device.noise_key.private_key.serialize(), &keys.noise);
        assert_eq!(device.account.unwrap().details.as_deref(), Some(b"made up".as_slice()));
        assert!(device.next_pre_key_id > keys.pre_keys.iter().map(|k| k.0).max().unwrap());
        assert_eq!(there.get_version("regular").await.unwrap().unwrap().version, 41);
        let mac = &keys.macs[0];
        assert_eq!(there.get_mutation_mac("regular", &mac.2).await.unwrap().as_ref(), Some(&mac.3));
        assert_eq!(there.get_latest_sync_key_id().await.unwrap(), Some(keys.sync_keys[0].id.clone()));
        let hidden = there.get_lid_mapping("100000000001002").await.unwrap().unwrap();
        assert_eq!(hidden.phone_number, "6281100001002");
        assert!(there.get_tc_token("100000000001002@lid").await.unwrap().is_some());

        // A damaged key stops this number alone, and leaves no half session behind.
        let before = engine.db.list_devices().await.unwrap().len();
        let broken = Keys { signed_pre_key_signature: vec![1, 2], jid: keys.jid.clone(), ..Keys::default() };
        assert!(engine.adopt(&broken).await.is_err());
        assert_eq!(engine.db.list_devices().await.unwrap().len(), before);
    }

    #[test]
    fn addresses_of_signal_programs() {
        let peer = |user: &str, server, device| Some(Peer { user: user.into(), server, device });
        assert_eq!(Peer::from_signal("6281100001001:7"), peer("6281100001001", "s.whatsapp.net", 7));
        assert_eq!(Peer::from_signal("100000000001002_1:0"), peer("100000000001002", "lid", 0));
        assert_eq!(Peer::from_signal("6281100001001"), None);
    }
}
