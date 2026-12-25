use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use kabar::core::{Core, Settings, now};
use kabar::engine::{Engine, fake::Fake, linked::Linked};
use kabar::http::{Access, router};
use kabar::store::Store;
use sha2::{Digest, Sha256};

fn env(names: &[&str]) -> Option<String> {
    names.iter().find_map(|n| std::env::var(n).ok()).filter(|v| !v.trim().is_empty())
}

fn random_secret() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

/// Reads a secret from the data folder, or makes one that only this user can read.
fn kept_secret(path: &Path, prefix: &str) -> Result<(String, bool)> {
    if let Ok(found) = std::fs::read_to_string(path) {
        return Ok((found.trim().to_owned(), false));
    }
    let made = format!("{prefix}{}", random_secret());
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    std::io::Write::write_all(&mut options.open(path)?, made.as_bytes())?;
    Ok((made, true))
}

/// More threads than this made nothing faster on a 64 core machine, and the slowest first requests 80 times slower.
const THREADS: usize = 8;

fn main() -> Result<()> {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let threads = env(&["KABAR_THREADS"]).map_or(Ok(cores.min(THREADS)), |v| v.parse())?;
    tokio::runtime::Builder::new_multi_thread().worker_threads(threads.max(1)).enable_all().build()?.block_on(run())
}

async fn run() -> Result<()> {
    tracing_subscriber::fmt().with_env_filter(env(&["KABAR_LOG"]).unwrap_or_else(|| "kabar=info,warn".into())).init();
    if std::env::args().nth(1).as_deref() == Some("check") {
        let folder = std::env::temp_dir().join(format!("check-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&folder)?;
        let report = kabar::engine::linked::check(&folder, std::time::Duration::from_secs(40)).await;
        std::fs::remove_dir_all(&folder)?;
        let report = report?;
        println!("{}", serde_json::to_string(&report)?);
        std::process::exit(i32::from(!report.ok));
    }
    let demo = std::env::args().any(|a| a == "--demo");
    let data = PathBuf::from(env(&["KABAR_DATA"]).unwrap_or_else(|| "data".into()));
    std::fs::create_dir_all(&data).with_context(|| format!("create {}", data.display()))?;
    #[cfg(unix)]
    std::fs::set_permissions(&data, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;

    let store = Store::open(&data.join("kabar.db"))?;
    let engine: Arc<dyn Engine> =
        if demo { Arc::new(Fake::default()) } else { Arc::new(Linked::open(&data.join("sessions.db")).await?) };
    let webhook_secret = match env(&["KABAR_WEBHOOK_SECRET", "WHATSAPP_WEBHOOK_SECRET"]) {
        Some(secret) => secret,
        None => kept_secret(&data.join("webhook-secret"), "")?.0,
    };
    let settings = Settings {
        webhook_url: env(&["KABAR_WEBHOOK", "WHATSAPP_WEBHOOK"]),
        webhook_secret,
        webhook_events: env(&["KABAR_WEBHOOK_EVENTS", "WHATSAPP_WEBHOOK_EVENTS"]),
        new_chats_per_minute: env(&["KABAR_NEW_CHATS_PER_MINUTE"]).map_or(Ok(6), |v| v.parse())?,
        answer_within: 30,
    };
    let core = Core::start(store, engine, settings).await?;

    let key_file = data.join("api-key");
    let (key, first) = kept_secret(&key_file, "kabar_")?;
    let digest = hex::encode(Sha256::digest(&key));
    core.store
        .write(move |c| {
            c.execute(
                "INSERT OR IGNORE INTO keys (id, hash, name, created_at) VALUES ('first', ?1, 'First key', ?2)",
                rusqlite::params![digest, now()],
            )
        })
        .await?;
    let logins = env(&["KABAR_BASIC_AUTH", "APP_BASIC_AUTH"]);
    let logins = logins.iter().flat_map(|l| l.split(',')).map(|l| l.trim().to_owned());
    let access = Access::new(logins.chain([key]));

    let listen = env(&["KABAR_LISTEN"]).unwrap_or_else(|| "127.0.0.1:3000".into());
    let socket = tokio::net::TcpListener::bind(&listen).await.with_context(|| format!("listen on {listen}"))?;
    tracing::info!("Kabar is ready on http://{listen}");
    if first {
        tracing::info!("Your API key is in {}", key_file.display());
    }
    axum::serve(socket, router(core, access))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
