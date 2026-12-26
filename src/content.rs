//! What a message holds: one shape for the API, the database and every engine, for sent and received messages alike.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::ApiError;
use crate::ops::types::{Address, Destination, Media, Origin};
use crate::outbox::NewMessage;

fn wrong(text: impl Into<String>) -> ApiError {
    ApiError::new(400, "VALIDATION_ERROR", text)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContactCard {
    pub name: String,
    /// Phone number with country code. The person can then be opened in WhatsApp with one tap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// A complete vCard. It replaces the other fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vcard: Option<String>,
}

impl ContactCard {
    pub fn vcard(&self) -> String {
        if let Some(own) = &self.vcard {
            return own.clone();
        }
        // A line break or a separator in a value would start a new vCard property.
        let clean =
            |text: &str| text.replace('\\', "\\\\").replace(['\r', '\n'], " ").replace(';', "\\;").replace(',', "\\,");
        let mut card = format!("BEGIN:VCARD\nVERSION:3.0\nN:;{0};;;\nFN:{0}\n", clean(&self.name));
        if let Some(organization) = &self.organization {
            card += &format!("ORG:{}\n", clean(organization));
        }
        if let Some(phone) = &self.phone {
            let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
            card += &format!("TEL;type=CELL;type=VOICE;waid={digits}:+{digits}\n");
        }
        if let Some(email) = &self.email {
            card += &format!("EMAIL:{}\n", clean(email));
        }
        if let Some(url) = &self.url {
            card += &format!("URL:{}\n", clean(url));
        }
        card + "END:VCARD"
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Place {
    pub latitude: f64,
    pub longitude: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListRow {
    /// Comes back in the webhook when someone picks this row.
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListSection {
    #[serde(default)]
    pub title: String,
    pub rows: Vec<ListRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Button {
    /// Answers with its text. `id` comes back in the webhook.
    Reply { id: String, text: String },
    /// Opens a web page.
    Url { text: String, url: String },
    /// Calls a phone number.
    Call { text: String, phone: String },
    /// Copies a code to the clipboard.
    Copy { text: String, code: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Card {
    /// An image or a video.
    pub file: Media,
    #[serde(default)]
    pub title: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footer: Option<String>,
    pub buttons: Vec<Button>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AlbumItem {
    /// An image or a video.
    pub file: Media,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
}

/// How the text of a status update looks. Colours are 0xAARRGGBB.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
pub struct Style {
    pub background: u32,
    pub color: u32,
    pub font: Font,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Font {
    #[default]
    System,
    Bold,
    Script,
    Handwritten,
    Serif,
    Heavy,
    Typewriter,
}

/// What every kind of message can carry besides its content.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct Extras {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<Address>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mention_all: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disappearing_seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub forwarded: bool,
    /// The album this picture belongs to, and its place in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<(String, u32)>,
    /// Who can see a status update.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audience: Vec<Address>,
    /// Let the people who see a status update share it further.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reshare: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<Style>,
    /// Where a received message came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
    /// Decrypts the votes of a poll and the answers to an event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
    /// It goes out at once, also outside the sending hours of the device.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub any_hour: bool,
    /// Show "typing" for this many seconds before it goes out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typing_seconds: Option<u32>,
}

macro_rules! kinds {
    ($( #[doc = $summary:literal] $kind:literal $op:literal $path:literal $Name:ident $Send:ident {
        $( $(#[$meta:meta])* $field:ident : $ty:ty ),* $(,)?
    } )*) => {
        #[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
        #[serde(tag = "type", rename_all = "snake_case")]
        pub enum Content {
            $( $Name { $( $(#[$meta])* $field: $ty ),* }, )*
            /// A message this version cannot describe. Its text, when it has one, is still there.
            Other { kind: String, text: Option<String> },
            /// A message that came without its words. `reason` is `waiting` when WhatsApp was asked to send it again,
            /// `view_once` when it can only be opened on the phone, `phone_only` for other messages that WhatsApp keeps
            /// to the phone, and `fault` when it broke Wigwag. When the words come later, they take this place.
            Unreadable { reason: String },
            /// Someone picked a button or a row of a list. `id` is the one you gave it.
            Choice {
                id: String,
                text: String,
                #[serde(default)]
                description: Option<String>,
                /// Where it was picked: `list`, `buttons`, `template` or `interactive`.
                #[serde(default)]
                from: String,
            },
            /// Someone ordered from the catalog. `business.order` reads the products with `order` and `token`.
            Order {
                order: String,
                token: String,
                title: Option<String>,
                text: Option<String>,
                items: Option<i32>,
                /// The total times 1000.
                total_1000: Option<i64>,
                currency: Option<String>,
                seller: Option<String>,
            },
        }

        /// Every kind of message that can arrive.
        pub const KINDS: &[&str] = &[ $( $kind, )* "choice", "order" ];

        impl Content {
            pub fn kind(&self) -> &str {
                match self { $( Self::$Name { .. } => $kind, )* Self::Other { kind, .. } => kind, Self::Unreadable { .. } => "unreadable", Self::Choice { .. } => "choice", Self::Order { .. } => "order" }
            }
        }

        $(
            #[doc = $summary]
            #[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
            #[serde(deny_unknown_fields)]
            pub struct $Send {
                /// Phone number with country code, a username such as `@demo`, or the address of a group or channel.
                pub to: Destination,
                $( $(#[$meta])* pub $field: $ty, )*
                /// The id of the message this one answers.
                #[serde(default)]
                pub reply_to: Option<String>,
                /// People to mention. Write `@` and their number in the text where the name should appear.
                #[serde(default)]
                pub mentions: Vec<Address>,
                /// Mention everyone in the group without listing them.
                #[serde(default)]
                pub mention_all: bool,
                /// The message disappears after this many seconds: 86400, 604800 or 7776000. Without this it follows the
                /// timer of the chat, and 0 lets it stay.
                #[serde(default)]
                pub disappearing_seconds: Option<u32>,
                /// Show the message as forwarded.
                #[serde(default)]
                pub forwarded: bool,
                /// Unix time in seconds to send the message at. It is sent at once when left out.
                #[serde(default)]
                pub send_at: Option<i64>,
                /// Send it at once, also outside the sending hours of this device. For a login code, for example.
                #[serde(default)]
                pub any_hour: bool,
                /// Show "typing" for this many seconds first, or "recording" before a voice note. At most 60.
                #[serde(default)]
                pub typing_seconds: Option<u32>,
                /// Your own data about this message. It comes back with the message and in its webhooks.
                #[serde(default)]
                pub metadata: Option<Value>,
                /// Wait up to this many seconds for WhatsApp's answer. Without it the reply comes as soon as the message
                /// is safe on disk.
                #[serde(default)]
                pub wait_seconds: u64,
            }

            impl $Send {
                pub fn split(self, device: String, idempotency_key: Option<String>) -> (NewMessage, u64) {
                    let extras = Extras {
                        mentions: self.mentions,
                        mention_all: self.mention_all,
                        disappearing_seconds: self.disappearing_seconds,
                        forwarded: self.forwarded,
                        any_hour: self.any_hour,
                        typing_seconds: self.typing_seconds.filter(|s| *s > 0),
                        ..Extras::default()
                    };
                    let content = Content::$Name { $( $field: self.$field ),* };
                    let new = NewMessage {
                        device, chat: self.to.0, content, extras, reply_to: self.reply_to, idempotency_key,
                        send_at: self.send_at, metadata: self.metadata,
                    };
                    (new, self.wait_seconds)
                }
            }
        )*

        /// A message of any kind. `type` says which one.
        #[derive(Debug, Clone, Deserialize, JsonSchema)]
        #[serde(tag = "type", rename_all = "snake_case")]
        pub enum SendAny { $( $Name($Send), )* }

        impl SendAny {
            pub fn split(self, device: String, idempotency_key: Option<String>) -> (NewMessage, u64) {
                match self { $( Self::$Name(one) => one.split(device, idempotency_key), )* }
            }
        }

        /// Calls `$each!(name, path, summary, input)` for every kind of message.
        macro_rules! each_kind {
            ($each:ident) => { vec![ $( $each!($op, $path, $summary, $Send) ),* ] };
        }
        pub(crate) use each_kind;
    };
}

kinds! {
    /// Send a text message to a person, group or channel.
    "text" "messages.send_text" "/devices/{device}/messages/text" Text SendText {
        text: String,
        /// Show a preview of the first link in the text.
        #[serde(default)]
        link_preview: bool,
    }
    /// Send a link with a preview. What you leave out is read from the page.
    "link" "messages.send_link" "/devices/{device}/messages/link" Link SendLink {
        url: String,
        /// Text above the link.
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        picture: Option<Media>,
    }
    /// Send an image.
    "image" "messages.send_image" "/devices/{device}/messages/image" Image SendImage {
        file: Media,
        #[serde(default)]
        caption: Option<String>,
        #[serde(default)]
        view_once: bool,
        /// Shrink it to 1600 pixels first, like the phone app does.
        #[serde(default)]
        compress: bool,
    }
    /// Send a video.
    "video" "messages.send_video" "/devices/{device}/messages/video" Video SendVideo {
        file: Media,
        #[serde(default)]
        caption: Option<String>,
        #[serde(default)]
        view_once: bool,
        /// Shrink it to 1280 pixels first, like the phone app does.
        #[serde(default)]
        compress: bool,
    }
    /// Send a short clip that plays in a loop without sound. GIF files are converted.
    "gif" "messages.send_gif" "/devices/{device}/messages/gif" Gif SendGif {
        file: Media,
        #[serde(default)]
        caption: Option<String>,
    }
    /// Send a round video note.
    "video_note" "messages.send_video_note" "/devices/{device}/messages/video-note" VideoNote SendVideoNote {
        file: Media,
    }
    /// Send a voice note. Any audio file is converted.
    "voice" "messages.send_voice" "/devices/{device}/messages/voice" Voice SendVoice {
        file: Media,
        #[serde(default)]
        view_once: bool,
    }
    /// Send an audio file.
    "audio" "messages.send_audio" "/devices/{device}/messages/audio" Audio SendAudio {
        file: Media,
    }
    /// Send any file as a document.
    "document" "messages.send_document" "/devices/{device}/messages/document" Document SendDocument {
        file: Media,
        #[serde(default)]
        caption: Option<String>,
    }
    /// Send a sticker. Images, GIFs and short videos are converted.
    "sticker" "messages.send_sticker" "/devices/{device}/messages/sticker" Sticker SendSticker {
        file: Media,
    }
    /// Send a place on the map.
    "location" "messages.send_location" "/devices/{device}/messages/location" Location SendLocation {
        latitude: f64,
        longitude: f64,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        address: Option<String>,
        #[serde(default)]
        url: Option<String>,
        /// Shown on the message in place of the map.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        picture: Option<Media>,
    }
    /// Send a live location.
    "live_location" "messages.send_live_location" "/devices/{device}/messages/live-location" LiveLocation SendLiveLocation {
        latitude: f64,
        longitude: f64,
        #[serde(default)]
        caption: Option<String>,
        #[serde(default)]
        accuracy_meters: Option<u32>,
        /// Meters per second.
        #[serde(default)]
        speed: Option<f32>,
        /// Direction in degrees from north.
        #[serde(default)]
        heading: Option<u32>,
        /// Counts up with every update of the same live location.
        #[serde(default)]
        sequence: i64,
        /// Shown on the message in place of the map.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        picture: Option<Media>,
    }
    /// Send one or more contacts.
    "contacts" "messages.send_contacts" "/devices/{device}/messages/contacts" Contacts SendContacts {
        contacts: Vec<ContactCard>,
    }
    /// Send a poll.
    "poll" "messages.send_poll" "/devices/{device}/messages/poll" Poll SendPoll {
        question: String,
        /// 2 to 12 answers.
        options: Vec<String>,
        /// How many answers one person may pick. One when left out.
        #[serde(default = "one")]
        choices: u32,
    }
    /// Send a quiz: a poll with one right answer.
    "quiz" "messages.send_quiz" "/devices/{device}/messages/quiz" Quiz SendQuiz {
        question: String,
        options: Vec<String>,
        /// The right answer, written exactly like in `options`.
        correct: String,
    }
    /// Send an event that people can answer.
    "event" "messages.send_event" "/devices/{device}/messages/event" Event SendEvent {
        name: String,
        /// Unix time in seconds.
        starts_at: i64,
        #[serde(default)]
        ends_at: Option<i64>,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        place: Option<Place>,
        #[serde(default)]
        join_link: Option<String>,
        /// Let people bring guests.
        #[serde(default)]
        extra_guests: bool,
    }
    /// Send a list that opens with a button.
    "list" "messages.send_list" "/devices/{device}/messages/list" List SendList {
        text: String,
        /// The text on the button that opens the list.
        button: String,
        sections: Vec<ListSection>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        footer: Option<String>,
    }
    /// Send a text with buttons, and an image or video above it if you like.
    "buttons" "messages.send_buttons" "/devices/{device}/messages/buttons" Buttons SendButtons {
        text: String,
        buttons: Vec<Button>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        footer: Option<String>,
        #[serde(default)]
        file: Option<Media>,
    }
    /// Send cards that people swipe through.
    "carousel" "messages.send_carousel" "/devices/{device}/messages/carousel" Carousel SendCarousel {
        text: String,
        /// 2 to 10 cards.
        cards: Vec<Card>,
        #[serde(default)]
        footer: Option<String>,
    }
    /// Send a product of a WhatsApp catalog.
    "product" "messages.send_product" "/devices/{device}/messages/product" Product SendProduct {
        /// The business that owns the catalog.
        owner: Address,
        product_id: String,
        title: String,
        #[serde(default)]
        description: Option<String>,
        /// Three letters, such as `IDR`.
        #[serde(default)]
        currency: Option<String>,
        #[serde(default)]
        price: Option<f64>,
        #[serde(default)]
        url: Option<String>,
        #[serde(default)]
        file: Option<Media>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        footer: Option<String>,
    }
    /// Send a private invitation to a group.
    "group_invite" "messages.send_group_invite" "/devices/{device}/messages/group-invite" GroupInvite SendGroupInvite {
        group: Address,
        /// The code at the end of the invite link, or the one a group operation returned for this person.
        code: String,
        name: String,
        #[serde(default)]
        expires_at: Option<i64>,
        #[serde(default)]
        caption: Option<String>,
    }
    /// Send several images and videos as one album.
    "album" "messages.send_album" "/devices/{device}/messages/album" Album SendAlbum {
        /// 2 to 30 images or videos.
        items: Vec<AlbumItem>,
    }
    /// Ask a person who hides their number to share it.
    "phone_request" "messages.request_phone" "/devices/{device}/messages/phone-request" PhoneRequest SendPhoneRequest {}
    /// Ask where somebody is, with a button that sends their location.
    "location_request" "messages.request_location" "/devices/{device}/messages/location-request" LocationRequest SendLocationRequest {
        text: String,
        #[serde(default)]
        footer: Option<String>,
    }
}

fn one() -> u32 {
    1
}

fn required(field: &str, text: &str, most: usize) -> Result<(), ApiError> {
    if text.trim().is_empty() {
        return Err(wrong(format!("{field}: cannot be blank.")));
    }
    if text.chars().count() > most {
        return Err(wrong(format!("{field}: WhatsApp allows at most {most} characters.")));
    }
    Ok(())
}

fn between(field: &str, count: usize, least: usize, most: usize) -> Result<(), ApiError> {
    if (least..=most).contains(&count) {
        return Ok(());
    }
    Err(wrong(format!("{field}: give {least} to {most}, not {count}.")))
}

fn on_the_map(latitude: f64, longitude: f64) -> Result<(), ApiError> {
    if latitude.abs() <= 90.0 && longitude.abs() <= 180.0 {
        return Ok(());
    }
    Err(wrong("latitude, longitude: this place is not on the map."))
}

fn check_buttons(buttons: &[Button]) -> Result<(), ApiError> {
    between("buttons", buttons.len(), 1, 10)?;
    for button in buttons {
        let (text, value) = match button {
            Button::Reply { id, text } => (text, id),
            Button::Url { text, url } => (text, url),
            Button::Call { text, phone } => (text, phone),
            Button::Copy { text, code } => (text, code),
        };
        required("buttons.text", text, 25)?;
        required("buttons", value, 2000)?;
    }
    Ok(())
}

impl Content {
    /// What people read in it: the text, the caption or the question.
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text { text, .. } | Self::List { text, .. } | Self::Buttons { text, .. } => Some(text),
            Self::Carousel { text, .. } | Self::LocationRequest { text, .. } => Some(text),
            Self::Link { text, url, .. } => Some(text.as_ref().unwrap_or(url)),
            Self::Image { caption, .. } | Self::Video { caption, .. } | Self::Gif { caption, .. } => caption.as_deref(),
            Self::Document { caption, .. } | Self::LiveLocation { caption, .. } => caption.as_deref(),
            Self::GroupInvite { caption, .. } => caption.as_deref(),
            Self::Location { name, address, .. } => name.as_deref().or(address.as_deref()),
            Self::Contacts { contacts } => contacts.first().map(|c| c.name.as_str()),
            Self::Poll { question, .. } | Self::Quiz { question, .. } => Some(question),
            Self::Event { name, .. } => Some(name),
            Self::Product { text, title, .. } => Some(text.as_ref().unwrap_or(title)),
            Self::Other { text, .. } => text.as_deref(),
            Self::Choice { text, .. } => Some(text),
            Self::Order { text, title, .. } => text.as_deref().or(title.as_deref()),
            Self::VideoNote { .. }
            | Self::Voice { .. }
            | Self::Audio { .. }
            | Self::Sticker { .. }
            | Self::Album { .. }
            | Self::Unreadable { .. }
            | Self::PhoneRequest {} => None,
        }
    }

    /// Puts a new text below a file. False when this kind has none.
    pub fn set_caption(&mut self, text: &str) -> bool {
        match self {
            Self::Image { caption, .. } | Self::Video { caption, .. } => *caption = Some(text.into()),
            Self::Gif { caption, .. } | Self::Document { caption, .. } => *caption = Some(text.into()),
            _ => return false,
        }
        true
    }

    /// The files inside, in the order people see them.
    pub fn files(&mut self) -> Vec<&mut Media> {
        match self {
            Self::Image { file, .. } | Self::Video { file, .. } | Self::Gif { file, .. } => vec![file],
            Self::VideoNote { file } | Self::Voice { file, .. } | Self::Audio { file } => vec![file],
            Self::Document { file, .. } | Self::Sticker { file } => vec![file],
            Self::Link { picture, .. } | Self::Location { picture, .. } | Self::LiveLocation { picture, .. } => {
                picture.iter_mut().collect()
            }
            Self::Buttons { file, .. } | Self::Product { file, .. } => file.iter_mut().collect(),
            Self::Carousel { cards, .. } => cards.iter_mut().map(|c| &mut c.file).collect(),
            Self::Album { items } => items.iter_mut().map(|i| &mut i.file).collect(),
            _ => Vec::new(),
        }
    }

    /// Without the small pictures, which are a few kilobytes of base64 each. One message at a time still has them.
    pub fn lighten(&mut self) {
        if let Self::Location { picture, .. } | Self::LiveLocation { picture, .. } = self {
            picture.take_if(|p| p.id.is_none());
        }
        for facts in self.files().into_iter().filter_map(|file| file.facts.as_mut()) {
            (facts.thumbnail, facts.waveform) = (None, None);
        }
    }

    /// The one file this message is about.
    pub fn file(&self) -> Option<&Media> {
        match self {
            Self::Image { file, .. } | Self::Video { file, .. } | Self::Gif { file, .. } => Some(file),
            Self::VideoNote { file } | Self::Voice { file, .. } | Self::Audio { file } => Some(file),
            Self::Document { file, .. } | Self::Sticker { file } => Some(file),
            Self::Buttons { file, .. } | Self::Product { file, .. } => file.as_ref(),
            _ => None,
        }
    }

    /// Finds what WhatsApp would refuse or show wrongly, before anything is stored.
    pub fn fits_status(&self) -> bool {
        matches!(
            self,
            Self::Text { .. }
                | Self::Link { .. }
                | Self::Image { .. }
                | Self::Video { .. }
                | Self::Gif { .. }
                | Self::Voice { .. }
        )
    }

    pub fn check(&self) -> Result<(), ApiError> {
        if let Some(text) = self.text()
            && text.chars().count() > 65_536
        {
            return Err(wrong("text: WhatsApp allows at most 65,536 characters."));
        }
        match self {
            Self::Text { text, .. } => required("text", text, 65_536),
            Self::Link { url, .. } => match url.split_once("://") {
                Some(("http" | "https", rest)) if !rest.is_empty() => Ok(()),
                _ => Err(wrong("url: give a complete address that starts with https://.")),
            },
            Self::Location { latitude, longitude, .. } | Self::LiveLocation { latitude, longitude, .. } => {
                on_the_map(*latitude, *longitude)
            }
            Self::Contacts { contacts } => {
                between("contacts", contacts.len(), 1, 100)?;
                contacts.iter().try_for_each(|c| {
                    required("contacts.name", &c.name, 200)?;
                    if c.phone.as_ref().is_some_and(|p| !p.bytes().any(|b| b.is_ascii_digit())) {
                        return Err(wrong("contacts.phone: this is not a phone number."));
                    }
                    if [&c.phone, &c.email, &c.url, &c.vcard].iter().all(|v| v.is_none()) {
                        return Err(wrong(
                            "contacts: give a phone number, an email address, a url or a complete vcard.",
                        ));
                    }
                    Ok(())
                })
            }
            Self::Poll { question, options, .. } | Self::Quiz { question, options, .. } => {
                required("question", question, 255)?;
                between("options", options.len(), 2, 12)?;
                for (index, option) in options.iter().enumerate() {
                    required("options", option, 100)?;
                    if options[..index].contains(option) {
                        return Err(wrong(format!("options: \"{option}\" is there twice.")));
                    }
                }
                match self {
                    Self::Poll { choices, .. } if *choices == 0 || *choices as usize > options.len() => {
                        Err(wrong(format!("choices: give 1 to {}.", options.len())))
                    }
                    Self::Quiz { correct, .. } if !options.contains(correct) => {
                        Err(wrong("correct: write the right answer exactly like in options."))
                    }
                    _ => Ok(()),
                }
            }
            Self::Event { name, starts_at, ends_at, place, .. } => {
                required("name", name, 100)?;
                if ends_at.is_some_and(|end| end <= *starts_at) {
                    return Err(wrong("ends_at: must be after starts_at."));
                }
                place.as_ref().map_or(Ok(()), |p| on_the_map(p.latitude, p.longitude))
            }
            Self::List { text, button, sections, .. } => {
                required("text", text, 1024)?;
                required("button", button, 20)?;
                between("sections", sections.len(), 1, 10)?;
                between("sections.rows", sections.iter().map(|s| s.rows.len()).sum(), 1, 10)?;
                sections.iter().flat_map(|s| &s.rows).try_for_each(|row| {
                    required("sections.rows.id", &row.id, 200)?;
                    required("sections.rows.title", &row.title, 24)
                })
            }
            Self::Buttons { text, buttons, .. } => {
                required("text", text, 1024)?;
                check_buttons(buttons)
            }
            Self::Carousel { text, cards, .. } => {
                required("text", text, 1024)?;
                between("cards", cards.len(), 2, 10)?;
                cards.iter().try_for_each(|card| {
                    required("cards.text", &card.text, 1024)?;
                    check_buttons(&card.buttons)
                })
            }
            Self::Product { product_id, title, currency, price, .. } => {
                required("product_id", product_id, 100)?;
                required("title", title, 150)?;
                if price.is_some() && currency.as_ref().is_none_or(|c| c.len() != 3) {
                    return Err(wrong("currency: a price needs its currency in three letters, such as IDR."));
                }
                Ok(())
            }
            Self::GroupInvite { group, code, name, .. } => {
                if !group.0.ends_with("@g.us") {
                    return Err(wrong("group: this is not the address of a group."));
                }
                required("code", code, 200)?;
                required("name", name, 100)
            }
            Self::Album { items } => between("items", items.len(), 2, 30),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_contact_cannot_smuggle_lines_into_its_card() {
        let card = ContactCard {
            name: "Ana; Putri\nTEL:911".into(),
            phone: Some("+62 812-345".into()),
            ..ContactCard::default()
        };
        let text = card.vcard();
        assert!(text.contains("FN:Ana\\; Putri TEL:911\n"), "{text}");
        assert!(text.contains("waid=62812345:+62812345"), "{text}");
        assert_eq!(text.matches("\nTEL").count(), 1);
    }

    #[test]
    fn stored_content_reads_back_the_same() {
        let content = Content::Poll { question: "Lunch?".into(), options: vec!["Yes".into(), "No".into()], choices: 1 };
        content.check().unwrap();
        let text = serde_json::to_string(&content).unwrap();
        assert!(text.starts_with(r#"{"type":"poll""#), "{text}");
        assert_eq!(serde_json::from_str::<Content>(&text).unwrap().kind(), "poll");
        let twice = Content::Poll { question: "?".into(), options: vec!["A".into(), "A".into()], choices: 1 };
        assert!(twice.check().unwrap_err().message.contains("twice"));
    }
}
