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
