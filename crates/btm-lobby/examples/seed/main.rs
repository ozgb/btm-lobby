//! Fills a local relay with made-up players, mods, mod packs, comments and rooms, to try the lobby with:
//!
//!     dev/relay.sh start
//!     cargo run -p btm-lobby --example seed -- --me <npub>
//!
//! It then answers those who join the rooms and serves the mods' files, until Ctrl+C.

mod files;
mod mods;
mod people;
mod rooms;
mod social;

use std::error::Error;
use std::process::ExitCode;
use std::time::Duration;

use lobby_core::dm::Dm;
use lobby_core::identity::parse_public_key;
use lobby_core::settings::{RELAYS_ENV, Settings};
use lobby_core::{LobbyClient, PublicKey};
use nostr_sdk::client::Client;
use nostr_sdk::prelude::{Event, Timestamp};
use tokio::sync::watch;
use tokio::task::JoinError;
use url::{Host, Url};

use people::{PEOPLE, Person};

const RELAY: &str = "ws://127.0.0.1:7777";
const USAGE: &str = "usage: seed [--me <npub>] [--once]

  --me <npub>  some of the players follow this one and write to it
  --once       publish and exit: no rooms, and the mods can't be installed

The relay is ws://127.0.0.1:7777, or those of BTM_LOBBY_RELAYS, which must be on this machine.";

type Res<T> = Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Debug, Default, PartialEq)]
struct Args {
    me: Option<PublicKey>,
    once: bool,
}

fn parse(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut args = args.into_iter();
    let mut out = Args::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--me" => {
                let npub = args.next().ok_or("--me needs an npub")?;
                out.me = Some(parse_public_key(&npub).map_err(|e| e.to_string())?);
            }
            "--once" => out.once = true,
            _ => return Err(format!("unknown argument {arg}")),
        }
    }
    Ok(out)
}

/// The players' keys are in this repository, and what they say is made up: none of it may reach a
/// relay that others use.
fn check_local(relay: &str) -> Result<(), String> {
    let url = Url::parse(relay).map_err(|e| format!("{relay}: {e}"))?;
    let local = match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(name)) => name == "localhost",
        None => false,
    };
    local.then_some(()).ok_or_else(|| {
        format!("{relay} isn't on this machine: made-up data stays off other relays")
    })
}

fn relays() -> Res<Vec<String>> {
    let local = Settings {
        relays: vec![RELAY.into()],
        ..Settings::default()
    };
    let relays = local.effective_relays()?;
    for relay in &relays {
        check_local(relay)?;
    }
    Ok(relays)
}

async fn connect(person: &Person, relays: &[String]) -> Res<LobbyClient> {
    let client = LobbyClient::connect(&person.identity(), relays).await?;
    for relay in client.relays().await {
        if !relay.connected {
            return Err(format!("can't reach {}: is dev/relay.sh running?", relay.url).into());
        }
    }
    Ok(client)
}

/// When this relay was first filled. Everything is dated from it, so that a second run makes the
/// same events and the relay keeps one of each.
async fn first_filled(relays: &[String]) -> Res<u64> {
    let client = connect(&PEOPLE[0], relays).await?;
    let ann = client.public_key();
    let filled = match client.lobby_users(&[ann]).await.get(&ann) {
        Some(true) => Event::from_json(client.opened_note(None).await?)?.created_at,
        Some(false) => Timestamp::now(),
        // a new date would give the relay a second copy of everything
        None => return Err("the relay didn't say whether it was filled before".into()),
    };
    client.shutdown().await;
    Ok(filled.as_secs())
}

async fn publish(relays: &[String], events: &[Event]) -> Res<()> {
    let client = Client::default();
    for relay in relays {
        client.add_relay(relay.as_str()).await?;
    }
    client.connect().and_wait(Duration::from_secs(5)).await;
    for event in events {
        let sent = client.send_event(event).await?;
        for (relay, why) in &sent.failed {
            // a newer one has taken its place, such as a follow list with `--me` in it
            if !why.to_string().contains("replaced:") {
                return Err(
                    format!("{relay} refused an event of kind {}: {why}", event.kind).into(),
                );
            }
        }
    }
    client.shutdown().await;
    Ok(())
}

async fn befriend(relays: &[String], me: PublicKey, filled: u64) -> Res<()> {
    for person in &PEOPLE[..people::FRIENDS] {
        let client = connect(person, relays).await?;
        // the relay would keep a second copy of each message, as every one is wrapped anew
        if !client.follows().await?.contains(&me) {
            for (ago, text) in person.writes {
                let dm = Dm::new(person.key(), me, text, filled - ago).ok_or("an empty message")?;
                client.send_dm(&dm).await?;
            }
            // last, as it says that the messages were sent
            client.follow(me).await?;
        }
        client.shutdown().await;
    }
    Ok(())
}

async fn fill(relays: &[String], me: Option<PublicKey>) -> Res<()> {
    let filled = first_filled(relays).await?;
    publish(relays, &social::events(filled, &files::base())?).await?;
    if let Some(me) = me {
        befriend(relays, me, filled).await?;
    }
    Ok(())
}

fn report(ended: Result<Res<()>, JoinError>) {
    if let Err(e) = ended.map_err(Into::into).flatten() {
        eprintln!("a room is gone: {e}");
    }
}

async fn run() -> Res<()> {
    let args = match parse(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(why) => return Err(format!("{why}\n\n{USAGE}").into()),
    };
    let relays = relays()?;
    if !args.once {
        files::serve(files::listen()?);
    }
    fill(&relays, args.me).await?;
    println!("Filled {}.", relays.join(", "));
    if args.once {
        return Ok(());
    }

    let (stop, stopped) = watch::channel(false);
    let mut rooms = rooms::open(&relays, stopped).await?;
    println!("{} rooms are open. Start the lobby with:", rooms.len());
    println!(
        "  {RELAYS_ENV}={} BTM_LOBBY_NET=loopback cargo run -p btm-lobby",
        relays.join(",")
    );
    println!("Ctrl+C closes them.");
    let mut interrupted = std::pin::pin!(tokio::signal::ctrl_c());
    loop {
        tokio::select! {
            asked = &mut interrupted => break asked?,
            Some(ended) = rooms.join_next() => report(ended),
        }
    }
    stop.send_replace(true);
    // each has its own room to close, whatever became of the others
    while let Some(ended) = rooms.join_next().await {
        report(ended);
    }
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests;
