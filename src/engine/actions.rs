//! Carries out the operations of `ops::whatsapp` on a linked device.

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use whatsapp_rust::Jid;
use whatsapp_rust::PinDuration;
use whatsapp_rust::features::*;
use whatsapp_rust::mex_operation;
use whatsapp_rust::prelude::*;
use whatsapp_rust::request::IqError;
use whatsapp_rust::types::presence::{ChatActivity, PresenceStatus};
use whatsapp_rust::wacore::iq::groups as wire;
use whatsapp_rust::wacore::iq::privacy::{PrivacyCategory, PrivacyValue};
use whatsapp_rust::wacore::stanza::business::{VerifiedLevel, VerifiedName};
use whatsapp_rust::wacore::types::group_call::CallLinkMedia;
use whatsapp_rust::wacore::types::message::AddressingMode;
use whatsapp_rust::wacore::types::message_ref::MessageRef;
use whatsapp_rust::wacore::types::spam_report::{SpamFlow, SpamReportRequest};
use whatsapp_rust::wacore_binary::JidExt;
use whatsapp_rust::waproto::codec::message_to_vec;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::core::ApiError;
use crate::ops::DONE;
use crate::ops::types::{self as t, Address, Key};
use crate::ops::whatsapp::{Action, ChannelDirectory, ChannelLiveFor, RawMessage};

type Answer = Result<Value, ApiError>;
type Fault = Box<dyn std::error::Error + Send + Sync>;

/// WhatsApp's refusals in words that say what to do next.
fn explain(error: &(dyn std::error::Error + 'static)) -> ApiError {
    let offline =
        || ApiError::new(409, "DEVICE_NOT_READY", "WhatsApp is disconnected. Try again when the device is online.");
    let mut cause = Some(error);
    while let Some(e) = cause {
        match e.downcast_ref::<IqError>() {
            Some(IqError::Timeout) => {
                return ApiError::new(504, "WA_NO_ANSWER", "WhatsApp did not answer in time. Try again.");
            }
            Some(IqError::NotConnected | IqError::Disconnected(_)) => return offline(),
            Some(IqError::ServerError { code, text, backoff, .. }) => {
                let wait = backoff.map(|s| format!(" Wait {s} seconds.")).unwrap_or_default();
                return match code {
                    401 | 403 => ApiError::new(
                        403,
                        "WA_FORBIDDEN",
                        format!("WhatsApp does not allow this number to do that ({text})."),
                    ),
                    404 | 410 => ApiError::new(404, "WA_NOT_FOUND", format!("WhatsApp does not know this ({text}).")),
                    406 => ApiError::new(
                        400,
                        "WA_NOT_ACCEPTABLE",
                        format!("WhatsApp refused a value in this request ({text})."),
                    ),
                    409 => ApiError::new(
                        409,
                        "WA_CONFLICT",
                        format!("WhatsApp says this was already done or changed ({text})."),
                    ),
                    419 | 429 => {
                        ApiError::new(429, "WA_RATE_LIMITED", format!("WhatsApp wants fewer requests ({text}).{wait}"))
                    }
                    code => {
                        ApiError::new(502, "WA_REFUSED", format!("WhatsApp refused this with code {code} ({text})."))
                    }
                };
            }
            _ => {}
        }
        cause = e.source();
    }
    let text = error.to_string();
    if text.contains("not connected") || text.contains("not logged in") {
        offline()
    } else {
        ApiError::new(502, "WA_REFUSED", text)
    }
}

fn failed(error: impl Into<Fault>) -> ApiError {
    explain(error.into().as_ref())
}

fn jid(text: &str) -> Result<Jid, ApiError> {
    text.parse().map_err(|_| ApiError::new(400, "INVALID_JID", format!("\"{text}\" is not a WhatsApp address.")))
}

fn jids(list: &[Address]) -> Result<Vec<Jid>, ApiError> {
    list.iter().map(|a| jid(&a.0)).collect()
}

fn answer<T: Serialize>(value: T) -> Answer {
    serde_json::to_value(value).map_err(|e| ApiError::from(anyhow::Error::from(e)))
}

fn text(jid: impl ToString) -> String {
    jid.to_string()
}

fn code_of(link: &str) -> &str {
    let last = link.trim().trim_end_matches('/').rsplit('/').next().unwrap_or_default();
    last.split('?').next().unwrap_or(last)
}

/// Our words for WhatsApp's.
const PRIVACY: [(t::PrivacyValue, &str); 9] = [
    (t::PrivacyValue::Everyone, "all"),
    (t::PrivacyValue::Contacts, "contacts"),
    (t::PrivacyValue::ContactsExcept, "contact_blacklist"),
    (t::PrivacyValue::ChosenContacts, "contact_allowlist"),
    (t::PrivacyValue::Nobody, "none"),
    (t::PrivacyValue::SameAsLastSeen, "match_last_seen"),
    (t::PrivacyValue::Known, "known"),
    (t::PrivacyValue::Off, "off"),
    (t::PrivacyValue::On, "on_standard"),
];

fn privacy_value(word: &str) -> Option<t::PrivacyValue> {
    PRIVACY.iter().find(|(_, w)| *w == word).map(|(value, _)| *value)
}

fn privacy_name(setting: t::PrivacySetting) -> &'static str {
    match setting {
        t::PrivacySetting::LastSeen => "last",
        t::PrivacySetting::Online => "online",
        t::PrivacySetting::Picture => "profile",
        t::PrivacySetting::About => "status",
        t::PrivacySetting::GroupAdd => "groupadd",
        t::PrivacySetting::ReadReceipts => "readreceipts",
        t::PrivacySetting::Calls => "calladd",
        t::PrivacySetting::Messages => "messages",
        t::PrivacySetting::Defense => "defense",
        t::PrivacySetting::Stickers => "stickers",
    }
}

fn price(p: &Price) -> t::Price {
    t::Price { amount_1000: p.amount_1000, currency: p.currency.clone() }
}

fn product(p: &Product) -> t::Product {
    let picture = |i: &ProductImage| i.original_image_url.clone().or_else(|| i.request_image_url.clone());
    t::Product {
        id: p.id.clone(),
        code: p.retailer_id.clone(),
        name: p.name.clone(),
        description: p.description.clone(),
        url: p.url.clone(),
        price: p.price.as_ref().map(price),
        sale_price: p.sale_price.as_ref().map(|s| price(&s.price)),
        in_stock: p.availability.as_ref().map(|a| matches!(a, ProductAvailability::InStock)),
        hidden: p.is_hidden.unwrap_or(false),
        pictures: p.images.iter().filter_map(picture).collect(),
    }
}

fn participant(p: &GroupParticipant) -> t::Participant {
    let role = match p.participant_type {
        wire::ParticipantType::Member => "member",
        wire::ParticipantType::Admin => "admin",
        wire::ParticipantType::SuperAdmin => "owner",
    };
    t::Participant {
        id: text(&p.jid),
        phone: p.phone_number.as_ref().map(text),
        lid: p.lid.as_ref().map(text),
        username: p.username.as_ref().map(text),
        role: role.into(),
    }
}

fn place(hierarchy: &GroupHierarchy) -> (Option<String>, bool) {
    match hierarchy {
        GroupHierarchy::Subgroup { parent, .. } => (Some(text(parent)), false),
        GroupHierarchy::Community => (None, true),
        _ => (None, false),
    }
}

fn overview(g: &GroupOverview) -> t::Group {
    let (community, is_community) = place(&g.hierarchy);
    t::Group {
        id: text(&g.id),
        name: g.subject.clone(),
        description: None,
        owner: None,
        created_at: None,
        participant_count: g.participant_count,
        participants: Vec::new(),
        settings: None,
        community,
        is_community,
        ..t::Group::default()
    }
}

fn group(g: &GroupMetadata) -> t::Group {
    let (community, is_community) = place(&g.hierarchy());
    t::Group {
        id: text(&g.id),
        name: g.subject.clone(),
        description: g.description.clone(),
        owner: g.creator_pn.as_ref().or(g.creator.as_ref()).map(text),
        created_at: g.creation_time,
        participant_count: Some(g.participants.len() as u32),
        participants: g.participants.iter().map(participant).collect(),
        settings: Some(t::GroupState {
            only_admins_send: g.is_announcement,
            only_admins_edit: g.is_locked,
            approve_members: g.membership_approval,
            members_can_add: g.member_add_mode.as_ref().map(|m| matches!(m, MemberAddMode::AllMemberAdd)),
            disappearing_seconds: g.ephemeral.as_ref().and_then(|e| e.expiration),
        }),
        community,
        is_community,
        named_at: g.subject_time,
        described_at: g.description_time,
        creator_country: g.creator_country_code.clone(),
        hides_numbers: matches!(g.addressing_mode, AddressingMode::Lid),
        is_announcement_group: g.is_default_sub_group,
        suspended: g.is_suspended,
    }
}

fn changes(list: Vec<wire::ParticipantChangeResponse>) -> Answer {
    let one = |c: wire::ParticipantChangeResponse| t::Change {
        id: text(c.phone_number.as_ref().unwrap_or(&c.jid)),
        ok: c.error.is_none() && c.status.as_deref().is_none_or(|s| s == "200"),
        error: c.error.or(c.status.filter(|s| s != "200")),
        invite_code: c.add_request.as_ref().map(|r| r.code.clone()),
        invite_expires_at: c.add_request.as_ref().map(|r| r.expiration),
    };
    answer(list.into_iter().map(one).collect::<Vec<_>>())
}

fn joined(result: JoinGroupResult) -> Answer {
    let (group, waiting) = match result {
        JoinGroupResult::Joined(g) => (g, false),
        JoinGroupResult::PendingApproval(g) => (g, true),
    };
    answer(t::Joined { group: text(group), waiting })
}

fn channel_message(m: &NewsletterMessage) -> t::ChannelMessage {
    t::ChannelMessage {
        id: m.message_id.as_ref().map(|id| text(id.as_str())),
        server_id: m.server_id,
        timestamp: m.timestamp,
        kind: format!("{:?}", m.message_type).to_lowercase(),
        text: m.message.as_ref().and_then(super::linked::readable),
        views: m.views_count,
        forwards: m.forwards_count,
        reactions: m.reactions.iter().map(|r| t::Count { name: r.code.clone(), count: r.count }).collect(),
    }
}

/// Browsing and searching are two questions with nearly the same answer.
async fn directory(client: &Client, a: ChannelDirectory) -> Answer {
    use whatsapp_rust::wacore::iq::mex_operations::{
        fetch_newsletter_directory_list as list, fetch_newsletter_directory_search_results as search,
    };
    let upper = |word: Value| word.as_str().unwrap_or_default().to_uppercase();
    let categories: Vec<String> = a.categories.iter().map(|c| upper(json!(c))).collect();
    let limit = a.limit.unwrap_or(50).clamp(1, 100);
    let words = a.query.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let (reply, field) = if let Some(words) = words {
        let input = json!({
            "search_text": words, "categories": categories, "limit": limit, "start_cursor": a.after,
        });
        let ask = mex_operation!(search).raw_request(json!({ "fetch_status_metadata": false, "input": input }));
        (client.mex().execute(ask).await, "xwa2_newsletters_directory_search")
    } else {
        let countries: Vec<String> = a.countries.iter().map(|c| c.to_uppercase()).collect();
        let filters = json!({ "categories": categories, "country_codes": countries });
        let input = json!({
            "view": upper(json!(a.view)), "filters": filters, "limit": limit, "start_cursor": a.after,
        });
        let ask = mex_operation!(list).raw_request(json!({ "fetch_status_metadata": false, "input": input }));
        (client.mex().execute(ask).await, "xwa2_newsletters_directory_list")
    };
    let reply = reply.map_err(failed)?.data.unwrap_or_default();
    let found = &reply[field];
    // Numbers come as text or as numbers, depending on the server that answers.
    let number = |v: &Value| v.as_u64().or_else(|| v.as_str().and_then(|t| t.parse().ok()));
    let channels = found["result"].as_array().into_iter().flatten().filter_map(|c| {
        let meta = &c["thread_metadata"];
        let own = |v: &Value| v.as_str().filter(|t| !t.is_empty()).map(str::to_owned);
        Some(t::Channel {
            id: own(&c["id"])?,
            name: own(&meta["name"]["text"]).unwrap_or_default(),
            description: own(&meta["description"]["text"]),
            followers: number(&meta["subscribers_count"]).unwrap_or(0),
            verified: meta["verification"].as_str().is_some_and(|v| v.eq_ignore_ascii_case("verified")),
            state: "active".into(),
            picture_url: own(&meta["picture"]["direct_path"]).map(|p| format!("https://pps.whatsapp.net{p}")),
            link: own(&meta["invite"]).map(|code| format!("https://whatsapp.com/channel/{code}")),
            role: None,
            created_at: number(&meta["creation_time"]),
            muted: None,
        })
    });
    let page = &found["page_info"];
    let more = page["hasNextPage"].as_bool().or_else(|| page["hasNextPage"].as_str().map(|t| t == "true"));
    let next = page["endCursor"].as_str().filter(|_| more.unwrap_or(false)).map(str::to_owned);
    answer(t::Directory { channels: channels.collect(), next })
}

fn channel(c: &NewsletterMetadata) -> t::Channel {
    let role = |r: &NewsletterRole| match r {
        NewsletterRole::Owner => "owner",
        NewsletterRole::Admin => "admin",
        NewsletterRole::Subscriber => "subscriber",
        _ => "guest",
    };
    t::Channel {
        id: text(&c.jid),
        name: c.name.clone(),
        description: c.description.clone(),
        followers: c.subscriber_count,
        verified: matches!(c.verification, NewsletterVerification::Verified),
        state: match &c.state {
            NewsletterState::Active => "active".into(),
            NewsletterState::Suspended => "suspended".into(),
            NewsletterState::Geosuspended => "geosuspended".into(),
            NewsletterState::Other(other) => other.to_lowercase(),
            _ => "unknown".into(),
        },
        picture_url: c.picture_url.clone(),
        link: c.invite_code.as_ref().map(|code| format!("https://whatsapp.com/channel/{code}")),
        role: c.role.as_ref().map(|r| role(r).into()),
        created_at: c.creation_time,
        muted: c.muted,
    }
}

async fn bytes(media: &t::Media) -> Result<Vec<u8>, ApiError> {
    let missing = || ApiError::new(400, "MEDIA_REQUIRED", "Send a picture.");
    let path = media.file.as_ref().ok_or_else(missing)?;
    tokio::fs::read(path).await.map_err(|e| anyhow::Error::from(e).into())
}

/// Runs `f` with the library's borrowed form of a message reference.
struct Target {
    chat: Jid,
    sender: Option<Jid>,
    key: Key,
}

impl Target {
    fn of(key: Key) -> Result<Self, ApiError> {
        let sender = key.sender.as_deref().map(jid).transpose()?;
        Ok(Self { chat: jid(&key.chat)?, sender, key })
    }

    fn get(&self) -> Result<MessageRef<'_>, ApiError> {
        let id = self.key.id.clone().try_into();
        let id = id.map_err(|_| ApiError::new(400, "INVALID_ID", "The message id is empty."))?;
        MessageRef::new(&self.chat, id, self.sender.as_ref(), self.key.from_me).map_err(failed)
    }
}

fn sent(result: SendResult) -> Answer {
    answer(t::Sent { id: text(result.message_id.as_str()) })
}

/// The secret of a poll or an event, and who made it.
fn opened(client: &Client, question: t::Question) -> Result<(Key, Vec<u8>, Jid), ApiError> {
    let none =
        || ApiError::new(422, "SECRET_MISSING", "WhatsApp did not pass on what is needed to answer this message.");
    let own = question.secret.as_deref().and_then(|s| hex::decode(s).ok());
    let secret = own.or_else(|| super::read::secret(question.raw.as_deref()?)).ok_or_else(none)?;
    let author = match question.key.sender.as_deref().filter(|_| !question.key.from_me) {
        Some(sender) => jid(sender)?.to_non_ad(),
        None => client.pn().ok_or_else(none)?.to_non_ad(),
    };
    Ok((question.key, secret, author))
}

async fn answer_event(client: &Arc<Client>, key: Key, secret: &[u8], author: &Jid, going: t::Going) -> Answer {
    use wa::message::event_response_message::EventResponseType as Kind;
    use whatsapp_rust::wacore::event::encrypt_event_response_with_secret;
    let none = || ApiError::new(409, "NOT_LINKED", "This device is not linked to a number.");
    // Whoever is known by a hidden id is answered with ours.
    let own = if author.is_lid() { client.lid().or_else(|| client.pn()) } else { client.pn() };
    let own = own.ok_or_else(none)?.to_non_ad();
    let mut response = wa::message::EventResponseMessage::default();
    response.response = Some(match going {
        t::Going::Going => Kind::GOING,
        t::Going::NotGoing => Kind::NOT_GOING,
        t::Going::Maybe => Kind::MAYBE,
    });
    response.timestamp_ms = Some(crate::core::now() * 1000);
    let (payload, nonce) =
        encrypt_event_response_with_secret(&response, secret, &key.id, &author.to_string(), &own.to_string())
            .map_err(failed)?;
    let chat = jid(&key.chat)?;
    let mut to = wa::MessageKey::default();
    (to.remote_jid, to.from_me, to.id) = (Some(key.chat.clone()), Some(key.from_me), Some(key.id));
    to.participant = chat.is_group().then(|| author.to_string());
    let mut sealed = wa::message::EncEventResponseMessage::default();
    sealed.event_creation_message_key = MessageField::some(to);
    (sealed.enc_payload, sealed.enc_iv) = (Some(payload), Some(nonce.to_vec()));
    let mut message = wa::Message::default();
    message.enc_event_response_message = MessageField::some(sealed);
    sent(client.send_message(chat, message).await.map_err(failed)?)
}

async fn picture(client: &Arc<Client>, target: ProfilePictureTarget<'_>, small: bool) -> Answer {
    let size = if small { ProfilePictureType::Preview } else { ProfilePictureType::Full };
    let found = client.pictures().lookup(ProfilePictureRequest::new(target, size)).await.map_err(failed)?;
    answer(match found {
        ProfilePictureLookup::Found(p) => t::Picture { url: Some(p.url), id: Some(p.id) },
        _ => t::Picture { url: None, id: None },
    })
}

async fn group_settings(client: &Arc<Client>, s: crate::ops::whatsapp::GroupSettings) -> Answer {
    let (groups, id) = (client.groups(), jid(&s.group.0)?);
    if let Some(on) = s.only_admins_send {
        groups.set_announce(&id, on).await.map_err(failed)?;
    }
    if let Some(on) = s.only_admins_edit {
        groups.set_locked(&id, on).await.map_err(failed)?;
    }
    if let Some(on) = s.approve_members {
        let mode = if on { MembershipApprovalMode::On } else { MembershipApprovalMode::Off };
        groups.set_membership_approval(&id, mode).await.map_err(failed)?;
    }
    if let Some(on) = s.members_can_add {
        let mode = if on { MemberAddMode::AllMemberAdd } else { MemberAddMode::AdminAdd };
        groups.set_member_add_mode(&id, mode).await.map_err(failed)?;
    }
    if let Some(on) = s.members_can_share_link {
        let mode = if on { MemberLinkMode::AllMemberLink } else { MemberLinkMode::AdminLink };
        groups.set_member_link_mode(&id, mode).await.map_err(failed)?;
    }
    if let Some(on) = s.share_history {
        groups.set_group_history(&id, on).await.map_err(failed)?;
    }
    if let Some(on) = s.block_frequently_forwarded {
        groups.set_no_frequently_forwarded(&id, on).await.map_err(failed)?;
    }
    if let Some(on) = s.admin_reports {
        groups.set_allow_admin_reports(&id, on).await.map_err(failed)?;
    }
    if let Some(on) = s.limit_sharing {
        groups.set_limit_sharing(&id, on).await.map_err(failed)?;
    }
    if let Some(seconds) = s.disappearing_seconds {
        groups.set_ephemeral(&id, seconds).await.map_err(failed)?;
    }
    answer(DONE)
}

pub async fn run(client: &Arc<Client>, action: Action) -> Answer {
    use Action as A;
    let groups = client.groups();
    let communities = client.community();
    let channels = client.newsletter();
    let chats = client.chat_actions();
    let done = |()| answer(DONE);
    // One future for each. Together in one they made the compiler work for minutes.
    let work: Pin<Box<dyn Future<Output = Answer> + Send + '_>> = match action {
        A::GroupList(a) => Box::pin(async move {
            let list = groups.list_participating().await.map_err(failed)?;
            let mut all: Vec<_> = list.iter().map(overview).collect();
            if a.details {
                // One question for all of them. What WhatsApp holds back stays as short as it was.
                let ids: Vec<_> = list.iter().map(|g| g.id.clone()).collect();
                for found in groups.fetch_metadata_batch(&ids).await.map_err(failed)? {
                    if let GroupMetadataResult::Found(full) = found
                        && let Some(place) = ids.iter().position(|id| *id == full.id)
                    {
                        all[place] = group(&full);
                    }
                }
            }
            answer(all)
        }),
        A::GroupCreate(a) => Box::pin(async move {
            let people = jids(&a.participants)?.into_iter().map(wire::GroupParticipantOptions::new).collect();
            let mut options = wire::GroupCreateOptions::new(a.name).with_participants(people);
            options.ephemeral_expiration = a.disappearing_seconds;
            options.linked_parent = a.community.map(|c| jid(&c.0)).transpose()?;
            options.description = a.description.map(wire::GroupDescription::new).transpose().map_err(failed)?;
            answer(group(&groups.create_group(options).await.map_err(failed)?.metadata))
        }),
        A::GroupGet(a) => {
            Box::pin(async move { answer(group(&groups.fetch_metadata(&jid(&a.group.0)?).await.map_err(failed)?)) })
        }
        A::GroupPreview(a) => {
            Box::pin(async move { answer(group(&groups.get_invite_info(code_of(&a.invite)).await.map_err(failed)?)) })
        }
        A::GroupJoin(a) => {
            Box::pin(async move { joined(groups.join_with_invite_code(code_of(&a.invite)).await.map_err(failed)?) })
        }
        A::GroupJoinPrivate(a) => Box::pin(async move {
            let (group, admin) = (jid(&a.group.0)?, jid(&a.admin.0)?);
            joined(groups.join_with_invite_v4(group, &a.code, a.expires_at, admin).await.map_err(failed)?)
        }),
        A::GroupLeave(a) => {
            Box::pin(async move { groups.leave(jid(&a.group.0)?).await.map_err(failed).and_then(done) })
        }
        A::GroupRename(a) => Box::pin(async move {
            let name = wire::GroupSubject::new(a.name).map_err(failed)?;
            groups.set_subject(jid(&a.group.0)?, name).await.map_err(failed).and_then(done)
        }),
        A::GroupDescribe(a) => Box::pin(async move {
            let description = Some(a.description).filter(|d| !d.is_empty());
            let description = description.map(wire::GroupDescription::new).transpose().map_err(failed)?;
            let group = jid(&a.group.0)?;
            groups
                .set_description(group, description, PreviousDescription::Resolve)
                .await
                .map_err(failed)
                .and_then(done)
        }),
        A::GroupPicture(a) => Box::pin(async move {
            let group = jid(&a.group.0)?;
            let target =
                if a.community { ProfilePictureTarget::Community(&group) } else { ProfilePictureTarget::Group(&group) };
            picture(client, target, a.small).await
        }),
        A::GroupSetPicture(a) => Box::pin(async move {
            groups.set_profile_picture(jid(&a.group.0)?, bytes(&a.picture).await?).await.map_err(failed)?;
            answer(DONE)
        }),
        A::GroupRemovePicture(a) => Box::pin(async move {
            groups.remove_profile_picture(jid(&a.group.0)?).await.map_err(failed)?;
            answer(DONE)
        }),
        A::GroupAdd(a) => Box::pin(async move {
            changes(groups.add_participants(jid(&a.group.0)?, &jids(&a.participants)?).await.map_err(failed)?)
        }),
        A::GroupRemove(a) => Box::pin(async move {
            changes(groups.remove_participants(jid(&a.group.0)?, &jids(&a.participants)?).await.map_err(failed)?)
        }),
        A::GroupPromote(a) => Box::pin(async move {
            changes(groups.promote_participants(jid(&a.group.0)?, &jids(&a.participants)?).await.map_err(failed)?)
        }),
        A::GroupDemote(a) => Box::pin(async move {
            changes(groups.demote_participants(jid(&a.group.0)?, &jids(&a.participants)?).await.map_err(failed)?)
        }),
        A::GroupRequests(a) => Box::pin(async move {
            let list = groups.get_membership_requests(jid(&a.group.0)?).await.map_err(failed)?;
            answer(
                list.iter()
                    .map(|r| t::JoinRequest { id: text(&r.jid), requested_at: r.request_time })
                    .collect::<Vec<_>>(),
            )
        }),
        A::GroupApprove(a) => Box::pin(async move {
            let people = jids(&a.participants)?;
            changes(groups.approve_membership_requests(jid(&a.group.0)?, &people).await.map_err(failed)?)
        }),
        A::GroupReject(a) => Box::pin(async move {
            let people = jids(&a.participants)?;
            changes(groups.reject_membership_requests(jid(&a.group.0)?, &people).await.map_err(failed)?)
        }),
        A::GroupInvite(a) => Box::pin(async move {
            answer(t::Invite { link: groups.get_invite_link(jid(&a.group.0)?, false).await.map_err(failed)? })
        }),
        A::GroupResetInvite(a) => Box::pin(async move {
            answer(t::Invite { link: groups.get_invite_link(jid(&a.group.0)?, true).await.map_err(failed)? })
        }),
        A::GroupSettings(a) => Box::pin(async move { group_settings(client, a).await }),
        A::GroupMemberLabel(a) => Box::pin(async move {
            groups.update_member_label(jid(&a.group.0)?, a.label).await.map_err(failed).and_then(done)
        }),
        A::GroupReports(a) => Box::pin(async move {
            let found = groups.get_reported_messages(jid(&a.group.0)?).await.map_err(failed)?;
            let list = found.reports.iter().map(|r| t::Report {
                message_id: r.message_id.clone(),
                reporters: r.reporters.iter().map(|p| text(&p.jid)).collect(),
            });
            answer(list.collect::<Vec<_>>())
        }),
        A::GroupReport(a) => Box::pin(async move {
            groups.report_messages_to_admins(jid(&a.group.0)?, &a.message_ids).await.map_err(failed).and_then(done)
        }),

        A::CommunityList(_) => Box::pin(async move {
            answer(communities.list_participating().await.map_err(failed)?.iter().map(overview).collect::<Vec<_>>())
        }),
        A::CommunityCreate(a) => Box::pin(async move {
            let mut options = CreateCommunityOptions::new(a.name).map_err(failed)?;
            options.description = a.description.map(wire::GroupDescription::new).transpose().map_err(failed)?;
            options.closed = a.approve_members;
            options.allow_non_admin_sub_group_creation = a.members_can_add_groups;
            answer(group(&communities.create(options).await.map_err(failed)?.metadata))
        }),
        A::CommunityClose(a) => {
            Box::pin(async move { communities.deactivate(jid(&a.community.0)?).await.map_err(failed).and_then(done) })
        }
        A::CommunityGroups(a) => Box::pin(async move {
            let list = communities.get_subgroups(&jid(&a.community.0)?).await.map_err(failed)?;
            let one = |g: &CommunitySubgroup| t::Group {
                id: text(&g.id),
                name: Some(g.subject.clone()),
                description: None,
                owner: g.owner.as_ref().map(text),
                created_at: g.creation,
                participant_count: g.participant_count,
                community: Some(a.community.0.clone()),
                ..t::Group::default()
            };
            answer(list.iter().map(one).collect::<Vec<_>>())
        }),
        A::CommunityLink(a) => Box::pin(async move {
            let r = communities.link_subgroups(jid(&a.community.0)?, &jids(&a.groups)?).await.map_err(failed)?;
            let failed = r.failed_groups.iter().map(|f| text(&f.jid)).collect();
            answer(t::Linked { groups: r.linked_jids.iter().map(text).collect(), failed })
        }),
        A::CommunityUnlink(a) => Box::pin(async move {
            let list = jids(&a.groups)?;
            let r =
                communities.unlink_subgroups(jid(&a.community.0)?, &list, a.remove_orphans).await.map_err(failed)?;
            let failed = r.failed_groups.iter().map(|f| text(&f.jid)).collect();
            answer(t::Linked { groups: r.unlinked_jids.iter().map(text).collect(), failed })
        }),
        A::CommunityJoinGroup(a) => Box::pin(async move {
            let (community, sub) = (jid(&a.community.0)?, jid(&a.group.0)?);
            answer(group(&communities.join_subgroup(community, sub).await.map_err(failed)?))
        }),
        A::CommunityParticipants(a) => Box::pin(async move {
            let list = communities.get_linked_groups_participants(jid(&a.community.0)?).await.map_err(failed)?;
            answer(list.iter().map(participant).collect::<Vec<_>>())
        }),
        A::CommunityRemove(a) => Box::pin(async move {
            let people = jids(&a.participants)?;
            changes(communities.remove_participants(jid(&a.community.0)?, &people).await.map_err(failed)?)
        }),

        A::ContactCheck(a) => Box::pin(async move {
            if a.phones.len() > 500 {
                return Err(ApiError::new(400, "VALIDATION_ERROR", "phones: at most 500 numbers at a time."));
            }
            let list = client.contacts().is_on_whatsapp(&jids(&a.phones)?).await.map_err(failed)?;
            let one = |c: &IsOnWhatsAppResult| t::Checked {
                id: text(&c.jid),
                on_whatsapp: c.is_registered,
                lid: c.lid.as_ref().map(text),
                phone: c.pn_jid.as_ref().map(text),
                is_business: c.is_business,
                business_name: c.verified_name.as_ref().and_then(|v| v.name.clone()),
                verified_level: c.verified_name.as_ref().and_then(verified),
                username: c.username.as_ref().map(text),
            };
            answer(list.iter().map(one).collect::<Vec<_>>())
        }),
        A::ContactInfo(a) => Box::pin(async move {
            let found = client.contacts().get_user_info(&[jid(&a.contact.0)?]).await.map_err(failed)?;
            let person = found.into_values().next();
            let p = person
                .ok_or_else(|| ApiError::new(404, "NOT_ON_WHATSAPP", format!("{} is not on WhatsApp.", a.contact)))?;
            answer(t::Person {
                id: text(&p.jid),
                phone: p.pn_jid.as_ref().map(text),
                lid: p.lid.as_ref().map(text),
                username: p.username.as_ref().map(text),
                about: p.status,
                picture_id: p.picture_id,
                is_business: p.is_business,
                verified_level: p.verified_name.as_ref().and_then(verified),
                business_name: p.verified_name.and_then(|v| v.name),
                devices: p.devices.len() as u32,
                device_numbers: p.devices.clone(),
            })
        }),
        A::ContactPicture(a) => {
            Box::pin(async move { picture(client, ProfilePictureTarget::Contact(&jid(&a.contact.0)?), a.small).await })
        }
        A::ContactSave(a) => Box::pin(async move {
            chats
                .save_contact(&jid(&a.contact.0)?, Some(a.name), a.first_name, a.on_phone)
                .await
                .map_err(failed)
                .and_then(done)
        }),
        A::ContactRemove(a) => {
            Box::pin(async move { chats.remove_contact(&jid(&a.contact.0)?).await.map_err(failed).and_then(done) })
        }
        A::ContactByUsername(a) => Box::pin(async move {
            let name = a.username.trim_start_matches('@');
            let mut found = t::Found { found: false, needs_key: false, id: None, phone: None, is_business: false };
            match client.contacts().find_by_username(name, a.key.as_deref()).await.map_err(failed)? {
                UsernameLookup::KeyRequired { .. } => found.needs_key = true,
                UsernameLookup::Found(user) => {
                    found.found = true;
                    found.id = Some(text(&user.jid));
                    found.phone = user.pn_jid.as_ref().map(text);
                    found.is_business = user.is_business;
                }
                _ => {}
            }
            answer(found)
        }),
        A::ContactBlocked(_) => Box::pin(async move {
            let list = client.blocking().get_blocklist().await.map_err(failed)?;
            answer(list.iter().map(|b| t::Blocked { id: text(&b.jid), blocked_at: b.timestamp }).collect::<Vec<_>>())
        }),
        A::ContactBlock(a) => {
            Box::pin(async move { client.blocking().block(&jid(&a.contact.0)?).await.map_err(failed).and_then(done) })
        }
        A::ContactUnblock(a) => {
            Box::pin(async move { client.blocking().unblock(&jid(&a.contact.0)?).await.map_err(failed).and_then(done) })
        }
        A::ReportSpam(a) => Box::pin(async move {
            let request = SpamReportRequest {
                message_id: a.id,
                message_timestamp: u64::try_from(a.at).unwrap_or_default(),
                from_jid: Some(jid(&a.contact)?),
                spam_flow: SpamFlow::ContactInfo,
                raw_message: a.raw,
                ..SpamReportRequest::default()
            };
            client.send_spam_report(request).await.map_err(failed)?;
            answer(DONE)
        }),
        A::ContactWatch(a) => {
            Box::pin(
                async move { client.presence().subscribe(jid(&a.contact.0)?).await.map_err(failed).and_then(done) },
            )
        }
        A::ContactUnwatch(a) => {
            Box::pin(
                async move { client.presence().unsubscribe(&jid(&a.contact.0)?).await.map_err(failed).and_then(done) },
            )
        }
        A::ContactMuteStatus(a) => Box::pin(async move {
            chats.set_user_status_mute(&jid(&a.contact.0)?, true).await.map_err(failed).and_then(done)
        }),
        A::ContactUnmuteStatus(a) => Box::pin(async move {
            chats.set_user_status_mute(&jid(&a.contact.0)?, false).await.map_err(failed).and_then(done)
        }),

        A::ProfileSetName(a) => Box::pin(async move {
            // The name is saved here even when the other devices learn it later.
            let _ = client.profile().set_push_name(&a.name).await.map_err(failed)?;
            answer(DONE)
        }),
        A::ProfileSetAbout(a) => {
            Box::pin(async move { client.profile().set_status_text(&a.about).await.map_err(failed).and_then(done) })
        }
        A::ProfileSetNote(a) => Box::pin(async move {
            let end = a
                .ends_after_seconds
                .map_or(TextStatusExpiry::Never, |s| TextStatusExpiry::After(Duration::from_secs(s)));
            client.profile().set_text_status(&a.text, a.emoji.as_deref(), end).await.map_err(failed).and_then(done)
        }),
        A::ProfileRemoveNote(_) => {
            Box::pin(async move { client.profile().clear_text_status().await.map_err(failed).and_then(done) })
        }
        A::ProfileSetPicture(a) => Box::pin(async move {
            client.profile().set_profile_picture(bytes(&a.picture).await?).await.map_err(failed)?;
            answer(DONE)
        }),
        A::ProfileRemovePicture(_) => Box::pin(async move {
            client.profile().remove_profile_picture().await.map_err(failed)?;
            answer(DONE)
        }),
        A::ProfilePresence(a) => Box::pin(async move {
            let status = match a.presence {
                t::Presence::Online => PresenceStatus::Available,
                t::Presence::Offline => PresenceStatus::Unavailable,
            };
            client.presence().set(status).await.map_err(failed).and_then(done)
        }),

        A::ChannelList(_) => Box::pin(async move {
            answer(channels.list_subscribed().await.map_err(failed)?.iter().map(channel).collect::<Vec<_>>())
        }),
        A::ChannelCreate(a) => Box::pin(async move {
            answer(channel(&channels.create(&a.name, a.description.as_deref()).await.map_err(failed)?))
        }),
        A::ChannelGet(a) => {
            Box::pin(async move { answer(channel(&channels.get_metadata(&jid(&a.channel.0)?).await.map_err(failed)?)) })
        }
        A::ChannelPreview(a) => Box::pin(async move {
            answer(channel(&channels.get_metadata_by_invite(code_of(&a.invite)).await.map_err(failed)?))
        }),
        A::ChannelUpdate(a) => Box::pin(async move {
            let id = jid(&a.channel.0)?;
            answer(channel(&channels.update(&id, a.name.as_deref(), a.description.as_deref()).await.map_err(failed)?))
        }),
        A::ChannelDelete(a) => {
            Box::pin(async move { channels.delete(&jid(&a.channel.0)?).await.map_err(failed).and_then(done) })
        }
        A::ChannelSetPicture(a) => Box::pin(async move {
            let data = bytes(&a.picture).await?;
            answer(channel(&channels.set_picture(&jid(&a.channel.0)?, &data).await.map_err(failed)?))
        }),
        A::ChannelRemovePicture(a) => {
            Box::pin(
                async move { answer(channel(&channels.remove_picture(&jid(&a.channel.0)?).await.map_err(failed)?)) },
            )
        }
        A::ChannelFollow(a) => {
            Box::pin(async move { answer(channel(&channels.join(&jid(&a.channel.0)?).await.map_err(failed)?)) })
        }
        A::ChannelUnfollow(a) => {
            Box::pin(async move { channels.leave(&jid(&a.channel.0)?).await.map_err(failed).and_then(done) })
        }
        A::ChannelMute(a) => Box::pin(async move {
            channels.set_follower_mute(&jid(&a.channel.0)?, true).await.map_err(failed).and_then(done)
        }),
        A::ChannelUnmute(a) => Box::pin(async move {
            channels.set_follower_mute(&jid(&a.channel.0)?, false).await.map_err(failed).and_then(done)
        }),
        A::ChannelMessages(a) => Box::pin(async move {
            let count = a.limit.unwrap_or(50).clamp(1, 100);
            let list = channels.get_messages(jid(&a.channel.0)?, count, a.before).await.map_err(failed)?;
            answer(list.iter().map(channel_message).collect::<Vec<_>>())
        }),
        A::ChannelRaw(a) => Box::pin(async move {
            let none = || ApiError::new(404, "MESSAGE_NOT_FOUND", "This channel has no such message.");
            let list = channels.get_messages(jid(&a.channel.0)?, 1, Some(a.server_id + 1)).await.map_err(failed)?;
            let found = list.iter().find(|m| m.server_id == a.server_id).ok_or_else(none)?;
            let body = found.message.as_ref().ok_or_else(none)?;
            let content = super::read::content(body);
            let file = content.file();
            answer(RawMessage {
                id: found.message_id.as_ref().map(|id| text(id.as_str())),
                kind: content.kind().into(),
                name: file.and_then(|f| f.name.clone()),
                mime: file.and_then(|f| f.mime.clone()),
                raw: message_to_vec(body),
            })
        }),
        A::ChannelCounts(a) => Box::pin(async move {
            let list = super::channel::counts(client, &jid(&a.channel.0)?, &a).await.map_err(failed)?;
            answer(list)
        }),
        A::ChannelDirectory(a) => Box::pin(async move { directory(client, a).await }),
        A::ChannelReact(a) => Box::pin(async move {
            channels.send_reaction_raw(&jid(&a.channel.0)?, a.server_id, &a.emoji).await.map_err(failed)?;
            answer(DONE)
        }),
        A::ChannelLive(a) => Box::pin(async move {
            let seconds = channels.subscribe_live_updates(jid(&a.channel.0)?).await.map_err(failed)?;
            answer(ChannelLiveFor { seconds })
        }),
        A::ChannelFollowers(a) => Box::pin(async move {
            let count = a.limit.unwrap_or(100).clamp(1, 1000);
            let list = channels.get_followers(&jid(&a.channel.0)?, count).await.map_err(failed)?;
            let one = |f: &NewsletterFollower| t::Follower {
                id: text(f.phone_jid.as_ref().unwrap_or(&f.jid)),
                name: f.display_name.clone(),
                role: f.role.as_ref().map(|r| format!("{r:?}").to_lowercase()),
            };
            answer(list.iter().map(one).collect::<Vec<_>>())
        }),
        A::ChannelTransfer(a) => Box::pin(async move {
            channels.change_owner(&jid(&a.channel.0)?, &jid(&a.user.0)?).await.map_err(failed).and_then(done)
        }),
        A::ChannelDemote(a) => Box::pin(async move {
            channels.demote_admin(&jid(&a.channel.0)?, &jid(&a.user.0)?).await.map_err(failed).and_then(done)
        }),

        A::LabelList(_) => Box::pin(async move {
            let view = client.labels().view().await.map_err(failed)?;
            let one = |l: &ChatLabel| t::Label {
                id: l.id.clone(),
                name: l.name.clone(),
                color: l.color,
                chats: view.memberships.iter().filter(|m| m.label_id == l.id).map(|m| text(&m.chat_jid)).collect(),
            };
            answer(view.labels.iter().map(one).collect::<Vec<_>>())
        }),
        A::LabelSave(a) => Box::pin(async move {
            client.labels().create_label(&a.label, &a.name, a.color).await.map_err(failed).and_then(done)
        }),
        A::LabelDelete(a) => {
            Box::pin(async move { client.labels().delete_label(&a.label).await.map_err(failed).and_then(done) })
        }
        A::LabelAdd(a) => Box::pin(async move {
            client.labels().add_chat_label(&a.label, &jid(&a.chat.0)?).await.map_err(failed).and_then(done)
        }),
        A::LabelTake(a) => Box::pin(async move {
            client.labels().remove_chat_label(&a.label, &jid(&a.chat.0)?).await.map_err(failed).and_then(done)
        }),
        A::QuickReplySave(a) => Box::pin(async move {
            let replies = client.quick_replies();
            replies.set_quick_reply(&a.id, &a.shortcut, &a.message, a.keywords, 0).await.map_err(failed).and_then(done)
        }),
        A::QuickReplyDelete(a) => {
            Box::pin(
                async move { client.quick_replies().delete_quick_reply(&a.id).await.map_err(failed).and_then(done) },
            )
        }

        A::ChatTyping(a) => Box::pin(async move {
            let state = match a.state {
                t::Typing::Typing => ChatActivity::Typing,
                t::Typing::Recording => ChatActivity::RecordingAudio,
                t::Typing::Stopped => ChatActivity::Idle,
            };
            client.chatstate().send(&jid(&a.chat.0)?, state).await.map_err(failed).and_then(done)
        }),
        A::ChatArchive(a) => {
            Box::pin(async move { chats.archive_chat(&jid(&a.chat.0)?, None).await.map_err(failed).and_then(done) })
        }
        A::ChatUnarchive(a) => {
            Box::pin(async move { chats.unarchive_chat(&jid(&a.chat.0)?, None).await.map_err(failed).and_then(done) })
        }
        A::ChatPin(a) => Box::pin(async move { chats.pin_chat(&jid(&a.chat.0)?).await.map_err(failed).and_then(done) }),
        A::ChatUnpin(a) => {
            Box::pin(async move { chats.unpin_chat(&jid(&a.chat.0)?).await.map_err(failed).and_then(done) })
        }
        A::ChatMute(a) => Box::pin(async move {
            let chat = jid(&a.chat.0)?;
            let result = match a.seconds {
                Some(s) => chats.mute_chat_until(&chat, (crate::core::now() + i64::from(s)) * 1000).await,
                None => chats.mute_chat(&chat).await,
            };
            result.map_err(failed).and_then(done)
        }),
        A::ChatUnmute(a) => {
            Box::pin(async move { chats.unmute_chat(&jid(&a.chat.0)?).await.map_err(failed).and_then(done) })
        }
        A::ChatLock(a) => {
            Box::pin(async move { chats.lock_chat(&jid(&a.chat.0)?).await.map_err(failed).and_then(done) })
        }
        A::ChatUnlock(a) => {
            Box::pin(async move { chats.unlock_chat(&jid(&a.chat.0)?).await.map_err(failed).and_then(done) })
        }
        A::ChatUnread(a) => Box::pin(async move {
            chats.mark_chat_as_read(&jid(&a.chat.0)?, false, None).await.map_err(failed).and_then(done)
        }),
        A::ChatClear(a) => Box::pin(async move {
            let starred = if a.keep_starred { StarredMessages::Keep } else { StarredMessages::Delete };
            let media = if a.keep_media { MediaDeletion::Keep } else { MediaDeletion::Delete };
            let options = ClearChatOptions::default().with_starred_messages(starred).with_media(media);
            chats.clear_chat_with_options(&jid(&a.chat.0)?, options, None).await.map_err(failed).and_then(done)
        }),
        A::ChatDelete(a) => Box::pin(async move {
            chats.delete_chat(&jid(&a.chat.0)?, !a.keep_media, None).await.map_err(failed).and_then(done)
        }),
        A::ChatDisappearing(a) => Box::pin(async move {
            let chat = jid(&a.chat.0)?;
            if chat.is_group() {
                return groups.set_ephemeral(chat, a.seconds).await.map_err(failed).and_then(done);
            }
            client.set_chat_disappearing_timer(chat, a.seconds).await.map_err(failed)?;
            answer(DONE)
        }),

        A::Edit(a) => Box::pin(async move {
            let target = Target::of(a.key)?;
            // A file keeps everything and gets a new caption. Anything else is text.
            let file = a.raw.as_deref().and_then(|raw| super::read::with_caption(raw, &a.text));
            let body = file.unwrap_or_else(|| {
                let mut body = wa::Message::default();
                body.conversation = Some(a.text);
                body
            });
            sent(client.edit_message(EditRequest::new(target.get()?, body)).await.map_err(failed)?)
        }),
        A::Revoke(a) => {
            Box::pin(async move { sent(client.revoke_message(&Target::of(a.key)?.get()?).await.map_err(failed)?) })
        }
        A::DeleteForMe(a) => Box::pin(async move {
            let target = Target::of(a.key)?;
            chats
                .delete_message_for_me(&target.get()?, !a.keep_media, Some(a.sent_at))
                .await
                .map_err(failed)
                .and_then(done)
        }),
        A::React(a) => {
            Box::pin(
                async move { sent(client.send_reaction(&Target::of(a.key)?.get()?, &a.emoji).await.map_err(failed)?) },
            )
        }
        A::Vote(a) => Box::pin(async move {
            let (key, secret, author) = opened(client, a.question)?;
            let result = client.polls().vote_raw(jid(&key.chat)?, &key.id, &author, &secret, &a.options).await;
            sent(result.map_err(failed)?)
        }),
        A::AnswerEvent(a) => Box::pin(async move {
            let (key, secret, author) = opened(client, a.question)?;
            answer_event(client, key, &secret, &author, a.answer).await
        }),
        A::Star(a) => Box::pin(async move {
            let target = Target::of(a.key)?;
            let target = target.get()?;
            let result = if a.on { chats.star_message(&target).await } else { chats.unstar_message(&target).await };
            result.map_err(failed).and_then(done)
        }),
        A::PinMessage(a) => Box::pin(async move {
            let target = Target::of(a.key)?;
            let target = target.get()?;
            let Some(seconds) = a.seconds else {
                return sent(client.unpin_message(&target).await.map_err(failed)?);
            };
            let duration = match seconds {
                0..=86_400 => PinDuration::Hours24,
                86_401..=604_800 => PinDuration::Days7,
                _ => PinDuration::Days30,
            };
            sent(client.pin_message(&target, duration).await.map_err(failed)?)
        }),
        A::ChatRead(a) => Box::pin(async move {
            chats.mark_chat_as_read(&jid(&a.chat.0)?, true, None).await.map_err(failed).and_then(done)
        }),
        A::Decline(a) => Box::pin(async move {
            client.voip().reject_call(&a.call, &jid(&a.from)?, &jid(&a.creator)?).await.map_err(failed).and_then(done)
        }),
        A::AskHistory(a) => Box::pin(async move {
            let count = i32::try_from(a.count).unwrap_or(50);
            let chat = jid(&a.chat)?;
            client.fetch_message_history(&chat, &a.id, a.from_me, a.at * 1000, count).await.map_err(failed)?;
            answer(DONE)
        }),
        A::StatusRevoke(a) => Box::pin(async move {
            let id = a.id.try_into().map_err(failed)?;
            let audience = jids(&a.audience)?;
            sent(client.status().revoke(id, &audience, StatusSendOptions::default()).await.map_err(failed)?)
        }),
        A::CallLink(a) => Box::pin(async move {
            let media = if a.video { CallLinkMedia::Video } else { CallLinkMedia::Audio };
            let link = client.voip().create_call_link(media).await.map_err(failed)?;
            answer(t::Link { link: link.url() })
        }),
        A::DeviceNewChatLimit(_) => Box::pin(async move {
            let ask = client.mex();
            let (cap, lock) = tokio::join!(ask.fetch_new_chat_message_capping_info(), ask.fetch_reachout_timelock());
            let (cap, lock) = (cap.map_err(failed)?, lock.map_err(failed)?);
            let warning = match cap.capping_status {
                Some(CappingStatus::FirstWarning) => Some(t::NewChatWarning::First),
                Some(CappingStatus::SecondWarning) => Some(t::NewChatWarning::Second),
                Some(CappingStatus::Capped) => Some(t::NewChatWarning::UsedUp),
                _ => None,
            };
            let held_back = lock.is_active.unwrap_or(false);
            answer(t::NewChatLimit {
                counted: cap.total_quota.is_some_and(|n| n > 0),
                allowed: cap.total_quota.filter(|n| *n > 0),
                used: cap.used_quota.filter(|_| cap.total_quota.is_some_and(|n| n > 0)),
                left: cap.remaining_quota().filter(|_| cap.total_quota.is_some_and(|n| n > 0)),
                renews_at: cap.cycle_end_timestamp.filter(|at| *at > 0),
                warning,
                held_back,
                held_back_until: lock.time_enforcement_ends.and_then(|at| at.parse().ok()).filter(|_| held_back),
                held_back_reason: lock.enforcement_type.map(|why| why.to_string()).filter(|_| held_back),
            })
        }),
        A::PrivacyGet(_) => Box::pin(async move {
            let now = client.fetch_privacy_settings().await.map_err(failed)?;
            let read = |setting| {
                let name = privacy_name(setting);
                let found = now.settings.iter().find(|s| s.category.as_str() == name)?;
                privacy_value(found.value.as_str())
            };
            use t::PrivacySetting as S;
            answer(t::Privacy {
                last_seen: read(S::LastSeen),
                online: read(S::Online),
                picture: read(S::Picture),
                about: read(S::About),
                group_add: read(S::GroupAdd),
                read_receipts: read(S::ReadReceipts),
                calls: read(S::Calls),
                messages: read(S::Messages),
                defense: read(S::Defense),
                stickers: read(S::Stickers),
            })
        }),
        A::PrivacyChange(a) => Box::pin(async move {
            let category = PrivacyCategory::from(privacy_name(a.setting));
            let word = PRIVACY.iter().find(|(v, _)| *v == a.value).map_or("all", |(_, word)| word);
            let value = PrivacyValue::from(word);
            // The library lets every choice through for a setting it does not know.
            let stickers = matches!(word, "contacts" | "contact_allowlist" | "none");
            if !category.is_valid_value(&value) || (a.setting == t::PrivacySetting::Stickers && !stickers) {
                let text = "value: WhatsApp does not offer this choice for this setting.";
                return Err(ApiError::new(400, "VALIDATION_ERROR", text));
            }
            client.set_privacy_setting(category, value).await.map_err(failed)?;
            answer(DONE)
        }),
        A::BusinessGet(a) => Box::pin(async move {
            let id = jid(&a.business.0)?;
            let Some(b) = client.get_business_profile(&id).await.map_err(failed)? else {
                return Err(ApiError::new(404, "NOT_A_BUSINESS", "This is not a WhatsApp Business account."));
            };
            let hours = b.business_hours.business_config.unwrap_or_default();
            answer(t::Business {
                id: text(&id),
                description: Some(b.description).filter(|d| !d.is_empty()),
                email: b.email,
                address: b.address,
                websites: b.website,
                categories: b.categories.into_iter().map(|c| t::Category { id: c.id, name: c.name }).collect(),
                timezone: b.business_hours.timezone,
                hours: hours
                    .iter()
                    .map(|h| t::Opening {
                        day: h.day_of_week.as_str().into(),
                        mode: h.mode.as_str().into(),
                        opens: h.open_time,
                        closes: h.close_time,
                    })
                    .collect(),
            })
        }),
        A::BusinessChange(a) => Box::pin(async move {
            let mut update = BusinessProfileUpdate::default();
            (update.description, update.email) = (a.description, a.email);
            (update.address, update.websites) = (a.address, a.websites);
            client.business().update_profile(&update).await.map_err(failed)?;
            answer(DONE)
        }),
        A::BusinessProducts(a) => Box::pin(async move {
            let mut options = CatalogOptions::default().with_limit(a.limit.unwrap_or(20).clamp(1, 100));
            if let Some(after) = a.after {
                options = options.with_after(after);
            }
            let page = client.business().get_catalog(&jid(&a.business.0)?, &options).await.map_err(failed)?;
            answer(t::Products { products: page.products.iter().map(product).collect(), next: page.after_cursor })
        }),
        A::BusinessCollections(a) => Box::pin(async move {
            let mut options = CollectionOptions::default().with_collection_limit(a.limit.unwrap_or(20).clamp(1, 100));
            if let Some(after) = a.after {
                options = options.with_after(after);
            }
            let page = client.business().get_collections(&jid(&a.business.0)?, &options).await.map_err(failed)?;
            let one = |c: &Collection| t::Collection {
                id: c.id.clone(),
                name: c.name.clone(),
                products: c.products.iter().map(product).collect(),
            };
            answer(t::Collections { collections: page.collections.iter().map(one).collect(), next: page.after_cursor })
        }),
        A::BusinessOrder(a) => Box::pin(async move {
            let business = jid(&a.business.0)?;
            let order = client.business().get_order(&business, &a.order, &a.token).await.map_err(failed)?;
            let lines = order.products.iter().map(|p| t::OrderLine {
                id: p.id.clone(),
                name: p.name.clone(),
                price: p.price.as_ref().map(price),
                quantity: p.quantity,
            });
            let sums = order.price_details.as_ref();
            answer(t::Order {
                lines: lines.collect(),
                subtotal: sums.and_then(|s| s.subtotal.as_ref()).map(price),
                total: sums.and_then(|s| s.total.as_ref()).map(price),
                created_at: order.creation_timestamp,
            })
        }),
        A::MarkRead(a) => Box::pin(async move {
            let (chat, sender) = (jid(&a.chat)?, a.sender.as_deref().map(jid).transpose()?);
            let ids: Vec<&str> = a.ids.iter().map(String::as_str).collect();
            let result = if a.played {
                client.mark_as_played(&chat, sender.as_ref(), &ids).await
            } else {
                client.mark_as_read(&chat, sender.as_ref(), &ids).await
            };
            result.map_err(failed).and_then(done)
        }),
    };
    work.await
}

/// How far WhatsApp vouches for the name of a business.
fn verified(name: &VerifiedName) -> Option<String> {
    let level = name.verified_level.as_ref().filter(|level| **level != VerifiedLevel::Unknown)?;
    Some(level.as_str().to_owned())
}
