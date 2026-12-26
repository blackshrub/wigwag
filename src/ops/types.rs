//! Words shared by the operations: addresses, media, groups, contacts and channels.

use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// A phone number with country code, or a WhatsApp address such as `120363025@g.us`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct Address(pub String);

impl<'de> Deserialize<'de> for Address {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        crate::core::address(&text).map(Self).map_err(|e| serde::de::Error::custom(e.message))
    }
}

/// Who gets a message: a phone number with country code, a username such as `@demo`, or the address of a group or channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct Destination(pub String);

impl<'de> Deserialize<'de> for Destination {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        crate::core::recipient(&text).map(Self).map_err(|e| serde::de::Error::custom(e.message))
    }
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A file: give `url`, `base64`, or the `id` of an earlier upload. In a multipart request, send the file itself.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Media {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The file name people see.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Found from the file itself when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    /// What the gateway found out about the file. Anything given here is ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub facts: Option<Facts>,
    /// Where the bytes are, filled in before the engine sees it.
    #[serde(skip)]
    pub file: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Facts {
    pub size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub animated: bool,
    /// SHA-256 of a received file, in base64.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// A small JPEG in base64.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
    /// 64 steps of loudness in base64.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waveform: Option<String>,
}

/// Where a received message came from and what it belongs to. The names are those of GOWA's webhooks.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct Origin {
    /// The Meta ad that started the chat: `ctwa_clid`, `source_id`, `source_url`, `source_app`, `ad_title`, `ad_body` and more.
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub referral: Map<String, Value>,
    /// The way into the chat, such as `entry_point_conversion_source` and `entry_point_conversion_app`.
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub conversion: Map<String, Value>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub forwarded: bool,
    /// How many times it was forwarded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forwarding_score: Option<u32>,
    /// Seconds until it disappears.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expiration: Option<u32>,
    /// The message that opened the album this picture is in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_id: Option<String>,
    /// How many pictures and videos follow, on the message that opens an album.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<AlbumSize>,
    /// The text it answers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quoted_body: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replied_to_sender: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AlbumSize {
    pub expected_image_count: u32,
    pub expected_video_count: u32,
}

/// The message an action is about.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Key {
    pub chat: String,
    pub id: String,
    pub sender: Option<String>,
    pub from_me: bool,
}

/// A poll or an event, with the secret that its answers are encrypted with.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Question {
    pub key: Key,
    pub secret: Option<String>,
    /// The message as WhatsApp sent it, which holds the secret when it came from someone else.
    pub raw: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Going {
    Going,
    NotGoing,
    Maybe,
}

/// The message that WhatsApp accepted.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Sent {
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Picture {
    /// Nothing when there is no picture, or when privacy settings hide it.
    pub url: Option<String>,
    pub id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Participant {
    pub id: String,
    pub phone: Option<String>,
    pub lid: Option<String>,
    pub username: Option<String>,
    /// `member`, `admin` or `owner`.
    pub role: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct Group {
    pub id: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub owner: Option<String>,
    pub created_at: Option<u64>,
    pub participant_count: Option<u32>,
    /// Left out in lists, unless you ask for the details.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub participants: Vec<Participant>,
    pub settings: Option<GroupState>,
    /// The community this group belongs to.
    pub community: Option<String>,
    pub is_community: bool,
    /// The rest is known only when you ask for one group, or for the details of all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub named_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub described_at: Option<u64>,
    /// The country of the phone number that made the group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator_country: Option<String>,
    /// People are named by WhatsApp's hidden ids instead of phone numbers.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hides_numbers: bool,
    /// The announcement group of its community.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_announcement_group: bool,
    /// WhatsApp closed this group.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub suspended: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct GroupState {
    pub only_admins_send: bool,
    pub only_admins_edit: bool,
    pub approve_members: bool,
    pub members_can_add: Option<bool>,
    pub disappearing_seconds: Option<u32>,
}

/// What happened to one person in a request about several.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Change {
    pub id: String,
    pub ok: bool,
    /// WhatsApp's code when it refused: 403 privacy, 408 left recently, 409 already there, 419 group full.
    pub error: Option<String>,
    /// Send this code in a private invitation when the person cannot be added directly.
    pub invite_code: Option<String>,
    pub invite_expires_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Joined {
    pub group: String,
    /// True when an admin has to approve first.
    pub waiting: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct JoinRequest {
    pub id: String,
    pub requested_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Report {
    pub message_id: String,
    pub reporters: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Invite {
    pub link: String,
}

/// Which groups were linked or unlinked.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Linked {
    pub groups: Vec<String>,
    pub failed: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Checked {
    pub id: String,
    pub on_whatsapp: bool,
    pub lid: Option<String>,
    pub phone: Option<String>,
    pub is_business: bool,
    pub business_name: Option<String>,
    /// How far WhatsApp vouches for the name of a business: `high` or `low`. Nothing when it does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_level: Option<String>,
    pub username: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Person {
    pub id: String,
    pub phone: Option<String>,
    pub lid: Option<String>,
    pub username: Option<String>,
    pub about: Option<String>,
    pub picture_id: Option<String>,
    pub is_business: bool,
    pub business_name: Option<String>,
    /// How far WhatsApp vouches for the name of a business: `high` or `low`. Nothing when it does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_level: Option<String>,
    /// How many devices this account uses.
    pub devices: u32,
    /// The numbers of the linked devices. 0 is the phone.
    pub device_numbers: Vec<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Blocked {
    pub id: String,
    pub blocked_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Found {
    pub found: bool,
    /// This username is protected: ask its owner for the key and send it as `key`.
    pub needs_key: bool,
    pub id: Option<String>,
    pub phone: Option<String>,
    pub is_business: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub followers: u64,
    pub verified: bool,
    /// `active`, `suspended` or `geosuspended`.
    pub state: String,
    pub picture_url: Option<String>,
    pub link: Option<String>,
    /// `owner`, `admin`, `subscriber` or `guest`.
    pub role: Option<String>,
    pub created_at: Option<u64>,
    pub muted: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ChannelMessage {
    pub id: Option<String>,
    /// The number other channel operations use to name this message.
    pub server_id: u64,
    pub timestamp: u64,
    pub kind: String,
    pub text: Option<String>,
    pub views: Option<u64>,
    pub forwards: Option<u64>,
    pub reactions: Vec<Count>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Count {
    pub name: String,
    pub count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Follower {
    pub id: String,
    pub name: Option<String>,
    pub role: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Label {
    pub id: String,
    pub name: String,
    pub color: Option<i32>,
    #[serde(default)]
    pub chats: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Typing {
    Typing,
    Recording,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Presence {
    Online,
    Offline,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Link {
    pub link: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PrivacySetting {
    LastSeen,
    Online,
    Picture,
    About,
    GroupAdd,
    ReadReceipts,
    Calls,
    Messages,
    /// Extra protection against unknown people.
    Defense,
    Stickers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyValue {
    Everyone,
    Contacts,
    /// Contacts apart from those left out on the phone.
    ContactsExcept,
    /// Only for `stickers`: the contacts chosen on the phone.
    ChosenContacts,
    Nobody,
    /// Only for `online`.
    SameAsLastSeen,
    /// Only for `calls`.
    Known,
    /// Only for `defense`.
    Off,
    /// Only for `defense`.
    On,
}

/// How WhatsApp itself limits the new chats of a number. Chats that exist are never part of it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct NewChatLimit {
    /// WhatsApp counts the new chats of this number. Many numbers have no such limit.
    pub counted: bool,
    /// New chats allowed until `renews_at`.
    pub allowed: Option<u64>,
    pub used: Option<u64>,
    pub left: Option<u64>,
    pub renews_at: Option<i64>,
    /// How far WhatsApp went with its warnings.
    pub warning: Option<NewChatWarning>,
    /// WhatsApp refuses new chats of this number right now.
    pub held_back: bool,
    pub held_back_until: Option<i64>,
    /// The word WhatsApp uses for the reason.
    pub held_back_reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NewChatWarning {
    First,
    Second,
    UsedUp,
}

/// Nothing where WhatsApp did not name the setting.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct Privacy {
    pub last_seen: Option<PrivacyValue>,
    pub online: Option<PrivacyValue>,
    pub picture: Option<PrivacyValue>,
    pub about: Option<PrivacyValue>,
    pub group_add: Option<PrivacyValue>,
    pub read_receipts: Option<PrivacyValue>,
    pub calls: Option<PrivacyValue>,
    pub messages: Option<PrivacyValue>,
    pub defense: Option<PrivacyValue>,
    pub stickers: Option<PrivacyValue>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct Business {
    pub id: String,
    pub description: Option<String>,
    pub email: Option<String>,
    pub address: Option<String>,
    pub websites: Vec<String>,
    pub categories: Vec<Category>,
    pub timezone: Option<String>,
    pub hours: Vec<Opening>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Category {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Opening {
    /// `mon` to `sun`.
    pub day: String,
    /// `specific_hours`, `open_24h` or `appointment_only`.
    pub mode: String,
    /// Minutes after midnight.
    pub opens: Option<u32>,
    pub closes: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Price {
    /// In thousandths: 12500 is 12.5.
    pub amount_1000: i64,
    pub currency: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct Product {
    pub id: String,
    /// The number the business itself uses.
    pub code: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub url: Option<String>,
    pub price: Option<Price>,
    pub sale_price: Option<Price>,
    pub in_stock: Option<bool>,
    pub hidden: bool,
    pub pictures: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Products {
    pub products: Vec<Product>,
    pub next: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Collection {
    pub id: Option<String>,
    pub name: Option<String>,
    pub products: Vec<Product>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Collections {
    pub collections: Vec<Collection>,
    pub next: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct OrderLine {
    pub id: Option<String>,
    pub name: Option<String>,
    pub price: Option<Price>,
    pub quantity: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Order {
    pub lines: Vec<OrderLine>,
    pub subtotal: Option<Price>,
    pub total: Option<Price>,
    pub created_at: Option<i64>,
}

/// Which public channels to show.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DirectoryView {
    #[default]
    Recommended,
    Trending,
    Popular,
    New,
    Featured,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ChannelCategory {
    Business,
    Entertainment,
    Lifestyle,
    News,
    Organizations,
    People,
    Sports,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Directory {
    pub channels: Vec<Channel>,
    /// Pass it as `after` to read on. Nothing on the last page.
    pub next: Option<String>,
}
