//! The playground of a `--demo` server: every visitor gets a device and a key of their own for an hour.

use std::path::Path;
use std::time::{Duration, SystemTime};

use serde::Serialize;

use crate::access::Key;
use crate::core::{ApiError, Core, NewDevice, now};
use crate::engine::fake::PEOPLE;
use crate::ops::Scope;

const STAYS: i64 = 3600;
const NAME: &str = "guest";
/// Everything but the keys and settings of the server.
const MAY: [Scope; 6] = [Scope::Read, Scope::Send, Scope::Manage, Scope::Privacy, Scope::Delete, Scope::Session];

#[derive(Debug, Serialize)]
pub struct Person {
    pub phone: &'static str,
    pub about: &'static str,
}

#[derive(Debug, Serialize)]
pub struct Guest {
    pub device: String,
    pub key: String,
    pub expires_at: i64,
    /// Numbers to write to, and what the people behind them do.
    pub people: Vec<Person>,
}

impl Core {
    /// Makes room for one more visitor, with a device that is linked already.
    pub async fn welcome(&self) -> Result<Guest, ApiError> {
        let most = self.settings.guests;
        if most == 0 {
            return Err(ApiError::new(404, "NO_PLAYGROUND", "This server takes no guests."));
        }
        let here: Vec<Key> = self.access.list(&self.store).await?.into_iter().filter(|k| k.name == NAME).collect();
        if here.len() >= most {
            let wait = here.iter().filter_map(|k| k.expires_at).min().unwrap_or_default() - now();
            let text = format!("Every place is taken. The next one is free in {} minutes.", wait.max(0) / 60 + 1);
            return Err(ApiError::new(503, "PLAYGROUND_FULL", text));
        }
        let random = uuid::Uuid::new_v4().simple().to_string();
        let device = format!("shop-{}", &random[..12]);
        self.add_device(NewDevice { id: Some(device.clone()), ..NewDevice::default() }).await?;
        self.login(&device).await?;
        let expires_at = now() + STAYS;
        let key = Key {
            id: format!("key_{}", &random[12..24]),
            name: NAME.into(),
            permissions: MAY.into(),
            devices: vec![device.clone()],
            created_at: now(),
            expires_at: Some(expires_at),
            limits: None,
            last_used_at: None,
        };
        let key = self.access.create(&self.store, key).await?.secret;
        let people = PEOPLE.iter().map(|(phone, _, about)| Person { phone, about }).collect();
        Ok(Guest { device, key, expires_at, people })
    }

    /// Nothing of a visitor stays after the hour.
    pub async fn see_off(&self, at: i64) -> Result<usize, ApiError> {
        let keys = self.access.list(&self.store).await?;
        let gone: Vec<Key> = keys.into_iter().filter(|k| k.name == NAME && k.expires_at <= Some(at)).collect();
        for key in &gone {
            for device in &key.devices {
                if self.line(device).is_ok() {
                    self.remove_device(device).await?;
                }
                let row = device.clone();
                self.store.write(move |c| c.execute("DELETE FROM events WHERE device_id = ?1", [row])).await?;
            }
            self.access.revoke(&self.store, key.id.clone()).await?;
        }
        Ok(gone.len())
    }
}

/// Files are shared by their content and not by device, so their age decides.
fn forget_files(folder: &Path, before: SystemTime) -> std::io::Result<()> {
    for entry in std::fs::read_dir(folder)?.flatten() {
        let about = entry.metadata()?;
        if about.is_dir() {
            forget_files(&entry.path(), before)?;
        } else if about.modified()? < before {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

pub async fn clean(core: std::sync::Weak<Core>) {
    let mut beat = tokio::time::interval(Duration::from_secs(60));
    loop {
        beat.tick().await;
        let Some(core) = core.upgrade() else { return };
        if let Err(e) = core.see_off(now()).await {
            tracing::warn!(error = %e, "could not see a guest off");
        }
        let folder = core.store.folder.join("media");
        let before = SystemTime::now() - Duration::from_secs(2 * STAYS as u64);
        let _ = tokio::task::spawn_blocking(move || forget_files(&folder, before)).await;
    }
}
