//! `wigwag doctor`: looks at this installation and says what to do about each thing it finds.

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

use crate::core::now;
use crate::engine::linked;
use crate::settings;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Fine,
    /// It runs, and somebody should look at this.
    Look,
    /// Something does not work until it is repaired.
    Broken,
}

#[derive(Debug)]
pub struct Finding {
    pub level: Level,
    pub what: String,
    /// What to do about it.
    pub todo: Option<String>,
}

fn fine(what: impl Into<String>) -> Finding {
    Finding { level: Level::Fine, what: what.into(), todo: None }
}

fn look(what: impl Into<String>, todo: impl Into<String>) -> Finding {
    Finding { level: Level::Look, what: what.into(), todo: Some(todo.into()) }
}

fn broken(what: impl Into<String>, todo: impl Into<String>) -> Finding {
    Finding { level: Level::Broken, what: what.into(), todo: Some(todo.into()) }
}

const GB: u64 = 1024 * 1024 * 1024;

fn folder(data: &Path) -> Vec<Finding> {
    let shown = data.display();
    let mut found = Vec::new();
    let trial = data.join(format!("doctor-{}", uuid::Uuid::new_v4().simple()));
    match std::fs::write(&trial, b"x").and_then(|()| std::fs::remove_file(&trial)) {
        Ok(()) => found.push(fine(format!("The data folder {shown} can be written."))),
        Err(e) => found.push(broken(
            format!("The data folder {shown} cannot be written: {e}."),
            "Give the user that runs Wigwag this folder, or set WIGWAG_DATA to another one.",
        )),
    }
    #[cfg(unix)]
    if let Ok(about) = std::fs::metadata(data)
        && std::os::unix::fs::PermissionsExt::mode(&about.permissions()) & 0o077 != 0
    {
        let todo = format!("Run: chmod 700 {shown}");
        found.push(look(
            "Other users of this computer can open the data folder. It holds the keys of your numbers.",
            todo,
        ));
    }
    #[cfg(unix)]
    if let Ok(disk) = rustix::fs::statvfs(data) {
        let free = disk.f_bavail * disk.f_frsize;
        let text = format!("{:.1} GB free on the disk.", free as f64 / GB as f64);
        found.push(match free {
            _ if free < GB / 5 => broken(text, "Make room. Without it no message can be stored, so none is accepted."),
            _ if free < 2 * GB => look(
                text,
                "Make room soon, or let old files go with WIGWAG_KEEP_FILES_DAYS and WIGWAG_KEEP_EVENTS_DAYS.",
            ),
            _ => fine(text),
        });
    }
    found
}

/// Reads only, so it is safe while the server runs.
fn stored(file: &Path) -> rusqlite::Result<Vec<Finding>> {
    let c = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    c.busy_timeout(Duration::from_secs(5))?;
    let state: String = c.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    let mut found = vec![if state == "ok" {
        fine("The database is whole.")
    } else {
        broken(format!("The database is damaged: {state}."), "Stop Wigwag, copy the data folder, and restore a backup.")
    }];
    let count = |sql: &str, value: i64| c.query_row(sql, [value], |r| r.get::<_, i64>(0));
    let mut devices = c.prepare("SELECT id, jid IS NOT NULL, restricted_until FROM devices ORDER BY id")?;
    let all: Vec<(String, bool, Option<i64>)> =
        devices.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
    if all.is_empty() {
        found.push(look("No device yet.", "Make one with POST /v1/devices and link it with a QR code."));
    }
    for (id, linked, restricted) in all {
        if !linked {
            found.push(look(format!("Device {id} is not linked."), "Ask for a QR code or a pairing code and link it."));
        } else if restricted.is_some_and(|until| until > now()) {
            let todo = "Chats that exist go on. Start new ones from another number until WhatsApp ends this.";
            found.push(look(format!("WhatsApp keeps device {id} from starting new chats."), todo));
        } else {
            found.push(fine(format!("Device {id} is linked.")));
        }
    }
    let stuck = count(
        "SELECT count(*) FROM messages WHERE from_me = 1 AND state IN (0, 1) AND coalesce(send_at, created_at) < ?1",
        now() - 3600,
    )?;
    if stuck > 0 {
        let todo = "Read GET /v1/devices/{device}/messages/{id}/story of one of them. It says why.";
        found.push(look(format!("{stuck} messages have waited for more than an hour."), todo));
    }
    let refused = count("SELECT count(*) FROM deliveries WHERE next_at IS NOT NULL AND created_at < ?1", now() - 600)?;
    if refused > 0 {
        let last: Option<String> = c.query_row(
            "SELECT coalesce(error, 'It answered with ' || status) FROM deliveries WHERE next_at IS NOT NULL ORDER BY seq LIMIT 1",
            [],
            |r| r.get(0),
        )?;
        let why = last.map_or(String::new(), |l| format!(" The oldest: {l}"));
        let todo = "Repair the receiver. Wigwag goes on trying, and what it gave up on can be sent again.";
        found.push(look(format!("{refused} events wait for a webhook that does not take them.{why}"), todo));
    }
    Ok(found)
}

async fn running(listen: &str) -> Finding {
    // A server on every address is reached here through this computer itself.
    let near = listen.replace("0.0.0.0", "127.0.0.1").replace("[::]", "[::1]");
    let client = crate::tls::client(crate::tls::trusting()).no_proxy().timeout(Duration::from_secs(5)).build();
    let Ok(client) = client else { return broken("The HTTP client did not start.", "Report this as a bug.") };
    match client.get(format!("http://{near}/health")).send().await {
        Ok(answer) if answer.status().is_success() => fine(format!("Wigwag answers on http://{near}.")),
        Ok(answer) => broken(
            format!("Something else answers on http://{near} with {}.", answer.status()),
            "Stop the other program, or give Wigwag another port with WIGWAG_LISTEN.",
        ),
        Err(_) => look(format!("Wigwag is not running on http://{near}."), "Start it with `wigwag`."),
    }
}

async fn bucket() -> Option<Finding> {
    let place = settings::bucket()?;
    let tried = async { crate::bucket::Remote::open(&place)?.try_it().await };
    Some(match tried.await {
        Ok(()) => fine(format!("The bucket {} takes files and gives them back.", place.bucket)),
        Err(e) => broken(
            format!("The bucket {} does not work: {}.", place.bucket, format!("{e:#}").trim_end_matches('.')),
            "Compare the WIGWAG_S3_ settings with your storage. Until then files stay on this disk.",
        ),
    })
}

async fn postgres(data: &Path) -> Option<Finding> {
    let todo = "Compare WIGWAG_POSTGRES with your server. Until then changes wait in the data folder.";
    let place = match settings::postgres() {
        Ok(place) => place?,
        Err(e) => return Some(broken(format!("PostgreSQL cannot be reached: {e:#}."), todo)),
    };
    let (at, file) = (place.address.to_string(), data.join("wigwag.db"));
    let look = move || {
        let known = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY).ok();
        let gateway = known.and_then(|c| crate::mirror::gateway(&c).ok().flatten());
        place.try_it(gateway.as_deref())
    };
    let tried = tokio::task::spawn_blocking(look).await.map_err(anyhow::Error::from).and_then(|r| r);
    Some(match tried {
        Ok(()) => fine(format!("PostgreSQL takes the copy at {at}.")),
        Err(e) => {
            broken(format!("PostgreSQL does not take the copy: {}.", format!("{e:#}").trim_end_matches('.')), todo)
        }
    })
}

async fn whatsapp() -> Finding {
    let folder = std::env::temp_dir().join(format!("doctor-{}", uuid::Uuid::new_v4().simple()));
    let made = std::fs::create_dir_all(&folder);
    let report = linked::check(&folder, Duration::from_secs(40)).await;
    if made.is_ok() {
        let _ = std::fs::remove_dir_all(&folder);
    }
    let todo = "Look at the internet connection, a firewall for port 443, and the clock of this computer.";
    match report {
        Ok(report) if report.ok => fine("WhatsApp answers and would link a number."),
        Ok(_) => broken("WhatsApp did not offer a QR code.", todo),
        Err(e) => broken(format!("WhatsApp cannot be reached: {e}."), todo),
    }
}

/// Everything but the connection to WhatsApp, which takes longest.
pub async fn local(data: &Path, listen: &str) -> Vec<Finding> {
    let mut found: Vec<Finding> = settings::unknown()
        .into_iter()
        .map(|name| look(format!("There is no setting {name}."), "Compare its spelling with the README."))
        .collect();
    if !data.is_dir() {
        let todo = "Start `wigwag` once, or set WIGWAG_DATA to the folder you mean.";
        found.push(broken(format!("There is no data folder {}.", data.display()), todo));
        return found;
    }
    found.extend(folder(data));
    let file = data.join("wigwag.db");
    if file.is_file() {
        let looked = tokio::task::spawn_blocking(move || stored(&file)).await;
        match looked.map_err(|e| e.to_string()).and_then(|r| r.map_err(|e| e.to_string())) {
            Ok(more) => found.extend(more),
            Err(e) => {
                found.push(broken(format!("The database cannot be read: {e}."), "Run this as the user of Wigwag."))
            }
        }
    }
    found.push(running(listen).await);
    found
}

/// Prints what it finds. False when something is broken.
pub async fn run(data: &Path, listen: &str, offline: bool) -> bool {
    let (mut found, files, copy, outside) = tokio::join!(local(data, listen), bucket(), postgres(data), async {
        if offline { None } else { Some(whatsapp().await) }
    });
    found.extend(files.into_iter().chain(copy).chain(outside));
    for f in &found {
        let mark = match f.level {
            Level::Fine => "  ok      ",
            Level::Look => "  look    ",
            Level::Broken => "  broken  ",
        };
        println!("{mark}{}", f.what);
        if let Some(todo) = &f.todo {
            println!("          {todo}");
        }
    }
    let count = |level: Level| found.iter().filter(|f| f.level == level).count();
    println!("\n{} broken, {} to look at, {} fine.", count(Level::Broken), count(Level::Look), count(Level::Fine));
    count(Level::Broken) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    #[tokio::test]
    async fn it_names_what_is_wrong_and_what_to_do() {
        let dir = tempfile::tempdir().unwrap();
        // Nothing listens on this port of this computer.
        let nobody = "127.0.0.1:9";
        let missing = local(&dir.path().join("none"), nobody).await;
        assert!(missing.iter().any(|f| f.level == Level::Broken && f.what.contains("no data folder")));

        let store = Store::open(&dir.path().join("wigwag.db")).unwrap();
        let empty = local(dir.path(), nobody).await;
        assert!(empty.iter().any(|f| f.what == "The database is whole."), "{empty:?}");
        assert!(empty.iter().any(|f| f.what == "No device yet."), "{empty:?}");
        assert!(empty.iter().any(|f| f.what.starts_with("Wigwag is not running")), "{empty:?}");

        let row = "INSERT INTO devices (id, session, jid, created_at) VALUES ('shop', 1, 'x', 0);
            INSERT INTO devices (id, session, created_at) VALUES ('new', 2, 0);
            INSERT INTO messages (device_id, id, chat, from_me, kind, state, created_at, updated_at)
                VALUES ('shop', 'A', 'x', 1, 'text', 0, 1, 1);
            INSERT INTO deliveries (request_id, webhook_id, url, device_id, event, body, next_at, status, created_at)
                VALUES ('r', 'w', 'u', 'shop', 'message', '{}', 1, 502, 1);";
        store.write(move |c| c.execute_batch(row)).await.unwrap();
        let found = local(dir.path(), nobody).await;
        let says = |text: &str| found.iter().any(|f| f.what.contains(text));
        assert!(says("Device shop is linked.") && says("Device new is not linked."), "{found:?}");
        assert!(says("1 messages have waited") && says("The oldest: It answered with 502"), "{found:?}");
        assert!(found.iter().filter(|f| f.level != Level::Fine).all(|f| f.todo.is_some()));
    }
}
