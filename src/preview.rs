//! Link previews, made from what a page says about itself.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tokio::time::timeout_at;

use crate::content::Content;
use crate::convert;
use crate::core::ApiError;
use crate::media::MediaStore;
use crate::ops::types::Media;

/// The value of the first tag that names one of `names`, whatever the order of its attributes.
fn meta(page: &str, names: &[&str]) -> Option<String> {
    let lower = page.to_ascii_lowercase();
    for name in names {
        let mut from = 0;
        while let Some(at) = lower[from..].find("<meta").map(|i| i + from) {
            let end = lower[at..].find('>').map_or(lower.len(), |i| i + at);
            from = end;
            let is = |attribute: &str| attribute_of(page, &lower, at, end, attribute);
            let named = is("property").or_else(|| is("name"));
            if named.is_some_and(|n| n.eq_ignore_ascii_case(name))
                && let Some(value) = is("content").filter(|v| !v.trim().is_empty())
            {
                return Some(plain(&value));
            }
        }
    }
    None
}

fn attribute_of(page: &str, lower: &str, at: usize, end: usize, name: &str) -> Option<String> {
    let start = lower[at..end].find(&format!(" {name}="))? + at + name.len() + 2;
    let rest = &page[start..end];
    let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''));
    match quote {
        Some(quote) => rest[1..].split(quote).next().map(str::to_owned),
        None => rest.split([' ', '/']).next().map(str::to_owned),
    }
}

fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let sign = rest.find(';').filter(|end| *end < 12).and_then(|end| Some((sign(&rest[1..end])?, end + 1)));
        let (sign, length) = sign.unwrap_or(('&', 1));
        out.push(sign);
        rest = &rest[length..];
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(300).collect()
}

/// The sign that a page writes as `&name;` or by its number.
fn sign(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let hex = number.strip_prefix(['x', 'X']).map(|n| u32::from_str_radix(n, 16));
        return char::from_u32(hex.unwrap_or_else(|| number.parse()).ok()?);
    }
    Some(match name {
        "amp" => '&',
        "quot" => '"',
        "apos" => '\'',
        "lt" => '<',
        "gt" => '>',
        "nbsp" => ' ',
        "ndash" => '\u{2013}',
        "mdash" => '\u{2014}',
        "hellip" => '\u{2026}',
        "lsquo" => '\u{2018}',
        "rsquo" => '\u{2019}',
        "ldquo" => '\u{201c}',
        "rdquo" => '\u{201d}',
        _ => return None,
    })
}

fn title(page: &str) -> Option<String> {
    let lower = page.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let start = lower[start..].find('>')? + start + 1;
    let end = lower[start..].find("</title")? + start;
    Some(plain(&page[start..end])).filter(|t| !t.is_empty())
}

fn first_link(text: &str) -> Option<&str> {
    let word = text.split_whitespace().find(|w| w.starts_with("https://") || w.starts_with("http://"))?;
    Some(word.trim_end_matches(['.', ',', ')', '!', '?', ';', ':', '"', '\'']))
}

/// A message waits this long for a page and its picture, and goes out without them after that.
const PATIENCE: Duration = Duration::from_secs(6);

/// What a page said about itself. A blast asks the page once and not for every person.
#[derive(Clone, Default)]
pub(crate) struct Seen {
    title: Option<String>,
    description: Option<String>,
    picture: Option<Media>,
}

pub(crate) type Pages = Mutex<HashMap<String, (Instant, Seen)>>;

async fn look(store: &MediaStore, url: &str) -> Seen {
    let known = store.pages.lock().get(url).filter(|(until, _)| *until > Instant::now()).map(|(_, seen)| seen.clone());
    if let Some(seen) = known {
        return seen;
    }
    let end = tokio::time::Instant::now() + PATIENCE;
    let mut seen = Seen::default();
    if let Ok(Ok((at, page))) = timeout_at(end, store.page(url)).await {
        seen.title = meta(&page, &["og:title", "twitter:title"]).or_else(|| title(&page));
        seen.description = meta(&page, &["og:description", "twitter:description", "description"]);
        for name in ["og:image", "og:image:url", "twitter:image"] {
            let Some(full) = meta(&page, &[name]).and_then(|found| at.join(&found).ok()) else { continue };
            seen.picture = convert::preview_picture(store, full.into(), end).await.ok();
            if seen.picture.is_some() {
                break;
            }
        }
    }
    // Shorter than an unused file stays, so the picture is there as long as this.
    let good = seen.title.is_some() && seen.picture.is_some();
    let until = Instant::now() + Duration::from_secs(if good { 300 } else { 30 });
    let mut pages = store.pages.lock();
    if pages.len() >= 200 {
        pages.clear();
    }
    pages.insert(url.to_owned(), (until, seen.clone()));
    seen
}

/// Turns a text that asks for a preview into a link, and reads from the page what the request left out. A page that
/// cannot be read never stops a message: it goes out with the address as its title.
pub async fn fill(store: &MediaStore, content: &mut Content) -> Result<(), ApiError> {
    if let Content::Text { text, link_preview: true } = content
        && let Some(url) = first_link(text).map(str::to_owned)
    {
        *content = Content::Link { url, text: Some(text.clone()), title: None, description: None, picture: None };
    }
    let Content::Link { url, title: wanted, description, picture, .. } = content else { return Ok(()) };
    if wanted.is_some() && description.is_some() && picture.is_some() {
        return Ok(());
    }
    let seen = look(store, url).await;
    *description = description.take().or(seen.description);
    *picture = picture.take().or(seen.picture);
    let host = || url.split('/').nth(2).unwrap_or(url).to_owned();
    *wanted = wanted.take().or(seen.title).or_else(|| Some(host()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_describes_itself() {
        let page = "<html><head><TITLE> Fallback </TITLE>\
            <meta content='Fish &amp; chips' property=\"og:title\"/><meta name=description content=\"Fresh  daily\">\
            <meta property=\"og:image\" content=\"/a.png\"></head>";
        assert_eq!(meta(page, &["og:title"]).as_deref(), Some("Fish & chips"));
        assert_eq!(meta(page, &["og:description", "description"]).as_deref(), Some("Fresh daily"));
        assert_eq!(meta(page, &["og:image"]).as_deref(), Some("/a.png"));
        assert_eq!(title(page).as_deref(), Some("Fallback"));
        assert_eq!(first_link("See https://example.com/a?b=1, please"), Some("https://example.com/a?b=1"));
        assert_eq!(
            plain("Caf&#233; &#x2013; R&D &rsquo;26 &nope; AT&T"),
            "Caf\u{e9} \u{2013} R&D \u{2019}26 &nope; AT&T"
        );
        assert_eq!(meta("<meta property=\"og:title\" content=\"é", &["og:title"]).as_deref(), Some("é"));
    }
}
