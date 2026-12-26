//! Everything in one file: `backup` for a new server, sealed with a password, and `export` to read with other programs.

use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use jiff::Timestamp;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::core::now;
use crate::engine::moved;
use crate::moves::counted;
use crate::schedule::Plan;
use crate::sealed::{Opened, Sealer, WORK};
use crate::settings::env;
use crate::store::Store;

const HELP: &str = "Everything in one file. Wigwag can keep running while you make one.

  wigwag backup [file] [--without-files]
              Numbers, messages, settings and files, sealed with a password. Without a name
              it is written here as wigwag-<date>.tar.gz.age. A folder is fine too, and - writes
              to the output, for another program.
  wigwag restore <file> [--look]
              Puts a backup into the empty data folder of a new server, without a new QR code.
              With --look it only opens the file and says what is in it.
  wigwag export [file] [--without-files]
              Messages, chats, contacts and the rest as JSON Lines, to read with other programs.
              Not sealed, and without the keys of your numbers.

The password comes from WIGWAG_BACKUP_PASSWORD, or Wigwag asks for it. Nobody can open a backup
without it. The file has the format of age (https://age-encryption.org), so `age --decrypt` opens
it as well.";

const DATABASE: &str = "wigwag.db";
const SESSIONS: &str = "sessions.db";
const ABOUT: &str = "wigwag.json";
/// Shorter ones can be guessed by a program that tries them all.
const SHORTEST: usize = 12;

/// Holds the unsealed copies while a file is made. Only this user can look inside, and it goes when the work ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(within: &Path) -> Result<Self> {
        let folder = within.join(format!(".wigwag-{}", Uuid::new_v4().simple()));
        let mut new = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut new, 0o700);
        new.create(&folder).with_context(|| format!("cannot write in {}", within.display()))?;
        Ok(Self(folder))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

type Archive<W> = tar::Builder<GzEncoder<W>>;

fn archive<W: Write>(to: W) -> Archive<W> {
    tar::Builder::new(GzEncoder::new(to, Compression::fast()))
}

fn add(to: &mut Archive<impl Write>, name: &str, size: u64, from: impl Read) -> Result<()> {
    let mut head = tar::Header::new_gnu();
    head.set_size(size);
    head.set_mode(0o600);
    head.set_mtime(now().unsigned_abs());
    to.append_data(&mut head, name, from).with_context(|| format!("cannot add {name}"))
}

fn add_file(to: &mut Archive<impl Write>, name: &str, path: &Path) -> Result<()> {
    let file = File::open(path)?;
    add(to, name, file.metadata()?.len(), file)
}

/// The database as it is at this moment, also while a running gateway writes to it. Deleted rows are not in the copy.
fn copy(from: &Path, to: &Path) -> Result<()> {
    let db = Connection::open_with_flags(from, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_secs(30))?;
    let to = to.to_str().context("the data folder needs a UTF-8 path")?;
    db.execute("VACUUM INTO ?1", [to]).with_context(|| format!("cannot copy {}", from.display()))?;
    Ok(())
}

/// Everything in the folder besides the databases, with its name inside it.
fn others(folder: &Path, under: &str, found: &mut Vec<(String, PathBuf)>) -> Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else { continue };
        let passing = name.starts_with('.') || name.starts_with(DATABASE) || name.starts_with(SESSIONS);
        // Earlier backups that somebody keeps in the same folder would make each one twice as large as the last.
        if passing || [".part", ".new", ".age", ".tar.gz"].iter().any(|end| name.ends_with(end)) {
            continue;
        }
        // A file can be gone again by now.
        let Ok(about) = std::fs::metadata(entry.path()) else { continue };
        let inside = if under.is_empty() { name } else { format!("{under}/{name}") };
        if about.is_dir() {
            others(&entry.path(), &inside, found)?;
        } else if about.is_file() {
            found.push((inside, entry.path()));
        }
    }
    Ok(())
}

fn add_others(to: &mut Archive<impl Write>, data: &Path, media: bool, only_media: bool) -> Result<usize> {
    let mut found = Vec::new();
    others(data, "", &mut found)?;
    let mut count = 0;
    for (name, path) in found {
        let is_media = name.starts_with("media/");
        if (is_media && !media) || (!is_media && only_media) {
            continue;
        }
        match File::open(&path) {
            Ok(file) => add(to, &name, file.metadata()?.len(), file)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
        count += usize::from(is_media);
    }
    Ok(count)
}

/// Writes a backup and says how many files of messages are in it.
pub fn make<W: Write>(data: &Path, to: W, password: &str, work: u8, media: bool) -> Result<(W, usize)> {
    let scratch = Scratch::new(data)?;
    let mut to = archive(Sealer::new(to, password, work)?);
    let about = json!({ "made_by": concat!("wigwag ", env!("CARGO_PKG_VERSION")), "made_at": now(), "files": media });
    let about = about.to_string();
    add(&mut to, ABOUT, about.len() as u64, about.as_bytes())?;
    // The sessions first. A message that comes in between is then known, and WhatsApp may bring it again.
    for name in [SESSIONS, DATABASE] {
        let (from, copied) = (data.join(name), scratch.0.join(name));
        if name == SESSIONS && !from.is_file() {
            continue;
        }
        copy(&from, &copied)?;
        add_file(&mut to, name, &copied)?;
        std::fs::remove_file(copied)?;
    }
    let files = add_others(&mut to, data, media, false)?;
    Ok((to.into_inner()?.finish()?.finish()?, files))
}

#[derive(Debug, Default, PartialEq)]
pub struct Restored {
    pub made_at: i64,
    pub made_by: String,
    pub files: bool,
    /// The name and the phone number of each device.
    pub numbers: Vec<(String, String)>,
    pub messages: i64,
    /// Messages that were on their way out, and are not sent by themselves.
    pub waiting: usize,
    pub blasts: usize,
    pub schedules: usize,
}

const UNSURE: &str = "It was waiting when the backup was made, so it may have gone out after that.";

/// What the old server did after the backup is not known here. So nothing that may have happened already happens again.
fn set_aside(c: &Connection, report: &mut Restored) -> rusqlite::Result<()> {
    let at = now();
    report.waiting = c.execute(
        "UPDATE messages SET state = -1, error_code = 'RESTORED', error = ?1, updated_at = ?2
         WHERE from_me = 1 AND state IN (0, 1) AND coalesce(send_at, 0) <= ?2 AND coalesce(error_code, '') <> ?3",
        params![UNSURE, at, crate::limits::WAITS],
    )?;
    report.blasts = c.execute(
        "UPDATE blasts SET status = 'paused', next_at = NULL, updated_at = ?2,
            last_error = 'It ran when the backup was made. Some of these people may have got it after that.'
         WHERE status IN ('running', 'waiting') AND starts_at <= ?2",
        params![UNSURE, at],
    )?;
    let sql = "SELECT id, plan FROM schedules WHERE status = 'active' AND next_run_at <= ?1";
    let due: Vec<(String, String)> =
        c.prepare(sql)?.query_map([at], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    report.schedules = due.len();
    for (id, plan) in due {
        let next = serde_json::from_str::<Plan>(&plan).ok().and_then(|plan| plan.next(at));
        c.execute(
            "UPDATE schedules SET next_run_at = ?2, updated_at = ?3, last_error = ?4,
                status = CASE WHEN ?2 IS NULL THEN 'failed' ELSE status END WHERE id = ?1",
            params![id, next, at, "Its time passed between the backup and now, so this run was left out."],
        )?;
    }
    Ok(())
}

fn whole(file: &Path) -> Result<Connection> {
    let db = Connection::open(file)?;
    let answer: String = db.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    ensure!(answer == "ok", "{} in this backup is damaged: {answer}", file.file_name().unwrap_or_default().display());
    Ok(db)
}

/// Waits until nothing has the database open any more and brings it into one file, so moving it cannot lose a part.
async fn closed(file: &Path) -> Result<()> {
    let c = Connection::open(file)?;
    c.busy_timeout(Duration::ZERO)?;
    for _ in 0..400 {
        let mode = c.query_row("PRAGMA journal_mode = DELETE", [], |r| r.get::<_, String>(0));
        if mode.is_ok_and(|mode| mode == "delete") {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    bail!("{} stays open in another program", file.display())
}

/// Opens a backup, checks all of it and makes it ready. With `look`, nothing of it stays.
pub async fn restore(data: &Path, from: impl BufRead, password: &str, look: bool) -> Result<Restored> {
    let scratch = Scratch::new(data)?;
    let at = |name: &str| scratch.0.join(name);
    let mut files = tar::Archive::new(GzDecoder::new(Opened::new(from, password)?));
    for file in files.entries()? {
        let mut file = file?;
        ensure!(file.header().entry_type().is_file(), "This is not a backup of Wigwag.");
        ensure!(file.unpack_in(&scratch.0)?, "This is not a backup of Wigwag.");
    }
    // The last part proves that nothing is missing.
    std::io::copy(&mut files.into_inner(), &mut std::io::sink())?;
    let about = std::fs::read(at(ABOUT)).ok().and_then(|text| serde_json::from_slice::<Value>(&text).ok());
    let about = about.filter(|_| at(DATABASE).is_file()).context("This is not a backup of Wigwag.")?;
    let mut report = Restored {
        made_at: about["made_at"].as_i64().unwrap_or(0),
        made_by: about["made_by"].as_str().unwrap_or_default().into(),
        files: about["files"].as_bool().unwrap_or(false),
        ..Default::default()
    };
    whole(&at(DATABASE))?;
    let sessions = at(SESSIONS).is_file();
    if sessions {
        whole(&at(SESSIONS))?;
    }
    let mut report = {
        // It may come from an older version, and opening it brings it up to date.
        let store = Store::open(&at(DATABASE))?;
        store
            .write(move |c| {
                let mut list = c.prepare("SELECT id, coalesce(jid, '') FROM devices ORDER BY created_at")?;
                report.numbers =
                    list.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
                report.messages = c.query_row("SELECT count(*) FROM messages", [], |r| r.get(0))?;
                set_aside(c, &mut report)?;
                Ok(report)
            })
            .await?
    };
    for (_, number) in &mut report.numbers {
        *number = number.split([':', '@']).next().unwrap_or_default().to_owned();
    }
    if look {
        return Ok(report);
    }
    if sessions {
        moved::renew(&at(SESSIONS)).await?;
        closed(&at(SESSIONS)).await?;
    }
    closed(&at(DATABASE)).await?;
    std::fs::remove_file(at(ABOUT))?;
    let mut names: Vec<_> =
        std::fs::read_dir(&scratch.0)?.map(|f| Ok(f?.file_name())).collect::<std::io::Result<_>>()?;
    for name in &names {
        ensure!(!data.join(name).exists(), "{} is there already. Choose an empty folder.", data.join(name).display());
    }
    #[cfg(unix)]
    rustix::fs::sync();
    // The database last: with it the folder counts as filled, and until then this can start again.
    names.sort_by_key(|name| name == DATABASE);
    for name in names {
        std::fs::rename(scratch.0.join(&name), data.join(&name))?;
    }
    Ok(report)
}

/// Tables that hold what opens something, or only help the program.
const LEFT_OUT: &[&str] = &["keys", "key_limits", "key_uses", "key_sends", "sessions", "link_pages"];
const HIDDEN: &[&str] = &["raw", "request_hash", "idempotency_key", "request_key", "session", "proxy"];
/// Columns that hold JSON. A message that only looks like it stays text.
const JSON: &[&str] = &["settings", "content", "extras", "metadata", "options", "config", "data", "plan", "variables"];

const READ_ME: &str = "This is everything a Wigwag gateway stored, for other programs.

One line of JSON for each row. Times are Unix seconds in UTC, or milliseconds when the name ends in _ms.
device_id is the name of the number in the API. The files of messages are in the folder media, and the
messages name them.

The keys of the numbers and of the API are not in here. A backup has them: wigwag backup.
This file is not sealed. Whoever has it can read the messages.
";

fn rows(c: &Connection, table: &str, to: &mut impl Write) -> Result<usize> {
    let mut statement = c.prepare(&format!("SELECT * FROM \"{table}\""))?;
    let names: Vec<String> = statement.column_names().map(str::to_owned).collect();
    let (mut rows, mut count) = (statement.query([])?, 0);
    while let Some(row) = rows.next()? {
        let mut line = Map::new();
        for (n, name) in names.iter().enumerate().filter(|(_, name)| !HIDDEN.contains(&name.as_str())) {
            let value = match row.get_ref(n)? {
                ValueRef::Null | ValueRef::Blob(_) => continue,
                ValueRef::Integer(state) if name == "state" && matches!(table, "messages" | "steps") => {
                    crate::outbox::state_name(state).into()
                }
                ValueRef::Integer(n) => n.into(),
                ValueRef::Real(n) => n.into(),
                ValueRef::Text(text) => {
                    let text = String::from_utf8_lossy(text);
                    let read = JSON.contains(&name.as_str()).then(|| serde_json::from_str(&text).ok()).flatten();
                    read.unwrap_or_else(|| text.into())
                }
            };
            line.insert(name.clone(), value);
        }
        serde_json::to_writer(&mut *to, &line)?;
        to.write_all(b"\n")?;
        count += 1;
    }
    Ok(count)
}

/// Writes the export and says how many rows and files are in it.
pub fn export<W: Write>(data: &Path, to: W, media: bool) -> Result<(W, usize, usize)> {
    let scratch = Scratch::new(data)?;
    let copied = scratch.0.join(DATABASE);
    copy(&data.join(DATABASE), &copied)?;
    let c = Connection::open(copied)?;
    let sql = "SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT GLOB 'sqlite_*' AND name NOT GLOB 'words*' ORDER BY name";
    let tables: Vec<String> = c.prepare(sql)?.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
    let mut to = archive(to);
    add(&mut to, "README.txt", READ_ME.len() as u64, READ_ME.as_bytes())?;
    let mut all = 0;
    for table in tables.iter().filter(|t| !LEFT_OUT.contains(&t.as_str())) {
        let name = format!("{table}.jsonl");
        let path = scratch.0.join(&name);
        let mut lines = BufWriter::new(File::create(&path)?);
        all += rows(&c, table, &mut lines)?;
        lines.into_inner()?.sync_data()?;
        add_file(&mut to, &name, &path)?;
        std::fs::remove_file(path)?;
    }
    let files = if media { add_others(&mut to, data, true, true)? } else { 0 };
    Ok((to.into_inner()?.finish()?, all, files))
}

/// Where the file goes. It gets its name when it is complete.
enum Target {
    Output(std::io::Stdout),
    File(BufWriter<File>, PathBuf),
}

impl Target {
    fn new(named: Option<&str>, kind: &str, end: &str) -> Result<Self> {
        if named == Some("-") {
            ensure!(!std::io::stdout().is_terminal(), "The output is this terminal. Add > and a file name.");
            return Ok(Self::Output(std::io::stdout()));
        }
        let usual = format!("{kind}-{}.{end}", Timestamp::now().strftime("%Y-%m-%d-%H%M"));
        let path = match named.map(PathBuf::from) {
            Some(folder) if folder.is_dir() => folder.join(usual),
            Some(file) => file,
            None => usual.into(),
        };
        ensure!(!path.exists(), "{} is there already.", path.display());
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let part = Self::part(&path);
        let file = options.open(&part).with_context(|| format!("cannot write {}", part.display()))?;
        Ok(Self::File(BufWriter::with_capacity(1 << 18, file), path))
    }

    fn part(path: &Path) -> PathBuf {
        let mut name = path.as_os_str().to_owned();
        name.push(".part");
        name.into()
    }

    fn done(self) -> Result<String> {
        match self {
            Self::Output(mut out) => {
                out.flush()?;
                Ok("the output".into())
            }
            Self::File(file, path) => {
                let file = file.into_inner()?;
                file.sync_all()?;
                let size = file.metadata()?.len() as f64 / 1e6;
                std::fs::rename(Self::part(&path), &path)?;
                Ok(format!("{} ({size:.1} MB)", path.display()))
            }
        }
    }
}

impl Write for Target {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Output(out) => out.write(bytes),
            Self::File(file, _) => file.write(bytes),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Output(out) => out.flush(),
            Self::File(file, _) => file.flush(),
        }
    }
}

/// Asks without showing what is typed.
fn ask(question: &str) -> Result<String> {
    use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr};
    let input = std::io::stdin();
    ensure!(input.is_terminal(), "Set WIGWAG_BACKUP_PASSWORD, because there is no terminal to ask for the password.");
    eprint!("{question}: ");
    let usual = tcgetattr(&input)?;
    let mut quiet = usual.clone();
    quiet.local_modes.remove(LocalModes::ECHO);
    tcsetattr(&input, OptionalActions::Now, &quiet)?;
    let mut answer = String::new();
    let read = input.lock().read_line(&mut answer);
    tcsetattr(&input, OptionalActions::Now, &usual)?;
    eprintln!();
    read?;
    Ok(answer.trim_end_matches(['\r', '\n']).to_owned())
}

fn password(new: bool) -> Result<String> {
    let given = env(&["WIGWAG_BACKUP_PASSWORD"]);
    let asked = given.is_none();
    let password = given.map_or_else(|| ask("Password of the backup"), Ok)?;
    if new {
        ensure!(password.chars().count() >= SHORTEST, "The password needs {SHORTEST} characters or more.");
        ensure!(!asked || ask("Once more")? == password, "The two passwords are not the same.");
    }
    Ok(password)
}

/// `wigwag backup`, `restore` and `export`.
pub async fn run(command: &str, args: &[String], data: &Path) -> Result<()> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{HELP}");
        return Ok(());
    }
    let flags = if command == "restore" { "--look" } else { "--without-files" };
    let named: Vec<&str> = args.iter().map(String::as_str).filter(|a| *a == "-" || !a.starts_with('-')).collect();
    if let Some(other) = args.iter().find(|a| a.starts_with('-') && *a != "-" && *a != flags) {
        bail!("There is no option {other}. `wigwag {command} --help` shows what there is.");
    }
    ensure!(named.len() <= 1, "Name one file.");
    let flag = args.iter().any(|a| a == flags);
    if command == "restore" {
        let file = *named.first().context("Name the backup: wigwag restore <file>")?;
        return put_back(data, file, flag).await;
    }
    let is_there = data.join(DATABASE).is_file();
    ensure!(is_there, "There is no Wigwag in {}. Name its folder with WIGWAG_DATA.", data.display());
    let started = std::time::Instant::now();
    let made = |to: Target, what: String| -> Result<()> {
        eprintln!("{} holds {what}. It took {:.1} s.", to.done()?, started.elapsed().as_secs_f64());
        Ok(())
    };
    if command == "export" {
        let to = Target::new(named.first().copied(), "wigwag-export", "tar.gz")?;
        let (to, rows, files) = export(data, to, !flag)?;
        return made(to, format!("{} and {}", counted(rows, "row"), counted(files, "file")));
    }
    let password = password(true)?;
    let to = Target::new(named.first().copied(), "wigwag", "tar.gz.age")?;
    let (to, files) = make(data, to, &password, WORK, !flag)?;
    let files = if flag { "no files of messages".into() } else { counted(files, "file") };
    made(to, format!("the numbers with their keys, the messages, the settings and {files}"))
}

async fn put_back(data: &Path, file: &str, look: bool) -> Result<()> {
    let filled = data.join(DATABASE).exists() || data.join(SESSIONS).exists();
    ensure!(look || !filled, "There is a Wigwag in {} already. Choose an empty folder.", data.display());
    let password = if file == "-" {
        env(&["WIGWAG_BACKUP_PASSWORD"]).context("Set WIGWAG_BACKUP_PASSWORD, because the input is the backup.")?
    } else {
        password(false)?
    };
    let from: Box<dyn Read> = match file {
        "-" => Box::new(std::io::stdin()),
        file => Box::new(File::open(file).with_context(|| format!("cannot open {file}"))?),
    };
    std::fs::create_dir_all(data).with_context(|| format!("create {}", data.display()))?;
    #[cfg(unix)]
    std::fs::set_permissions(data, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    let found = restore(data, BufReader::with_capacity(1 << 18, from), &password, look).await?;
    let made_at = Timestamp::from_second(found.made_at).unwrap_or_default().strftime("%Y-%m-%d %H:%M UTC").to_string();
    println!("A backup of {}, made on {made_at}.\n", found.made_by);
    for (name, number) in &found.numbers {
        println!("  {name:<20} {}", if number.is_empty() { "not linked" } else { number });
    }
    println!("\n{} in the history.", counted(usize::try_from(found.messages)?, "message"));
    if !found.files {
        println!("The files of messages were left out when it was made.");
    }
    if look {
        println!("\nThe file is complete. Nothing was changed.");
        return Ok(());
    }
    if found.waiting + found.blasts + found.schedules > 0 {
        println!("\nNot done by itself, because the old server may have done it after the backup:");
    }
    if found.waiting > 0 {
        println!("  - {}. The outbox shows them as failed.", counted(found.waiting, "waiting message"));
    }
    if found.blasts > 0 {
        println!("  - {}, now paused.", counted(found.blasts, "blast"));
    }
    if found.schedules > 0 {
        println!("  - The missed runs of {}.", counted(found.schedules, "schedule"));
    }
    println!("\nStop the old Wigwag for good: WhatsApp ends a link that two programs use at once.");
    println!("Then start this one. API keys, logins and webhooks are the same as before.");
    Ok(())
}
