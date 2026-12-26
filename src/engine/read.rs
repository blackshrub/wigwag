//! Turns a received WhatsApp message into the content everyone else works with.

use std::path::PathBuf;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};
use whatsapp_rust::Jid;
use whatsapp_rust::download::{DownloadLimits, Downloadable};
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::proto_helpers::MessageExt;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::waproto::whatsapp::message as part;

use crate::content::{Button, Card, ContactCard, Content, ListRow, ListSection, Place};
use crate::core::ApiError;
use crate::ops::types::{Address, AlbumSize, Facts, Media, Origin};

use super::{Change, Sealed};

macro_rules! media {
    ($m:expr, $facts:expr) => {
        Media {
            mime: $m.mimetype.clone(),
            facts: Some(Facts {
                size: $m.file_length.unwrap_or_default(),
                sha256: encoded($m.file_sha256.as_ref()),
                ..$facts
            }),
            ..Media::default()
        }
    };
}

fn encoded(bytes: Option<&Vec<u8>>) -> Option<String> {
    bytes.filter(|b| !b.is_empty()).map(|b| STANDARD.encode(b))
}

/// The small picture on a location. There is no larger one.
fn cover(bytes: Option<&Vec<u8>>) -> Option<Media> {
    let thumbnail = encoded(bytes)?;
    Some(Media { facts: Some(Facts { thumbnail: Some(thumbnail), ..Facts::default() }), ..Media::default() })
}

fn address(text: Option<&String>) -> Address {
    Address(text.cloned().unwrap_or_default())
}

fn image(m: &part::ImageMessage) -> Media {
    let thumbnail = encoded(m.jpeg_thumbnail.as_ref());
    media!(m, Facts { width: m.width, height: m.height, thumbnail, ..Facts::default() })
}

fn video(m: &part::VideoMessage) -> Media {
    let thumbnail = encoded(m.jpeg_thumbnail.as_ref());
    media!(m, Facts { width: m.width, height: m.height, seconds: m.seconds, thumbnail, ..Facts::default() })
}

fn poll(m: &part::PollCreationMessage) -> Content {
    let options: Vec<String> = m.options.iter().filter_map(|o| o.option_name.clone()).collect();
    let question = m.name.clone().unwrap_or_default();
    match m.correct_answer.as_option().and_then(|a| a.option_name.clone()) {
        Some(correct) => Content::Quiz { question, options, correct },
        None => Content::Poll { question, choices: m.selectable_options_count.unwrap_or_default(), options },
    }
}

fn contact(m: &part::ContactMessage) -> ContactCard {
    let card = m.vcard.clone().unwrap_or_default();
    // Phones write the property as `item1.TEL;waid=62812:+62 812`.
    let find = |name: &str| {
        card.lines().find_map(|line| {
            let (head, value) = line.trim().split_once(':')?;
            let property = head.split(';').next()?.rsplit('.').next()?;
            property.eq_ignore_ascii_case(name).then(|| (head.to_owned(), value.trim().to_owned()))
        })
    };
    let plain = |name: &str| {
        let value = find(name)?.1.replace("\\,", ",").replace("\\;", ";").replace("\\\\", "\\");
        Some(value.trim_end_matches(';').to_owned()).filter(|v| !v.is_empty())
    };
    let phone = find("TEL").map(|(head, value)| {
        let known = head.split(';').find_map(|p| p.strip_prefix("waid=").map(str::to_owned));
        known.unwrap_or_else(|| value.chars().filter(char::is_ascii_digit).collect())
    });
    ContactCard {
        name: m.display_name.clone().or_else(|| plain("FN")).unwrap_or_default(),
        phone: phone.filter(|p| !p.is_empty()),
        organization: plain("ORG"),
        email: plain("EMAIL"),
        url: plain("URL"),
        vcard: m.vcard.clone(),
    }
}

fn interactive(m: &part::InteractiveMessage) -> Content {
    use part::interactive_message::{
        InteractiveMessage::{CarouselMessage, NativeFlowMessage},
        header::Media as Inside,
    };
    let body = || m.body.as_option().and_then(|b| b.text.clone()).unwrap_or_default();
    let text = body();
    let footer = m.footer.as_option().and_then(|f| f.text.clone());
    let title = m.header.as_option().and_then(|h| h.title.clone());
    if let Some(CarouselMessage(swipe)) = &m.interactive_message {
        let card = |one: &part::InteractiveMessage| match interactive(one) {
            Content::Buttons { text, buttons, title, footer, file: Some(file) } => {
                Some(Card { file, title: title.unwrap_or_default(), text, footer, buttons })
            }
            _ => None,
        };
        return Content::Carousel { text, cards: swipe.cards.iter().filter_map(card).collect(), footer };
    }
    let Some(NativeFlowMessage(flow)) = &m.interactive_message else {
        return Content::Other { kind: "interactive".into(), text: Some(text) };
    };
    let mut buttons = Vec::new();
    for button in &flow.buttons {
        let params = button.button_params_json.as_deref().unwrap_or("{}");
        let params: serde_json::Value = serde_json::from_str(params).unwrap_or_default();
        let get = |name: &str| params[name].as_str().unwrap_or_default().to_owned();
        let text = get("display_text");
        buttons.push(match button.name.as_deref() {
            Some("single_select") => {
                let list = |v: &serde_json::Value| v.as_array().cloned().unwrap_or_default();
                let string = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_owned();
                let sections = list(&params["sections"])
                    .iter()
                    .map(|s| ListSection {
                        title: string(&s["title"]),
                        rows: list(&s["rows"])
                            .iter()
                            .map(|r| ListRow {
                                id: string(&r["id"]),
                                title: string(&r["title"]),
                                description: r["description"].as_str().map(str::to_owned),
                            })
                            .collect(),
                    })
                    .collect();
                return Content::List { text: body(), button: get("title"), sections, title, footer };
            }
            Some("send_location") => return Content::LocationRequest { text: body(), footer },
            Some("cta_url") => Button::Url { text, url: get("url") },
            Some("cta_call") => Button::Call { text, phone: get("phone_number") },
            Some("cta_copy") => Button::Copy { text, code: get("copy_code") },
            _ => Button::Reply { id: get("id"), text },
        });
    }
    let file = m.header.as_option().and_then(|h| match &h.media {
        Some(Inside::ImageMessage(i)) => Some(image(i)),
        Some(Inside::VideoMessage(v)) => Some(video(v)),
        _ => None,
    });
    Content::Buttons { text, buttons, title, footer, file }
}

/// The message as people see it. Wrappers such as disappearing and view once are already taken off.
pub(super) fn content(whole: &wa::Message) -> Content {
    let m = whole.get_base_message();
    if let Some(i) = m.image_message.as_option() {
        let view_once = i.view_once.unwrap_or(false);
        return Content::Image { file: image(i), caption: i.caption.clone(), view_once, compress: false };
    }
    if let Some(v) = m.video_message.as_option() {
        let (file, caption) = (video(v), v.caption.clone());
        return if v.gif_playback == Some(true) {
            Content::Gif { file, caption }
        } else {
            Content::Video { file, caption, view_once: v.view_once.unwrap_or(false), compress: false }
        };
    }
    if let Some(v) = m.ptv_message.as_option() {
        return Content::VideoNote { file: video(v) };
    }
    if let Some(a) = m.audio_message.as_option() {
        let waveform = encoded(a.waveform.as_ref());
        let file = media!(a, Facts { seconds: a.seconds, waveform, ..Facts::default() });
        return if a.ptt == Some(true) {
            Content::Voice { file, view_once: a.view_once.unwrap_or(false) }
        } else {
            Content::Audio { file }
        };
    }
    if let Some(d) = m.document_message.as_option() {
        let mut file = media!(d, Facts { thumbnail: encoded(d.jpeg_thumbnail.as_ref()), ..Facts::default() });
        file.name = d.file_name.clone().or_else(|| d.title.clone());
        return Content::Document { file, caption: d.caption.clone() };
    }
    if let Some(s) = m.sticker_message.as_option() {
        let animated = s.is_animated.unwrap_or(false);
        return Content::Sticker {
            file: media!(s, Facts { width: s.width, height: s.height, animated, ..Facts::default() }),
        };
    }
    if let Some(l) = m.location_message.as_option() {
        return Content::Location {
            latitude: l.degrees_latitude.unwrap_or_default(),
            longitude: l.degrees_longitude.unwrap_or_default(),
            name: l.name.clone(),
            address: l.address.clone(),
            url: l.url.clone(),
            picture: cover(l.jpeg_thumbnail.as_ref()),
        };
    }
    if let Some(l) = m.live_location_message.as_option() {
        return Content::LiveLocation {
            latitude: l.degrees_latitude.unwrap_or_default(),
            longitude: l.degrees_longitude.unwrap_or_default(),
            caption: l.caption.clone(),
            accuracy_meters: l.accuracy_in_meters,
            speed: l.speed_in_mps,
            heading: l.degrees_clockwise_from_magnetic_north,
            sequence: l.sequence_number.unwrap_or_default(),
            picture: cover(l.jpeg_thumbnail.as_ref()),
        };
    }
    if let Some(c) = m.contact_message.as_option() {
        return Content::Contacts { contacts: vec![contact(c)] };
    }
    if let Some(c) = m.contacts_array_message.as_option() {
        return Content::Contacts { contacts: c.contacts.iter().map(contact).collect() };
    }
    let polls = [&m.poll_creation_message, &m.poll_creation_message_v2, &m.poll_creation_message_v3];
    if let Some(p) = polls.into_iter().find_map(|p| p.as_option()) {
        return poll(p);
    }
    if let Some(e) = m.event_message.as_option() {
        let place = e.location.as_option().map(|l| Place {
            latitude: l.degrees_latitude.unwrap_or_default(),
            longitude: l.degrees_longitude.unwrap_or_default(),
            name: l.name.clone(),
            address: l.address.clone(),
        });
        return Content::Event {
            name: e.name.clone().unwrap_or_default(),
            starts_at: e.start_time.unwrap_or_default(),
            ends_at: e.end_time,
            description: e.description.clone(),
            place,
            join_link: e.join_link.clone(),
            extra_guests: e.extra_guests_allowed.unwrap_or(false),
        };
    }
    if let Some(i) = m.interactive_message.as_option() {
        return interactive(i);
    }
    if let Some(g) = m.group_invite_message.as_option() {
        return Content::GroupInvite {
            group: address(g.group_jid.as_ref()),
            code: g.invite_code.clone().unwrap_or_default(),
            name: g.group_name.clone().unwrap_or_default(),
            expires_at: g.invite_expiration,
            caption: g.caption.clone(),
        };
    }
    if m.request_phone_number_message.as_option().is_some() {
        return Content::PhoneRequest {};
    }
    if let Some(o) = m.order_message.as_option() {
        return Content::Order {
            order: o.order_id.clone().unwrap_or_default(),
            token: o.token.clone().unwrap_or_default(),
            title: o.order_title.clone(),
            text: o.message.clone(),
            items: o.item_count,
            total_1000: o.total_amount1000,
            currency: o.total_currency_code.clone(),
            seller: o.seller_jid.clone(),
        };
    }
    if let Some(p) = m.product_message.as_option() {
        let product = p.product.as_option().cloned().unwrap_or_default();
        return Content::Product {
            owner: address(p.business_owner_jid.as_ref()),
            product_id: product.product_id.unwrap_or_default(),
            title: product.title.unwrap_or_default(),
            description: product.description,
            currency: product.currency_code,
            price: product.price_amount1000.map(|p| p as f64 / 1000.0),
            url: product.url,
            file: product.product_image.as_option().map(image),
            text: p.body.clone(),
            footer: p.footer.clone(),
        };
    }
    if let Some(a) = m.album_message.as_option() {
        let count = a.expected_image_count.unwrap_or_default() + a.expected_video_count.unwrap_or_default();
        return Content::Other { kind: "album".into(), text: Some(format!("{count} photos and videos")) };
    }
    if let Some(x) = m.extended_text_message.as_option()
        && let Some(url) = x.matched_text.clone().filter(|_| x.title.is_some())
    {
        let picture = x.jpeg_thumbnail.as_ref().filter(|t| !t.is_empty()).map(|t| Media {
            facts: Some(Facts { thumbnail: Some(STANDARD.encode(t)), ..Facts::default() }),
            ..Media::default()
        });
        return Content::Link {
            url,
            text: x.text.clone(),
            title: x.title.clone(),
            description: x.description.clone(),
            picture,
        };
    }
    if let Some(r) = m.list_response_message.as_option() {
        let id = r.single_select_reply.as_option().and_then(|s| s.selected_row_id.clone());
        let text = r.title.clone().unwrap_or_default();
        return choice("list", id, text, r.description.clone());
    }
    if let Some(r) = m.buttons_response_message.as_option() {
        use part::buttons_response_message::Response::SelectedDisplayText;
        let text = match &r.response {
            Some(SelectedDisplayText(text)) => text.clone(),
            _ => String::new(),
        };
        return choice("buttons", r.selected_button_id.clone(), text, None);
    }
    if let Some(r) = m.template_button_reply_message.as_option() {
        let text = r.selected_display_text.clone().unwrap_or_default();
        return choice("template", r.selected_id.clone(), text, None);
    }
    if let Some(r) = m.interactive_response_message.as_option() {
        use part::interactive_response_message::InteractiveResponseMessage::NativeFlowResponseMessage;
        let params = match &r.interactive_response_message {
            Some(NativeFlowResponseMessage(flow)) => flow.params_json.clone().unwrap_or_default(),
            _ => String::new(),
        };
        let params: serde_json::Value = serde_json::from_str(&params).unwrap_or_default();
        let text = r.body.as_option().and_then(|b| b.text.clone()).unwrap_or_default();
        return choice("interactive", params["id"].as_str().map(str::to_owned), text, None);
    }
    match m.text_content() {
        Some(text) => Content::Text { text: text.into(), link_preview: false },
        None => Content::Other { kind: "unknown".into(), text: None },
    }
}

/// Messages that change an earlier one instead of being one: reactions, edits, deletions, votes and answers.
pub(super) fn change(whole: &wa::Message) -> Option<Change> {
    use part::protocol_message::Type;
    let m = whole.get_base_message();
    if let Some(r) = m.reaction_message.as_option() {
        let target = r.key.as_option()?.id.clone()?;
        return Some(Change::Reaction { target, emoji: r.text.clone().unwrap_or_default() });
    }
    if let Some(p) = m.protocol_message.as_option() {
        let target = p.key.as_option().and_then(|k| k.id.clone());
        return match p.r#type {
            Some(Type::REVOKE) => Some(Change::Revoke { target: target?, by_admin: false }),
            Some(Type::MESSAGE_EDIT) => {
                let content = content(p.edited_message.as_option()?);
                Some(Change::Edit { target: target?, content: Box::new(content) })
            }
            Some(Type::EPHEMERAL_SETTING) => {
                Some(Change::Timer { seconds: p.ephemeral_expiration.unwrap_or_default() })
            }
            // Settings and keys for the client itself.
            _ => Some(Change::Nothing),
        };
    }
    if let Some(p) = m.pin_in_chat_message.as_option() {
        let on = p.r#type == Some(part::pin_in_chat_message::Type::PIN_FOR_ALL);
        return Some(Change::Pin { target: p.key.as_option()?.id.clone()?, on });
    }
    let link =
        |m: &wa::Message| m.message_context_info.as_option().and_then(|c| c.message_association.clone().into_option());
    if let Some(link) = link(whole).or_else(|| link(m)) {
        use wa::message_association::AssociationType as Kind;
        match link.association_type {
            Some(Kind::HD_IMAGE_DUAL_UPLOAD | Kind::HD_VIDEO_DUAL_UPLOAD | Kind::ORIGINAL_IMAGE_DUAL_UPLOAD) => {
                let target = link.parent_message_key.as_option()?.id.clone()?;
                return Some(Change::Finer { target, content: Box::new(content(whole)) });
            }
            // The same video once more, in a form that fewer programs can play.
            Some(
                Kind::HEVC_VIDEO_DUAL_UPLOAD
                | Kind::AV1_VIDEO_DUAL_UPLOAD
                | Kind::STREAMED_HD_VIDEO_DUAL_UPLOAD
                | Kind::STREAMED_HEVC_VIDEO_DUAL_UPLOAD
                | Kind::ORIGINAL_VIDEO_DUAL_UPLOAD,
            ) => return Some(Change::Nothing),
            _ => {}
        }
    }
    if let Some(p) = m.poll_update_message.as_option() {
        let (key, vote) = (p.poll_creation_message_key.as_option()?, p.vote.as_option()?);
        return Some(Change::Vote {
            target: key.id.clone()?,
            sealed: vote.enc_payload.clone()?,
            nonce: vote.enc_iv.clone()?,
        });
    }
    if let Some(e) = m.enc_event_response_message.as_option() {
        return Some(Change::Answer {
            target: e.event_creation_message_key.as_option()?.id.clone()?,
            sealed: e.enc_payload.clone()?,
            nonce: e.enc_iv.clone()?,
        });
    }
    let empty = m.sender_key_distribution_message.as_option().is_some() && m.text_content().is_none();
    (empty && matches!(content(whole), Content::Other { .. })).then_some(Change::Nothing)
}

fn choice(from: &str, id: Option<String>, text: String, description: Option<String>) -> Content {
    let (id, description) = (id.unwrap_or_default(), description.filter(|d| !d.is_empty()));
    Content::Choice { id, text, description, from: from.into() }
}

/// The ad, the album and the forwarding around a message. Nothing when there is none of it.
pub(super) fn origin(whole: &wa::Message) -> Option<Origin> {
    let mut out = Origin::default();
    let fill = |to: &mut Map<String, Value>, fields: Value| {
        // Protobuf leaves unset what is empty, and so do we.
        let set = |v: &Value| !(v.is_null() || *v == json!("") || *v == json!(0));
        if let Value::Object(fields) = fields {
            to.extend(fields.into_iter().filter(|(_, v)| set(v)));
        }
    };
    if let Some(c) = whole.context_info() {
        if let Some(ad) = c.external_ad_reply.as_option() {
            fill(
                &mut out.referral,
                json!({
                    "ctwa_clid": ad.ctwa_clid, "source_url": ad.source_url, "source_id": ad.source_id, "ref": ad.r#ref,
                    "source_app": ad.source_app, "source_type": ad.source_type, "ad_title": ad.title, "ad_body": ad.body,
                    "media_type": ad.media_type.map(|t| format!("{t:?}")), "media_url": ad.media_url,
                    "thumbnail_url": ad.thumbnail_url, "original_image_url": ad.original_image_url,
                    "show_ad_attribution": ad.show_ad_attribution, "contains_auto_reply": ad.contains_auto_reply,
                    "automated_greeting_message_shown": ad.automated_greeting_message_shown,
                    "greeting_message_body": ad.greeting_message_body, "click_to_whatsapp_call": ad.click_to_whatsapp_call,
                    "ad_type": ad.ad_type.map(|t| format!("{t:?}")),
                }),
            );
        }
        let data = c.conversion_data.as_ref().filter(|d| !d.is_empty()).map(|d| STANDARD.encode(d));
        fill(
            &mut out.conversion,
            json!({
                "conversion_source": c.conversion_source, "conversion_data": data,
                "conversion_delay_seconds": c.conversion_delay_seconds,
                "entry_point_conversion_source": c.entry_point_conversion_source,
                "entry_point_conversion_app": c.entry_point_conversion_app,
                "entry_point_conversion_delay_seconds": c.entry_point_conversion_delay_seconds,
                "entry_point_conversion_external_source": c.entry_point_conversion_external_source,
                "entry_point_conversion_external_medium": c.entry_point_conversion_external_medium,
            }),
        );
        out.forwarded = c.is_forwarded.unwrap_or(false);
        out.forwarding_score = c.forwarding_score.filter(|n| *n > 0);
        out.expiration = c.expiration.filter(|n| *n > 0);
        out.quoted_body = c.quoted_message.as_option().and_then(|q| content(q).text().map(str::to_owned));
        out.replied_to_sender = c.participant.clone().filter(|_| c.stanza_id.is_some());
    }
    let about = whole.message_context_info.as_option().and_then(|c| c.message_association.as_option());
    if let Some(link) =
        about.filter(|a| a.association_type == Some(wa::message_association::AssociationType::MEDIA_ALBUM))
    {
        out.album_id = link.parent_message_key.as_option().and_then(|k| k.id.clone());
    }
    if let Some(a) = whole.get_base_message().album_message.as_option() {
        out.album = Some(AlbumSize {
            expected_image_count: a.expected_image_count.unwrap_or_default(),
            expected_video_count: a.expected_video_count.unwrap_or_default(),
        });
    }
    (out != Origin::default()).then_some(out)
}

pub(super) fn reply_to(whole: &wa::Message) -> (Option<String>, Vec<Address>) {
    let Some(context) = whole.context_info() else { return (None, Vec::new()) };
    (context.stanza_id.clone(), context.mentioned_jid.iter().cloned().map(Address).collect())
}

/// Fetches the file of a stored message from WhatsApp and decrypts it into `to`.
pub(super) async fn download(client: &Client, raw: &[u8], to: PathBuf) -> Result<(), ApiError> {
    let whole = wa::Message::decode_from_slice(raw).map_err(|e| ApiError::from(anyhow::anyhow!("{e}")))?;
    let m = whole.get_base_message();
    let none = || ApiError::new(404, "NO_FILE", "This message has no file.");
    let header = m.interactive_message.as_option().and_then(|i| i.header.as_option()).and_then(|h| h.media.as_ref());
    let file: &dyn Downloadable = if let Some(x) = m.image_message.as_option() {
        x
    } else if let Some(x) = m.video_message.as_option().or(m.ptv_message.as_option()) {
        x
    } else if let Some(x) = m.audio_message.as_option() {
        x
    } else if let Some(x) = m.document_message.as_option() {
        x
    } else if let Some(x) = m.sticker_message.as_option() {
        x
    } else {
        use part::interactive_message::header::Media as Inside;
        match header.ok_or_else(none)? {
            Inside::ImageMessage(x) => x.as_ref(),
            Inside::VideoMessage(x) => x.as_ref(),
            Inside::DocumentMessage(x) => x.as_ref(),
            _ => return Err(none()),
        }
    };
    let writer = std::fs::File::create(&to).map_err(|e| ApiError::from(anyhow::Error::from(e)))?;
    client.download_to_writer(file, writer, DownloadLimits::default()).await.map(drop).map_err(|e| {
        let text = format!("WhatsApp no longer has this file, or it could not be fetched: {e}");
        ApiError::new(502, "MEDIA_UNREACHABLE", text)
    })
}

/// What the answers to a poll or an event are encrypted with.
pub(super) fn secret(raw: &[u8]) -> Option<Vec<u8>> {
    wa::Message::decode_from_slice(raw).ok()?.message_context_info.as_option()?.message_secret.clone()
}

pub(super) async fn unseal(client: &Client, vote: Sealed) -> Option<Vec<String>> {
    use whatsapp_rust::wacore::event::decrypt_event_response_with_secret;
    use whatsapp_rust::wacore::poll::{PollVoteCiphertext, compute_option_hash};
    let kept = || secret(vote.raw.as_deref()?);
    let secret = vote.secret.as_ref().and_then(|s| hex::decode(s).ok()).or_else(kept)?;
    let own = || [client.pn(), client.lid()].into_iter().flatten().map(|j| j.to_non_ad()).collect();
    let authors: Vec<Jid> = match &vote.author {
        Some(author) => vec![author.parse().ok()?],
        None => own(),
    };
    let voter: Jid = vote.voter.parse().ok()?;
    if vote.is_event {
        // People have a phone number and a hidden id, and the answer may be sealed for either.
        let voters = both(client, &voter).await;
        for author in &authors {
            for (author, voter) in both(client, author).await.iter().flat_map(|a| voters.iter().map(move |v| (a, v))) {
                let sealed = (&vote.sealed, &vote.nonce);
                let opened =
                    decrypt_event_response_with_secret(sealed.0, sealed.1, &secret, &vote.message, author, voter);
                if let Ok(answer) = opened {
                    use part::event_response_message::EventResponseType as Kind;
                    let word = match answer.response {
                        Some(Kind::GOING) => "going",
                        Some(Kind::NOT_GOING) => "not_going",
                        Some(Kind::MAYBE) => "maybe",
                        _ => return None,
                    };
                    return Some(vec![word.into()]);
                }
            }
        }
        return None;
    }
    for author in &authors {
        let sealed = PollVoteCiphertext { enc_payload: &vote.sealed, enc_iv: &vote.nonce };
        if let Ok(picked) = client.polls().decrypt_vote_raw(sealed, &secret, &vote.message, author, &voter).await {
            let named = |option: &&String| picked.iter().any(|hash| hash.as_slice() == compute_option_hash(option));
            return Some(vote.options.iter().filter(named).cloned().collect());
        }
    }
    None
}

/// The address of a person as phone number and as hidden id, when both are known.
async fn both(client: &Client, jid: &Jid) -> Vec<String> {
    let mut all = vec![jid.to_non_ad().to_string()];
    if let Ok(Some(known)) = client.get_lid_pn_entry(jid).await {
        all.extend([format!("{}@s.whatsapp.net", known.phone_number), format!("{}@lid", known.lid)]);
    }
    all
}

/// A sent file with another caption, for an edit.
pub(super) fn with_caption(raw: &[u8], text: &str) -> Option<wa::Message> {
    let mut whole = wa::Message::decode_from_slice(raw).ok()?;
    whole.message_context_info = Default::default();
    if let Some(image) = whole.image_message.as_option_mut() {
        image.caption = Some(text.into());
    } else if let Some(video) = whole.video_message.as_option_mut() {
        video.caption = Some(text.into());
    } else {
        whole.document_message.as_option_mut()?.caption = Some(text.into());
    }
    Some(whole)
}
