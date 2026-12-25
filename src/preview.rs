//! Link previews, made from what a page says about itself.

use crate::content::Content;
use crate::convert;
use crate::core::ApiError;
use crate::media::MediaStore;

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
    let text = text.replace("&quot;", "\"").replace("&#39;", "'").replace("&#x27;", "'").replace("&lt;", "<");
    let text = text.replace("&gt;", ">").replace("&nbsp;", " ").replace("&amp;", "&");
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(300).collect()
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
    let host = url.split('/').nth(2).unwrap_or(url).to_owned();
    if let Ok((at, page)) = store.page(url).await {
        if wanted.is_none() {
            *wanted = meta(&page, &["og:title", "twitter:title"]).or_else(|| title(&page));
        }
        if description.is_none() {
            *description = meta(&page, &["og:description", "twitter:description", "description"]);
        }
        if picture.is_none()
            && let Some(found) = meta(&page, &["og:image", "og:image:url", "twitter:image"])
            && let Ok(full) = at.join(&found)
        {
            *picture = convert::preview_picture(store, full.into()).await.ok();
        }
    }
    wanted.get_or_insert(host);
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
        assert_eq!(meta("<meta property=\"og:title\" content=\"é", &["og:title"]).as_deref(), Some("é"));
    }
}
