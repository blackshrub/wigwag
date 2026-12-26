//! Phone numbers that are written in two ways.

use std::time::Duration;

use rusqlite::{OptionalExtension, params};
use tokio::time::timeout;

use crate::core::Core;
use crate::ops::types::Address;
use crate::ops::whatsapp::ContactCheck;

const PERSON: &str = "@s.whatsapp.net";

/// Brazil, Mexico and Argentina once added a digit to their mobile numbers, and Ivory Coast and Benin two. People write
/// them with and without, and some accounts still have the old one. This is the other way to write such a number, as
/// digits only.
pub fn other_form(digits: &str) -> Option<String> {
    let mobile = |rest: &str| rest.starts_with(['6', '7', '8', '9']);
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match (digits.get(..2)?, digits.len()) {
        // The digit stands behind the area. A landline never has it.
        ("55", 13) if &digits[4..5] == "9" && mobile(&digits[5..]) => Some([&digits[..4], &digits[5..]].concat()),
        ("55", 12) if mobile(&digits[4..]) => Some([&digits[..4], "9", &digits[4..]].concat()),
        ("52", 13) if &digits[2..3] == "1" => Some(["52", &digits[3..]].concat()),
        ("52", 12) => Some(["521", &digits[2..]].concat()),
        ("54", 13) if &digits[2..3] == "9" => Some(["54", &digits[3..]].concat()),
        ("54", 12) => Some(["549", &digits[2..]].concat()),
        // The second digit of an old mobile number told the company, and each company got its own two digits.
        ("22", 11) if digits.starts_with("225") && !digits[3..].starts_with(['2', '3']) => {
            let company = match digits.as_bytes()[4] {
                b'0'..=b'3' => "01",
                b'4'..=b'6' => "05",
                _ => "07",
            };
            Some(["225", company, &digits[3..]].concat())
        }
        ("22", 13) if ["22501", "22505", "22507"].contains(&&digits[..5]) => Some(["225", &digits[5..]].concat()),
        ("22", 11) if digits.starts_with("229") => Some(["22901", &digits[3..]].concat()),
        ("22", 13) if digits.starts_with("22901") => Some(["229", &digits[5..]].concat()),
        _ => None,
    }
}

impl Core {
    /// The form of a number that WhatsApp knows. A message to the other one reaches nobody.
    pub(crate) async fn true_number(&self, device: &str, chat: String) -> String {
        let Some(other) = chat.strip_suffix(PERSON).and_then(other_form).map(|n| format!("{n}{PERSON}")) else {
            return chat;
        };
        let known = self.store.read_now(|c| {
            // One that people wrote from, or that a message went to.
            c.prepare_cached(
                "SELECT chat FROM chats c WHERE device_id = ?1 AND chat IN (?2, ?3) AND (last_in_at IS NOT NULL
                    OR EXISTS (SELECT 1 FROM messages m WHERE m.device_id = ?1 AND m.chat = c.chat AND m.from_me = 1 AND m.state >= 1))
                 ORDER BY last_in_at IS NULL, chat <> ?2 LIMIT 1",
            )?
            .query_row(params![device, chat, other], |r| r.get::<_, String>(0))
            .optional()
        });
        if let Ok(Some(known)) = known {
            return known;
        }
        if !self.is_online(device) {
            return chat;
        }
        let ask = self.act(device, ContactCheck { phones: vec![Address(chat.clone()), Address(other.clone())] });
        let Ok(Ok(found)) = timeout(Duration::from_secs(5), ask).await else { return chat };
        let names = found.into_iter().filter(|f| f.on_whatsapp).flat_map(|f| [f.phone, Some(f.id)]).flatten();
        names.into_iter().find(|n| *n == chat || *n == other).unwrap_or(chat)
    }
}

#[cfg(test)]
mod tests {
    use super::other_form;

    #[test]
    fn a_mobile_number_has_two_forms_and_a_landline_one() {
        for (one, two) in [
            ("5511987654321", "551187654321"),
            ("5215512345678", "525512345678"),
            ("5491123456789", "541123456789"),
            ("2250102345678", "22502345678"),
            ("2250545345678", "22545345678"),
            ("2290197123456", "22997123456"),
        ] {
            assert_eq!(other_form(one).as_deref(), Some(two));
            assert_eq!(other_form(two).as_deref(), Some(one));
        }
        for single in ["551133334444", "6281234567890", "4915112345678", "5511", "", "55119876é4321"] {
            assert_eq!(other_form(single), None, "{single}");
        }
    }
}
