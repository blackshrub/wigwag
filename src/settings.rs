//! Settings come from the environment, and from `settings.env` in the data folder, which `setup` and `move` write.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

use anyhow::Result;

static KEPT: OnceLock<BTreeMap<String, String>> = OnceLock::new();

const FILE: &str = "settings.env";

fn read(data: &Path) -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(data.join(FILE)).unwrap_or_default();
    let pair = |line: &str| line.split_once('=').map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()));
    text.lines().filter(|l| !l.trim_start().starts_with('#')).filter_map(pair).collect()
}

/// Every setting there is. A name that is not here does nothing, and `unknown` finds it.
const KNOWN: &[&str] = &[
    "WIGWAG_BASE_PATH",
    "WIGWAG_BASIC_AUTH",
    "WIGWAG_DATA",
    "WIGWAG_GUESTS",
    "WIGWAG_KEEP_CONTENT",
    "WIGWAG_KEEP_EVENTS_DAYS",
    "WIGWAG_KEEP_FILES_DAYS",
    "WIGWAG_KEEP_MESSAGES_DAYS",
    "WIGWAG_LISTEN",
    "WIGWAG_LOG",
    "WIGWAG_MEDIA_HOSTS",
    "WIGWAG_NEW_CHATS_PER_DAY",
    "WIGWAG_NEW_CHATS_PER_MINUTE",
    "WIGWAG_PROXY",
    "WIGWAG_THREADS",
    "WIGWAG_WEBHOOK",
    "WIGWAG_WEBHOOK_EVENTS",
    "WIGWAG_WEBHOOK_SECRET",
];

/// Names that look like a setting and are none, usually a typing error.
pub fn unknown() -> Vec<String> {
    let mut names: Vec<String> = std::env::vars_os().filter_map(|(name, _)| name.into_string().ok()).collect();
    names.extend(KEPT.get().into_iter().flat_map(|kept| kept.keys().cloned()));
    names.retain(|n| n.starts_with("WIGWAG_") && !KNOWN.contains(&n.as_str()));
    names.sort();
    names.dedup();
    names
}

/// Reads the file once, before anything asks for a setting.
pub fn load(data: &Path) {
    let _ = KEPT.set(read(data));
}

/// The first of these names that has a value. The environment wins over the file.
pub fn env(names: &[&str]) -> Option<String> {
    let kept = |name: &&str| KEPT.get().and_then(|k| k.get(*name).cloned());
    let found = names.iter().find_map(|n| std::env::var(n).ok()).filter(|v| !v.trim().is_empty());
    found.or_else(|| names.iter().find_map(kept)).filter(|v| !v.trim().is_empty())
}

/// A path as people write it, `whatsapp/` or `/whatsapp`, in the form that goes in front of an address.
pub fn base_path(text: &str) -> Result<String> {
    let path = text.trim().trim_matches('/');
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/');
    anyhow::ensure!(path.chars().all(plain), "WIGWAG_BASE_PATH is a path such as /whatsapp");
    Ok(if path.is_empty() { String::new() } else { format!("/{path}") })
}

/// Adds settings to the file. One that is there already stays as it is.
pub fn keep(data: &Path, new: &[(&str, String)]) -> Result<()> {
    let mut all = read(data);
    let before = all.len();
    for (name, value) in new {
        // A line break would start another setting.
        all.entry((*name).to_owned()).or_insert_with(|| value.replace(['\r', '\n'], ""));
    }
    if all.len() == before {
        return Ok(());
    }
    let lines: String = all.iter().map(|(name, value)| format!("{name}={value}\n")).collect();
    let (file, next) = (data.join(FILE), data.join("settings.env.new"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    // It holds logins and secrets.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut to = options.open(&next)?;
    std::io::Write::write_all(&mut to, lines.as_bytes())?;
    to.sync_all()?;
    Ok(std::fs::rename(next, file)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_setting_in_the_program_and_the_readme_is_known() {
        let texts = [include_str!("main.rs"), include_str!("cli.rs"), include_str!("../README.md")];
        let letter = |c: char| c.is_ascii_uppercase() || c == '_';
        for text in texts {
            for name in text.split(|c| !letter(c)).filter(|w| w.starts_with("WIGWAG_")) {
                assert!(KNOWN.contains(&name), "{name} is missing");
            }
        }
        for name in KNOWN {
            assert!(texts[2].contains(name), "{name} is not in the README");
        }
    }
}
