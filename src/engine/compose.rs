//! Builds WhatsApp's own form of a message, uploading its files first.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use parking_lot::Mutex;
use serde_json::json;
use whatsapp_rust::prelude::*;
use whatsapp_rust::upload::{UploadOptions, UploadResponse};
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::wacore::poll::compute_option_hash;
use whatsapp_rust::wacore::proto_helpers::build_quote_context;
use whatsapp_rust::wacore::upload::{UploadSource, encrypt_media_streaming};
use whatsapp_rust::waproto::protobuf::MessageField;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::waproto::whatsapp::message as part;

use crate::content::{Button, Content, Font};
use crate::ops::types::{Facts, Media};

use super::{Outgoing, SendFailure};

/// Files up to this size are encrypted in memory, larger ones through a file.
const IN_MEMORY: u64 = 8 * 1024 * 1024;
/// WhatsApp keeps an uploaded file for weeks. One upload serves everyone who gets the same file on the same day.
const REUSE_FOR: Duration = Duration::from_secs(20 * 3600);

/// Where an uploaded file is and how to open it.
#[derive(Clone, Default)]
pub(super) struct Place {
    pub url: String,
    pub direct_path: String,
    pub media_key: Vec<u8>,
    pub file_sha256: Vec<u8>,
    pub file_enc_sha256: Vec<u8>,
    pub file_length: u64,
    pub media_key_timestamp: i64,
    pub streaming_sidecar: Option<Vec<u8>>,
    /// The number of an upload to a channel. The message must name it.
    pub handle: Option<String>,
}

impl From<UploadResponse> for Place {
    fn from(up: UploadResponse) -> Self {
        Self {
            url: up.url,
            direct_path: up.direct_path,
            media_key: up.media_key.into(),
            file_sha256: up.file_sha256.into(),
            file_enc_sha256: up.file_enc_sha256.into(),
            file_length: up.file_length,
            media_key_timestamp: up.media_key_timestamp,
            streaming_sidecar: up.streaming_sidecar,
            handle: None,
        }
    }
}

/// By the id of the file and the kind of key it was locked with.
type Places = HashMap<(String, &'static str), (Place, Instant)>;

#[derive(Default)]
pub(super) struct Uploaded(Mutex<Places>);

impl Uploaded {
    /// The number of the upload this message carries.
    pub fn handle(&self, body: &wa::Message) -> Option<String> {
        macro_rules! path_of {
            ($($part:ident),*) => { None $( .or(body.$part.as_option().and_then(|m| m.direct_path.as_ref())) )* };
        }
        let path =
            path_of!(image_message, video_message, ptv_message, audio_message, document_message, sticker_message)?;
        let kept = self.0.lock();
        kept.values().find(|(p, _)| p.direct_path == *path).and_then(|(p, _)| p.handle.clone())
    }
}

struct Encrypted(PathBuf, u64);

impl Drop for Encrypted {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl UploadSource for Encrypted {
    fn len(&self) -> u64 {
        self.1
    }

    fn reader_from(&self, offset: u64) -> std::io::Result<Box<dyn Read + Send>> {
        let mut file = std::fs::File::open(&self.0)?;
        file.seek(SeekFrom::Start(offset))?;
        Ok(Box::new(file))
    }
}

pub(super) fn permanent(code: &'static str, reason: impl Into<String>) -> SendFailure {
    SendFailure::Permanent { code, reason: reason.into() }
}

pub(super) fn again(e: impl std::fmt::Display) -> SendFailure {
    SendFailure::Retry(e.to_string())
}

fn gone(_: std::io::Error) -> SendFailure {
    permanent("MEDIA_NOT_FOUND", "The file of this message is no longer on this server.")
}

async fn upload(
    client: &Client,
    uploaded: &Uploaded,
    media: &Media,
    kind: MediaType,
    open: bool,
) -> Result<Place, SendFailure> {
    let path = media.file.clone().ok_or_else(|| permanent("MEDIA_NOT_FOUND", "The message has no file."))?;
    let key = (media.id.clone().unwrap_or_default(), if open { kind.mms_type() } else { kind.app_info() });
    let earlier = uploaded.0.lock().get(&key).filter(|(_, at)| at.elapsed() < REUSE_FOR).map(|(u, _)| u.clone());
    if let Some(earlier) = earlier {
        return Ok(earlier);
    }
    let keep = |done: &Place| {
        let mut kept = uploaded.0.lock();
        kept.retain(|_, (_, at)| at.elapsed() < REUSE_FOR);
        kept.insert(key, (done.clone(), Instant::now()));
    };
    if open {
        let bytes = tokio::fs::read(&path).await.map_err(gone)?;
        let done = super::channel::upload(client, bytes, kind.mms_type()).await?;
        keep(&done);
        return Ok(done);
    }
    let size = tokio::fs::metadata(&path).await.map_err(gone)?.len();
    let result = if size <= IN_MEMORY {
        let bytes = tokio::fs::read(&path).await.map_err(gone)?;
        client.upload(bytes, kind, UploadOptions::default()).await
    } else {
        let secret = path.with_file_name(format!("{}.sending", uuid::Uuid::new_v4().simple()));
        let work = tokio::task::spawn_blocking(move || {
            let written = Encrypted(secret.clone(), 0);
            let (from, to) = (std::fs::File::open(&path)?, std::fs::File::create(&secret)?);
            let to = std::io::BufWriter::new(to);
            let info = encrypt_media_streaming(std::io::BufReader::new(from), to, kind)?;
            std::mem::forget(written);
            let size = std::fs::metadata(&secret)?.len();
            Ok::<_, anyhow::Error>((Encrypted(secret, size), info))
        });
        let (source, info) = work.await.map_err(again)?.map_err(again)?;
        client.upload_stream(source, info, kind).await
    };
    let done = Place::from(result.map_err(again)?);
    keep(&done);
    Ok(done)
}

fn facts(media: &Media) -> Facts {
    media.facts.clone().unwrap_or_default()
}

fn decoded(text: Option<String>) -> Option<Vec<u8>> {
    text.and_then(|t| STANDARD.decode(t).ok())
}

/// Every kind of file has the same fields for where it is and how to open it.
macro_rules! located {
    ($Kind:path, $upload:expr, $media:expr) => {{
        let (upload, mut out) = ($upload, <$Kind>::default());
        out.url = Some(upload.url);
        out.direct_path = Some(upload.direct_path);
        // A file for a channel has no key.
        out.media_key = Some(upload.media_key).filter(|k| !k.is_empty());
        out.file_sha256 = Some(upload.file_sha256);
        out.file_enc_sha256 = Some(upload.file_enc_sha256).filter(|h| !h.is_empty());
        out.file_length = Some(upload.file_length);
        out.media_key_timestamp = Some(upload.media_key_timestamp).filter(|t| *t > 0);
        out.mimetype = $media.mime.clone();
        (out, upload.streaming_sidecar)
    }};
}

fn font(font: Font) -> part::extended_text_message::FontType {
    use part::extended_text_message::FontType as F;
    match font {
        Font::System => F::SYSTEM_TEXT,
        Font::Bold => F::SYSTEM_BOLD,
        Font::Script => F::FB_SCRIPT,
        Font::Handwritten => F::MORNINGBREEZE_REGULAR,
        Font::Serif => F::CALISTOGA_REGULAR,
        Font::Heavy => F::EXO2_EXTRABOLD,
        Font::Typewriter => F::COURIERPRIME_BOLD,
    }
}

struct Composer<'a> {
    client: &'a Client,
    uploaded: &'a Uploaded,
    /// For a channel, where files are not encrypted.
    open: bool,
    context: wa::ContextInfo,
}

impl Composer<'_> {
    fn context(&self) -> MessageField<wa::ContextInfo> {
        MessageField::some(self.context.clone())
    }

    async fn image(&self, media: &Media, caption: Option<&String>) -> Result<part::ImageMessage, SendFailure> {
        let up = upload(self.client, self.uploaded, media, MediaType::Image, self.open).await?;
        let (mut out, _) = located!(part::ImageMessage, up, media);
        let facts = facts(media);
        (out.width, out.height, out.jpeg_thumbnail) = (facts.width, facts.height, decoded(facts.thumbnail));
        out.caption = caption.cloned();
        out.context_info = self.context();
        Ok(out)
    }

    async fn video(
        &self,
        media: &Media,
        caption: Option<&String>,
        kind: MediaType,
    ) -> Result<part::VideoMessage, SendFailure> {
        let up = upload(self.client, self.uploaded, media, kind, self.open).await?;
        let (mut out, sidecar) = located!(part::VideoMessage, up, media);
        let facts = facts(media);
        (out.width, out.height, out.jpeg_thumbnail) = (facts.width, facts.height, decoded(facts.thumbnail));
        out.seconds = facts.seconds;
        out.streaming_sidecar = sidecar;
        out.caption = caption.cloned();
        out.context_info = self.context();
        Ok(out)
    }

    async fn audio(&self, media: &Media, voice: bool) -> Result<part::AudioMessage, SendFailure> {
        let kind = if voice { MediaType::Ptt } else { MediaType::Audio };
        let up = upload(self.client, self.uploaded, media, kind, self.open).await?;
        let (mut out, sidecar) = located!(part::AudioMessage, up, media);
        let facts = facts(media);
        out.seconds = facts.seconds;
        out.waveform = decoded(facts.waveform);
        out.ptt = Some(voice);
        out.streaming_sidecar = sidecar;
        out.context_info = self.context();
        Ok(out)
    }

    async fn header(
        &self,
        title: Option<&String>,
        file: Option<&Media>,
    ) -> Result<part::interactive_message::Header, SendFailure> {
        use part::interactive_message::header::Media as Inside;
        let mut out = part::interactive_message::Header::default();
        out.title = title.cloned();
        out.has_media_attachment = Some(file.is_some());
        if let Some(file) = file {
            out.media = Some(if file.mime.as_deref().is_some_and(|m| m.starts_with("video/")) {
                Inside::VideoMessage(Box::new(self.video(file, None, MediaType::Video).await?))
            } else {
                Inside::ImageMessage(Box::new(self.image(file, None).await?))
            });
        }
        Ok(out)
    }

    async fn interactive(
        &self,
        title: Option<&String>,
        text: &str,
        footer: Option<&String>,
        file: Option<&Media>,
        flow: Vec<(&str, serde_json::Value)>,
    ) -> Result<part::InteractiveMessage, SendFailure> {
        use part::interactive_message as inner;
        let mut out = part::InteractiveMessage::default();
        out.header = MessageField::some(self.header(title, file).await?);
        out.body = MessageField::some(inner::Body::default().with_text(text));
        if let Some(footer) = footer {
            out.footer = MessageField::some(inner::Footer::default().with_text(footer.as_str()));
        }
        let mut native = inner::NativeFlowMessage::default();
        native.message_version = Some(1);
        native.buttons = flow
            .into_iter()
            .map(|(name, params)| {
                let mut button = inner::native_flow_message::NativeFlowButton::default();
                button.name = Some(name.into());
                button.button_params_json = Some(params.to_string());
                button
            })
            .collect();
        out.interactive_message = Some(inner::InteractiveMessage::NativeFlowMessage(Box::new(native)));
        Ok(out)
    }
}

fn flow(button: &Button) -> (&'static str, serde_json::Value) {
    match button {
        Button::Reply { id, text } => ("quick_reply", json!({ "display_text": text, "id": id })),
        Button::Url { text, url } => ("cta_url", json!({ "display_text": text, "url": url, "merchant_url": url })),
        Button::Call { text, phone } => ("cta_call", json!({ "display_text": text, "phone_number": phone })),
        Button::Copy { text, code } => ("cta_copy", json!({ "display_text": text, "copy_code": code })),
    }
}

fn poll(question: &str, options: &[String], choices: u32, correct: Option<&String>) -> part::PollCreationMessage {
    use part::poll_creation_message::Option as Choice;
    let choice = |name: &String| {
        let mut one = Choice::default();
        one.option_name = Some(name.clone());
        one
    };
    let mut out = part::PollCreationMessage::default();
    out.name = Some(question.into());
    out.options = options.iter().map(choice).collect();
    out.selectable_options_count = Some(choices);
    out.poll_content_type = Some(part::PollContentType::TEXT);
    if let Some(correct) = correct {
        let mut right = choice(correct);
        right.option_hash = Some(hex::encode(compute_option_hash(correct)));
        out.poll_type = Some(part::PollType::QUIZ);
        out.correct_answer = MessageField::some(right);
    }
    out
}

fn context(message: &Outgoing) -> wa::ContextInfo {
    let mut out = match &message.reply {
        None => wa::ContextInfo::default(),
        Some(quote) => {
            let kept = quote.raw.as_deref().and_then(|raw| wa::Message::decode_from_slice(raw).ok());
            let quoted = kept.unwrap_or_else(|| {
                let mut plain = wa::Message::default();
                plain.conversation = quote.text.clone();
                plain
            });
            build_quote_context(quote.id.as_str(), quote.author.as_str(), &quoted)
        }
    };
    out.mentioned_jid = message.extras.mentions.iter().map(|a| a.0.clone()).collect();
    if message.extras.mention_all {
        out.non_jid_mentions = Some(1);
    }
    if message.extras.forwarded {
        (out.is_forwarded, out.forwarding_score) = (Some(true), Some(1));
    }
    if message.extras.reshare {
        // Without this WhatsApp shows no share button, whatever the privacy settings say.
        let mut can = wa::context_info::FeatureEligibilities::default();
        can.can_be_reshared = Some(true);
        out.feature_eligibilities = MessageField::some(can);
    }
    out
}

fn view_once(inner: wa::Message) -> wa::Message {
    let mut wrapper = part::FutureProofMessage::default();
    wrapper.message = MessageField::some(inner);
    let mut out = wa::Message::default();
    out.view_once_message = MessageField::some(wrapper);
    out
}

/// The whole message in WhatsApp's form.
pub(super) async fn compose(
    client: &Client,
    uploaded: &Uploaded,
    message: &Outgoing,
) -> Result<wa::Message, SendFailure> {
    let open = message.chat.ends_with("@newsletter");
    let with = Composer { client, uploaded, open, context: context(message) };
    let mut out = wa::Message::default();
    let style = message.extras.style.as_ref();
    let plain = style.is_none() && with.context == wa::ContextInfo::default();
    let mut once = false;
    match &message.content {
        Content::Text { text, .. } if plain => out.conversation = Some(text.clone()),
        Content::Text { text, .. } => {
            let mut body = part::ExtendedTextMessage::default();
            body.text = Some(text.clone());
            if let Some(style) = style {
                (body.background_argb, body.text_argb) = (Some(style.background), Some(style.color));
                body.font = Some(font(style.font));
            }
            body.context_info = with.context();
            out.extended_text_message = MessageField::some(body);
        }
        Content::Link { url, text, title, description, picture } => {
            let mut body = part::ExtendedTextMessage::default();
            body.text = Some(match text {
                Some(text) if text.contains(url.as_str()) => text.clone(),
                Some(text) => format!("{text}\n{url}"),
                None => url.clone(),
            });
            (body.matched_text, body.title, body.description) = (Some(url.clone()), title.clone(), description.clone());
            if let Some(picture) = picture {
                body.jpeg_thumbnail = decoded(facts(picture).thumbnail);
                let up = upload(client, uploaded, picture, MediaType::LinkThumbnail, open).await?;
                body.thumbnail_direct_path = Some(up.direct_path);
                body.thumbnail_sha256 = Some(up.file_sha256.to_vec());
                body.thumbnail_enc_sha256 = Some(up.file_enc_sha256.to_vec());
                body.media_key = Some(up.media_key.to_vec());
                body.media_key_timestamp = Some(up.media_key_timestamp);
                (body.thumbnail_width, body.thumbnail_height) = (facts(picture).width, facts(picture).height);
            }
            body.context_info = with.context();
            out.extended_text_message = MessageField::some(body);
        }
        Content::Image { file, caption, view_once, .. } => {
            let mut image = with.image(file, caption.as_ref()).await?;
            once = *view_once;
            image.view_once = once.then_some(true);
            out.image_message = MessageField::some(image);
        }
        Content::Video { file, caption, view_once, .. } => {
            let mut video = with.video(file, caption.as_ref(), MediaType::Video).await?;
            once = *view_once;
            video.view_once = once.then_some(true);
            out.video_message = MessageField::some(video);
        }
        Content::Gif { file, caption } => {
            let mut video = with.video(file, caption.as_ref(), MediaType::Gif).await?;
            video.gif_playback = Some(true);
            out.video_message = MessageField::some(video);
        }
        Content::VideoNote { file } => {
            out.ptv_message = MessageField::some(with.video(file, None, MediaType::Video).await?);
        }
        Content::Voice { file, view_once } => {
            let mut voice = with.audio(file, true).await?;
            once = *view_once;
            voice.view_once = once.then_some(true);
            out.audio_message = MessageField::some(voice);
        }
        Content::Audio { file } => out.audio_message = MessageField::some(with.audio(file, false).await?),
        Content::Document { file, caption } => {
            let up = upload(client, uploaded, file, MediaType::Document, open).await?;
            let (mut document, _) = located!(part::DocumentMessage, up, file);
            document.file_name = file.name.clone();
            document.title = file.name.clone();
            document.caption = caption.clone();
            document.context_info = with.context();
            if caption.is_some() {
                // Phones only show the text below a document inside this wrapper.
                let mut inner = wa::Message::default();
                inner.document_message = MessageField::some(document);
                let mut wrapper = part::FutureProofMessage::default();
                wrapper.message = MessageField::some(inner);
                out.document_with_caption_message = MessageField::some(wrapper);
            } else {
                out.document_message = MessageField::some(document);
            }
        }
        Content::Sticker { file } => {
            let up = upload(client, uploaded, file, MediaType::Sticker, open).await?;
            let (mut sticker, _) = located!(part::StickerMessage, up, file);
            let facts = facts(file);
            (sticker.width, sticker.height, sticker.is_animated) = (facts.width, facts.height, Some(facts.animated));
            sticker.context_info = with.context();
            out.sticker_message = MessageField::some(sticker);
        }
        Content::Location { latitude, longitude, name, address, url, picture } => {
            let mut place = part::LocationMessage::default();
            place.jpeg_thumbnail = picture.as_ref().and_then(|p| decoded(facts(p).thumbnail));
            (place.degrees_latitude, place.degrees_longitude) = (Some(*latitude), Some(*longitude));
            (place.name, place.address, place.url) = (name.clone(), address.clone(), url.clone());
            place.context_info = with.context();
            out.location_message = MessageField::some(place);
        }
        Content::LiveLocation { latitude, longitude, caption, accuracy_meters, speed, heading, sequence, picture } => {
            let mut place = part::LiveLocationMessage::default();
            place.jpeg_thumbnail = picture.as_ref().and_then(|p| decoded(facts(p).thumbnail));
            (place.degrees_latitude, place.degrees_longitude) = (Some(*latitude), Some(*longitude));
            (place.caption, place.accuracy_in_meters) = (caption.clone(), *accuracy_meters);
            (place.speed_in_mps, place.degrees_clockwise_from_magnetic_north) = (*speed, *heading);
            place.sequence_number = Some(*sequence);
            place.context_info = with.context();
            out.live_location_message = MessageField::some(place);
        }
        Content::Contacts { contacts } => {
            let card = |c: &crate::content::ContactCard| {
                let mut one = part::ContactMessage::default();
                (one.display_name, one.vcard) = (Some(c.name.clone()), Some(c.vcard()));
                one
            };
            if let [only] = contacts.as_slice() {
                let mut one = card(only);
                one.context_info = with.context();
                out.contact_message = MessageField::some(one);
            } else {
                let mut many = part::ContactsArrayMessage::default();
                many.display_name = Some(format!("{} contacts", contacts.len()));
                many.contacts = contacts.iter().map(card).collect();
                many.context_info = with.context();
                out.contacts_array_message = MessageField::some(many);
            }
        }
        Content::Poll { question, options, choices } => {
            let mut poll = poll(question, options, *choices, None);
            poll.context_info = with.context();
            if *choices == 1 {
                out.poll_creation_message_v3 = MessageField::some(poll);
            } else {
                out.poll_creation_message = MessageField::some(poll);
            }
        }
        Content::Quiz { question, options, correct } => {
            let mut poll = poll(question, options, 1, Some(correct));
            poll.context_info = with.context();
            out.poll_creation_message_v3 = MessageField::some(poll);
        }
        Content::Event { name, starts_at, ends_at, description, place, join_link, extra_guests } => {
            let mut event = part::EventMessage::default();
            (event.name, event.description, event.join_link) =
                (Some(name.clone()), description.clone(), join_link.clone());
            (event.start_time, event.end_time) = (Some(*starts_at), *ends_at);
            event.extra_guests_allowed = Some(*extra_guests);
            if let Some(place) = place {
                let mut at = part::LocationMessage::default();
                (at.degrees_latitude, at.degrees_longitude) = (Some(place.latitude), Some(place.longitude));
                (at.name, at.address) = (place.name.clone(), place.address.clone());
                event.location = MessageField::some(at);
            }
            event.context_info = with.context();
            out.event_message = MessageField::some(event);
        }
        Content::List { text, button, sections, title, footer } => {
            let rows = |s: &crate::content::ListSection| {
                let rows: Vec<_> = s
                    .rows
                    .iter()
                    .map(|r| json!({ "header": "", "title": r.title, "description": r.description.as_deref().unwrap_or(""), "id": r.id }))
                    .collect();
                json!({ "title": s.title, "rows": rows })
            };
            let list = json!({ "title": button, "sections": sections.iter().map(rows).collect::<Vec<_>>() });
            let mut inner =
                with.interactive(title.as_ref(), text, footer.as_ref(), None, vec![("single_select", list)]).await?;
            inner.context_info = with.context();
            out.interactive_message = MessageField::some(inner);
        }
        Content::Buttons { text, buttons, title, footer, file } => {
            let flow = buttons.iter().map(flow).collect();
            let mut inner = with.interactive(title.as_ref(), text, footer.as_ref(), file.as_ref(), flow).await?;
            inner.context_info = with.context();
            out.interactive_message = MessageField::some(inner);
        }
        Content::Carousel { text, cards, footer } => {
            use part::interactive_message as inner;
            let mut swipe = inner::CarouselMessage::default();
            swipe.message_version = Some(1);
            for card in cards {
                let flow = card.buttons.iter().map(flow).collect();
                let title = Some(&card.title).filter(|t| !t.is_empty());
                swipe
                    .cards
                    .push(with.interactive(title, &card.text, card.footer.as_ref(), Some(&card.file), flow).await?);
            }
            let mut around = part::InteractiveMessage::default();
            around.body = MessageField::some(inner::Body::default().with_text(text.as_str()));
            if let Some(footer) = footer {
                around.footer = MessageField::some(inner::Footer::default().with_text(footer.as_str()));
            }
            around.interactive_message = Some(inner::InteractiveMessage::CarouselMessage(Box::new(swipe)));
            around.context_info = with.context();
            out.interactive_message = MessageField::some(around);
        }
        Content::Product { owner, product_id, title, description, currency, price, url, file, text, footer } => {
            let mut product = part::product_message::ProductSnapshot::default();
            (product.product_id, product.title) = (Some(product_id.clone()), Some(title.clone()));
            (product.description, product.url) = (description.clone(), url.clone());
            product.currency_code = currency.as_ref().map(|c| c.to_uppercase());
            product.price_amount1000 = price.map(|p| (p * 1000.0).round() as i64);
            if let Some(file) = file {
                product.product_image = MessageField::some(with.image(file, None).await?);
                product.product_image_count = Some(1);
            }
            let mut around = part::ProductMessage::default();
            around.product = MessageField::some(product);
            around.business_owner_jid = Some(owner.0.clone());
            (around.body, around.footer) = (text.clone(), footer.clone());
            around.context_info = with.context();
            out.product_message = MessageField::some(around);
        }
        Content::GroupInvite { group, code, name, expires_at, caption } => {
            let mut invite = part::GroupInviteMessage::default();
            (invite.group_jid, invite.invite_code) = (Some(group.0.clone()), Some(code.clone()));
            (invite.group_name, invite.caption, invite.invite_expiration) =
                (Some(name.clone()), caption.clone(), *expires_at);
            invite.context_info = with.context();
            out.group_invite_message = MessageField::some(invite);
        }
        Content::Album { items } => {
            let videos =
                items.iter().filter(|i| i.file.mime.as_deref().is_some_and(|m| m.starts_with("video/"))).count();
            let mut album = part::AlbumMessage::default();
            album.expected_video_count = Some(videos as u32);
            album.expected_image_count = Some((items.len() - videos) as u32);
            album.context_info = with.context();
            out.album_message = MessageField::some(album);
        }
        Content::PhoneRequest {} => {
            let mut ask = part::RequestPhoneNumberMessage::default();
            ask.context_info = with.context();
            out.request_phone_number_message = MessageField::some(ask);
        }
        Content::LocationRequest { text, footer } => {
            let flow = vec![("send_location", json!({}))];
            let mut inner = with.interactive(None, text, footer.as_ref(), None, flow).await?;
            inner.context_info = with.context();
            out.interactive_message = MessageField::some(inner);
        }
        Content::Choice { .. } => {
            return Err(permanent("NOT_SENDABLE", "Only people can answer with a button or a list row."));
        }
        Content::Order { .. } => {
            return Err(permanent("NOT_SENDABLE", "Only customers can order from a catalog."));
        }
        Content::Unreadable { .. } => {
            return Err(permanent("NOT_SENDABLE", "Nobody here knows what this message says."));
        }
        Content::Other { kind, .. } => {
            return Err(permanent("NOT_SENDABLE", format!("Messages of the kind \"{kind}\" cannot be sent again.")));
        }
    }
    let mut about = wa::MessageContextInfo::default();
    if let Some(secret) = message.extras.secret.as_ref().and_then(|s| hex::decode(s).ok()) {
        about.message_secret = Some(secret);
    }
    if let Some((parent, index)) = &message.extras.album {
        let mut key = wa::MessageKey::default();
        (key.remote_jid, key.from_me, key.id) = (Some(message.chat.clone()), Some(true), Some(parent.clone()));
        let mut link = wa::MessageAssociation::default();
        link.association_type = Some(wa::message_association::AssociationType::MEDIA_ALBUM);
        link.parent_message_key = MessageField::some(key);
        link.message_index = Some(*index as i32);
        about.message_association = MessageField::some(link);
    }
    if once {
        out = view_once(out);
    }
    if about != wa::MessageContextInfo::default() {
        out.message_context_info = MessageField::some(about);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::Value;
    use whatsapp_rust::store::{SqliteDatabase, SqliteDatabaseConfig};
    use whatsapp_rust::wacore::event::encrypt_event_response_with_secret;
    use whatsapp_rust::wacore::poll::encrypt_poll_vote_with_secret;

    use super::super::read;
    use super::super::{Change, Quote, Sealed};
    use super::*;
    use crate::content::Extras;

    async fn client(folder: &std::path::Path) -> Arc<Client> {
        let path = folder.join("wire.db");
        let db = SqliteDatabase::open(path.to_str().unwrap(), SqliteDatabaseConfig::default()).await.unwrap();
        Bot::builder().with_backend(db.store(1)).build().await.unwrap().client()
    }

    /// Files that count as uploaded, so nothing needs WhatsApp's servers.
    fn uploaded() -> Uploaded {
        let kinds = [
            MediaType::Image,
            MediaType::Video,
            MediaType::Gif,
            MediaType::Audio,
            MediaType::Ptt,
            MediaType::Document,
            MediaType::Sticker,
            MediaType::LinkThumbnail,
        ];
        let place = Place { direct_path: "/v/t62/x".into(), file_length: 5, ..Place::default() };
        let one = |kind: MediaType| (("f1".to_owned(), kind.app_info()), (place.clone(), Instant::now()));
        Uploaded(Mutex::new(kinds.into_iter().map(one).collect()))
    }

    fn outgoing(mut content: Content) -> Outgoing {
        content.files().into_iter().for_each(|f| f.file = Some("uploaded already".into()));
        let extras = Extras { secret: Some("ab".repeat(32)), ..Extras::default() };
        Outgoing {
            id: "3EB0A".into(),
            chat: "6281234567890@s.whatsapp.net".into(),
            content,
            extras,
            reply: None,
            raw: None,
        }
    }

    /// Everything `sent` says must be in `back`, apart from what never travels with a message.
    fn compare(at: &str, sent: &Value, back: &Value, wrong: &mut Vec<String>) {
        let local = ["id", "compress", "link_preview"];
        match (sent, back) {
            (Value::Object(sent), Value::Object(back)) => {
                for (name, value) in
                    sent.iter().filter(|(name, value)| !local.contains(&name.as_str()) && !value.is_null())
                {
                    let there = back.get(name).unwrap_or(&Value::Null);
                    compare(&format!("{at}.{name}"), value, there, wrong);
                }
            }
            (Value::Array(sent), Value::Array(back)) => {
                if sent.len() != back.len() {
                    wrong.push(format!("{at}: {} became {}", sent.len(), back.len()));
                }
                sent.iter().zip(back).enumerate().for_each(|(i, (a, b))| compare(&format!("{at}[{i}]"), a, b, wrong));
            }
            _ if sent == back => {}
            _ => wrong.push(format!("{at}: {sent} became {back}")),
        }
    }

    #[tokio::test]
    async fn what_is_sent_reads_the_same_on_the_other_side() {
        let dir = tempfile::tempdir().unwrap();
        let (client, uploaded) = (client(dir.path()).await, uploaded());
        let file = |mime: &str, facts: Value| {
            let mut facts = facts;
            facts["size"] = 5.into();
            json!({ "id": "f1", "mime": mime, "facts": facts })
        };
        let seen = json!({ "width": 4, "height": 3, "thumbnail": "AAEC" });
        let played = json!({ "width": 4, "height": 3, "thumbnail": "AAEC", "seconds": 7 });
        let (photo, video) = (file("image/jpeg", seen.clone()), file("video/mp4", played.clone()));
        let mut named = file("application/pdf", json!({}));
        named["name"] = "offer.pdf".into();
        let buttons = json!([
            { "type": "reply", "id": "y", "text": "Yes" },
            { "type": "url", "text": "Open", "url": "https://example.com" },
            { "type": "call", "text": "Call", "phone": "+6281234567890" },
            { "type": "copy", "text": "Copy", "code": "SAVE10" },
        ]);
        let card = json!({ "file": photo, "title": "T", "text": "One", "footer": "F", "buttons": buttons });
        let mut wrong = Vec::new();
        for content in [
            json!({ "type": "text", "text": "Hello" }),
            json!({ "type": "link", "url": "https://example.com", "title": "T", "description": "D", "text": "See https://example.com" }),
            json!({ "type": "image", "file": photo, "caption": "C" }),
            json!({ "type": "image", "file": photo, "view_once": true }),
            json!({ "type": "video", "file": video, "caption": "C" }),
            json!({ "type": "video", "file": video, "view_once": true }),
            json!({ "type": "gif", "file": video, "caption": "C" }),
            json!({ "type": "video_note", "file": video }),
            json!({ "type": "voice", "file": file("audio/ogg; codecs=opus", json!({ "seconds": 3, "waveform": "AAEC" })) }),
            json!({ "type": "voice", "file": file("audio/ogg; codecs=opus", json!({ "seconds": 3 })), "view_once": true }),
            json!({ "type": "audio", "file": file("audio/mpeg", json!({ "seconds": 3 })) }),
            json!({ "type": "document", "file": named, "caption": "C" }),
            json!({ "type": "sticker", "file": file("image/webp", json!({ "width": 512, "height": 512, "animated": true })) }),
            json!({ "type": "location", "latitude": -6.2, "longitude": 106.8, "name": "Monas", "address": "Jakarta" }),
            json!({ "type": "live_location", "latitude": -6.2, "longitude": 106.8, "caption": "C", "sequence": 2 }),
            json!({ "type": "contacts", "contacts": [{ "name": "Ana", "phone": "6281234567890", "organization": "A, B; C", "email": "ana@example.com" }] }),
            json!({ "type": "contacts", "contacts": [{ "name": "Ana", "phone": "1" }, { "name": "Budi", "phone": "2" }] }),
            json!({ "type": "poll", "question": "Tea?", "options": ["Yes", "No"], "choices": 1 }),
            json!({ "type": "poll", "question": "Tea?", "options": ["Yes", "No", "Later"], "choices": 2 }),
            json!({ "type": "quiz", "question": "1 + 1?", "options": ["2", "3"], "correct": "2" }),
            json!({ "type": "event", "name": "Opening", "starts_at": 1800000000, "description": "D",
                "place": { "latitude": 1.0, "longitude": 2.0, "name": "Hall" }, "extra_guests": true }),
            json!({ "type": "list", "text": "Pick", "button": "Menu", "title": "T", "footer": "F",
                "sections": [{ "title": "S", "rows": [{ "id": "a", "title": "A", "description": "D" }] }] }),
            json!({ "type": "buttons", "text": "Sure?", "buttons": buttons, "footer": "F", "file": photo }),
            json!({ "type": "carousel", "text": "Offers", "cards": [card, card] }),
            json!({ "type": "product", "owner": "6281234567890@s.whatsapp.net", "product_id": "9", "title": "Bag",
                "currency": "IDR", "price": 125000.0, "file": photo }),
            json!({ "type": "group_invite", "group": "120363000000000000@g.us", "code": "AbC", "name": "Team" }),
            json!({ "type": "phone_request" }),
            json!({ "type": "location_request", "text": "Where are you?", "footer": "F" }),
        ] {
            let message = outgoing(serde_json::from_value(content.clone()).unwrap());
            let whole = compose(&client, &uploaded, &message).await.unwrap();
            let whole = wa::Message::decode_from_slice(&whole.encode_to_vec()).unwrap();
            assert!(read::change(&whole).is_none(), "{content}");
            let back = serde_json::to_value(read::content(&whole)).unwrap();
            compare(content["type"].as_str().unwrap(), &content, &back, &mut wrong);
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[tokio::test]
    async fn a_reply_carries_its_question_and_its_mentions() {
        let dir = tempfile::tempdir().unwrap();
        let client = client(dir.path()).await;
        let ana = "6281234567890@s.whatsapp.net";
        let quote = Quote { id: "Q1".into(), author: ana.into(), raw: None, text: Some("Open?".into()) };
        let mut message = outgoing(Content::Text { text: "Yes @6281234567890".into(), link_preview: false });
        message.reply = Some(quote);
        message.extras.mentions = vec![serde_json::from_value(ana.into()).unwrap()];
        message.extras.forwarded = true;
        let whole = compose(&client, &Uploaded::default(), &message).await.unwrap();
        let context = whole.extended_text_message.as_option().unwrap().context_info.as_option().unwrap();
        assert_eq!((context.participant.as_deref(), context.is_forwarded), (Some(ana), Some(true)));
        assert_eq!(context.quoted_message.as_option().unwrap().conversation.as_deref(), Some("Open?"));
        let (reply_to, mentions) = read::reply_to(&whole);
        assert_eq!((reply_to.as_deref(), mentions[0].0.as_str()), (Some("Q1"), ana));
    }

    #[tokio::test]
    async fn votes_open_with_the_secret_of_their_question() {
        let dir = tempfile::tempdir().unwrap();
        let client = client(dir.path()).await;
        let (author, voter) = ("6281200000001@s.whatsapp.net", "6281234567890@s.whatsapp.net");
        let options: Vec<String> = vec!["Rice".into(), "Noodles".into()];
        let ask = Content::Poll { question: "Lunch?".into(), options: options.clone(), choices: 1 };
        let whole = compose(&client, &Uploaded::default(), &outgoing(ask)).await.unwrap();
        let secret = whole.message_context_info.as_option().unwrap().message_secret.clone().unwrap();
        assert_eq!(hex::encode(&secret), "ab".repeat(32));
        let picked = [compute_option_hash("Noodles").to_vec()];
        let (sealed, nonce) = encrypt_poll_vote_with_secret(&picked, &secret, "P1", author, voter).unwrap();
        let mut vote = Sealed {
            message: "P1".into(),
            author: Some(author.into()),
            voter: voter.into(),
            secret: None,
            raw: Some(whole.encode_to_vec()),
            options,
            is_event: false,
            sealed,
            nonce: nonce.to_vec(),
        };
        assert_eq!(read::unseal(&client, vote.clone()).await, Some(vec!["Noodles".to_owned()]));

        let mut answer = part::EventResponseMessage::default();
        answer.response = Some(part::event_response_message::EventResponseType::MAYBE);
        let (sealed, nonce) = encrypt_event_response_with_secret(&answer, &secret, "P1", author, voter).unwrap();
        (vote.sealed, vote.nonce, vote.is_event) = (sealed, nonce.to_vec(), true);
        assert_eq!(read::unseal(&client, vote.clone()).await, Some(vec!["maybe".to_owned()]));
        vote.voter = "6289999999999@s.whatsapp.net".into();
        assert_eq!(read::unseal(&client, vote).await, None, "only the voter's own vote opens");
    }

    #[tokio::test]
    async fn an_edited_caption_keeps_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = Media { id: Some("f1".into()), mime: Some("image/jpeg".into()), ..Media::default() };
        let photo = Content::Image { file, caption: Some("Old".into()), view_once: false, compress: false };
        let whole = compose(client(dir.path()).await.as_ref(), &uploaded(), &outgoing(photo)).await.unwrap();
        let edited = read::with_caption(&whole.encode_to_vec(), "New").unwrap();
        let image = edited.image_message.as_option().unwrap();
        assert_eq!((image.caption.as_deref(), image.direct_path.as_deref()), (Some("New"), Some("/v/t62/x")));
        assert!(!matches!(read::change(&edited), Some(Change::Edit { .. })));
    }

    #[test]
    fn an_ad_an_album_and_a_forward_are_read() {
        let mut ad = wa::context_info::ExternalAdReplyInfo::default();
        (ad.ctwa_clid, ad.title, ad.source_app) = (Some("clid".into()), Some("Tea".into()), Some("instagram".into()));
        ad.media_url = Some(String::new());
        let mut context = wa::ContextInfo::default();
        context.external_ad_reply = MessageField::some(ad);
        (context.conversion_source, context.conversion_data) = (Some("ctwa_ad".into()), Some(b"{}".to_vec()));
        (context.is_forwarded, context.forwarding_score) = (Some(true), Some(4));
        (context.stanza_id, context.participant) = (Some("Q1".into()), Some("1@s.whatsapp.net".into()));
        let mut before = wa::Message::default();
        before.conversation = Some("Before".into());
        context.quoted_message = MessageField::some(before);
        let mut text = wa::message::ExtendedTextMessage::default();
        (text.text, text.context_info) = (Some("Hi".into()), MessageField::some(context));
        let mut message = wa::Message::default();
        message.extended_text_message = MessageField::some(text);
        let mut key = wa::MessageKey::default();
        key.id = Some("ALBUM".into());
        let mut link = wa::MessageAssociation::default();
        link.association_type = Some(wa::message_association::AssociationType::MEDIA_ALBUM);
        link.parent_message_key = MessageField::some(key);
        let mut about = wa::MessageContextInfo::default();
        about.message_association = MessageField::some(link);
        message.message_context_info = MessageField::some(about);

        let origin = serde_json::to_value(super::super::read::origin(&message)).unwrap();
        let wanted = serde_json::json!({
            "referral": { "ctwa_clid": "clid", "ad_title": "Tea", "source_app": "instagram" },
            "conversion": { "conversion_source": "ctwa_ad", "conversion_data": "e30=" },
            "forwarded": true, "forwarding_score": 4, "album_id": "ALBUM", "quoted_body": "Before",
            "replied_to_sender": "1@s.whatsapp.net",
        });
        assert_eq!(origin, wanted);
        assert_eq!(super::super::read::origin(&wa::Message::default()), None);
    }
}
