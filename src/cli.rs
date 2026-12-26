//! What the program does besides running: `check`, and `move` for numbers of another gateway.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::core::{Core, Settings};
use crate::engine::Engine;
use crate::moves::{self, Address, Old, Place, counted};
use crate::settings;
use crate::store::Store;

const HELP: &str = "Moves the numbers of another gateway here, without a new QR code.

  wigwag move [folder] [address...] [--dry-run] [--yes] [--untested] [--stopped]

  folder      Where the other gateway keeps its data, or the name of its container. Leave it
              out and Wigwag looks for it, also in Docker.
  address     A PostgreSQL database it uses: postgres://user:password@host:5432/database
              Leave it out when the settings in the folder name it. Without a password in it,
              Wigwag takes the one in PGPASSWORD.
  --dry-run   Show what would come along and change nothing.
  --yes       Do not ask.
  --untested  Move also when the other gateway is newer than Wigwag was tested with, or when
              no key of a number can be read.
  --stopped   The old gateway is stopped, and whoever still uses its database is another
              program.

What the old gateway keeps is only read. It moves GOWA, WuzAPI and Evolution Go, with SQLite
and with PostgreSQL.";

/// Finds the other gateway: the named places, else one in Docker, else one near this folder.
fn find(named: &[&str], scratch: &Path) -> Result<Old> {
    if let [name] = named
        && !Address::is(name)
        && !Path::new(name).exists()
    {
        let is = |place: &Place| place.container.as_ref().is_some_and(|c| c.0 == *name);
        let place = moves::containers().into_iter().find(is);
        return moves::read(
            place.with_context(|| format!("There is no folder and no gateway in Docker named {name}."))?,
            scratch,
        );
    }
    if !named.is_empty() {
        return moves::read(Place::named(named)?, scratch);
    }
    let mut found = moves::containers();
    if found.len() > 1 {
        let name = |place: &Place| place.container.as_ref().map(|c| c.0.clone()).unwrap_or_default();
        // An address on the command line would show its password, so a container is chosen by its name.
        let list: Vec<_> = found.iter().map(|c| format!("  wigwag move {}   ({c})", name(c))).collect();
        bail!("There is more than one gateway in Docker. Choose one:\n{}", list.join("\n"));
    }
    if let Some(place) = found.pop() {
        return moves::read(place, scratch);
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
        "evolution-go",
        "../evolution-go",
    ];
    match near.iter().find_map(|folder| Place::near(Path::new(folder))) {
        Some(place) => moves::read(place, scratch),
        None => bail!("Wigwag found no other gateway here. Name its folder: wigwag move /path/to/gowa"),
    }
}

fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let parts: Vec<&str> = digits.as_bytes().rchunks(3).rev().map(|c| std::str::from_utf8(c).unwrap()).collect();
    parts.join(",")
}

fn show(old: &Old, out: &mut impl Write) -> Result<()> {
    writeln!(out, "Found {} in {}\n", old.name, old.place)?;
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
    let plans = old.numbers.iter().map(|n| n.plans.len()).sum();
    if plans > 0 {
        along.push(counted(plans, "text message") + " for later");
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
        "\nThe old gateway keeps everything. After the move its link is used up, so going back needs a QR code."
    )?;
    let doubts = old.doubts();
    if !doubts.is_empty() {
        writeln!(out, "\nThis move could lose something:")?;
        doubts.iter().try_for_each(|why| writeln!(out, "  - {why}"))?;
        writeln!(out, "Look for an update of Wigwag first. To move anyway, add --untested.")?;
    }
    Ok(())
}

/// `wigwag move`. `engine` holds the sessions of this gateway.
pub async fn moving(args: &[String], data: &Path, engine: Arc<dyn Engine>, settings: Settings) -> Result<()> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{HELP}");
        return Ok(());
    }
    let flag = |name: &str| args.iter().any(|a| a == name);
    let named: Vec<&str> = args.iter().filter(|a| !a.starts_with('-')).map(String::as_str).collect();
    let old = find(&named, data)?;
    let mut out = std::io::stdout();
    show(&old, &mut out)?;
    if old.numbers.is_empty() {
        println!("\nNo number is linked there, so there is nothing to move.");
        return Ok(());
    }
    let container = old.place.container.as_ref();
    let open = old.place.folder.as_deref().and_then(moves::in_use) == Some(true);
    let busy = !old.busy.is_empty() && !flag("--stopped");
    if container.is_some_and(|c| c.1) || open || busy {
        let how =
            container.map_or_else(|| "Stop its program or service.".into(), |c| format!("Run: docker stop {}", c.0));
        let why = format!("{} still runs. WhatsApp ends a link that two programs use at once.", old.name);
        println!("\n{why}\n{how}\nThen run this command again.");
        if busy {
            println!("\nOpen connections to {}", old.busy.join("\nOpen connections to "));
            println!("If they belong to another program, stop {} and add --stopped.", old.name);
        }
        if flag("--dry-run") {
            return Ok(());
        }
        bail!("nothing was moved");
    }
    if container.is_none() && !old.place.servers.is_empty() {
        println!("\nA database does not always tell whether {} still runs. Stop it before you go on.", old.name);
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
                if moved.plans > 0 {
                    println!("    {} for later will be sent from here.", counted(moved.plans, "text message"));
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
