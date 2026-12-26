//! How the server is doing: what it handled, what it uses, and what is left.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use schemars::JsonSchema;
use serde::Serialize;

use crate::core::{ApiError, Core, now};

/// Counted since the start of the server.
#[derive(Debug, Default)]
pub(crate) struct Counts {
    pub sent: AtomicU64,
    pub received: AtomicU64,
    pub failed: AtomicU64,
    pub unreadable: AtomicU64,
}

impl Counts {
    pub fn add(counter: &AtomicU64, n: usize) {
        counter.fetch_add(n as u64, Ordering::Relaxed);
    }
}

#[derive(Debug)]
pub(crate) struct Health {
    started: Instant,
    started_at: i64,
    pub webhooks_delivered: AtomicU64,
    pub webhooks_refused: AtomicU64,
    /// Walking a folder with many files is slow, so its size is kept for a minute.
    folders: Mutex<Option<(Instant, BTreeMap<String, u64>)>>,
}

impl Default for Health {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            started_at: now(),
            webhooks_delivered: AtomicU64::default(),
            webhooks_refused: AtomicU64::default(),
            folders: Mutex::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Metrics {
    pub version: &'static str,
    pub started_at: i64,
    pub uptime_seconds: u64,
    pub devices: Vec<DeviceMetrics>,
    pub webhooks: WebhookMetrics,
    /// Only when files are kept in a bucket.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bucket: Option<crate::bucket::BucketMetrics>,
    /// Only when a copy goes to PostgreSQL.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub postgres: Option<crate::mirror::MirrorMetrics>,
    /// Faults in Wigwag since the start. The log names the place of each.
    pub faults: u64,
    pub system: SystemMetrics,
}

/// The counters start at zero with the server.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct DeviceMetrics {
    pub id: String,
    pub linked: bool,
    pub online: bool,
    /// Whether WhatsApp keeps this number from starting new chats.
    pub restricted: bool,
    /// Messages in the queue.
    pub waiting: i64,
    pub sent: u64,
    pub received: u64,
    pub failed: u64,
    /// Messages that came without their words.
    pub unreadable: u64,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct WebhookMetrics {
    pub delivered: u64,
    /// Attempts that the receiver did not accept. Most of them succeed later.
    pub refused: u64,
    pub waiting: i64,
}

#[derive(Debug, Clone, Default, Serialize, JsonSchema)]
pub struct SystemMetrics {
    /// Processor time used since the start.
    pub cpu_seconds: f64,
    pub threads: u64,
    pub memory_bytes: u64,
    /// Only inside a container.
    pub container_memory_bytes: Option<u64>,
    pub container_memory_limit_bytes: Option<u64>,
    pub disk_total_bytes: u64,
    pub disk_free_bytes: u64,
    /// The size of `database`, `sessions` and `media`, at most a minute old.
    pub folders: BTreeMap<String, u64>,
}

fn number(path: &str) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// A line of `/proc/self/status`, where memory is in kilobytes.
fn status_of(status: &str, name: &str) -> u64 {
    let line = status.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(':'));
    line.and_then(|l| l.split_whitespace().next()?.parse().ok()).unwrap_or(0)
}

fn cpu_seconds() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    // The name of the program stands in brackets and may hold spaces, so counting starts after it.
    let fields = stat.rsplit_once(')').map_or("", |(_, rest)| rest).split_whitespace().skip(11).take(2);
    let ticks: u64 = fields.filter_map(|t| t.parse::<u64>().ok()).sum();
    ticks as f64 / rustix::param::clock_ticks_per_second() as f64
}

/// systemd and most shells give a program 1,024 open files, and every number, webhook and visitor takes some. The system
/// lets a program raise that itself up to a second, much higher limit. Returns what holds now.
pub fn more_open_files() -> Option<u64> {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    let limit = getrlimit(Resource::Nofile);
    // Some systems refuse "as many as you like" here, and then the old limit stays.
    let _ = setrlimit(Resource::Nofile, Rlimit { current: limit.maximum, maximum: limit.maximum });
    getrlimit(Resource::Nofile).current
}

fn size_of(path: &Path) -> u64 {
    let Ok(facts) = path.symlink_metadata() else { return 0 };
    if !facts.is_dir() {
        return facts.len();
    }
    let entries = std::fs::read_dir(path).into_iter().flatten().flatten();
    entries.map(|e| size_of(&e.path())).sum()
}

fn folders(data: &Path) -> BTreeMap<String, u64> {
    let mut sizes = BTreeMap::new();
    for entry in std::fs::read_dir(data).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let group = match name.as_str() {
            "media" => "media",
            _ if name.starts_with("sessions.db") => "sessions",
            _ if name.contains(".db") => "database",
            _ => continue,
        };
        *sizes.entry(group.to_owned()).or_default() += size_of(&entry.path());
    }
    sizes
}

impl Core {
    fn system(&self) -> SystemMetrics {
        let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let mut kept = self.health.folders.lock();
        if kept.as_ref().is_none_or(|(at, _)| at.elapsed() > Duration::from_secs(60)) {
            *kept = Some((Instant::now(), folders(&self.store.folder)));
        }
        let disk = rustix::fs::statvfs(&self.store.folder).ok();
        let blocks = |n: fn(&rustix::fs::StatVfs) -> u64| disk.as_ref().map_or(0, |d| n(d) * d.f_frsize);
        SystemMetrics {
            cpu_seconds: cpu_seconds(),
            threads: status_of(&status, "Threads"),
            memory_bytes: status_of(&status, "VmRSS") * 1024,
            container_memory_bytes: number("/sys/fs/cgroup/memory.current"),
            container_memory_limit_bytes: number("/sys/fs/cgroup/memory.max"),
            disk_total_bytes: blocks(|d| d.f_blocks),
            disk_free_bytes: blocks(|d| d.f_bavail),
            folders: kept.as_ref().map(|(_, sizes)| sizes.clone()).unwrap_or_default(),
        }
    }

    pub async fn metrics(&self) -> Result<Metrics, ApiError> {
        let read = |n: &AtomicU64| n.load(Ordering::Relaxed);
        let devices = self.devices().await?.into_iter().filter_map(|d| {
            let line = self.line(&d.id).ok()?;
            Some(DeviceMetrics {
                linked: d.jid.is_some(),
                online: line.online.load(Ordering::Relaxed),
                restricted: d.restricted_until.is_some(),
                waiting: d.waiting,
                sent: read(&line.counts.sent),
                received: read(&line.counts.received),
                failed: read(&line.counts.failed),
                unreadable: read(&line.counts.unreadable),
                id: d.id,
            })
        });
        let devices = devices.collect();
        let sql = "SELECT count(*) FROM deliveries WHERE next_at IS NOT NULL";
        let waiting = self.store.read(|c| c.query_row(sql, [], |r| r.get(0))).await?;
        let core = self.arc();
        let system = tokio::task::spawn_blocking(move || core.system()).await.map_err(anyhow::Error::from)?;
        Ok(Metrics {
            version: env!("CARGO_PKG_VERSION"),
            started_at: self.health.started_at,
            uptime_seconds: self.health.started.elapsed().as_secs(),
            devices,
            webhooks: WebhookMetrics {
                delivered: read(&self.health.webhooks_delivered),
                refused: read(&self.health.webhooks_refused),
                waiting,
            },
            bucket: self.media.bucket.as_ref().map(|b| b.metrics()),
            postgres: self.mirror.as_ref().map(|m| m.metrics()).transpose()?,
            faults: crate::guard::FAULTS.load(Ordering::Relaxed),
            system,
        })
    }
}

impl Metrics {
    /// The text format of Prometheus.
    pub fn prometheus(&self) -> String {
        let mut out = String::new();
        let mut family = |name: &str, kind: &str, help: &str, values: Vec<(String, f64)>| {
            let _ = writeln!(out, "# HELP wigwag_{name} {help}\n# TYPE wigwag_{name} {kind}");
            for (labels, value) in values {
                let _ = writeln!(out, "wigwag_{name}{labels} {value}");
            }
        };
        let one = |value: f64| vec![(String::new(), value)];
        let each = |value: fn(&DeviceMetrics) -> f64| {
            let quoted = |id: &str| id.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
            self.devices.iter().map(|d| (format!("{{device=\"{}\"}}", quoted(&d.id)), value(d))).collect()
        };
        family("build_info", "gauge", "The running version.", vec![(format!("{{version=\"{}\"}}", self.version), 1.0)]);
        family("uptime_seconds", "gauge", "Time since the start.", one(self.uptime_seconds as f64));
        family("device_linked", "gauge", "Whether a number is linked.", each(|d| d.linked.into()));
        family("device_online", "gauge", "Whether the device is connected to WhatsApp.", each(|d| d.online.into()));
        let help = "Whether WhatsApp keeps the number from starting new chats.";
        family("device_restricted", "gauge", help, each(|d| d.restricted.into()));
        family("messages_waiting", "gauge", "Messages in the queue.", each(|d| d.waiting as f64));
        family("messages_sent_total", "counter", "Messages that WhatsApp accepted.", each(|d| d.sent as f64));
        family("messages_received_total", "counter", "Messages that came in.", each(|d| d.received as f64));
        family("messages_failed_total", "counter", "Messages that were not sent.", each(|d| d.failed as f64));
        let help = "Messages that came without their words.";
        family("messages_unreadable_total", "counter", help, each(|d| d.unreadable as f64));
        let answers = [("delivered", self.webhooks.delivered), ("refused", self.webhooks.refused)];
        let answers = answers.map(|(name, n)| (format!("{{result=\"{name}\"}}"), n as f64)).to_vec();
        family("webhook_attempts_total", "counter", "Webhook requests by result.", answers);
        family("webhook_waiting", "gauge", "Webhook requests still to be made.", one(self.webhooks.waiting as f64));
        if let Some(bucket) = &self.bucket {
            family("bucket_waiting", "gauge", "Files that are not in the bucket yet.", one(bucket.waiting as f64));
            let help = "Whether the last attempt to reach the bucket worked.";
            family("bucket_up", "gauge", help, one(bucket.error.is_none().into()));
        }
        if let Some(copy) = &self.postgres {
            let help = "Changed rows that are not in PostgreSQL yet.";
            family("postgres_waiting", "gauge", help, one(copy.waiting as f64));
            let help = "Whether the last attempt to copy to PostgreSQL worked.";
            family("postgres_up", "gauge", help, one(copy.error.is_none().into()));
        }
        let s = &self.system;
        family("faults_total", "counter", "Faults in Wigwag.", one(self.faults as f64));
        family("cpu_seconds_total", "counter", "Processor time used.", one(s.cpu_seconds));
        family("memory_bytes", "gauge", "Memory in use.", one(s.memory_bytes as f64));
        family("disk_free_bytes", "gauge", "Free space where the data is kept.", one(s.disk_free_bytes as f64));
        family("disk_total_bytes", "gauge", "Size of the disk that holds the data.", one(s.disk_total_bytes as f64));
        let folders = s.folders.iter().map(|(name, size)| (format!("{{folder=\"{name}\"}}"), *size as f64));
        family("folder_bytes", "gauge", "Space used by the data.", folders.collect());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limit_of_open_files_is_as_high_as_the_system_allows() {
        let now = more_open_files();
        assert_eq!(now, rustix::process::getrlimit(rustix::process::Resource::Nofile).maximum);
    }
}
