//! The same words on both sides: WhatsApp's marks and Markdown, and a text for what Chatwoot has no picture of.

use crate::content::Content;
use crate::ops::types::Origin;

/// Text that must stay as it is: code and links.
fn literal(text: &str) -> usize {
    for (start, end) in [("```", "```"), ("`", "`")] {
        if let Some(rest) = text.strip_prefix(start)
            && let Some(at) = rest.find(end).filter(|at| *at > 0)
        {
            return start.len() + at + end.len();
        }
    }
    if ["http://", "https://", "www."].iter().any(|s| text.starts_with(s)) {
        let link = text.split(|c: char| c.is_whitespace() || "<>()[]".contains(c)).next().unwrap_or_default();
        return link.trim_end_matches(['*', '_', '~', '.', ',', ';', ':', '!', '?']).len();
    }
    0
}

/// Changes one pair of marks into another, where they stand around words on one line.
fn pairs(text: &str, marks: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut at = 0;
    let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    'next: while let Some(first) = text[at..].chars().next() {
        let kept = literal(&text[at..]);
        if kept > 0 {
            out.push_str(&text[at..at + kept]);
            at += kept;
            continue;
        }
        let before = text[..at].chars().next_back();
        for (from, to) in marks {
            let Some(rest) = text[at..].strip_prefix(from) else { continue };
            let line = rest.split('\n').next().unwrap_or_default();
            let inner = line.match_indices(from).map(|(i, _)| (&line[..i], line[i + from.len()..].chars().next()));
            let mark = from.chars().next();
            let fits = |(inner, after): &(&str, Option<char>)| {
                let ends = |c: Option<char>| c.is_some_and(|c| !c.is_whitespace() && Some(c) != mark);
                ends(inner.chars().next()) && ends(inner.chars().next_back()) && !word(*after) && *after != mark
            };
            if word(before) || before == mark {
                break;
            }
            if let Some((inner, _)) = inner.into_iter().find(fits) {
                out.push_str(to);
                out.push_str(&pairs(inner, marks));
                out.push_str(to);
                at += 2 * from.len() + inner.len();
                continue 'next;
            }
        }
        out.push(first);
        at += first.len_utf8();
    }
    out
}

/// `*bold*` and `~gone~` of WhatsApp as Markdown. `_slanted_` and code are the same in both.
pub fn to_markdown(text: &str) -> String {
    pairs(text, &[("*", "**"), ("~", "~~")])
}

/// A name, in which nothing is a mark.
pub fn plain(name: &str) -> String {
    let marked = |c: char| matches!(c, '*' | '_' | '~' | '`' | '[' | ']' | '\\' | '<');
    name.chars().filter(|c| !c.is_control()).flat_map(|c| marked(c).then_some('\\').into_iter().chain([c])).collect()
}

/// Where no letter lives that people write.
const ASIDE: u32 = 0xF_0000;

/// Markdown as WhatsApp shows it. `[words](link)` becomes `words (link)`.
pub fn from_markdown(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(first) = text[at..].chars().next() {
        let rest = &text[at..];
        let code = if first == '`' { literal(rest) } else { 0 };
        if code > 0 {
            plain.push_str(&rest[..code]);
            at += code;
            continue;
        }
        if first == '['
            && let Some((label, after)) = rest[1..].split_once("](")
            && !label.contains(['\n', '['])
            && let Some((link, _)) = after.split_once(')')
            && ["http://", "https://", "mailto:", "tel:"].iter().any(|s| link.starts_with(s))
        {
            let shown = link.trim_start_matches("mailto:").trim_start_matches("tel:");
            let same = label == shown || label.is_empty();
            plain.push_str(&if same { shown.to_owned() } else { format!("{label} ({shown})") });
            at += label.len() + link.len() + 4;
            continue;
        }
        // Chatwoot's editor writes a backslash before a mark that is meant as itself. It steps aside until the end.
        match rest[first.len_utf8()..].chars().next().filter(|_| first == '\\') {
            Some(mark) if mark.is_ascii_punctuation() => {
                plain.push(char::from_u32(ASIDE + u32::from(mark)).unwrap_or(mark));
                at += 2;
            }
            next => {
                plain.extend((next != Some('\n')).then_some(first));
                at += first.len_utf8();
            }
        }
    }
    // Slanted first: a single mark would otherwise be read as the bold of WhatsApp.
    let text = pairs(&plain, &[("***", "\u{1}\u{2}"), ("**", "\u{1}"), ("~~", "~"), ("*", "_")]);
    // Marks that open together close in the other order.
    let mut parts = text.split("\u{1}\u{2}");
    let mut text = parts.next().unwrap_or_default().to_owned();
    for (n, part) in parts.enumerate() {
        text.push_str(if n % 2 == 0 { "*_" } else { "_*" });
        text.push_str(part);
    }
    let text = text.replace('\u{1}', "*");
    let back = |c: char| u32::from(c).checked_sub(ASIDE).and_then(|n| u8::try_from(n).ok()).map_or(c, char::from);
    text.chars().map(back).collect()
}

/// The ad that brought a person here.
pub fn ad(origin: &Origin) -> Option<String> {
    let field =
        |name: &str| origin.referral.get(name).and_then(serde_json::Value::as_str).filter(|t| !t.trim().is_empty());
    let title = field("ad_title").or(field("ad_body")).map(to_markdown);
    let link = field("source_url");
    if title.is_none() && link.is_none() {
        return None;
    }
    let parts = [title.as_deref(), link].into_iter().flatten().collect::<Vec<_>>();
    Some(format!("**Came through an ad:** {}", parts.join("\n")))
}

/// A message in a few words, for whoever cannot see it.
pub fn brief(content: &Content) -> String {
    let words = about(content);
    let words = if words.trim().is_empty() { format!("({})", content.kind()) } else { words };
    match words.char_indices().nth(200) {
        Some((end, _)) => format!("{}…", &words[..end]),
        None => words,
    }
}

/// An earlier message above the answer to it.
pub fn quote(text: &str, status: bool) -> String {
    let lines: Vec<String> = text.lines().map(|line| format!("> {line}")).collect();
    let head = if status { "> **Status**\n" } else { "" };
    format!("{head}{}\n", lines.join("\n"))
}

/// What an agent reads. A file comes with it, so only its caption is here.
pub fn about(content: &Content) -> String {
    let list = |options: &[String]| options.iter().map(|o| format!("\n- {}", to_markdown(o))).collect::<String>();
    let place = |lat: f64, long: f64| format!("https://maps.google.com/?q={lat},{long}");
    let lines = |parts: &[Option<&str>]| {
        parts.iter().flatten().filter(|p| !p.is_empty()).map(|p| to_markdown(p)).collect::<Vec<_>>().join("\n")
    };
    match content {
        Content::Location { latitude, longitude, name, address, .. } => {
            let words = lines(&[Some("Location"), name.as_deref(), address.as_deref()]);
            format!("{words}\n{}", place(*latitude, *longitude))
        }
        Content::LiveLocation { latitude, longitude, caption, .. } => {
            let words = lines(&[Some("Live location"), caption.as_deref()]);
            format!("{words}\n{}", place(*latitude, *longitude))
        }
        Content::Contacts { contacts } => {
            let card = |c: &crate::content::ContactCard| {
                let phone = c.phone.as_deref().map(|p| format!(" +{}", p.trim_start_matches('+')));
                format!("Contact: {}{}", to_markdown(&c.name), phone.unwrap_or_default())
            };
            contacts.iter().map(card).collect::<Vec<_>>().join("\n")
        }
        Content::Poll { question, options, .. } | Content::Quiz { question, options, .. } => {
            format!("Poll: {}{}", to_markdown(question), list(options))
        }
        Content::Order { title, text, items, .. } => {
            let count = items.map(|n| format!("{n} items"));
            lines(&[Some("Order"), title.as_deref(), text.as_deref(), count.as_deref()])
        }
        Content::Unreadable { reason } => match reason.as_str() {
            "view_once" => "(A message that can be opened once. Only the phone shows it.)",
            _ => "(A message came that cannot be read here. Open WhatsApp on the phone to see it.)",
        }
        .into(),
        Content::Product { title, description, url, .. } => {
            lines(&[Some("Product"), Some(title.as_str()), description.as_deref(), url.as_deref()])
        }
        Content::Sticker { .. } | Content::Voice { .. } | Content::Audio { .. } | Content::VideoNote { .. } => {
            String::new()
        }
        other => match other.text().filter(|t| !t.trim().is_empty()) {
            Some(text) => to_markdown(text),
            None if other.file().is_some() => String::new(),
            None => format!("(This can only be seen on the phone: {})", other.kind()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_survive_the_way_to_chatwoot() {
        for (here, there) in [
            ("*Hello* _you_ ~old~", "**Hello** _you_ ~~old~~"),
            ("2 * 3 * 4 and 2*3*4", "2 * 3 * 4 and 2*3*4"),
            ("*https://x.com/a_b*c*", "**https://x.com/a_b*c**"),
            ("```*code*``` and `*x*`", "```*code*``` and `*x*`"),
            ("a ~ b, 5~6~7", "a ~ b, 5~6~7"),
            ("*Budi:*\nsaya *ya*", "**Budi:**\nsaya **ya**"),
            ("السلام *عليكم*", "السلام **عليكم**"),
        ] {
            assert_eq!(to_markdown(here), there);
        }
    }

    #[test]
    fn markdown_reads_well_on_whatsapp() {
        for (there, here) in [
            ("**Hello** *you* ~~old~~", "*Hello* _you_ ~old~"),
            ("***both***", "*_both_*"),
            ("See [our page](https://a.id/x_y) now", "See our page (https://a.id/x_y) now"),
            ("[https://a.id](https://a.id) [me](mailto:a@b.id)", "https://a.id me (a@b.id)"),
            ("1\\. a \\*b\\* c\\_d", "1. a *b* c_d"),
            ("`**x**` 2 * 3 * 4", "`**x**` 2 * 3 * 4"),
            ("line one\\\nline two", "line one\nline two"),
            ("é \\*ok\\*, `a\\*b` \\", "é *ok*, `a\\*b` \\"),
        ] {
            assert_eq!(from_markdown(there), here);
        }
    }

    #[test]
    fn what_has_no_text_gets_words() {
        let place =
            Content::Location { latitude: -6.2, longitude: 106.8, name: Some("Shop".into()), address: None, url: None };
        assert_eq!(about(&place), "Location\nShop\nhttps://maps.google.com/?q=-6.2,106.8");
        let poll = Content::Poll { question: "When?".into(), options: vec!["Now".into(), "Later".into()], choices: 1 };
        assert_eq!(about(&poll), "Poll: When?\n- Now\n- Later");
    }
}
