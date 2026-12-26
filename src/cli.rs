//! What the program does besides running: `check`, and `move` for numbers of another gateway.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};

use crate::core::{Core, Settings};
use crate::engine::Engine;
use crate::moves::{self, Old};
use crate::settings;
use crate::store::Store;

const HELP: &str = "Moves the numbers of another gateway here, without a new QR code.

  wigwag move [folder] [--dry-run] [--yes] [--untested]

  folder      Where the other gateway keeps its data. Leave it out and Wigwag looks for it,
              also in Docker.
  --dry-run   Show what would come along and change nothing.
  --yes       Do not ask.
  --untested  Move also when the other gateway is newer than Wigwag was tested with, or when
              no key of a number can be read.

The old folder is only read. It reads GOWA and WuzAPI with SQLite today, and others follow.";

/// Finds the other gateway: the named folder, else one in Docker, else one near this folder.
fn find(named: Option<&str>, scratch: &Path) -> Result<Old> {
    if let Some(folder) = named {
        return moves::read(Path::new(folder), scratch);
    }
    let mut found = moves::containers();
    if found.len() > 1 {
        let list: Vec<_> =
            found.iter().map(|c| format!("  wigwag move {}   ({})", c.folder.display(), c.name)).collect();
        bail!("There is more than one gateway in Docker. Choose one:\n{}", list.join("\n"));
    }
    if let Some(container) = found.pop() {
        let mut old = moves::read(&container.folder, scratch)?;
        // The settings of a container come from its environment and not from a file.
        if !container.env.is_empty() {
            (old.settings, old.left) = moves::settings(&container.env);
        }
        old.container = Some((container.name, container.running));
        return Ok(old);
    }
    let near = [
        ".",
        "..",
        "gowa",
        "../gowa",
        "go-whatsapp-web-multidevice",
        "../go-whatsapp-web-multidevice",
        "wuzapi",
        "../wuzapi",
    ];
    for folder in near {
        if let Ok(old) = moves::read(Path::new(folder), scratch) {
            return Ok(old);
        }
    }
    bail!("Wigwag found no other gateway here. Name its folder: wigwag move /path/to/gowa")
}

fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let parts: Vec<&str> = digits.as_bytes().rchunks(3).rev().map(|c| std::str::from_utf8(c).unwrap()).collect();
    parts.join(",")
}

fn show(old: &Old, out: &mut impl Write) -> Result<()> {
    writeln!(out, "Found {} in {}\n", old.name, old.folder.display())?;
    writeln!(out, "  {:<16} {:<20} {:>7} {:>10}  Without a new QR code", "Number", "Name", "Chats", "Messages")?;
    for n in &old.numbers {
        let (chats, messages) = (grouped(n.past.chats.len()), grouped(n.past.messages.len()));
        let name: String = n.keys.name.chars().take(20).collect();
        writeln!(out, "  {:<16} {name:<20} {chats:>7} {messages:>10}  yes", n.phone())?;
    }
    for n in &old.numbers {
        let (conversations, writers) = n.unreadable();
        if conversations + writers > 0 {
            let of = format!("{conversations} of {}", counted(n.conversations(), "conversation"));
            let lost = [(conversations, of), (writers, counted(writers, "group writer"))];
            let lost: Vec<_> = lost.into_iter().filter(|(n, _)| *n > 0).map(|(_, what)| what).collect();
            writeln!(out, "\n{}: the keys of {} cannot be read.", n.phone(), lost.join(" and "))?;
            writeln!(out, "Those people get new keys with their next message.")?;
        }
    }
    let webhooks = old.numbers.iter().filter(|n| n.webhook.is_some()).count();
    let has = |name: &str| old.settings.iter().find(|(n, _)| *n == name);
    let mut along = Vec::new();
    if let Some((_, logins)) = has("WIGWAG_BASIC_AUTH") {
        along.push(format!("{} for the API", counted(logins.split(',').count(), "login")));
    }
    let tokens = old.numbers.iter().filter(|n| n.token.is_some()).count();
    if tokens > 0 {
        along.push(format!("{}, now an API key for its own number", counted(tokens, "token")));
    }
    if webhooks > 0 {
        along.push(format!("{} of its own numbers", counted(webhooks, "webhook")));
    }
    if has("WIGWAG_WEBHOOK").is_some() {
        along.push("the webhook of all numbers".into());
    }
    if let Some((_, listen)) = has("WIGWAG_LISTEN") {
        along.push(format!("the address {listen}"));
    }
    if !along.is_empty() {
        writeln!(out, "\nAlso comes along: {}.", along.join(", "))?;
    }
    if !old.left.is_empty() {
        writeln!(out, "\nDoes not come along:")?;
        old.left.iter().try_for_each(|what| writeln!(out, "  - {what}"))?;
    }
    writeln!(
        out,
        "\nThe old folder stays as it is. After the move its link is used up, so going back needs a QR code."
    )?;
    let doubts = old.doubts();
    if !doubts.is_empty() {
        writeln!(out, "\nThis move could lose something:")?;
        doubts.iter().try_for_each(|why| writeln!(out, "  - {why}"))?;
        writeln!(out, "Look for an update of Wigwag first. To move anyway, add --untested.")?;
    }
    Ok(())
}

fn counted(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// `wigwag move`. `engine` holds the sessions of this gateway.
pub async fn moving(args: &[String], data: &Path, engine: Arc<dyn Engine>, settings: Settings) -> Result<()> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{HELP}");
        return Ok(());
    }
    let flag = |name: &str| args.iter().any(|a| a == name);
    let named = args.iter().find(|a| !a.starts_with('-')).map(String::as_str);
    let old = find(named, data)?;
    let mut out = std::io::stdout();
    show(&old, &mut out)?;
    if old.numbers.is_empty() {
        println!("\nNo number is linked there, so there is nothing to move.");
        return Ok(());
    }
    let container = old.container.as_ref();
    let runs = container.is_some_and(|c| c.1) || moves::in_use(&old.folder) == Some(true);
    if runs {
        let how =
            container.map_or_else(|| "Stop its program or service.".into(), |c| format!("Run: docker stop {}", c.0));
        let why = format!("{} still runs. WhatsApp ends a link that two programs use at once.", old.name);
        println!("\n{why}\n{how}\nThen run this command again.");
        if flag("--dry-run") {
            return Ok(());
        }
        bail!("nothing was moved");
    }
    if flag("--dry-run") {
        return Ok(());
    }
    if !old.doubts().is_empty() && !flag("--untested") {
        bail!("nothing was moved");
    }
    if !flag("--yes") {
        if !std::io::stdin().is_terminal() {
            bail!("add --yes to move without being asked");
        }
        print!("\nMove now? [Y/n] ");
        out.flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        if !["", "y", "yes"].contains(&answer.trim().to_lowercase().as_str()) {
            println!("Nothing was changed.");
            return Ok(());
        }
    }
    let core = Core::start(Store::open(&data.join("wigwag.db"))?, engine, settings).await?;
    println!();
    let mut failed = 0;
    for number in old.numbers {
        let (id, phone) = (number.id.clone(), number.phone().to_owned());
        let result = match core.take(number).await {
            Ok(moved) => core.reconnect(&id).await.map(|()| moved),
            Err(e) => Err(e),
        };
        match result {
            Ok(moved) => {
                let online = tokio::time::timeout(Duration::from_secs(30), async {
                    while !core.is_online(&id) {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                });
                let state = match online.await {
                    Ok(()) => "connected to WhatsApp",
                    Err(_) => "moved",
                };
                let kept = counted(moved.messages, "message");
                println!(
                    "  {phone}: {state}, with {kept} and the keys of {}.",
                    counted(moved.conversations, "conversation")
                );
                if state == "moved" {
                    println!("    WhatsApp has not answered yet. Wigwag tries again when it starts.");
                }
                if moved.unreadable > 0 {
                    let records = counted(moved.unreadable, "key record");
                    println!("    {records} could not be read. Those people get new keys with their next message.");
                }
            }
            Err(e) => {
                failed += 1;
                println!("  {phone}: not moved. {e}");
            }
        }
    }
    settings::keep(data, &old.settings)?;
    if failed > 0 {
        bail!("{} not moved", counted(failed, "number"));
    }
    println!("\nDone. Now start Wigwag. Logins and device names are the same as before.");
    if !old.left.is_empty() {
        println!("Look at the list above for what you still have to set.");
    }
    Ok(())
}

/// The folder everything is kept in.
pub fn data() -> PathBuf {
    PathBuf::from(settings::env(&["WIGWAG_DATA"]).unwrap_or_else(|| "data".into()))
}
