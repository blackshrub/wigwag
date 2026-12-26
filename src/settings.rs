//! Settings come from the environment, and from `settings.env` in the data folder, which `setup` and `move` write.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

use anyhow::{Context, Result};

static KEPT: OnceLock<BTreeMap<String, String>> = OnceLock::new();

const FILE: &str = "settings.env";

fn read(data: &Path) -> Result<BTreeMap<String, String>> {
    let file = data.join(FILE);
    let text = match std::fs::read_to_string(&file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        text => text.with_context(|| format!("cannot read {}", file.display()))?,
    };
    let pair = |line: &str| line.split_once('=').map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()));
    Ok(text.lines().filter(|l| !l.trim_start().starts_with('#')).filter_map(pair).collect())
}

/// Every setting there is. A name that is not here does nothing, and `unknown` finds it.
const KNOWN: &[&str] = &[
    "WIGWAG_BACKUP_PASSWORD",
    "WIGWAG_BASE_PATH",
    "WIGWAG_BASIC_AUTH",
    "WIGWAG_DATA",
    "WIGWAG_DEVICE_NAME",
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
    "WIGWAG_POSTGRES",
    "WIGWAG_POSTGRES_SCHEMA",
    "WIGWAG_PROXY",
    "WIGWAG_S3_BUCKET",
    "WIGWAG_S3_ENDPOINT",
    "WIGWAG_S3_KEY_ID",
    "WIGWAG_S3_PREFIX",
    "WIGWAG_S3_REGION",
    "WIGWAG_S3_SECRET",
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
    let kept = read(data).inspect_err(|e| eprintln!("{e:#}. Its settings are not used."));
    let _ = KEPT.set(kept.unwrap_or_default());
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
    let mut all = read(data)?;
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

/// The bucket for files. The names of GOWA work too, when its own switch for them is on.
pub fn bucket() -> Option<crate::bucket::Place> {
    let theirs = env(&["MEDIA_STORAGE"]).is_some_and(|v| v.trim().eq_ignore_ascii_case("s3"));
    let one = |ours: &str, name: &str| env(&[ours, name][..if theirs { 2 } else { 1 }]);
    Some(crate::bucket::Place {
        bucket: one("WIGWAG_S3_BUCKET", "S3_BUCKET")?.trim().to_owned(),
        endpoint: one("WIGWAG_S3_ENDPOINT", "S3_ENDPOINT").map(|e| e.trim().to_owned()),
        region: one("WIGWAG_S3_REGION", "S3_REGION").map(|r| r.trim().to_owned()),
        prefix: one("WIGWAG_S3_PREFIX", "S3_PREFIX").unwrap_or_default(),
        key_id: one("WIGWAG_S3_KEY_ID", "S3_ACCESS_KEY_ID").unwrap_or_default(),
        secret: one("WIGWAG_S3_SECRET", "S3_SECRET_ACCESS_KEY").unwrap_or_default(),
    })
}

/// Where a live copy goes for reports.
pub fn postgres() -> Result<Option<crate::mirror::Place>> {
    let Some(address) = env(&["WIGWAG_POSTGRES"]) else { return Ok(None) };
    let address = crate::moves::Address::parse(address.trim()).context("WIGWAG_POSTGRES")?;
    let schema = env(&["WIGWAG_POSTGRES_SCHEMA"]).map_or_else(|| "wigwag".into(), |s| s.trim().to_owned());
    Ok(Some(crate::mirror::Place { address, schema }))
}

/// The names that GOWA uses for it, which work here as they are.
pub const CHATWOOT: &[&str] = &[
    "CHATWOOT_ENABLED",
    "CHATWOOT_URL",
    "CHATWOOT_ACCOUNT_ID",
    "CHATWOOT_API_TOKEN",
    "CHATWOOT_INBOX_ID",
    "CHATWOOT_INBOX_NAME",
    "CHATWOOT_WEBHOOK_URL",
    "CHATWOOT_WEBHOOK_SECRET",
    "CHATWOOT_IGNORE_JIDS",
    "CHATWOOT_REOPEN_CONVERSATION",
    "CHATWOOT_CONVERSATION_PENDING",
    "CHATWOOT_SIGN_MSG",
    "CHATWOOT_MESSAGE_DELETE",
    "CHATWOOT_REVOKE_ON_DELETE",
    "CHATWOOT_FORWARD_REST_SENDS",
    "CHATWOOT_DEVICE_ID",
];

/// A connection with Chatwoot from the environment.
pub fn chatwoot() -> Result<crate::chatwoot::FromEnvironment> {
    let on = |name: &str| {
        env(&[name]).is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "true" | "1" | "yes" | "on"))
    };
    let Some(url) = env(&["CHATWOOT_URL"]).filter(|_| on("CHATWOOT_ENABLED")) else { return Ok(None) };
    let number = |name: &str| -> Result<Option<i64>> {
        env(&[name]).map(|v| v.trim().parse()).transpose().with_context(|| format!("{name} is a number"))
    };
    let skip: Vec<String> =
        env(&["CHATWOOT_IGNORE_JIDS"]).unwrap_or_default().split(',').map(|j| j.trim().to_owned()).collect();
    let webhook = env(&["CHATWOOT_WEBHOOK_URL"]);
    let wish = crate::chatwoot::Wish {
        url: url.trim().trim_end_matches('/').to_owned(),
        account_id: number("CHATWOOT_ACCOUNT_ID")?.context("CHATWOOT_ACCOUNT_ID is missing")?,
        token: env(&["CHATWOOT_API_TOKEN"]),
        inbox_id: number("CHATWOOT_INBOX_ID")?.filter(|id| *id > 0),
        inbox_name: env(&["CHATWOOT_INBOX_NAME"]),
        gateway: webhook.map(|w| w.split("/chatwoot/webhook").next().unwrap_or_default().to_owned()),
        secret: env(&["CHATWOOT_WEBHOOK_SECRET"]),
        skip_groups: skip.iter().any(|j| j == "@g.us"),
        skip_chats: skip
            .into_iter()
            .filter(|j| j.contains('@') && !j.starts_with('@'))
            .map(crate::ops::types::Address)
            .collect(),
        new_conversation: env(&["CHATWOOT_REOPEN_CONVERSATION"]).is_some_and(|v| v.eq_ignore_ascii_case("false")),
        pending: on("CHATWOOT_CONVERSATION_PENDING"),
        sign: on("CHATWOOT_SIGN_MSG"),
        keep_deleted: !on("CHATWOOT_MESSAGE_DELETE") && !on("CHATWOOT_REVOKE_ON_DELETE"),
        api_messages: on("CHATWOOT_FORWARD_REST_SENDS"),
        ..Default::default()
    };
    Ok(Some((env(&["CHATWOOT_DEVICE_ID"]), wish)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_setting_in_the_program_and_the_readme_is_known() {
        let texts =
            [include_str!("main.rs"), include_str!("../README.md"), include_str!("cli.rs"), include_str!("backup.rs")];
        let letter = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_';
        for text in texts {
            for name in text.split(|c| !letter(c)).filter(|w| w.starts_with("WIGWAG_")) {
                assert!(KNOWN.contains(&name), "{name} is missing");
            }
        }
        for name in KNOWN {
            assert!(texts[1].contains(name), "{name} is not in the README");
        }
    }

    #[test]
    fn what_it_keeps_it_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read(dir.path()).unwrap().is_empty());
        let secret = "a=b #c, \"d\"";
        keep(dir.path(), &[("LOGIN", secret.into()), ("TWO", "one\r\nEVIL=1".into())]).unwrap();
        // What is there stays, and a run that adds nothing does not touch the file.
        keep(dir.path(), &[("LOGIN", "another".into()), ("NEW", "3".into())]).unwrap();
        keep(dir.path(), &[("NEW", "4".into())]).unwrap();
        let kept = [("LOGIN", secret), ("NEW", "3"), ("TWO", "oneEVIL=1")];
        assert_eq!(read(dir.path()).unwrap(), kept.map(|(n, v)| (n.to_owned(), v.to_owned())).into());
        let files: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|f| f.unwrap().file_name()).collect();
        assert_eq!(files, [FILE]);
        #[cfg(unix)]
        {
            let about = std::fs::metadata(dir.path().join(FILE)).unwrap();
            assert_eq!(std::os::unix::fs::PermissionsExt::mode(&about.permissions()) & 0o777, 0o600);
        }
    }

    #[test]
    fn a_damaged_file_loses_no_setting() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        std::fs::write(&file, "# mine\n\nLOGIN = made:up \nno sign\n#OFF=1\n\0\0\nLAST=2").unwrap();
        keep(dir.path(), &[("NEW", "3".into())]).unwrap();
        let kept = [("LAST", "2"), ("LOGIN", "made:up"), ("NEW", "3")];
        assert_eq!(read(dir.path()).unwrap(), kept.map(|(n, v)| (n.to_owned(), v.to_owned())).into());

        // One that is not text cannot be added to without losing what is in it.
        let broken = b"LOGIN=made:up\nNAME=\xff\n";
        std::fs::write(&file, broken).unwrap();
        assert!(keep(dir.path(), &[("NEW", "3".into())]).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), broken);
    }
}
