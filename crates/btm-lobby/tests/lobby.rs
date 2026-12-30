//! The lobby state machine without a window or a network: two lobbies wired through an in-memory relay.

use std::collections::HashMap;
use std::net::SocketAddrV4;
use std::path::PathBuf;
use std::sync::Arc;

use btm_lobby::btm_config::{self, BtmSettings, Value};
use btm_lobby::builds::{Asset, Installed, Release};
use btm_lobby::colors::{FALLBACK, Hsl};
use btm_lobby::fetch::{GithubLink, LinkedMod, ModFetch};
use btm_lobby::install::{Place, Report, ThisCopy};
use btm_lobby::interfaces::Interfaces;
use btm_lobby::lobby::RejoinEffect;
use btm_lobby::lobby::backup::{Backup, BackupMsg};
use btm_lobby::lobby::bans::BanMsg;
use btm_lobby::lobby::comments::CommentMsg;
use btm_lobby::lobby::dms::{Delivery, DmEffect, DmMsg, TALK_MAX, TALKS_MAX};
use btm_lobby::lobby::install::{InstallEffect, InstallMsg, InstallState, UpdateState};
use btm_lobby::lobby::links::{Link, LinkMsg};
use btm_lobby::lobby::mods::{
    ModEffect, ModFilter, ModJob, ModMsg, ModRow, ModScan, ModState, Offer, PromptStage,
    PublishStage, SetAnswer,
};
use btm_lobby::lobby::packs::{
    ModsOf, PackEffect, PackMsg, PackState, PublishAnswer, Question, Source,
};
use btm_lobby::lobby::profile::{Loaded, PROFILE_MODS_MAX, ProfileEffect, ProfileMsg};
use btm_lobby::lobby::readme::{Body as ReadmeBody, ReadmeMsg};
use btm_lobby::lobby::suggestions::{SuggestedItem, SuggestionMsg, SuggestionRow};
use btm_lobby::lobby::{
    BtmChoice, BtmSettingsState, BtmState, Connection, Effect, GameSearch, GuestPhase, HostPhase,
    JOIN_TRIES, JoinRule, Lobby, MapList, Msg, NOSTR_URL, NetInfo, Page, READY_RESEND, ReleaseList,
    RoomBuild, SLOW_TICKS, Session, Sub, Tab, Trust, WAIT_MAX, short_npub,
};
use btm_lobby::maps::{MapInfo, MapSource};
use btm_lobby::packs::{Pack, PackChange, PackRef, Recent};
use btm_lobby::store::{InstalledMod, Store, sha256};
use btm_lobby::units::{UnitInfo, keep_ban_mod};
use lobby_core::client::{FollowList, KeyList, Profile};
use lobby_core::comments::{COMMENT_MAX, CommentDetails, CommentList, CommentVote, ModComment};
use lobby_core::dm::Dm;
use lobby_core::marks::{MarkChange, ModKey, ModMark, Subject, Vote, What};
use lobby_core::mods::{Digest, ModDraft, ModListing, ModVersion, PartSources, RoomMod, Topic};
use lobby_core::packs::{PackBody, PackKey, PublishedPack};
use lobby_core::protocol::{
    Body, Build, Incoming, Listing, ListingContent, ListingState, MatchOptions, Message, Rgb,
    SeatComputer, SeatKind, Side, Sight, Suggestion,
};
use lobby_core::room::DECLINES_MAX;
use lobby_core::settings::{BtmConfig, News};
use lobby_core::{EventId, Identity, PublicKey, Settings};
use lobby_net::{BtmLog, BtmVersion, Ended, ModSet, Outcome, Outside, Role};

/// The program of [`RELEASE`], as [`kept`] has it.
const BTM: &str = "/data/versions/v0.1.4/btm-playtest";
const RELEASE: &str = "v0.1.4";
const LOCAL: &str = "/home/me/btm/target/release/btm-playtest";
const NOW: u64 = 1_800_000_000;

/// A btm whose commit is `commit` seven times.
fn version(commit: char) -> BtmVersion {
    BtmVersion {
        version: "0.1.0".into(),
        commit: commit.to_string().repeat(7),
        dirty: false,
    }
}

fn settings(name: &str) -> Settings {
    Settings {
        name: name.into(),
        game_dir: Some("/games/ta".into()),
        relays: vec!["ws://127.0.0.1:7777".into()],
        ..Settings::default()
    }
}

fn net(port: u16) -> NetInfo {
    NetInfo {
        port,
        outside: Outside {
            addr: SocketAddrV4::new([127, 0, 0, 1].into(), port),
            symmetric: false,
            forwarded: false,
        },
        lan: None,
        loopback: true,
    }
}

/// An endpoint on the internet, seen from outside at `addr`.
fn internet(addr: &str) -> NetInfo {
    let addr: SocketAddrV4 = addr.parse().unwrap();
    NetInfo {
        port: addr.port(),
        outside: Outside {
            addr,
            symmetric: false,
            forwarded: false,
        },
        lan: None,
        loopback: false,
    }
}

fn kept(id: &str) -> Installed {
    Installed {
        id: id.into(),
        program: PathBuf::from(format!("/data/versions/{id}/btm-playtest")),
        published: None,
    }
}

/// A lobby that is online with no release kept.
fn bare(name: &str) -> (Lobby, PublicKey) {
    let pk = Identity::generate().public_key();
    let (mut l, fx) = Lobby::new(PathBuf::from("/cfg").join(name), settings(name), pk, NOW);
    assert_eq!(
        kinds(&fx),
        [
            "builds",
            "mod-packs",
            "recent",
            "dm-read",
            "rejoin-load",
            "connect",
            "maps",
            "look"
        ]
    );
    l.update(Msg::Builds(Vec::new()));
    l.update(Msg::Connected(Ok(1)));
    l.update(Msg::Focused(true));
    (l, pk)
}

/// A lobby that is online and keeps release [`RELEASE`].
fn ready(name: &str) -> (Lobby, PublicKey) {
    let (mut l, pk) = bare(name);
    l.update(Msg::Builds(vec![kept(RELEASE)]));
    assert_eq!(l.page(), Page::Games);
    (l, pk)
}

fn kinds(fx: &[Effect]) -> Vec<&'static str> {
    fx.iter()
        .map(|e| match e {
            Effect::SaveSettings(_) => "save",
            Effect::ReadBtmConfig => "btm-config",
            Effect::FindGameDir => "find-game",
            Effect::SearchDisks => "search-disks",
            Effect::ReadBtmSettings(_) => "btm-settings",
            Effect::ReadShadersOff => "shaders-off",
            Effect::SaveBtmSettings(_) => "save-btm-settings",
            Effect::Mods(m) => match m {
                ModEffect::Scan(_) => "mods",
                ModEffect::Catalog { .. } => "mod-catalog",
                ModEffect::Find { .. } => "mod-find",
                ModEffect::Publishers { .. } => "mod-publishers",
                ModEffect::Updates(_) => "mod-updates",
                ModEffect::Listing(_) => "mod-listing",
                ModEffect::LookUp { .. } => "mod-look-up",
                ModEffect::Run { .. } => "mod-run",
                ModEffect::Uninstall(_) => "mod-uninstall",
                ModEffect::Marks { .. } => "mod-marks",
                ModEffect::Mark { .. } => "mod-mark",
                ModEffect::Comments { .. } => "mod-comments",
                ModEffect::CommentDetails { .. } => "mod-comment-details",
                ModEffect::Comment { .. } => "mod-comment",
                ModEffect::VoteComment { .. } => "mod-comment-vote",
                ModEffect::RemoveComment { .. } => "mod-comment-remove",
                ModEffect::Publish(_) => "mod-publish",
                ModEffect::Withdraw { .. } => "mod-withdraw",
                ModEffect::Support(_) => "mod-support",
                ModEffect::CheckSet(..) => "mod-check",
                ModEffect::ReleaseMods(_) => "release-mods",
                ModEffect::OpenLink(_) => "open-link",
            },
            Effect::Packs(p) => match p {
                PackEffect::Files(_) => "mod-packs",
                PackEffect::ReadRecent => "recent",
                PackEffect::WriteRecent(_) => "keep-recent",
                PackEffect::Catalog { .. } => "pack-catalog",
                PackEffect::Versions { .. } => "pack-versions",
                PackEffect::Forks { .. } => "pack-forks",
                PackEffect::Install { .. } => "pack-install",
                PackEffect::Publish(_) => "pack-publish",
                PackEffect::Withdraw { .. } => "pack-withdraw",
            },
            Effect::Profile(p) => match p {
                ProfileEffect::Follows { .. } => "person-follows",
                ProfileEffect::Followers { .. } => "person-followers",
                ProfileEffect::Mods { .. } => "person-mods",
            },
            Effect::Dms(d) => match d {
                DmEffect::LoadRead => "dm-read",
                DmEffect::MarkRead(..) => "dm-mark",
                DmEffect::History(_) => "dm-history",
                DmEffect::Send(_) => "dm-send",
            },
            Effect::Install(i) => match i {
                InstallEffect::Look => "look",
                InstallEffect::Install => "install",
                InstallEffect::Check => "check-update",
                InstallEffect::Update { .. } => "update",
                InstallEffect::Restart(_) => "restart",
            },
            Effect::CheckBtm(_) => "check",
            Effect::FetchReleases => "releases",
            Effect::LookForBtm => "look-for-btm",
            Effect::ScanBuilds => "builds",
            Effect::Download { .. } => "download",
            Effect::RemoveBuild(_) => "remove-build",
            Effect::Connect(_) => "connect",
            Effect::SetProfile(_) => "profile",
            Effect::FetchFollows => "follows",
            Effect::FetchFollowers => "followers",
            Effect::FetchProfiles(_) => "profiles",
            Effect::NoteOpened => "note-opened",
            Effect::CheckUsers(_) => "users",
            Effect::Follow(_) => "follow",
            Effect::Unfollow(_) => "unfollow",
            Effect::RelayStatus => "relays",
            Effect::OpenEndpoint { .. } => "open",
            Effect::AskOwnColors { .. } => "own-colours",
            Effect::AskMatchFlags { .. } => "match-flags",
            Effect::ReopenEndpoint { .. } => "reopen",
            Effect::TellBtm(_) => "tell-btm",
            Effect::Rejoin(RejoinEffect::Load { .. }) => "rejoin-load",
            Effect::Rejoin(RejoinEffect::Save(_)) => "rejoin-save",
            Effect::Rejoin(RejoinEffect::Remove(_)) => "rejoin-remove",
            Effect::QueryOutside { .. } => "outside",
            Effect::CloseEndpoint { .. } => "close",
            Effect::Send(_) => "send",
            Effect::HostListing { .. } => "host-listing",
            Effect::UpdateListing(_) => "update-listing",
            Effect::CloseListing => "close-listing",
            Effect::StartHost { .. } => "start-host",
            Effect::StartGuest { .. } => "start-guest",
            Effect::RestartGuest(_) => "restart-guest",
            Effect::StartSingle(_) => "start-single",
            Effect::WaitBtm => "wait",
            Effect::KillBtm => "kill",
            Effect::Copy(_) => "copy",
            Effect::ReadNsec => "read-nsec",
            Effect::CopyNsec(_) => "copy-nsec",
            Effect::ImportNsec(_) => "import-nsec",
            Effect::Reload(_) => "reload",
            Effect::LoadMaps(_) => "maps",
            Effect::LoadModMaps { .. } => "mod-maps",
            Effect::LoadUnits(_) => "units",
            Effect::AskAttention => "attention",
            Effect::Notify(_) => "notify",
        })
        .collect()
}

fn token_of(fx: &[Effect]) -> u64 {
    fx.iter()
        .find_map(|e| match e {
            Effect::OpenEndpoint { token, .. } => Some(*token),
            _ => None,
        })
        .expect("an OpenEndpoint")
}

/// Two lobbies and a relay that delivers every `Send` and listing at once.
struct World {
    lobbies: HashMap<PublicKey, Lobby>,
    /// Effects other than relay writes, per lobby, oldest first.
    effects: HashMap<PublicKey, Vec<Effect>>,
    listing: Option<(String, PublicKey, u64)>,
    clock: u64,
}

impl World {
    fn new(lobbies: Vec<(Lobby, PublicKey)>) -> Self {
        Self {
            effects: lobbies.iter().map(|(_, pk)| (*pk, Vec::new())).collect(),
            lobbies: lobbies.into_iter().map(|(l, pk)| (pk, l)).collect(),
            listing: None,
            clock: NOW,
        }
    }

    fn add(&mut self, lobby: Lobby, pk: PublicKey) {
        self.lobbies.insert(pk, lobby);
        self.effects.insert(pk, Vec::new());
    }

    fn get(&self, pk: &PublicKey) -> &Lobby {
        &self.lobbies[pk]
    }

    /// Gives one lobby a message and delivers everything that follows from it.
    fn send(&mut self, to: PublicKey, msg: Msg) {
        let mut queue = vec![(to, msg)];
        while let Some((pk, msg)) = queue.pop() {
            let fx = self.lobbies.get_mut(&pk).unwrap().update(msg);
            for e in fx {
                match e {
                    Effect::Send(out) => {
                        for o in out {
                            for r in o.to {
                                if self.lobbies.contains_key(&r) {
                                    queue.insert(
                                        0,
                                        (
                                            r,
                                            Msg::Incoming(Incoming {
                                                sender: pk,
                                                created_at: self.clock,
                                                message: o.message.clone(),
                                            }),
                                        ),
                                    );
                                }
                            }
                        }
                        self.effects
                            .get_mut(&pk)
                            .unwrap()
                            .push(Effect::Send(Vec::new()));
                    }
                    Effect::HostListing { game, content } => {
                        self.listing = Some((game.clone(), pk, 0));
                        self.publish(pk, game.clone(), content.clone(), &mut queue);
                        self.effects
                            .get_mut(&pk)
                            .unwrap()
                            .push(Effect::HostListing { game, content });
                    }
                    Effect::UpdateListing(content) => {
                        if let Some((game, host, _)) = self.listing.clone() {
                            self.publish(host, game, content.clone(), &mut queue);
                        }
                        self.effects
                            .get_mut(&pk)
                            .unwrap()
                            .push(Effect::UpdateListing(content));
                    }
                    other => self.effects.get_mut(&pk).unwrap().push(other),
                }
            }
        }
    }

    fn publish(
        &mut self,
        host: PublicKey,
        game: String,
        content: lobby_core::protocol::ListingContent,
        queue: &mut Vec<(PublicKey, Msg)>,
    ) {
        self.clock += 1;
        let listing = Listing {
            game,
            host,
            created_at: self.clock,
            expires_at: Some(self.clock + 120),
            content,
        };
        for pk in self.lobbies.keys() {
            queue.insert(0, (*pk, Msg::Listing(listing.clone())));
        }
    }

    fn take(&mut self, pk: &PublicKey) -> Vec<Effect> {
        std::mem::take(self.effects.get_mut(pk).unwrap())
    }
}

/// The guest says it is ready, as the host's start button waits for.
fn readies(w: &mut World, gk: PublicKey) {
    w.send(gk, Msg::Ready(true));
    match w.get(&gk).session() {
        Session::Guest(g) => assert!(g.view.is_ready()),
        s => panic!("{s:?}"),
    }
}

/// A host with an open room and a seated guest that is ready.
fn seated() -> (World, PublicKey, PublicKey) {
    seated_on(net(40000), net(50000))
}

fn seated_on(host_net: NetInfo, guest_net: NetInfo) -> (World, PublicKey, PublicKey) {
    let (host, hk) = ready("Hostess");
    let (guest, gk) = ready("Guest");
    let mut w = World::new(vec![(host, hk), (guest, gk)]);
    w.send(hk, Msg::OpenHostForm);
    w.take(&hk);
    w.send(hk, Msg::HostSeats(3));
    w.send(hk, Msg::CreateRoom);
    let fx = w.take(&hk);
    assert!(matches!(
        fx[..],
        [
            Effect::OpenEndpoint {
                role: Role::Host,
                ..
            },
            Effect::AskOwnColors { .. },
            Effect::AskMatchFlags { .. }
        ]
    ));
    let token = token_of(&fx);
    assert_eq!(w.get(&hk).page(), Page::Room);
    w.send(
        hk,
        Msg::Discovered {
            token,
            result: Ok(host_net),
        },
    );
    assert_eq!(kinds(&w.take(&hk)), ["host-listing"]);

    let games = w.get(&gk).games();
    assert_eq!(games.len(), 1);
    assert_eq!(games[0].host, hk);
    assert!(w.get(&gk).can_join(&games[0]));
    assert!(!w.get(&hk).can_join(&games[0]), "not one's own game");
    w.send(
        gk,
        Msg::Join {
            game: games[0].game.clone(),
            host: hk,
        },
    );
    let fx = w.take(&gk);
    assert!(matches!(
        fx[..],
        [Effect::OpenEndpoint {
            role: Role::Guest,
            ..
        }]
    ));
    w.send(
        gk,
        Msg::Discovered {
            token: token_of(&fx),
            result: Ok(guest_net),
        },
    );
    match w.get(&gk).session() {
        Session::Guest(g) => assert_eq!(g.phase, GuestPhase::Waiting { since: NOW }),
        s => panic!("{s:?}"),
    }
    let requests = w.get(&hk).request_rows();
    assert_eq!(w.get(&hk).join_popup(), None, "the room lists it");
    w.send(hk, Msg::Tab(Tab::Settings));
    let (asks, more) = w.get(&hk).join_popup().expect("shown over another page");
    assert_eq!((asks.pubkey, more), (gk, 0));
    w.send(hk, Msg::Tab(Tab::Room));
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].pubkey, gk);
    w.send(hk, Msg::AcceptRequest(gk));
    match w.get(&gk).session() {
        Session::Guest(g) => assert_eq!(g.phase, GuestPhase::Seated),
        s => panic!("{s:?}"),
    }
    assert!(w.get(&hk).request_rows().is_empty());
    readies(&mut w, gk);
    w.take(&hk);
    w.take(&gk);
    (w, hk, gk)
}

#[test]
fn first_run_needs_a_name_and_a_game_directory_and_reads_btms_defaults() {
    let pk = Identity::generate().public_key();
    let (mut l, fx) = Lobby::new("/cfg".into(), Settings::default(), pk, NOW);
    assert_eq!(
        kinds(&fx),
        [
            "builds",
            "mod-packs",
            "recent",
            "dm-read",
            "rejoin-load",
            "btm-config",
            "look"
        ]
    );
    assert_eq!(l.page(), Page::Setup);
    assert!(l.npub().starts_with("npub1"));
    assert_eq!(kinds(&l.update(Msg::CopyNpub)), ["copy"]);

    l.update(Msg::FormName("  A very long name  ".into()));
    l.update(Msg::BtmDefaults(BtmConfig {
        game_dir: Some("/from/btm".into()),
    }));
    assert_eq!(
        l.form().name,
        "  A very long name  ",
        "what the player typed stays"
    );
    assert_eq!(l.form().game_dir, "/from/btm");
    l.update(Msg::FormGameDir(String::new()));
    assert!(l.update(Msg::FinishSetup).is_empty());
    assert_eq!(l.page(), Page::Setup);
    assert!(l.notice().is_some());

    l.update(Msg::FormGameDir("/games/ta".into()));
    let fx = l.update(Msg::FinishSetup);
    assert_eq!(kinds(&fx), ["save", "connect", "maps"]);
    match &fx[0] {
        Effect::SaveSettings(s) => {
            assert_eq!(s.name, "A very long");
            assert!(s.is_complete());
        }
        e => panic!("{e:?}"),
    }
    assert_eq!(l.page(), Page::Games);
    assert_eq!(l.connection(), &Connection::Connecting);
    assert_eq!(l.subscriptions(), [Sub::Tick]);

    assert_eq!(
        kinds(&l.update(Msg::Connected(Ok(7)))),
        [
            "profile",
            "note-opened",
            "follows",
            "followers",
            "relays",
            "dm-history",
            "mods"
        ]
    );
    assert_eq!(
        l.subscriptions(),
        [Sub::Tick, Sub::Listings(7), Sub::Messages(7), Sub::Dms(7)]
    );
}

fn punch_list(host_net: NetInfo, guest_net: NetInfo) -> Vec<std::net::SocketAddr> {
    let (mut w, hk, _) = seated_on(host_net, guest_net);
    w.send(hk, Msg::Start);
    w.take(&hk)
        .into_iter()
        .find_map(|e| match e {
            Effect::StartHost { punch, .. } => Some(punch),
            _ => None,
        })
        .expect("a StartHost")
}

#[test]
fn on_the_internet_the_host_punches_only_to_public_addresses() {
    let host = || internet("93.184.216.34:40000");
    assert_eq!(
        punch_list(host(), internet("8.8.4.4:50000")),
        ["8.8.4.4:50000".parse().unwrap()]
    );
    for private in [
        "127.0.0.1:50000",
        "192.168.1.20:50000",
        "10.1.2.3:50000",
        "169.254.0.9:50000",
        "100.64.1.1:50000",
        "203.0.113.9:50000",
    ] {
        assert!(
            punch_list(host(), internet(private)).is_empty(),
            "{private}"
        );
    }
}

#[test]
fn a_guest_without_a_usable_address_does_not_ask() {
    let (host, hk) = ready("Hostess");
    let (guest, gk) = ready("Guest");
    let mut w = World::new(vec![(host, hk), (guest, gk)]);
    w.send(hk, Msg::OpenHostForm);
    w.take(&hk);
    w.send(hk, Msg::CreateRoom);
    let token = token_of(&w.take(&hk));
    w.send(
        hk,
        Msg::Discovered {
            token,
            result: Ok(net(40000)),
        },
    );
    let game = w.get(&gk).games()[0].game.clone();
    w.send(gk, Msg::Join { game, host: hk });
    let token = token_of(&w.take(&gk));
    w.send(
        gk,
        Msg::Discovered {
            token,
            result: Ok(net(0)),
        },
    );
    assert!(matches!(w.get(&gk).session(), Session::None));
    assert!(w.get(&gk).notice().unwrap().contains("network address"));
    assert_eq!(w.get(&hk).seats()[1].kind, SeatKind::Open);
}

#[test]
fn the_host_drops_a_guest_past_its_burst_until_time_passes() {
    let (mut w, hk, gk) = seated();
    let say = |w: &mut World, n: u32| {
        w.send(gk, Msg::ChatInput(format!("spam {n}")));
        w.send(gk, Msg::SendChat);
    };
    for n in 0..20 {
        say(&mut w, n);
    }
    let heard = |w: &World| w.get(&hk).chat().len() as u32;
    assert_eq!(
        heard(&w),
        lobby_core::room::SENDER_BURST - 3,
        "the join, the addr and the ready took one each"
    );
    say(&mut w, 20);
    assert_eq!(heard(&w), lobby_core::room::SENDER_BURST - 3);
    w.send(hk, Msg::Tick(NOW + 3));
    for n in 21..30 {
        say(&mut w, n);
    }
    assert_eq!(heard(&w), lobby_core::room::SENDER_BURST);
}

fn invite_of(w: &World, pk: &PublicKey) -> Option<String> {
    match w.get(pk).session() {
        Session::Guest(g) => g.view.invite().map(str::to_string),
        _ => None,
    }
}

#[test]
fn a_kick_gives_the_guests_left_a_new_invite() {
    let (mut w, hk, gk) = seated();
    let (other, ok) = ready("Other");
    w.add(other, ok);
    let listing = w.get(&gk).games()[0].clone();
    w.send(ok, Msg::Listing(listing.clone()));
    w.send(
        ok,
        Msg::Join {
            game: listing.game.clone(),
            host: hk,
        },
    );
    let token = token_of(&w.take(&ok));
    w.send(
        ok,
        Msg::Discovered {
            token,
            result: Ok(net(50001)),
        },
    );
    w.send(hk, Msg::AcceptRequest(ok));
    let old = invite_of(&w, &ok).expect("seated");
    assert_eq!(invite_of(&w, &gk).as_deref(), Some(old.as_str()));

    w.send(hk, Msg::Kick(gk));
    assert!(matches!(w.get(&gk).session(), Session::None));
    let new = invite_of(&w, &ok).unwrap();
    assert_ne!(new, old);
    readies(&mut w, ok);
    w.take(&hk);
    w.take(&ok);

    w.send(hk, Msg::Start);
    let launch = w
        .take(&hk)
        .into_iter()
        .find_map(|e| match e {
            Effect::StartHost { launch, .. } => Some(launch),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        lobby_net::invite_code(&net(40000).outside, &launch.secret),
        new,
        "the host's btm gets the new secret"
    );
    w.send(hk, Msg::BtmStarted(Ok(())));
    match &w.take(&ok)[..] {
        [Effect::StartGuest { launch, .. }] => assert_eq!(launch.invite, new),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_seated_guest_gets_the_invite_for_the_hosts_new_address() {
    let (mut w, hk, gk) = seated();
    let old = invite_of(&w, &gk).unwrap();
    let token = match w.get(&hk).session() {
        Session::Host(h) => h.token,
        s => panic!("{s:?}"),
    };
    let moved = Outside {
        addr: SocketAddrV4::new([127, 0, 0, 1].into(), 40001),
        symmetric: false,
        forwarded: false,
    };
    w.send(
        hk,
        Msg::Outside {
            token,
            outside: Some(moved),
            lan: None,
        },
    );
    assert_ne!(invite_of(&w, &gk).unwrap(), old);
    assert_eq!(kinds(&w.take(&hk)), ["send"]);
    w.send(
        hk,
        Msg::Outside {
            token,
            outside: Some(moved),
            lan: None,
        },
    );
    assert!(w.take(&hk).is_empty(), "the same address sends nothing");
}

#[test]
fn a_complete_install_lists_its_builds_and_connects_at_once() {
    let pk = Identity::generate().public_key();
    let (l, fx) = Lobby::new("/cfg".into(), settings("x"), pk, NOW);
    assert_eq!(l.page(), Page::Games);
    assert_eq!(
        kinds(&fx),
        [
            "builds",
            "mod-packs",
            "recent",
            "dm-read",
            "rejoin-load",
            "connect",
            "maps",
            "look"
        ]
    );
    assert!(matches!(&fx[6], Effect::LoadMaps(d) if d == &PathBuf::from("/games/ta")));
}

fn map(name: &str) -> MapInfo {
    MapInfo {
        name: name.into(),
        title: None,
        description: String::new(),
        players: "2, 4".into(),
        size: "8 x 8".into(),
        planet: String::new(),
        wind: None,
        tidal: None,
        gravity: None,
        picture: None,
        source: MapSource::Folder,
    }
}

fn maps_loaded(names: &[&str]) -> Msg {
    Msg::MapsLoaded {
        dir: "/games/ta".into(),
        result: Ok(Arc::new(names.iter().map(|n| map(n)).collect())),
        colors: None,
    }
}

#[test]
fn the_map_picker_sets_the_host_forms_map() {
    let (mut l, _) = ready("Hostess");
    l.update(Msg::MapsLoaded {
        dir: "/games/other".into(),
        result: Ok(Arc::new(vec![map("Elsewhere")])),
        colors: Some([[1, 2, 3]; 10]),
    });
    assert!(
        matches!(l.maps(), MapList::Loading(_)),
        "not this game directory's"
    );
    l.update(maps_loaded(&["Acid Pools", "Lava Run"]));
    assert_eq!(l.map_list().len(), 2);

    l.update(Msg::OpenHostForm);
    assert_eq!(
        l.host_form().unwrap().map,
        "Acid Pools",
        "the first map when the default isn't there"
    );
    l.update(Msg::OpenMapPicker);
    assert_eq!(
        l.map_picker().unwrap().picked.as_deref(),
        Some("Acid Pools")
    );
    l.update(Msg::MapFilter("lava".into()));
    l.update(Msg::PickMap("Lava Run".into()));
    assert!(l.update(Msg::UseMap).is_empty());
    assert!(l.map_picker().is_none());
    assert_eq!(l.host_form().unwrap().map, "Lava Run");

    l.update(Msg::OpenMapPicker);
    l.update(Msg::CloseHostForm);
    l.update(Msg::OpenHostForm);
    assert!(
        l.map_picker().is_none(),
        "closing the form closes the picker"
    );
}

#[test]
fn the_map_picker_changes_the_rooms_map() {
    let (mut w, hk, gk) = seated();
    w.send(hk, maps_loaded(&["Lava Run", "Painted Desert"]));
    w.send(gk, maps_loaded(&["Lava Run", "Painted Desert"]));
    w.send(gk, Msg::OpenMapPicker);
    w.send(gk, Msg::PickMap("Lava Run".into()));
    w.send(gk, Msg::UseMap);
    assert_eq!(
        w.get(&hk).room_map(),
        "Painted Desert",
        "a guest doesn't set the map"
    );

    w.send(hk, Msg::OpenMapPicker);
    assert_eq!(
        w.get(&hk).map_picker().unwrap().picked.as_deref(),
        Some("Painted Desert")
    );
    w.send(hk, Msg::PickMap("Lava Run".into()));
    w.send(hk, Msg::UseMap);
    assert!(w.get(&hk).map_picker().is_none());
    assert_eq!(w.get(&gk).room_map(), "Lava Run");
    assert_eq!(w.get(&gk).games()[0].content.map, "Lava Run");
}

#[test]
fn the_map_picker_goes_by_the_seats_of_the_form_then_the_room() {
    let (mut l, _) = ready("Hostess");
    l.update(Msg::OpenHostForm);
    l.update(Msg::HostSeats(6));
    assert_eq!(l.picker_seats(), 6);

    let (mut w, hk, _) = seated();
    let seats = w.get(&hk).seats().len();
    assert_eq!(w.get(&hk).picker_seats(), seats);
    w.send(hk, Msg::AddSeat);
    assert_eq!(w.get(&hk).picker_seats(), seats + 1);
}

fn first_run() -> Lobby {
    let pk = Identity::generate().public_key();
    Lobby::new("/cfg".into(), Settings::default(), pk, NOW).0
}

#[test]
fn first_run_looks_for_the_game_when_btm_has_no_directory() {
    let mut l = first_run();
    let fx = l.update(Msg::BtmDefaults(BtmConfig {
        game_dir: Some("/from/btm".into()),
    }));
    assert!(fx.is_empty());
    assert_eq!(l.game_search(), &GameSearch::NotRun);

    let mut l = first_run();
    let fx = l.update(Msg::BtmDefaults(BtmConfig::default()));
    assert_eq!(kinds(&fx), ["find-game"]);
    assert!(l.update(Msg::FindGameDir).is_empty(), "already looking");
    l.update(Msg::GameDirsFound(vec!["/steam/ta".into()]));
    assert_eq!(l.form().game_dir, "/steam/ta");
}

#[test]
fn the_first_of_several_copies_is_chosen_and_the_others_offered() {
    let mut l = first_run();
    l.update(Msg::FindGameDir);
    let found: Vec<PathBuf> = vec!["/steam/ta".into(), "/gog/ta".into()];
    l.update(Msg::GameDirsFound(found.clone()));
    assert_eq!(l.form().game_dir, "/steam/ta");
    assert_eq!(l.game_search(), &GameSearch::Done(found));
}

#[test]
fn the_disks_are_searched_when_the_usual_places_have_no_game() {
    let mut l = first_run();
    l.update(Msg::FindGameDir);
    let fx = l.update(Msg::GameDirsFound(Vec::new()));
    assert_eq!(kinds(&fx), ["search-disks"]);
    assert_eq!(l.game_search(), &GameSearch::Further);
    assert!(l.update(Msg::FindGameDir).is_empty(), "still looking");
    assert!(l.update(Msg::GameDirsFound(Vec::new())).is_empty());
    assert_eq!(l.game_search(), &GameSearch::Done(Vec::new()));

    let mut l = first_run();
    l.update(Msg::FindGameDir);
    l.update(Msg::FormGameDir("/typed/meanwhile".into()));
    assert!(l.update(Msg::GameDirsFound(Vec::new())).is_empty());
}

#[test]
fn finding_the_game_never_replaces_the_players_directory() {
    let mut l = first_run();
    l.update(Msg::BtmDefaults(BtmConfig::default()));
    l.update(Msg::FormGameDir("/typed/meanwhile".into()));
    l.update(Msg::GameDirsFound(vec!["/steam/ta".into()]));
    assert_eq!(l.form().game_dir, "/typed/meanwhile");

    let (mut l, _) = ready("x");
    l.update(Msg::Tab(Tab::Settings));
    assert_eq!(kinds(&l.update(Msg::FindGameDir)), ["find-game"]);
    l.update(Msg::GameDirsFound(vec!["/steam/ta".into()]));
    assert_eq!(l.form().game_dir, "/games/ta");
    assert_eq!(
        l.game_search(),
        &GameSearch::Done(vec!["/steam/ta".into()]),
        "offered instead"
    );
}

#[test]
fn the_world_is_saved_as_it_is_chosen() {
    let (mut l, _) = ready("x");
    assert_eq!(kinds(&l.update(Msg::World("Ember".into()))), ["save"]);
    assert_eq!(l.settings().world, "Ember");
}

#[test]
fn a_search_ends_with_the_page_that_asked() {
    let (mut l, _) = ready("x");
    l.update(Msg::Tab(Tab::Settings));
    l.update(Msg::FindGameDir);
    l.update(Msg::Tab(Tab::Games));
    l.update(Msg::Tab(Tab::Settings));
    assert_eq!(l.game_search(), &GameSearch::NotRun);
    l.update(Msg::GameDirsFound(vec!["/steam/ta".into()]));
    assert_eq!(l.game_search(), &GameSearch::NotRun);
}

#[test]
fn a_new_game_directory_reads_its_maps() {
    let (mut l, _) = ready("x");
    l.update(maps_loaded(&["Lava Run"]));
    l.update(Msg::Tab(Tab::Settings));
    l.update(Msg::FormName("y".into()));
    assert!(!kinds(&l.update(Msg::SaveSettings)).contains(&"maps"));
    l.update(Msg::FormGameDir("/games/new".into()));
    let fx = l.update(Msg::SaveSettings);
    assert!(
        fx.iter()
            .any(|e| matches!(e, Effect::LoadMaps(d) if d == &PathBuf::from("/games/new")))
    );
    assert!(l.map_list().is_empty());
    assert!(l.update(Msg::ReloadMaps).is_empty(), "already reading them");
}

#[test]
fn a_map_the_room_cant_carry_is_not_used() {
    let (mut l, _) = ready("Hostess");
    let long = "L".repeat(lobby_core::protocol::MAP_MAX + 1);
    l.update(maps_loaded(&[&long, "Lava Run"]));
    l.update(Msg::OpenHostForm);
    assert_eq!(
        l.host_form().unwrap().map,
        "Lava Run",
        "the first usable map"
    );
    l.update(Msg::OpenMapPicker);
    l.update(Msg::PickMap(long.clone()));
    assert!(l.update(Msg::UseMap).is_empty());
    assert_eq!(l.host_form().unwrap().map, "Lava Run");
    assert!(l.map_picker().is_some(), "the picker stays open");
    assert!(l.notice().is_some());
}

#[test]
fn player_colours_come_from_the_game_directory() {
    let (mut l, _) = ready("x");
    let loaded = |dir: &str, colors| Msg::MapsLoaded {
        dir: dir.into(),
        result: Ok(Arc::new(vec![])),
        colors,
    };
    assert_eq!(l.player_colors(), &FALLBACK);
    l.update(loaded("/games/other", Some([[1, 2, 3]; 10])));
    assert_eq!(l.player_colors(), &FALLBACK, "not this game directory's");
    l.update(loaded("/games/ta", Some([[4, 5, 6]; 10])));
    assert_eq!(l.player_colors(), &[[4, 5, 6]; 10]);
    l.update(loaded("/games/ta", None));
    assert_eq!(l.player_colors(), &FALLBACK);
}

#[test]
fn a_colour_another_player_has_names_its_holder() {
    let (mut w, hk, gk) = seated();
    w.send(gk, Msg::Ready(false));
    w.send(gk, Msg::SeatColor(1, 7));
    for k in [&hk, &gk] {
        let l = w.get(k);
        assert_eq!(l.color_holder(0, 7).as_deref(), Some("Guest"));
        assert_eq!(l.color_holder(1, 0).as_deref(), Some("Hostess"));
        assert_eq!(l.color_holder(1, 7), None, "its own");
        assert_eq!(l.color_holder(1, 5), None, "free");
    }
    w.send(hk, Msg::AddSeat);
    let open = w.get(&hk).seat_rows()[2].seat.clone();
    assert_eq!(open.kind, SeatKind::Open);
    assert_eq!(
        w.get(&hk).color_holder(0, open.color),
        None,
        "an open seat holds no colour"
    );
}

#[test]
fn failed_maps_can_be_read_again() {
    let (mut l, _) = ready("x");
    l.update(Msg::MapsLoaded {
        dir: "/games/ta".into(),
        result: Err("not mounted".into()),
        colors: None,
    });
    assert!(matches!(l.maps(), MapList::Failed(..)));
    assert_eq!(kinds(&l.update(Msg::ReloadMaps)), ["maps"]);
    l.update(Msg::MapsLoaded {
        dir: "/games/ta".into(),
        result: Err("not mounted".into()),
        colors: None,
    });
    l.update(Msg::Tab(Tab::Settings));
    assert!(
        kinds(&l.update(Msg::SaveSettings)).contains(&"maps"),
        "the same directory, read again"
    );
}

#[test]
fn own_colours_are_picked_kept_and_given_to_btm() {
    let (mut w, hk, gk) = seated();
    let green = Rgb([212, 255, 30]);
    let blue = Rgb([0, 0, 255]);
    w.send(gk, Msg::OpenColorPicker(1));
    assert_eq!(w.get(&gk).color_picker(), None, "btm hasn't said it can");
    let token = match w.get(&hk).session() {
        Session::Host(h) => h.token,
        s => panic!("{s:?}"),
    };
    let takes = |token| Msg::OwnColors { token, takes: true };
    w.send(hk, takes(token + 1));
    assert!(!w.get(&hk).takes_own_colors(), "another room's answer");
    w.send(hk, takes(token));
    assert!(w.get(&hk).takes_own_colors() && w.get(&gk).takes_own_colors());

    w.send(gk, Msg::Ready(false));
    w.send(gk, Msg::OpenColorPicker(0));
    assert_eq!(w.get(&gk).color_picker(), None, "the host's seat");
    w.send(gk, Msg::OpenColorPicker(1));
    let picker = w.get(&gk).color_picker().unwrap();
    assert_eq!(picker.color, Rgb(FALLBACK[1]), "starts from the seat's");
    w.send(gk, Msg::ColorHex("#d4ff1".into()));
    let picker = w.get(&gk).color_picker().unwrap();
    assert!(!picker.is_hex_read() && picker.color == Rgb(FALLBACK[1]));
    w.send(gk, Msg::ColorHex("#d4ff1e".into()));
    assert_eq!(w.get(&gk).color_picker().unwrap().color, green);
    let hsl = |hue, saturation, lightness| Hsl {
        hue,
        saturation,
        lightness,
    };
    w.send(gk, Msg::PickColor(hsl(240, 100, 50)));
    assert_eq!(w.get(&gk).color_picker().unwrap().hex, "0000FF");
    w.send(gk, Msg::PickColor(hsl(240, 0, 50)));
    let picker = w.get(&gk).color_picker().unwrap();
    assert_eq!((picker.hsl.hue, picker.color), (240, Rgb([128; 3])));
    w.take(&gk);
    w.send(gk, Msg::UseColor(green));
    assert_eq!(w.get(&gk).color_picker(), None);
    assert_eq!(w.get(&hk).seats()[1].rgb, Some(green));
    assert_eq!(w.get(&gk).seats()[1].rgb, Some(green));
    match &w.take(&gk)[0] {
        Effect::SaveSettings(s) => assert_eq!(s.recent_colors, [green]),
        e => panic!("{e:?}"),
    }

    w.send(hk, Msg::OpenColorPicker(0));
    w.send(hk, Msg::UseColor(green));
    assert_eq!(w.get(&hk).notice(), Some("Guest has that colour."));
    assert!(w.get(&hk).settings().recent_colors.is_empty());
    w.send(hk, Msg::UseColor(blue));
    assert_eq!(w.get(&hk).seats()[0].rgb, Some(blue));
    w.send(hk, Msg::SeatColor(0, 0));
    assert_eq!(w.get(&hk).seats()[0].rgb, None, "back to the game's");
    assert_eq!(w.get(&hk).settings().recent_colors, [blue]);

    readies(&mut w, gk);
    w.take(&hk);
    w.send(hk, Msg::Start);
    let fx = w.take(&hk);
    let launch = fx.iter().find_map(|e| match e {
        Effect::StartHost { launch, .. } => Some(launch),
        _ => None,
    });
    let shown: Vec<_> = launch.unwrap().seats.iter().map(|s| s.rgb).collect();
    assert_eq!(shown, [None, Some(green.0)]);
}

fn takes_own_colors(w: &mut World, host: PublicKey) {
    let token = match w.get(&host).session() {
        Session::Host(h) => h.token,
        s => panic!("{s:?}"),
    };
    w.send(host, Msg::OwnColors { token, takes: true });
}

#[test]
fn colours_that_are_too_close_are_warned_of() {
    let (mut w, hk, gk) = seated();
    w.send(gk, Msg::Ready(false));
    takes_own_colors(&mut w, hk);
    assert!(w.get(&hk).color_warnings().is_empty());
    let orange = Rgb([255, 128, 0]);
    w.send(gk, Msg::OpenColorPicker(1));
    w.send(gk, Msg::UseColor(orange));
    let near = Rgb([255, 140, 20]);
    let host = w.get(&hk);
    assert_eq!(host.close_color(0, near).as_deref(), Some("Guest"));
    assert_eq!(host.close_color(1, near), None, "its own seat");
    assert_eq!(host.close_color(0, Rgb([0, 0, 255])), None);
    w.send(hk, Msg::OpenColorPicker(0));
    w.send(hk, Msg::UseColor(near));
    assert_eq!(
        w.get(&hk).seats()[0].rgb,
        Some(near),
        "it is only a warning"
    );
    for who in [hk, gk] {
        let says = w.get(&who).color_warnings();
        assert_eq!(says.len(), 1);
        assert!(says[0].says.contains("(seats 1 and 2)"), "{says:?}");
        assert_eq!(says[0].can_fix, who == hk, "only the host");
    }

    let rgbs = |w: &World| [0, 1].map(|i: usize| w.get(&hk).seats()[i].rgb);
    w.take(&gk);
    w.send(gk, Msg::FixColors(0, 1));
    assert!(w.take(&gk).is_empty());
    assert_eq!(rgbs(&w), [Some(near), Some(orange)]);
    w.send(hk, Msg::OpenColorPicker(0));
    w.send(hk, Msg::UseColor(Rgb([1, 2, 3])));
    w.send(gk, Msg::OpenColorPicker(1));
    w.send(gk, Msg::UseColor(Rgb([4, 5, 6])));
    w.send(hk, Msg::FixColors(0, 1));
    assert!(w.get(&gk).color_warnings().is_empty());
    let [host, guest] = rgbs(&w);
    assert!(
        host != Some(Rgb([1, 2, 3])) && guest != Some(Rgb([4, 5, 6])),
        "both"
    );
    assert_eq!(w.get(&hk).settings().recent_colors[0], Rgb([1, 2, 3]));
    w.send(hk, Msg::SeatColor(0, 0));
    assert!(w.get(&hk).color_warnings().is_empty());
}

#[test]
fn a_picked_colour_of_the_game_is_the_games() {
    let (mut w, hk, gk) = seated();
    takes_own_colors(&mut w, hk);
    w.send(hk, Msg::OpenColorPicker(0));
    w.send(hk, Msg::UseColor(Rgb(FALLBACK[1])));
    assert_eq!(w.get(&hk).notice(), Some("Guest has that colour."));
    w.send(hk, Msg::UseColor(Rgb(FALLBACK[6])));
    let s = &w.get(&hk).seats()[0];
    assert_eq!((s.color, s.rgb), (6, None));
    w.send(gk, Msg::SeatColor(1, 6));
    assert_eq!(w.get(&hk).seats()[1].color, 1, "the host has it");
}

#[test]
fn a_colour_picker_that_lost_its_seat_stays_closed() {
    let (mut w, hk, gk) = seated();
    takes_own_colors(&mut w, hk);
    w.send(gk, Msg::Leave);
    w.send(hk, Msg::OpenColorPicker(1));
    assert!(w.get(&hk).color_picker().is_some());
    let (guest, pk) = ready("Late");
    w.add(guest, pk);
    w.send(hk, Msg::JoinRule(JoinRule::Everyone));
    let game = w.listing.clone().unwrap().0;
    let listing = Listing {
        game: game.clone(),
        host: hk,
        created_at: NOW,
        expires_at: Some(NOW + 120),
        content: match w.get(&hk).session() {
            Session::Host(h) => h.room.as_ref().unwrap().listing(),
            s => panic!("{s:?}"),
        },
    };
    w.send(pk, Msg::Listing(listing));
    w.take(&pk);
    w.send(pk, Msg::Join { game, host: hk });
    let token = token_of(&w.take(&pk));
    let result = Ok(net(50001));
    w.send(pk, Msg::Discovered { token, result });
    assert_eq!(w.get(&hk).seats()[1].pubkey, Some(pk));
    assert_eq!(w.get(&hk).color_picker(), None);
    w.send(hk, Msg::Kick(pk));
    assert_eq!(w.get(&hk).seats()[1].kind, SeatKind::Open);
    assert_eq!(w.get(&hk).color_picker(), None);
}

#[test]
fn a_btm_that_answers_before_the_room_is_open_counts() {
    let (mut l, _) = ready("Hostess");
    l.update(Msg::OpenHostForm);
    let token = token_of(&l.update(Msg::CreateRoom));
    l.update(Msg::OwnColors { token, takes: true });
    assert!(!l.takes_own_colors());
    let result = Ok(net(40000));
    l.update(Msg::Discovered { token, result });
    assert!(l.takes_own_colors());
}

#[test]
fn host_and_guest_chat_change_seats_and_launch_in_order() {
    let (mut w, hk, gk) = seated();
    let room_seats = |w: &World| w.get(&hk).seats().to_vec();
    assert_eq!(room_seats(&w)[1].pubkey, Some(gk));
    assert_eq!(w.get(&gk).seats(), room_seats(&w).as_slice());
    assert!(w.get(&hk).btm_warnings().is_empty());

    w.send(gk, Msg::ChatInput("hello host".into()));
    w.send(gk, Msg::SendChat);
    w.send(hk, Msg::ChatInput("hi guest".into()));
    w.send(hk, Msg::SendChat);
    let lines = |l: &Lobby| {
        l.chat()
            .into_iter()
            .map(|c| format!("{}: {}", l.name_of(&c.from), c.text))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        lines(w.get(&hk)),
        ["Guest: hello host", "Hostess: hi guest"]
    );
    assert_eq!(lines(w.get(&gk)), lines(w.get(&hk)));

    w.send(gk, Msg::Ready(false));
    w.send(gk, Msg::SeatColor(1, 7));
    w.send(gk, Msg::SeatTeam(1, 2));
    w.send(gk, Msg::SeatSide(1, Side::Arm));
    let s = &room_seats(&w)[1];
    assert_eq!((s.color, s.team, s.side), (7, 2, Side::Arm));
    w.send(gk, Msg::SeatColor(0, 5));
    assert_eq!(
        room_seats(&w)[0].color,
        0,
        "a guest changes only its own seat"
    );

    w.send(hk, Msg::AddComputer(2));
    assert_eq!(room_seats(&w)[2].kind, SeatKind::Ai);
    assert_eq!(w.get(&gk).seats()[2].kind, SeatKind::Ai);
    w.send(hk, Msg::RemoveComputer(2));
    w.send(hk, Msg::MapDraft("Lava Run".into()));
    w.send(hk, Msg::ApplyMap);
    w.send(hk, Msg::CommanderDeath(false));
    assert_eq!(w.get(&gk).room_map(), "Lava Run");
    assert!(!w.get(&gk).room_commander_death());
    let latest = w.get(&gk).games();
    assert_eq!(latest[0].content.map, "Lava Run");
    readies(&mut w, gk);
    w.take(&hk);
    w.take(&gk);

    assert_eq!(w.get(&hk).check_start(), Ok(()));
    w.send(hk, Msg::Start);
    let fx = w.take(&hk);
    assert_eq!(kinds(&fx), ["send", "update-listing", "start-host"]);
    match &fx[1] {
        Effect::UpdateListing(c) => assert_eq!(c.state, ListingState::Started),
        e => panic!("{e:?}"),
    }
    let (launch, punch) = match &fx[2] {
        Effect::StartHost { launch, punch, .. } => (launch.clone(), punch.clone()),
        e => panic!("{e:?}"),
    };
    assert_eq!(punch, ["127.0.0.1:50000".parse().unwrap()]);
    assert_eq!(launch.btm, PathBuf::from(BTM), "the room's release");
    assert_eq!(launch.port, 40000);
    assert_eq!(launch.advertise.to_string(), "127.0.0.1");
    assert_eq!(launch.seats.len(), 2, "open seats are dropped");
    assert_eq!(launch.seats[1].color, 7);
    assert_eq!(launch.map, "Lava Run");
    assert!(!launch.commander_death);
    assert_eq!(launch.name, "Hostess");
    assert_eq!(
        launch.net_out,
        PathBuf::from("/cfg/Hostess/runs").join(w.get(&gk).games()[0].game.clone())
    );
    assert!(launch.args().is_ok());
    assert_eq!(w.get(&hk).page(), Page::Match);
    assert_eq!(w.get(&hk).btm(), BtmState::Starting);
    assert!(
        w.take(&gk).is_empty(),
        "no launch before the host's btm runs"
    );

    w.send(hk, Msg::BtmStarted(Ok(())));
    assert_eq!(kinds(&w.take(&hk)), ["send", "wait"]);
    let fx = w.take(&gk);
    let guest_launch = match &fx[..] {
        [Effect::StartGuest { launch, .. }] => launch.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(guest_launch.btm, PathBuf::from(BTM));
    assert_eq!(guest_launch.slot, 1);
    assert_eq!(guest_launch.port, 50000);
    assert!(guest_launch.invite.starts_with("BTM-"));
    assert_eq!(w.get(&gk).page(), Page::Match);

    w.send(gk, Msg::BtmStarted(Ok(())));
    assert_eq!(kinds(&w.take(&gk)), ["wait"]);

    let ended = |outcome, code| Ended {
        outcome,
        code,
        lockstep: Some("lockstep: decided at tick 900\n".into()),
        log: Some(BtmLog {
            path: "/data/logs/btm-1.log".into(),
            errors: 0,
            warnings: 2,
        }),
        rejoin: None,
    };
    w.send(gk, Msg::BtmEnded(Ok(ended(Outcome::Finished, Some(0)))));
    assert!(
        !kinds(&w.take(&gk)).contains(&"send"),
        "a guest that played tells nobody"
    );
    assert!(w.take(&hk).is_empty());
    let f = w.get(&gk).outcome().unwrap();
    assert_eq!(f.outcome, Some(Outcome::Finished));
    assert_eq!(
        f.lockstep.as_deref(),
        Some("lockstep: decided at tick 900\n")
    );
    assert_eq!(f.log.as_ref().unwrap().warnings, 2);
    assert_eq!(w.get(&gk).page(), Page::Outcome);
    w.send(gk, Msg::CopyLogPath);
    match &w.take(&gk)[..] {
        [Effect::Copy(path)] => assert_eq!(path, "/data/logs/btm-1.log"),
        fx => panic!("{fx:?}"),
    }

    w.send(hk, Msg::BtmEnded(Ok(ended(Outcome::Finished, Some(0)))));
    assert_eq!(kinds(&w.take(&hk)), ["send", "close-listing", "close"]);
    assert_eq!(w.get(&hk).page(), Page::Outcome);
    assert!(matches!(w.get(&hk).session(), Session::None));
    w.send(hk, Msg::CloseOutcome);
    assert_eq!(w.get(&hk).page(), Page::Games);
}

#[test]
fn a_guest_whose_btm_never_joined_makes_the_host_stop_its_btm() {
    let (mut w, hk, gk) = seated();
    w.send(hk, Msg::Start);
    w.send(hk, Msg::BtmStarted(Ok(())));
    w.send(gk, Msg::BtmStarted(Ok(())));
    w.take(&hk);
    w.take(&gk);
    w.send(
        gk,
        Msg::BtmEnded(Ok(Ended {
            outcome: Outcome::NeverStarted,
            code: Some(2),
            lockstep: Some("lockstep: no answer from the host's address\n".into()),
            log: None,
            rejoin: None,
        })),
    );
    assert!(kinds(&w.take(&gk)).contains(&"send"));
    // the only guest gone, no `room` is sent; the listing still shows the empty seat
    assert_eq!(kinds(&w.take(&hk)), ["update-listing", "kill"]);
    w.send(
        hk,
        Msg::BtmEnded(Ok(Ended {
            outcome: Outcome::Stopped,
            code: None,
            lockstep: None,
            log: None,
            rejoin: None,
        })),
    );
    let f = w.get(&hk).outcome().unwrap();
    assert_eq!(f.outcome, Some(Outcome::Stopped));
    assert_eq!(f.text, "The match never started: Guest's btm didn't join.");
    assert_eq!(
        f.lockstep.as_deref(),
        Some("lockstep: no answer from the host's address")
    );
}

#[test]
fn a_guest_whose_btm_fails_to_start_leaves() {
    let (mut w, hk, gk) = seated();
    w.send(hk, Msg::Start);
    w.send(hk, Msg::BtmStarted(Ok(())));
    w.take(&hk);
    w.take(&gk);
    w.send(gk, Msg::BtmStarted(Err("cannot start btm".into())));
    assert!(
        w.get(&gk)
            .outcome()
            .unwrap()
            .text
            .contains("cannot start btm")
    );
    assert_eq!(kinds(&w.take(&hk)), ["update-listing", "kill"]);
}

#[test]
fn the_host_cancels_and_a_kill_during_start_is_kept() {
    let (mut w, hk, _gk) = seated();
    w.send(hk, Msg::Start);
    w.take(&hk);
    w.send(hk, Msg::StopBtm);
    assert_eq!(kinds(&w.take(&hk)), ["kill"]);
    w.send(hk, Msg::BtmStarted(Ok(())));
    assert_eq!(
        kinds(&w.take(&hk)),
        ["wait", "kill"],
        "no launch after a cancel"
    );
}

#[test]
fn leaving_and_closing_a_room() {
    let (mut w, hk, gk) = seated();
    w.send(gk, Msg::Leave);
    assert_eq!(kinds(&w.take(&gk)), ["send", "close"]);
    assert_eq!(w.get(&gk).page(), Page::Games);
    assert_eq!(w.get(&hk).seats()[1].kind, SeatKind::Open);

    let (mut w, hk, gk) = seated();
    w.send(hk, Msg::Leave);
    assert_eq!(kinds(&w.take(&hk)), ["send", "close-listing", "close"]);
    assert_eq!(w.get(&gk).page(), Page::Games);
    assert_eq!(w.get(&gk).notice(), Some("The host closed the room."));
    assert_eq!(kinds(&w.take(&gk)), ["close"]);
}

#[test]
fn a_kicked_guest_is_sent_back_and_refused_after() {
    let (mut w, hk, gk) = seated();
    w.send(hk, Msg::Kick(gk));
    assert_eq!(w.get(&gk).page(), Page::Games);
    assert!(w.get(&gk).notice().unwrap().contains("removed"));
    assert_eq!(w.get(&hk).seats()[1].kind, SeatKind::Open);
    let game = w.get(&gk).games()[0].game.clone();
    w.take(&gk);
    w.send(gk, Msg::Join { game, host: hk });
    let token = token_of(&w.take(&gk));
    w.send(
        gk,
        Msg::Discovered {
            token,
            result: Ok(net(50001)),
        },
    );
    assert!(w.get(&gk).notice().unwrap().contains("refused"));
    assert!(matches!(w.get(&gk).session(), Session::None));
}

#[test]
fn a_guest_on_another_build_is_warned_about_not_refused() {
    let (host, hk) = ready("Hostess");
    let mut w = World::new(vec![(host, hk)]);
    let game = open_room(&mut w, hk);
    let gk = Identity::generate().public_key();
    w.send(
        hk,
        Msg::Incoming(Incoming {
            sender: gk,
            created_at: NOW,
            message: Message {
                game,
                body: Body::Join {
                    name: "Old".into(),
                    btm: "0.1.0 (bbbbbbb)".into(),
                    can_ready: false,
                },
            },
        }),
    );
    assert!(w.get(&hk).seats().iter().any(|s| s.pubkey == Some(gk)));
    assert_eq!(
        w.get(&hk).btm_warnings(),
        ["Old has btm 0.1.0 (bbbbbbb), not v0.1.4: the match may not start."]
    );
}

#[test]
fn a_late_discovery_after_leaving_closes_its_endpoint() {
    let (mut host, _) = ready("Hostess");
    host.update(Msg::OpenHostForm);
    let token = token_of(&host.update(Msg::CreateRoom));
    assert_eq!(
        host.room_status().as_deref(),
        Some("Setting up the network…")
    );
    assert!(matches!(
        host.update(Msg::Leave)[..],
        [Effect::CloseEndpoint { token: t }] if t == token
    ));
    let fx = host.update(Msg::Discovered {
        token,
        result: Ok(net(40000)),
    });
    assert!(matches!(fx[..], [Effect::CloseEndpoint { token: t }] if t == token));
    assert!(matches!(host.session(), Session::None));
}

#[test]
fn a_failed_discovery_goes_back_with_a_notice() {
    let (mut host, _) = ready("Hostess");
    host.update(Msg::OpenHostForm);
    let token = token_of(&host.update(Msg::CreateRoom));
    let fx = host.update(Msg::Discovered {
        token,
        result: Err("no STUN server answered".into()),
    });
    assert_eq!(kinds(&fx), ["close"]);
    assert_eq!(host.page(), Page::Games);
    assert!(host.notice().unwrap().contains("no STUN server answered"));
}

#[test]
fn a_silent_host_gets_the_join_again_then_is_given_up() {
    let (host, hk) = ready("Hostess");
    let (mut guest, _) = ready("Guest");
    let mut w = World::new(vec![(host, hk)]);
    w.send(hk, Msg::OpenHostForm);
    w.take(&hk);
    let token = token_of(&{
        w.send(hk, Msg::CreateRoom);
        w.take(&hk)
    });
    w.send(
        hk,
        Msg::Discovered {
            token,
            result: Ok(net(40000)),
        },
    );
    let (game, content) = match &w.take(&hk)[..] {
        [Effect::HostListing { game, content }] => (game.clone(), content.clone()),
        other => panic!("{other:?}"),
    };
    guest.update(Msg::Listing(Listing {
        game: game.clone(),
        host: hk,
        created_at: NOW,
        expires_at: Some(NOW + 120),
        content,
    }));
    let token = token_of(&guest.update(Msg::Join { game, host: hk }));
    assert_eq!(
        kinds(&guest.update(Msg::Discovered {
            token,
            result: Ok(net(50000)),
        })),
        ["send"]
    );
    let mut joins = 1;
    let mut t = NOW;
    while matches!(guest.session(), Session::Guest(_)) {
        t += 1;
        let fx = guest.update(Msg::Tick(t));
        joins += fx
            .iter()
            .filter(|e| matches!(e, Effect::Send(o) if matches!(o[0].message.body, lobby_core::protocol::Body::Join { .. })))
            .count();
        assert!(t < NOW + 100);
    }
    assert_eq!(joins, JOIN_TRIES as usize);
    assert_eq!(guest.notice(), Some("The host didn't answer."));
}

#[test]
fn outside_address_changes_reach_the_host() {
    let (mut w, hk, gk) = seated();
    let token = match w.get(&gk).session() {
        Session::Guest(g) => g.token,
        _ => unreachable!(),
    };
    let moved = net(50999).outside;
    w.send(
        gk,
        Msg::Outside {
            token,
            outside: Some(moved),
            lan: None,
        },
    );
    match w.get(&hk).session() {
        Session::Host(h) => {
            let room = h.room.as_ref().unwrap();
            assert_eq!(
                room.guest(&gk).unwrap().addr.as_deref(),
                Some("127.0.0.1:50999")
            );
            assert_eq!(h.phase, HostPhase::Open);
        }
        _ => unreachable!(),
    }
    let mut t = NOW;
    let mut asked = false;
    for _ in 0..10 {
        t += 1;
        let fx = w.lobbies.get_mut(&gk).unwrap().update(Msg::Tick(t));
        asked |= kinds(&fx).contains(&"outside");
    }
    assert!(
        asked,
        "the guest asks its endpoint for its address now and then"
    );
}

#[test]
fn friends_following_and_followers() {
    let (mut l, me) = ready("Me");
    assert_eq!(kinds(&l.update(Msg::Tab(Tab::Friends))), ["followers"]);
    assert_eq!(l.page(), Page::Friends);
    l.update(Msg::FriendInput("npub1nope".into()));
    assert!(l.update(Msg::Follow).is_empty());
    assert!(l.notice().is_some());
    l.update(Msg::FriendInput(lobby_core::identity::npub(&me)));
    assert!(l.update(Msg::Follow).is_empty(), "not oneself");

    let friend = Identity::generate().public_key();
    let followed = Identity::generate().public_key();
    let follower = Identity::generate().public_key();
    let stranger = Identity::generate().public_key();
    l.update(Msg::FriendInput(format!(
        " {} ",
        lobby_core::identity::npub(&friend)
    )));
    assert!(matches!(l.update(Msg::Follow)[..], [Effect::Follow(pk)] if pk == friend));
    assert_eq!(l.friend_input(), "");
    assert_eq!(kinds(&l.update(Msg::Followed(Ok(())))), ["follows"]);
    assert_eq!(
        kinds(&l.update(Msg::Follows(Ok(vec![friend, followed])))),
        ["profiles"]
    );
    l.update(Msg::Profiles(HashMap::from([(
        friend,
        lobby_core::client::Profile {
            pubkey: friend,
            name: Some("Buddy".into()),
            picture: None,
        },
    )])));
    assert_eq!(l.profile_name(&friend), Some("Buddy"));

    let fx = l.update(Msg::Followers(Ok(vec![me, friend, follower])));
    assert!(
        matches!(&fx[..], [Effect::FetchProfiles(keys)] if keys == &[follower]),
        "only names not known yet: {fx:?}"
    );
    assert_eq!(l.followers(), [friend, follower], "never oneself");
    assert!(l.follows_me(&follower));
    assert!(!l.follows_me(&followed));
    assert!(l.is_friend(&friend));
    assert!(!l.is_friend(&followed) && l.is_following(&followed));
    assert!(!l.is_friend(&follower) && !l.is_following(&follower));
    assert_eq!(l.friends(), [friend]);
    assert_eq!(l.following_only(), [followed]);
    assert_eq!(l.followers_only(), [follower]);

    assert!(
        matches!(l.update(Msg::FollowBack(follower))[..], [Effect::Follow(pk)] if pk == follower)
    );
    assert!(matches!(l.update(Msg::Unfollow(friend))[..], [Effect::Unfollow(pk)] if pk == friend));
    assert!(
        l.update(Msg::Followers(Ok(vec![friend]))).is_empty(),
        "names already known"
    );
    assert!(
        l.followers_only().is_empty(),
        "unfollows show up on a refetch"
    );

    l.update(Msg::Tab(Tab::Games));
    assert_eq!(kinds(&l.update(Msg::Tab(Tab::Friends))), ["followers"]);
    l.update(Msg::Connected(Err("down".into())));
    assert!(l.update(Msg::Tab(Tab::Friends)).is_empty(), "offline");

    let listing = |host, created_at| Listing {
        game: format!("{created_at:016x}"),
        host,
        created_at,
        expires_at: Some(NOW + 120),
        content: lobby_core::protocol::ListingContent {
            watch: false,
            title: "t".into(),
            map: "m".into(),
            commander_death: true,
            options: Default::default(),
            ask: false,
            btm: "0.1.0 (aaaaaaa)".into(),
            seats: vec![],
            state: ListingState::Open,
            mods: Some(Vec::new()),
            mods_rev: 0,
        },
    };
    l.update(Msg::Listing(listing(stranger, NOW + 5)));
    l.update(Msg::Listing(listing(followed, NOW + 3)));
    l.update(Msg::Listing(listing(follower, NOW + 4)));
    l.update(Msg::Listing(listing(friend, NOW)));
    let hosts: Vec<_> = l.games().iter().map(|g| g.host).collect();
    assert_eq!(hosts, [friend, followed, stranger, follower]);

    assert_eq!(l.trust(&friend), Some(Trust::Friend));
    assert_eq!(l.trust(&followed), Some(Trust::Following));
    assert_eq!(l.trust(&stranger), None);
    assert_eq!(l.trust(&follower), None);
    let mut posing = listing(stranger, NOW + 6);
    posing.content.seats = vec![lobby_core::protocol::Seat {
        slot: 0,
        kind: SeatKind::Human,
        name: Some("Buddy".into()),
        pubkey: Some(stranger),
        side: Side::Arm,
        color: 0,
        rgb: None,
        team: 0,
        computer: None,
        ready: None,
    }];
    assert_eq!(l.host_label(&posing), short_npub(&stranger));
    assert_eq!(l.host_label(&listing(friend, NOW)), "Buddy");
    assert_eq!(l.host_label(&listing(followed, NOW)), short_npub(&followed));

    l.update(Msg::Tick(NOW + 121));
    assert!(l.games().is_empty(), "expired listings go");
}

#[test]
fn a_listing_whose_game_id_is_not_16_hex_digits_is_dropped() {
    let (mut l, _) = ready("Me");
    let host = Identity::generate().public_key();
    for game in [
        "/tmp/evil",
        "../../../../tmp",
        "0123456789ABCDEF",
        "0123456789abcdef",
    ] {
        l.update(Msg::Listing(Listing {
            game: game.into(),
            host,
            created_at: NOW,
            expires_at: Some(NOW + 120),
            content: lobby_core::protocol::ListingContent {
                watch: false,
                title: "t".into(),
                map: "m".into(),
                commander_death: true,
                options: Default::default(),
                ask: false,
                btm: "0.1.0 (aaaaaaa)".into(),
                seats: vec![],
                state: ListingState::Open,
                mods: Some(Vec::new()),
                mods_rev: 0,
            },
        }));
    }
    let games: Vec<_> = l.games().iter().map(|g| g.game.clone()).collect();
    assert_eq!(games, ["0123456789abcdef"]);
}

#[test]
fn saving_settings_reconnects_when_needed() {
    let (mut l, _) = ready("Me");
    l.update(Msg::Tab(Tab::Settings));
    assert_eq!(l.form().relays, "ws://127.0.0.1:7777");
    l.update(Msg::FormRelays("http://nope".into()));
    assert!(l.update(Msg::SaveSettings).is_empty());
    l.update(Msg::FormRelays(
        "ws://127.0.0.1:7777, wss://relay.example".into(),
    ));
    l.update(Msg::FormName("Renamed".into()));
    let fx = l.update(Msg::SaveSettings);
    assert_eq!(kinds(&fx), ["save", "connect"]);
    assert_eq!(
        l.settings().relays,
        ["ws://127.0.0.1:7777", "wss://relay.example"]
    );

    l.update(Msg::FormName("Again".into()));
    assert_eq!(kinds(&l.update(Msg::SaveSettings)), ["save"]);
    l.update(Msg::Connected(Ok(2)));
    l.update(Msg::FormName("Third".into()));
    assert_eq!(kinds(&l.update(Msg::SaveSettings)), ["save", "profile"]);
}

#[test]
fn the_backup_warning_stays_until_the_nsec_was_seen() {
    let (mut l, pk) = ready("Me");
    let nsec = Identity::generate().nsec();
    let backup = |l: &mut Lobby, m| l.update(Msg::Backup(m));
    assert!(l.warns_of_backup());
    backup(&mut l, BackupMsg::Open);
    assert_eq!(l.backup(), None, "it opens on the settings page only");

    l.update(Msg::Tab(Tab::Settings));
    backup(&mut l, BackupMsg::Open);
    assert_eq!(l.backup(), Some(&Backup::About));
    assert!(backup(&mut l, BackupMsg::Copy).is_empty());
    assert_eq!(kinds(&backup(&mut l, BackupMsg::View)), ["read-nsec"]);
    backup(&mut l, BackupMsg::Close);
    assert!(backup(&mut l, BackupMsg::Read(nsec.clone())).is_empty());
    assert_eq!(l.backup(), None, "a late answer shows nothing");
    l.update(Msg::Tab(Tab::Games));
    assert!(l.warns_of_backup(), "it was not seen yet");

    l.update(Msg::Tab(Tab::Settings));
    backup(&mut l, BackupMsg::Open);
    backup(&mut l, BackupMsg::View);
    let fx = backup(&mut l, BackupMsg::Read(nsec.clone()));
    assert!(matches!(&fx[..], [Effect::SaveSettings(s)] if s.nsec_viewed == Some(pk)));
    assert_eq!(l.backup(), Some(&Backup::Shown(nsec.clone())));
    let fx = backup(&mut l, BackupMsg::Copy);
    assert!(matches!(&fx[..], [Effect::CopyNsec(n)] if *n == nsec));
    assert!(!format!("{l:?} {fx:?}").contains(nsec.as_str()));

    l.update(Msg::Tab(Tab::Games));
    assert_eq!(l.backup(), None);
    assert!(!l.warns_of_backup());
}

#[test]
fn an_nsec_is_imported_from_the_settings_and_the_first_run() {
    let typed = |s: &str| BackupMsg::Type(s.to_string().into());
    let backup = |l: &mut Lobby, m| l.update(Msg::Backup(m));
    let failed = |l: &Lobby| match l.backup() {
        Some(Backup::Import(f)) => (f.busy, f.failed.clone()),
        b => panic!("{b:?}"),
    };
    let (mut settled, _) = ready("Me");
    backup(&mut settled, BackupMsg::OpenImport);
    assert_eq!(settled.backup(), None, "not from the games page");
    settled.update(Msg::Tab(Tab::Settings));
    let pk = Identity::generate().public_key();
    let (first, _) = Lobby::new("/cfg".into(), Settings::default(), pk, NOW);
    for mut l in [settled, first] {
        backup(&mut l, BackupMsg::OpenImport);
        assert!(
            backup(&mut l, BackupMsg::Import).is_empty(),
            "nothing typed"
        );
        backup(&mut l, typed("nsec1nope"));
        let fx = backup(&mut l, BackupMsg::Import);
        assert_eq!(kinds(&fx), ["import-nsec"]);
        assert!(!format!("{fx:?} {l:?}").contains("nsec1nope"));
        assert!(
            backup(&mut l, BackupMsg::Import).is_empty(),
            "one at a time"
        );
        backup(&mut l, BackupMsg::Close);
        assert_eq!(failed(&l), (true, None), "it stays open until it is stored");
        backup(&mut l, BackupMsg::Imported(Err("no".into())));
        assert_eq!(failed(&l), (false, Some("no".into())));
        backup(&mut l, typed("nsec1other"));
        assert_eq!(failed(&l), (false, None));
        backup(&mut l, BackupMsg::Import);
        let other = Identity::generate().public_key();
        let fx = backup(&mut l, BackupMsg::Imported(Ok(other)));
        assert_eq!(kinds(&fx), ["save", "reload"]);
        assert!(matches!(&fx[1], Effect::Reload(s) if s.nsec_viewed == Some(other)));
        assert_eq!(l.backup(), None);
    }
}

#[test]
fn an_import_waits_for_what_it_would_cut_short() {
    let refused = |l: &mut Lobby| {
        l.update(Msg::Tab(Tab::Settings));
        l.update(Msg::Backup(BackupMsg::OpenImport));
        l.update(Msg::Backup(BackupMsg::Type("nsec1x".to_string().into())));
        let refused = l.import_refusal().is_some();
        let fx = l.update(Msg::Backup(BackupMsg::Import));
        assert_eq!(fx.is_empty(), refused, "{fx:?}");
        refused
    };
    let (mut l, _) = ready("Me");
    assert!(!refused(&mut l));

    let (mut l, _) = ready("Me");
    l.update(Msg::Tab(Tab::Settings));
    l.update(Msg::FormName("Vesper".into()));
    assert!(refused(&mut l), "a name that isn't saved");
    l.update(Msg::SaveSettings);
    assert!(!refused(&mut l));

    let (mut l, _) = ready("Me");
    let bob = Identity::generate().public_key();
    l.update(Msg::Dms(DmMsg::Open(bob)));
    l.update(Msg::Dms(DmMsg::Input("hello".into())));
    assert_eq!(kinds(&l.update(Msg::Dms(DmMsg::Send))), ["dm-send"]);
    assert!(refused(&mut l), "a message on its way");

    let (mut l, _) = ready("Me");
    l.update(Msg::DownloadNewest);
    assert!(refused(&mut l), "a download");
}

#[test]
fn an_imported_account_keeps_following_whom_the_old_one_blocked() {
    let (mut l, _) = ready("Me");
    let [ann, bob, eve] = [key(), key(), key()];
    for pk in [ann, bob] {
        l.update(Msg::Block(pk));
    }
    let account = key();
    let fx = l.update(Msg::Backup(BackupMsg::Imported(Ok(account))));
    let [_, Effect::Reload(s)] = &fx[..] else {
        panic!("{fx:?}")
    };
    let (mut l, _) = Lobby::new("/cfg".into(), s.clone(), account, NOW);
    l.update(Msg::Connected(Ok(1)));
    // blocked as the new account
    l.update(Msg::Block(eve));
    let fx = l.update(Msg::Follows(Ok(vec![ann, eve])));
    let unfollowed = fx.iter().filter_map(|e| match e {
        Effect::Unfollow(pk) => Some(*pk),
        _ => None,
    });
    assert_eq!(unfollowed.collect::<Vec<_>>(), [eve]);
    assert_eq!(l.blocked(), [bob, eve]);
    assert!(l.settings().blocked_before_import.is_empty());
}

#[test]
fn a_new_account_is_warned_about_again() {
    let old = Settings {
        nsec_viewed: Some(Identity::generate().public_key()),
        ..settings("Me")
    };
    let pk = Identity::generate().public_key();
    let (l, _) = Lobby::new("/cfg".into(), old, pk, NOW);
    assert!(l.warns_of_backup());
}

#[test]
fn a_shown_nsec_doesnt_follow_the_player_into_a_room() {
    let (host, hk) = ready("Hostess");
    let (guest, gk) = bare("Guest");
    let mut w = World::new(vec![(host, hk), (guest, gk)]);
    open_room(&mut w, hk);
    let game = w.get(&gk).games()[0].game.clone();
    w.send(gk, Msg::Join { game, host: hk });
    w.send(gk, releases(&[RELEASE]));
    let token = download_token(&w.take(&gk));
    w.send(gk, Msg::Tab(Tab::Settings));
    w.send(gk, Msg::Backup(BackupMsg::Open));
    w.send(
        gk,
        Msg::Backup(BackupMsg::Read(Identity::generate().nsec())),
    );
    assert!(matches!(w.get(&gk).backup(), Some(Backup::Shown(_))));
    w.take(&gk);

    let result = Ok(kept(RELEASE));
    w.send(gk, Msg::Downloaded { token, result });
    assert_eq!(w.get(&gk).page(), Page::Room);
    assert_eq!(w.get(&gk).backup(), None);
    w.send(gk, Msg::Tab(Tab::Settings));
    assert_eq!(w.get(&gk).backup(), None);
}

#[test]
fn the_settings_lead_to_the_website_of_nostr() {
    let (mut l, _) = ready("Me");
    l.update(Msg::Tab(Tab::Settings));
    assert!(
        l.update(Msg::Link(LinkMsg::Ask(NOSTR_URL.into())))
            .is_empty()
    );
    let fx = l.update(Msg::Link(LinkMsg::Open));
    assert!(
        matches!(&fx[..], [Effect::Mods(ModEffect::OpenLink(u))] if u.as_str() == "https://nostr.org/")
    );
}

/// A host whose follow lists are as given, with a room open under `rule`, and a guest that
/// has asked to join it.
fn ask_under(
    rule: JoinRule,
    host_follows: bool,
    follows_host: bool,
) -> (World, PublicKey, PublicKey) {
    let (host, hk) = ready("Hostess");
    let (guest, gk) = ready("Guest");
    let mut w = World::new(vec![(host, hk), (guest, gk)]);
    if host_follows {
        w.send(hk, Msg::Follows(Ok(vec![gk])));
    }
    if follows_host {
        w.send(hk, Msg::Followers(Ok(vec![gk])));
    }
    w.send(hk, Msg::OpenHostForm);
    w.take(&hk);
    assert_eq!(
        w.get(&hk).join_rule(),
        Some(JoinRule::Friends),
        "the default"
    );
    w.send(hk, Msg::HostJoinRule(rule));
    w.send(hk, Msg::CreateRoom);
    let token = token_of(&w.take(&hk));
    w.send(
        hk,
        Msg::Discovered {
            token,
            result: Ok(net(40000)),
        },
    );
    assert_eq!(w.get(&hk).join_rule(), Some(rule));
    let game = w.get(&gk).games()[0].game.clone();
    w.send(gk, Msg::Join { game, host: hk });
    let token = token_of(&w.take(&gk));
    w.send(
        gk,
        Msg::Discovered {
            token,
            result: Ok(net(50000)),
        },
    );
    (w, hk, gk)
}

fn guest_phase(w: &World, gk: &PublicKey) -> Option<GuestPhase> {
    match w.get(gk).session() {
        Session::Guest(g) => Some(g.phase),
        _ => None,
    }
}

const WAITING: Option<GuestPhase> = Some(GuestPhase::Waiting { since: NOW });

#[test]
fn the_join_rule_decides_who_asks() {
    use JoinRule::*;
    for (rule, host_follows, follows_host, asks) in [
        (Friends, true, true, false),
        (Friends, true, false, true),
        (Friends, false, true, true),
        (Friends, false, false, true),
        (Following, true, false, false),
        (Following, true, true, false),
        (Following, false, true, true),
        (Everyone, false, false, false),
        (Nobody, true, true, true),
    ] {
        let case = format!("{rule:?} {host_follows} {follows_host}");
        let (w, hk, gk) = ask_under(rule, host_follows, follows_host);
        assert_eq!(
            w.get(&gk).games()[0].content.ask,
            rule != Everyone,
            "{case}"
        );
        if asks {
            assert_eq!(guest_phase(&w, &gk), WAITING, "{case}");
            assert_eq!(w.get(&hk).request_rows().len(), 1, "{case}");
        } else {
            assert_eq!(guest_phase(&w, &gk), Some(GuestPhase::Seated), "{case}");
            assert!(w.get(&hk).request_rows().is_empty(), "{case}");
        }
    }
}

#[test]
fn the_host_changes_the_rule_in_the_room() {
    let (mut w, hk, gk) = ask_under(JoinRule::Nobody, false, false);
    assert_eq!(guest_phase(&w, &gk), WAITING);
    w.take(&hk);
    w.send(hk, Msg::JoinRule(JoinRule::Everyone));
    assert_eq!(kinds(&w.take(&hk)), ["update-listing"]);
    assert!(!w.get(&gk).games()[0].content.ask);
    assert_eq!(
        guest_phase(&w, &gk),
        WAITING,
        "a request already made still waits for the host"
    );
    w.send(gk, Msg::Leave);
    let (other, ok) = ready("Other");
    w.add(other, ok);
    let listing = w.get(&gk).games()[0].clone();
    w.send(ok, Msg::Listing(listing.clone()));
    w.send(
        ok,
        Msg::Join {
            game: listing.game,
            host: hk,
        },
    );
    let token = token_of(&w.take(&ok));
    w.send(
        ok,
        Msg::Discovered {
            token,
            result: Ok(net(50001)),
        },
    );
    assert_eq!(guest_phase(&w, &ok), Some(GuestPhase::Seated));
    w.send(hk, Msg::JoinRule(JoinRule::Friends));
    assert!(w.get(&gk).games()[0].content.ask);
}

#[test]
fn new_follows_reach_an_open_room() {
    let (mut w, hk, gk) = ask_under(JoinRule::Friends, false, false);
    assert_eq!(guest_phase(&w, &gk), WAITING);
    w.send(gk, Msg::Leave);
    w.send(hk, Msg::Follows(Ok(vec![gk])));
    w.send(hk, Msg::Followers(Ok(vec![gk])));
    let game = w.get(&gk).games()[0].game.clone();
    w.send(gk, Msg::Join { game, host: hk });
    let token = token_of(&w.take(&gk));
    w.send(
        gk,
        Msg::Discovered {
            token,
            result: Ok(net(50000)),
        },
    );
    assert_eq!(guest_phase(&w, &gk), Some(GuestPhase::Seated));
}

#[test]
fn the_host_sees_who_asks_and_the_guest_waits_and_can_cancel() {
    let (mut w, hk, gk) = ask_under(JoinRule::Friends, false, false);
    assert!(
        kinds(&w.take(&hk)).contains(&"profiles"),
        "the host looks up a new requester's profile"
    );
    let rows = w.get(&hk).request_rows();
    assert_eq!(rows[0].label, short_npub(&gk));
    assert_eq!(rows[0].name, "Guest");
    assert!(!rows[0].follows_me);
    assert_eq!(
        w.get(&gk).room_status().as_deref(),
        Some("Waiting for the host to accept you…")
    );
    w.send(hk, Msg::Followers(Ok(vec![gk])));
    w.send(
        hk,
        Msg::Profiles(HashMap::from([(
            gk,
            lobby_core::client::Profile {
                pubkey: gk,
                name: Some("Gina".into()),
                picture: None,
            },
        )])),
    );
    let rows = w.get(&hk).request_rows();
    assert_eq!(rows[0].label, "Gina");
    assert!(rows[0].follows_me);

    w.take(&gk);
    let mut t = NOW;
    for _ in 0..(JOIN_RESEND_SECS * u64::from(JOIN_TRIES) * 3) {
        t += 1;
        w.send(gk, Msg::Tick(t));
    }
    assert!(
        !kinds(&w.take(&gk)).contains(&"send"),
        "no join again, and the join timeout doesn't fire"
    );
    assert_eq!(guest_phase(&w, &gk), WAITING);

    w.send(gk, Msg::Leave);
    assert!(matches!(w.get(&gk).session(), Session::None));
    assert!(
        w.get(&hk).request_rows().is_empty(),
        "the leave took the request"
    );
}

const JOIN_RESEND_SECS: u64 = btm_lobby::lobby::JOIN_RESEND;

#[test]
fn a_guest_gives_up_after_waiting_too_long() {
    let (mut w, hk, gk) = ask_under(JoinRule::Friends, false, false);
    w.send(gk, Msg::Tick(NOW + WAIT_MAX - 1));
    assert_eq!(guest_phase(&w, &gk), WAITING);
    w.send(gk, Msg::Tick(NOW + WAIT_MAX));
    assert!(matches!(w.get(&gk).session(), Session::None));
    assert_eq!(
        w.get(&gk).notice(),
        Some("The host didn't accept you in time.")
    );
    assert!(w.get(&hk).request_rows().is_empty());
}

fn ask_again(w: &mut World, hk: PublicKey, gk: PublicKey) {
    let game = w.get(&gk).games()[0].game.clone();
    w.send(gk, Msg::Join { game, host: hk });
    let token = token_of(&w.take(&gk));
    w.send(
        gk,
        Msg::Discovered {
            token,
            result: Ok(net(50000)),
        },
    );
}

#[test]
fn a_declined_guest_may_ask_again_until_the_last_decline() {
    let (mut w, hk, gk) = ask_under(JoinRule::Friends, false, false);
    w.send(hk, Msg::DeclineRequest(gk));
    assert!(matches!(w.get(&gk).session(), Session::None));
    assert!(w.get(&gk).notice().unwrap().contains("declined"));
    assert!(w.get(&hk).request_rows().is_empty());
    w.send(hk, Msg::JoinRule(JoinRule::Everyone));
    for n in 1..DECLINES_MAX {
        ask_again(&mut w, hk, gk);
        assert_eq!(guest_phase(&w, &gk), WAITING, "asks, rule or not");
        assert_eq!(w.get(&hk).request_rows()[0].declined, n);
        w.send(hk, Msg::DeclineRequest(gk));
        assert!(matches!(w.get(&gk).session(), Session::None));
    }
    ask_again(&mut w, hk, gk);
    assert!(matches!(w.get(&gk).session(), Session::None));
    assert!(w.get(&gk).notice().unwrap().contains("declined"));
    assert!(w.get(&hk).request_rows().is_empty());
    assert_eq!(w.get(&hk).seats()[1].kind, SeatKind::Open);
}

#[test]
fn the_start_waits_for_the_guests_address() {
    let (mut host, hk) = ready("Hostess");
    host.update(Msg::OpenHostForm);
    let token = token_of(&host.update(Msg::CreateRoom));
    let fx = host.update(Msg::Discovered {
        token,
        result: Ok(net(40000)),
    });
    let game = match &fx[..] {
        [Effect::HostListing { game, .. }] => game.clone(),
        other => panic!("{other:?}"),
    };
    let gk = Identity::generate().public_key();
    let from_guest = |body| {
        Msg::Incoming(Incoming {
            sender: gk,
            created_at: NOW,
            message: lobby_core::protocol::Message::new(game.clone(), body),
        })
    };
    let sent = |fx: &[Effect]| -> Vec<lobby_core::protocol::Body> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::Send(out) => Some(out.iter().map(|o| o.message.body.clone())),
                _ => None,
            })
            .flatten()
            .collect()
    };
    let fx = host.update(from_guest(lobby_core::protocol::Body::Join {
        name: "Guest".into(),
        btm: "0.1.0 (aaaaaaa)".into(),
        can_ready: false,
    }));
    assert_eq!(sent(&fx), [lobby_core::protocol::Body::Waiting]);
    let fx = host.update(Msg::AcceptRequest(gk));
    assert!(matches!(
        sent(&fx)[0],
        lobby_core::protocol::Body::Accept { slot: 1, .. }
    ));
    assert_eq!(
        host.check_start(),
        Err("Waiting for the network address of Guest.".into())
    );
    let fx = host.update(Msg::Start);
    assert!(!kinds(&fx).contains(&"start-host"));
    assert_eq!(
        host.notice(),
        Some("Waiting for the network address of Guest.")
    );
    host.update(from_guest(lobby_core::protocol::Body::Addr {
        addr: "127.0.0.1:0".into(),
        lan: None,
    }));
    assert!(
        host.check_start().is_err(),
        "an unusable address doesn't count"
    );
    host.update(from_guest(lobby_core::protocol::Body::Addr {
        addr: "127.0.0.1:50000".into(),
        lan: None,
    }));
    assert_eq!(host.check_start(), Ok(()));
    assert!(kinds(&host.update(Msg::Start)).contains(&"start-host"));
    let _ = hk;
}

#[test]
fn the_start_waits_for_a_guest_to_ready_up() {
    let (mut w, hk, gk) = seated();
    let shown = |w: &World, at: &PublicKey| -> Vec<Option<bool>> {
        let rows = w.get(at).seat_rows();
        rows.iter().map(|r| r.seat.is_ready()).collect()
    };
    let waits = |w: &World| w.get(&gk).guest_waits().unwrap();
    assert_eq!(w.get(&hk).check_start(), Ok(()));
    assert_eq!(waits(&w), "You're ready. Waiting for the host to start.");
    w.send(gk, Msg::Ready(false));
    assert_eq!(kinds(&w.take(&hk)), ["send"], "the listing stays as it is");
    for at in [&hk, &gk] {
        assert_eq!(shown(&w, at), [None, Some(false), None]);
    }
    let why = "Waiting for Guest to be ready.";
    assert_eq!(w.get(&hk).check_start(), Err(why.into()));
    w.send(hk, Msg::Start);
    assert!(!kinds(&w.take(&hk)).contains(&"start-host"));
    assert_eq!(w.get(&hk).notice(), Some(why));
    assert_eq!(waits(&w), "Ready up when you want to play.");

    readies(&mut w, gk);
    w.send(hk, Msg::CommanderDeath(false));
    assert_eq!(w.get(&hk).check_start(), Err(why.into()));
    assert_eq!(waits(&w), "The match has changed, so ready up again.");
    readies(&mut w, gk);
    w.send(hk, Msg::Ready(false));
    assert_eq!(
        w.get(&hk).check_start(),
        Ok(()),
        "the host has no say in it"
    );
    w.take(&hk);
    w.send(hk, Msg::Start);
    assert!(kinds(&w.take(&hk)).contains(&"start-host"));
    assert_eq!(waits(&w), "The match is starting…");
    w.take(&gk);
    w.send(gk, Msg::Ready(false));
    assert!(w.take(&gk).is_empty(), "too late");
    assert_eq!(shown(&w, &gk), [None, Some(true)]);
}

#[test]
fn a_ready_guests_seat_is_frozen() {
    let (mut w, hk, gk) = seated();
    takes_own_colors(&mut w, hk);
    let mine = |w: &World| {
        let r = w.get(&gk).seat_rows().remove(1);
        (r.editable, r.frozen)
    };
    let seat = |w: &World| {
        let s = &w.get(&hk).seats()[1];
        (s.side, s.color, s.rgb, s.team)
    };
    let change = |w: &mut World| {
        w.send(gk, Msg::SeatSide(1, Side::Arm));
        w.send(gk, Msg::SeatColor(1, 7));
        w.send(gk, Msg::SeatTeam(1, 2));
    };
    assert_eq!(mine(&w), (false, true));
    let was = seat(&w);
    change(&mut w);
    w.send(gk, Msg::OpenColorPicker(1));
    assert_eq!(w.get(&gk).color_picker(), None);
    assert!(w.take(&gk).is_empty());
    assert_eq!(seat(&w), was);
    let of_host = w.get(&hk).seat_rows();
    assert!(of_host.iter().all(|r| !r.frozen), "the host isn't asked");
    assert!(of_host[0].editable);

    w.send(gk, Msg::Ready(false));
    assert_eq!(mine(&w), (true, false));
    change(&mut w);
    assert_eq!(seat(&w), (Side::Arm, 7, None, 2));
    w.send(gk, Msg::OpenColorPicker(1));
    readies(&mut w, gk);
    assert_eq!(mine(&w), (false, true));
    w.send(hk, Msg::CommanderDeath(false));
    assert_eq!(mine(&w), (true, false), "the match has changed");
    assert_eq!(w.get(&gk).color_picker(), None, "nor does it open again");
}

#[test]
fn a_computer_that_a_mod_changes_says_so() {
    let (mut w, hk, gk) = seated();
    w.send(hk, Msg::AddComputer(2));
    let label = |w: &World, at: &PublicKey| w.get(at).seat_rows()[2].label.clone();
    let made = |part: &str, more: &str| {
        let digest = sha256(b"part");
        let json = format!(
            r#"{{"format": 1, "name": "AI", "version": "1", "parts": [{{"digest": "{digest}", {part}}}]{more}}}"#
        );
        InstalledMod {
            digest: sha256(json.as_bytes()),
            manifest: Arc::new(btm_lobby::manifest::read_checked(json.as_bytes()).unwrap()),
        }
    };
    let part = |part: &str| made(part, "");
    let hook = |hook: &str| {
        let more = format!(r#", "hooks": [{{"hook": "{hook}", "part": "a.lua"}}]"#);
        made(r#""kind": "lua", "name": "a.lua""#, &more)
    };
    for (m, changes) in [
        (a_mod("Speed", "1"), false),
        (hook("GameFrame"), false),
        (hook("AllowComputerPlay"), true),
        (hook("AIBuildRating"), true),
        (
            part(r#""kind": "module", "name": "ai.wasm", "replaces": "ai""#),
            true,
        ),
        (
            part(r#""kind": "module", "name": "e.wasm", "replaces": "economy""#),
            false,
        ),
        (part(r#""kind": "data", "path": "AI/Default.txt""#), true),
        (part(r#""kind": "data", "path": "ai/other.txt""#), false),
    ] {
        w.send(hk, scanned(&[&m]));
        w.send(hk, Msg::Mods(ModMsg::Add(m.digest)));
        let says = if changes {
            "Computer (mod)"
        } else {
            "Computer"
        };
        assert_eq!(label(&w, &hk), says, "{:?}", m.manifest);
        assert_eq!(label(&w, &gk), "Computer", "it doesn't have the mod yet");
        w.send(gk, scanned(&[&m]));
        assert_eq!(label(&w, &gk), says);
        w.send(gk, scanned(&[]));
        w.send(hk, Msg::Mods(ModMsg::Remove(0)));
        assert_eq!(label(&w, &hk), "Computer");
    }
}

/// A mod that offers AIs, each a name and a title, and does `more`.
fn ai_mod(name: &str, version: &str, ais: &[(&str, &str)], more: &str) -> InstalledMod {
    let digest = sha256(b"part");
    let ais: Vec<String> = ais
        .iter()
        .map(|(name, title)| format!(r#"{{"name": "{name}", "title": "{title}"}}"#))
        .collect();
    let json = format!(
        r#"{{"format": 1, "name": "{name}", "version": "{version}", "parts": [{{"kind": "lua", "name": "a.lua", "digest": "{digest}"}}],
            "computers": [{}], "hooks": [{{"hook": "ComputerTurn", "part": "a.lua"}}{more}]}}"#,
        ais.join(", ")
    );
    InstalledMod {
        digest: sha256(json.as_bytes()),
        manifest: Arc::new(btm_lobby::manifest::read_checked(json.as_bytes()).unwrap()),
    }
}

fn ai_of(m: &InstalledMod, name: &str) -> Option<SeatComputer> {
    Some(SeatComputer {
        digest: m.digest,
        name: name.into(),
    })
}

/// A btm that gives each computer player an AI, or one from before that.
fn takes_ais(on: bool) -> Msg {
    let (key, hook) = if on {
        (r#", "computers""#, r#""ComputerTurn""#)
    } else {
        ("", "")
    };
    let json = format!(
        r#"{{"schema": 1, "format": 1, "requires": {{}}, "options": {{}}, "keys": ["format", "name", "version", "parts", "settings", "hooks"{key}], "imports": [], "hooks": [{hook}], "replaces": []}}"#
    );
    Msg::Mods(ModMsg::Support {
        program: BTM.into(),
        result: Ok(Some(Interfaces::parse(&json).unwrap())),
    })
}

/// A host and a guest with these mods in the room, which the guest doesn't have yet, and a
/// computer in the last of 3 seats.
fn with_ai_mods(mods: &[&InstalledMod]) -> (World, PublicKey, PublicKey) {
    let (mut w, hk, gk) = seated();
    w.send(hk, Msg::AddComputer(2));
    w.send(hk, scanned(mods));
    for m in mods {
        w.send(hk, Msg::Mods(ModMsg::Add(m.digest)));
    }
    w.send(hk, takes_ais(true));
    (w, hk, gk)
}

fn ai_choices(w: &World, pk: &PublicKey) -> Vec<String> {
    let row = w.get(pk).seat_rows().remove(2);
    row.computers.iter().map(ToString::to_string).collect()
}

fn seat_label(w: &World, pk: &PublicKey) -> String {
    w.get(pk).seat_rows().remove(2).label
}

#[test]
fn the_host_chooses_the_ai_of_a_computers_seat() {
    let raider = ai_mod(
        "Raider",
        "1",
        &[("easy", "Raid (Easy)"), ("hard", "Raid (Hard)")],
        "",
    );
    let swarm = ai_mod("Swarm", "1", &[("swarm", "Swarm")], "");
    let (mut w, hk, gk) = with_ai_mods(&[&raider, &swarm]);
    let all = ["Computer", "Raid (Easy)", "Raid (Hard)", "Swarm"];
    assert_eq!(ai_choices(&w, &hk), all);
    assert!(ai_choices(&w, &gk).is_empty());
    let rows = w.get(&hk).seat_rows();
    assert!(rows[..2].iter().all(|r| r.computers.is_empty()), "people");
    assert_eq!(seat_label(&w, &hk), "Computer", "not (mod)");

    w.send(gk, Msg::SeatComputer(2, ai_of(&swarm, "swarm")));
    w.send(hk, Msg::SeatComputer(2, ai_of(&swarm, "hard")));
    assert_eq!(w.get(&hk).seats()[2].computer, None);
    w.send(hk, Msg::SeatComputer(2, ai_of(&raider, "hard")));
    assert_eq!(seat_label(&w, &hk), "Raid (Hard)");
    assert_eq!(seat_label(&w, &gk), "hard", "it doesn't have the mod yet");
    w.send(gk, scanned(&[&raider]));
    assert_eq!(seat_label(&w, &gk), "Raid (Hard)");
    let listed = w.get(&gk).games()[0].content.seats[2].computer.clone();
    assert_eq!(listed, ai_of(&raider, "hard"));

    w.send(hk, Msg::SeatComputer(2, None));
    assert_eq!(seat_label(&w, &gk), "Computer");
}

#[test]
fn an_ai_brings_the_colour_of_its_seat() {
    // `ai_mod` puts each title in quotes, so a title can bring the colour along
    let purple = Rgb([0x4a, 0x14, 0x70]);
    let ais = [
        ("easy", r#"Dan (Easy)", "color": "4A1470"#),
        ("hard", r#"Dan (Hard)", "color": "4A1470"#),
        ("plain", "Plain"),
    ];
    let dan = ai_mod("Dan", "1", &ais, "");
    let (mut w, hk, gk) = with_ai_mods(&[&dan]);
    let seat = |w: &World, i: usize| {
        let seat = w.get(&hk).seats()[i].clone();
        assert_eq!(w.get(&gk).seats()[i], seat);
        (seat.color, seat.rgb)
    };
    let (own, _) = seat(&w, 2);
    w.send(hk, Msg::SeatComputer(2, ai_of(&dan, "hard")));
    assert_eq!(seat(&w, 2), (own, None), "btm shows only the game's");
    w.send(hk, Msg::SeatComputer(2, None));

    takes_own_colors(&mut w, hk);
    w.send(hk, Msg::SeatComputer(2, ai_of(&dan, "hard")));
    assert_eq!(seat(&w, 2), (own, Some(purple)));
    w.send(hk, Msg::SeatComputer(2, ai_of(&dan, "plain")));
    assert_eq!(seat(&w, 2), (own, None), "and it goes with the AI");

    // one player only has a colour, so the second Dan keeps its own
    w.send(hk, Msg::SeatComputer(2, ai_of(&dan, "hard")));
    w.send(hk, Msg::AddSeat);
    w.send(hk, Msg::AddComputer(3));
    w.send(hk, Msg::SeatComputer(3, ai_of(&dan, "easy")));
    assert_eq!(seat(&w, 3).1, None);

    // the host's own choice stays
    let orange = Rgb([255, 128, 0]);
    w.send(hk, Msg::OpenColorPicker(2));
    w.send(hk, Msg::UseColor(orange));
    w.send(hk, Msg::SeatComputer(2, ai_of(&dan, "easy")));
    assert_eq!(seat(&w, 2).1, Some(orange));

    w.send(hk, Msg::SeatComputer(3, None));
    w.send(hk, Msg::SeatComputer(3, ai_of(&dan, "easy")));
    assert_eq!(seat(&w, 3).1, Some(purple));
    w.send(hk, Msg::Mods(ModMsg::Remove(0)));
    assert_eq!([seat(&w, 2).1, seat(&w, 3).1], [Some(orange), None]);
}

#[test]
fn there_is_no_choice_of_ai_without_such_a_mod_or_btm() {
    let raider = ai_mod("Raider", "1", &[("easy", "Easy")], "");
    let (mut w, hk, _) = with_ai_mods(&[&a_mod("Speed", "1")]);
    assert!(ai_choices(&w, &hk).is_empty());
    w.send(hk, scanned(&[&raider]));
    w.send(hk, Msg::Mods(ModMsg::Add(raider.digest)));
    assert_eq!(ai_choices(&w, &hk), ["Computer", "Easy"]);
    w.send(hk, takes_ais(false));
    assert!(ai_choices(&w, &hk).is_empty());
    w.send(hk, Msg::SeatComputer(2, ai_of(&raider, "easy")));
    assert_eq!(w.get(&hk).seats()[2].computer, None);
}

#[test]
fn ais_that_look_alike_are_told_apart() {
    let raider = ai_mod(
        "Raider",
        "1",
        &[("a", "Hard"), ("b", "Computer"), ("c", "   ")],
        r#", {"hook": "AIBuildRating", "part": "a.lua"}"#,
    );
    let swarm = ai_mod("Swarm", "1", &[("a", "hard"), ("d", "Soft")], "");
    let (w, hk, _) = with_ai_mods(&[&raider, &swarm]);
    let all = [
        "Computer (mod)",
        "Hard (Raider: a)",
        "Computer (Raider: b)",
        "c",
        "hard (Swarm: a)",
        "Soft",
    ];
    assert_eq!(ai_choices(&w, &hk), all);
}

#[test]
fn ais_of_mods_with_one_name_are_told_apart() {
    let one = ai_mod("Raider", "1", &[("hard", "Hard")], "");
    let build = ai_mod("Raider", "1", &[("hard", "Hard"), ("soft", "Soft")], "");
    let two = ai_mod("Raider", "2", &[("hard", "Hard")], "");
    let swarm = ai_mod("Swarm", "1", &[("hard", "HARD")], "");
    let mods = [&one, &build, &two, &swarm];
    let (mut w, hk, gk) = with_ai_mods(&mods);
    let of = |m: &InstalledMod| format!("Hard ({} Raider 1: hard)", m.digest.short());
    let all = [
        "Computer".into(),
        of(&one),
        of(&build),
        "Soft".into(),
        "Hard (Raider 2: hard)".into(),
        "HARD (Swarm: hard)".into(),
    ];
    assert_eq!(ai_choices(&w, &hk), all);

    w.send(hk, Msg::AddSeat);
    w.send(hk, Msg::AddComputer(3));
    w.send(hk, Msg::SeatComputer(2, ai_of(&one, "hard")));
    w.send(hk, Msg::SeatComputer(3, ai_of(&build, "hard")));
    let seats = |w: &World, pk: &PublicKey| {
        let rows = w.get(pk).seat_rows();
        [rows[2].label.clone(), rows[3].label.clone()]
    };
    assert_eq!(seats(&w, &hk), [of(&one), of(&build)]);
    let [a, b] = seats(&w, &gk);
    assert_ne!(a, b, "without the mods");
    w.send(gk, scanned(&[&one]));
    let [a, b] = seats(&w, &gk);
    assert_ne!(a.to_lowercase(), b.to_lowercase(), "with one of them");
    w.send(gk, scanned(&mods));
    assert_eq!(seats(&w, &gk), [of(&one), of(&build)]);

    let trick = ai_mod("Trick", "1", &[("t", "Hard (Swarm: hard)")], "");
    w.send(hk, scanned(&[&one, &build, &two, &swarm, &trick]));
    w.send(hk, Msg::Mods(ModMsg::Add(trick.digest)));
    let shown = ai_choices(&w, &hk);
    let distinct: std::collections::HashSet<String> =
        shown.iter().map(|l| l.to_lowercase()).collect();
    assert_eq!((shown.len(), distinct.len()), (7, 7), "{shown:?}");
}

#[test]
fn ais_that_make_the_match_text_too_long_hold_the_start() {
    let raider = ai_mod("Raider", "1", &[("a", "Short"), ("bb", "Longer")], "");
    let others: Vec<InstalledMod> = (0..57).map(|i| a_mod(&format!("M{i}"), "1")).collect();
    let mods: Vec<&InstalledMod> = std::iter::once(&raider).chain(&others).collect();
    let (mut w, hk, gk) = with_ai_mods(&mods);
    w.take(&hk);
    for pk in [hk, gk] {
        w.send(pk, takes_ais(true));
        w.send(pk, scanned(&mods));
        takes_mods(&mut w, pk);
    }
    readies(&mut w, gk);
    assert_eq!(w.get(&hk).check_start(), Ok(()));
    // 58 lines of 69 bytes, one of 73 and one of 21: 4096 in all
    w.send(hk, Msg::SeatComputer(2, ai_of(&raider, "a")));
    assert_eq!(w.get(&hk).check_start(), Ok(()));
    w.send(hk, Msg::SeatComputer(2, ai_of(&raider, "bb")));
    let why = w.get(&hk).check_start().unwrap_err();
    assert!(why.contains("AIs of the computer players"), "{why}");
    w.take(&hk);
    w.send(hk, Msg::Start);
    assert!(!kinds(&w.take(&hk)).contains(&"start-host"));
    w.send(hk, Msg::SeatComputer(2, None));
    assert_eq!(w.get(&hk).check_start(), Ok(()));

    let token = match w.get(&hk).session() {
        Session::Host(h) => h.token,
        s => panic!("{s:?}"),
    };
    let flags = Msg::MatchFlags {
        token,
        rejoin: true,
        watch: true,
        options: true,
    };
    w.send(hk, flags);
    // the options of three players: 21 bytes are left
    let mapped = MatchOptions {
        mapped: true,
        ..Default::default()
    };
    w.send(hk, Msg::MatchOptions(mapped));
    readies(&mut w, gk);
    assert_eq!(w.get(&hk).check_start(), Ok(()));
    let rich = MatchOptions {
        metal: 5000,
        ..Default::default()
    };
    w.send(hk, Msg::MatchOptions(rich));
    readies(&mut w, gk);
    let why = w.get(&hk).check_start().unwrap_err();
    assert!(why.contains("set the match options back"), "{why}");
}

#[test]
fn a_computers_ai_goes_with_its_mod_and_stays_in_a_newer_version() {
    let one = ai_mod("Keys", "1", &[("easy", "Easy"), ("old", "Old")], "");
    let two = ai_mod("Keys", "2", &[("easy", "Easy")], "");
    let swarm = ai_mod("Swarm", "1", &[("easy", "Swarm")], "");
    let (mut w, hk, gk) = with_ai_mods(&[&one, &swarm]);
    let now = |w: &World| {
        let ai = w.get(&hk).seats()[2].computer.clone();
        assert_eq!(w.get(&gk).seats()[2].computer, ai);
        ai
    };
    let ann = Identity::generate();
    let (_, first) = published(&ann, &one, NOW - 1);
    let (_, second) = published(&ann, &two, NOW);
    w.send(
        hk,
        Msg::Mods(ModMsg::Found {
            digests: vec![one.digest, two.digest],
            versions: vec![first, second],
        }),
    );
    w.send(hk, scanned(&[&one, &two, &swarm]));

    w.send(hk, Msg::SeatComputer(2, ai_of(&one, "easy")));
    w.send(hk, Msg::Mods(ModMsg::MoveDown(0)));
    assert_eq!(now(&w), ai_of(&one, "easy"));
    w.send(hk, Msg::Mods(ModMsg::Add(two.digest)));
    assert_eq!(now(&w), ai_of(&two, "easy"));
    w.send(hk, Msg::Mods(ModMsg::Add(one.digest)));
    assert_eq!(now(&w), ai_of(&one, "easy"), "and back");
    w.send(hk, Msg::SeatComputer(2, ai_of(&one, "old")));
    w.send(hk, Msg::Mods(ModMsg::Add(two.digest)));
    assert_eq!(now(&w), None, "the newer version has none of that name");

    w.send(hk, Msg::SeatComputer(2, ai_of(&two, "easy")));
    w.send(hk, Msg::Mods(ModMsg::Remove(1)));
    assert_eq!(now(&w), None, "not the other mod's of that name");
}

#[test]
fn the_ais_reach_the_hosts_btm_by_the_places_of_their_mods() {
    let raider = ai_mod("Raider", "1", &[("hard", "Hard")], "");
    let swarm = ai_mod("Swarm", "1", &[("swarm", "Swarm")], "");
    let speed = a_mod("Speed", "1");
    let ban = banning(&["ARMLLT"]);
    let (mut w, hk, gk) = with_ai_mods(&[&speed, &raider, &swarm]);
    w.send(hk, Msg::AddSeat);
    w.send(hk, Msg::AddSeat);
    w.send(hk, Msg::AddComputer(4));
    w.send(hk, Msg::SeatComputer(2, ai_of(&raider, "hard")));
    w.send(hk, Msg::SeatComputer(4, ai_of(&swarm, "swarm")));
    w.send(hk, Msg::Bans(BanMsg::Open));
    w.send(hk, Msg::Bans(BanMsg::Ban("ARMLLT".into(), true)));
    w.send(hk, Msg::Bans(BanMsg::Use));
    w.send(hk, Msg::Mods(ModMsg::MoveUp(2)));
    w.take(&hk);
    for pk in [hk, gk] {
        w.send(pk, takes_ais(true));
        w.send(pk, scanned(&[&speed, &raider, &swarm, &ban]));
        takes_mods(&mut w, pk);
    }
    readies(&mut w, gk);
    assert_eq!(w.get(&hk).check_start(), Ok(()));

    // what the room's btm is asked about anew, and now says it can't do
    w.send(hk, takes_ais(false));
    let why = w.get(&hk).check_start().unwrap_err();
    assert!(why.contains("Raider") || why.contains("Swarm"), "{why}");
    assert!(why.contains("computers"), "{why}");
    w.take(&hk);
    w.send(hk, Msg::Start);
    assert!(!kinds(&w.take(&hk)).contains(&"start-host"));
    w.send(hk, takes_ais(true));

    w.send(hk, Msg::Start);
    let launch = w.take(&hk).into_iter().find_map(|e| match e {
        Effect::StartHost { launch, .. } => Some(launch),
        _ => None,
    });
    let args = launch.unwrap().args().unwrap();
    let args: Vec<String> = args.into_iter().map(|a| a.into_string().unwrap()).collect();
    let after = |flag: &str| &args[args.iter().position(|a| a == flag).unwrap() + 1];
    let order = [&speed, &swarm, &raider, &ban].map(|m| m.digest.to_string());
    assert_eq!(*after("--mod-set"), order.join(","));
    assert_eq!(after("--ai"), "2,3");
    assert_eq!(after("--computers"), "-,-,3:hard,2:swarm");
}

#[test]
fn a_ready_the_host_never_got_is_sent_again() {
    let (mut w, hk, gk) = seated();
    w.send(gk, Msg::Ready(false));
    w.take(&gk);
    let guest = w.lobbies.get_mut(&gk).unwrap();
    let lost = guest.update(Msg::Ready(true));
    assert_eq!(kinds(&lost), ["send"]);
    let mine = |l: &Lobby| l.seat_rows()[1].seat.is_ready();
    assert_eq!(mine(guest), Some(true), "shown before the host answers");
    assert!(w.get(&hk).check_start().is_err());
    w.send(gk, Msg::Tick(NOW + READY_RESEND - 1));
    assert!(w.get(&hk).check_start().is_err());
    w.send(gk, Msg::Tick(NOW + READY_RESEND));
    assert_eq!(w.get(&hk).check_start(), Ok(()));

    // and goes on, so that a guest that missed a change of the match finds out
    let host = w.lobbies.get_mut(&hk).unwrap();
    assert!(kinds(&host.update(Msg::CommanderDeath(false))).contains(&"send"));
    assert!(w.get(&hk).check_start().is_err());
    w.take(&hk);
    w.send(gk, Msg::Tick(NOW + 2 * READY_RESEND));
    assert_eq!(kinds(&w.take(&hk)), ["send"], "the host only answers");
    assert_eq!(mine(w.get(&gk)), Some(false));
    assert!(!w.get(&gk).room_commander_death());
    w.take(&gk);
    w.send(gk, Msg::Tick(NOW + 3 * READY_RESEND));
    assert!(!kinds(&w.take(&gk)).contains(&"send"), "nothing to say");
}

fn launch_from_host_at(host_net: NetInfo, guest_net: NetInfo) -> (World, PublicKey, PublicKey) {
    let (mut w, hk, gk) = seated_on(host_net, guest_net);
    w.send(hk, Msg::Start);
    w.send(hk, Msg::BtmStarted(Ok(())));
    (w, hk, gk)
}

#[test]
fn a_guest_starts_btm_only_for_a_public_host_address() {
    let (mut w, _, gk) =
        launch_from_host_at(internet("93.184.216.34:40000"), internet("8.8.4.4:50000"));
    assert_eq!(kinds(&w.take(&gk)), ["start-guest"]);

    for private in ["192.168.1.5:40000", "127.0.0.1:40000", "10.0.0.1:40000"] {
        let (mut w, hk, gk) = launch_from_host_at(internet(private), internet("8.8.4.4:50000"));
        assert!(!kinds(&w.take(&gk)).contains(&"start-guest"), "{private}");
        assert!(matches!(w.get(&gk).session(), Session::None));
        let notice = w.get(&gk).notice().unwrap();
        assert!(notice.contains("isn't a public one"), "{notice}");
        assert!(
            kinds(&w.take(&hk)).contains(&"kill"),
            "the guest's leave stops the host's btm"
        );
    }

    let (mut w, _, gk) = launch_from_host_at(net(40000), net(50000));
    assert_eq!(
        kinds(&w.take(&gk)),
        ["start-guest"],
        "in loopback mode the host is on this machine"
    );
}

fn behind(outside: &str, lan: &str) -> NetInfo {
    NetInfo {
        lan: Some(lan.parse().unwrap()),
        ..internet(outside)
    }
}

/// The address the guest's btm is started with.
fn joined_at(host_net: NetInfo, guest_net: NetInfo) -> String {
    let (mut w, _, gk) = launch_from_host_at(host_net, guest_net);
    match &w.take(&gk)[..] {
        [Effect::StartGuest { launch, .. }] => {
            lobby_net::invite_addr(&launch.invite).unwrap().to_string()
        }
        fx => panic!("{fx:?}"),
    }
}

#[test]
fn a_guest_behind_the_hosts_router_joins_at_its_lan_address() {
    let mut host = behind("93.184.216.34:61000", "192.168.1.5");
    host.port = 40000;
    assert_eq!(
        joined_at(host, behind("93.184.216.34:50000", "192.168.1.9")),
        "192.168.1.5:40000",
        "the port the host's btm binds, not the router's"
    );
    for (guest, why) in [
        (behind("8.8.4.4:50000", "192.168.1.9"), "another router"),
        (
            behind("93.184.216.34:50000", "192.168.7.9"),
            "another network",
        ),
        (
            behind("93.184.216.34:50000", "192.168.1.5"),
            "its own address",
        ),
        (internet("93.184.216.34:50000"), "no network of its own"),
    ] {
        assert_eq!(joined_at(host, guest), "93.184.216.34:61000", "{why}");
    }
}

#[test]
fn a_guest_with_no_answer_at_the_lan_address_tries_the_outside_one() {
    let (mut w, hk, gk) = launch_from_host_at(
        behind("93.184.216.34:40000", "192.168.1.5"),
        behind("93.184.216.34:50000", "192.168.1.9"),
    );
    let never = || {
        Msg::BtmEnded(Ok(Ended {
            outcome: Outcome::NeverStarted,
            code: Some(2),
            lockstep: None,
            log: None,
            rejoin: None,
        }))
    };
    w.send(gk, Msg::BtmStarted(Ok(())));
    w.take(&gk);
    w.take(&hk);
    w.send(gk, never());
    match &w.take(&gk)[..] {
        [Effect::RestartGuest(launch)] => assert_eq!(
            lobby_net::invite_addr(&launch.invite).unwrap().to_string(),
            "93.184.216.34:40000"
        ),
        fx => panic!("{fx:?}"),
    }
    assert!(w.take(&hk).is_empty(), "the host's btm goes on waiting");
    w.send(gk, Msg::BtmStarted(Ok(())));
    w.send(gk, never());
    assert_eq!(w.get(&gk).page(), Page::Outcome);
    assert!(kinds(&w.take(&hk)).contains(&"kill"));
}

#[test]
fn the_host_punches_to_a_near_guests_lan_address_too() {
    let host = behind("93.184.216.34:40000", "192.168.1.5");
    let to = |guest| -> Vec<String> {
        let targets = punch_list(host, guest);
        targets.iter().map(ToString::to_string).collect()
    };
    assert_eq!(
        to(behind("93.184.216.34:50000", "192.168.1.9")),
        ["93.184.216.34:50000", "192.168.1.9:50000"]
    );
    assert_eq!(
        to(behind("8.8.4.4:50000", "192.168.1.9")),
        ["8.8.4.4:50000"]
    );
}

#[test]
fn a_host_that_changes_network_gives_its_new_lan_address() {
    let host = behind("93.184.216.34:40000", "192.168.1.5");
    let (mut w, hk, gk) = seated_on(host, behind("93.184.216.34:50000", "192.168.1.9"));
    let token = match w.get(&hk).session() {
        Session::Host(h) => h.token,
        s => panic!("{s:?}"),
    };
    w.send(
        hk,
        Msg::Outside {
            token,
            outside: Some(host.outside),
            lan: Some("192.168.1.20".parse().unwrap()),
        },
    );
    w.send(hk, Msg::Start);
    w.take(&gk);
    w.send(hk, Msg::BtmStarted(Ok(())));
    match &w.take(&gk)[..] {
        [Effect::StartGuest { launch, .. }] => assert_eq!(
            lobby_net::invite_addr(&launch.invite).unwrap().to_string(),
            "192.168.1.20:40000"
        ),
        fx => panic!("{fx:?}"),
    }
}

#[test]
fn a_guest_ignores_a_lan_address_from_a_host_elsewhere() {
    for (outside, lan) in [
        ("8.8.4.4:50000", "192.168.1.5:40000"),
        ("93.184.216.34:50000", "8.8.8.8:40000"),
        ("93.184.216.34:50000", "127.0.0.1:40000"),
        ("93.184.216.34:50000", "192.168.1.1:53"),
        ("93.184.216.34:50000", "junk"),
    ] {
        let (mut w, hk, gk) = seated_on(
            internet("93.184.216.34:40000"),
            behind(outside, "192.168.1.9"),
        );
        let game = match w.get(&gk).session() {
            Session::Guest(g) => g.view.game().to_string(),
            s => panic!("{s:?}"),
        };
        w.take(&gk);
        w.send(
            gk,
            Msg::Incoming(Incoming {
                sender: hk,
                created_at: NOW,
                message: lobby_core::protocol::Message::new(
                    game,
                    lobby_core::protocol::Body::Launch {
                        lan: Some(lan.into()),
                    },
                ),
            }),
        );
        match &w.take(&gk)[..] {
            [Effect::StartGuest { launch, .. }] => assert_eq!(
                lobby_net::invite_addr(&launch.invite).unwrap().to_string(),
                "93.184.216.34:40000",
                "{outside} {lan}"
            ),
            fx => panic!("{fx:?}"),
        }
    }
}

#[test]
fn a_guest_does_not_start_btm_with_an_invite_it_cannot_read() {
    let (mut w, hk, gk) = seated();
    let (game, seats) = match w.get(&gk).session() {
        Session::Guest(g) => (g.view.game().to_string(), g.view.seats().to_vec()),
        s => panic!("{s:?}"),
    };
    let from_host = |body| {
        Msg::Incoming(Incoming {
            sender: hk,
            created_at: NOW,
            message: lobby_core::protocol::Message::new(game.clone(), body),
        })
    };
    w.send(
        gk,
        from_host(lobby_core::protocol::Body::Room {
            watch: None,
            seats,
            map: "m".into(),
            commander_death: false,
            options: Default::default(),
            seq: 1000,
            invite: Some("not an invite".into()),
            mods: Some(Vec::new()),
            mods_rev: 0,
            started: false,
            own_colors: false,
            suggest: false,
            rejoin: None,
        }),
    );
    w.take(&gk);
    w.send(
        gk,
        from_host(lobby_core::protocol::Body::Launch { lan: None }),
    );
    assert!(!kinds(&w.take(&gk)).contains(&"start-guest"));
    assert!(w.get(&gk).notice().unwrap().contains("can't be read"));
}

/// Opens a room that lets everyone in on the host's default build; returns its game id.
fn open_room(w: &mut World, hk: PublicKey) -> String {
    w.send(hk, Msg::OpenHostForm);
    w.take(&hk);
    w.send(hk, Msg::HostJoinRule(JoinRule::Everyone));
    w.send(hk, Msg::CreateRoom);
    let token = token_of(&w.take(&hk));
    w.send(
        hk,
        Msg::Discovered {
            token,
            result: Ok(net(40000)),
        },
    );
    w.take(&hk);
    w.listing.clone().expect("a listing").0
}

fn release(id: &str) -> Release {
    let published = match id {
        "v0.1.4" => "2026-12-19T12:28:19Z",
        "v0.2.0-rc.1" => "2026-12-20T09:28:02Z",
        "v0.1.5" => "2026-12-21T10:00:00Z",
        _ => "2026-12-22T10:00:00Z",
    };
    Release {
        id: id.into(),
        prerelease: btm_lobby::builds::is_prerelease_id(id),
        published: published.into(),
        asset: Some(Asset {
            name: format!("{id}-linux-x86_64.tar.gz"),
            url: format!("https://example.invalid/{id}"),
            size: 1000,
            sha256: [0; 32],
        }),
        mods: None,
    }
}

fn releases(ids: &[&str]) -> Msg {
    Msg::Releases(Ok(Arc::new(ids.iter().map(|id| release(id)).collect())))
}

fn download_token(fx: &[Effect]) -> u64 {
    fx.iter()
        .find_map(|e| match e {
            Effect::Download { token, .. } => Some(*token),
            _ => None,
        })
        .expect("a Download")
}

#[test]
fn the_host_form_offers_kept_releases_first_and_downloads_before_the_room_opens() {
    let (mut l, _) = bare("Hostess");
    assert!(l.can_host(), "no build is needed before the form");
    assert_eq!(
        kinds(&l.update(Msg::OpenHostForm)),
        ["releases", "mods", "shaders-off"]
    );
    assert!(matches!(l.releases(), ReleaseList::Fetching));
    assert!(l.update(Msg::RefreshReleases).is_empty(), "already asking");
    assert_eq!(l.host_form().unwrap().btm, None);
    l.update(Msg::Builds(vec![kept(RELEASE)]));
    assert_eq!(
        l.host_form().unwrap().btm,
        Some(BtmChoice::Release(RELEASE.into())),
        "the newest kept"
    );
    l.update(releases(&["v0.1.5", RELEASE, "v0.2.0-rc.1"]));
    assert_eq!(
        l.host_form().unwrap().btm,
        Some(BtmChoice::Release("v0.1.5".into())),
        "the newest of all, once GitHub has answered"
    );
    let options = |l: &Lobby| -> Vec<(String, bool)> {
        l.release_options()
            .into_iter()
            .map(|o| (o.id, o.installed))
            .collect()
    };
    assert_eq!(
        options(&l),
        [("v0.1.5".into(), false), (RELEASE.into(), true)],
        "newest published first, and no prerelease unless asked for"
    );
    assert_eq!(kinds(&l.update(Msg::RefreshReleases)), ["releases"]);
    l.update(releases(&["v0.1.5", RELEASE, "v0.2.0-rc.1"]));
    assert_eq!(kinds(&l.update(Msg::ShowPrereleases(true))), ["save"]);
    assert_eq!(
        options(&l),
        [
            ("v0.1.5".into(), false),
            ("v0.2.0-rc.1".into(), false),
            (RELEASE.into(), true)
        ]
    );
    l.update(Msg::HostBtm(BtmChoice::Release("v0.2.0-rc.1".into())));
    l.update(Msg::ShowPrereleases(false));
    assert_eq!(
        l.host_form().unwrap().btm,
        Some(BtmChoice::Release("v0.1.5".into())),
        "a prerelease no longer offered isn't kept as the choice"
    );

    l.update(Msg::HostBtm(BtmChoice::Release("v0.1.5".into())));
    let fx = l.update(Msg::CreateRoom);
    assert_eq!(kinds(&fx), ["download"]);
    let token = download_token(&fx);
    assert!(l.subscriptions().contains(&Sub::Download(token)));
    assert!(!l.can_host());
    assert!(matches!(l.session(), Session::None));
    l.update(Msg::DownloadProgress {
        token,
        received: 500,
        total: 1000,
    });
    assert_eq!(l.download().unwrap().received, 500);

    let fx = l.update(Msg::Downloaded {
        token,
        result: Ok(kept("v0.1.5")),
    });
    assert_eq!(kinds(&fx), ["builds", "open", "own-colours", "match-flags"]);
    assert!(!l.subscriptions().contains(&Sub::Download(token)));
    match l.session() {
        Session::Host(h) => assert_eq!(
            h.build,
            RoomBuild {
                build: Build::Release("v0.1.5".into()),
                program: kept("v0.1.5").program,
            }
        ),
        s => panic!("{s:?}"),
    }
}

#[test]
fn a_room_opens_on_the_newest_btm_unless_the_player_picks_another() {
    let pick = |l: &Lobby| l.host_form().unwrap().btm.clone();
    let of = |id: &str| Some(BtmChoice::Release(id.into()));
    let (mut l, _) = ready("Hostess");
    l.update(Msg::OpenHostForm);
    assert_eq!(pick(&l), of(RELEASE), "until GitHub has answered");
    l.update(releases(&["v0.1.5", RELEASE]));
    assert_eq!(pick(&l), of("v0.1.5"));
    l.update(Msg::HostBtm(BtmChoice::Release(RELEASE.into())));
    l.update(Msg::RefreshReleases);
    l.update(releases(&["v0.2.0", "v0.1.5", RELEASE]));
    assert_eq!(pick(&l), of(RELEASE), "the player's pick stays");
    l.update(Msg::CloseHostForm);
    l.update(Msg::OpenHostForm);
    l.update(Msg::Releases(Err("no answer".into())));
    assert_eq!(pick(&l), of(RELEASE), "the newest kept");

    for typed in [false, true] {
        let mut s = settings("Hostess");
        s.local_btm = Some(LOCAL.into());
        let pk = Identity::generate().public_key();
        let (mut l, _) = Lobby::new("/cfg".into(), s, pk, NOW);
        l.update(Msg::Connected(Ok(1)));
        l.update(Msg::OpenHostForm);
        assert_eq!(pick(&l), Some(BtmChoice::Local), "no release is known yet");
        if typed {
            l.update(Msg::LocalPath("/other/btm-playtest".into()));
        }
        l.update(releases(&["v0.1.5"]));
        let local = Some(BtmChoice::Local);
        assert_eq!(pick(&l), if typed { local } else { of("v0.1.5") });
    }
}

#[test]
fn a_cancelled_or_failed_download_opens_nothing() {
    let (mut l, _) = bare("Hostess");
    l.update(Msg::OpenHostForm);
    l.update(releases(&["v0.1.5"]));
    assert_eq!(
        l.host_form().unwrap().btm,
        Some(BtmChoice::Release("v0.1.5".into())),
        "the newest, as the last one isn't offered"
    );
    let token = download_token(&l.update(Msg::CreateRoom));
    l.update(Msg::CancelDownload);
    assert!(l.download().is_none());
    assert!(!l.subscriptions().contains(&Sub::Download(token)));
    assert!(
        l.update(Msg::Downloaded {
            token,
            result: Ok(kept("v0.1.5")),
        })
        .is_empty()
    );
    assert!(matches!(l.session(), Session::None));
    assert_eq!(l.installed(), [kept("v0.1.5")], "what was kept anyway");

    l.update(Msg::RemoveBuild("v0.1.5".into()));
    l.update(Msg::Builds(Vec::new()));
    l.update(Msg::HostBtm(BtmChoice::Release("v0.1.5".into())));
    let token = download_token(&l.update(Msg::CreateRoom));
    let fx = l.update(Msg::Downloaded {
        token,
        result: Err("bad digest".into()),
    });
    assert!(fx.is_empty());
    assert_eq!(
        l.notice(),
        Some("Could not download btm v0.1.5: bad digest")
    );
    assert!(l.host_form().is_some());
    assert!(matches!(l.session(), Session::None));
}

#[test]
fn a_guest_downloads_the_hosts_release_then_joins() {
    let (host, hk) = ready("Hostess");
    let (guest, gk) = bare("Guest");
    let mut w = World::new(vec![(host, hk), (guest, gk)]);
    open_room(&mut w, hk);
    let listing = w.get(&gk).games()[0].clone();
    assert_eq!(listing.content.btm, RELEASE);
    assert_eq!(
        w.get(&gk).listing_build(&listing),
        Some((Build::Release(RELEASE.into()), false))
    );
    assert!(w.get(&gk).can_join(&listing));

    w.send(
        gk,
        Msg::Join {
            game: listing.game.clone(),
            host: hk,
        },
    );
    assert_eq!(kinds(&w.take(&gk)), ["releases"]);
    assert!(matches!(w.get(&gk).session(), Session::None));
    w.send(gk, releases(&["v0.1.5", RELEASE]));
    let token = download_token(&w.take(&gk));
    w.send(
        gk,
        Msg::Downloaded {
            token,
            result: Ok(kept(RELEASE)),
        },
    );
    let fx = w.take(&gk);
    assert_eq!(kinds(&fx), ["builds", "open"]);
    w.send(
        gk,
        Msg::Discovered {
            token: token_of(&fx),
            result: Ok(net(50000)),
        },
    );
    match w.get(&gk).session() {
        Session::Guest(g) => {
            assert_eq!(g.phase, GuestPhase::Seated);
            assert_eq!(g.build.program, kept(RELEASE).program);
        }
        s => panic!("{s:?}"),
    }
    assert!(w.get(&hk).btm_warnings().is_empty());
    assert!(w.get(&gk).btm_warnings().is_empty());
}

#[test]
fn a_release_gone_from_github_is_not_joined() {
    let (host, hk) = ready("Hostess");
    let (guest, gk) = bare("Guest");
    let mut w = World::new(vec![(host, hk), (guest, gk)]);
    let game = open_room(&mut w, hk);
    w.send(gk, Msg::Join { game, host: hk });
    w.send(gk, releases(&["v0.1.5"]));
    assert_eq!(
        w.get(&gk).notice(),
        Some("btm v0.1.4 is not on the releases page, or is too old for this lobby.")
    );
    assert!(w.get(&gk).download().is_none());
    assert!(matches!(w.get(&gk).session(), Session::None));
}

#[test]
fn a_host_on_a_local_build_takes_guests_on_the_same_one() {
    let (host, hk) = ready("Hostess");
    let (guest, gk) = ready("Guest");
    let mut w = World::new(vec![(host, hk), (guest, gk)]);
    w.send(hk, Msg::OpenHostForm);
    w.take(&hk);
    w.send(hk, Msg::HostJoinRule(JoinRule::Everyone));
    w.send(hk, Msg::HostBtm(BtmChoice::Local));
    w.send(hk, Msg::LocalPath(LOCAL.into()));
    w.send(hk, Msg::CreateRoom);
    assert_eq!(w.get(&hk).notice(), Some("Check the local build first."));
    assert!(matches!(w.get(&hk).session(), Session::None));
    w.send(hk, Msg::CheckBtm);
    assert_eq!(kinds(&w.take(&hk)), ["check"]);
    w.send(
        hk,
        Msg::VersionChecked {
            path: LOCAL.into(),
            result: Ok(version('a')),
        },
    );
    w.send(hk, Msg::CreateRoom);
    let fx = w.take(&hk);
    assert_eq!(kinds(&fx), ["save", "open", "own-colours", "match-flags"]);
    assert!(matches!(&fx[0], Effect::SaveSettings(s) if s.local_btm == Some(PathBuf::from(LOCAL))));
    w.send(
        hk,
        Msg::Discovered {
            token: token_of(&fx),
            result: Ok(net(40000)),
        },
    );
    let listing = w.get(&gk).games()[0].clone();
    assert_eq!(listing.content.btm, "local 0.1.0 (aaaaaaa)");

    w.send(
        gk,
        Msg::Join {
            game: listing.game.clone(),
            host: hk,
        },
    );
    assert!(w.take(&gk).is_empty(), "no local path to check yet");
    assert_eq!(w.get(&gk).join_prompt().unwrap().label, "0.1.0 (aaaaaaa)");
    let check = |w: &mut World, commit: char| {
        w.send(gk, Msg::CheckBtm);
        w.send(
            gk,
            Msg::VersionChecked {
                path: "/guest/btm-playtest".into(),
                result: Ok(version(commit)),
            },
        );
    };
    w.send(gk, Msg::LocalPath("/guest/btm-playtest".into()));
    check(&mut w, 'b');
    w.send(gk, Msg::JoinLocal);
    assert!(w.get(&gk).notice().unwrap().contains("must be the same"));
    assert!(matches!(w.get(&gk).session(), Session::None));
    w.take(&gk);

    check(&mut w, 'a');
    w.send(gk, Msg::JoinLocal);
    let fx = w.take(&gk);
    assert_eq!(kinds(&fx), ["check", "save", "open"]);
    assert_eq!(
        w.get(&gk).settings().local_btm,
        Some(PathBuf::from("/guest/btm-playtest"))
    );
    assert!(w.get(&gk).join_prompt().is_none());
    match w.get(&gk).session() {
        Session::Guest(g) => assert_eq!(
            g.build,
            RoomBuild {
                build: Build::Local("0.1.0 (aaaaaaa)".into()),
                program: "/guest/btm-playtest".into(),
            }
        ),
        s => panic!("{s:?}"),
    }
}

#[test]
fn a_listing_whose_build_cannot_be_read_cannot_be_joined() {
    let (mut l, _) = ready("Me");
    let host = Identity::generate().public_key();
    let listing = Listing {
        game: "0123456789abcdef".into(),
        host,
        created_at: NOW,
        expires_at: Some(NOW + 120),
        content: ListingContent {
            watch: false,
            title: "old".into(),
            map: "Painted Desert".into(),
            commander_death: true,
            options: Default::default(),
            ask: false,
            btm: "0.1.3 (a7e3c43)".into(),
            seats: vec![
                lobby_core::protocol::Seat {
                    slot: 0,
                    kind: SeatKind::Human,
                    name: Some("Host".into()),
                    pubkey: Some(host),
                    side: Side::Arm,
                    color: 0,
                    rgb: None,
                    team: 0,
                    computer: None,
                    ready: None,
                },
                lobby_core::protocol::Seat {
                    slot: 1,
                    kind: SeatKind::Open,
                    name: None,
                    pubkey: None,
                    side: Side::Core,
                    color: 1,
                    rgb: None,
                    team: 0,
                    computer: None,
                    ready: None,
                },
            ],
            state: ListingState::Open,
            mods: Some(Vec::new()),
            mods_rev: 0,
        },
    };
    l.update(Msg::Listing(listing.clone()));
    assert_eq!(l.listing_build(&listing), None);
    assert!(!l.can_join(&listing));
    assert!(
        l.update(Msg::Join {
            game: listing.game,
            host,
        })
        .is_empty()
    );
    assert!(matches!(l.session(), Session::None));
}

#[test]
fn a_release_in_use_is_not_removed() {
    let (host, hk) = ready("Hostess");
    let mut w = World::new(vec![(host, hk)]);
    open_room(&mut w, hk);
    w.send(hk, Msg::RemoveBuild(RELEASE.into()));
    assert!(w.take(&hk).is_empty());
    assert_eq!(w.get(&hk).notice(), Some("That btm is in use."));
    w.send(hk, Msg::Leave);
    w.take(&hk);
    w.send(hk, Msg::RemoveBuild(RELEASE.into()));
    assert_eq!(kinds(&w.take(&hk)), ["remove-build"]);
}

#[test]
fn a_release_newer_than_the_cached_list_is_looked_up_again() {
    let (host, hk) = ready("Hostess");
    let (guest, gk) = bare("Guest");
    let mut w = World::new(vec![(host, hk), (guest, gk)]);
    w.send(gk, Msg::OpenHostForm);
    w.send(gk, releases(&["v0.1.5"]));
    w.send(gk, Msg::CloseHostForm);
    w.take(&gk);
    let game = open_room(&mut w, hk);
    w.send(gk, Msg::Join { game, host: hk });
    assert_eq!(
        kinds(&w.take(&gk)),
        ["releases"],
        "the cached list lacks it"
    );
    assert!(w.get(&gk).notice().is_none());
    w.send(gk, releases(&["v0.1.5", RELEASE]));
    assert_eq!(kinds(&w.take(&gk)), ["download"]);
}

#[test]
fn a_local_build_is_checked_again_each_time_the_form_opens() {
    let (mut l, _) = ready("Hostess");
    l.update(Msg::OpenHostForm);
    l.update(Msg::HostBtm(BtmChoice::Local));
    l.update(Msg::LocalPath(LOCAL.into()));
    l.update(Msg::CheckBtm);
    l.update(Msg::VersionChecked {
        path: LOCAL.into(),
        result: Ok(version('a')),
    });
    assert_eq!(l.local_label().as_deref(), Some("0.1.0 (aaaaaaa)"));
    l.update(Msg::CloseHostForm);
    let fx = l.update(Msg::OpenHostForm);
    assert!(kinds(&fx).contains(&"check"), "it may have been rebuilt");
    assert_eq!(l.local_label(), None, "not trusted until checked again");
    l.update(Msg::VersionChecked {
        path: LOCAL.into(),
        result: Ok(version('b')),
    });
    assert_eq!(l.local_label().as_deref(), Some("0.1.0 (bbbbbbb)"));
}

#[test]
fn the_room_opens_on_the_release_that_was_downloaded() {
    let (mut l, _) = ready("Hostess");
    l.update(Msg::OpenHostForm);
    l.update(releases(&["v0.1.5", RELEASE]));
    l.update(Msg::HostBtm(BtmChoice::Release("v0.1.5".into())));
    let token = download_token(&l.update(Msg::CreateRoom));
    assert!(l.host_downloading());
    assert!(l.update(Msg::HostBtm(BtmChoice::Local)).is_empty());
    l.update(Msg::HostBtm(BtmChoice::Release(RELEASE.into())));
    assert_eq!(
        l.host_form().unwrap().btm,
        Some(BtmChoice::Release("v0.1.5".into())),
        "locked while it downloads"
    );
    l.update(Msg::Downloaded {
        token,
        result: Ok(kept("v0.1.5")),
    });
    match l.session() {
        Session::Host(h) => assert_eq!(h.build.build, Build::Release("v0.1.5".into())),
        s => panic!("{s:?}"),
    }
}

fn a_mod(name: &str, version: &str) -> InstalledMod {
    let json = format!(
        r#"{{"format": 1, "name": "{name}", "version": "{version}", "parts": [], "settings": [
            {{"name": "speed", "type": "int", "default": 5, "min": 1, "max": 9}},
            {{"name": "fog", "type": "bool", "default": true}}]}}"#
    );
    InstalledMod {
        digest: sha256(json.as_bytes()),
        manifest: Arc::new(btm_lobby::manifest::read_checked(json.as_bytes()).unwrap()),
    }
}

fn scanned(mods: &[&InstalledMod]) -> Msg {
    Msg::Mods(ModMsg::Scanned(Ok(ModScan {
        number: 0,
        store: "/store".into(),
        mods: mods.iter().map(|m| (*m).clone()).collect(),
        commanders: HashMap::new(),
        downloaded: Default::default(),
    })))
}

/// A mod with a map of its own.
fn a_map_pack() -> InstalledMod {
    let json = format!(
        r#"{{"format": 1, "name": "Pack", "version": "1", "parts": [{{"kind": "data", "digest": "{}", "path": "maps/New.ota"}}]}}"#,
        sha256(b"map")
    );
    InstalledMod {
        digest: sha256(json.as_bytes()),
        manifest: Arc::new(btm_lobby::manifest::read_checked(json.as_bytes()).unwrap()),
    }
}

#[test]
fn the_map_picker_has_the_maps_of_the_chosen_mods() {
    let (mut l, _) = ready("Hostess");
    let (plain, pack) = (a_mod("Plain", "1"), a_map_pack());
    l.update(maps_loaded(&["Lava Run"]));
    l.update(Msg::OpenHostForm);
    l.update(scanned(&[&plain, &pack]));
    let choose = |l: &mut Lobby, m: &InstalledMod| l.update(Msg::Mods(ModMsg::Add(m.digest)));
    assert!(!kinds(&choose(&mut l, &plain)).contains(&"mod-maps"));
    assert!(kinds(&choose(&mut l, &pack)).contains(&"mod-maps"));
    assert!(l.is_reading_mod_maps());
    assert_eq!(l.map_list().len(), 1, "the game's own meanwhile");
    assert_eq!(
        l.map_problem("New").as_deref(),
        Some("Reading the maps of the mods…")
    );

    let loaded = |mods: Vec<Digest>, names: &[&str]| Msg::ModMapsLoaded {
        dir: "/games/ta".into(),
        mods,
        result: Ok(Arc::new(names.iter().map(|n| map(n)).collect())),
    };
    l.update(loaded(vec![], &["Stale"]));
    assert!(l.is_reading_mod_maps(), "an answer about other mods");
    let fx = l.update(loaded(vec![pack.digest], &["Lava Run", "New"]));
    assert!(fx.is_empty(), "read once");
    l.update(Msg::OpenMapPicker);
    l.update(Msg::PickMap("New".into()));
    l.update(Msg::UseMap);
    assert_eq!(l.host_form().unwrap().map, "New");
    assert_eq!(l.map_problem("New"), None);

    l.update(Msg::ReloadMaps);
    let reading = l.map_problem("Lava Run");
    assert_eq!(
        reading.as_deref(),
        Some("Reading the maps of the mods…"),
        "a mod may hide it"
    );
    l.update(loaded(vec![pack.digest], &[]));
    assert!(l.mods_leave_no_maps());
    assert!(l.map_problem("Lava Run").unwrap().contains("no maps"));
    l.update(maps_loaded(&["Lava Run"]));

    l.update(Msg::Mods(ModMsg::Remove(1)));
    assert!(!l.mods_leave_no_maps());
    assert!(l.map_info("New").is_none());
    assert!(l.map_problem("New").unwrap().contains("Choose another map"));
}

/// The mod a lobby makes of these banned units.
fn banning(units: &[&str]) -> InstalledMod {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::at(dir.path());
    let bans: Vec<String> = units.iter().map(|u| u.to_string()).collect();
    keep_ban_mod(&store, &bans).unwrap();
    store.scan().remove(0)
}

/// A btm that lists what mods may ask of it, and which of its modules they may replace.
fn lists_mods(replaces: &str) -> Msg {
    let json = format!(
        r#"{{"schema": 1, "format": 1, "requires": {{"hooks": 1}}, "options": {{}}, "keys": ["format", "name", "version", "parts", "requires", "settings"], "imports": [], "hooks": [], "replaces": {replaces}}}"#
    );
    Msg::Mods(ModMsg::Support {
        program: BTM.into(),
        result: Ok(Some(Interfaces::parse(&json).unwrap())),
    })
}

fn plays_mods() -> Msg {
    lists_mods("[]")
}

/// Answers the check a lobby asked of its btm: it plays the mods.
fn takes_mods(w: &mut World, pk: PublicKey) {
    let set = sets_to_check(&w.take(&pk)).pop().expect("a check");
    w.send(pk, set_checked(&set, Ok(Ok(()))));
}

/// The events of a mod `author` publishes, its listing and its version.
fn published(author: &Identity, m: &InstalledMod, at: u64) -> (ModListing, ModVersion) {
    published_as("keys", author, m, at)
}

fn published_as(
    id: &str,
    author: &Identity,
    m: &InstalledMod,
    at: u64,
) -> (ModListing, ModVersion) {
    let draft = ModDraft {
        mod_id: id.into(),
        digest: m.digest,
        size: 1,
        name: m.manifest.name.clone(),
        version: m.manifest.version.clone(),
        url: "https://mods.example/v1/mod.json".parse().unwrap(),
        sources: PartSources::default(),
        description: "Keys for all".into(),
        readme: None,
        topics: Vec::new(),
    };
    let (v, l) = draft
        .to_events(author.keys(), at.into(), at.into())
        .unwrap();
    (
        ModListing::from_event(&l).unwrap(),
        ModVersion::from_event(&v).unwrap(),
    )
}

fn fetch_of(digest: Digest, versions: Vec<ModVersion>) -> ModFetch {
    ModFetch::new(
        digest,
        versions,
        None,
        |_| false,
        &HashMap::new(),
        &[],
        false,
    )
}

fn guest_ready(w: &World, gk: &PublicKey) -> bool {
    match w.get(gk).session() {
        Session::Guest(g) => g.view.is_mods_ready(),
        s => panic!("{s:?}"),
    }
}

#[test]
fn a_rooms_mods_are_set_downloaded_and_reach_both_btms() {
    let (mut w, hk, gk) = seated();
    let (keys, cobs) = (a_mod("Keys", "0.2"), a_mod("Cobs", "1"));
    assert!(guest_ready(&w, &gk), "no mods need no files");

    w.send(hk, scanned(&[&keys, &cobs]));
    w.send(hk, Msg::Mods(ModMsg::Add(cobs.digest)));
    w.send(hk, Msg::Mods(ModMsg::Add(keys.digest)));
    w.send(hk, Msg::Mods(ModMsg::Add(keys.digest)));
    w.send(hk, Msg::Mods(ModMsg::MoveUp(1)));
    w.send(hk, Msg::Mods(ModMsg::Set(0, "speed".into(), " 07 ".into())));
    w.send(hk, Msg::Mods(ModMsg::Set(0, "fog".into(), "0".into())));
    w.send(hk, Msg::Mods(ModMsg::Set(0, "fog".into(), "1".into())));
    w.send(hk, Msg::Mods(ModMsg::Set(0, "speed".into(), "10".into())));
    let mods = w.get(&gk).room_mods().unwrap().to_vec();
    assert_eq!(
        mods.iter().map(|m| m.digest).collect::<Vec<_>>(),
        [keys.digest, cobs.digest]
    );
    let set: Vec<_> = mods[0].settings.clone().into_iter().collect();
    assert_eq!(
        set,
        [("speed".to_string(), "7".to_string())],
        "no defaults, nothing out of range"
    );
    w.send(gk, Msg::Mods(ModMsg::Remove(0)));
    assert_eq!(w.get(&gk).room_mods().unwrap().len(), 2, "only the host");
    assert_eq!(
        w.get(&gk).games()[0].content.mods.as_deref(),
        Some(&mods[..])
    );

    assert!(!guest_ready(&w, &gk));
    assert!(w.get(&hk).check_start().is_err());
    w.send(hk, plays_mods());
    w.send(hk, scanned(&[&keys, &cobs]));
    takes_mods(&mut w, hk);
    assert_eq!(
        w.get(&hk).check_start(),
        Err("Waiting for the mods of Guest.".into())
    );

    w.send(gk, plays_mods());
    w.send(gk, scanned(&[&cobs]));
    assert!(!guest_ready(&w, &gk));
    assert!(w.get(&gk).can_download_mods());
    w.take(&gk);
    w.send(gk, Msg::Mods(ModMsg::Download));
    let token = match &w.take(&gk)[..] {
        [Effect::Mods(ModEffect::LookUp { token, digests, .. })] => {
            assert_eq!(digests, &[keys.digest, cobs.digest]);
            *token
        }
        other => panic!("{other:?}"),
    };
    let author = Identity::generate();
    let (_, v) = published(&author, &keys, NOW);
    let found = vec![
        fetch_of(keys.digest, vec![v]),
        fetch_of(cobs.digest, vec![]),
    ];
    w.send(
        gk,
        Msg::Mods(ModMsg::LookedUp {
            token,
            result: Ok(found),
        }),
    );
    let p = w.get(&gk).mod_prompt().unwrap();
    assert_eq!(p.stage, PromptStage::Asking);
    assert_eq!(p.mods[0].state, ModState::Waiting);
    assert_eq!(p.mods[0].sources()[0].host, "mods.example");
    assert_eq!(p.mods[1].state, ModState::Downloaded);
    let label = w.get(&gk).mod_label(&keys.digest);
    assert_eq!((label.name.as_str(), label.followed), ("Keys", false));
    assert!(!w.get(&gk).subscriptions().contains(&Sub::Mods(token)));

    w.take(&gk);
    w.send(gk, Msg::Mods(ModMsg::Confirm));
    assert!(matches!(
        &w.take(&gk)[..],
        [Effect::Mods(ModEffect::Run { job: ModJob::Fetch(list), .. })] if list.len() == 1
    ));
    assert!(w.get(&gk).subscriptions().contains(&Sub::Mods(token)));
    w.send(
        gk,
        Msg::Mods(ModMsg::Fetched {
            token,
            digest: keys.digest,
            result: Ok(keys.clone()),
        }),
    );
    assert!(w.get(&gk).mod_prompt().is_none(), "done");
    takes_mods(&mut w, gk);
    assert!(guest_ready(&w, &gk));
    assert_eq!(
        w.get(&hk).check_start(),
        Err("Waiting for Guest to be ready.".into())
    );
    readies(&mut w, gk);
    assert_eq!(w.get(&hk).check_start(), Ok(()));

    w.take(&hk);
    w.take(&gk);
    w.send(hk, Msg::Start);
    let fx = w.take(&hk);
    let host = fx
        .iter()
        .find_map(|e| match e {
            Effect::StartHost { launch, .. } => Some(launch.mods.clone()),
            _ => None,
        })
        .unwrap();
    w.send(hk, Msg::BtmStarted(Ok(())));
    let guest = match &w.take(&gk)[..] {
        [Effect::StartGuest { launch, .. }] => launch.mods.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(host, guest);
    assert_eq!(host.store, PathBuf::from("/store"));
    assert_eq!(host.mods[0].digest, keys.digest.to_string());
    assert_eq!(host.mods[0].settings, set);
}

#[test]
fn a_change_of_the_mods_asks_the_guests_again() {
    let (mut w, hk, gk) = seated();
    let keys = a_mod("Keys", "0.2");
    w.send(hk, scanned(&[&keys]));
    w.send(hk, Msg::Mods(ModMsg::Add(keys.digest)));
    for pk in [hk, gk] {
        w.send(pk, plays_mods());
        w.send(pk, scanned(&[&keys]));
        takes_mods(&mut w, pk);
    }
    readies(&mut w, gk);
    assert_eq!(w.get(&hk).check_start(), Ok(()));
    w.take(&gk);
    w.send(hk, Msg::Mods(ModMsg::Set(0, "speed".into(), "9".into())));
    w.send(hk, scanned(&[&keys]));
    takes_mods(&mut w, hk);
    assert!(w.get(&hk).check_start().is_err());
    assert!(kinds(&w.take(&gk)).contains(&"mods"));
    w.send(gk, scanned(&[&keys]));
    takes_mods(&mut w, gk);
    readies(&mut w, gk);
    assert_eq!(w.get(&hk).check_start(), Ok(()));
    w.send(hk, Msg::Mods(ModMsg::Remove(0)));
    readies(&mut w, gk);
    assert_eq!(w.get(&hk).check_start(), Ok(()), "no mods, nothing to have");
}

fn bans(m: BanMsg) -> Msg {
    Msg::Bans(m)
}

fn unit(id: &str, name: &str) -> UnitInfo {
    UnitInfo {
        id: id.into(),
        name: name.into(),
        description: String::new(),
        side: "ARM".into(),
        picture: None,
    }
}

/// The units a `ModEffect::Scan` first puts in the store.
fn bans_kept(fx: &[Effect]) -> Vec<String> {
    fx.iter()
        .find_map(|e| match e {
            Effect::Mods(ModEffect::Scan(bans)) => Some(bans.clone()),
            _ => None,
        })
        .expect("a scan")
}

#[test]
fn banned_units_reach_the_guests_and_both_btms() {
    let (mut w, hk, gk) = seated();
    let (keys, cobs) = (a_mod("Keys", "0.2"), a_mod("Cobs", "1"));
    w.send(hk, scanned(&[&keys, &cobs]));
    w.send(hk, Msg::Mods(ModMsg::Add(keys.digest)));
    w.take(&hk);
    w.take(&gk);

    w.send(gk, bans(BanMsg::Open));
    assert!(w.get(&gk).ban_picker().is_none(), "only the host");
    w.send(hk, bans(BanMsg::Open));
    for (id, on) in [("CORLAB", true), ("ARMSOLAR", true), ("CORLAB", false)] {
        w.send(hk, bans(BanMsg::Ban(id.into(), on)));
    }
    w.send(hk, bans(BanMsg::Ban("ARMLLT".into(), true)));
    assert!(w.get(&hk).banned_units().is_empty(), "not before Use");
    w.send(hk, bans(BanMsg::Use));
    assert!(w.get(&hk).ban_picker().is_none());
    assert_eq!(w.get(&gk).banned_units(), ["ARMLLT", "ARMSOLAR"]);
    let fx = w.take(&gk);
    assert_eq!(bans_kept(&fx), ["ARMLLT", "ARMSOLAR"]);
    assert_eq!(w.get(&gk).unit_label("ARMSOLAR"), "ARMSOLAR");
    w.send(
        gk,
        bans(BanMsg::Loaded {
            dir: "/games/ta".into(),
            result: Ok(Arc::new(vec![unit("ARMSOLAR", "Solar Collector")])),
        }),
    );
    assert_eq!(
        w.get(&gk).unit_label("ARMSOLAR"),
        "Solar Collector (ARMSOLAR)"
    );

    // the banned units stay last, and out of the list of mods
    w.send(hk, Msg::Mods(ModMsg::Add(cobs.digest)));
    w.send(hk, Msg::Mods(ModMsg::MoveDown(1)));
    let rows = w.get(&hk).room_mod_rows();
    let rows: Vec<Digest> = rows.iter().map(|r| r.label.digest).collect();
    assert_eq!(rows, [keys.digest, cobs.digest]);
    let last = w.get(&gk).room_mods().unwrap()[2].clone();
    assert_eq!(last.bans, ["ARMLLT", "ARMSOLAR"]);

    let ban = banning(&["ARMLLT", "ARMSOLAR"]);
    assert_eq!(last.digest, ban.digest);
    for pk in [hk, gk] {
        w.send(pk, plays_mods());
        w.send(pk, scanned(&[&keys, &cobs, &ban]));
        assert_eq!(
            w.get(&pk).installed_mods().len(),
            2,
            "a ban is no mod to add"
        );
        assert!(!w.get(&pk).can_download_mods(), "a ban isn't downloaded");
        takes_mods(&mut w, pk);
    }
    assert!(guest_ready(&w, &gk));
    readies(&mut w, gk);
    assert_eq!(w.get(&hk).check_start(), Ok(()));
    w.send(hk, Msg::Start);
    let launch = w.take(&hk).into_iter().find_map(|e| match e {
        Effect::StartHost { launch, .. } => Some(launch.mods),
        _ => None,
    });
    assert_eq!(launch.unwrap().mods[2].digest, last.digest.to_string());
}

#[test]
fn a_change_of_the_banned_units_asks_the_guests_again() {
    let (mut w, hk, gk) = seated();
    let ban = |w: &mut World, id: &str, on| {
        w.send(hk, bans(BanMsg::Open));
        w.send(hk, bans(BanMsg::Ban(id.into(), on)));
        w.send(hk, bans(BanMsg::Use));
    };
    ban(&mut w, "ARMLLT", true);
    for pk in [hk, gk] {
        w.send(pk, plays_mods());
        w.send(pk, scanned(&[&banning(&["ARMLLT"])]));
        takes_mods(&mut w, pk);
    }
    readies(&mut w, gk);
    assert_eq!(w.get(&hk).check_start(), Ok(()));
    ban(&mut w, "ARMSOLAR", true);
    w.take(&hk);
    w.send(hk, scanned(&[&banning(&["ARMLLT"])]));
    let fx = w.take(&hk);
    assert!(
        sets_to_check(&fx).is_empty(),
        "a scan from before the change"
    );
    assert_eq!(bans_kept(&fx), ["ARMLLT", "ARMSOLAR"]);
    w.send(hk, scanned(&[&banning(&["ARMLLT", "ARMSOLAR"])]));
    takes_mods(&mut w, hk);
    assert!(w.get(&hk).check_start().is_err());
    ban(&mut w, "ARMSOLAR", false);
    ban(&mut w, "ARMLLT", false);
    assert!(w.get(&gk).room_mods().unwrap().is_empty());
    readies(&mut w, gk);
    assert_eq!(w.get(&hk).check_start(), Ok(()));
}

#[test]
fn a_commander_of_one_of_the_mods_is_not_banned() {
    let (mut w, hk, _) = seated();
    let sides = a_mod("Sides", "1");
    let ban = banning(&["ARMFARK"]);
    w.send(hk, plays_mods());
    w.send(hk, scanned(&[&sides]));
    w.send(hk, Msg::Mods(ModMsg::Add(sides.digest)));
    w.send(hk, bans(BanMsg::Open));
    w.send(hk, bans(BanMsg::Ban("ARMFARK".into(), true)));
    w.send(hk, bans(BanMsg::Use));
    w.send(
        hk,
        Msg::Mods(ModMsg::Scanned(Ok(ModScan {
            number: 0,
            downloaded: Default::default(),
            store: "/store".into(),
            commanders: [(sides.digest, ["ARMFARK".to_string()].into())].into(),
            mods: vec![sides, ban],
        }))),
    );
    let why = w.get(&hk).room_mods_problem().unwrap();
    assert!(why.contains("commander in Sides"), "{why}");
    assert!(w.get(&hk).check_start().is_err());
}

#[test]
fn a_new_game_directory_closes_the_picker_of_banned_units() {
    let (mut l, _) = ready("Hostess");
    l.update(Msg::OpenHostForm);
    l.update(bans(BanMsg::Open));
    l.update(Msg::Tab(Tab::Settings));
    l.update(Msg::FormGameDir("/games/new".into()));
    assert!(!kinds(&l.update(Msg::SaveSettings)).contains(&"units"));
    l.update(Msg::Tab(Tab::Games));
    assert!(l.ban_picker().is_none());
    assert_eq!(kinds(&l.update(bans(BanMsg::Open))), ["units"]);
}

#[test]
fn the_host_forms_banned_units_open_with_the_room() {
    let (mut l, _) = ready("Hostess");
    l.update(Msg::OpenHostForm);
    let fx = l.update(bans(BanMsg::Open));
    assert_eq!(kinds(&fx), ["units"]);
    assert!(l.update(bans(BanMsg::Open)).is_empty(), "read once");
    l.update(bans(BanMsg::Ban("ARMLLT".into(), true)));
    l.update(bans(BanMsg::Use));
    assert_eq!(l.banned_units(), ["ARMLLT"]);
    l.update(bans(BanMsg::Open));
    l.update(Msg::CreateRoom);
    assert!(l.ban_picker().is_none());
    assert_eq!(l.banned_units(), ["ARMLLT"]);
}

#[test]
fn a_btm_without_mod_support_does_not_play_a_room_with_mods() {
    let (mut w, hk, gk) = seated();
    let keys = a_mod("Keys", "0.2");
    w.send(hk, scanned(&[&keys]));
    w.send(hk, Msg::Mods(ModMsg::Add(keys.digest)));
    for pk in [hk, gk] {
        w.send(
            pk,
            Msg::Mods(ModMsg::Support {
                program: BTM.into(),
                result: Ok(None),
            }),
        );
        w.send(pk, scanned(&[&keys]));
    }
    assert!(!guest_ready(&w, &gk));
    let why = w.get(&hk).check_start().unwrap_err();
    assert!(why.contains("can't play mods"), "{why}");
}

#[test]
fn a_guest_without_the_mods_leaves_instead_of_starting_btm() {
    let (mut w, hk, gk) = seated();
    let keys = a_mod("Keys", "0.2");
    w.send(hk, scanned(&[&keys]));
    w.send(hk, Msg::Mods(ModMsg::Add(keys.digest)));
    let game = match w.get(&gk).session() {
        Session::Guest(g) => g.view.game().to_string(),
        s => panic!("{s:?}"),
    };
    w.take(&gk);
    w.send(
        gk,
        Msg::Incoming(Incoming {
            sender: hk,
            created_at: NOW,
            message: Message::new(game, Body::Launch { lan: None }),
        }),
    );
    assert!(!kinds(&w.take(&gk)).contains(&"start-guest"));
    assert!(matches!(w.get(&gk).session(), Session::None));
    assert!(w.get(&gk).notice().unwrap().contains("mods"));
}

fn catalog_of(fx: &[Effect]) -> u64 {
    fx.iter()
        .find_map(|e| match e {
            Effect::Mods(ModEffect::Catalog { token, .. }) => Some(*token),
            _ => None,
        })
        .expect("a Catalog")
}

#[test]
fn the_mod_list_marks_who_is_followed_and_offers_updates() {
    let (mut l, _) = ready("Me");
    let (friend, stranger) = (Identity::generate(), Identity::generate());
    l.update(Msg::Follows(Ok(vec![friend.public_key()])));
    let fx = l.update(Msg::Tab(Tab::Mods));
    assert_eq!(kinds(&fx), ["mods", "mod-catalog"]);
    assert!(matches!(
        &fx[1],
        Effect::Mods(ModEffect::Catalog { authors, everyone: false, .. })
            if authors.len() == 2 && authors.contains(&l.me())
    ));
    let (old, new) = (a_mod("Keys", "1"), a_mod("Keys", "2"));
    let (_, v1) = published(&friend, &old, NOW);
    let (list2, v2) = published(&friend, &new, NOW + 1);
    let (fake, vf) = published(&stranger, &new, NOW - 5);
    l.update(scanned(&[&old]));
    let old_token = catalog_of(&fx);
    let token = catalog_of(&l.update(Msg::Mods(ModMsg::Refresh)));
    let answer = |token, result| Msg::Mods(ModMsg::Catalog { token, result });
    l.update(answer(
        token,
        Ok((
            vec![list2.clone(), fake.clone()],
            vec![v1.clone(), v2, vf.clone()],
        )),
    ));
    l.update(answer(old_token, Ok((vec![], vec![]))));
    let rows = l.mod_rows();
    assert_eq!(rows.len(), 1, "only followed authors, only the latest");
    assert_eq!(rows[0].label.version, "2");
    assert_eq!(rows[0].offer, Offer::Update);
    assert!(rows[0].label.followed);

    assert_eq!(
        kinds(&l.update(Msg::Mods(ModMsg::Everyone(true)))),
        ["mod-catalog"]
    );
    let rows = l.mod_rows();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].label.author, Some(stranger.public_key()));
    assert!(!rows[1].label.followed);
    assert_eq!(rows[1].offer, Offer::Install, "not an update of another's");

    let token = catalog_of(&l.update(Msg::Mods(ModMsg::Refresh)));
    l.update(answer(token, Ok((vec![list2, fake], vec![v1, vf]))));
    let rows = l.mod_rows();
    assert_eq!(rows[0].label.version, "1", "the listed version is lost");
}

#[test]
fn a_mod_whose_listing_was_cut_off_is_shown_once() {
    let (mut l, _) = ready("Me");
    let ann = Identity::generate();
    l.update(Msg::Follows(Ok(vec![ann.public_key()])));
    let token = catalog_of(&l.update(Msg::Tab(Tab::Mods)));
    let (_, old) = published(&ann, &a_mod("Keys", "1"), NOW);
    let (_, new) = published(&ann, &a_mod("Keys", "2"), NOW + 5);
    let (_, mut other) = published(&ann, &a_mod("Cobs", "1"), NOW);
    other.mod_id = Some("cobs".into());
    assert_eq!(old.mod_id, new.mod_id);
    assert_ne!(old.mod_id, other.mod_id);
    l.update(Msg::Mods(ModMsg::Catalog {
        token,
        result: Ok((Vec::new(), vec![old, new, other])),
    }));
    let rows = l.mod_rows();
    let shown: Vec<_> = rows
        .iter()
        .map(|r| (r.label.name.as_str(), r.label.version.as_str()))
        .collect();
    assert_eq!(shown, [("Cobs", "1"), ("Keys", "2")]);
}

fn readme(m: ReadmeMsg) -> Msg {
    Msg::Mods(ModMsg::Readme(m))
}

/// A mod's listing with a README, and its version.
fn described(author: &Identity, m: &InstalledMod) -> (ModListing, ModVersion) {
    let (mut listing, version) = published(author, m, NOW);
    listing.readme = Some("# Keys\n\n[site](https://a.example/x)".into());
    (listing, version)
}

#[test]
fn a_mod_is_taken_down_by_who_published_it() {
    let (mut l, me) = ready("Me");
    let (keys, cobs) = (a_mod("Keys", "1"), a_mod("Cobs", "1"));
    let mine = |m: &InstalledMod, id: &str, at| {
        let (mut listing, mut version) = published(&Identity::generate(), m, at);
        (listing.author, version.author) = (me, me);
        (listing.mod_id, version.mod_id) = (id.into(), Some(id.into()));
        (listing, version)
    };
    let (kept, kept_version) = mine(&cobs, "cobs", NOW);
    let (listing, version) = mine(&keys, "keys", NOW);
    let theirs = published(&Identity::generate(), &a_mod("Theirs", "1"), NOW);
    let lists = |l: &mut Lobby, fx: &[Effect], listing: &ModListing| {
        let listings = vec![kept.clone(), listing.clone(), theirs.0.clone()];
        let versions = vec![kept_version.clone(), version.clone(), theirs.1.clone()];
        l.update(Msg::Mods(ModMsg::Catalog {
            token: catalog_of(fx),
            result: Ok((listings, versions)),
        }));
    };
    let names = |l: &Lobby| -> Vec<String> {
        let rows = l.mod_rows().into_iter();
        rows.map(|r| r.label.name).collect()
    };
    l.update(scanned(&[&keys]));
    l.update(Msg::Tab(Tab::Mods));
    let fx = l.update(Msg::Mods(ModMsg::Everyone(true)));
    lists(&mut l, &fx, &listing);
    assert_eq!(names(&l), ["Cobs", "Keys", "Theirs"]);
    let row = |l: &Lobby, name: &str| {
        let mut rows = l.mod_rows().into_iter();
        rows.find(|r| r.label.name == name).unwrap()
    };
    assert_eq!(l.can_withdraw(&row(&l, "Theirs")), None);
    assert_eq!(l.can_withdraw(&row(&l, "Keys")).as_deref(), Some("keys"));

    let open = readme(ReadmeMsg::Open(Box::new(row(&l, "Keys"))));
    let ask = || Msg::Mods(ModMsg::AskWithdraw(Some("keys".into())));
    l.update(open.clone());
    l.update(ask());
    assert_eq!(l.withdrawing(), Some("keys"));
    l.update(Msg::Mods(ModMsg::AskWithdraw(None)));
    assert!(l.update(Msg::Mods(ModMsg::Withdraw)).is_empty(), "kept");
    l.update(ask());
    l.update(readme(ReadmeMsg::Close));
    l.update(open);
    assert_eq!(l.withdrawing(), None, "the page opens without the question");

    let answer = |result| Msg::Mods(ModMsg::Withdrawn(result));
    l.update(Msg::Mods(ModMsg::AskUninstall(Some(keys.digest))));
    l.update(ask());
    assert!(l.uninstalling().is_none(), "one question at a time");
    l.update(Msg::Mods(ModMsg::AskUninstall(Some(keys.digest))));
    assert!(l.withdrawing().is_none());
    l.update(ask());
    let fx = l.update(Msg::Mods(ModMsg::Withdraw));
    let [Effect::Mods(ModEffect::Withdraw { id, last })] = &fx[..] else {
        panic!("{fx:?}")
    };
    assert_eq!((id.as_str(), *last), ("keys", Some(NOW)));
    assert_eq!(l.taking_down(), Some("keys"));
    assert!(l.import_refusal().is_some(), "it needs the connection");
    l.update(answer(Err("no relay".into())));
    assert_eq!((l.taking_down(), l.import_refusal()), (None, None));
    assert_eq!(names(&l), ["Cobs", "Keys", "Theirs"], "it is still there");
    assert!(l.page_readme().is_some());

    let gone = withdrawn(&listing, NOW + 1);
    let fx = l.update(answer(Ok(gone.clone())));
    assert_eq!(names(&l), ["Cobs", "Theirs"], "before the relays answer");
    assert!(l.page_readme().is_none());
    lists(&mut l, &fx, &gone);
    assert_eq!(names(&l), ["Cobs", "Theirs"], "its version is still known");
    let fx = l.update(Msg::Mods(ModMsg::Refresh));
    lists(&mut l, &fx, &listing);
    assert_eq!(names(&l), ["Cobs", "Theirs"], "from a relay that is behind");

    // the copy that is here stays, and is not said to be there to install again
    l.update(Msg::Mods(ModMsg::Show(ModFilter::Installed)));
    assert_eq!(names(&l), ["Keys"]);
    assert_eq!(l.can_withdraw(&row(&l, "Keys")), None, "it is down already");
    l.update(Msg::Mods(ModMsg::AskUninstall(Some(keys.digest))));
    assert_eq!(l.uninstalling().unwrap().1, Some(false));
    l.update(Msg::Mods(ModMsg::AskUninstall(None)));

    l.update(Msg::Mods(ModMsg::Show(ModFilter::All)));
    let again = ModListing {
        created_at: NOW + 2,
        ..listing.clone()
    };
    let fx = l.update(Msg::Mods(ModMsg::Refresh));
    lists(&mut l, &fx, &again);
    assert_eq!(names(&l), ["Cobs", "Keys", "Theirs"], "published again");
    assert!(l.can_withdraw(&row(&l, "Keys")).is_some());
}

/// What takes the place of a listing when its mod is taken down.
fn withdrawn(listing: &ModListing, at: u64) -> ModListing {
    ModListing {
        latest: None,
        created_at: at,
        name: String::new(),
        readme: None,
        ..listing.clone()
    }
}

/// A mod's events under another id.
fn under(id: &str, by: &Identity, m: &InstalledMod, at: u64) -> (ModListing, ModVersion) {
    let (mut listing, mut version) = published(by, m, at);
    (listing.mod_id, version.mod_id) = (id.into(), Some(id.into()));
    (listing, version)
}

/// Answers a refresh of the mod list.
fn mods_are(l: &mut Lobby, listings: Vec<ModListing>, versions: Vec<ModVersion>) {
    l.update(Msg::Tab(Tab::Mods));
    let fx = l.update(Msg::Mods(ModMsg::Refresh));
    l.update(Msg::Mods(ModMsg::Catalog {
        token: catalog_of(&fx),
        result: Ok((listings, versions)),
    }));
}

#[test]
fn a_mod_whose_listing_was_lost_can_be_taken_down() {
    let (mut l, me) = ready("Me");
    let (mut listing, mut version) = published(&Identity::generate(), &a_mod("Keys", "1"), NOW);
    (listing.author, version.author) = (me, me);
    mods_are(&mut l, Vec::new(), vec![version]);
    assert_eq!(l.mod_rows().len(), 1);
    l.update(Msg::Mods(ModMsg::AskWithdraw(Some("keys".into()))));
    let fx = l.update(Msg::Mods(ModMsg::Withdraw));
    assert_eq!(kinds(&fx), ["mod-withdraw"]);
    let gone = withdrawn(&listing, NOW);
    l.update(Msg::Mods(ModMsg::Withdrawn(Ok(gone))));
    assert!(l.mod_rows().is_empty());
}

#[test]
fn files_published_under_two_ids_are_taken_down_under_one() {
    let (mut l, me) = ready("Me");
    let keys = a_mod("Keys", "1");
    let ann = Identity::generate();
    let mine = |id: &str, at| {
        let (mut listing, mut version) = under(id, &ann, &keys, at);
        (listing.author, version.author) = (me, me);
        (listing, version)
    };
    let (right, wrong) = (mine("hat", NOW - 5), mine("hats", NOW));
    let ids = |l: &Lobby| -> Vec<String> {
        let rows = l.mod_rows().into_iter();
        let mut ids: Vec<String> = rows.map(|r| r.key.unwrap().id).collect();
        ids.sort();
        ids
    };
    let versions = vec![right.1.clone(), wrong.1.clone()];
    let listings = vec![right.0.clone(), wrong.0.clone()];
    mods_are(&mut l, listings, versions.clone());
    assert_eq!(ids(&l), ["hat", "hats"], "each can be reached");

    let look_up_keys = |l: &mut Lobby| {
        l.update(Msg::Mods(ModMsg::OpenPublish));
        let token = look_up(l, LINK);
        l.update(link_read(token, linked("Keys")));
        let own = l.publish_updates().unwrap();
        (own.id, own.is_withdrawn)
    };
    assert_eq!(look_up_keys(&mut l), ("hats".into(), false), "the newest");
    let gone = withdrawn(&wrong.0, NOW + 1);
    let listings = vec![right.0.clone(), gone.clone()];
    mods_are(&mut l, listings, versions.clone());
    assert_eq!(ids(&l), ["hat"]);
    assert_eq!(look_up_keys(&mut l), ("hat".into(), false));
    let both = vec![withdrawn(&right.0, NOW + 1), gone];
    mods_are(&mut l, both, versions);
    assert_eq!(look_up_keys(&mut l), ("hats".into(), true), "listed again");

    // of another's there is one row, as before
    let (mut l, _) = ready("Me");
    l.update(Msg::Follows(Ok(vec![ann.public_key()])));
    let (one, two) = (
        under("hat", &ann, &keys, NOW),
        under("hats", &ann, &keys, NOW),
    );
    mods_are(&mut l, vec![one.0, two.0], vec![one.1, two.1]);
    assert_eq!(l.mod_rows().len(), 1);
}

#[test]
fn an_update_is_found_beside_an_id_that_was_taken_down() {
    let (mut l, _) = ready("Me");
    let ann = Identity::generate();
    l.update(Msg::Follows(Ok(vec![ann.public_key()])));
    let (old, new) = (a_mod("Keys", "1"), a_mod("Keys", "2"));
    l.update(scanned(&[&old]));
    let (_, first) = under("hat", &ann, &old, NOW - 9);
    let (wrong, twin) = under("hats", &ann, &old, NOW - 8);
    let (listing, second) = under("hat", &ann, &new, NOW - 5);
    let listings = vec![listing, withdrawn(&wrong, NOW - 7)];
    mods_are(&mut l, listings, vec![first, twin, second]);
    assert_eq!(l.mod_updates().len(), 1);
}

#[test]
fn versions_of_a_mod_that_was_taken_down_are_uninstalled_offline() {
    let (mut l, _) = ready("Me");
    let ann = Identity::generate();
    l.update(Msg::Follows(Ok(vec![ann.public_key()])));
    let (old, new) = (a_mod("Keys", "1"), a_mod("Keys", "2"));
    l.update(scanned(&[&old, &new]));
    let (_, first) = published(&ann, &old, NOW - 9);
    let (listing, second) = published(&ann, &new, NOW - 5);
    mods_are(&mut l, vec![withdrawn(&listing, NOW)], vec![first, second]);
    let fx = l.update(Msg::Mods(ModMsg::AskUninstall(Some(new.digest))));
    assert!(fx.is_empty(), "the relays needn't say more");
    assert_eq!(l.uninstall_count(), 2);
    assert_eq!(l.uninstalling(), Some((new.digest, Some(false))));
    assert!(l.can_uninstall());
}

#[test]
fn a_mod_that_was_taken_down_is_no_update() {
    let (mut l, _) = ready("Me");
    let ann = Identity::generate();
    l.update(Msg::Follows(Ok(vec![ann.public_key()])));
    let (old, new) = (a_mod("Keys", "1"), a_mod("Keys", "2"));
    l.update(scanned(&[&old]));
    let (_, first) = published(&ann, &old, NOW - 9);
    let (listing, second) = published(&ann, &new, NOW - 5);
    let gone = withdrawn(&listing, NOW);
    for (listing, name) in [(listing, Some("Keys")), (gone, None)] {
        l.update(Msg::Tab(Tab::Mods));
        let fx = l.update(Msg::Mods(ModMsg::Refresh));
        l.update(Msg::Mods(ModMsg::Catalog {
            token: catalog_of(&fx),
            result: Ok((vec![listing], vec![first.clone(), second.clone()])),
        }));
        let found: Vec<_> = l.mod_updates().iter().map(|u| u.name.as_str()).collect();
        assert_eq!(found, Vec::from_iter(name));
    }
}

#[test]
fn a_readme_is_read_from_the_list_without_asking_for_it() {
    let (mut l, _) = ready("Me");
    let ann = Identity::generate();
    let fx = l.update(Msg::Tab(Tab::Mods));
    let (listing, version) = described(&ann, &a_mod("Keys", "1"));
    let (_, mut unlisted) = published(&ann, &a_mod("Cobs", "1"), NOW);
    unlisted.mod_id = None;
    l.update(Msg::Mods(ModMsg::Everyone(true)));
    let token = catalog_of(&l.update(Msg::Mods(ModMsg::Refresh)));
    assert_ne!(token, catalog_of(&fx));
    l.update(Msg::Mods(ModMsg::Catalog {
        token,
        result: Ok((vec![listing], vec![version, unlisted])),
    }));
    let rows = l.mod_rows();
    assert_eq!(rows[0].readme, None, "a version without a listing");
    let open = readme(ReadmeMsg::Open(Box::new(rows[1].clone())));
    assert_eq!(kinds(&l.update(open.clone())), ["mod-comments"]);
    let shown = |l: &Lobby| l.page_mod(l.page_readme().unwrap()).unwrap().label;
    assert!(matches!(
        l.page_readme().unwrap().body,
        Some(ReadmeBody::Markdown(_))
    ));
    assert!(!shown(&l).followed);
    l.update(Msg::Follows(Ok(vec![ann.public_key()])));
    assert!(shown(&l).followed, "followed while it is open");

    l.update(open_profile(ann.public_key()));
    assert!(l.page_readme().is_some(), "kept below the profile");
    l.update(BACK);
    assert!(l.page_readme().is_some());
    l.update(readme(ReadmeMsg::Close));
    assert!(l.page_readme().is_none());

    l.update(open);
    l.update(Msg::Tab(Tab::Games));
    l.update(Msg::Tab(Tab::Mods));
    assert!(l.page_readme().is_none(), "another page closes it");
}

#[test]
fn a_mods_page_follows_what_happens_to_the_mod() {
    let (mut l, _) = ready("Me");
    let ann = Identity::generate();
    let (old, new) = (a_mod("Keys", "1"), a_mod("Keys", "2"));
    let build = a_mod("Mine", "1");
    l.update(scanned(&[&old, &build]));
    l.update(Msg::Tab(Tab::Mods));
    let fx = l.update(Msg::Mods(ModMsg::Everyone(true)));
    let day = 24 * 60 * 60;
    let (listing, latest) = published(&ann, &new, NOW - 3 * day);
    let (_, before) = published(&ann, &old, NOW - 9 * day);
    l.update(Msg::Mods(ModMsg::Catalog {
        token: catalog_of(&fx),
        result: Ok((vec![listing], vec![latest, before])),
    }));
    l.update(Msg::Mods(ModMsg::Show(ModFilter::Installed)));
    let rows = l.mod_rows();
    l.update(readme(ReadmeMsg::Open(Box::new(rows[0].clone()))));
    let shown = |l: &Lobby| l.page_mod(l.page_readme().unwrap()).unwrap();
    assert!(
        l.page_readme().unwrap().body.is_none(),
        "a page without one"
    );
    assert_eq!(shown(&l).offer, Offer::Update);
    assert_eq!(l.published_days_ago(&rows[0].label), Some(3));
    assert_eq!(l.earlier_versions(&rows[0].label), ["1"]);
    l.update(scanned(&[&new, &build]));
    assert_eq!(shown(&l).offer, Offer::Installed);
    l.update(scanned(&[&build]));
    assert_eq!(shown(&l).offer, Offer::Install, "it can be had again");

    l.update(readme(ReadmeMsg::Open(Box::new(rows[1].clone()))));
    assert_eq!(shown(&l).label.digest, build.digest);
    l.update(scanned(&[]));
    assert!(l.page_readme().is_none(), "nothing is left of it");
}

#[test]
fn a_mod_of_a_room_has_a_page_with_what_the_relays_say_of_that_version() {
    let (mut w, hk, gk) = seated();
    let (old, new) = (a_mod("Keys", "1"), a_mod("Keys", "2"));
    let ann = Identity::generate();
    let (_, before) = published(&ann, &old, NOW - 9);
    let (listing, latest) = described(&ann, &new);
    let of = ModKey::from(&listing);
    w.send(hk, scanned(&[&old]));
    w.send(hk, Msg::Mods(ModMsg::Add(old.digest)));
    w.send(gk, scanned(&[&new]));
    let open = || readme(ReadmeMsg::OpenGame(old.digest));
    w.send(gk, open());
    assert!(w.get(&gk).page_readme().is_none(), "the list isn't shown");

    w.send(gk, Msg::RoomRules(true));
    w.take(&gk);
    w.send(gk, readme(ReadmeMsg::OpenGame(new.digest)));
    assert!(w.get(&gk).page_readme().is_none(), "not a mod of the room");
    w.send(gk, open());
    let shown = |w: &World| {
        let l = w.get(&gk);
        l.page_mod(l.page_readme().unwrap()).unwrap()
    };
    assert_eq!(shown(&w).key, None);
    assert!(w.take(&gk).is_empty(), "nobody is known to publish it");

    w.send(gk, found(&old, &[&before]));
    assert_eq!(shown(&w).key.as_ref(), Some(&of));
    let says = &w.get(&gk).room_mod_rows()[0].description;
    assert!(!says.is_empty());
    assert_eq!(*says, before.description);
    let asked = kinds(&w.take(&gk));
    for kind in ["mod-comments", "mod-marks", "mod-listing"] {
        assert_eq!(asked.iter().filter(|k| **k == kind).count(), 1, "{kind}");
    }

    let answer = |result| {
        let of = of.clone();
        Msg::Mods(ModMsg::Listing { of, result })
    };
    w.send(gk, answer(Err("no relay".into())));
    let page = |w: &World| {
        let r = w.get(&gk).page_readme().unwrap();
        (r.listing.clone(), r.body.is_some())
    };
    assert_eq!(page(&w), (Loaded::Failed("no relay".into()), false));
    w.send(gk, readme(ReadmeMsg::Reload));
    assert_eq!(kinds(&w.take(&gk)), ["mod-listing"]);
    assert_eq!(page(&w), (Loaded::Asking, false));
    let all = vec![before.clone(), latest];
    w.send(gk, answer(Ok((vec![listing], all))));
    assert_eq!(page(&w), (Loaded::Ready(()), true));
    let row = shown(&w);
    assert_eq!((&row.label.version[..], row.offer), ("1", Offer::Install));
    let none: [&str; 0] = [];
    assert_eq!(
        w.get(&gk).earlier_versions(&row.label),
        none,
        "2 came after it"
    );

    w.send(gk, open_profile(ann.public_key()));
    w.send(gk, BACK);
    assert!(w.get(&gk).page_readme().is_some());
    w.take(&gk);
    w.send(gk, open());
    let again = kinds(&w.take(&gk));
    assert!(!again.contains(&"mod-listing"), "it is known: {again:?}");
    w.send(gk, Msg::RoomRules(false));
    w.send(gk, Msg::RoomRules(true));
    assert!(
        w.get(&gk).page_readme().is_none(),
        "it closed with the list"
    );

    w.send(gk, open());
    assert!(w.get(&gk).page_readme().is_some());
    w.send(hk, Msg::Mods(ModMsg::Remove(0)));
    assert!(
        w.get(&gk).page_readme().is_none(),
        "the game has it no more"
    );
}

#[test]
fn a_page_whose_mod_turns_out_to_be_anothers_stops_asking() {
    let (mut l, _) = ready("Me");
    let (ann, bob) = (Identity::generate(), Identity::generate());
    let keys = a_mod("Keys", "1");
    let (_, copy) = published(&bob, &keys, NOW - 9);
    let (_, mut own) = published(&ann, &keys, NOW - 5);
    own.mod_id = None;
    l.update(scanned(&[&keys]));
    l.update(Msg::OpenHostForm);
    l.update(Msg::Mods(ModMsg::Add(keys.digest)));
    l.update(found(&keys, &[&copy, &own]));
    l.update(readme(ReadmeMsg::OpenGame(keys.digest)));
    assert_eq!(l.page_readme().unwrap().listing, Loaded::Asking);
    l.update(Msg::Follows(Ok(vec![ann.public_key()])));
    let row = l.page_mod(l.page_readme().unwrap()).unwrap();
    assert_eq!((row.label.author, row.key), (Some(ann.public_key()), None));
    assert_eq!(l.page_readme().unwrap().listing, Loaded::Ready(()));
}

#[test]
fn a_version_published_again_still_came_before_the_next() {
    let (mut l, _) = ready("Me");
    let ann = Identity::generate();
    let (one, two) = (a_mod("Keys", "1"), a_mod("Keys", "2"));
    let [first, next, again] =
        [(&one, 9), (&two, 5), (&one, 1)].map(|(m, ago)| published(&ann, m, NOW - ago).1);
    l.update(found(&one, &[&first, &again]));
    l.update(found(&two, &[&next]));
    let none: [&str; 0] = [];
    assert_eq!(l.earlier_versions(&l.mod_label(&one.digest)), none);
    assert_eq!(l.earlier_versions(&l.mod_label(&two.digest)), ["1"]);
}

#[test]
fn a_mod_of_the_host_form_has_a_page_until_the_form_closes() {
    let (mut l, _) = ready("Me");
    let build = a_mod("Mine", "1");
    l.update(scanned(&[&build]));
    l.update(Msg::OpenHostForm);
    l.update(Msg::Mods(ModMsg::Add(build.digest)));
    l.update(found(&build, &[]));
    let open = readme(ReadmeMsg::OpenGame(build.digest));
    l.update(open.clone());
    let row = l.page_mod(l.page_readme().unwrap()).unwrap();
    assert_eq!(row.offer, Offer::Installed);
    assert_eq!(l.place_in_game(&row), Some(0));
    l.update(readme(ReadmeMsg::Close));
    assert!(l.page_readme().is_none());
    l.update(open);
    l.update(Msg::CloseHostForm);
    l.update(Msg::OpenHostForm);
    assert!(l.page_readme().is_none());
}

#[test]
fn a_mods_repository_is_the_one_its_author_published_it_from_last() {
    let (mut l, _) = ready("Me");
    let (ann, bob) = (Identity::generate(), Identity::generate());
    let keys = a_mod("Keys", "1");
    l.update(Msg::Tab(Tab::Mods));
    let fx = l.update(Msg::Mods(ModMsg::Everyone(true)));
    let from = |author: &Identity, repo: &str, at| {
        let (listing, mut version) = published(author, &keys, at);
        let url = format!("https://github.com/{repo}/releases/download/v1/mod.json");
        version.urls = vec![url.parse().unwrap()];
        (listing, version)
    };
    let (_, before) = from(&ann, "ann/old", NOW - 9);
    let (anns, last) = from(&ann, "ann/keys", NOW - 5);
    let (bobs, mirror) = from(&bob, "bob/mirror", NOW);
    l.update(Msg::Mods(ModMsg::Catalog {
        token: catalog_of(&fx),
        result: Ok((vec![anns, bobs], vec![before, last, mirror])),
    }));
    let of = |author: &Identity| {
        let rows = l.mod_rows();
        let by = |r: &&ModRow| r.label.author == Some(author.public_key());
        l.github_repo(&rows.iter().find(by).unwrap().label)
    };
    assert_eq!(of(&ann).as_deref(), Some("ann/keys"));
    assert_eq!(of(&bob).as_deref(), Some("bob/mirror"));
    let unpublished = l.mod_label(&sha256(b"x"));
    assert_eq!(l.github_repo(&unpublished), None);
}

#[test]
fn a_profiles_readme_stays_with_that_profile() {
    let (mut l, _) = ready("Me");
    let (ann, bob) = (Identity::generate(), Identity::generate());
    let (listing, version) = described(&ann, &a_mod("Keys", "1"));
    l.update(Msg::Tab(Tab::Mods));
    l.update(open_profile(ann.public_key()));
    let token = profile_token(&l);
    l.update(Msg::Profile(ProfileMsg::Mods {
        token,
        result: Ok((vec![listing], vec![version])),
    }));
    let p = l.profile().unwrap();
    let Loaded::Ready(m) = &p.mods else {
        panic!("{:?}", p.mods);
    };
    let row = l.profile_mods(p, m).0.remove(0);
    l.update(readme(ReadmeMsg::Open(Box::new(row))));
    assert!(l.profile().unwrap().readme.is_some() && l.page_readme().is_none());
    l.update(open_profile(bob.public_key()));
    assert!(l.profile().unwrap().readme.is_none());
    l.update(BACK);
    l.update(readme(ReadmeMsg::Close));
    assert!(l.profile().unwrap().readme.is_none());
}

#[test]
fn a_link_opens_only_after_its_address_is_shown() {
    let (mut l, _) = ready("Me");
    let link = |l: &Lobby| l.link().cloned();
    let to = |s: &str| Msg::Link(LinkMsg::Ask(s.into()));

    assert!(l.update(to("https://b\u{fc}cher.example/a?b")).is_empty());
    let url: url::Url = "https://xn--bcher-kva.example/a?b".parse().unwrap();
    assert_eq!(link(&l), Some(Link::Asking(url.clone())));
    assert!(matches!(
        &l.update(Msg::Link(LinkMsg::Copy))[..],
        [Effect::Copy(s)] if s == url.as_str()
    ));
    assert!(matches!(
        &l.update(Msg::Link(LinkMsg::Open))[..],
        [Effect::Mods(ModEffect::OpenLink(u))] if *u == url
    ));
    assert_eq!(link(&l), None);
    assert!(l.update(Msg::Link(LinkMsg::Open)).is_empty(), "once");

    for bad in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "docs/more.md",
        "https://a.example@b.example/",
        "#top",
    ] {
        l.update(to(bad));
        assert_eq!(link(&l), Some(Link::Refused(bad.into())));
        assert!(l.update(Msg::Link(LinkMsg::Open)).is_empty(), "{bad}");
    }

    l.update(to("https://a.example/"));
    l.update(Msg::Link(LinkMsg::Close));
    assert_eq!(link(&l), None);
    l.update(to("https://a.example/"));
    l.update(Msg::Tab(Tab::Mods));
    assert_eq!(link(&l), None, "it stays with its page");
}

#[test]
fn the_publish_form_previews_the_readme() {
    let (mut l, _) = ready("Me");
    l.update(Msg::Tab(Tab::Mods));
    l.update(Msg::Mods(ModMsg::OpenPublish));
    let token = look_up(&mut l, LINK);
    l.update(link_read(token, linked("Keys")));
    l.update(readme(ReadmeMsg::Preview));
    assert!(l.page_readme().is_none(), "it has none");
    let token = look_up(&mut l, LINK);
    let with = LinkedMod {
        readme: Some("# Keys".into()),
        ..linked("Keys")
    };
    l.update(link_read(token, with));
    l.update(readme(ReadmeMsg::Preview));
    assert!(l.page_mod(l.page_readme().unwrap()).is_none());
    l.update(readme(ReadmeMsg::Close));
    assert!(
        l.publish_form().unwrap().can_check(),
        "the form is as it was"
    );
}

#[test]
fn a_failed_download_is_said_and_a_cancelled_one_stops() {
    let (mut l, _) = ready("Me");
    l.update(Msg::Tab(Tab::Mods));
    let keys = a_mod("Keys", "1");
    let author = Identity::generate();
    let (_, v) = published(&author, &keys, NOW);
    let open = |l: &mut Lobby| {
        let fx = l.update(Msg::Mods(ModMsg::Install(
            keys.digest,
            Some(author.public_key()),
        )));
        let token = match &fx[..] {
            [Effect::Mods(ModEffect::LookUp { token, .. })] => *token,
            other => panic!("{other:?}"),
        };
        l.update(Msg::Mods(ModMsg::LookedUp {
            token,
            result: Ok(vec![fetch_of(keys.digest, vec![v.clone()])]),
        }));
        l.update(Msg::Mods(ModMsg::Confirm));
        token
    };
    let token = open(&mut l);
    l.update(Msg::Mods(ModMsg::Fetched {
        token,
        digest: keys.digest,
        result: Err("no source has it".into()),
    }));
    let p = l.mod_prompt().unwrap();
    assert_eq!(p.stage, PromptStage::Failed);
    assert_eq!(p.mods[0].state, ModState::Failed("no source has it".into()));
    l.update(Msg::Mods(ModMsg::ClosePrompt));

    l.update(Msg::Mods(ModMsg::OpenPublish));
    l.update(Msg::Mods(ModMsg::PublishId("keys".into())));
    l.update(Msg::Mods(ModMsg::PublishUrl(
        "https://mods.example/mod.json".into(),
    )));
    let check = match &l.update(Msg::Mods(ModMsg::Publish))[..] {
        [Effect::Mods(ModEffect::Run { token, .. })] => *token,
        other => panic!("{other:?}"),
    };
    let token = open(&mut l);
    assert!(l.subscriptions().contains(&Sub::Mods(token)));
    assert!(l.subscriptions().contains(&Sub::Mods(check)), "goes on");
    l.update(Msg::Tab(Tab::Games));
    l.update(Msg::OpenHostForm);
    l.update(maps_loaded(&["Lava Run"]));
    assert!(l.update(Msg::CreateRoom).is_empty());
    assert!(l.notice().unwrap().contains("still downloading"));
    l.update(Msg::Mods(ModMsg::ClosePrompt));
    assert!(!l.subscriptions().contains(&Sub::Mods(token)));
}

#[test]
fn a_mod_is_checked_before_it_is_published() {
    let (mut l, _) = ready("Me");
    l.update(Msg::Tab(Tab::Mods));
    l.update(Msg::Mods(ModMsg::OpenPublish));
    let mut set = |m: ModMsg| l.update(Msg::Mods(m));
    set(ModMsg::PublishId("keys".into()));
    set(ModMsg::PublishUrl(
        "https://raw.githubusercontent.com/a/b/main/mod.json".into(),
    ));
    assert!(set(ModMsg::Publish).is_empty(), "a branch moves");
    set(ModMsg::PublishUrl(
        "https://mods.example/keys/1/mod.json".into(),
    ));
    let fx = set(ModMsg::Publish);
    let token = match &fx[..] {
        [
            Effect::Mods(ModEffect::Run {
                token,
                job: ModJob::Check(r),
            }),
        ] => {
            assert_eq!(
                r.sources.base.as_ref().unwrap().as_str(),
                "https://mods.example/keys/1/"
            );
            *token
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(l.subscriptions().last(), Some(&Sub::Mods(token)));
    l.update(Msg::Mods(ModMsg::Checked {
        token,
        result: Err("a part is missing".into()),
    }));
    assert!(l.notice().unwrap().contains("a part is missing"));
    assert_eq!(l.publish_form().unwrap().stage, PublishStage::Editing);
}

/// What a link to version 2 of a mod in `o/r` led to.
fn linked(name: &str) -> LinkedMod {
    let folder = "https://raw.githubusercontent.com/o/r/0123456789abcdef0123456789abcdef01234567/";
    LinkedMod {
        name: name.into(),
        version: "2".into(),
        digest: sha256(b"2"),
        url: format!("{folder}mod.json").parse().unwrap(),
        sources: PartSources {
            base: Some(folder.parse().unwrap()),
            ..PartSources::default()
        },
        missing: Vec::new(),
        unsearched: None,
        repo: "o/r".into(),
        description: "From mod.json".into(),
        readme: None,
    }
}

/// Types a link in the publish form and looks it up; returns the job's token.
fn look_up(l: &mut Lobby, link: &str) -> u64 {
    l.update(Msg::Mods(ModMsg::PublishLink(link.into())));
    match &l.update(Msg::Mods(ModMsg::ReadLink))[..] {
        [
            Effect::Mods(ModEffect::Run {
                token,
                job: ModJob::ReadLink(read),
            }),
        ] => {
            assert_eq!(Some(read), GithubLink::parse(link).as_ref());
            *token
        }
        other => panic!("{other:?}"),
    }
}

fn link_read(token: u64, linked: LinkedMod) -> Msg {
    Msg::Mods(ModMsg::LinkRead {
        token,
        result: Ok(Box::new(linked)),
    })
}

const LINK: &str = "https://github.com/o/r/blob/main/mod.json";

#[test]
fn a_link_fills_in_the_publish_form() {
    let (mut l, _) = ready("Me");
    let fx = l.update(Msg::Tab(Tab::Mods));
    l.update(Msg::Mods(ModMsg::OpenPublish));
    l.update(Msg::Mods(ModMsg::PublishLink("https://example.com".into())));
    assert!(l.update(Msg::Mods(ModMsg::ReadLink)).is_empty());
    assert!(l.notice().unwrap().contains("isn't a link"));

    let token = look_up(&mut l, LINK);
    assert!(l.subscriptions().contains(&Sub::Mods(token)));
    l.update(link_read(token + 1, linked("Another")));
    assert!(l.publish_form().unwrap().linked.is_none(), "not asked for");
    l.update(link_read(token, linked("My  Keys (éasy)!")));
    let f = l.publish_form().unwrap();
    assert_eq!(f.mod_id, "my-keys-asy");
    assert_eq!(f.description, "From mod.json");
    assert!(f.can_check());
    assert!(l.publish_updates().is_none());
    assert!(l.update(Msg::Mods(ModMsg::Publish)).is_empty());
    assert!(l.notice().unwrap().contains("which mods you published"));
    let nothing = |fx: &[Effect]| {
        Msg::Mods(ModMsg::Catalog {
            token: catalog_of(fx),
            result: Ok((vec![], vec![])),
        })
    };
    l.update(Msg::Mods(ModMsg::Catalog {
        token: catalog_of(&fx),
        result: Err("no relay answered".into()),
    }));
    assert!(l.update(Msg::Mods(ModMsg::Publish)).is_empty());
    let fx = l.update(Msg::Mods(ModMsg::Refresh));
    l.update(nothing(&fx));
    match &l.update(Msg::Mods(ModMsg::Publish))[..] {
        [
            Effect::Mods(ModEffect::Run {
                job: ModJob::Check(r),
                ..
            }),
        ] => {
            let want = linked("");
            assert_eq!((&r.url, &r.sources), (&want.url, &want.sources));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_mod_is_uninstalled_with_its_older_versions_after_a_question() {
    let (mut l, _) = ready("Me");
    let author = Identity::generate();
    let (old, new, other) = (a_mod("Keys", "1"), a_mod("Keys", "2"), a_mod("Mine", "1"));
    l.update(scanned(&[&old, &new, &other]));
    l.update(Msg::Tab(Tab::Mods));
    let fx = l.update(Msg::Mods(ModMsg::Everyone(true)));
    let (listing, latest) = published(&author, &new, NOW);
    let (_, before) = published(&author, &old, NOW - 1);
    l.update(Msg::Mods(ModMsg::Catalog {
        token: catalog_of(&fx),
        result: Ok((vec![listing], vec![latest, before])),
    }));
    l.update(Msg::Mods(ModMsg::Show(ModFilter::Installed)));
    let shown: Vec<_> = l.mod_rows().iter().map(|r| r.label.digest).collect();
    assert_eq!(
        shown,
        [new.digest, other.digest],
        "the old version is Keys too"
    );

    let ask = |d| Msg::Mods(ModMsg::AskUninstall(d));
    assert!(
        l.update(Msg::Mods(ModMsg::Uninstall)).is_empty(),
        "not asked"
    );
    let fx = l.update(ask(Some(other.digest)));
    assert_eq!(kinds(&fx), ["mod-find"], "the list may not have it");
    assert_eq!(l.uninstalling(), Some((other.digest, None)));
    l.update(Msg::Mods(ModMsg::Found {
        digests: vec![other.digest],
        versions: Vec::new(),
    }));
    assert_eq!(l.uninstalling(), Some((other.digest, Some(false))));
    l.update(ask(None));
    assert!(l.update(Msg::Mods(ModMsg::Uninstall)).is_empty(), "kept");

    l.update(ask(Some(new.digest)));
    assert_eq!(l.uninstalling(), Some((new.digest, Some(true))));
    let fx = l.update(Msg::Mods(ModMsg::Uninstall));
    let [Effect::Mods(ModEffect::Uninstall(gone))] = &fx[..] else {
        panic!("{fx:?}");
    };
    let mut both = vec![old.digest, new.digest];
    both.sort();
    assert_eq!(*gone, both);
    let fx = l.update(Msg::Mods(ModMsg::Uninstalled(Ok(()))));
    assert_eq!(kinds(&fx), ["mods"], "reads the store again");
}

#[test]
fn copies_nobody_publishes_share_a_row() {
    let (mut l, _) = ready("Me");
    let author = Identity::generate();
    let builds = [a_mod("Keys", "3"), a_mod("keys", "3"), a_mod("Keys", "2")];
    let (theirs, other) = (a_mod("Keys", "1"), a_mod("Mine", "1"));
    l.update(scanned(&[
        &builds[0], &builds[1], &builds[2], &theirs, &other,
    ]));
    l.update(Msg::Tab(Tab::Mods));
    let fx = l.update(Msg::Mods(ModMsg::Everyone(true)));
    let (listing, version) = published(&author, &theirs, NOW);
    l.update(Msg::Mods(ModMsg::Catalog {
        token: catalog_of(&fx),
        result: Ok((vec![listing], vec![version])),
    }));
    l.update(Msg::Mods(ModMsg::Show(ModFilter::Installed)));
    let rows = l.mod_rows();
    let shown: Vec<_> = rows.iter().map(|r| r.label.digest).collect();
    assert_eq!(
        shown,
        [theirs.digest, builds[0].digest, other.digest],
        "a published mod of the same name stays apart"
    );
    let all: Vec<_> = builds.iter().map(|m| m.digest).collect();
    assert_eq!(rows[1].copies, all);
    assert_eq!(l.versions_among(&rows[1].copies), ["3", "2"]);
    assert_eq!(l.mods_to_add().len(), 5, "any may be someone's mod");
    l.update(Msg::Mods(ModMsg::AskUninstall(Some(builds[0].digest))));
    assert!(!l.can_uninstall(), "nor are they deleted yet");
    assert!(l.update(Msg::Mods(ModMsg::Uninstall)).is_empty());
    // knowing of one says nothing of the others
    let found = |digests: &[Digest], versions| {
        Msg::Mods(ModMsg::Found {
            digests: digests.to_vec(),
            versions,
        })
    };
    l.update(found(&all[..1], vec![]));
    assert!(!l.is_unpublished(&all[1]) && !l.can_uninstall());
    l.update(found(&all, vec![]));
    let add: Vec<_> = l.mods_to_add().iter().map(|m| m.digest).collect();
    let once = [
        builds[0].digest,
        builds[1].digest,
        builds[2].digest,
        theirs.digest,
        other.digest,
    ];
    assert_eq!(add, once, "a few copies of a version");

    assert!(l.can_uninstall());
    assert_eq!(l.uninstall_count(), 3);
    // one of them turns out to be published after all
    let (_, version) = published(&Identity::generate(), &builds[2], NOW);
    l.update(found(&all, vec![version]));
    // and one is in a game
    l.update(Msg::OpenHostForm);
    l.update(Msg::Mods(ModMsg::Add(builds[1].digest)));
    l.update(Msg::Tab(Tab::Mods));
    l.update(Msg::Mods(ModMsg::AskUninstall(Some(builds[0].digest))));
    assert_eq!(l.uninstalling(), Some((builds[0].digest, Some(false))));
    let fx = l.update(Msg::Mods(ModMsg::Uninstall));
    assert!(
        matches!(&fx[..], [Effect::Mods(ModEffect::Uninstall(d))] if d[..] == all[..1]),
        "{fx:?}"
    );
}

#[test]
fn only_the_newest_few_copies_of_a_version_are_offered() {
    let (mut l, _) = ready("Me");
    let builds = ["Keys", "KEYS", "keys", "kEYS", "keYS"].map(|n| a_mod(n, "1"));
    l.update(scanned(&builds.each_ref()));
    let digests = builds.each_ref().map(|m| m.digest).to_vec();
    l.update(Msg::Mods(ModMsg::Found {
        digests: digests.clone(),
        versions: Vec::new(),
    }));
    let add: Vec<_> = l.mods_to_add().iter().map(|m| m.digest).collect();
    assert_eq!(add, digests[..3]);
}

#[test]
fn mods_are_added_to_the_room_from_the_mods_page() {
    let (mut w, hk, gk) = seated();
    let keys = a_mod("Keys", "1");
    w.send(hk, scanned(&[&keys]));
    w.send(gk, Msg::Tab(Tab::Mods));
    assert_eq!(w.get(&gk).page(), Page::Mods);
    assert!(!w.get(&gk).can_edit_mods(), "a guest only looks");
    w.send(gk, Msg::Mods(ModMsg::Choose(keys.digest, None)));
    let nobody = || {
        Msg::Mods(ModMsg::Found {
            digests: vec![keys.digest],
            versions: Vec::new(),
        })
    };
    for pk in [hk, gk] {
        assert!(!w.get(&pk).is_local(&keys.digest), "not known yet");
        w.send(pk, nobody());
    }
    assert!(w.get(&hk).is_local(&keys.digest));
    assert!(
        !w.get(&gk).is_local(&keys.digest),
        "the guest hasn't got it"
    );
    assert!(w.get(&gk).mod_prompt().is_none());

    w.send(hk, Msg::Tab(Tab::Mods));
    let shown = |pk| w.get(&pk).mod_rows().len();
    assert_eq!(shown(hk), 1, "an unpublished mod can be chosen");
    assert_eq!(shown(gk), 0);
    w.send(hk, Msg::Mods(ModMsg::Choose(keys.digest, None)));
    for pk in [hk, gk] {
        let mods = w.get(&pk).room_mods().unwrap();
        assert_eq!(mods.len(), 1);
        assert_eq!(mods[0].digest, keys.digest);
        assert_eq!(w.get(&pk).page(), Page::Mods, "to add another");
    }
    // one that has to be downloaded goes in once it is there
    let more = a_mod("More", "1");
    w.take(&hk);
    w.send(hk, Msg::Mods(ModMsg::Choose(more.digest, None)));
    let token = w.take(&hk).iter().find_map(|e| match e {
        Effect::Mods(ModEffect::LookUp { token, .. }) => Some(*token),
        _ => None,
    });
    let token = token.expect("a look-up");
    let (_, version) = published(&Identity::generate(), &more, NOW);
    let fetch = fetch_of(more.digest, vec![version]);
    w.send(
        hk,
        Msg::Mods(ModMsg::LookedUp {
            token,
            result: Ok(vec![fetch]),
        }),
    );
    w.send(hk, Msg::Mods(ModMsg::Confirm));
    assert_eq!(w.get(&hk).room_mods().unwrap().len(), 1, "not yet");
    w.send(
        hk,
        Msg::Mods(ModMsg::Fetched {
            token,
            digest: more.digest,
            result: Ok(more.clone()),
        }),
    );
    let mods = w.get(&hk).room_mods().unwrap();
    assert_eq!(mods[1].digest, more.digest);
    w.send(hk, Msg::Tab(Tab::Room));
    assert_eq!(w.get(&hk).page(), Page::Room);
}

#[test]
fn a_profiles_mod_is_uninstalled_by_the_version_that_is_installed() {
    let (mut l, _) = ready("Me");
    let author = Identity::generate();
    let (old, new) = (a_mod("Keys", "1"), a_mod("Keys", "2"));
    l.update(scanned(&[&old]));
    let fx = l.update(Msg::Profile(ProfileMsg::Open(author.public_key())));
    let token = fx.iter().find_map(|e| match e {
        Effect::Profile(ProfileEffect::Mods { token, .. }) => Some(*token),
        _ => None,
    });
    let (listing, latest) = published(&author, &new, NOW);
    let (_, before) = published(&author, &old, NOW - 1);
    l.update(Msg::Profile(ProfileMsg::Mods {
        token: token.unwrap(),
        result: Ok((vec![listing], vec![latest, before])),
    }));
    l.update(Msg::Mods(ModMsg::AskUninstall(Some(new.digest))));
    let fx = l.update(Msg::Mods(ModMsg::Uninstall));
    assert!(
        matches!(&fx[..], [Effect::Mods(ModEffect::Uninstall(d))] if *d == [old.digest]),
        "{fx:?}"
    );
}

#[test]
fn a_mod_of_the_game_being_hosted_is_kept() {
    let (mut l, _) = ready("Me");
    let keys = a_mod("Keys", "1");
    l.update(scanned(&[&keys]));
    l.update(Msg::OpenHostForm);
    l.update(Msg::Mods(ModMsg::Add(keys.digest)));
    l.update(Msg::Mods(ModMsg::AskUninstall(Some(keys.digest))));
    assert!(l.update(Msg::Mods(ModMsg::Uninstall)).is_empty());
    assert!(l.notice().unwrap().contains("plays with this mod"));
}

#[test]
fn mods_are_shown_by_topic() {
    let (mut l, _) = ready("Me");
    l.update(Msg::Tab(Tab::Mods));
    let about = |name: &str, topics: &[Topic]| {
        let (_, mut v) = published(&Identity::generate(), &a_mod(name, "1"), NOW);
        v.topics = topics.to_vec();
        v
    };
    let versions = vec![
        about("Tanks", &[Topic::Units, Topic::Sound]),
        about("Bells", &[Topic::Sound]),
        about("Plain", &[]),
    ];
    let fx = l.update(Msg::Mods(ModMsg::Everyone(true)));
    let token = catalog_of(&fx);
    l.update(Msg::Mods(ModMsg::Catalog {
        token,
        result: Ok((vec![], versions)),
    }));
    let names =
        |l: &Lobby| -> Vec<String> { l.mod_rows().into_iter().map(|r| r.label.name).collect() };
    assert_eq!(names(&l), ["Bells", "Plain", "Tanks"]);
    let chips = [
        ModFilter::All,
        ModFilter::Installed,
        ModFilter::Topic(Topic::Units),
        ModFilter::Topic(Topic::Sound),
    ];
    assert_eq!(l.mod_filters(), chips, "the topics in use");
    l.update(Msg::Mods(ModMsg::Page(1)));
    l.update(Msg::Mods(ModMsg::Show(ModFilter::Topic(Topic::Units))));
    assert_eq!(names(&l), ["Tanks"]);
    assert_eq!(l.mod_page(), 0, "another list starts at its first page");
    l.update(Msg::Mods(ModMsg::Show(ModFilter::Topic(Topic::Maps))));
    assert!(names(&l).is_empty());
    let maps = ModFilter::Topic(Topic::Maps);
    assert!(l.mod_filters().contains(&maps), "to see what is chosen");
    l.update(Msg::Mods(ModMsg::Show(ModFilter::All)));
    assert_eq!(names(&l).len(), 3);
    l.update(Msg::Mods(ModMsg::Search(" bEl".into())));
    assert_eq!(names(&l), ["Bells"]);
}

#[test]
fn a_mod_to_publish_takes_three_topics() {
    let (mut l, _) = ready("Me");
    l.update(Msg::Tab(Tab::Mods));
    l.update(Msg::Mods(ModMsg::OpenPublish));
    for t in [Topic::Sound, Topic::Units, Topic::Maps, Topic::Graphics] {
        l.update(Msg::Mods(ModMsg::PublishTopic(t, true)));
    }
    let topics = |l: &Lobby| l.publish_form().unwrap().topics.clone();
    assert_eq!(topics(&l), [Topic::Units, Topic::Maps, Topic::Sound]);
    l.update(Msg::Mods(ModMsg::PublishTopic(Topic::Maps, false)));
    let token = look_up(&mut l, LINK);
    l.update(link_read(token, linked("Keys")));
    assert_eq!(
        topics(&l),
        [Topic::Units, Topic::Sound],
        "a link doesn't replace what the player picked"
    );
}

#[test]
fn another_link_replaces_only_what_the_last_one_filled_in() {
    let (mut l, _) = ready("Me");
    l.update(Msg::Tab(Tab::Mods));
    l.update(Msg::Mods(ModMsg::OpenPublish));
    let undescribed = |name| LinkedMod {
        description: String::new(),
        ..linked(name)
    };
    let token = look_up(&mut l, LINK);
    l.update(link_read(token, undescribed("Keys")));
    l.update(Msg::Mods(ModMsg::PublishDescription("Mine".into())));
    let token = look_up(&mut l, LINK);
    assert!(!l.publish_form().unwrap().can_check(), "the link is new");
    let missing = LinkedMod {
        missing: vec!["main.lua".into()],
        ..undescribed("Cobs")
    };
    l.update(link_read(token, missing));
    let f = l.publish_form().unwrap();
    assert_eq!(
        (f.mod_id.as_str(), f.description.as_str()),
        ("cobs", "Mine")
    );
    assert!(!f.can_check(), "a file is missing");
    l.update(Msg::Mods(ModMsg::PublishByHand(true)));
    let f = l.publish_form().unwrap();
    assert!(f.can_check(), "the player may know where it is");
    assert_eq!(f.url, linked("").url.as_str());
    let token = look_up(&mut l, LINK);
    l.update(link_read(token, linked("Cobs")));
    let f = l.publish_form().unwrap();
    assert_eq!(f.description, "From mod.json", "it is the author's too");
}

#[test]
fn a_link_to_a_new_version_keeps_the_mods_id() {
    let (mut l, me) = ready("Me");
    let fx = l.update(Msg::Tab(Tab::Mods));
    let (mut list, mut v) = published(&Identity::generate(), &a_mod("Renamed Keys", "1"), NOW);
    (list.author, v.author) = (me, me);
    let (other_list, other) = published(&Identity::generate(), &a_mod("Cobs", "1"), NOW);
    l.update(Msg::Mods(ModMsg::OpenPublish));
    let token = look_up(&mut l, LINK);
    let undescribed = LinkedMod {
        description: String::new(),
        ..linked("Renamed Keys")
    };
    l.update(link_read(token, undescribed));
    assert_eq!(l.publish_form().unwrap().mod_id, "renamed-keys");
    l.update(Msg::Mods(ModMsg::Catalog {
        token: catalog_of(&fx),
        result: Ok((vec![list, other_list], vec![v.clone(), other])),
    }));
    let f = l.publish_form().unwrap();
    assert_eq!(f.mod_id, "keys", "the relays answered after the look-up");
    assert_eq!(f.description, "Keys for all");
    assert_eq!(l.publish_updates().unwrap().title, "Renamed Keys 1");

    let token = look_up(&mut l, LINK);
    l.update(link_read(token, linked("Cobs")));
    assert_eq!(l.publish_form().unwrap().mod_id, "cobs", "another's mod");
    let token = look_up(&mut l, LINK);
    l.update(link_read(token, linked("Keys é")));
    assert_eq!(l.publish_form().unwrap().mod_id, "keys-2", "keys is taken");
    assert!(l.publish_updates().is_none());

    let token = look_up(&mut l, LINK);
    l.update(Msg::Mods(ModMsg::LinkRead {
        token,
        result: Err("HTTP 403".into()),
    }));
    let f = l.publish_form().unwrap();
    assert!(f.linked.is_none() && !f.can_check(), "nothing old is left");
}

#[test]
fn publishing_a_version_number_again_warns() {
    let (mut l, me) = ready("Me");
    let fx = l.update(Msg::Tab(Tab::Mods));
    let (mut list, mut v) = published(&Identity::generate(), &a_mod("Keys", "2"), NOW);
    (list.author, v.author) = (me, me);
    l.update(Msg::Mods(ModMsg::Catalog {
        token: catalog_of(&fx),
        result: Ok((vec![list], vec![v.clone()])),
    }));
    l.update(Msg::Mods(ModMsg::OpenPublish));
    let token = look_up(&mut l, LINK);
    l.update(link_read(token, linked("Keys")));
    assert_eq!(
        l.publish_warning().unwrap(),
        "Warning: version 2 already published. Raise \"version\" in mod.json."
    );
    assert!(l.publish_form().unwrap().can_check(), "only a warning");

    l.update(Msg::Mods(ModMsg::PublishId("other".into())));
    assert!(l.publish_warning().is_none(), "another mod");
    l.update(Msg::Mods(ModMsg::PublishId("keys".into())));
    for (version, digest) in [("3", sha256(b"3")), ("2", v.digest)] {
        let token = look_up(&mut l, LINK);
        let next = LinkedMod {
            version: version.into(),
            digest,
            ..linked("Keys")
        };
        l.update(link_read(token, next));
        assert!(l.publish_warning().is_none(), "{version}");
    }

    l.update(Msg::Mods(ModMsg::PublishUrl(
        "https://mods.example/keys/mod.json".into(),
    )));
    assert!(l.publish_warning().is_none(), "not read yet");
    let token = match &l.update(Msg::Mods(ModMsg::Publish))[..] {
        [Effect::Mods(ModEffect::Run { token, .. })] => *token,
        other => panic!("{other:?}"),
    };
    let draft = ModDraft {
        mod_id: "keys".into(),
        digest: sha256(b"2"),
        size: 1,
        name: "Keys".into(),
        version: "2".into(),
        url: "https://mods.example/keys/mod.json".parse().unwrap(),
        sources: PartSources::default(),
        description: String::new(),
        readme: None,
        topics: Vec::new(),
    };
    let fx = l.update(Msg::Mods(ModMsg::Checked {
        token,
        result: Ok(Box::new(draft)),
    }));
    assert!(matches!(&fx[..], [Effect::Mods(ModEffect::Publish(_))]));
    l.update(Msg::Mods(ModMsg::Published(Ok(()))));
    assert_eq!(
        l.notice().unwrap(),
        "Mod published. Warning: version 2 already published. Raise \"version\" in mod.json."
    );

    let (_, mut newer) = published(&Identity::generate(), &a_mod("Newer Keys", "2"), NOW + 1);
    newer.author = me;
    let fx = l.update(Msg::Mods(ModMsg::Refresh));
    l.update(Msg::Mods(ModMsg::Catalog {
        token: catalog_of(&fx),
        result: Ok((vec![], vec![newer, v.clone()])),
    }));
    l.update(Msg::Mods(ModMsg::OpenPublish));
    let token = look_up(&mut l, LINK);
    let first = LinkedMod {
        digest: v.digest,
        ..linked("Keys")
    };
    l.update(link_read(token, first));
    assert!(l.publish_warning().is_some(), "back to the first of two");

    let fx = l.update(Msg::Mods(ModMsg::Published(Err("no answer".into()))));
    catalog_of(&fx);
    assert!(l.notice().unwrap().contains("no answer"));
}

#[test]
fn what_was_filled_in_goes_with_the_manifest_it_was_for() {
    let (mut l, me) = ready("Me");
    let fx = l.update(Msg::Tab(Tab::Mods));
    l.update(Msg::Mods(ModMsg::OpenPublish));
    let token = look_up(&mut l, LINK);
    l.update(link_read(token, linked("Keys")));
    l.update(Msg::Mods(ModMsg::PublishByHand(true)));
    l.update(Msg::Mods(ModMsg::PublishBase(
        "https://mods.example/".into(),
    )));
    assert!(l.update(Msg::Mods(ModMsg::Publish)).is_empty(), "a guess");

    let (mut list, _) = published(&Identity::generate(), &a_mod("Keys", "1"), NOW);
    (list.author, list.mod_id) = (me, "old-keys".into());
    l.update(Msg::Mods(ModMsg::Catalog {
        token: catalog_of(&fx),
        result: Ok((vec![list.clone()], vec![])),
    }));
    let f = l.publish_form().unwrap();
    assert_eq!(f.mod_id, "old-keys", "its version is lost, not its listing");
    assert_eq!(f.base, "https://mods.example/");
    assert_eq!(l.publish_updates().unwrap().title, "Keys");

    l.update(Msg::Mods(ModMsg::PublishDescription(String::new())));
    l.update(Msg::Mods(ModMsg::PublishId("k".into())));
    let fx = l.update(Msg::Mods(ModMsg::Refresh));
    l.update(Msg::Mods(ModMsg::Catalog {
        token: catalog_of(&fx),
        result: Ok((vec![list], vec![])),
    }));
    let f = l.publish_form().unwrap();
    assert_eq!((f.mod_id.as_str(), f.description.as_str()), ("k", ""));
    assert!(f.changes_id, "the field stays while it is typed in");

    let token = look_up(&mut l, LINK);
    l.update(link_read(token, linked("Keys")));
    let url = "https://mods.example/other/mod.json";
    l.update(Msg::Mods(ModMsg::PublishUrl(url.into())));
    let f = l.publish_form().unwrap();
    assert_eq!((f.mod_id.as_str(), f.description.as_str()), ("k", ""));
}

#[test]
fn btms_settings_are_read_checked_and_saved() {
    let (mut l, _) = ready("Me");
    assert_eq!(kinds(&l.update(Msg::Tab(Tab::Settings))), ["btm-settings"]);
    assert_eq!(l.btm_settings(), &BtmSettingsState::Loading);
    let schema = r#"{"schema": 1, "settings": [
        {"key": "size", "label": "Window size", "help": "", "type": "size", "default": "640x480",
         "min": "640x480", "max": "7680x4320", "choices": ["native"]},
        {"key": "fps", "label": "Show FPS", "help": "", "type": "bool", "default": false}]}"#;
    let settings = btm_config::parse_schema(schema).unwrap();
    l.update(Msg::BtmSettings(Ok(BtmSettings {
        path: "/cfg/btm-config.toml".into(),
        settings: settings.clone(),
        values: [("fps".to_string(), Value::Bool(true))].into(),
        in_file: ["fps".to_string()].into(),
    })));
    assert_eq!(l.btm_value(&settings[0]), Value::Text("640x480".into()));
    assert_eq!(l.btm_value(&settings[1]), Value::Bool(true));
    assert!(l.update(Msg::SaveBtmSettings).is_empty(), "nothing changed");
    l.update(Msg::BtmSetting("size".into(), Value::Text("10x10".into())));
    assert!(l.update(Msg::SaveBtmSettings).is_empty());
    assert!(l.notice().is_some());
    l.update(Msg::BtmSetting("size".into(), Value::Text("native".into())));
    match &l.update(Msg::SaveBtmSettings)[..] {
        [Effect::SaveBtmSettings(c)] => {
            assert_eq!(
                c,
                &[("size".to_string(), Some(Value::Text("native".into())))]
            );
        }
        other => panic!("{other:?}"),
    }
    l.update(Msg::BtmSetting("fps".into(), Value::Bool(false)));
    assert!(l.update(Msg::SaveBtmSettings).is_empty(), "one at a time");
    assert_eq!(
        kinds(&l.update(Msg::BtmSettingsSaved(Ok(())))),
        ["btm-settings", "shaders-off"]
    );
    assert_eq!(
        l.btm_value(&settings[1]),
        Value::Bool(false),
        "not saved yet"
    );
    l.update(Msg::Tab(Tab::Settings));
    assert!(l.has_btm_changes(), "the tab was open already");
    l.update(Msg::Tab(Tab::Games));
    l.update(Msg::Tab(Tab::Settings));
    assert!(!l.has_btm_changes());
}

#[test]
fn a_btm_setting_is_reset_to_its_default() {
    let (mut l, _) = ready("Me");
    l.update(Msg::Tab(Tab::Settings));
    let schema = r#"{"schema": 1, "settings": [
        {"key": "sound", "label": "Sound", "help": "", "type": "bool", "default": true},
        {"key": "fps", "label": "Show FPS", "help": "", "type": "bool", "default": false}]}"#;
    let settings = btm_config::parse_schema(schema).unwrap();
    l.update(Msg::BtmSettings(Ok(BtmSettings {
        path: "/cfg/btm-config.toml".into(),
        settings: settings.clone(),
        values: [("fps".to_string(), Value::Bool(true))].into(),
        in_file: ["fps".to_string()].into(),
    })));
    assert!(l.can_reset_btm("fps"));
    assert!(!l.can_reset_btm("sound"), "it has its default");

    l.update(Msg::BtmSetting("sound".into(), Value::Bool(false)));
    assert!(l.can_reset_btm("sound"));
    l.update(Msg::ResetBtmSetting("sound".into()));
    assert!(!l.has_btm_changes(), "the file never had it");

    l.update(Msg::ResetBtmSetting("fps".into()));
    assert_eq!(l.btm_value(&settings[1]), Value::Bool(false));
    assert!(!l.can_reset_btm("fps"));
    match &l.update(Msg::SaveBtmSettings)[..] {
        [Effect::SaveBtmSettings(c)] => assert_eq!(c, &[("fps".to_string(), None)]),
        other => panic!("{other:?}"),
    }
    l.update(Msg::BtmSettingsSaved(Ok(())));
    assert!(!l.has_btm_changes());

    l.update(Msg::BtmSetting("sound".into(), Value::Bool(false)));
    l.update(Msg::SaveBtmSettings);
    l.update(Msg::ResetBtmSetting("sound".into()));
    l.update(Msg::BtmSettingsSaved(Ok(())));
    assert!(l.has_btm_changes(), "the save put it in the file");
    l.update(Msg::SaveBtmSettings);
    l.update(Msg::BtmSettingsSaved(Ok(())));

    l.update(Msg::BtmSetting("sound".into(), Value::Bool(false)));
    l.update(Msg::SaveBtmSettings);
    l.update(Msg::BtmSettingsSaved(Ok(())));
    assert_eq!(l.btm_value(&settings[0]), Value::Bool(false));
    assert!(l.can_reset_btm("sound"), "before btm is asked again");
}

#[test]
fn the_settings_page_downloads_the_newest_btm() {
    let (mut l, _) = bare("Me");
    assert!(
        l.update(Msg::Tab(Tab::Settings)).is_empty(),
        "GitHub isn't asked"
    );
    assert_eq!(l.btm_settings(), &BtmSettingsState::NoBtm);

    assert_eq!(kinds(&l.update(Msg::DownloadNewest)), ["releases"]);
    assert!(l.is_finding_newest());
    assert!(l.update(Msg::DownloadNewest).is_empty(), "already asking");
    l.update(Msg::Releases(Err("offline".into())));
    assert_eq!(l.notice(), Some("Could not list btm's releases: offline"));
    assert!(!l.is_finding_newest());

    l.update(Msg::DownloadNewest);
    let fx = l.update(releases(&["v0.2.0-rc.1", "v0.1.4"]));
    assert_eq!(l.download().unwrap().id, "v0.1.4", "no prerelease");
    let token = download_token(&fx);
    let fx = l.update(Msg::Downloaded {
        token,
        result: Ok(kept("v0.1.4")),
    });
    assert_eq!(kinds(&fx), ["builds", "btm-settings"]);
    assert_eq!(l.page(), Page::Settings);
    assert!(matches!(l.session(), Session::None));

    assert_eq!(
        kinds(&l.update(Msg::DownloadNewest)),
        ["releases"],
        "the list may be old"
    );
    assert!(l.update(releases(&["v0.1.4"])).is_empty());
    assert_eq!(l.notice(), Some("You have the newest btm already, v0.1.4."));
}

/// What the lobby gets when it looks for a newer btm by itself.
fn looked(ids: &[&str]) -> Msg {
    Msg::LookedForBtm(Ok(Arc::new(ids.iter().map(|id| release(id)).collect())))
}

fn newer(l: &Lobby) -> Option<(&str, &str)> {
    l.newer_btm().map(|(new, mine)| (new.id.as_str(), mine))
}

fn looks(l: &mut Lobby, at: u64) -> bool {
    kinds(&l.update(Msg::Tick(at))).contains(&"look-for-btm")
}

#[test]
fn a_newer_btm_is_told_of_and_downloaded_when_asked() {
    let (mut l, _) = ready("Me");
    l.update(Msg::Focused(false));
    assert!(looks(&mut l, NOW + 1));
    assert!(!looks(&mut l, NOW + 2), "asked already");
    assert!(l.update(looked(&[RELEASE])).is_empty());
    assert_eq!(newer(&l), None);

    assert!(looks(&mut l, NOW + 2 + 60 * 60));
    let Msg::LookedForBtm(Ok(list)) = looked(&["v0.1.5", RELEASE]) else {
        unreachable!()
    };
    let mut early = (*list).clone();
    early[0].asset = None;
    let fx = l.update(Msg::LookedForBtm(Ok(Arc::new(early))));
    assert!(fx.is_empty(), "nothing for this computer yet");
    assert_eq!(newer(&l), None);
    let fx = l.update(looked(&["v0.1.5", RELEASE]));
    assert_eq!(notes(&fx), ["btm v0.1.5 is out"]);
    assert_eq!(newer(&l), Some(("v0.1.5", RELEASE)));
    let fx = l.update(looked(&["v0.1.5", RELEASE]));
    assert!(fx.is_empty(), "told once, and nothing is downloaded");

    assert_eq!(
        kinds(&l.update(Msg::DownloadBtm("v0.1.5".into()))),
        ["releases"]
    );
    let token = download_token(&l.update(releases(&["v0.1.5", RELEASE])));
    l.update(Msg::DownloadBtm("v0.1.5".into()));
    assert_eq!(l.notice(), Some("Another btm is downloading."));
    l.update(Msg::Downloaded {
        token,
        result: Ok(kept("v0.1.5")),
    });
    assert_eq!(newer(&l), None);
}

#[test]
fn a_newer_btm_is_told_of_whoever_heard_of_it_first() {
    // the host form's list had it before its archive was there
    let (mut l, _) = ready("Me");
    let mut early = vec![release("v0.1.5"), release(RELEASE)];
    early[0].asset = None;
    l.update(Msg::OpenHostForm);
    l.update(Msg::Releases(Ok(Arc::new(early))));
    l.update(Msg::CloseHostForm);
    l.update(Msg::Focused(false));
    let fx = l.update(looked(&["v0.1.5", RELEASE]));
    assert_eq!(notes(&fx), ["btm v0.1.5 is out"]);
    l.update(Msg::DownloadBtm("v0.1.5".into()));
    download_token(&l.update(releases(&["v0.1.5", RELEASE])));

    // the player's own request finds it
    let (mut l, _) = ready("Me");
    l.update(looked(&[RELEASE]));
    l.update(Msg::Focused(false));
    l.update(Msg::RefreshReleases);
    let fx = l.update(releases(&["v0.1.5", RELEASE]));
    assert_eq!(notes(&fx), ["btm v0.1.5 is out"]);

    // it was a prerelease first
    let (mut l, _) = ready("Me");
    l.update(Msg::Focused(false));
    let mut first = vec![release("v0.1.5"), release(RELEASE)];
    first[0].prerelease = true;
    l.update(Msg::LookedForBtm(Ok(Arc::new(first))));
    let fx = l.update(looked(&["v0.1.5", RELEASE]));
    assert_eq!(notes(&fx), ["btm v0.1.5 is out"]);
}

#[test]
fn a_fix_of_an_older_btm_is_not_news() {
    let (mut l, _) = bare("Me");
    l.update(Msg::Builds(vec![kept("v0.1.5")]));
    let mut list = vec![release("v0.1.4"), release("v0.1.5")];
    list[0].published = "2026-12-24T10:00:00Z".into();
    l.update(Msg::LookedForBtm(Ok(Arc::new(list))));
    assert_eq!(newer(&l), None);
}

#[test]
fn a_btm_that_was_out_at_the_start_shows_only_in_the_window() {
    let (mut l, _) = ready("Me");
    l.update(Msg::Focused(false));
    assert!(l.update(looked(&["v0.1.5", RELEASE])).is_empty());
    assert_eq!(newer(&l), Some(("v0.1.5", RELEASE)));
}

#[test]
fn a_newer_btm_is_one_the_lobby_would_pick() {
    let (mut l, _) = ready("Me");
    l.update(looked(&["v0.2.0-rc.1", RELEASE]));
    assert_eq!(newer(&l), None, "a prerelease");
    l.update(Msg::ShowPrereleases(true));
    assert_eq!(newer(&l), Some(("v0.2.0-rc.1", RELEASE)));
    l.update(Msg::ShowPrereleases(false));

    l.update(Msg::Builds(vec![kept("v0.2.0-rc.1")]));
    l.update(looked(&["v0.2.0-rc.1", RELEASE]));
    assert_eq!(newer(&l), None, "older than the one kept");
}

#[test]
fn the_look_for_a_newer_btm_disturbs_nobody_and_can_be_turned_off() {
    let (mut l, _) = bare("Me");
    assert!(!looks(&mut l, NOW + 1), "no btm is kept");
    l.update(Msg::Builds(vec![kept(RELEASE)]));
    l.update(Msg::OpenHostForm);
    l.update(releases(&[RELEASE]));
    assert!(!looks(&mut l, NOW + 2), "the form has just asked");
    assert!(looks(&mut l, NOW + 2 * 60 * 60));
    l.update(looked(&["v0.1.5", RELEASE]));
    assert_eq!(
        l.host_form().unwrap().btm,
        Some(BtmChoice::Release(RELEASE.into())),
        "the form stays as it is"
    );

    assert!(looks(&mut l, NOW + 4 * 60 * 60));
    l.update(Msg::LookedForBtm(Err("offline".into())));
    assert_eq!(l.notice(), None);
    assert_eq!(newer(&l), Some(("v0.1.5", RELEASE)), "still known");
    assert!(!looks(&mut l, NOW + 4 * 60 * 60 + 60));
    assert!(looks(&mut l, NOW + 4 * 60 * 60 + 10 * 60));

    let fx = l.update(Msg::LookForBtm(false));
    assert!(matches!(&fx[..], [Effect::SaveSettings(s)] if !s.check_btm));
    assert_eq!(newer(&l), None);
    assert!(!looks(&mut l, NOW + 9 * 60 * 60));
}

#[test]
fn a_kept_prerelease_is_picked_only_when_prereleases_are_shown() {
    let manual = "btm-playtest-60f3d68";
    let (mut l, _) = bare("Me");
    l.update(Msg::Builds(vec![kept(manual)]));
    l.update(Msg::DownloadNewest);
    l.update(releases(&[manual, "v0.1.5"]));
    assert_eq!(l.release_options()[0].id, manual, "still offered");
    assert_eq!(l.download().unwrap().id, "v0.1.5");

    for (shown, pick) in [(false, "v0.1.5"), (true, manual)] {
        let (mut l, _) = bare("Me");
        l.update(Msg::ShowPrereleases(shown));
        l.update(Msg::OpenHostForm);
        l.update(releases(&[manual, "v0.1.5"]));
        l.update(Msg::Builds(vec![kept(manual)]));
        assert_eq!(
            l.host_form().unwrap().btm,
            Some(BtmChoice::Release(pick.into()))
        );
    }
}

#[test]
fn hosting_goes_before_a_newest_btm_still_looked_up() {
    let (mut l, _) = ready("Me");
    l.update(Msg::Tab(Tab::Settings));
    l.update(Msg::DownloadNewest);
    l.update(Msg::Tab(Tab::Games));
    l.update(Msg::OpenHostForm);
    assert_eq!(
        kinds(&l.update(Msg::CreateRoom)),
        ["open", "own-colours", "match-flags"]
    );
    l.update(Msg::Leave);
    assert!(l.update(releases(&["v0.1.5", RELEASE])).is_empty());
    assert!(l.download().is_none());
}

#[test]
fn a_newest_btm_downloading_gives_way_to_a_game() {
    let downloading = |l: &mut Lobby| {
        l.update(Msg::DownloadNewest);
        let token = download_token(&l.update(releases(&["v0.1.5", RELEASE])));
        l.update(Msg::OpenHostForm);
        l.update(releases(&["v0.1.5", RELEASE]));
        token
    };
    let (mut l, _) = ready("Me");
    let token = downloading(&mut l);
    l.update(Msg::HostBtm(BtmChoice::Release(RELEASE.into())));
    assert_eq!(
        kinds(&l.update(Msg::CreateRoom)),
        ["open", "own-colours", "match-flags"],
        "on a kept one"
    );
    l.update(Msg::Downloaded {
        token,
        result: Ok(kept("v0.1.5")),
    });
    assert_eq!(l.installed().len(), 2);
    assert_eq!(l.page(), Page::Room);

    let (mut l, _) = ready("Me");
    let token = downloading(&mut l);
    l.update(Msg::HostBtm(BtmChoice::Release("v0.1.5".into())));
    assert!(l.update(Msg::CreateRoom).is_empty(), "it is coming already");
    assert!(l.host_downloading());
    let fx = l.update(Msg::Downloaded {
        token,
        result: Ok(kept("v0.1.5")),
    });
    assert_eq!(kinds(&fx), ["builds", "open", "own-colours", "match-flags"]);

    let (mut l, _) = bare("Me");
    let token = downloading(&mut l);
    l.update(Msg::HostBtm(BtmChoice::Release(RELEASE.into())));
    let other = download_token(&l.update(Msg::CreateRoom));
    assert_ne!(token, other);
    assert_eq!(l.download().unwrap().id, RELEASE);
}

#[test]
fn a_guest_says_again_that_it_has_the_mods_and_asks_a_silent_btm_again() {
    let (mut w, hk, gk) = seated();
    let keys = a_mod("Keys", "0.2");
    w.send(hk, scanned(&[&keys]));
    w.send(hk, Msg::Mods(ModMsg::Add(keys.digest)));
    w.send(gk, scanned(&[&keys]));
    w.send(
        gk,
        Msg::Mods(ModMsg::Support {
            program: BTM.into(),
            result: Err("no answer".into()),
        }),
    );
    w.take(&gk);
    w.send(gk, Msg::Tick(NOW + 100));
    assert!(kinds(&w.take(&gk)).contains(&"mod-support"));
    w.send(gk, plays_mods());
    takes_mods(&mut w, gk);
    assert!(guest_ready(&w, &gk));
    w.take(&gk);
    w.send(gk, Msg::Tick(NOW + 101));
    assert!(!kinds(&w.take(&gk)).contains(&"send"));
    w.send(gk, Msg::Tick(NOW + 200));
    assert!(kinds(&w.take(&gk)).contains(&"send"));
}

#[test]
fn a_waiting_guest_already_looks_at_the_rooms_mods() {
    let (host, hk) = ready("Hostess");
    let (guest, gk) = ready("Guest");
    let mut w = World::new(vec![(host, hk), (guest, gk)]);
    let keys = a_mod("Keys", "0.2");
    w.send(hk, scanned(&[&keys]));
    w.send(hk, Msg::OpenHostForm);
    w.take(&hk);
    w.send(hk, Msg::Mods(ModMsg::Add(keys.digest)));
    assert_eq!(kinds(&w.take(&hk)), ["mod-find"], "who published it");
    w.send(hk, Msg::CreateRoom);
    let token = token_of(&w.take(&hk));
    let found = |token, port| Msg::Discovered {
        token,
        result: Ok(net(port)),
    };
    w.send(hk, found(token, 40000));
    let game = w.get(&gk).games()[0].game.clone();
    w.send(gk, Msg::Join { game, host: hk });
    let fx = w.take(&gk);
    assert_eq!(
        kinds(&fx),
        ["open", "mods", "shaders-off", "mod-find", "mod-support"]
    );
    w.send(gk, found(token_of(&fx), 50000));
    w.send(gk, scanned(&[&keys]));
    w.send(gk, plays_mods());
    takes_mods(&mut w, gk);
    assert!(!guest_ready(&w, &gk), "not before it has a seat");
    w.send(hk, Msg::AcceptRequest(gk));
    assert!(guest_ready(&w, &gk));
}

#[test]
fn mods_that_replace_the_same_module_are_reported() {
    let (mut w, hk, _) = seated();
    let replacing = |name: &str| {
        let json = format!(
            r#"{{"format": 1, "name": "{name}", "version": "1", "parts": [
                {{"kind": "module", "digest": "{}", "name": "t", "replaces": "targeting"}}]}}"#,
            sha256(name.as_bytes())
        );
        InstalledMod {
            digest: sha256(json.as_bytes()),
            manifest: Arc::new(btm_lobby::manifest::read_checked(json.as_bytes()).unwrap()),
        }
    };
    let (a, b) = (replacing("A"), replacing("B"));
    w.send(hk, scanned(&[&a, &b]));
    w.send(hk, Msg::Mods(ModMsg::Add(a.digest)));
    w.send(hk, Msg::Mods(ModMsg::Add(b.digest)));
    w.send(hk, lists_mods(r#"["targeting"]"#));
    w.send(hk, scanned(&[&a, &b]));
    let why = w.get(&hk).room_mods_problem().unwrap();
    assert!(why.contains("A and B both replace"), "{why}");
    w.send(hk, plays_mods());
    let why = w.get(&hk).room_mods_problem().unwrap();
    assert!(why.contains("refuse A: it replaces"), "{why}");
}

fn asking(name: &str, more: &str) -> InstalledMod {
    let json = format!(r#"{{"format": 1, "name": "{name}", "version": "1", "parts": [], {more}}}"#);
    InstalledMod {
        digest: sha256(json.as_bytes()),
        manifest: Arc::new(btm_lobby::manifest::read_checked(json.as_bytes()).unwrap()),
    }
}

fn sets_to_check(fx: &[Effect]) -> Vec<ModSet> {
    let set = |e: &Effect| match e {
        Effect::Mods(ModEffect::CheckSet(p, s)) => {
            assert_eq!(*p, PathBuf::from(BTM));
            Some(s.clone())
        }
        _ => None,
    };
    fx.iter().filter_map(set).collect()
}

fn set_checked(set: &ModSet, result: SetAnswer) -> Msg {
    Msg::Mods(ModMsg::SetChecked {
        program: BTM.into(),
        set: set.clone(),
        result,
    })
}

#[test]
fn a_guest_is_ready_once_its_own_btm_takes_the_mods() {
    let (mut w, hk, gk) = seated();
    let (keys, cobs) = (a_mod("Keys", "0.2"), a_mod("Cobs", "1"));
    w.send(hk, scanned(&[&keys, &cobs]));
    w.send(hk, Msg::Mods(ModMsg::Add(keys.digest)));
    w.take(&gk);
    w.send(gk, plays_mods());
    assert!(
        sets_to_check(&w.take(&gk)).is_empty(),
        "the files come first"
    );
    w.send(gk, scanned(&[&keys, &cobs]));
    let first = sets_to_check(&w.take(&gk)).remove(0);
    assert_eq!(first.mods[0].digest, keys.digest.to_string());
    w.send(gk, scanned(&[&keys, &cobs]));
    assert!(sets_to_check(&w.take(&gk)).is_empty(), "asked once");
    assert!(!guest_ready(&w, &gk));

    // the host changes the mods while btm checks the earlier ones
    w.send(hk, Msg::Mods(ModMsg::Add(cobs.digest)));
    w.send(gk, scanned(&[&keys, &cobs]));
    assert!(sets_to_check(&w.take(&gk)).is_empty(), "one at a time");
    w.send(gk, set_checked(&first, Ok(Ok(()))));
    assert!(!guest_ready(&w, &gk), "an answer about other mods");
    let second = sets_to_check(&w.take(&gk)).remove(0);
    assert_eq!(second.mods.len(), 2);

    w.send(gk, set_checked(&second, Ok(Err("Cobs traps".into()))));
    let why = w.get(&gk).room_mods_problem().unwrap();
    assert!(why.contains("Cobs traps"), "{why}");
    assert!(!guest_ready(&w, &gk));

    w.send(hk, Msg::Mods(ModMsg::Remove(1)));
    w.send(gk, scanned(&[&keys, &cobs]));
    let third = sets_to_check(&w.take(&gk)).remove(0);
    w.send(gk, set_checked(&third, Err("no answer".into())));
    assert!(!guest_ready(&w, &gk));
    w.send(gk, Msg::Tick(NOW + 100));
    let again = sets_to_check(&w.take(&gk)).remove(0);
    w.send(gk, set_checked(&again, Ok(Ok(()))));
    assert_eq!(w.get(&gk).room_mods_problem(), None);
    assert!(guest_ready(&w, &gk));
}

#[test]
fn mods_btm_refused_are_checked_again_once_a_damaged_one_is_replaced() {
    let (mut w, hk, gk) = seated();
    let (keys, cobs) = (a_mod("Keys", "0.2"), a_mod("Cobs", "1"));
    w.send(hk, scanned(&[&keys, &cobs]));
    w.send(hk, Msg::Mods(ModMsg::Add(keys.digest)));
    w.send(hk, Msg::Mods(ModMsg::Add(cobs.digest)));
    w.send(gk, plays_mods());
    w.send(gk, scanned(&[&keys, &cobs]));
    let set = sets_to_check(&w.take(&gk)).remove(0);

    w.send(
        gk,
        set_checked(&set, Ok(Err("a part doesn't match".into()))),
    );
    assert!(kinds(&w.take(&gk)).contains(&"mods"), "read the store");
    // a scan that finds nothing amiss leaves the refusal, and doesn't ask btm again
    w.send(gk, scanned(&[&keys, &cobs]));
    assert!(sets_to_check(&w.take(&gk)).is_empty());
    let why = w.get(&gk).room_mods_problem().unwrap();
    assert!(why.contains("doesn't match"), "{why}");

    w.send(gk, scanned(&[&keys]));
    assert!(w.get(&gk).can_download_mods(), "the damaged one is offered");
    w.send(gk, scanned(&[&keys, &cobs]));
    let again = sets_to_check(&w.take(&gk)).remove(0);
    assert_eq!(again, set);
    w.send(gk, set_checked(&again, Ok(Ok(()))));
    assert_eq!(w.get(&gk).room_mods_problem(), None);
    assert!(guest_ready(&w, &gk));
}

#[test]
fn a_mod_is_judged_by_the_rooms_btm() {
    let (mut w, hk, _) = seated();
    let later = asking("Later", r#""requires": {"client_lua": 1}"#);
    w.send(hk, scanned(&[&later]));
    w.send(hk, Msg::Mods(ModMsg::Add(later.digest)));
    w.send(hk, scanned(&[&later]));
    w.send(hk, plays_mods());
    let why = w.get(&hk).room_mods_problem().unwrap();
    assert!(
        why.contains("Later") && why.contains("no client_lua"),
        "{why}"
    );
    assert!(sets_to_check(&w.take(&hk)).is_empty());
}

#[test]
fn a_release_that_would_refuse_the_mods_is_not_downloaded() {
    let (mut l, _) = ready("Hostess");
    let later = asking("Later", r#""requires": {"hooks": 2}"#);
    l.update(scanned(&[&later]));
    l.update(Msg::OpenHostForm);
    let mut old = release("v0.1.5");
    old.mods = old.asset.clone();
    let list = Arc::new(vec![old, release("v0.1.6"), release(RELEASE)]);
    l.update(Msg::Releases(Ok(list.clone())));
    let pick = |id: &str| Msg::HostBtm(BtmChoice::Release(id.into()));
    assert!(
        l.update(pick("v0.1.5")).is_empty(),
        "no mods to judge by it"
    );
    let fx = l.update(Msg::Mods(ModMsg::Add(later.digest)));
    assert_eq!(kinds(&fx), ["mod-find", "release-mods"]);
    let json = r#"{"schema": 1, "format": 1, "requires": {"hooks": 1}, "options": {}, "keys": ["format", "name", "version", "parts", "requires", "settings"], "imports": [], "hooks": [], "replaces": []}"#;
    l.update(Msg::Mods(ModMsg::ReleaseMods {
        id: "v0.1.5".into(),
        result: Interfaces::parse(json),
    }));
    let why = l.form_mods_refusal().unwrap();
    assert!(
        why.contains("v0.1.5") && why.contains("hooks version 2"),
        "{why}"
    );
    l.update(Msg::CreateRoom);
    assert!(!l.host_downloading());
    l.update(Msg::RefreshReleases);
    assert!(l.form_mods_refusal().is_some(), "known without the list");
    l.update(Msg::CreateRoom);
    assert!(!l.host_downloading());
    l.update(Msg::Releases(Ok(list)));

    assert!(l.update(pick("v0.1.6")).is_empty(), "it doesn't say");
    assert_eq!(l.form_mods_refusal(), None);
    assert!(l.update(pick("v0.1.5")).is_empty(), "asked once");
    l.update(Msg::Mods(ModMsg::Remove(0)));
    assert_eq!(l.form_mods_refusal(), None);
    l.update(Msg::CreateRoom);
    assert!(l.host_downloading());
}

#[test]
fn a_download_waits_for_what_the_release_says_of_the_mods() {
    let answers = [(r#"{"hooks": 2}"#, true), (r#"{"hooks": 1}"#, false)];
    for (requires, starts) in answers {
        let (mut l, _) = ready("Hostess");
        let later = asking("Later", r#""requires": {"hooks": 2}"#);
        l.update(scanned(&[&later]));
        l.update(Msg::OpenHostForm);
        l.update(Msg::Mods(ModMsg::Add(later.digest)));
        let mut r = release("v0.1.5");
        r.mods = r.asset.clone();
        l.update(Msg::HostBtm(BtmChoice::Release("v0.1.5".into())));
        let fx = l.update(Msg::Releases(Ok(Arc::new(vec![r]))));
        assert_eq!(kinds(&fx), ["release-mods"]);
        assert!(
            l.update(Msg::CreateRoom).is_empty(),
            "not before the answer"
        );
        assert!(l.host_downloading());
        let json = format!(
            r#"{{"schema": 1, "format": 1, "requires": {requires}, "options": {{}}, "keys": ["format", "name", "version", "parts", "requires"], "imports": [], "hooks": [], "replaces": []}}"#
        );
        let fx = l.update(Msg::Mods(ModMsg::ReleaseMods {
            id: "v0.1.5".into(),
            result: Interfaces::parse(&json),
        }));
        let started = fx.iter().any(|e| matches!(e, Effect::Download { .. }));
        assert_eq!(started, starts);
        assert_eq!(l.host_downloading(), starts);
    }
}

#[test]
fn a_release_the_lobby_picks_is_asked_about_the_mods_too() {
    let (mut l, _) = ready("Hostess");
    let keys = a_mod("Keys", "0.2");
    l.update(scanned(&[&keys]));
    l.update(Msg::Builds(Vec::new()));
    l.update(Msg::ShowPrereleases(true));
    l.update(Msg::OpenHostForm);
    l.update(Msg::Mods(ModMsg::Add(keys.digest)));
    let mut stable = release("v0.1.5");
    stable.mods = stable.asset.clone();
    let early = release("v0.2.0-rc.1");
    l.update(Msg::HostBtm(BtmChoice::Release(early.id.clone())));
    l.update(Msg::Releases(Ok(Arc::new(vec![early, stable]))));
    let fx = l.update(Msg::ShowPrereleases(false));
    assert!(kinds(&fx).contains(&"release-mods"));
}

#[test]
fn btms_settings_can_be_changed_from_a_room() {
    let (mut w, hk, gk) = seated();
    for pk in [hk, gk] {
        assert_eq!(
            w.get(&pk).tabs(),
            [Tab::Room, Tab::Mods, Tab::Messages, Tab::Settings]
        );
        w.send(pk, Msg::Tab(Tab::Games));
        assert_eq!(w.get(&pk).page(), Page::Room, "the room can't be left so");
        w.send(pk, Msg::Tab(Tab::Settings));
        assert_eq!(w.get(&pk).page(), Page::Settings);
        assert!(matches!(
            &w.take(&pk)[..],
            [Effect::ReadBtmSettings(p)] if p == &PathBuf::from(BTM)
        ));
        w.send(pk, Msg::FormRelays("ws://127.0.0.1:1".into()));
        w.send(pk, Msg::SaveSettings);
        assert!(w.take(&pk).is_empty(), "the room needs its relays");
    }
    w.send(gk, Msg::Tab(Tab::Room));
    assert_eq!(w.get(&gk).page(), Page::Room);

    // the room goes on meanwhile, and a start shows the match
    w.send(gk, Msg::ChatInput("hi".into()));
    w.send(gk, Msg::SendChat);
    assert!(w.get(&hk).chat().iter().any(|c| c.text == "hi"));
    w.send(gk, Msg::Tab(Tab::Settings));
    w.send(hk, Msg::Tab(Tab::Room));
    w.send(hk, Msg::Start);
    w.send(hk, Msg::BtmStarted(Ok(())));
    assert_eq!(w.get(&gk).page(), Page::Match);
    assert!(w.get(&gk).tabs().is_empty());
}

#[test]
fn a_room_that_ends_leaves_the_settings_page_open() {
    let (mut w, hk, gk) = seated();
    w.send(gk, Msg::Tab(Tab::Settings));
    w.send(hk, Msg::Kick(gk));
    assert!(matches!(w.get(&gk).session(), Session::None));
    assert_eq!(w.get(&gk).page(), Page::Settings);
    assert!(w.get(&gk).tabs().contains(&Tab::Games));
    assert!(w.get(&gk).notice().is_some());
}

fn single_launch(fx: &[Effect]) -> &lobby_net::SingleLaunch {
    fx.iter()
        .find_map(|e| match e {
            Effect::StartSingle(l) => Some(l),
            _ => None,
        })
        .expect("a StartSingle")
}

fn ended(outcome: Outcome, code: Option<i32>) -> Msg {
    Msg::BtmEnded(Ok(Ended {
        outcome,
        code,
        lockstep: None,
        log: None,
        rejoin: None,
    }))
}

#[test]
fn single_player_needs_no_relay_and_goes_back_to_its_form() {
    let (mut l, _) = ready("Solo");
    l.update(Msg::Connected(Err("no relay".into())));
    assert!(!l.can_host());
    assert_eq!(
        kinds(&l.update(Msg::OpenSinglePlayer)),
        ["releases", "mods", "shaders-off"]
    );
    let m = asking(
        "Snow",
        r#""settings": [{"name": "deep", "type": "bool", "default": false}, {"name": "tracks", "type": "bool", "default": true, "scope": "client"}]"#,
    );
    l.update(scanned(&[&m]));
    l.update(Msg::Mods(ModMsg::Add(m.digest)));
    l.update(Msg::Mods(ModMsg::Set(0, "deep".into(), "1".into())));

    l.update(Msg::Mods(ModMsg::Set(0, "tracks".into(), "0".into())));
    let fx = l.update(Msg::PlaySingle);
    assert_eq!(kinds(&fx), ["start-single"]);
    let launch = single_launch(&fx);
    assert_eq!(launch.btm, PathBuf::from(BTM));
    assert_eq!(launch.game_dir, PathBuf::from("/games/ta"));
    assert_eq!(launch.mods.mods.len(), 1);
    assert_eq!(launch.mods.mods[0].digest, m.digest.to_string());
    assert_eq!(
        launch.mods.mods[0].settings,
        [("deep".to_string(), "1".to_string())]
    );
    assert_eq!(
        launch.mods.mods[0].client_settings,
        [("tracks".to_string(), "0".to_string())]
    );
    assert_eq!(l.page(), Page::Match);
    assert!(l.is_playing_alone());
    assert!(l.update(Msg::PlaySingle).is_empty(), "one btm at a time");

    assert_eq!(kinds(&l.update(Msg::BtmStarted(Ok(())))), ["wait"]);
    let fx = l.update(ended(Outcome::Finished, Some(0)));
    assert_eq!(kinds(&fx), ["keep-recent"]);
    let played = &l.recent_mods()[0];
    assert_eq!((&played.title[..], &played.map[..]), ("", ""));
    assert_eq!(played.mods, l.host_form().unwrap().mods, "tracks included");
    assert_eq!(l.page(), Page::Games);
    assert_eq!(l.outcome(), None);
    assert!(!l.is_playing_alone());
    assert_eq!(l.host_form().unwrap().mods.len(), 1);
    assert!(l.can_play_single());

    l.update(Msg::CloseHostForm);
    l.update(Msg::Connected(Ok(2)));
    l.update(Msg::OpenHostForm);
    l.update(Msg::Mods(ModMsg::Add(m.digest)));
    let row = &l.room_mod_rows()[0];
    let tracks = &row.settings[1];
    assert!(!row.settings[0].own && tracks.own);
    assert_eq!(tracks.value, "0", "as in the last game");
    assert!(l.room_mods().unwrap()[0].settings.is_empty());

    // back to playing alone, with what was picked for a room
    let fx = l.update(Msg::Mods(ModMsg::Set(0, "tracks".into(), "1".into())));
    assert_eq!(kinds(&fx), ["save"]);
    l.update(Msg::CloseHostForm);
    l.update(Msg::OpenSinglePlayer);
    l.update(Msg::Mods(ModMsg::Add(m.digest)));
    assert_eq!(l.room_mod_rows()[0].settings[1].value, "1");
    l.update(Msg::Mods(ModMsg::Set(0, "tracks".into(), "0".into())));
    l.update(Msg::Mods(ModMsg::Remove(0)));
    l.update(Msg::Mods(ModMsg::Add(m.digest)));
    assert_eq!(l.room_mod_rows()[0].settings[1].value, "0");
    let list = l.room_mods().unwrap();
    assert!(list[0].settings.is_empty(), "the same list as a pack's");
    let fx = l.update(Msg::PlaySingle);
    let tracks = ("tracks".to_string(), "0".to_string());
    assert_eq!(single_launch(&fx).mods.mods[0].client_settings, [tracks]);
}

#[test]
fn a_mod_setting_put_back_to_its_default_outlasts_another_default() {
    let of = |default: bool| {
        asking(
            "Snow",
            &format!(
                r#""settings": [{{"name": "tracks", "type": "bool", "default": {default}, "scope": "client"}}, {{"name": "glare", "type": "int", "default": 4, "min": 0, "max": 99, "scope": "client"}}]"#
            ),
        )
    };
    let (off, on) = (of(false), of(true));
    let (mut l, _) = ready("Solo");
    l.update(scanned(&[&off, &on]));
    l.update(Msg::OpenSinglePlayer);
    l.update(Msg::Mods(ModMsg::Add(off.digest)));
    for v in ["1", "0"] {
        l.update(Msg::Mods(ModMsg::Set(0, "tracks".into(), v.into())));
    }
    l.update(Msg::Mods(ModMsg::Draft(0, "glare".into(), "55".into())));
    l.update(Msg::CloseHostForm);
    l.update(Msg::OpenHostForm);
    l.update(Msg::Mods(ModMsg::Add(off.digest)));
    let glare = &l.room_mod_rows()[0].settings[1];
    assert_eq!(glare.draft, None, "typed in a form that is closed");
    l.update(Msg::Mods(ModMsg::Remove(0)));
    l.update(Msg::Mods(ModMsg::Add(on.digest)));
    assert_eq!(l.room_mod_rows()[0].settings[0].value, "0");
}

#[test]
fn each_player_of_a_room_keeps_their_own_mod_settings() {
    let own = |more: &str| {
        asking(
            "Snow",
            &format!(
                r#""settings": [{{"name": "deep", "type": "bool", "default": false}}, {{"name": "tracks", "type": "bool", "default": true, "scope": "client"}}{more}]"#
            ),
        )
    };
    let snow = own("");
    let (mut w, hk, gk) = seated();
    w.send(hk, scanned(&[&snow]));
    w.send(hk, Msg::Mods(ModMsg::Add(snow.digest)));
    for pk in [hk, gk] {
        w.send(pk, plays_mods());
        w.send(pk, scanned(&[&snow]));
        takes_mods(&mut w, pk);
    }
    readies(&mut w, gk);
    w.take(&hk);
    w.take(&gk);

    w.send(gk, Msg::Mods(ModMsg::Set(0, "deep".into(), "1".into())));
    assert!(w.take(&gk).is_empty(), "that one is the host's");
    w.send(gk, Msg::Mods(ModMsg::Set(0, "tracks".into(), "0".into())));
    let kept = match &w.take(&gk)[..] {
        [Effect::SaveSettings(s)] => s.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(w.get(&gk).room_mod_rows()[0].settings[1].value, "0");
    assert_eq!(w.get(&hk).room_mod_rows()[0].settings[1].value, "1");
    assert!(w.get(&hk).room_mods().unwrap()[0].settings.is_empty());
    assert_eq!(w.get(&hk).check_start(), Ok(()), "nobody is asked again");

    w.send(hk, Msg::Start);
    let fx = w.take(&hk);
    let host = fx.iter().find_map(|e| match e {
        Effect::StartHost { launch, .. } => Some(&launch.mods.mods[0]),
        _ => None,
    });
    assert!(host.unwrap().client_settings.is_empty());
    w.send(hk, Msg::BtmStarted(Ok(())));
    let guest = match &w.take(&gk)[..] {
        [Effect::StartGuest { launch, .. }] => launch.mods.mods[0].clone(),
        other => panic!("{other:?}"),
    };
    assert!(guest.settings.is_empty());
    let tracks = ("tracks".to_string(), "0".to_string());
    assert_eq!(guest.client_settings, [tracks]);

    // the next start of the lobby, with a newer version of the mod
    let newer = own(r#", {"name": "dim", "type": "bool", "default": false}"#);
    let (mut l, _) = Lobby::new("/cfg".into(), kept, gk, NOW);
    l.update(scanned(&[&newer]));
    l.update(Msg::Connected(Ok(2)));
    l.update(Msg::OpenHostForm);
    l.update(Msg::Mods(ModMsg::Add(newer.digest)));
    let row = &l.room_mod_rows()[0];
    let tracks = row.settings.iter().find(|s| s.name == "tracks").unwrap();
    assert_eq!(tracks.value, "0");
}

#[test]
fn a_single_player_btm_that_fails_says_why() {
    let (mut l, _) = ready("Solo");
    l.update(Msg::OpenSinglePlayer);
    l.update(Msg::PlaySingle);
    l.update(Msg::BtmStarted(Err("it refuses these mods: no".into())));
    assert_eq!(l.page(), Page::Games);
    assert_eq!(
        l.notice(),
        Some("btm could not start: it refuses these mods: no")
    );

    l.update(Msg::PlaySingle);
    assert_eq!(l.notice(), None);
    l.update(Msg::BtmStarted(Ok(())));
    l.update(ended(Outcome::Error, Some(1)));
    assert_eq!(l.page(), Page::Outcome);
    assert_eq!(l.outcome().unwrap().code, Some(1));
    l.update(Msg::CloseOutcome);
    assert!(l.host_form().is_some_and(|f| f.single));
}

#[test]
fn stopping_a_single_player_btm_is_not_a_failure() {
    let (mut l, _) = ready("Solo");
    l.update(Msg::OpenSinglePlayer);
    l.update(Msg::PlaySingle);
    assert_eq!(kinds(&l.update(Msg::StopBtm)), ["kill"]);
    l.update(Msg::BtmStarted(Err("cancelled".into())));
    assert_eq!((l.page(), l.notice()), (Page::Games, None));

    l.update(Msg::PlaySingle);
    l.update(Msg::BtmStarted(Ok(())));
    l.update(Msg::StopBtm);
    l.update(ended(Outcome::Stopped, None));
    assert_eq!((l.page(), l.outcome()), (Page::Games, None));
}

#[test]
fn single_player_downloads_its_release_first() {
    let (mut l, _) = bare("Solo");
    l.update(Msg::OpenSinglePlayer);
    l.update(releases(&["v0.2.0"]));
    let fx = l.update(Msg::PlaySingle);
    let token = download_token(&fx);
    assert!(!l.can_play_single());
    let fx = l.update(Msg::Downloaded {
        token,
        result: Ok(kept("v0.2.0")),
    });
    assert_eq!(kinds(&fx), ["builds", "start-single"]);
    assert_eq!(single_launch(&fx).btm, kept("v0.2.0").program);
    assert!(matches!(l.session(), Session::None));
}

#[test]
fn single_player_opens_on_the_newest_btm_unless_the_player_picks_another() {
    let (mut l, _) = ready("Solo");
    l.update(Msg::Builds(vec![kept("v0.1.5"), kept(RELEASE)]));
    let pick = |l: &Lobby| l.host_form().unwrap().btm.clone();
    let of = |id: &str| Some(BtmChoice::Release(id.into()));
    l.update(Msg::OpenSinglePlayer);
    assert_eq!(pick(&l), of("v0.1.5"), "until GitHub has answered");
    l.update(releases(&["v0.2.0", "v0.1.5", RELEASE]));
    assert_eq!(pick(&l), of("v0.2.0"));

    l.update(Msg::HostBtm(BtmChoice::Release(RELEASE.into())));
    l.update(Msg::RefreshReleases);
    l.update(releases(&["v0.2.1", "v0.2.0", "v0.1.5", RELEASE]));
    assert_eq!(pick(&l), of(RELEASE), "what the player picked stays");
    l.update(Msg::PlaySingle);
    l.update(Msg::BtmStarted(Ok(())));
    l.update(ended(Outcome::Finished, Some(0)));
    assert_eq!(pick(&l), of(RELEASE), "to play again on");

    l.update(Msg::CloseHostForm);
    l.update(Msg::OpenSinglePlayer);
    assert_eq!(pick(&l), of("v0.2.1"), "a new form starts afresh");
}

/// A mod with a shader that is always on, or only with its switch `haze`, which has this default.
fn a_shader_mod(name: &str, haze: Option<bool>) -> InstalledMod {
    let when = haze.map_or("", |_| r#", "when": "haze""#);
    let json = format!(
        r#"{{"format": 1, "name": "{name}", "version": "1", "requires": {{"shaders": 1}},
            "parts": [{{"kind": "shader", "digest": "{}", "name": "a.wgsl"{when}}}],
            "settings": [{{"name": "haze", "type": "bool", "default": {}, "scope": "client"}}]}}"#,
        sha256(name.as_bytes()),
        haze.unwrap_or_default(),
    );
    InstalledMod {
        digest: sha256(json.as_bytes()),
        manifest: Arc::new(btm_lobby::manifest::read_checked(json.as_bytes()).unwrap()),
    }
}

#[test]
fn mods_with_shaders_have_the_lobby_ask_for_btms_shaders() {
    let (mut l, _) = ready("Solo");
    let slop = a_shader_mod("Slop", None);
    let fog = a_shader_mod("Fog", Some(false));
    let keys = a_mod("Keys", "0.2");
    l.update(scanned(&[&slop, &fog, &keys]));
    l.update(Msg::OpenSinglePlayer);
    l.update(Msg::Mods(ModMsg::Add(slop.digest)));
    assert_eq!(l.shader_warning(), None, "before btm's file is read");
    l.update(Msg::ShadersOff(vec!["gpu_renderer", "mod_shaders"]));
    let says = l.shader_warning().unwrap();
    assert!(says.starts_with("Slop won't look right"), "{says}");
    assert!(says.contains("turn on GPU renderer and Mod shaders in"));

    // a shader the player has switched off needs nothing
    l.update(Msg::Mods(ModMsg::Add(fog.digest)));
    l.update(Msg::Mods(ModMsg::Add(keys.digest)));
    assert_eq!(l.shader_warning().unwrap(), says);
    l.update(Msg::Mods(ModMsg::Set(1, "haze".into(), "1".into())));
    let both = l.shader_warning().unwrap();
    assert!(both.starts_with("Slop, Fog won't look right"), "{both}");

    l.update(Msg::ShadersOff(vec!["mod_shaders"]));
    let says = l.shader_warning().unwrap();
    assert!(says.contains("turn on Mod shaders in"), "{says}");
    let fx = l.update(Msg::TurnOnShaders);
    let on = ("mod_shaders".to_string(), Some(Value::Bool(true)));
    assert!(matches!(&fx[..], [Effect::SaveBtmSettings(c)] if *c == [on]));
    assert!(!l.can_turn_on_shaders());
    assert!(l.update(Msg::TurnOnShaders).is_empty(), "one at a time");
    l.update(Msg::BtmSettingsSaved(Err("read-only".into())));
    assert!(l.shader_warning().is_some() && l.can_turn_on_shaders());
    l.update(Msg::TurnOnShaders);
    let fx = l.update(Msg::BtmSettingsSaved(Ok(())));
    assert_eq!(kinds(&fx), ["btm-settings", "shaders-off"]);
    l.update(Msg::ShadersOff(Vec::new()));
    assert_eq!(l.shader_warning(), None);
    assert!(l.update(Msg::TurnOnShaders).is_empty());
}

#[test]
fn each_player_of_a_room_is_warned_of_their_own_shaders() {
    let (mut w, hk, gk) = seated();
    let slop = a_shader_mod("Slop", None);
    let haze = a_shader_mod("Haze", Some(true));
    let fog = a_shader_mod("Fog", Some(false));
    w.send(hk, scanned(&[&slop, &haze, &fog]));
    w.take(&gk);
    for m in [&slop, &haze, &fog] {
        w.send(hk, Msg::Mods(ModMsg::Add(m.digest)));
    }
    assert!(kinds(&w.take(&gk)).contains(&"shaders-off"));
    w.send(hk, Msg::ShadersOff(Vec::new()));
    w.send(gk, Msg::ShadersOff(vec!["gpu_renderer", "mod_shaders"]));
    assert_eq!(w.get(&gk).shader_warning(), None, "not installed yet");
    w.send(gk, scanned(&[&slop, &haze, &fog]));
    let says = w.get(&gk).shader_warning().unwrap();
    assert!(says.starts_with("Slop, Haze won't look right"), "{says}");
    assert_eq!(w.get(&hk).shader_warning(), None);
    for (at, on) in [(1, "0"), (2, "1")] {
        w.send(gk, Msg::Mods(ModMsg::Set(at, "haze".into(), on.into())));
    }
    let says = w.get(&gk).shader_warning().unwrap();
    assert!(says.starts_with("Slop, Fog won't look right"), "{says}");
}

#[test]
fn single_player_mods_may_be_too_large_to_send() {
    let (mut l, _) = ready("Solo");
    let settings: Vec<String> = (0..64)
        .map(|i| {
            format!(
                r#"{{"name": "s{i}_{}", "type": "bool", "default": true}}"#,
                "x".repeat(50)
            )
        })
        .collect();
    let more = format!(r#""settings": [{}]"#, settings.join(","));
    let mods: Vec<InstalledMod> = (0..5).map(|i| asking(&format!("M{i}"), &more)).collect();
    let fill = |l: &mut Lobby| {
        l.update(scanned(&mods.iter().collect::<Vec<_>>()));
        for (at, m) in mods.iter().enumerate() {
            l.update(Msg::Mods(ModMsg::Add(m.digest)));
            for s in &m.manifest.settings {
                l.update(Msg::Mods(ModMsg::Set(at, s.name.clone(), "0".into())));
            }
        }
    };
    l.update(Msg::OpenSinglePlayer);
    fill(&mut l);
    assert_eq!(l.notice(), None);
    let fx = l.update(Msg::PlaySingle);
    let set = &single_launch(&fx).mods.mods;
    assert!(set.iter().all(|m| m.settings.len() == 64));
    l.update(Msg::BtmStarted(Ok(())));
    l.update(ended(Outcome::Finished, Some(0)));
    l.update(Msg::CloseHostForm);
    l.update(Msg::OpenHostForm);
    fill(&mut l);
    assert!(l.notice().unwrap().contains("too large to send"));
}

#[test]
fn the_settings_page_asks_the_single_player_forms_btm() {
    let (mut l, _) = ready("Solo");
    l.update(Msg::Builds(vec![kept("v0.2.0"), kept(RELEASE)]));
    l.update(Msg::OpenSinglePlayer);
    l.update(Msg::HostBtm(BtmChoice::Release(RELEASE.into())));
    let fx = l.update(Msg::Tab(Tab::Settings));
    assert!(matches!(&fx[..], [Effect::ReadBtmSettings(p)] if p.as_path() == BTM));
    l.update(Msg::Tab(Tab::Games));
    assert!(l.host_form().is_some());
}

fn open_profile(pk: PublicKey) -> Msg {
    Msg::Profile(ProfileMsg::Open(pk))
}

const BACK: Msg = Msg::Profile(ProfileMsg::Back);

fn profile_token(l: &Lobby) -> u64 {
    l.profile().expect("an open profile").token
}

fn people(keys: &[PublicKey]) -> KeyList {
    KeyList {
        keys: keys.to_vec(),
        more: false,
    }
}

fn person_follows(token: u64, keys: &[PublicKey], names_me: bool) -> Msg {
    Msg::Profile(ProfileMsg::Follows {
        token,
        result: Ok(FollowList {
            people: people(keys),
            names_me,
        }),
    })
}

fn person_followers(token: u64, keys: &[PublicKey]) -> Msg {
    Msg::Profile(ProfileMsg::Followers {
        token,
        result: Ok(people(keys)),
    })
}

#[test]
fn a_profile_asks_the_relays_and_follows_from_there() {
    let (mut l, me) = ready("Me");
    let [ann, bob, cid] = [(); 3].map(|()| Identity::generate().public_key());
    l.update(Msg::Tab(Tab::Friends));
    l.update(Msg::FriendInput("npub1half".into()));
    assert_eq!(
        kinds(&l.update(open_profile(ann))),
        [
            "mods",
            "person-follows",
            "person-followers",
            "person-mods",
            "profiles",
            "users"
        ]
    );
    assert_eq!((l.page(), l.page_below()), (Page::Profile, Page::Friends));
    assert!(l.update(open_profile(ann)).is_empty(), "already open");
    let p = l.profile().unwrap();
    assert_eq!(p.follows, Loaded::Asking);
    assert_eq!(l.profile_follows_me(p), None);

    let token = p.token;
    let fx = l.update(person_follows(token, &[me, bob], true));
    assert!(
        matches!(&fx[..], [Effect::FetchProfiles(k), Effect::FetchFollowers] if k == &[bob]),
        "the player's own list of followers was out of date: {fx:?}"
    );
    assert_eq!(l.profile_follows_me(l.profile().unwrap()), Some(true));
    assert_eq!(l.profile_trust(l.profile().unwrap()), None);
    assert_eq!(
        kinds(&l.update(person_followers(token, &[cid]))),
        ["profiles"]
    );

    let fx = l.update(Msg::FollowBack(ann));
    assert!(matches!(fx[..], [Effect::Follow(pk)] if pk == ann));
    let shown = |l: &Lobby| match &l.profile().unwrap().followers {
        Loaded::Ready(list) => l.profile_followers(l.profile().unwrap(), list),
        other => panic!("{other:?}"),
    };
    assert_eq!(shown(&l), [cid]);
    l.update(Msg::Follows(Ok(vec![ann])));
    assert_eq!(shown(&l), [me, cid]);
    assert_eq!(
        l.profile_trust(l.profile().unwrap()),
        Some(Trust::Friend),
        "both ways"
    );

    let fx = l.update(Msg::Profile(ProfileMsg::CopyNpub));
    assert!(matches!(&fx[..], [Effect::Copy(t)] if *t == lobby_core::identity::npub(&ann)));
    assert!(l.update(BACK).is_empty());
    assert_eq!(l.page(), Page::Friends);
    assert_eq!(l.friend_input(), "npub1half");
    assert!(l.profile().is_none());
}

#[test]
fn answers_for_one_profile_do_not_show_on_another() {
    let (mut l, me) = ready("Me");
    let [ann, bob, cid] = [(); 3].map(|()| Identity::generate().public_key());
    l.update(open_profile(ann));
    let anns = profile_token(&l);
    assert_eq!(
        kinds(&l.update(open_profile(bob))),
        [
            "person-follows",
            "person-followers",
            "person-mods",
            "profiles",
        ]
    );
    l.update(person_follows(anns, &[cid], false));
    let p = l.profile().unwrap();
    assert_eq!((p.pubkey, &p.follows), (bob, &Loaded::Asking));
    let bobs = p.token;
    l.update(BACK);
    let p = l.profile().unwrap();
    assert_eq!(p.pubkey, ann);
    assert!(matches!(&p.follows, Loaded::Ready(f) if f.people.keys == [cid]));
    assert!(l.update(person_followers(bobs, &[cid])).is_empty(), "gone");

    l.update(Msg::Profile(ProfileMsg::Followers {
        token: anns,
        result: Err("no relay answered".into()),
    }));
    assert_eq!(
        l.profile().unwrap().followers,
        Loaded::Failed("no relay answered".into())
    );
    l.update(Msg::Profile(ProfileMsg::Reload));
    assert_eq!(l.profile().unwrap().followers, Loaded::Asking);
    assert_ne!(profile_token(&l), anns);
    l.update(BACK);
    assert_eq!(l.page(), Page::Games);

    assert_eq!(
        kinds(&l.update(open_profile(me))),
        ["mods", "person-follows", "person-followers", "person-mods"]
    );
    assert_eq!(l.person_label(&me), "Me");
    l.update(Msg::Tab(Tab::Friends));
    assert_eq!(l.page(), Page::Friends);
    assert!(l.update(BACK).is_empty());
    assert_eq!(l.page(), Page::Friends);
}

#[test]
fn a_profile_opened_in_a_room_leaves_the_room_as_it_is() {
    let (mut w, hk, gk) = seated();
    w.send(gk, Msg::ChatInput("half a sen".into()));
    w.take(&gk);
    w.send(gk, open_profile(hk));
    let g = w.get(&gk);
    assert_eq!((g.page(), g.page_below()), (Page::Profile, Page::Room));
    assert_eq!(
        g.tabs(),
        [Tab::Room, Tab::Mods, Tab::Messages, Tab::Settings]
    );
    assert_eq!(g.seats().len(), 3);
    assert!(!kinds(&w.take(&gk)).contains(&"close"));
    w.send(hk, Msg::ChatInput("hello".into()));
    w.send(hk, Msg::SendChat);
    w.send(gk, BACK);
    let g = w.get(&gk);
    assert_eq!(g.page(), Page::Room);
    assert_eq!(g.chat_input(), "half a sen");
    assert_eq!(g.chat().last().unwrap().text, "hello");

    w.send(gk, open_profile(hk));
    w.send(hk, Msg::Kick(gk));
    assert_eq!(w.get(&gk).page(), Page::Profile);
    assert!(w.get(&gk).tabs().contains(&Tab::Games));
    w.send(gk, BACK);
    assert_eq!(w.get(&gk).page(), Page::Games, "the room is gone");
}

#[test]
fn a_match_that_starts_closes_the_profile() {
    let (mut w, hk, gk) = seated();
    w.send(gk, open_profile(hk));
    w.send(hk, Msg::Start);
    w.send(hk, Msg::BtmStarted(Ok(())));
    assert_eq!(w.get(&gk).page(), Page::Match);
    assert!(w.get(&gk).profile().is_none());
    w.send(gk, open_profile(hk));
    assert_eq!(w.get(&gk).page(), Page::Match);
}

#[test]
fn a_profile_shows_and_installs_the_persons_mods() {
    let (mut l, _) = ready("Me");
    let (ann, bob) = (Identity::generate(), Identity::generate());
    let ak = ann.public_key();
    let keys = a_mod("Keys", "1");
    let (listing, version) = published(&ann, &keys, NOW);
    let (others, others_version) = published(&bob, &keys, NOW);
    l.update(Msg::Tab(Tab::Mods));
    l.update(open_profile(ak));
    let token = profile_token(&l);
    l.update(Msg::Profile(ProfileMsg::Mods {
        token,
        result: Ok((vec![listing, others], vec![version.clone(), others_version])),
    }));
    let rows = |l: &Lobby| match &l.profile().unwrap().mods {
        Loaded::Ready(m) => l.profile_mods(l.profile().unwrap(), m),
        other => panic!("{other:?}"),
    };
    let (shown, more) = rows(&l);
    assert_eq!(shown.len(), 1, "only this person's");
    assert!(!more && !shown[0].label.followed);
    assert_eq!(shown[0].offer, Offer::Install);
    assert!(l.mod_rows().is_empty(), "the mods page keeps its own list");

    let install = Msg::Mods(ModMsg::Install(keys.digest, Some(ak)));
    let look_up = match &l.update(install.clone())[..] {
        [Effect::Mods(ModEffect::LookUp { token, first, .. })] if first.values().eq([&ak]) => {
            *token
        }
        other => panic!("{other:?}"),
    };
    assert!(l.mod_prompt().is_some());
    l.update(open_profile(bob.public_key()));
    assert!(l.mod_prompt().is_none(), "an author's profile covers it");
    l.update(BACK);
    assert!(l.mod_prompt().is_some());
    l.update(Msg::Mods(ModMsg::LookedUp {
        token: look_up,
        result: Ok(vec![fetch_of(keys.digest, vec![version])]),
    }));
    l.update(Msg::Mods(ModMsg::Confirm));
    l.update(open_profile(bob.public_key()));
    assert!(l.update(install).is_empty());
    assert!(l.notice().unwrap().contains("still downloading"));
    l.update(Msg::Tab(Tab::Mods));
    assert!(l.mod_prompt().is_some(), "can still be cancelled");
    l.update(Msg::Mods(ModMsg::Fetched {
        token: look_up,
        digest: keys.digest,
        result: Ok(keys.clone()),
    }));
    assert!(l.mod_prompt().is_none());

    let versions = (0..=PROFILE_MODS_MAX)
        .map(|i| {
            let mut v = published(&ann, &a_mod(&format!("Mod {i}"), "1"), NOW).1;
            v.mod_id = None;
            v
        })
        .collect();
    l.update(open_profile(ak));
    let token = profile_token(&l);
    l.update(Msg::Profile(ProfileMsg::Mods {
        token,
        result: Ok((Vec::new(), versions)),
    }));
    let (shown, more) = rows(&l);
    assert_eq!((shown.len(), more), (PROFILE_MODS_MAX, true));
}

#[test]
fn a_follow_from_a_profile_over_the_mods_page_lists_mods_again() {
    let (mut l, _) = ready("Me");
    let ann = Identity::generate().public_key();
    l.update(Msg::Tab(Tab::Mods));
    l.update(open_profile(ann));
    l.update(Msg::Profiles(HashMap::from([(
        ann,
        Profile {
            pubkey: ann,
            name: Some("Ann".into()),
            picture: None,
        },
    )])));
    assert_eq!(l.person_label(&ann), "Ann");
    assert_eq!(
        kinds(&l.update(Msg::Follows(Ok(vec![ann])))),
        ["profiles", "mod-catalog"]
    );
}

#[test]
fn a_mod_installed_from_a_profile_outlives_the_room_below() {
    let (mut w, hk, gk) = seated();
    let host = Identity::generate();
    let keys = a_mod("Keys", "1");
    let (_, version) = published(&host, &keys, NOW);
    w.send(gk, open_profile(hk));
    w.take(&gk);
    w.send(gk, Msg::Mods(ModMsg::Install(keys.digest, Some(hk))));
    let token = match &w.take(&gk)[..] {
        [Effect::Mods(ModEffect::LookUp { token, .. })] => *token,
        other => panic!("{other:?}"),
    };
    w.send(
        gk,
        Msg::Mods(ModMsg::LookedUp {
            token,
            result: Ok(vec![fetch_of(keys.digest, vec![version])]),
        }),
    );
    w.send(gk, Msg::Mods(ModMsg::Confirm));
    w.send(hk, Msg::Leave);
    let g = w.get(&gk);
    assert!(matches!(g.session(), Session::None));
    assert!(g.mod_prompt().is_some());
    assert!(g.subscriptions().contains(&Sub::Mods(token)));
}

#[test]
fn the_players_own_profile_keeps_up_with_its_follows() {
    let (mut l, me) = ready("Me");
    let [ann, bob] = [(); 2].map(|()| Identity::generate().public_key());
    l.update(Msg::Follows(Ok(vec![ann])));
    l.update(open_profile(me));
    let token = profile_token(&l);
    l.update(person_follows(token, &[ann], false));
    l.update(open_profile(ann));
    assert_eq!(l.profiles().len(), 2);
    l.update(Msg::Follows(Ok(vec![bob])));
    l.update(BACK);
    let p = l.profile().unwrap();
    assert!(matches!(&p.follows, Loaded::Ready(f) if f.people.keys == [bob]));
}

const OWN: &str = "/home/me/.local/share/btm-lobby/app/btm-lobby";

fn copy(place: Place) -> Msg {
    Msg::Install(InstallMsg::Looked(Some(ThisCopy {
        version: "0.2.1".into(),
        updates: place == Place::Installed,
        place,
        program: OWN.into(),
    })))
}

fn update_token(fx: &[Effect]) -> u64 {
    match fx {
        [Effect::Install(InstallEffect::Update { token, .. })] => *token,
        _ => panic!("no update in {:?}", kinds(fx)),
    }
}

#[test]
fn a_copy_that_is_not_installed_can_be_and_never_asks_github() {
    let (mut l, _) = ready("Ann");
    let install = || Msg::Install(InstallMsg::Install);
    assert!(l.update(install()).is_empty(), "not looked at yet");
    assert!(
        l.update(copy(Place::Other(Some("0.3.0".into()))))
            .is_empty()
    );
    assert!(!l.can_install(), "a newer one is installed");
    assert!(l.update(copy(Place::NotInstalled)).is_empty());
    assert!(l.update(Msg::Install(InstallMsg::Check)).is_empty());
    assert_eq!(kinds(&l.update(install())), ["install"]);
    assert!(l.update(install()).is_empty(), "once at a time");
    l.update(Msg::Install(InstallMsg::Installed(Err("disk full".into()))));
    assert_eq!(l.install_state(), &InstallState::Failed("disk full".into()));
    assert!(!l.can_restart());
    assert_eq!(kinds(&l.update(install())), ["install"]);
    l.update(Msg::Install(InstallMsg::Installed(Ok(Report {
        path_line: Some("export".into()),
        ..Report::default()
    }))));
    let fx = l.update(Msg::Install(InstallMsg::CopyPathLine));
    assert!(matches!(&fx[..], [Effect::Copy(t)] if t == "export"));
    let fx = l.update(Msg::Install(InstallMsg::Restart));
    assert!(
        matches!(&fx[..], [Effect::Install(InstallEffect::Restart(p))] if p.as_os_str() == OWN)
    );
}

#[test]
fn an_installed_lobby_looks_once_and_updates_only_when_told() {
    let (mut l, _) = ready("Ann");
    assert_eq!(kinds(&l.update(copy(Place::Installed))), ["check-update"]);
    assert!(!l.can_install());
    for t in 1..600 {
        assert!(!kinds(&l.update(Msg::Tick(NOW + t))).contains(&"check-update"));
    }
    let found = l.update(Msg::Install(InstallMsg::Checked(Ok(Some(release(
        "v0.3.0",
    ))))));
    assert!(found.is_empty(), "nothing is downloaded by itself");
    assert!(l.update(Msg::Install(InstallMsg::Restart)).is_empty());

    let first = update_token(&l.update(Msg::Install(InstallMsg::Update)));
    assert!(l.subscriptions().contains(&Sub::Update(first)));
    l.update(Msg::Install(InstallMsg::CancelUpdate));
    assert!(!l.subscriptions().contains(&Sub::Update(first)));
    let token = update_token(&l.update(Msg::Install(InstallMsg::Update)));
    l.update(Msg::Install(InstallMsg::Updated {
        token: first,
        result: Err("cancelled".into()),
    }));
    l.update(Msg::Install(InstallMsg::Progress {
        token,
        received: 5,
        total: 9,
    }));
    assert!(matches!(
        l.update_state(),
        UpdateState::Downloading {
            received: 5,
            total: 9,
            ..
        }
    ));
    l.update(Msg::Install(InstallMsg::Updated {
        token,
        result: Err("bad digest".into()),
    }));
    assert!(matches!(l.update_state(), UpdateState::Offered(_, Some(e)) if e == "bad digest"));
    let token = update_token(&l.update(Msg::Install(InstallMsg::Update)));
    l.update(Msg::Install(InstallMsg::Updated {
        token,
        result: Ok("0.3.0".into()),
    }));
    assert_eq!(l.update_state(), &UpdateState::Ready("0.3.0".into()));
    assert_eq!(
        kinds(&l.update(Msg::Install(InstallMsg::Restart))),
        ["restart"]
    );
}

#[test]
fn the_look_for_updates_can_be_turned_off() {
    let (mut l, _) = ready("Ann");
    let fx = l.update(Msg::Install(InstallMsg::CheckAtStart(false)));
    assert!(matches!(&fx[..], [Effect::SaveSettings(s)] if !s.check_updates));
    assert!(l.update(copy(Place::Installed)).is_empty());
    assert_eq!(
        kinds(&l.update(Msg::Install(InstallMsg::Check))),
        ["check-update"],
        "only when asked"
    );
    l.update(Msg::Install(InstallMsg::Checked(Err("offline".into()))));
    assert_eq!(l.notice(), None, "a failed look disturbs nobody");
    assert!(l.can_check_update());
}

#[test]
fn the_lobby_does_not_restart_out_of_a_room() {
    let (mut l, _) = ready("Ann");
    l.update(copy(Place::Installed));
    l.update(Msg::Install(InstallMsg::Checked(Ok(Some(release(
        "v0.3.0",
    ))))));
    let token = update_token(&l.update(Msg::Install(InstallMsg::Update)));
    l.update(Msg::Install(InstallMsg::Updated {
        token,
        result: Ok("0.3.0".into()),
    }));
    l.update(Msg::OpenHostForm);
    l.update(Msg::CreateRoom);
    assert!(l.is_in_session());
    assert!(l.update(Msg::Install(InstallMsg::Restart)).is_empty());
    l.update(Msg::Leave);
    assert!(l.can_restart());

    let link = "https://github.com/ann/m/blob/main/mod.json";
    l.update(Msg::Mods(ModMsg::OpenPublish));
    l.update(Msg::Mods(ModMsg::PublishLink(link.into())));
    assert!(l.can_restart());
    l.update(Msg::Mods(ModMsg::ReadLink));
    assert!(!l.can_restart(), "nor while a mod is being published");
}

#[test]
fn updating_the_lobby_and_getting_the_newest_btm_go_side_by_side() {
    let (mut l, _) = bare("Ann");
    l.update(copy(Place::Installed));
    l.update(Msg::DownloadNewest);
    l.update(Msg::Install(InstallMsg::Checked(Ok(Some(release(
        "v0.3.0",
    ))))));
    assert!(l.is_finding_newest());
    let own = update_token(&l.update(Msg::Install(InstallMsg::Update)));
    let btm = download_token(&l.update(releases(&["v0.1.5"])));
    assert_ne!(own, btm);
    for sub in [Sub::Update(own), Sub::Download(btm)] {
        assert!(l.subscriptions().contains(&sub));
    }
    l.update(Msg::Install(InstallMsg::Progress {
        token: own,
        received: 5,
        total: 9,
    }));
    assert_eq!(l.download().unwrap().received, 0);

    l.update(Msg::CancelDownload);
    assert!(l.subscriptions().contains(&Sub::Update(own)));
    l.update(Msg::DownloadNewest);
    let btm = download_token(&l.update(releases(&["v0.1.5"])));
    l.update(Msg::Install(InstallMsg::CancelUpdate));
    assert!(l.subscriptions().contains(&Sub::Download(btm)));

    let own = update_token(&l.update(Msg::Install(InstallMsg::Update)));
    l.update(Msg::Install(InstallMsg::Updated {
        token: own,
        result: Ok("0.3.0".into()),
    }));
    assert!(!l.can_restart(), "it would cut the btm download off");
    l.update(Msg::Downloaded {
        token: btm,
        result: Ok(kept("v0.1.5")),
    });
    assert_eq!(l.installed().len(), 1);
    assert!(l.can_restart());
    l.update(Msg::DownloadNewest);
    assert!(!l.can_restart());
}

#[test]
fn the_banned_units_stay_in_the_store_under_a_profile() {
    let (mut w, hk, gk) = seated();
    w.send(hk, bans(BanMsg::Open));
    w.send(hk, bans(BanMsg::Ban("ARMLLT".into(), true)));
    w.send(hk, bans(BanMsg::Use));
    w.take(&gk);
    w.send(gk, open_profile(hk));
    assert_eq!(bans_kept(&w.take(&gk)), ["ARMLLT"]);
    w.send(gk, BACK);
    assert_eq!(w.get(&gk).page(), Page::Room);
}

#[test]
fn downloads_and_votes_are_told_apart_by_circle() {
    let (mut l, me) = ready("Me");
    let keys: Vec<PublicKey> = (0..5).map(|_| Identity::generate().public_key()).collect();
    let [friend, followed, known, stranger, _] = keys[..] else {
        panic!()
    };
    l.update(Msg::Follows(Ok(vec![friend, followed])));
    l.update(Msg::Followers(Ok(vec![friend])));
    let ann = Identity::generate();
    let author = ann.public_key();
    let fx = l.update(Msg::Tab(Tab::Mods));
    drop(fx);
    let fx = l.update(Msg::Mods(ModMsg::Everyone(true)));
    let (listing, version) = published(&ann, &a_mod("Keys", "1"), NOW);
    let bob = Identity::generate();
    let (popular, popular_version) = published(&bob, &a_mod("Zebra", "1"), NOW);
    let of = Subject::from(ModKey::from(&listing));
    let fx = l.update(Msg::Mods(ModMsg::Catalog {
        token: catalog_of(&fx),
        result: Ok((
            vec![listing, popular.clone()],
            vec![version, popular_version],
        )),
    }));
    let asked = fx.iter().find_map(|e| match e {
        Effect::Mods(ModEffect::Marks { mods, friends, .. }) => Some((mods.len(), friends.clone())),
        _ => None,
    });
    assert_eq!(asked, Some((2, vec![friend])));
    assert_eq!(l.tally(&of), None, "not known yet");

    let (up, down) = (Some(Vote::Up), Some(Vote::Down));
    let mark = |by, downloaded, vote| ModMark {
        created_at: NOW,
        downloaded,
        vote,
        ..ModMark::none(by, of.clone())
    };
    let zebra = Subject::from(ModKey::from(&popular));
    let mut marks = vec![
        mark(friend, true, up),
        mark(followed, true, down),
        mark(known, true, up),
        mark(stranger, true, up),
        mark(me, true, None),
        mark(author, true, up),
    ];
    let names =
        |l: &Lobby| -> Vec<String> { l.mod_rows().into_iter().map(|r| r.label.name).collect() };
    assert_eq!(names(&l), ["Keys", "Zebra"]);
    marks.extend((0..9).map(|_| ModMark {
        downloaded: true,
        ..ModMark::none(Identity::generate().public_key(), zebra.clone())
    }));
    l.update(Msg::Mods(ModMsg::Marks {
        mods: vec![of.clone(), zebra],
        known_to_friends: Some([known, me, author].into()),
        marks,
    }));
    let t = l.tally(&of).unwrap();
    assert_eq!((t.downloads.all, t.downloads.circle), (5, 3), "{t:?}");
    assert_eq!((t.up.all, t.up.circle), (3, 2), "{t:?}");
    assert_eq!((t.down.all, t.down.circle), (1, 1), "{t:?}");
    assert_eq!(t.vote, None);
    assert_eq!(names(&l), ["Zebra", "Keys"], "the most downloaded first");

    let fx = l.update(Msg::Mods(ModMsg::Vote(of.clone(), up)));
    let [Effect::Mods(ModEffect::Mark { change, .. })] = &fx[..] else {
        panic!("{fx:?}")
    };
    l.update(Msg::Mods(ModMsg::Marked(
        *change,
        Ok(ModMark {
            created_at: NOW + 1,
            ..mark(me, true, up)
        }),
    )));
    assert_eq!(l.tally(&of).unwrap().vote, up);
    // a relay that hasn't got it yet doesn't take it back
    l.update(Msg::Mods(ModMsg::Marks {
        mods: vec![of.clone()],
        known_to_friends: None,
        marks: vec![mark(me, true, None)],
    }));
    let t = l.tally(&of).unwrap();
    assert_eq!(t.vote, up);
    assert_eq!(t.downloads.all, 1);
    // nor does a vote on a mod the relays weren't asked about make a count of one
    let unasked = Subject {
        id: "unasked".into(),
        ..of
    };
    let own = ModMark {
        downloaded: true,
        ..ModMark::none(me, unasked.clone())
    };
    l.update(Msg::Mods(ModMsg::Marked(MarkChange::Downloaded, Ok(own))));
    assert_eq!(l.tally(&unasked), None);
    // the friends of a new friend belong to the circle
    let fx = l.update(Msg::Followers(Ok(vec![friend, followed])));
    assert!(kinds(&fx).contains(&"mod-marks"), "{fx:?}");
}

fn comment(of: &Subject, m: CommentMsg) -> Msg {
    Msg::Mods(ModMsg::Comment(of.clone(), m))
}

/// A comment on `of` by `by`, as the relays have it.
fn commented(of: &Subject, by: &Identity, text: &str, at: u64) -> ModComment {
    replied(of, None, by, text, at)
}

fn replied(
    of: &Subject,
    to: Option<&ModComment>,
    by: &Identity,
    text: &str,
    at: u64,
) -> ModComment {
    let event = ModComment::to_event(of, to, text, by.keys(), at.into()).unwrap();
    ModComment::from_event(&event).unwrap()
}

/// Has every relay answer with these comments and votes; gives what the comments asked for.
fn read_comments(
    l: &mut Lobby,
    of: &Subject,
    comments: Vec<ModComment>,
    votes: Vec<CommentVote>,
) -> Vec<Effect> {
    let list = CommentList {
        comments,
        more: false,
        complete: true,
    };
    let fx = l.update(comment(of, CommentMsg::Read(Ok(list))));
    let details = CommentDetails {
        votes,
        ..CommentDetails::default()
    };
    l.update(comment(of, CommentMsg::Details(details)));
    fx
}

/// What is said below each comment on a mod, as shown.
fn talks(l: &Lobby, of: &Subject) -> Vec<(Option<String>, Vec<String>)> {
    let all = l.talks(of).into_iter();
    all.map(|t| {
        let replies = t.replies.iter().map(|c| c.text.clone()).collect();
        (t.top.map(|c| c.text.clone()), replies)
    })
    .collect()
}

/// A lobby with the page of a mod by `author` open, and what opening it asked for.
fn on_a_mods_page(author: &Identity) -> (Lobby, PublicKey, Subject, Vec<Effect>) {
    let (mut l, me) = ready("Me");
    l.update(Msg::Tab(Tab::Mods));
    let fx = l.update(Msg::Mods(ModMsg::Everyone(true)));
    let (listing, version) = published(author, &a_mod("Keys", "1"), NOW);
    let of = Subject::from(ModKey::from(&listing));
    l.update(Msg::Mods(ModMsg::Catalog {
        token: catalog_of(&fx),
        result: Ok((vec![listing], vec![version])),
    }));
    let row = l.mod_rows().remove(0);
    let fx = l.update(Msg::Mods(ModMsg::Readme(ReadmeMsg::Open(Box::new(row)))));
    (l, me, of, fx)
}

#[test]
fn a_mods_page_shows_the_comments_of_people_the_player_knows_first() {
    let author = Identity::generate();
    let (mut l, me, of, fx) = on_a_mods_page(&author);
    assert_eq!(kinds(&fx), ["mod-comments"]);
    let texts = |l: &Lobby| -> Vec<String> {
        let all = l.talks(&of).into_iter();
        all.map(|t| t.top.unwrap().text.clone()).collect()
    };
    let (friend, stranger) = (Identity::generate(), Identity::generate());
    l.update(Msg::Follows(Ok(vec![friend.public_key()])));
    let comments = vec![
        commented(&of, &stranger, "newest", NOW),
        commented(&of, &friend, "friend", NOW - 9),
        commented(&of, &author, "author", NOW - 5),
        commented(&of, &stranger, "old", NOW - 7),
    ];
    let fx = read_comments(&mut l, &of, comments, Vec::new());
    assert_eq!(kinds(&fx), ["profiles", "users", "mod-comment-details"]);
    assert_eq!(texts(&l), ["author", "friend", "newest", "old"]);

    // what is known stays when the relays don't answer again
    let fx = l.update(comment(&of, CommentMsg::Reload));
    let [Effect::Mods(ModEffect::Comments { first, .. })] = &fx[..] else {
        panic!("{fx:?}")
    };
    assert_eq!(*first, [me, author.public_key(), friend.public_key()]);
    l.update(comment(&of, CommentMsg::Read(Err("no answer".into()))));
    assert_eq!(texts(&l).len(), 4);
    assert!(l.notice().is_some());
}

#[test]
fn comments_that_could_not_be_read_can_be_asked_for_again() {
    let (mut l, _, of, _) = on_a_mods_page(&Identity::generate());
    l.update(comment(&of, CommentMsg::Read(Err("no answer".into()))));
    let list = |l: &Lobby| l.thread(&of).unwrap().list.clone();
    assert_eq!(list(&l), Loaded::Failed("no answer".into()));
    let fx = l.update(comment(&of, CommentMsg::Reload));
    assert_eq!(kinds(&fx), ["mod-comments"]);
    assert_eq!(list(&l), Loaded::Asking);
}

#[test]
fn a_comment_is_posted_once_and_deleted_after_a_question() {
    let author = Identity::generate();
    let (mut l, _, of, _) = on_a_mods_page(&author);
    let draft = |l: &Lobby| l.thread(&of).unwrap().draft.clone();
    let read = |comments| {
        let list = CommentList {
            comments,
            more: false,
            complete: true,
        };
        comment(&of, CommentMsg::Read(Ok(list)))
    };
    l.update(read(Vec::new()));
    l.update(comment(&of, CommentMsg::Draft("  ".into())));
    assert!(!l.can_comment(&of));
    assert!(l.update(comment(&of, CommentMsg::Post)).is_empty());
    l.update(comment(&of, CommentMsg::Draft("é".repeat(COMMENT_MAX + 1))));
    assert_eq!(draft(&l).chars().count(), COMMENT_MAX);

    l.update(comment(&of, CommentMsg::Draft("Good".into())));
    let fx = l.update(comment(&of, CommentMsg::Post));
    assert_eq!(kinds(&fx), ["mod-comment"]);
    assert!(l.update(comment(&of, CommentMsg::Post)).is_empty(), "once");
    l.update(comment(&of, CommentMsg::Posted(Err("refused".into()))));
    assert_eq!(draft(&l), "Good", "kept to try again");

    l.update(comment(&of, CommentMsg::Post));
    l.update(comment(&of, CommentMsg::Draft("Good, and".into())));
    let c = commented(&of, &Identity::generate(), "Good", NOW);
    l.update(comment(&of, CommentMsg::Posted(Ok(c.clone()))));
    assert_eq!(draft(&l), "Good, and", "typed since");
    // whether or not the relay has passed it on
    for known in [Vec::new(), vec![c.clone()]] {
        l.update(read(known));
        assert_eq!(l.comments(&of), [&c]);
    }

    assert!(l.update(comment(&of, CommentMsg::Remove)).is_empty());
    l.update(comment(&of, CommentMsg::AskRemove(Some(c.id))));
    let fx = l.update(comment(&of, CommentMsg::Remove));
    assert_eq!(kinds(&fx), ["mod-comment-remove"]);
    l.update(comment(&of, CommentMsg::Removed(c.id, Ok(()))));
    l.update(read(vec![c]));
    assert!(l.comments(&of).is_empty(), "a relay may still have it");
}

#[test]
fn replies_are_shown_below_the_comment_they_come_from() {
    let author = Identity::generate();
    let (mut l, _, of, _) = on_a_mods_page(&author);
    let (ann, bob) = (Identity::generate(), Identity::generate());
    let top = commented(&of, &ann, "top", NOW - 9);
    let reply = replied(&of, Some(&top), &bob, "reply", NOW - 8);
    let deeper = replied(&of, Some(&reply), &author, "deeper", NOW - 7);
    let other = commented(&of, &bob, "other", NOW);
    let all = vec![deeper, other, reply.clone(), top.clone()];
    read_comments(&mut l, &of, all, Vec::new());
    let below = |top: Option<&str>, replies: &[&str]| {
        let replies = replies.iter().map(|s| s.to_string()).collect();
        (top.map(str::to_string), replies)
    };
    let others = below(Some("other"), &[]);
    let whole = below(Some("top"), &["reply", "deeper"]);
    assert_eq!(
        talks(&l, &of),
        [whole, others.clone()],
        "the author's first"
    );

    l.update(comment(&of, CommentMsg::Reply(Some(reply.id))));
    assert!(!l.can_reply(&of));
    l.update(comment(&of, CommentMsg::ReplyDraft("mine".into())));
    for to in [top.id, reply.id, reply.id] {
        l.update(comment(&of, CommentMsg::Reply(Some(to))));
        let kept = l.thread(&of).unwrap().reply.as_ref().unwrap();
        assert_eq!((kept.to, kept.draft.as_str()), (to, "mine"));
    }
    let fx = l.update(comment(&of, CommentMsg::PostReply));
    let [Effect::Mods(ModEffect::Comment { parent, text, .. })] = &fx[..] else {
        panic!("{fx:?}")
    };
    assert_eq!((parent.as_ref(), text.as_str()), (Some(&reply), "mine"));
    let mine = replied(&of, Some(&reply), &Identity::generate(), "mine", NOW);
    assert!(!l.thread(&of).unwrap().shows_all_replies(&top.id));
    l.update(comment(&of, CommentMsg::Posted(Ok(mine))));
    assert_eq!(l.thread(&of).unwrap().reply, None);
    assert!(l.thread(&of).unwrap().shows_all_replies(&top.id));

    // the rest stays when what it is below is gone
    l.update(comment(&of, CommentMsg::Removed(top.id, Ok(()))));
    let headless = below(None, &["reply", "deeper", "mine"]);
    assert_eq!(talks(&l, &of), [headless, others]);

    l.update(comment(&of, CommentMsg::Reply(Some(top.id))));
    l.update(comment(&of, CommentMsg::ReplyDraft("late".into())));
    assert!(l.update(comment(&of, CommentMsg::PostReply)).is_empty());
    assert!(l.notice().is_some());
}

#[test]
fn votes_on_a_comment_leave_out_its_author() {
    let (mut l, me, of, _) = on_a_mods_page(&Identity::generate());
    let (ann, friend, stranger) = (
        Identity::generate(),
        Identity::generate().public_key(),
        Identity::generate().public_key(),
    );
    l.update(Msg::Follows(Ok(vec![friend])));
    let c = commented(&of, &ann, "Good", NOW);
    let (up, down) = (Some(Vote::Up), Some(Vote::Down));
    let vote = |by, vote, created_at| CommentVote {
        by,
        on: c.id,
        created_at,
        vote,
    };
    let votes = vec![
        vote(ann.public_key(), up, NOW),
        vote(friend, up, NOW),
        vote(stranger, down, NOW),
        vote(Identity::generate().public_key(), None, NOW),
        vote(me, up, NOW),
    ];
    read_comments(&mut l, &of, vec![c.clone()], votes);
    let t = l.comment_tally(&c);
    assert_eq!((t.up.all, t.up.circle, t.vote), (2, 1, up));
    assert_eq!((t.down.all, t.down.circle), (1, 0));

    let fx = l.update(comment(&of, CommentMsg::Vote(c.id, None)));
    let [Effect::Mods(ModEffect::VoteComment { known, .. })] = &fx[..] else {
        panic!("{fx:?}")
    };
    assert_eq!(*known, Some(vote(me, up, NOW)));
    l.update(comment(&of, CommentMsg::Voted(Ok(vote(me, None, NOW + 1)))));
    // a relay that hasn't got it yet doesn't bring the vote back
    let stale = vec![vote(me, up, NOW)];
    read_comments(&mut l, &of, vec![c.clone()], stale);
    let t = l.comment_tally(&c);
    assert_eq!((t.up.all, t.vote), (1, None), "the friend's stays");
}

#[test]
fn an_answer_that_is_not_whole_takes_nothing_away() {
    let (mut l, me, of, _) = on_a_mods_page(&Identity::generate());
    let (ann, bob) = (Identity::generate(), Identity::generate());
    let (one, two) = (
        commented(&of, &ann, "one", NOW),
        commented(&of, &bob, "two", NOW - 1),
    );
    let up = CommentVote {
        by: bob.public_key(),
        on: one.id,
        created_at: NOW,
        vote: Some(Vote::Up),
    };
    let both = vec![one.clone(), two.clone()];
    read_comments(&mut l, &of, both, vec![up.clone()]);
    let part = CommentList {
        comments: vec![two.clone()],
        more: true,
        complete: false,
    };
    l.update(comment(&of, CommentMsg::Read(Ok(part))));
    l.update(comment(&of, CommentMsg::Details(CommentDetails::default())));
    assert_eq!(l.comments(&of).len(), 2);
    assert_eq!(l.comment_tally(&one).up.all, 1);

    let back = CommentVote {
        created_at: NOW + 1,
        vote: None,
        ..up
    };
    let details = CommentDetails {
        removed: vec![two.id],
        votes: vec![back],
        ..CommentDetails::default()
    };
    l.update(comment(&of, CommentMsg::Details(details)));
    assert_eq!(l.comments(&of), [&one]);
    assert_eq!(l.comment_tally(&one).up.all, 0);
    // but when every relay says it is gone, it is
    read_comments(&mut l, &of, Vec::new(), Vec::new());
    assert!(l.comments(&of).is_empty());

    // whom the friends follow is asked for by name once it is known
    let known = Identity::generate().public_key();
    let marks = || {
        Msg::Mods(ModMsg::Marks {
            mods: vec![of.clone()],
            known_to_friends: Some([known].into()),
            marks: Vec::new(),
        })
    };
    let fx = l.update(marks());
    let [Effect::Mods(ModEffect::Comments { first, .. })] = &fx[..] else {
        panic!("{fx:?}")
    };
    assert_eq!(*first, [me, of.author, known]);
    assert!(l.update(marks()).is_empty(), "nothing new");
}

#[test]
fn a_downloaded_mod_the_relays_lost_stays_a_strangers() {
    let (mut l, _) = ready("Me");
    let (theirs, mine) = (a_mod("Keys", "1"), a_mod("Keys", "2"));
    let Msg::Mods(ModMsg::Scanned(Ok(mut scan))) = scanned(&[&theirs, &mine]) else {
        panic!()
    };
    scan.downloaded = [theirs.digest].into();
    l.update(Msg::Mods(ModMsg::Scanned(Ok(scan))));
    l.update(Msg::Mods(ModMsg::Found {
        digests: vec![theirs.digest, mine.digest],
        versions: Vec::new(),
    }));
    assert!(l.is_local(&mine.digest) && !l.is_local(&theirs.digest));
    l.update(Msg::Tab(Tab::Mods));
    l.update(Msg::Mods(ModMsg::Show(ModFilter::Installed)));
    assert_eq!(l.mod_rows().len(), 2, "not one of the player's own builds");
    l.update(Msg::Mods(ModMsg::AskUninstall(Some(mine.digest))));
    let fx = l.update(Msg::Mods(ModMsg::Uninstall));
    assert!(
        matches!(&fx[..], [Effect::Mods(ModEffect::Uninstall(d))] if d[..] == [mine.digest]),
        "{fx:?}"
    );
}

#[test]
fn a_newer_version_takes_the_place_of_the_one_in_the_game() {
    let (mut l, _) = ready("Me");
    let ann = Identity::generate();
    let (old, new, other) = (a_mod("Keys", "1"), a_mod("Keys", "2"), a_mod("Cobs", "1"));
    l.update(scanned(&[&old, &new, &other]));
    l.update(Msg::Tab(Tab::Mods));
    let fx = l.update(Msg::Mods(ModMsg::Everyone(true)));
    let (listing, latest) = published(&ann, &new, NOW);
    let (_, before) = published(&ann, &old, NOW - 1);
    l.update(Msg::Mods(ModMsg::Catalog {
        token: catalog_of(&fx),
        result: Ok((vec![listing], vec![latest, before])),
    }));
    l.update(Msg::Tab(Tab::Games));
    l.update(Msg::OpenHostForm);
    l.update(Msg::Mods(ModMsg::Add(old.digest)));
    l.update(Msg::Mods(ModMsg::Add(other.digest)));
    l.update(Msg::Tab(Tab::Mods));
    let rows = l.mod_rows();
    let row = rows.iter().find(|r| r.label.digest == new.digest).unwrap();
    assert!(l.has_other_version_in_game(row) && l.place_in_game(row).is_none());
    l.update(Msg::Mods(ModMsg::Choose(new.digest, None)));
    let mods: Vec<_> = l.room_mods().unwrap().iter().map(|m| m.digest).collect();
    assert_eq!(mods, [new.digest, other.digest]);
    // one that is played with isn't uninstalled, nor are its other versions
    l.update(Msg::Mods(ModMsg::AskUninstall(Some(new.digest))));
    assert!(l.update(Msg::Mods(ModMsg::Uninstall)).is_empty());
    assert!(l.notice().unwrap().contains("plays with this mod"));
}

#[test]
fn a_download_is_counted_unless_the_player_turns_that_off() {
    for on in [true, false] {
        let (mut l, me) = ready("Me");
        l.update(Msg::CountDownloads(on));
        l.update(Msg::Tab(Tab::Mods));
        let ann = Identity::generate();
        let keys = a_mod("Keys", "1");
        let (_, version) = published(&ann, &keys, NOW);
        let mut get = |v: ModVersion| {
            let fx = l.update(Msg::Mods(ModMsg::Install(keys.digest, Some(v.author))));
            let [Effect::Mods(ModEffect::LookUp { token, .. })] = &fx[..] else {
                panic!("{fx:?}")
            };
            let token = *token;
            l.update(Msg::Mods(ModMsg::LookedUp {
                token,
                result: Ok(vec![fetch_of(keys.digest, vec![v])]),
            }));
            l.update(Msg::Mods(ModMsg::Confirm));
            let fx = l.update(Msg::Mods(ModMsg::Fetched {
                token,
                digest: keys.digest,
                result: Ok(keys.clone()),
            }));
            l.update(scanned(&[]));
            fx.into_iter().find_map(|e| match e {
                Effect::Mods(ModEffect::Mark { of, change, .. }) => Some((of, change)),
                _ => None,
            })
        };
        let of = Subject::from(ModKey {
            author: ann.public_key(),
            id: "keys".into(),
        });
        let said = get(version.clone());
        assert_eq!(said, on.then_some((of, MarkChange::Downloaded)));
        let own = ModVersion {
            author: me,
            ..version
        };
        assert_eq!(get(own), None, "one's own mod");
    }
}

fn own(id: String) -> Source {
    Source::Pack(PackRef::own(id))
}

fn digests(l: &Lobby) -> Vec<Digest> {
    let mods = l.room_mods().unwrap_or_default().iter();
    mods.map(|m| m.digest).collect()
}

/// What the services would answer to the one change of the packs in `fx`.
fn packs_after(fx: &[Effect]) -> Vec<Pack> {
    let mut files = fx.iter().filter_map(|e| match e {
        Effect::Packs(PackEffect::Files(changes)) => Some(changes),
        _ => None,
    });
    let (Some(changes), None) = (files.next(), files.next()) else {
        panic!("{fx:?}")
    };
    let saved = changes.iter().map(|c| match c {
        PackChange::Save { pack, .. } => (**pack).clone(),
        other => panic!("{other:?}"),
    });
    saved.collect()
}

#[test]
fn a_pack_is_saved_from_a_room_and_loaded_into_it() {
    let (mut w, hk, gk) = seated();
    let (keys, cobs) = (a_mod("Keys", "0.2"), a_mod("Cobs", "1"));
    w.send(hk, scanned(&[&keys, &cobs]));
    for m in [
        ModMsg::Add(cobs.digest),
        ModMsg::Add(keys.digest),
        ModMsg::Set(1, "speed".into(), "7".into()),
    ] {
        w.send(hk, Msg::Mods(m));
    }
    w.take(&hk);
    w.send(hk, Msg::Packs(PackMsg::PublishGame));
    w.send(hk, Msg::Packs(PackMsg::Save));
    assert!(w.take(&hk).is_empty(), "it has no name yet");
    w.send(hk, Msg::Packs(PackMsg::Name("Friday".into())));
    w.send(hk, Msg::Packs(PackMsg::Save));
    let packs = packs_after(&w.take(&hk));
    let saved = w.get(&hk).room_mods().unwrap().to_vec();
    assert_eq!(packs[0].mods, saved);
    let id = packs[0].id.clone();
    w.send(hk, Msg::Packs(PackMsg::Saved(packs, None)));
    assert!(w.get(&hk).pack_to_save().is_none(), "the window closes");

    w.send(hk, Msg::Mods(ModMsg::Remove(1)));
    w.send(hk, Msg::Packs(PackMsg::PublishGame));
    w.send(hk, Msg::Packs(PackMsg::Name("friday".into())));
    assert!(w.get(&hk).pack_of_that_name().is_some());
    w.take(&hk);
    w.send(hk, Msg::Packs(PackMsg::Save));
    let replaced = packs_after(&w.take(&hk));
    assert_eq!((&replaced[0].id, replaced[0].mods.len()), (&id, 1));
    w.send(hk, Msg::Packs(PackMsg::PublishGame));
    w.send(hk, Msg::Packs(PackMsg::CloseSave));
    w.send(hk, Msg::Packs(PackMsg::Save));
    assert!(w.take(&hk).is_empty(), "nothing after Cancel");

    w.send(hk, Msg::Packs(PackMsg::Pick(own(id.clone()))));
    assert_eq!(digests(w.get(&hk)), [cobs.digest], "asks first");
    w.send(hk, Msg::Packs(PackMsg::Answer(false)));
    assert!(w.get(&hk).pack_question().is_none());
    assert_eq!(digests(w.get(&hk)), [cobs.digest]);
    w.send(hk, Msg::Packs(PackMsg::Pick(own(id.clone()))));
    w.send(hk, Msg::Packs(PackMsg::Answer(true)));
    assert_eq!(w.get(&hk).room_mods().unwrap(), saved);
    assert_eq!(w.get(&gk).room_mods().unwrap(), saved, "the guest hears");

    w.send(hk, Msg::Mods(ModMsg::Remove(0)));
    w.send(hk, Msg::Mods(ModMsg::Remove(0)));
    w.send(hk, Msg::Packs(PackMsg::Pick(own(id))));
    assert_eq!(
        w.get(&hk).room_mods().unwrap(),
        saved,
        "nothing to ask about"
    );
}

#[test]
fn a_packs_missing_mods_are_downloaded_before_it_changes_the_game() {
    let (mut w, hk, _) = seated();
    let (keys, cobs) = (a_mod("Keys", "0.2"), a_mod("Cobs", "1"));
    w.send(hk, scanned(&[&cobs]));
    let list = vec![RoomMod::new(keys.digest), RoomMod::new(cobs.digest)];
    let pack = Pack::named("Both", list, &[]).unwrap();
    let id = pack.id.clone();
    w.send(hk, Msg::Packs(PackMsg::Saved(vec![pack], None)));
    for closed in [true, false] {
        w.take(&hk);
        w.send(hk, Msg::Packs(PackMsg::Pick(own(id.clone()))));
        let fx = w.take(&hk);
        let token = match &fx[..] {
            [Effect::Mods(ModEffect::LookUp { token, digests, .. })] => {
                assert_eq!(digests, &[keys.digest], "only what is missing");
                *token
            }
            other => panic!("{other:?}"),
        };
        let (_, v) = published(&Identity::generate(), &keys, NOW);
        let result = Ok(vec![fetch_of(keys.digest, vec![v])]);
        w.send(hk, Msg::Mods(ModMsg::LookedUp { token, result }));
        assert!(digests(w.get(&hk)).is_empty());
        if closed {
            w.send(hk, Msg::Mods(ModMsg::ClosePrompt));
            continue;
        }
        w.send(hk, Msg::Mods(ModMsg::Confirm));
        let fetched = ModMsg::Fetched {
            token,
            digest: keys.digest,
            result: Ok(keys.clone()),
        };
        w.send(hk, Msg::Mods(fetched));
        assert_eq!(digests(w.get(&hk)), [keys.digest, cobs.digest]);
    }
}

#[test]
fn a_setting_the_mod_does_not_take_is_named_and_left_out() {
    let (mut w, hk, _) = seated();
    let keys = a_mod("Keys", "0.2");
    w.send(hk, scanned(&[&keys]));
    let mut m = RoomMod::new(keys.digest);
    m.settings.insert("speed".into(), "7".into());
    m.settings.insert("gone".into(), "1".into());
    let pack = Pack::named("Old", vec![m], &[]).unwrap();
    let id = pack.id.clone();
    w.send(hk, Msg::Packs(PackMsg::Saved(vec![pack], None)));
    w.send(hk, Msg::Packs(PackMsg::Pick(own(id))));
    let set = &w.get(&hk).room_mods().unwrap()[0].settings;
    assert_eq!(set.keys().collect::<Vec<_>>(), ["speed"]);
    assert!(w.get(&hk).notice().unwrap().contains("gone of Keys"));
}

#[test]
fn a_mod_moves_right_after_the_one_that_covers_it() {
    let (mut w, hk, _) = seated();
    let mods = ["A", "B", "C", "D"].map(|n| a_mod(n, "1"));
    w.send(hk, scanned(&mods.iter().collect::<Vec<_>>()));
    for m in &mods {
        w.send(hk, Msg::Mods(ModMsg::Add(m.digest)));
    }
    let [a, b, c, d] = mods.map(|m| m.digest);
    w.send(hk, Msg::Mods(ModMsg::MoveAfter(0, 2)));
    assert_eq!(digests(w.get(&hk)), [b, c, a, d]);
    w.send(hk, Msg::Mods(ModMsg::MoveAfter(2, 9)));
    assert_eq!(digests(w.get(&hk)), [b, c, a, d]);
}

/// A lobby with the form of a game open, and a pack of `mods` picked for it.
fn picked_in_form(form: Msg, pack: &Pack, has: &[&InstalledMod]) -> (Lobby, Vec<Effect>) {
    let (mut l, _) = ready("Me");
    l.update(scanned(has));
    l.update(Msg::Packs(PackMsg::Saved(vec![pack.clone()], None)));
    l.update(form);
    let fx = l.update(Msg::Packs(PackMsg::Pick(own(pack.id.clone()))));
    (l, fx)
}

fn looking_up(fx: &[Effect]) -> u64 {
    match fx {
        [Effect::Mods(ModEffect::LookUp { token, .. })] => *token,
        other => panic!("{other:?}"),
    }
}

/// Finds and confirms the mod the prompt of `token` asks about.
fn confirm(l: &mut Lobby, token: u64, m: &InstalledMod) {
    let (_, v) = published(&Identity::generate(), m, NOW);
    let result = Ok(vec![fetch_of(m.digest, vec![v])]);
    l.update(Msg::Mods(ModMsg::LookedUp { token, result }));
    l.update(Msg::Mods(ModMsg::Confirm));
}

fn got(token: u64, m: &InstalledMod) -> Msg {
    Msg::Mods(ModMsg::Fetched {
        token,
        digest: m.digest,
        result: Ok(m.clone()),
    })
}

#[test]
fn a_pack_picked_in_a_form_asks_there_and_goes_with_the_form() {
    let keys = a_mod("Keys", "0.2");
    let pack = Pack::named("One", vec![RoomMod::new(keys.digest)], &[]).unwrap();
    for form in [Msg::OpenHostForm, Msg::OpenSinglePlayer] {
        let (mut l, fx) = picked_in_form(form.clone(), &pack, &[]);
        assert!(l.mod_prompt().is_some(), "on the page of the form");
        let token = looking_up(&fx);
        confirm(&mut l, token, &keys);
        l.update(got(token, &keys));
        assert!(l.mod_prompt().is_none());
        assert_eq!(digests(&l), [keys.digest]);

        let (mut l, fx) = picked_in_form(form, &pack, &[]);
        let token = looking_up(&fx);
        confirm(&mut l, token, &keys);
        l.update(Msg::CloseHostForm);
        l.update(Msg::OpenSinglePlayer);
        l.update(got(token, &keys));
        assert!(digests(&l).is_empty(), "another game");
    }
}

#[test]
fn a_pack_takes_the_place_of_a_prompt_left_on_another_page() {
    let (keys, cobs) = (a_mod("Keys", "0.2"), a_mod("Cobs", "1"));
    let pack = Pack::named("One", vec![RoomMod::new(keys.digest)], &[]).unwrap();
    let (mut l, _) = ready("Me");
    l.update(Msg::Packs(PackMsg::Saved(vec![pack.clone()], None)));
    l.update(Msg::OpenHostForm);
    l.update(Msg::Tab(Tab::Mods));
    looking_up(&l.update(Msg::Mods(ModMsg::Install(cobs.digest, None))));
    l.update(Msg::Tab(Tab::Games));
    assert!(l.mod_prompt().is_none());
    let token = looking_up(&l.update(Msg::Packs(PackMsg::Pick(own(pack.id)))));
    confirm(&mut l, token, &keys);
    l.update(got(token, &keys));
    assert_eq!(digests(&l), [keys.digest]);
}

#[test]
fn a_pack_says_what_it_leaves_out_whatever_was_said_before() {
    let keys = a_mod("Keys", "0.2");
    let mut m = RoomMod::new(keys.digest);
    m.settings.insert("gone".into(), "1".into());
    let bans = btm_lobby::units::ban_mod(["armcom".to_string()].into()).unwrap();
    let pack = Pack::named("Old", vec![m, bans], &[]).unwrap();
    let (mut l, _) = ready("Me");
    l.update(scanned(&[&keys]));
    l.update(Msg::Packs(PackMsg::Saved(vec![pack.clone()], None)));
    l.update(Msg::OpenSinglePlayer);
    l.update(Msg::Mods(ModMsg::Uninstalled(Err("before".into()))));
    assert!(l.notice().unwrap().contains("before"));
    l.update(Msg::Packs(PackMsg::Pick(own(pack.id))));
    let said = l.notice().unwrap();
    assert!(
        said.contains("gone of Keys") && said.contains("banned units"),
        "{said}"
    );
    assert_eq!(digests(&l), [keys.digest], "no bans when playing alone");
}

#[test]
fn an_older_scan_does_not_undo_a_newer_one() {
    let numbered = |n, mods: &[&InstalledMod]| {
        let Msg::Mods(ModMsg::Scanned(Ok(mut scan))) = scanned(mods) else {
            unreachable!()
        };
        scan.number = n;
        Msg::Mods(ModMsg::Scanned(Ok(scan)))
    };
    let (mut l, _) = ready("Me");
    let (keys, cobs) = (a_mod("Keys", "0.2"), a_mod("Cobs", "1"));
    l.update(numbered(2, &[&keys, &cobs]));
    l.update(numbered(1, &[&keys]));
    assert!(l.installed_mod(&cobs.digest).is_some());
    l.update(numbered(3, &[&keys]));
    assert!(l.installed_mod(&cobs.digest).is_none());
}

fn pack(m: PackMsg) -> Msg {
    Msg::Packs(m)
}

/// Does what the services would to the files, and tells the lobby.
fn write_packs(l: &mut Lobby, fx: &[Effect]) {
    for e in fx {
        let Effect::Packs(PackEffect::Files(changes)) = e else {
            continue;
        };
        let mut all = l.packs().to_vec();
        for c in changes {
            let at = match c {
                PackChange::Save { pack, .. } => pack.at(),
                PackChange::Delete(at) => at.clone(),
            };
            all.retain(|p| p.at() != at);
            if let PackChange::Save { pack, .. } = c {
                all.push((**pack).clone());
            }
        }
        l.update(pack(PackMsg::Saved(all, None)));
    }
}

fn does(l: &mut Lobby, m: PackMsg) -> Vec<Effect> {
    let fx = l.update(pack(m));
    write_packs(l, &fx);
    fx
}

fn played(mods: Vec<RoomMod>) -> Recent {
    Recent {
        played_at: NOW,
        title: "Old game".into(),
        map: "Iron Coast".into(),
        host: None,
        mods,
        events: Default::default(),
    }
}

fn catalog_of_packs(l: &mut Lobby, packs: Vec<PublishedPack>) -> Vec<Effect> {
    let fx = l.update(pack(PackMsg::Show(true)));
    let token = fx.iter().find_map(|e| match e {
        Effect::Packs(PackEffect::Catalog { token, .. }) => Some(*token),
        _ => None,
    });
    let fx = l.update(pack(PackMsg::Catalog {
        token: token.expect("a query"),
        result: Ok(packs),
    }));
    write_packs(l, &fx);
    fx
}

fn on_relay(author: PublicKey, id: &str, at: u64, body: PackBody) -> PublishedPack {
    PublishedPack {
        author,
        created_at: at,
        event: EventId::from_byte_array([9; 32]),
        id: id.into(),
        body,
    }
}

fn holding(name: &str, mods: Vec<RoomMod>) -> PackBody {
    PackBody::Listed(lobby_core::packs::PackContent {
        name: name.into(),
        description: String::new(),
        topics: Vec::new(),
        mods,
        versions: Vec::new(),
        forked_from: None,
    })
}

#[test]
fn the_mods_of_a_match_are_kept_and_played_again_by_a_guest() {
    let (mut w, hk, gk) = seated();
    let keys = a_mod("Keys", "0.2");
    w.send(hk, scanned(&[&keys]));
    w.send(hk, Msg::Mods(ModMsg::Add(keys.digest)));
    for pk in [hk, gk] {
        w.send(pk, plays_mods());
        w.send(pk, scanned(&[&keys]));
    }
    let title = w.get(&hk).room_title().to_string();
    let mods = w.get(&hk).room_mods().unwrap().to_vec();
    takes_mods(&mut w, hk);
    w.send(hk, Msg::Start);
    w.send(hk, Msg::BtmStarted(Ok(())));
    w.send(gk, Msg::BtmStarted(Ok(())));
    w.take(&gk);
    // the host's room is gone before the guest's btm is
    w.send(hk, ended(Outcome::Finished, Some(0)));
    w.send(gk, ended(Outcome::Finished, Some(0)));
    assert!(kinds(&w.take(&gk)).contains(&"keep-recent"));
    let guest = w.lobbies.get_mut(&gk).unwrap();
    let r = guest.recent_mods()[0].clone();
    assert_eq!((r.title, r.host, &r.mods), (title.clone(), Some(hk), &mods));
    assert_eq!(guest.last_match_mods(), Some(&mods[..]));

    let there = Pack::named(&title, vec![RoomMod::new(Digest([9; 32]))], &[]).unwrap();
    guest.update(pack(PackMsg::Saved(vec![there], None)));
    guest.update(pack(PackMsg::Bookmark(ModsOf::LastMatch)));
    assert_eq!(guest.pack_to_save().unwrap().name, title, "filled in");
    does(guest, PackMsg::Save);
    let bookmark = guest.bookmarked(&mods).unwrap();
    assert_eq!(bookmark.name, format!("{title} 2"), "it replaces nothing");
    assert_eq!(guest.packs().len(), 2);
    guest.update(pack(PackMsg::Bookmark(ModsOf::LastMatch)));
    assert!(guest.pack_to_save().is_none(), "it is there already");

    guest.update(pack(PackMsg::PlayAgain));
    assert_eq!(guest.page(), Page::Games);
    assert!(!guest.host_form().unwrap().single);
    assert_eq!(guest.room_mods(), Some(&mods[..]));
}

#[test]
fn a_match_that_was_not_played_is_not_kept() {
    let keys = a_mod("Keys", "0.2");
    let ends: [(bool, Outcome); 4] = [
        (true, Outcome::Stopped),
        (false, Outcome::Error),
        (false, Outcome::NeverStarted),
        (false, Outcome::Stopped),
    ];
    for (stop, outcome) in ends {
        let (mut l, _) = ready("Solo");
        l.update(scanned(&[&keys]));
        l.update(Msg::OpenSinglePlayer);
        l.update(Msg::Mods(ModMsg::Add(keys.digest)));
        l.update(Msg::PlaySingle);
        l.update(Msg::BtmStarted(Ok(())));
        if stop {
            l.update(Msg::StopBtm);
        }
        l.update(ended(outcome, None));
        // a btm that a signal ended had been playing
        let kept = !stop && outcome == Outcome::Stopped;
        assert_eq!(
            l.recent_mods().len(),
            usize::from(kept),
            "{stop} {outcome:?}"
        );
    }
}

#[test]
fn several_packs_load_as_one_list_with_each_mod_once() {
    let (mut l, _) = ready("Me");
    let (a, b, c) = (a_mod("A", "1"), a_mod("B", "1"), a_mod("C", "1"));
    l.update(scanned(&[&a, &b, &c]));
    let set = |m: &InstalledMod, v: &str| {
        let mut m = RoomMod::new(m.digest);
        m.settings.insert("speed".into(), v.into());
        m
    };
    let ban = |unit: &str| btm_lobby::units::ban_mod([unit.to_string()].into()).unwrap();
    let one = vec![set(&a, "2"), set(&b, "3"), ban("ARMFLASH")];
    let two = vec![set(&b, "9"), set(&c, "4"), ban("CORAK")];
    let one = Pack::named("One", one, &[]).unwrap();
    let two = Pack::named("Two", two, std::slice::from_ref(&one)).unwrap();
    let (first, second) = (own(one.id.clone()), own(two.id.clone()));
    l.update(pack(PackMsg::Saved(vec![one, two], None)));
    l.update(Msg::OpenHostForm);
    l.update(pack(PackMsg::OpenLoader));
    l.update(pack(PackMsg::Tick(first)));
    l.update(pack(PackMsg::Tick(second.clone())));

    let (mods, differences) = l.combined(true).unwrap();
    assert_eq!(mods[..3], [set(&a, "2"), set(&b, "3"), set(&c, "4")]);
    assert_eq!(mods[3].bans, ["ARMFLASH", "CORAK"]);
    assert_eq!(differences.len(), 1);
    assert_eq!(differences[0].theirs, set(&b, "9"));
    l.update(pack(PackMsg::Theirs(second, b.digest, true)));
    l.update(pack(PackMsg::Load { add: true }));
    assert!(l.loader().is_none());
    assert_eq!(l.room_mods().unwrap()[1], set(&b, "9"));
    assert_eq!(l.room_mods().unwrap().len(), 4);

    l.update(pack(PackMsg::Recent(vec![played(vec![set(&c, "1")])])));
    l.update(pack(PackMsg::Pick(Source::Recent(0))));
    assert_eq!(
        l.pack_question(),
        Some(&Question::Load(Source::Recent(0))),
        "asks before it replaces"
    );
    l.update(pack(PackMsg::Answer(true)));
    assert_eq!(l.room_mods(), Some(&[set(&c, "1")][..]));
}

#[test]
fn the_latest_version_comes_only_from_the_packs_publisher() {
    let (mut l, _) = ready("Me");
    let (ann, bob) = (Identity::generate(), Identity::generate());
    let (old, new) = (a_mod("Keys", "1"), a_mod("Keys", "2"));
    let other = a_mod("Keys", "3");
    l.update(scanned(&[&old, &new]));
    let (_, v1) = published(&ann, &old, NOW);
    let (listing, v2) = published(&ann, &new, NOW + 1);
    let (bobs, v3) = published(&bob, &other, NOW + 2);
    let mut p = Pack::named("P", vec![RoomMod::new(old.digest)], &[]).unwrap();
    p.events.insert(old.digest, v1.id);
    let s = own(p.id.clone());
    l.update(pack(PackMsg::Saved(vec![p], None)));
    l.update(Msg::OpenHostForm);
    l.update(pack(PackMsg::OpenLoader));
    let fx = l.update(pack(PackMsg::Tick(s.clone())));
    let [Effect::Packs(PackEffect::Versions { token, events })] = &fx[..] else {
        panic!("{fx:?}")
    };
    assert_eq!(events, &[v1.id]);
    let answer = (vec![listing, bobs], vec![v1, v2, v3]);
    l.update(pack(PackMsg::Versions {
        token: *token,
        result: Ok(answer),
    }));
    let choices = l.version_choices(&s, &old.digest);
    let offered: Vec<Digest> = choices.iter().map(|c| c.digest).collect();
    assert_eq!(offered, [old.digest, new.digest]);
    assert!(choices[1].latest && choices[0].packs);
    assert_eq!(l.combined(true).unwrap().0[0].digest, old.digest);
    l.update(pack(PackMsg::Latest(true)));
    l.update(pack(PackMsg::Load { add: true }));
    assert_eq!(digests(&l), [new.digest]);
}

#[test]
fn a_pack_goes_public_and_private_again() {
    let (mut l, me) = ready("Me");
    let keys = a_mod("Keys", "0.2");
    l.update(scanned(&[&keys]));
    let mods = vec![RoomMod::new(keys.digest)];
    let p = Pack::named("Friday", mods.clone(), &[]).unwrap();
    let at = p.at();
    l.update(pack(PackMsg::Saved(vec![p], None)));
    l.update(Msg::Tab(Tab::Mods));
    does(&mut l, PackMsg::Edit("friday".into()));
    let fx = l.update(pack(PackMsg::Publish));
    assert!(fx.is_empty(), "the relays haven't said what is published");
    catalog_of_packs(&mut l, Vec::new());
    assert_eq!(l.pack_rows()[0].state, PackState::Private);

    let fx = l.update(pack(PackMsg::Publish));
    let [Effect::Packs(PackEffect::Publish(what))] = &fx[..] else {
        panic!("{fx:?}")
    };
    let mut sent = what.pack.clone();
    sent.created_at = Some(NOW);
    sent.published = Some(sent.contents());
    does(
        &mut l,
        PackMsg::Published(Ok(PublishAnswer::Done(Box::new(sent)))),
    );
    assert!(l.pack_form().is_none());
    assert_eq!(l.pack_rows()[0].state, PackState::Public);

    does(&mut l, PackMsg::Edit("friday".into()));
    does(&mut l, PackMsg::FormDescription("Ours".into()));
    does(&mut l, PackMsg::FormSave);
    assert_eq!(l.pack_rows()[0].state, PackState::Changed);

    does(&mut l, PackMsg::Ask(Question::Delete(at.clone())));
    let fx = does(&mut l, PackMsg::Answer(true));
    assert_eq!(kinds(&fx), ["pack-withdraw"], "deleted once it is private");
    let withdrawn = |result| PackMsg::Withdrawn {
        id: "friday".into(),
        delete: true,
        result,
    };
    does(&mut l, withdrawn(Err("no relay".into())));
    assert_eq!(l.packs().len(), 1);
    assert!(l.packs()[0].created_at.is_some());

    let gone = on_relay(me, "friday", NOW + 5, PackBody::Withdrawn);
    catalog_of_packs(&mut l, vec![gone]);
    assert_eq!(l.pack_rows()[0].state, PackState::Private);
    does(&mut l, PackMsg::Ask(Question::Delete(at)));
    does(&mut l, PackMsg::Answer(true));
    assert!(l.packs().is_empty());
}

/// The answer to the query for packs in `fx`.
fn no_packs_published(l: &mut Lobby, fx: &[Effect]) {
    let tokens = fx.iter().filter_map(|e| match e {
        Effect::Packs(PackEffect::Catalog { token, .. }) => Some(*token),
        _ => None,
    });
    let [token] = tokens.collect::<Vec<_>>()[..] else {
        panic!("{fx:?}")
    };
    l.update(pack(PackMsg::Catalog {
        token,
        result: Ok(Vec::new()),
    }));
}

#[test]
fn a_games_mods_are_published_from_the_game() {
    let (mut l, _) = ready("Me");
    let keys = a_mod("Keys", "0.2");
    l.update(scanned(&[&keys]));
    l.update(Msg::OpenHostForm);
    l.update(Msg::Mods(ModMsg::Add(keys.digest)));
    does(&mut l, PackMsg::PublishGame);
    assert_eq!(l.page(), Page::Games, "asks for a name first");
    does(&mut l, PackMsg::Name("Friday".into()));
    let packs = packs_after(&l.update(pack(PackMsg::Save)));
    let fx = l.update(pack(PackMsg::Saved(packs, None)));
    assert_eq!(l.page(), Page::Mods);
    assert_eq!(l.pack_form().unwrap().name, "Friday");
    assert!(l.packs()[0].created_at.is_none(), "private until published");
    no_packs_published(&mut l, &fx);

    let fx = l.update(pack(PackMsg::Publish));
    let [Effect::Packs(PackEffect::Publish(what))] = &fx[..] else {
        panic!("{fx:?}")
    };
    let mut sent = what.pack.clone();
    sent.created_at = Some(NOW);
    sent.published = Some(sent.contents());
    l.update(pack(PackMsg::PublishGame));
    assert!(l.pack_form().unwrap().is_publishing, "it isn't replaced");
    let done = PublishAnswer::Done(Box::new(sent));
    does(&mut l, PackMsg::Published(Ok(done)));
    assert_eq!(l.page(), Page::Games);
    assert!(l.pack_form().is_none() && l.host_form().is_some());
    assert!(l.packs()[0].created_at.is_some());
}

#[test]
fn publishing_bookmarked_mods_has_their_name_and_cancel_goes_back() {
    let (mut l, _) = ready("Me");
    let keys = a_mod("Keys", "0.2");
    l.update(scanned(&[&keys]));
    l.update(Msg::OpenHostForm);
    l.update(Msg::Mods(ModMsg::Add(keys.digest)));
    l.update(pack(PackMsg::Bookmark(ModsOf::Game)));
    let fx = does(&mut l, PackMsg::Save);
    assert_eq!(kinds(&fx).len(), 1, "a bookmark is only saved");
    assert_eq!(l.page(), Page::Games);

    does(&mut l, PackMsg::PublishGame);
    assert_eq!(l.pack_to_save().unwrap().name, l.packs()[0].name);
    does(&mut l, PackMsg::Save);
    assert_eq!((l.page(), l.packs().len()), (Page::Mods, 1));
    does(&mut l, PackMsg::CloseForm);
    assert_eq!(l.page(), Page::Games);
    assert!(l.pack_form().is_none());

    does(&mut l, PackMsg::PublishGame);
    does(&mut l, PackMsg::Save);
    l.update(Msg::Tab(Tab::Settings));
    does(&mut l, PackMsg::CloseForm);
    assert_eq!(l.page(), Page::Settings, "the player went elsewhere");
}

#[test]
fn the_publish_form_opens_only_for_a_saved_pack_and_goes_with_its_game() {
    let (mut l, _) = ready("Me");
    let (keys, cobs) = (a_mod("Keys", "0.2"), a_mod("Cobs", "1"));
    l.update(scanned(&[&keys, &cobs]));
    let old = Pack::named("Friday", vec![RoomMod::new(cobs.digest)], &[]).unwrap();
    let twin = Pack::named("Twin", vec![RoomMod::new(keys.digest)], &[]).unwrap();
    let all = vec![old, twin];
    l.update(pack(PackMsg::Saved(all.clone(), None)));
    l.update(Msg::OpenHostForm);
    l.update(Msg::Mods(ModMsg::Add(keys.digest)));

    l.update(pack(PackMsg::PublishGame));
    l.update(pack(PackMsg::Name("Friday".into())));
    l.update(pack(PackMsg::Save));
    l.update(pack(PackMsg::Saved(all.clone(), None)));
    assert!(l.pack_form().is_none(), "it still has the old mods");
    l.update(pack(PackMsg::Saved(all, Some("disk full".into()))));
    assert!(l.pack_form().is_none());

    l.update(pack(PackMsg::PublishGame));
    l.update(pack(PackMsg::Name("Friday".into())));
    does(&mut l, PackMsg::Save);
    assert_eq!(l.pack_form().unwrap().id, "friday");
    assert!(l.publishes_game());
    l.update(Msg::Tab(Tab::Games));
    assert!(l.pack_form().is_some());
    l.update(Msg::CloseHostForm);
    assert!(l.pack_form().is_none());
}

#[test]
fn a_pack_named_after_the_match_started_is_saved_and_says_so() {
    let (mut w, hk, gk) = seated();
    let keys = a_mod("Keys", "0.2");
    w.send(hk, scanned(&[&keys]));
    w.send(hk, Msg::Mods(ModMsg::Add(keys.digest)));
    for pk in [hk, gk] {
        w.send(pk, plays_mods());
        w.send(pk, scanned(&[&keys]));
    }
    takes_mods(&mut w, hk);
    takes_mods(&mut w, gk);
    readies(&mut w, gk);
    w.send(gk, pack(PackMsg::PublishGame));
    w.send(gk, pack(PackMsg::Name("Friday".into())));
    w.send(hk, Msg::Start);
    w.send(hk, Msg::BtmStarted(Ok(())));
    assert_eq!(w.get(&hk).notice(), None);
    let guest = w.lobbies.get_mut(&gk).unwrap();
    assert_eq!(guest.notice(), None);
    assert_eq!(guest.page(), Page::Match);
    does(guest, PackMsg::Save);
    assert_eq!((guest.page(), guest.packs().len()), (Page::Match, 1));
    assert!(guest.pack_form().is_none());
    assert!(guest.notice().unwrap().contains("not published"));
}

#[test]
fn installing_ones_own_published_pack_moves_a_private_one_out_of_its_id() {
    let (mut l, me) = ready("Me");
    let (keys, cobs) = (a_mod("Keys", "0.2"), a_mod("Cobs", "1"));
    l.update(scanned(&[&keys, &cobs]));
    let here = Pack::named("Friday", vec![RoomMod::new(keys.digest)], &[]).unwrap();
    l.update(pack(PackMsg::Saved(vec![here], None)));
    l.update(Msg::Tab(Tab::Mods));
    let theirs = holding("Friday", vec![RoomMod::new(cobs.digest)]);
    catalog_of_packs(&mut l, vec![on_relay(me, "friday", NOW, theirs)]);
    let fx = l.update(pack(PackMsg::Install(PackRef::own("friday"))));
    let [Effect::Packs(PackEffect::Install { pack: p, .. })] = &fx[..] else {
        panic!("{fx:?}")
    };
    does(&mut l, PackMsg::Installed(p.clone()));
    let mut all: Vec<(&str, Digest)> = l
        .packs()
        .iter()
        .map(|p| (&p.id[..], p.mods[0].digest))
        .collect();
    all.sort();
    assert_eq!(all, [("friday", cobs.digest), ("friday-2", keys.digest)]);
}

#[test]
fn a_strangers_pack_is_listed_on_request_and_installed_with_its_mods() {
    let (mut l, _) = ready("Me");
    let ann = Identity::generate().public_key();
    let keys = a_mod("Keys", "0.2");
    l.update(Msg::Tab(Tab::Mods));
    let body = holding("Anns", vec![RoomMod::new(keys.digest)]);
    let listed = on_relay(ann, "anns", NOW, body);
    catalog_of_packs(&mut l, vec![listed.clone()]);
    assert!(l.pack_rows().is_empty());
    l.update(Msg::Mods(ModMsg::Everyone(true)));
    catalog_of_packs(&mut l, vec![listed]);
    let row = l.pack_rows().remove(0);
    assert_eq!((row.state, row.strangers), (PackState::Install, 1));
    let fx = l.update(pack(PackMsg::Install(row.at)));
    let [Effect::Packs(PackEffect::Install { pack: p, .. })] = &fx[..] else {
        panic!("{fx:?}")
    };
    let fx = does(&mut l, PackMsg::Installed(p.clone()));
    assert_eq!(kinds(&fx), ["mod-packs", "mod-look-up"]);
    assert_eq!(l.packs()[0].by, Some(ann));
    assert_eq!(l.pack_rows()[0].state, PackState::Installed);
    assert_eq!(l.lists_with(&[keys.digest]), (vec!["Anns"], 0));
}

/// A lobby on the packs of the mods page, with this pack saved and these published.
fn with_pack(p: &Pack, has: &[&InstalledMod], published: Vec<PublishedPack>) -> Lobby {
    let (mut l, _) = ready("Me");
    l.update(scanned(has));
    l.update(pack(PackMsg::Saved(vec![p.clone()], None)));
    l.update(Msg::Tab(Tab::Mods));
    catalog_of_packs(&mut l, published);
    l
}

#[test]
fn mods_saved_while_a_pack_is_published_stay() {
    let (keys, cobs) = (a_mod("Keys", "0.2"), a_mod("Cobs", "1"));
    let p = Pack::named("Friday", vec![RoomMod::new(keys.digest)], &[]).unwrap();
    let mut l = with_pack(&p, &[&keys, &cobs], Vec::new());
    does(&mut l, PackMsg::Edit("friday".into()));
    assert_eq!(kinds(&l.update(pack(PackMsg::Publish))), ["pack-publish"]);
    let mut now = p.clone();
    now.mods = vec![RoomMod::new(cobs.digest)];
    l.update(pack(PackMsg::Saved(vec![now.clone()], None)));
    let mut sent = p;
    sent.created_at = Some(NOW);
    sent.published = Some(sent.contents());
    let done = PublishAnswer::Done(Box::new(sent));
    does(&mut l, PackMsg::Published(Ok(done)));
    assert_eq!(l.packs()[0].mods, now.mods);
    assert_eq!(l.pack_rows()[0].state, PackState::Changed);
}

#[test]
fn an_answer_from_before_a_withdrawal_does_not_make_the_pack_public() {
    let keys = a_mod("Keys", "0.2");
    let mods = vec![RoomMod::new(keys.digest)];
    let mut p = Pack::named("Friday", mods.clone(), &[]).unwrap();
    p.created_at = Some(NOW);
    p.published = Some(p.contents());
    let mut l = with_pack(&p, &[&keys], Vec::new());
    let listed = on_relay(l.me(), "friday", NOW, holding("Friday", mods));
    let fx = l.update(pack(PackMsg::Refresh));
    let [Effect::Packs(PackEffect::Catalog { token, .. })] = &fx[..] else {
        panic!("{fx:?}")
    };
    let gone = PackMsg::Withdrawn {
        id: "friday".into(),
        delete: false,
        result: Ok(()),
    };
    does(&mut l, gone);
    let late = PackMsg::Catalog {
        token: *token,
        result: Ok(vec![listed]),
    };
    assert!(does(&mut l, late).is_empty());
    assert_eq!(l.packs()[0].created_at, None);
}

#[test]
fn a_newer_version_from_another_computer_shows_beside_changes_and_keeps_them() {
    let (keys, cobs) = (a_mod("Keys", "0.2"), a_mod("Cobs", "1"));
    let mut p = Pack::named("Friday", vec![RoomMod::new(keys.digest)], &[]).unwrap();
    p.created_at = Some(NOW);
    let mut l = with_pack(&p, &[&keys, &cobs], Vec::new());
    let theirs = holding("Friday", vec![RoomMod::new(cobs.digest)]);
    let newer = on_relay(l.me(), "friday", NOW + 1, theirs);
    catalog_of_packs(&mut l, vec![newer]);
    let row = l.pack_rows().remove(0);
    assert_eq!((row.state, row.newer), (PackState::Changed, true));
    let fx = l.update(pack(PackMsg::Install(row.at)));
    let [Effect::Packs(PackEffect::Install { pack: new, .. })] = &fx[..] else {
        panic!("{fx:?}")
    };
    does(&mut l, PackMsg::Installed(new.clone()));
    let kept = l.packs().iter().find(|p| p.id == "friday-2").unwrap();
    assert_eq!((&kept.mods, kept.created_at), (&p.mods, None));
}

#[test]
fn a_question_about_a_recent_match_goes_with_its_form() {
    let (keys, cobs) = (a_mod("Keys", "0.2"), a_mod("Cobs", "1"));
    let (mut l, _) = ready("Me");
    l.update(scanned(&[&keys, &cobs]));
    let recent = vec![played(vec![RoomMod::new(cobs.digest)])];
    l.update(pack(PackMsg::Recent(recent)));
    let ask = |l: &mut Lobby| {
        l.update(Msg::OpenSinglePlayer);
        l.update(Msg::Mods(ModMsg::Add(keys.digest)));
        l.update(pack(PackMsg::Pick(Source::Recent(0))));
        assert!(l.pack_question().is_some());
    };
    ask(&mut l);
    l.update(Msg::CloseHostForm);
    assert_eq!(l.pack_question(), None);
    ask(&mut l);
    l.update(Msg::PlaySingle);
    l.update(Msg::BtmStarted(Ok(())));
    l.update(ended(Outcome::Finished, Some(0)));
    assert_eq!(l.recent_mods().len(), 2);
    assert_eq!(l.pack_question(), None, "0 is another match now");
}

#[test]
fn a_mod_installed_for_a_pack_keeps_the_publisher_the_pack_names() {
    let (ann, bob) = (Identity::generate(), Identity::generate());
    let keys = a_mod("Keys", "0.2");
    let (_, bobs) = published(&bob, &keys, NOW);
    let (_, mirror) = published(&ann, &keys, NOW);
    let mut p = Pack::named("P", vec![RoomMod::new(keys.digest)], &[]).unwrap();
    p.by = Some(bob.public_key());
    p.events.insert(keys.digest, bobs.id);
    let (mut l, _) = ready("Me");
    let fx = does(&mut l, PackMsg::Installed(Box::new(p)));
    let token = looking_up(&fx[1..]);
    let found = Ok(vec![fetch_of(keys.digest, vec![mirror])]);
    l.update(Msg::Mods(ModMsg::LookedUp {
        token,
        result: found,
    }));
    l.update(Msg::Mods(ModMsg::Confirm));
    l.update(got(token, &keys));
    l.update(Msg::OpenHostForm);
    l.update(Msg::Mods(ModMsg::Add(keys.digest)));
    l.update(pack(PackMsg::Bookmark(ModsOf::Game)));
    does(&mut l, PackMsg::Save);
    let mine = l.packs().iter().find(|p| p.by.is_none()).unwrap();
    assert_eq!(mine.events.get(&keys.digest), Some(&bobs.id));
}

#[test]
fn a_failed_lookup_of_versions_is_tried_again() {
    let keys = a_mod("Keys", "0.2");
    let (_, v) = published(&Identity::generate(), &keys, NOW);
    let mut p = Pack::named("P", vec![RoomMod::new(keys.digest)], &[]).unwrap();
    p.events.insert(keys.digest, v.id);
    let (mut l, _) = ready("Me");
    l.update(scanned(&[&keys]));
    let s = own(p.id.clone());
    l.update(pack(PackMsg::Saved(vec![p], None)));
    l.update(Msg::OpenHostForm);
    l.update(pack(PackMsg::OpenLoader));
    let fx = l.update(pack(PackMsg::Tick(s.clone())));
    let [Effect::Packs(PackEffect::Versions { token, .. })] = &fx[..] else {
        panic!("{fx:?}")
    };
    l.update(pack(PackMsg::Versions {
        token: *token,
        result: Err("no answer".into()),
    }));
    assert!(l.loader().unwrap().failed.is_some());
    l.update(pack(PackMsg::Tick(s.clone())));
    let fx = l.update(pack(PackMsg::Tick(s)));
    assert_eq!(kinds(&fx), ["pack-versions"]);
    assert!(l.loader().unwrap().failed.is_none());
}

#[test]
fn one_mod_of_a_loaded_pack_is_taken_out_of_an_open_room() {
    let (mut w, hk, gk) = seated();
    let (keys, cobs) = (a_mod("Keys", "0.2"), a_mod("Cobs", "1"));
    w.send(hk, scanned(&[&keys, &cobs]));
    let both = vec![RoomMod::new(keys.digest), RoomMod::new(cobs.digest)];
    let p = Pack::named("Both", both.clone(), &[]).unwrap();
    w.send(hk, pack(PackMsg::Saved(vec![p.clone()], None)));
    w.send(hk, pack(PackMsg::OpenLoader));
    w.send(hk, pack(PackMsg::Tick(own(p.id))));
    w.send(hk, pack(PackMsg::Load { add: true }));
    assert_eq!(w.get(&gk).room_mods(), Some(&both[..]));
    w.send(hk, Msg::Mods(ModMsg::Remove(0)));
    for pk in [hk, gk] {
        assert_eq!(w.get(&pk).room_mods(), Some(&both[1..]));
    }
    assert_eq!(w.get(&hk).packs()[0].mods, both, "the pack keeps it");
}

#[test]
fn a_fork_of_someones_pack_is_a_private_one_of_the_players() {
    let ann = Identity::generate().public_key();
    let keys = a_mod("Keys", "0.2");
    let mut p = Pack::named("Anns", vec![RoomMod::new(keys.digest)], &[]).unwrap();
    p.by = Some(ann);
    p.created_at = Some(NOW);
    p.topics = vec![Topic::Units];
    p.events
        .insert(keys.digest, EventId::from_byte_array([3; 32]));
    let mut l = with_pack(&p, &[&keys], Vec::new());
    does(&mut l, PackMsg::Fork(p.at()));
    does(&mut l, PackMsg::Fork(p.at()));
    assert!(l.packs().contains(&p), "the original stays");
    let mine: Vec<&Pack> = l.packs().iter().filter(|p| p.by.is_none()).collect();
    let names: Vec<&str> = mine.iter().map(|p| &p.name[..]).collect();
    assert_eq!(names, ["Anns", "Anns 2"]);
    assert_eq!((mine[0].created_at, mine[0].published), (None, None));
    assert_eq!((&mine[0].topics, &mine[0].events), (&p.topics, &p.events));
    let from = mine[0].forked_from.clone().unwrap();
    assert_eq!((from.author, &from.id[..]), (ann, "anns"));
    let private = mine[0].at();
    does(&mut l, PackMsg::Fork(private));
    let again = l.packs().iter().find(|p| p.name == "Anns 3").unwrap();
    assert_eq!(
        again.forked_from,
        Some(from),
        "the private one between isn't named"
    );
    assert_eq!(l.open_pack().unwrap().state, PackState::Private);
}

#[test]
fn a_packs_page_lists_its_forks_by_the_rule_of_the_list() {
    let [ann, bob, eve] = [(); 3].map(|()| Identity::generate().public_key());
    let mods = vec![RoomMod::new(Digest([1; 32]))];
    let of = PackKey {
        author: ann,
        id: "anns".into(),
    };
    let fork = |by, id: &str| {
        let mut body = holding(id, mods.clone());
        if let PackBody::Listed(c) = &mut body {
            c.forked_from = Some(of.clone());
        }
        on_relay(by, id, NOW, body)
    };
    let mut p = Pack::named("Anns", mods.clone(), &[]).unwrap();
    p.by = Some(ann);
    p.created_at = Some(NOW);
    let mut l = with_pack(&p, &[], Vec::new());
    l.update(Msg::Follows(Ok(vec![bob])));
    let token_in = |fx: Vec<Effect>| {
        fx.into_iter().find_map(|e| match e {
            Effect::Packs(PackEffect::Forks { token, .. }) => Some(token),
            _ => None,
        })
    };
    let token = token_in(l.update(pack(PackMsg::Open(Some(p.at())))));
    assert!(l.is_asking_forks());
    let found = vec![fork(bob, "bobs"), fork(eve, "eves")];
    l.update(pack(PackMsg::Forks {
        token: token.unwrap(),
        result: Ok(found),
    }));
    let names = |l: &Lobby| -> Vec<String> {
        let row = l.open_pack().unwrap();
        l.forks_of(&row).into_iter().map(|r| r.name).collect()
    };
    assert_eq!(names(&l), ["bobs"]);
    l.update(Msg::Mods(ModMsg::Everyone(true)));
    assert_eq!(names(&l), ["bobs", "eves"]);
    let bobs = l.forks_of(&l.open_pack().unwrap()).remove(0);
    assert_eq!(l.origin_of(&bobs).unwrap().name, "Anns");
}

#[test]
fn comments_that_failed_are_asked_for_again_with_the_packs() {
    let ann = Identity::generate().public_key();
    let anns = on_relay(
        ann,
        "anns",
        NOW,
        holding("Anns", vec![RoomMod::new(Digest([1; 32]))]),
    );
    let of = Subject::from(anns.key());
    let (mut l, _) = ready("Me");
    l.update(Msg::Tab(Tab::Mods));
    catalog_of_packs(&mut l, vec![anns.clone()]);
    let at = PackRef {
        by: Some(ann),
        id: "anns".into(),
    };
    l.update(pack(PackMsg::Open(Some(at))));
    l.update(Msg::Mods(ModMsg::Comment(
        of.clone(),
        CommentMsg::Read(Err("not connected to a relay".into())),
    )));
    let fx = l.update(pack(PackMsg::Refresh));
    let token = fx.iter().find_map(|e| match e {
        Effect::Packs(PackEffect::Catalog { token, .. }) => Some(*token),
        _ => None,
    });
    let fx = l.update(pack(PackMsg::Catalog {
        token: token.expect("a query"),
        result: Ok(vec![anns]),
    }));
    let asks =
        |e: &Effect| matches!(e, Effect::Mods(ModEffect::Comments { of: on, .. }) if *on == of);
    assert!(fx.iter().any(asks), "{fx:?}");
}

#[test]
fn a_new_pack_doesnt_get_the_id_of_a_deleted_one() {
    let (mut l, me) = ready("Me");
    let gone = on_relay(me, "friday-2", NOW, PackBody::Withdrawn);
    let keys = a_mod("Keys", "0.2");
    l.update(scanned(&[&keys]));
    let other = Pack::named("Other", vec![RoomMod::new(keys.digest)], &[]).unwrap();
    l.update(pack(PackMsg::Saved(vec![other.clone()], None)));
    l.update(Msg::Tab(Tab::Mods));
    catalog_of_packs(&mut l, vec![gone]);
    let mut renamed = other.clone();
    renamed.name = "Friday".into();
    l.update(pack(PackMsg::Saved(vec![renamed], None)));
    does(&mut l, PackMsg::Fork(other.at()));
    let fork = l.packs().iter().find(|p| p.id != other.id).unwrap();
    assert_eq!(
        (fork.name.as_str(), fork.id.as_str()),
        ("Friday 2", "friday-2-2")
    );
}

#[test]
fn a_public_packs_page_has_votes_and_comments() {
    let (ann, bob) = (Identity::generate(), Identity::generate());
    let mods = vec![RoomMod::new(Digest([1; 32]))];
    let anns = on_relay(ann.public_key(), "anns", NOW, holding("Anns", mods.clone()));
    let mine = Pack::named("Mine", mods, &[]).unwrap();
    let mut l = with_pack(&mine, &[], vec![anns.clone()]);
    let feedback = |fx: &[Effect]| -> Vec<Subject> {
        let asked = fx.iter().flat_map(|e| match e {
            Effect::Mods(ModEffect::Marks { mods, .. }) => mods.clone(),
            Effect::Mods(ModEffect::Comments { of, .. }) => vec![of.clone()],
            _ => Vec::new(),
        });
        asked.collect()
    };
    let fx = l.update(pack(PackMsg::Open(Some(mine.at()))));
    assert!(feedback(&fx).is_empty(), "nobody else knows a private one");
    assert_eq!(l.pack_subject(&l.open_pack().unwrap()), None);

    let of = Subject::from(anns.key());
    let at = PackRef {
        by: Some(ann.public_key()),
        id: "anns".into(),
    };
    let fx = l.update(pack(PackMsg::Open(Some(at))));
    assert_eq!(feedback(&fx), [of.clone(), of.clone()]);
    assert_eq!(l.pack_subject(&l.open_pack().unwrap()), Some(of.clone()));
    let up = ModMark {
        vote: Some(Vote::Up),
        ..ModMark::none(bob.public_key(), of.clone())
    };
    let fx = l.update(Msg::Mods(ModMsg::Marks {
        mods: vec![of.clone()],
        known_to_friends: Some([bob.public_key()].into()),
        marks: vec![up],
    }));
    assert_eq!(
        feedback(&fx),
        std::slice::from_ref(&of),
        "the comments, by the new circle"
    );
    let t = l.tally(&of).unwrap();
    assert_eq!((t.up.all, t.up.circle), (1, 1));
    let fx = l.update(Msg::Mods(ModMsg::Vote(of.clone(), Some(Vote::Down))));
    assert!(matches!(&fx[..], [Effect::Mods(ModEffect::Mark { of: on, .. })] if *on == of));

    let one = commented(&of, &bob, "one", NOW);
    read_comments(&mut l, &of, vec![one], Vec::new());
    assert_eq!(talks(&l, &of), [(Some("one".into()), vec![])]);
    let mod_of_that_id = Subject {
        what: What::Mod,
        ..of
    };
    assert!(l.comments(&mod_of_that_id).is_empty());
}

#[test]
fn a_packs_page_keeps_up_with_its_forks() {
    let [ann, bob] = [(); 2].map(|()| Identity::generate().public_key());
    let mods = vec![RoomMod::new(Digest([1; 32]))];
    let of = PackKey {
        author: ann,
        id: "anns".into(),
    };
    let mut body = holding("bobs", mods.clone());
    if let PackBody::Listed(c) = &mut body {
        c.forked_from = Some(of.clone());
    }
    let fork = on_relay(bob, "bobs", NOW, body);
    let anns = on_relay(ann, "anns", NOW, holding("Anns", mods));
    let (mut l, _) = ready("Me");
    l.update(Msg::Follows(Ok(vec![bob])));
    l.update(Msg::Tab(Tab::Mods));
    catalog_of_packs(&mut l, vec![fork.clone(), anns.clone()]);
    let at = PackRef {
        by: Some(ann),
        id: "anns".into(),
    };
    let asked = |fx: Vec<Effect>| {
        let found = fx.into_iter().find_map(|e| match e {
            Effect::Packs(PackEffect::Forks { token, also, .. }) => Some((token, also)),
            _ => None,
        });
        found.expect("a query for forks")
    };
    let (token, also) = asked(l.update(pack(PackMsg::Open(Some(at)))));
    assert!(also.contains(&fork.key()), "one known may be gone");
    let shown = |l: &Lobby| l.forks_of(&l.open_pack().unwrap()).len();
    assert_eq!(shown(&l), 1);
    let gone = on_relay(bob, "bobs", NOW + 1, PackBody::Withdrawn);
    let result = Ok(vec![gone]);
    l.update(pack(PackMsg::Forks { token, result }));
    assert_eq!(shown(&l), 0);

    let refresh = |l: &mut Lobby| {
        let fx = l.update(pack(PackMsg::Refresh));
        let [Effect::Packs(PackEffect::Catalog { token, .. })] = &fx[..] else {
            panic!("{fx:?}")
        };
        l.update(pack(PackMsg::Catalog {
            token: *token,
            result: Ok(Vec::new()),
        }))
    };
    let (token, _) = asked(refresh(&mut l));
    assert_eq!(l.open_pack().unwrap().name, "Anns", "the page stays");
    let result = Err("no answer".into());
    l.update(pack(PackMsg::Forks { token, result }));
    assert!(l.forks_failed().is_some());
    refresh(&mut l);
    assert!(l.is_asking_forks() && l.forks_failed().is_none());
}

fn dm(from: PublicKey, to: PublicKey, text: &str, at: u64) -> Dm {
    Dm::new(from, to, text, at).unwrap()
}

fn arrives(l: &mut Lobby, m: &Dm) -> Vec<Effect> {
    l.update(Msg::Dms(DmMsg::Arrived(m.clone())))
}

fn says(l: &Lobby, peer: &PublicKey) -> Vec<String> {
    l.talk(peer).iter().map(|m| m.dm.text.clone()).collect()
}

fn sent_dm(fx: &[Effect]) -> Dm {
    match fx {
        [Effect::Dms(DmEffect::Send(m))] => m.clone(),
        _ => panic!("{fx:?}"),
    }
}

/// Types a message in the open conversation and sends it.
fn writes(l: &mut Lobby, text: &str) -> Dm {
    l.update(Msg::Dms(DmMsg::Input(text.into())));
    sent_dm(&l.update(Msg::Dms(DmMsg::Send)))
}

#[test]
fn a_dm_that_fails_is_sent_again_as_the_same_message() {
    let (mut l, me) = ready("Me");
    let ann = Identity::generate().public_key();
    l.update(Msg::Dms(DmMsg::Open(ann)));
    assert_eq!(l.page(), Page::Messages);
    assert!(l.update(Msg::Dms(DmMsg::Send)).is_empty(), "nothing typed");
    let first = writes(&mut l, "gg");
    assert_eq!((first.from, first.to, l.dm_input()), (me, ann, ""));
    let second = writes(&mut l, "gg");
    assert_ne!(first.id, second.id, "the same words in the same second");
    assert_eq!(l.talk(&ann)[0].delivery, Delivery::Sending);

    let result = |id, result| {
        Msg::Dms(DmMsg::Sent {
            peer: ann,
            id,
            result,
        })
    };
    l.update(result(first.id, Err("no relay".into())));
    l.update(result(second.id, Ok(true)));
    let state =
        |l: &Lobby| -> Vec<Delivery> { l.talk(&ann).iter().map(|m| m.delivery.clone()).collect() };
    let failed = Delivery::Failed("no relay".into());
    assert_eq!(state(&l), [failed, Delivery::Done]);
    let retry = |id| Msg::Dms(DmMsg::Retry(id));
    assert!(l.update(retry(second.id)).is_empty());
    assert_eq!(sent_dm(&l.update(retry(first.id))), first);
    // the relay's copy comes before the answer
    arrives(&mut l, &first);
    l.update(result(first.id, Err("late".into())));
    assert_eq!(state(&l), [Delivery::Done, Delivery::Done]);

    l.update(Msg::Dms(DmMsg::Input("kept".into())));
    l.update(Msg::Connected(Err("down".into())));
    assert!(l.update(Msg::Dms(DmMsg::Send)).is_empty());
    assert_eq!(l.dm_input(), "kept");
}

#[test]
fn dms_go_on_in_a_room() {
    let (mut w, hk, gk) = seated();
    w.send(gk, open_profile(hk));
    w.send(gk, Msg::Dms(DmMsg::Open(hk)));
    assert_eq!(w.get(&gk).page(), Page::Messages);
    w.send(gk, Msg::Tab(Tab::Room));
    assert_eq!(w.get(&gk).page(), Page::Room);
    w.send(gk, Msg::Tab(Tab::Messages));
    w.send(hk, Msg::Start);
    w.send(hk, Msg::BtmStarted(Ok(())));
    assert_eq!(w.get(&gk).page(), Page::Match);
    w.send(gk, Msg::Dms(DmMsg::Open(hk)));
    assert_eq!(w.get(&gk).page(), Page::Match, "not over a match");
}

/// The relays' answer about older messages.
fn history(all: &[Dm], complete: bool) -> Msg {
    Msg::Dms(DmMsg::History {
        generation: 1,
        result: Ok((all.to_vec(), complete)),
    })
}

/// A lobby that has heard all the relays kept, and is friends with `ann`.
fn caught_up(ann: PublicKey) -> (Lobby, PublicKey) {
    let (mut l, me) = ready("Me");
    l.update(Msg::Follows(Ok(vec![ann])));
    l.update(Msg::Followers(Ok(vec![ann])));
    l.update(history(&[], true));
    (l, me)
}

fn key() -> PublicKey {
    Identity::generate().public_key()
}

#[test]
fn a_dm_is_unread_until_its_conversation_is_open() {
    let ann = key();
    let (mut l, me) = caught_up(ann);
    let first = dm(ann, me, "one", NOW);
    assert_eq!(kinds(&arrives(&mut l, &first)), ["profiles", "attention"]);
    assert!(arrives(&mut l, &first).is_empty(), "from a second relay");
    // delivered out of order; the name was asked for already
    let zero = dm(ann, me, "zero", NOW - 1);
    assert_eq!(kinds(&arrives(&mut l, &zero)), ["attention"]);
    assert_eq!(says(&l, &ann), ["zero", "one"]);
    assert_eq!(l.unread_dms(), 2);

    l.update(Msg::Tab(Tab::Messages));
    assert_eq!(l.unread_dms(), 2, "only listed");
    let fx = l.update(Msg::Dms(DmMsg::Open(ann)));
    assert!(
        matches!(&fx[..], [Effect::Dms(DmEffect::MarkRead(pk, ids))]
            if *pk == ann && ids == &[zero.id, first.id]),
        "{fx:?}"
    );
    assert_eq!(l.unread_dms(), 0);
    let two = dm(ann, me, "two", NOW + 1);
    assert_eq!(kinds(&arrives(&mut l, &two)), ["dm-mark"]);

    // a profile over the conversation hides it
    l.update(open_profile(ann));
    arrives(&mut l, &dm(ann, me, "three", NOW + 2));
    assert_eq!(l.unread_dms(), 1);
    assert_eq!(kinds(&l.update(BACK)), ["dm-mark"]);
    assert_eq!((l.page(), l.unread_dms()), (Page::Messages, 0));
}

#[test]
fn a_dm_in_an_open_conversation_waits_for_the_player_to_look() {
    let ann = key();
    let (mut l, me) = caught_up(ann);
    l.update(Msg::Dms(DmMsg::Open(ann)));
    l.update(Msg::Focused(false));
    let fx = arrives(&mut l, &dm(ann, me, "now?", NOW));
    assert_eq!(kinds(&fx), ["attention", "notify"]);
    assert_eq!(l.unread_dms(), 1);
    assert_eq!(kinds(&l.update(Msg::Focused(true))), ["dm-mark"]);
    assert_eq!(l.unread_dms(), 0);
}

#[test]
fn a_dm_that_was_late_is_still_unread() {
    let ann = key();
    let (mut l, me) = caught_up(ann);
    l.update(Msg::Dms(DmMsg::Open(ann)));
    arrives(&mut l, &dm(ann, me, "first", NOW - 900));
    writes(&mut l, "are you there?");
    l.update(Msg::Tab(Tab::Games));
    // sent again after it failed, so it has the time of the first try
    let fx = arrives(&mut l, &dm(ann, me, "on my way", NOW - 600));
    assert_eq!(kinds(&fx), ["attention"]);
    assert_eq!(says(&l, &ann), ["first", "on my way", "are you there?"]);
    assert_eq!(l.unread_dms(), 1);
}

#[test]
fn what_the_relays_kept_comes_quietly() {
    let (mut l, me) = ready("Me");
    let [ann, bob] = [key(), key()];
    l.update(Msg::Follows(Ok(vec![ann, bob])));
    l.update(Msg::Followers(Ok(vec![ann, bob])));
    let read = dm(ann, me, "read", NOW - 500);
    l.update(Msg::Dms(DmMsg::Read([(ann, vec![read.id])].into())));
    for n in 0..5 {
        let fx = arrives(&mut l, &dm(bob, me, "old", NOW - 400 + n));
        assert!(fx.is_empty(), "{fx:?}");
    }
    let all = [read, dm(ann, me, "not yet", NOW - 300)];
    let old = Msg::Dms(DmMsg::History {
        generation: 0,
        result: Ok((all.to_vec(), true)),
    });
    l.update(old);
    assert!(l.talk(&ann).is_empty(), "of an older connection");
    let fx = l.update(history(&all, true));
    assert!(
        matches!(&fx[..], [Effect::FetchProfiles(k)] if k.len() == 2),
        "both at once: {fx:?}"
    );
    let (contacts, strangers) = l.dm_talks();
    let peers: Vec<_> = contacts.iter().map(|r| (r.peer, r.unread)).collect();
    assert_eq!(peers, [(ann, 1), (bob, 5)]);
    assert!(strangers.is_empty());
}

#[test]
fn older_dms_are_asked_for_again_when_a_relay_is_back() {
    let relays = |on: bool| {
        let state = |url: &str, connected| lobby_core::client::RelayState {
            url: url.into(),
            connected,
        };
        Msg::Relays(vec![state("ws://a", true), state("ws://b", on)])
    };
    let (mut l, _) = ready("Me");
    assert!(l.update(relays(false)).is_empty());
    l.update(history(&[], false));
    assert!(l.dm_history_failed().is_some());
    assert_eq!(
        kinds(&l.update(relays(true))),
        ["note-opened", "dm-history"]
    );
    assert!(l.dm_history_failed().is_none());

    // gone and back before the answer
    l.update(relays(false));
    assert_eq!(kinds(&l.update(relays(true))), ["note-opened"]);
    assert_eq!(kinds(&l.update(history(&[], false))), ["dm-history"]);
    assert!(l.update(history(&[], true)).is_empty());
    l.update(relays(false));
    assert_eq!(
        kinds(&l.update(relays(true))),
        ["note-opened"],
        "nothing is missing"
    );
}

#[test]
fn a_strangers_dm_asks_for_nothing_until_it_is_answered() {
    let (mut l, me) = caught_up(key());
    let eve = key();
    let fx = arrives(&mut l, &dm(eve, me, "buy this", NOW));
    assert_eq!(kinds(&fx), ["profiles", "users"]);
    assert_eq!(l.unread_dms(), 0);
    let (contacts, strangers) = l.dm_talks();
    assert!(contacts.is_empty());
    assert_eq!((strangers[0].peer, strangers[0].unread), (eve, 1));

    l.update(Msg::Dms(DmMsg::Open(eve)));
    assert!(l.shows_dm_requests() && l.is_dm_request(&eve));
    writes(&mut l, "no");
    assert!(!l.shows_dm_requests() && !l.is_dm_request(&eve));
    assert_eq!(l.dm_talks().0[0].peer, eve);
    // also once the answer is too old to be kept
    l.update(Msg::Dms(DmMsg::Close));
    for n in 0..TALK_MAX as u64 {
        arrives(&mut l, &dm(eve, me, "but", NOW + 2 + n));
    }
    assert!(l.talk(&eve).iter().all(|m| m.dm.from == eve));
    assert_eq!(l.unread_dms(), TALK_MAX);
}

#[test]
fn a_dm_from_somebody_only_followed_or_following_is_a_request() {
    let ann = key();
    let (mut l, me) = caught_up(ann);
    let [followed, follower] = [key(), key()];
    l.update(Msg::Follows(Ok(vec![ann, followed])));
    l.update(Msg::Followers(Ok(vec![ann, follower])));
    let asked = [
        (followed, vec!["profiles", "followers"]),
        (follower, vec!["profiles", "users"]),
    ];
    for (pk, asks) in asked {
        let fx = arrives(&mut l, &dm(pk, me, "hi", NOW));
        assert_eq!(kinds(&fx), asks);
        assert!(l.is_dm_request(&pk));
    }
    assert_eq!((l.dm_talks().1.len(), l.unread_dms()), (2, 0));

    let more = arrives(&mut l, &dm(followed, me, "there?", NOW + 1));
    assert!(more.is_empty(), "asked already");
    let fx = l.update(Msg::Followers(Ok(vec![ann, follower, followed])));
    assert!(kinds(&fx).contains(&"attention"), "{fx:?}");
    assert!(!l.is_dm_request(&followed), "a friend now");
    assert_eq!(l.unread_dms(), 2);

    // writing first is no request
    l.update(Msg::Dms(DmMsg::ShowRequests(true)));
    let bob = key();
    l.update(Msg::Dms(DmMsg::Open(bob)));
    assert!(!l.shows_dm_requests() && !l.is_dm_request(&bob));
    writes(&mut l, "a game?");
    let fx = arrives(&mut l, &dm(bob, me, "yes", NOW + 1));
    assert!(!kinds(&fx).contains(&"attention"), "it is on the screen");
    assert!(!l.is_dm_request(&bob));
}

#[test]
fn a_dm_without_a_copy_of_ones_own_says_so() {
    let ann = key();
    let (mut l, _) = caught_up(ann);
    l.update(Msg::Dms(DmMsg::Open(ann)));
    let id = writes(&mut l, "hi").id;
    l.update(Msg::Dms(DmMsg::Sent {
        peer: ann,
        id,
        result: Ok(false),
    }));
    assert_eq!(l.talk(&ann)[0].delivery, Delivery::Done);
    assert!(l.notice().unwrap().contains("your own copy"));
}

#[test]
fn strangers_cannot_push_out_a_friends_conversation() {
    let (mut l, me) = ready("Me");
    let [ann, followed] = [key(), key()];
    let mut all = vec![
        dm(ann, me, "old", NOW - 9000),
        dm(followed, me, "older", NOW - 9001),
    ];
    all.extend((0..TALKS_MAX as u64 + 5).map(|n| dm(key(), me, "spam", NOW - 1000 + n)));
    // the relays can send them before the follow list
    l.update(history(&all, true));
    l.update(Msg::Follows(Ok(vec![ann, followed])));
    assert_eq!(l.dm_talks().1.len(), TALKS_MAX + 5, "all are kept");
    l.update(Msg::Followers(Ok(vec![ann])));
    let (contacts, requests) = l.dm_talks();
    assert_eq!((contacts.len(), requests.len()), (1, TALKS_MAX - 1));
    assert_eq!(says(&l, &ann), ["old"]);
    assert_eq!(says(&l, &followed), ["older"]);
}

#[test]
fn a_blocked_players_dms_are_dropped_until_they_are_unblocked() {
    let ann = key();
    let (mut l, me) = caught_up(ann);
    let hi = dm(ann, me, "hi", NOW);
    arrives(&mut l, &hi);
    l.update(Msg::Dms(DmMsg::Open(ann)));
    let fx = l.update(Msg::Block(ann));
    assert_eq!(kinds(&fx), ["save", "unfollow"]);
    assert!(matches!(&fx[0], Effect::SaveSettings(s) if s.blocked == [ann]));
    assert!(l.update(Msg::Block(ann)).is_empty(), "once");
    assert_eq!(l.open_talk(), None);

    let more = dm(ann, me, "hello?", NOW + 1);
    assert!(arrives(&mut l, &more).is_empty());
    l.update(history(&[hi.clone(), more.clone()], true));
    assert!(l.talk(&ann).is_empty());
    let (contacts, requests) = l.dm_talks();
    assert!(contacts.is_empty() && requests.is_empty());
    l.update(Msg::Dms(DmMsg::Open(ann)));
    assert_eq!(l.open_talk(), None);
    assert!(l.update(Msg::FollowBack(ann)).is_empty());
    assert!(l.notice().is_some());

    let fx = l.update(Msg::Unblock(ann));
    assert_eq!(kinds(&fx), ["save", "dm-history"]);
    assert!(l.blocked().is_empty());
    l.update(history(&[hi, more], true));
    assert_eq!(says(&l, &ann), ["hi", "hello?"]);

    assert!(l.update(Msg::Block(me)).is_empty(), "not oneself");
}

#[test]
fn a_followed_player_counts_as_a_friend_until_the_followers_are_known() {
    let (mut l, me) = ready("Me");
    let [ann, eve] = [key(), key()];
    arrives(&mut l, &dm(eve, me, "spam", NOW));
    let fx = l.update(Msg::Follows(Ok(vec![ann])));
    assert!(!kinds(&fx).contains(&"attention"), "{fx:?}");
    arrives(&mut l, &dm(ann, me, "hi", NOW));
    l.update(Msg::Followers(Err("no answer".into())));
    assert_eq!(l.unread_dms(), 1);
    assert!(!l.is_dm_request(&ann) && l.is_dm_request(&eve));

    // a message can come before the follows
    let (mut l, me) = ready("Me");
    let fx = arrives(&mut l, &dm(ann, me, "hi", NOW));
    assert!(!kinds(&fx).contains(&"attention"), "{fx:?}");
    let fx = l.update(Msg::Follows(Ok(vec![ann])));
    assert!(kinds(&fx).contains(&"attention"), "{fx:?}");
}

#[test]
fn a_player_blocked_before_the_follows_came_is_unfollowed() {
    let (mut l, _) = ready("Me");
    let [ann, bob, eve] = [key(), key(), key()];
    for pk in [bob, eve] {
        assert_eq!(kinds(&l.update(Msg::Block(pk))), ["save"]);
    }
    let unfollowed = |fx: Vec<Effect>| {
        let keys = fx.iter().filter_map(|e| match e {
            Effect::Unfollow(pk) => Some(*pk),
            _ => None,
        });
        keys.collect::<Vec<_>>()
    };
    let fx = l.update(Msg::Follows(Ok(vec![ann, bob, eve])));
    assert_eq!(unfollowed(fx), [bob], "one at a time");
    assert_eq!(
        unfollowed(l.update(Msg::Follows(Ok(vec![ann, eve])))),
        [eve]
    );
    assert!(unfollowed(l.update(Msg::Follows(Ok(vec![ann])))).is_empty());
}

#[test]
fn an_unblock_during_a_history_question_asks_once_more() {
    let (mut l, _) = ready("Me");
    let bob = key();
    l.update(Msg::Block(bob));
    assert_eq!(
        kinds(&l.update(Msg::Unblock(bob))),
        ["save"],
        "asking already"
    );
    assert_eq!(kinds(&l.update(history(&[], true))), ["dm-history"]);
    assert!(l.update(history(&[], true)).is_empty());
}

#[test]
fn a_blocked_player_cannot_ask_to_join() {
    let (mut w, hk, gk) = ask_under(JoinRule::Friends, false, false);
    assert_eq!(guest_phase(&w, &gk), WAITING);
    w.send(hk, Msg::Block(gk));
    assert!(w.get(&hk).request_rows().is_empty());
    assert_ne!(guest_phase(&w, &gk), WAITING);

    // nor under a rule that lets everyone in
    w.send(hk, Msg::JoinRule(JoinRule::Everyone));
    let game = w.get(&gk).games()[0].game.clone();
    w.send(gk, Msg::Join { game, host: hk });
    let token = token_of(&w.take(&gk));
    let result = Ok(net(50000));
    w.send(gk, Msg::Discovered { token, result });
    assert!(w.get(&hk).request_rows().is_empty());
    assert!(w.get(&hk).seats().iter().all(|s| s.pubkey != Some(gk)));

    w.send(gk, Msg::Block(hk));
    assert!(w.get(&gk).games().is_empty(), "a blocked host's game");
}

#[test]
fn a_player_blocked_before_the_room_opened_cannot_join() {
    let (host, hk) = ready("Hostess");
    let (guest, gk) = ready("Guest");
    let mut w = World::new(vec![(host, hk), (guest, gk)]);
    w.send(hk, Msg::Block(gk));
    w.send(hk, Msg::OpenHostForm);
    w.take(&hk);
    w.send(hk, Msg::HostJoinRule(JoinRule::Everyone));
    w.send(hk, Msg::CreateRoom);
    let token = token_of(&w.take(&hk));
    let result = Ok(net(40000));
    w.send(hk, Msg::Discovered { token, result });
    let game = w.get(&gk).games()[0].game.clone();
    w.send(gk, Msg::Join { game, host: hk });
    let token = token_of(&w.take(&gk));
    let result = Ok(net(50000));
    w.send(gk, Msg::Discovered { token, result });
    assert_ne!(guest_phase(&w, &gk), Some(GuestPhase::Seated));
    assert!(w.get(&hk).seats().iter().all(|s| s.pubkey != Some(gk)));
}

#[test]
fn blocking_a_guest_takes_them_out_of_the_open_room() {
    let (mut w, hk, gk) = seated();
    w.send(gk, Msg::ChatInput("hello".into()));
    w.send(gk, Msg::SendChat);
    assert_eq!(w.get(&hk).chat().len(), 1);
    w.send(hk, Msg::Block(gk));
    assert!(w.get(&hk).chat().is_empty());
    assert!(w.get(&hk).seats().iter().all(|s| s.pubkey != Some(gk)));
    assert_ne!(guest_phase(&w, &gk), Some(GuestPhase::Seated));
}

#[test]
fn blocking_a_guest_in_a_match_leaves_the_match_alone() {
    let (mut w, hk, gk) = seated();
    w.send(hk, Msg::Start);
    w.send(hk, Msg::BtmStarted(Ok(())));
    w.send(hk, Msg::Block(gk));
    assert!(w.get(&hk).seats().iter().any(|s| s.pubkey == Some(gk)));
    assert_eq!(w.get(&gk).page(), Page::Match);
}

#[test]
fn a_blocked_players_comments_are_hidden() {
    let (mut l, _, of, _) = on_a_mods_page(&Identity::generate());
    let (eve, bob) = (Identity::generate(), Identity::generate());
    let bait = commented(&of, &eve, "bait", NOW - 9);
    let answer = replied(&of, Some(&bait), &bob, "answer", NOW - 8);
    let fine = commented(&of, &bob, "fine", NOW - 7);
    let more = replied(&of, Some(&fine), &eve, "more", NOW - 6);
    let alone = commented(&of, &eve, "alone", NOW - 5);
    read_comments(&mut l, &of, vec![bait, answer, fine, more, alone], vec![]);
    assert_eq!(l.comment_count(&of), 5);
    l.update(Msg::Block(eve.public_key()));
    assert_eq!(l.comment_count(&of), 2);
    let below = |top: Option<&str>, replies: &[&str]| {
        let replies = replies.iter().map(|s| s.to_string()).collect();
        (top.map(str::to_string), replies)
    };
    let shown = [below(Some("fine"), &[]), below(None, &["answer"])];
    assert_eq!(talks(&l, &of), shown);
    let blocked: Vec<bool> = l.talks(&of).iter().map(|t| t.is_top_blocked).collect();
    assert_eq!(blocked, [false, true]);
    l.update(Msg::Unblock(eve.public_key()));
    assert_eq!(talks(&l, &of).len(), 3);
}

#[test]
fn comments_by_those_who_never_opened_the_lobby_are_folded_away() {
    let author = Identity::generate();
    let (mut l, _, of, _) = on_a_mods_page(&author);
    let [friend, user, spammer, unknown] = [(); 4].map(|()| Identity::generate());
    l.update(Msg::Follows(Ok(vec![friend.public_key()])));
    let asked = commented(&of, &spammer, "asked", NOW - 9);
    let comments = vec![
        commented(&of, &friend, "friend", NOW - 1),
        commented(&of, &user, "user", NOW - 2),
        commented(&of, &unknown, "unknown", NOW - 3),
        commented(&of, &spammer, "spam", NOW - 4),
        commented(&of, &author, "author", NOW - 5),
        replied(&of, Some(&asked), &user, "answer", NOW - 6),
        replied(&of, Some(&asked), &spammer, "more spam", NOW - 7),
        asked,
    ];
    let fx = read_comments(&mut l, &of, comments, Vec::new());
    assert_eq!(kinds(&fx), ["profiles", "users", "mod-comment-details"]);
    assert!(l.hidden_comments(&of).is_empty(), "until it is known");
    l.update(Msg::Users(HashMap::from([
        (friend.public_key(), false),
        (author.public_key(), false),
        (user.public_key(), true),
        (spammer.public_key(), false),
    ])));
    let top = |s: &str| (Some(s.to_string()), Vec::<String>::new());
    let answered = (Some("asked".to_string()), vec!["answer".to_string()]);
    assert_eq!(
        talks(&l, &of),
        [
            top("friend"),
            top("author"),
            top("user"),
            top("unknown"),
            answered
        ]
    );
    let hidden: Vec<&str> = l.hidden_comments(&of).iter().map(|c| &c.text[..]).collect();
    assert_eq!(hidden, ["spam", "more spam"]);
    assert_eq!(l.comment_count(&of), 6);
    assert!(!l.never_opened(&friend.public_key()), "a lost note");
    assert!(!l.never_opened(&unknown.public_key()));

    l.update(comment(&of, CommentMsg::ShowOutsiders(true)));
    assert!(l.thread(&of).unwrap().show_outsiders);
    assert_eq!(talks(&l, &of).len(), 5, "they stay apart");
}

#[test]
fn a_stranger_who_writes_is_checked_for_the_lobby() {
    let ann = key();
    let (mut l, me) = caught_up(ann);
    let eve = key();
    assert_eq!(
        kinds(&arrives(&mut l, &dm(ann, me, "hi", NOW))),
        ["profiles", "attention"],
        "someone followed isn't"
    );
    let fx = arrives(&mut l, &dm(eve, me, "buy this", NOW));
    assert!(
        matches!(&fx[..], [Effect::FetchProfiles(_), Effect::CheckUsers(k)] if k == &[eve]),
        "{fx:?}"
    );
    assert!(!l.never_opened(&eve), "not known yet");
    l.update(Msg::Users(HashMap::from([(eve, false)])));
    assert!(l.never_opened(&eve));

    // they may have opened it since
    let fx = l.update(Msg::Dms(DmMsg::Open(eve)));
    assert_eq!(kinds(&fx), ["dm-mark", "users"]);
    l.update(Msg::Users(HashMap::from([(eve, true)])));
    l.update(Msg::Users(HashMap::from([(eve, false)])));
    assert!(!l.never_opened(&eve), "one relay lacks the note");
}

#[test]
fn a_reply_that_was_answered_is_shown_with_the_answer() {
    let author = Identity::generate();
    let (mut l, _, of, _) = on_a_mods_page(&author);
    let [user, outsider] = [(); 2].map(|()| Identity::generate());
    let top = commented(&of, &user, "top", NOW - 9);
    let middle = replied(&of, Some(&top), &outsider, "middle", NOW - 8);
    let answer = replied(&of, Some(&middle), &user, "answer", NOW - 7);
    let spam = replied(&of, Some(&middle), &outsider, "spam", NOW - 6);
    let comments = vec![top, middle, answer, spam];
    read_comments(&mut l, &of, comments, Vec::new());
    l.update(Msg::Users(HashMap::from([(outsider.public_key(), false)])));
    let replies = vec!["middle".to_string(), "answer".to_string()];
    assert_eq!(talks(&l, &of), [(Some("top".to_string()), replies)]);
    assert_eq!((l.comment_count(&of), l.hidden_comments(&of).len()), (3, 1));
}

#[test]
fn many_strangers_are_checked_in_few_questions() {
    let (mut l, me) = caught_up(key());
    let asked = |fx: &[Effect]| -> Vec<Vec<PublicKey>> {
        let all = fx.iter().filter_map(|e| match e {
            Effect::CheckUsers(k) => Some(k.clone()),
            _ => None,
        });
        all.collect()
    };
    let spammers: Vec<PublicKey> = (0..40).map(|_| key()).collect();
    let mut questions = Vec::new();
    for pk in &spammers {
        questions.extend(asked(&arrives(&mut l, &dm(*pk, me, "spam", NOW))));
    }
    assert_eq!(questions, [vec![spammers[0]]]);
    // no relay gave a whole answer
    let rest = asked(&l.update(Msg::Users(HashMap::new())));
    assert_eq!((rest.len(), rest[0].len()), (1, 39));
    let all = rest[0].iter().map(|pk| (*pk, false)).collect();
    assert!(l.update(Msg::Users(all)).is_empty());
    assert!(!l.never_opened(&spammers[0]));
    // the first one is asked about again
    let fx = l.update(Msg::Dms(DmMsg::Open(spammers[0])));
    assert_eq!(asked(&fx), [vec![spammers[0]]]);
    // also when the connection that was asked is gone
    let fx = l.update(Msg::Connected(Ok(2)));
    assert!(asked(&fx).is_empty());
    let fx = arrives(&mut l, &dm(spammers[0], me, "more", NOW + 1));
    assert!(asked(&fx).is_empty(), "with the history");
    let fx = l.update(Msg::Dms(DmMsg::History {
        generation: 2,
        result: Ok((Vec::new(), true)),
    }));
    assert_eq!(asked(&fx), [vec![spammers[0]]]);
}

#[test]
fn a_friend_whose_note_was_lost_is_not_marked_or_hidden() {
    let ann = key();
    let (mut l, me) = ready("Me");
    l.update(history(&[], true));
    arrives(&mut l, &dm(ann, me, "hi", NOW));
    l.update(Msg::Users(HashMap::from([(ann, false)])));
    assert!(l.never_opened(&ann) && l.is_outsider(&ann));
    l.update(Msg::Follows(Ok(vec![ann])));
    assert!(!l.never_opened(&ann) && !l.is_outsider(&ann));
    l.update(Msg::Followers(Ok(vec![ann])));
    assert!(!l.never_opened(&ann) && !l.is_dm_request(&ann));
    // no longer followed
    l.update(Msg::Follows(Ok(Vec::new())));
    assert!(l.never_opened(&ann));
}

/// The notifications among these effects.
fn notes(fx: &[Effect]) -> Vec<&str> {
    fx.iter()
        .filter_map(|e| match e {
            Effect::Notify(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn named(pk: PublicKey, name: &str) -> Msg {
    Msg::Profiles(HashMap::from([(
        pk,
        Profile {
            pubkey: pk,
            name: Some(name.into()),
            picture: None,
        },
    )]))
}

#[test]
fn a_friends_message_notifies_a_player_in_another_window() {
    let ann = key();
    let (mut l, me) = caught_up(ann);
    l.update(named(ann, "Ann"));
    let fx = arrives(&mut l, &dm(ann, me, "seen", NOW));
    assert!(notes(&fx).is_empty(), "the window has the focus");

    l.update(Msg::Focused(false));
    let fx = arrives(&mut l, &dm(ann, me, "one", NOW + 1));
    assert_eq!(notes(&fx), ["Ann sent you a message"]);
    let fx = arrives(&mut l, &dm(ann, me, "two", NOW + 2));
    assert_eq!(kinds(&fx), ["attention"], "not one for each line");
    l.update(Msg::Tick(NOW + 30));
    let fx = arrives(&mut l, &dm(ann, me, "three", NOW + 30));
    assert_eq!(notes(&fx).len(), 1);

    let fx = arrives(&mut l, &dm(key(), me, "spam", NOW + 30));
    assert!(notes(&fx).is_empty(), "a request is quiet");

    l.update(Msg::Tick(NOW + 90));
    assert_eq!(kinds(&l.update(Msg::Notifications(false))), ["save"]);
    let fx = arrives(&mut l, &dm(ann, me, "four", NOW + 90));
    assert_eq!(kinds(&fx), ["attention"]);
}

#[test]
fn a_muted_kind_is_quiet_and_the_others_are_not() {
    let (w, hk, _) = ask_under(JoinRule::Friends, false, false);
    let open = w.get(&hk).games()[0].clone();
    let (mut l, me) = caught_up(hk);
    l.update(named(hk, "Ann"));
    l.update(Msg::Focused(false));

    let fx = l.update(Msg::NotifyOf(News::Message, false));
    assert_eq!(kinds(&fx), ["save"]);
    let fx = arrives(&mut l, &dm(hk, me, "one", NOW));
    assert_eq!(kinds(&fx), ["attention"]);
    let fx = l.update(Msg::Listing(open));
    assert_eq!(notes(&fx), ["Ann is hosting a game"]);

    l.update(Msg::NotifyOf(News::Message, true));
    let fx = arrives(&mut l, &dm(hk, me, "two", NOW + 1));
    assert_eq!(notes(&fx), ["Ann sent you a message"]);
}

#[test]
fn a_host_and_a_guest_in_other_windows_hear_of_each_other() {
    let (mut w, hk, gk) = ask_under(JoinRule::Nobody, false, false);
    w.send(gk, Msg::Leave);
    w.send(hk, Msg::Focused(false));
    w.send(gk, Msg::Focused(false));
    w.take(&hk);
    let game = w.get(&gk).games()[0].game.clone();
    w.send(gk, Msg::Join { game, host: hk });
    let token = token_of(&w.take(&gk));
    let result = Ok(net(50000));
    w.send(gk, Msg::Discovered { token, result });
    assert_eq!(
        notes(&w.take(&hk)),
        [format!("{} asks to join your game", short_npub(&gk))]
    );
    assert!(notes(&w.take(&gk)).is_empty());
    w.send(hk, Msg::AcceptRequest(gk));
    assert_eq!(
        notes(&w.take(&gk)),
        [format!("{} let you into the game", short_npub(&hk))]
    );
    assert!(
        notes(&w.take(&hk)).is_empty(),
        "the host let them in itself"
    );
}

#[test]
fn a_guest_who_need_not_ask_is_announced() {
    let (mut w, hk, gk) = ask_under(JoinRule::Everyone, false, false);
    w.send(gk, Msg::Leave);
    w.send(hk, Msg::Focused(false));
    w.take(&hk);
    let game = w.get(&gk).games()[0].game.clone();
    w.send(gk, Msg::Join { game, host: hk });
    let token = token_of(&w.take(&gk));
    let result = Ok(net(50000));
    w.send(gk, Msg::Discovered { token, result });
    let said = format!("{} joined your game", short_npub(&gk));
    assert_eq!(notes(&w.take(&hk)), [said], "not the name it gave itself");

    // another key is as quiet as the same one would be
    let (other, ok) = ready("Other");
    w.add(other, ok);
    let listing = w.get(&hk).games()[0].clone();
    let game = listing.game.clone();
    w.send(ok, Msg::Listing(listing));
    w.send(ok, Msg::Join { game, host: hk });
    let token = token_of(&w.take(&ok));
    let result = Ok(net(50001));
    w.send(ok, Msg::Discovered { token, result });
    assert_eq!(guest_phase(&w, &ok), Some(GuestPhase::Seated));
    assert!(notes(&w.take(&hk)).is_empty());
}

#[test]
fn a_window_that_opened_behind_another_notifies() {
    let ann = key();
    let me = key();
    let (mut l, _) = Lobby::new("/cfg".into(), settings("Me"), me, NOW);
    l.update(Msg::Connected(Ok(1)));
    l.update(Msg::Follows(Ok(vec![ann])));
    l.update(Msg::Followers(Ok(vec![ann])));
    let fx = arrives(&mut l, &dm(ann, me, "hi", NOW));
    assert_eq!(notes(&fx).len(), 1, "no focus was ever reported");
}

#[test]
fn a_friends_new_game_is_announced_once() {
    let (w, hk, _) = ask_under(JoinRule::Friends, false, false);
    let open = w.get(&hk).games()[0].clone();
    let (mut l, _) = caught_up(hk);
    l.update(named(hk, "Ann"));
    l.update(Msg::Focused(false));

    let mut strangers = open.clone();
    strangers.host = key();
    assert!(l.update(Msg::Listing(strangers)).is_empty());
    let fx = l.update(Msg::Listing(open.clone()));
    assert_eq!(notes(&fx), ["Ann is hosting a game"]);
    l.update(Msg::Tick(NOW + 60));
    let mut again = open;
    again.created_at += 60;
    again.expires_at = Some(NOW + 180);
    assert!(l.update(Msg::Listing(again.clone())).is_empty());
    // the relays were away for so long that the board forgot it
    l.update(Msg::Tick(NOW + 600));
    assert!(l.games().is_empty());
    again.created_at = NOW + 600;
    again.expires_at = Some(NOW + 720);
    assert!(l.update(Msg::Listing(again.clone())).is_empty());
    assert_eq!(l.games().len(), 1);
    again.game = "00000000000000aa".into();
    assert_eq!(notes(&l.update(Msg::Listing(again))).len(), 1, "another");
}

#[test]
fn nothing_notifies_a_player_in_a_match() {
    let (mut w, hk, gk) = seated();
    w.send(gk, Msg::Follows(Ok(vec![hk])));
    w.send(gk, Msg::Followers(Ok(vec![hk])));
    w.send(gk, history(&[], true));
    w.send(gk, Msg::Focused(false));
    readies(&mut w, gk);
    w.send(hk, Msg::Start);
    w.send(hk, Msg::BtmStarted(Ok(())));
    w.take(&gk);
    w.send(gk, Msg::Dms(DmMsg::Arrived(dm(hk, gk, "gl", NOW))));
    assert!(notes(&w.take(&gk)).is_empty());
}

/// What the lobby asks for the newer versions of.
fn updates_asked(fx: &[Effect]) -> Vec<ModKey> {
    let asked = fx.iter().filter_map(|e| match e {
        Effect::Mods(ModEffect::Updates(of)) => Some(of.clone()),
        _ => None,
    });
    asked.flatten().collect()
}

fn history_of(of: &ModKey, listing: ModListing, versions: &[&ModVersion]) -> Msg {
    Msg::Mods(ModMsg::Updates {
        mods: vec![of.clone()],
        result: Ok((
            vec![listing],
            versions.iter().map(|v| (*v).clone()).collect(),
        )),
    })
}

/// The answer about who publishes a mod, which is all the relays know or not.
fn publishers(m: &InstalledMod, versions: &[&ModVersion], is_whole: bool) -> Msg {
    let versions = versions.iter().map(|v| (*v).clone()).collect();
    Msg::Mods(ModMsg::Publishers {
        digests: vec![m.digest],
        result: Ok((versions, is_whole)),
    })
}

fn found(m: &InstalledMod, versions: &[&ModVersion]) -> Msg {
    publishers(m, versions, true)
}

/// The names and newer versions of the mods with an update.
fn updates(l: &Lobby) -> Vec<(&str, &str)> {
    let all = l.mod_updates().iter();
    all.map(|u| (u.name.as_str(), u.row.label.version.as_str()))
        .collect()
}

#[test]
fn a_newer_version_of_an_installed_mod_is_told_of() {
    let (mut l, _) = ready("Me");
    let ann = Identity::generate();
    let [one, two, three] = ["1", "2", "3"].map(|v| a_mod("Keys", v));
    let (_, first) = published(&ann, &one, NOW - 9);
    let (listing, second) = published(&ann, &two, NOW - 5);
    assert!(updates_asked(&l.update(scanned(&[&one]))).is_empty());
    let fx = l.update(Msg::Follows(Ok(Vec::new())));
    assert!(kinds(&fx).contains(&"mod-publishers"), "who publishes it");
    let fx = l.update(found(&one, &[&first]));
    let [of] = &updates_asked(&fx)[..] else {
        panic!("{fx:?}")
    };
    assert_eq!((of.author, of.id.as_str()), (ann.public_key(), "keys"));
    assert!(
        updates_asked(&l.update(scanned(&[&one]))).is_empty(),
        "once"
    );

    l.update(Msg::Focused(false));
    let fx = l.update(history_of(of, listing, &[&second, &first]));
    assert_eq!(updates(&l), [("Keys", "2")]);
    assert!(notes(&fx).is_empty(), "the window shows it from its start");
    l.update(Msg::Mods(ModMsg::ShowUpdates));
    assert_eq!(l.page(), Page::Mods);
    let rows = l.mod_rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (&rows[0].offer, rows[0].label.digest),
        (&Offer::Update, two.digest)
    );

    // one that comes out while the lobby runs
    l.update(scanned(&[&one]));
    let fx = l.update(Msg::Tick(NOW + 2 * 60 * 60));
    assert!(kinds(&fx).contains(&"mod-publishers"), "is Ann still alone");
    assert_eq!(updates(&l), [("Keys", "2")], "until the answer");
    let fx = l.update(found(&one, &[&first]));
    assert_eq!(updates_asked(&fx), std::slice::from_ref(of));
    let (listing, third) = published(&ann, &three, NOW + 9);
    let fx = l.update(history_of(of, listing.clone(), &[&third]));
    assert_eq!(notes(&fx), ["Keys has an update"]);
    assert_eq!(updates(&l), [("Keys", "3")]);
    let fx = l.update(history_of(of, listing, &[&third]));
    assert!(notes(&fx).is_empty(), "told once");

    l.update(scanned(&[&one, &three]));
    assert!(updates(&l).is_empty(), "the newest is here");
}

#[test]
fn a_strangers_copy_of_a_mod_has_no_say_in_its_updates() {
    let (mut l, _) = ready("Me");
    let (ann, eve) = (Identity::generate(), Identity::generate());
    let (one, two) = (a_mod("Keys", "1"), a_mod("Keys", "2"));
    let (_, anns) = published(&ann, &one, NOW - 9);
    let (_, eves) = published(&eve, &one, NOW - 8);
    l.update(Msg::Follows(Ok(Vec::new())));
    l.update(scanned(&[&one]));
    let fx = l.update(found(&one, &[&anns, &eves]));
    assert!(updates_asked(&fx).is_empty(), "either may be its author");

    let fx = l.update(Msg::Follows(Ok(vec![ann.public_key()])));
    let [of] = &updates_asked(&fx)[..] else {
        panic!("{fx:?}")
    };
    assert_eq!(of.author, ann.public_key());
    let of_eve = ModKey {
        author: eve.public_key(),
        ..of.clone()
    };
    let (listing, newer) = published(&eve, &two, NOW);
    l.update(history_of(&of_eve, listing, &[&newer]));
    assert!(updates(&l).is_empty());
}

#[test]
fn an_older_version_is_no_update() {
    let (mut l, _) = ready("Me");
    let ann = Identity::generate();
    let (one, two) = (a_mod("Keys", "1"), a_mod("Keys", "2"));
    let (listing, first) = published(&ann, &one, NOW - 9);
    let (_, second) = published(&ann, &two, NOW - 5);
    l.update(Msg::Follows(Ok(vec![ann.public_key()])));
    l.update(scanned(&[&two]));
    let fx = l.update(found(&two, &[&second]));
    let of = &updates_asked(&fx)[0];
    // its author went back to the first, or the relays are behind
    l.update(history_of(of, listing, &[&first, &second]));
    assert!(updates(&l).is_empty());
}

#[test]
fn updates_are_asked_for_again_soon_after_no_relay_answered() {
    let (mut l, _) = ready("Me");
    let ann = Identity::generate();
    let one = a_mod("Keys", "1");
    let (_, first) = published(&ann, &one, NOW - 9);
    l.update(Msg::Follows(Ok(vec![ann.public_key()])));
    l.update(scanned(&[&one]));
    let mods = updates_asked(&l.update(found(&one, &[&first])));
    assert_eq!(mods.len(), 1);
    l.update(Msg::Mods(ModMsg::Updates {
        mods,
        result: Err("no relay answered".into()),
    }));
    assert_eq!(l.notice(), None, "nobody asked for it");
    assert!(updates_asked(&l.update(Msg::Tick(NOW + 60))).is_empty());
    assert_eq!(updates_asked(&l.update(Msg::Tick(NOW + 5 * 60))).len(), 1);
}

#[test]
fn a_lone_stranger_is_a_mods_publisher_only_by_the_word_of_every_relay() {
    let (mut l, _) = ready("Me");
    let (ann, eve) = (Identity::generate(), Identity::generate());
    let one = a_mod("Keys", "1");
    let (_, anns) = published(&ann, &one, NOW - 9);
    let (_, eves) = published(&eve, &one, NOW - 8);
    l.update(Msg::Follows(Ok(Vec::new())));
    l.update(scanned(&[&one]));
    let fx = l.update(publishers(&one, &[&eves], false));
    assert!(updates_asked(&fx).is_empty(), "Ann's relay said nothing");
    // nor by a later answer about the same mod, such as the download prompt's
    let versions = vec![eves.clone()];
    let digests = vec![one.digest];
    let fx = l.update(Msg::Mods(ModMsg::Found { digests, versions }));
    assert!(updates_asked(&fx).is_empty());

    let fx = l.update(Msg::Tick(NOW + 5 * 60));
    assert!(kinds(&fx).contains(&"mod-publishers"), "asked again");
    let fx = l.update(publishers(&one, &[&anns, &eves], true));
    assert!(updates_asked(&fx).is_empty());
}

#[test]
fn a_pack_has_no_say_in_whose_updates_a_mod_gets() {
    let (mut l, _) = ready("Me");
    let (ann, eve) = (Identity::generate(), Identity::generate());
    let one = a_mod("Keys", "1");
    let (_, anns) = published(&ann, &one, NOW - 9);
    let (_, eves) = published(&eve, &one, NOW - 8);
    l.update(Msg::Follows(Ok(vec![ann.public_key()])));
    l.update(scanned(&[&one]));
    let mut p = Pack::named("P", vec![RoomMod::new(one.digest)], &[]).unwrap();
    p.by = Some(eve.public_key());
    p.events.insert(one.digest, eves.id);
    does(&mut l, PackMsg::Installed(Box::new(p)));
    let fx = l.update(found(&one, &[&anns, &eves]));
    let asked = updates_asked(&fx);
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].author, ann.public_key());
}

#[test]
fn who_publishes_a_mod_is_asked_until_it_is_known() {
    let (mut l, _) = ready("Me");
    let one = a_mod("Keys", "1");
    let asks = |fx: Vec<Effect>| kinds(&fx).contains(&"mod-publishers");
    l.update(Msg::Follows(Ok(Vec::new())));
    assert!(asks(l.update(scanned(&[&one]))));
    let failed = || {
        Msg::Mods(ModMsg::Publishers {
            digests: vec![one.digest],
            result: Err("no relay answered".into()),
        })
    };
    let minutes = |n: u64| Msg::Tick(NOW + n * 60);
    l.update(failed());
    assert!(!asks(l.update(minutes(4))));
    assert!(asks(l.update(minutes(5))));
    l.update(failed());
    assert!(!asks(l.update(minutes(14))), "each time later");
    assert!(asks(l.update(minutes(15))));
    // nobody publishes it, until its author does
    l.update(found(&one, &[]));
    assert!(!asks(l.update(minutes(59))));
    assert!(asks(l.update(minutes(60))));
    let (_, first) = published(&Identity::generate(), &one, NOW);
    assert_eq!(updates_asked(&l.update(found(&one, &[&first]))).len(), 1);
}

#[test]
fn follows_that_couldnt_be_read_are_asked_for_again() {
    let (mut l, _) = ready("Me");
    l.update(Msg::LookForBtm(false));
    l.update(Msg::Follows(Err("no relay answered".into())));
    assert!(l.notice().unwrap().contains("Could not read your follows"));
    l.update(Msg::DismissNotice);
    assert!(kinds(&l.update(Msg::Tick(NOW + 60))).is_empty());
    let fx = l.update(Msg::Tick(NOW + 5 * 60));
    assert!(kinds(&fx).contains(&"follows"), "{fx:?}");
    l.update(Msg::Follows(Err("no relay answered".into())));
    assert_eq!(l.notice(), None, "told once");
    let fx = l.update(Msg::Tick(NOW + 15 * 60));
    assert!(kinds(&fx).contains(&"follows"), "{fx:?}");
}

/// A lobby that follows `ann`, who published the first of `mods` before the others, with `here`
/// of them installed; and what it asked for.
fn follows_ann(ann: &Identity, mods: &[(&InstalledMod, u64)], here: usize) -> (Lobby, ModKey) {
    let (mut l, _) = ready("Me");
    l.update(Msg::Follows(Ok(vec![ann.public_key()])));
    let installed: Vec<&InstalledMod> = mods[..here].iter().map(|(m, _)| *m).collect();
    l.update(scanned(&installed));
    let versions = mods[..here].iter().map(|(m, at)| published(ann, m, *at).1);
    let fx = l.update(Msg::Mods(ModMsg::Publishers {
        digests: installed.iter().map(|m| m.digest).collect(),
        result: Ok((versions.collect(), true)),
    }));
    let of = updates_asked(&fx).remove(0);
    (l, of)
}

#[test]
fn a_mod_far_out_of_date_has_an_update() {
    let ann = Identity::generate();
    let (one, nine) = (a_mod("Keys", "1"), a_mod("Keys", "9"));
    let (mut l, of) = follows_ann(&ann, &[(&one, NOW - 99)], 1);
    // the answer is cut off before the version that is here
    let (listing, latest) = published(&ann, &nine, NOW);
    l.update(history_of(&of, listing, &[&latest]));
    assert_eq!(updates(&l), [("Keys", "9")]);
}

#[test]
fn a_version_published_again_is_no_newer() {
    let ann = Identity::generate();
    let (one, two) = (a_mod("Keys", "1"), a_mod("Keys", "2"));
    let (mut l, of) = follows_ann(&ann, &[(&two, NOW - 5)], 1);
    let (_, first) = published(&ann, &one, NOW - 9);
    let (_, second) = published(&ann, &two, NOW - 5);
    let (listing, back) = published(&ann, &one, NOW);
    l.update(history_of(&of, listing, &[&back, &second, &first]));
    assert!(updates(&l).is_empty());
}

#[test]
fn the_row_of_an_update_is_there_whatever_the_list_says() {
    let ann = Identity::generate();
    let [one, two, three] = ["1", "2", "3"].map(|v| a_mod("Keys", v));
    let mods = [(&one, NOW - 9), (&two, NOW - 5)];
    let (mut l, of) = follows_ann(&ann, &mods, 2);
    // a list from before the newest came out
    let token = catalog_of(&l.update(Msg::Tab(Tab::Mods)));
    let (listing, second) = published(&ann, &two, NOW - 5);
    l.update(Msg::Mods(ModMsg::Catalog {
        token,
        result: Ok((vec![listing], vec![second])),
    }));
    let (listing, third) = published(&ann, &three, NOW);
    l.update(history_of(&of, listing, &[&third]));
    l.update(Msg::Mods(ModMsg::ShowUpdates));
    let rows = l.mod_rows();
    let shown: Vec<_> = rows.iter().map(|r| (&r.offer, r.label.digest)).collect();
    assert_eq!(shown, [(&Offer::Update, three.digest)]);
    assert_eq!(l.uninstalls(&three.digest), 2, "both that are here");
}

#[test]
fn the_updates_show_over_a_form_to_publish_a_mod() {
    let (mut l, _) = ready("Me");
    l.update(Msg::Tab(Tab::Mods));
    l.update(Msg::Mods(ModMsg::OpenPublish));
    l.update(Msg::Mods(ModMsg::PublishId("keys".into())));
    l.update(Msg::Tab(Tab::Games));
    l.update(Msg::Mods(ModMsg::ShowUpdates));
    assert!(l.publish_form().is_none());
    l.update(Msg::Mods(ModMsg::OpenPublish));
    assert_eq!(l.publish_form().unwrap().mod_id, "keys", "nothing is lost");
}

fn relays_are(second: bool) -> Msg {
    let state = |url: &str, connected| lobby_core::client::RelayState {
        url: url.into(),
        connected,
    };
    Msg::Relays(vec![state("ws://a", true), state("ws://b", second)])
}

#[test]
fn a_relay_that_comes_back_can_name_another_publisher() {
    let (mut l, _) = ready("Me");
    let (ann, eve) = (Identity::generate(), Identity::generate());
    let (one, two) = (a_mod("Keys", "1"), a_mod("Keys", "2"));
    let (_, anns) = published(&ann, &one, NOW - 9);
    let (_, eves) = published(&eve, &one, NOW - 8);
    l.update(relays_are(false));
    l.update(Msg::Follows(Ok(Vec::new())));
    l.update(scanned(&[&one]));
    // all the relays that are there know only of the copy
    let of = updates_asked(&l.update(found(&one, &[&eves]))).remove(0);
    let (listing, newer) = published(&eve, &two, NOW);
    l.update(history_of(&of, listing, &[&newer]));
    assert_eq!(updates(&l).len(), 1);
    let fx = l.update(relays_are(true));
    assert!(updates(&l).is_empty());
    assert!(kinds(&fx).contains(&"mod-publishers"));
    let fx = l.update(found(&one, &[&anns, &eves]));
    assert!(updates_asked(&fx).is_empty());
    assert!(updates(&l).is_empty());
}

#[test]
fn a_stranger_who_comes_after_nobody_isnt_a_mods_publisher_yet() {
    let (mut l, _) = ready("Me");
    let (eve, one) = (Identity::generate(), a_mod("Keys", "1"));
    let (_, eves) = published(&eve, &one, NOW - 8);
    l.update(Msg::Follows(Ok(Vec::new())));
    l.update(scanned(&[&one]));
    l.update(found(&one, &[]));
    let (digests, versions) = (vec![one.digest], vec![eves]);
    let fx = l.update(Msg::Mods(ModMsg::Found { digests, versions }));
    assert!(updates_asked(&fx).is_empty());
}

#[test]
fn an_answer_that_isnt_whole_takes_nobody_back() {
    let (mut l, _) = ready("Me");
    let (ann, eve) = (Identity::generate(), Identity::generate());
    let one = a_mod("Keys", "1");
    let (_, anns) = published(&ann, &one, NOW - 9);
    let (_, eves) = published(&eve, &one, NOW - 8);
    l.update(Msg::Follows(Ok(Vec::new())));
    l.update(scanned(&[&one]));
    l.update(found(&one, &[&anns, &eves]));
    assert_eq!(l.mod_label(&one.digest).author, Some(ann.public_key()));
    l.update(publishers(&one, &[&eves], false));
    assert_eq!(l.mod_label(&one.digest).author, Some(ann.public_key()));
}

#[test]
fn a_newer_list_brings_newer_updates() {
    let ann = Identity::generate();
    let [one, two, three] = ["1", "2", "3"].map(|v| a_mod("Keys", v));
    let (mut l, of) = follows_ann(&ann, &[(&one, NOW - 9)], 1);
    let (listing, second) = published(&ann, &two, NOW - 5);
    l.update(history_of(&of, listing, &[&second]));
    assert_eq!(updates(&l), [("Keys", "2")]);
    let token = catalog_of(&l.update(Msg::Mods(ModMsg::ShowUpdates)));
    let (listing, third) = published(&ann, &three, NOW);
    l.update(Msg::Mods(ModMsg::Catalog {
        token,
        result: Ok((vec![listing], vec![third])),
    }));
    assert_eq!(updates(&l), [("Keys", "3")]);
    let rows = l.mod_rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].label.digest, three.digest);
}

#[test]
fn a_mod_that_shares_a_row_stays_when_the_other_has_an_update() {
    let (ann, eve) = (Identity::generate(), Identity::generate());
    let (one, two, other) = (a_mod("Keys", "1"), a_mod("Keys", "2"), a_mod("Cobs", "1"));
    let (mut l, of) = follows_ann(&ann, &[(&one, NOW - 9)], 1);
    l.update(scanned(&[&one, &other]));
    // Eve publishes both as versions of one mod
    let copies = [&one, &other].map(|m| published(&eve, m, NOW - 8).1);
    l.update(Msg::Mods(ModMsg::Publishers {
        digests: vec![other.digest],
        result: Ok((copies.to_vec(), true)),
    }));
    let (listing, second) = published(&ann, &two, NOW);
    l.update(history_of(&of, listing, &[&second]));
    l.update(Msg::Mods(ModMsg::ShowUpdates));
    let rows = l.mod_rows();
    let shown: Vec<_> = rows.iter().map(|r| r.label.digest).collect();
    assert_eq!(shown, [two.digest, other.digest]);
}

#[test]
fn lookups_that_fail_together_wait_as_one() {
    let ann = Identity::generate();
    let (one, other) = (a_mod("Keys", "1"), a_mod("Cobs", "1"));
    let (mut l, of) = follows_ann(&ann, &[(&one, NOW - 9)], 1);
    // the follows can be read again, or not
    l.update(Msg::Follows(Err("no relay answered".into())));
    let fail = |l: &mut Lobby| {
        let result = Err("no relay answered".into());
        l.update(Msg::Mods(ModMsg::Updates {
            mods: vec![of.clone()],
            result,
        }));
        let result = Err("no relay answered".into());
        let digests = vec![other.digest];
        l.update(Msg::Mods(ModMsg::Publishers { digests, result }));
    };
    l.update(scanned(&[&one, &other]));
    fail(&mut l);
    let asks = |fx: Vec<Effect>| {
        let kinds = kinds(&fx);
        ["mod-publishers", "mod-updates"].map(|k| kinds.contains(&k))
    };
    assert_eq!(asks(l.update(Msg::Tick(NOW + 5 * 60))), [true, true]);
    fail(&mut l);
    assert_eq!(asks(l.update(Msg::Tick(NOW + 14 * 60))), [false, false]);
    assert_eq!(asks(l.update(Msg::Tick(NOW + 15 * 60))), [true, true]);
}

#[test]
fn a_new_connection_looks_for_updates_with_the_follows_it_has() {
    let ann = Identity::generate();
    let (mut l, of) = follows_ann(&ann, &[(&a_mod("Keys", "1"), NOW - 9)], 1);
    l.update(Msg::Connected(Ok(2)));
    let fx = l.update(Msg::Follows(Err("no relay answered".into())));
    assert_eq!(updates_asked(&fx), std::slice::from_ref(&of));
}

#[test]
fn the_mods_page_doesnt_put_off_reading_the_follows() {
    let (mut l, _) = ready("Me");
    l.update(Msg::Follows(Err("no relay answered".into())));
    l.update(Msg::Tab(Tab::Mods));
    let fx = l.update(Msg::Tick(NOW + 5 * 60));
    assert!(kinds(&fx).contains(&"follows"), "{fx:?}");
}

fn suggestion(m: SuggestionMsg) -> Msg {
    Msg::Suggestions(m)
}

fn suggestion_rows(l: &Lobby) -> Vec<SuggestionRow> {
    let lines = l.chat();
    lines.iter().filter_map(|c| l.suggestion_row(c)).collect()
}

/// What waits for the host in the chat.
fn suggested(w: &World, pk: &PublicKey) -> Vec<Suggestion> {
    let rows = suggestion_rows(w.get(pk)).into_iter();
    rows.filter(|r| r.is_waiting).map(|r| r.what).collect()
}

#[test]
fn a_guest_suggests_a_map_that_the_host_accepts_or_dismisses() {
    let (mut w, hk, gk) = seated();
    let all = ["Acid Pools", "Lava Run", "Painted Desert"];
    w.send(hk, maps_loaded(&all[1..]));
    w.send(gk, maps_loaded(&all));
    w.send(hk, Msg::Focused(false));
    for name in ["Lava Run", "Acid Pools"] {
        w.send(gk, Msg::OpenMapPicker);
        assert!(w.get(&gk).map_picker().is_some());
        w.send(gk, Msg::PickMap(name.into()));
        w.send(gk, Msg::UseMap);
        assert!(w.get(&gk).map_picker().is_none());
        let said = format!("You suggested {name} to the host.");
        assert_eq!(w.get(&gk).notice(), Some(said.as_str()));
    }
    let fx = w.take(&hk);
    let said = format!("{} suggests something to play", short_npub(&gk));
    assert_eq!(notes(&fx), [said], "not one for each");
    assert_eq!(kinds(&fx), ["notify"], "nothing goes out");
    let [lava, acid] = ["Lava Run", "Acid Pools"].map(|m| Suggestion::Map(m.into()));
    assert_eq!(suggested(&w, &hk), [lava.clone(), acid.clone()]);

    assert_eq!(suggestion_rows(w.get(&gk)).len(), 2, "the guest's own chat");
    assert!(suggested(&w, &gk).is_empty(), "only the host answers");

    w.send(hk, suggestion(SuggestionMsg::Accept(acid.clone())));
    assert_eq!(w.get(&hk).room_map(), "Painted Desert");
    assert!(w.get(&hk).notice().unwrap().contains("Acid Pools"));
    w.send(hk, suggestion(SuggestionMsg::Accept(lava)));
    assert_eq!(w.get(&gk).room_map(), "Lava Run");
    assert_eq!(suggested(&w, &hk), std::slice::from_ref(&acid));
    w.send(hk, suggestion(SuggestionMsg::Dismiss(acid)));
    assert!(suggested(&w, &hk).is_empty());
    for pk in [hk, gk] {
        let rows = suggestion_rows(w.get(&pk));
        let answers: Vec<Option<bool>> = rows.iter().map(|r| r.accepted).collect();
        assert_eq!(answers, [Some(true), Some(false)], "they stay in the chat");
    }
    w.send(gk, Msg::OpenMapPicker);
    w.send(gk, Msg::PickMap("Acid Pools".into()));
    w.send(gk, Msg::UseMap);
    let said = "The host has dismissed Acid Pools.";
    assert_eq!(w.get(&gk).notice(), Some(said));

    w.send(gk, Msg::OpenMapPicker);
    w.send(gk, Msg::UseMap);
    let said = "The room already has Lava Run.";
    assert_eq!(w.get(&gk).notice(), Some(said));
}

#[test]
fn a_suggested_mod_is_downloaded_before_the_room_plays_it() {
    let (mut w, hk, gk) = seated();
    let keys = a_mod("Keys", "1");
    let what = Suggestion::Mod(keys.digest);
    w.send(gk, suggestion(SuggestionMsg::Make(what.clone())));
    let fx = w.take(&hk);
    assert_eq!(kinds(&fx), ["mod-find"], "who publishes it");
    assert_eq!(suggested(&w, &hk), std::slice::from_ref(&what));

    let row = suggestion_rows(w.get(&hk)).remove(0);
    assert!(matches!(
        row.item,
        SuggestedItem::Mod {
            is_missing: true,
            ..
        }
    ));
    let accept = || suggestion(SuggestionMsg::Accept(what.clone()));
    w.send(hk, accept());
    assert!(w.get(&hk).mod_prompt().is_some());
    w.send(hk, Msg::Mods(ModMsg::ClosePrompt));
    assert_eq!(
        suggested(&w, &hk),
        std::slice::from_ref(&what),
        "asked again"
    );

    w.take(&hk);
    w.send(hk, accept());
    let token = looking_up(&w.take(&hk));
    let (_, version) = published(&Identity::generate(), &keys, NOW);
    let result = Ok(vec![fetch_of(keys.digest, vec![version])]);
    w.send(hk, Msg::Mods(ModMsg::LookedUp { token, result }));
    w.send(hk, Msg::Mods(ModMsg::Confirm));
    w.send(hk, got(token, &keys));
    assert_eq!(w.get(&gk).room_mods().unwrap()[0].digest, keys.digest);
    assert!(suggested(&w, &hk).is_empty());
}

#[test]
fn dismissing_a_suggestion_keeps_the_map_being_typed() {
    let (mut w, hk, gk) = seated();
    let what = Suggestion::Map("Acid Pools".into());
    w.send(gk, suggestion(SuggestionMsg::Make(what.clone())));
    w.send(hk, Msg::MapDraft("Painted Des".into()));
    w.send(hk, suggestion(SuggestionMsg::Dismiss(what)));
    assert!(suggested(&w, &hk).is_empty());
    match w.get(&hk).session() {
        Session::Host(h) => assert_eq!(h.map_draft, "Painted Des"),
        s => panic!("{s:?}"),
    }
}

#[test]
fn another_version_of_a_mod_in_the_room_can_be_suggested_and_says_what_it_replaces() {
    let (mut w, hk, gk) = seated();
    let author = Identity::generate();
    let [old, new] = ["1", "2"].map(|v| a_mod("Keys", v));
    let versions = [&old, &new].map(|m| published(&author, m, NOW).1);
    for pk in [hk, gk] {
        w.send(pk, scanned(&[&old, &new]));
        w.send(
            pk,
            Msg::Mods(ModMsg::Found {
                digests: vec![old.digest, new.digest],
                versions: versions.to_vec(),
            }),
        );
    }
    let mut row = ModRow {
        label: w.get(&gk).mod_label(&old.digest),
        key: None,
        description: String::new(),
        topics: Vec::new(),
        offer: Offer::Installed,
        copies: vec![old.digest, new.digest],
        readme: None,
    };
    let offered = |w: &World, row: &ModRow| -> Vec<Digest> {
        let all = w.get(&gk).versions_to_suggest(row).into_iter();
        all.map(|l| l.digest).collect()
    };
    assert_eq!(offered(&w, &row), [old.digest, new.digest]);
    w.send(hk, Msg::Mods(ModMsg::Add(old.digest)));
    assert_eq!(offered(&w, &row), [new.digest]);
    row.copies.clear();
    assert!(offered(&w, &row).is_empty(), "the room has it");

    let what = Suggestion::Mod(new.digest);
    w.send(gk, suggestion(SuggestionMsg::Make(what.clone())));
    let rows = suggestion_rows(w.get(&hk));
    let SuggestedItem::Mod { replaces, .. } = &rows[0].item else {
        panic!("{rows:?}");
    };
    assert_eq!(replaces.as_ref().unwrap().digest, old.digest);
    w.send(hk, suggestion(SuggestionMsg::Accept(what)));
    let mods = w.get(&gk).room_mods().unwrap();
    assert_eq!((mods.len(), mods[0].digest), (1, new.digest));
}

#[test]
fn a_mod_on_a_profile_can_be_suggested() {
    let (mut w, _, gk) = seated();
    let ann = Identity::generate();
    let keys = a_mod("Keys", "1");
    let (listing, version) = published(&ann, &keys, NOW);
    w.send(gk, open_profile(ann.public_key()));
    let token = profile_token(w.get(&gk));
    let result = Ok((vec![listing], vec![version]));
    w.send(gk, Msg::Profile(ProfileMsg::Mods { token, result }));
    let l = w.get(&gk);
    let Loaded::Ready(mods) = &l.profile().unwrap().mods else {
        panic!("no mods");
    };
    let row = l.profile_mods(l.profile().unwrap(), mods).0.remove(0);
    let offered = l.versions_to_suggest(&row);
    assert_eq!(offered.len(), 1);
    assert_eq!(offered[0].author, Some(ann.public_key()));
    w.take(&gk);
    let what = Suggestion::Mod(keys.digest);
    w.send(gk, suggestion(SuggestionMsg::Make(what)));
    let said = "You suggested Keys to the host.";
    assert_eq!(w.get(&gk).notice(), Some(said));
    assert!(kinds(&w.take(&gk)).contains(&"mod-find"));
}

fn dropped(outcome: Outcome, code: i32) -> Msg {
    Msg::BtmEnded(Ok(Ended {
        outcome,
        code: Some(code),
        lockstep: None,
        log: None,
        rejoin: Some(300),
    }))
}

/// A host whose btm keeps seats and a guest, both in a running match.
fn playing() -> (World, PublicKey, PublicKey) {
    let (mut w, hk, gk) = seated();
    let token = match w.get(&hk).session() {
        Session::Host(h) => h.token,
        s => panic!("{s:?}"),
    };
    w.send(
        hk,
        Msg::MatchFlags {
            token,
            rejoin: true,
            watch: true,
            options: true,
        },
    );
    assert_eq!(w.get(&gk).rejoin_setting(), Some((300, false)));
    w.send(hk, Msg::RejoinSecs(120));
    assert_eq!(w.get(&hk).rejoin_setting(), Some((120, true)));
    assert_eq!(w.get(&gk).rejoin_setting(), Some((120, false)));
    w.take(&hk);
    w.take(&gk);
    w.send(hk, Msg::Start);
    let fx = w.take(&hk);
    let seats = fx.iter().find_map(|e| match e {
        Effect::StartHost { launch, .. } => launch.rejoin_secs,
        _ => None,
    });
    assert_eq!(seats, Some(120));
    w.send(hk, Msg::BtmStarted(Ok(())));
    w.send(gk, Msg::BtmStarted(Ok(())));
    w.take(&hk);
    w.take(&gk);
    (w, hk, gk)
}

#[test]
fn match_options_are_set_once_btm_knows_them_and_given_to_it() {
    let options = MatchOptions {
        mapped: true,
        sight: Sight::Circular,
        energy: 5000,
        ..Default::default()
    };
    for knows in [true, false] {
        let (mut w, hk, gk) = seated();
        w.send(hk, Msg::MatchOptions(options));
        assert!(w.get(&hk).room_options().is_default(), "btm hasn't said");
        let token = match w.get(&hk).session() {
            Session::Host(h) => h.token,
            s => panic!("{s:?}"),
        };
        let flags = Msg::MatchFlags {
            token,
            rejoin: true,
            watch: true,
            options: knows,
        };
        w.send(hk, flags);
        assert_eq!(w.get(&hk).can_set_options(), knows);
        assert!(!w.get(&gk).can_set_options());
        w.send(gk, Msg::MatchOptions(options));
        assert!(w.get(&gk).room_options().is_default(), "a guest");
        w.send(hk, Msg::MatchOptions(options));
        let now = if knows { options } else { Default::default() };
        assert_eq!(w.get(&hk).room_options(), now);
        assert_eq!(w.get(&gk).room_options(), now);
        assert_eq!(w.get(&gk).games()[0].content.options, now);
        readies(&mut w, gk);
        w.take(&hk);
        w.send(hk, Msg::Start);
        let launch = w.take(&hk).into_iter().find_map(|e| match e {
            Effect::StartHost { launch, .. } => Some(launch),
            _ => None,
        });
        let given = launch.expect("btm starts").options;
        assert_eq!(given.is_some(), knows);
        if let Some(o) = given {
            assert!(o.mapped && !o.random_starts && o.sight == lobby_net::Sight::Circular);
            assert_eq!((o.metal, o.energy), (1000, 5000));
        }
    }
}

/// The guest's way back, up to its btm starting.
fn goes_back(w: &mut World, gk: PublicKey) -> (lobby_net::GuestLaunch, Vec<Effect>) {
    w.take(&gk);
    w.send(gk, Msg::Rejoin);
    let fx = w.take(&gk);
    let (token, port) = match &fx[..] {
        [Effect::ReopenEndpoint { token, port }] => (*token, *port),
        fx => panic!("{fx:?}"),
    };
    assert_eq!(port, 50000);
    assert_eq!(w.get(&gk).page(), Page::Match);
    w.send(
        gk,
        Msg::Discovered {
            token,
            result: Ok(net(port)),
        },
    );
    let fx = w.take(&gk);
    let launch = fx
        .iter()
        .find_map(|e| match e {
            Effect::StartGuest { launch, .. } => Some(launch.clone()),
            _ => None,
        })
        .expect("a StartGuest");
    (launch, fx)
}

#[test]
fn a_dropped_guest_comes_back_and_the_host_tells_its_btm() {
    let (mut w, hk, gk) = playing();
    w.send(gk, dropped(Outcome::ConnectionLost, 3));
    let fx = w.take(&gk);
    assert!(kinds(&fx).contains(&"rejoin-save"), "{fx:?}");
    assert!(!kinds(&fx).contains(&"send"), "the others play on");
    assert_eq!(w.get(&gk).page(), Page::Outcome);
    let offer = w.get(&gk).rejoin_offer().unwrap().clone();
    assert_eq!(offer.left(w.get(&gk).now()), 300);

    let (launch, _) = goes_back(&mut w, gk);
    assert!(launch.rejoin);
    assert_eq!((launch.port, launch.slot), (50000, 1));
    assert_eq!(launch.net_out, offer.saved.launch.net_out);
    let told = w.take(&hk);
    match &told[..] {
        [Effect::TellBtm(lines)] => {
            assert!(lines.iter().all(|l| l.starts_with("BTM-")) && lines.len() == 1);
        }
        fx => panic!("{fx:?}"),
    }
    w.send(gk, Msg::BtmStarted(Ok(())));
    w.take(&gk);

    // refused: the time still runs from the drop, and the host's match goes on
    w.send(gk, Msg::Tick(NOW + 30));
    w.take(&gk);
    w.send(gk, dropped(Outcome::NeverStarted, 2));
    let fx = w.take(&gk);
    assert!(!kinds(&fx).contains(&"send"), "{fx:?}");
    assert!(!kinds(&w.take(&hk)).contains(&"kill"));
    assert_eq!(
        w.get(&gk).outcome().unwrap().text,
        "You couldn't come back into the match."
    );
    assert_eq!(w.get(&gk).rejoin_offer().unwrap().left(NOW + 30), 270);

    // the second time it gets in, and drops again: the time starts anew
    goes_back(&mut w, gk);
    w.send(gk, Msg::BtmStarted(Ok(())));
    w.send(gk, dropped(Outcome::ConnectionLost, 3));
    assert_eq!(w.get(&gk).rejoin_offer().unwrap().left(NOW + 30), 300);

    goes_back(&mut w, gk);
    w.send(gk, Msg::BtmStarted(Ok(())));
    w.take(&gk);
    w.send(gk, dropped(Outcome::Finished, 0));
    assert!(kinds(&w.take(&gk)).contains(&"rejoin-remove"));
    assert!(w.get(&gk).rejoin_offer().is_none());
}

#[test]
fn a_guest_on_its_way_back_that_gives_up_tells_nobody() {
    let (mut w, hk, gk) = playing();
    w.send(gk, dropped(Outcome::ConnectionLost, 3));
    w.take(&gk);
    w.send(gk, Msg::Rejoin);
    w.take(&gk);
    w.send(gk, Msg::Leave);
    assert_eq!(kinds(&w.take(&gk)), ["close"]);
    assert!(w.take(&hk).is_empty());
    assert!(w.get(&gk).rejoin_offer().is_some());
}

#[test]
fn a_btm_without_a_rejoin_txt_offers_nothing() {
    let (mut w, _, gk) = playing();
    w.send(gk, ended(Outcome::ConnectionLost, Some(3)));
    assert!(w.get(&gk).rejoin_offer().is_none());
}

#[test]
fn the_offer_ends_with_the_room_the_time_or_another_room() {
    // the host's `closed`
    let (mut w, hk, gk) = playing();
    w.send(gk, dropped(Outcome::ConnectionLost, 3));
    w.take(&gk);
    w.send(hk, ended(Outcome::Finished, Some(0)));
    assert!(kinds(&w.take(&gk)).contains(&"rejoin-remove"));
    assert!(w.get(&gk).rejoin_offer().is_none());

    // the time
    let (mut w, _, gk) = playing();
    w.send(gk, dropped(Outcome::ConnectionLost, 3));
    w.take(&gk);
    w.send(gk, Msg::Tick(NOW + 299));
    assert!(w.get(&gk).rejoin_offer().is_some());
    w.take(&gk);
    w.send(gk, Msg::Tick(NOW + 300));
    assert!(kinds(&w.take(&gk)).contains(&"rejoin-remove"));
    assert!(w.get(&gk).rejoin_offer().is_none());

    // a room of one's own
    let (mut w, _, gk) = playing();
    w.send(gk, dropped(Outcome::ConnectionLost, 3));
    w.take(&gk);
    w.send(gk, Msg::OpenHostForm);
    w.send(gk, Msg::CreateRoom);
    assert!(kinds(&w.take(&gk)).contains(&"rejoin-remove"));
}

#[test]
fn what_is_kept_while_btm_runs_is_offered_after_a_restart() {
    let (mut w, hk, gk) = playing();
    let mut kept = Vec::new();
    for i in 1..=SLOW_TICKS {
        w.send(gk, Msg::Tick(NOW + i));
        kept.extend(w.take(&gk));
    }
    let offer = kept
        .iter()
        .find_map(|e| match e {
            Effect::Rejoin(RejoinEffect::Save(s)) => Some(btm_lobby::rejoin::Offer {
                saved: (**s).clone(),
                secs: 300,
            }),
            _ => None,
        })
        .expect("kept while it runs");
    assert!(offer.saved.launch.rejoin);

    let (lobby, key) = ready("Guest");
    let mut w2 = World::new(vec![(lobby, key)]);
    w2.send(key, Msg::Tick(NOW + 60));
    w2.send(key, Msg::RejoinLoaded(Some(Box::new(offer.clone()))));
    assert_eq!(w2.get(&key).page(), Page::Outcome);
    assert!(w2.get(&key).can_rejoin());

    // a `closed` that came before the file was read counts
    let closed = lobby_core::protocol::Message::new(
        offer.saved.game.clone(),
        lobby_core::protocol::Body::Closed,
    );
    let (lobby, key) = ready("Guest");
    let mut w3 = World::new(vec![(lobby, key)]);
    w3.send(
        key,
        Msg::Incoming(Incoming {
            sender: hk,
            created_at: NOW,
            message: closed,
        }),
    );
    w3.send(key, Msg::RejoinLoaded(Some(Box::new(offer))));
    assert!(w3.get(&key).rejoin_offer().is_none());
    assert!(kinds(&w3.take(&key)).contains(&"rejoin-remove"));
}

/// A running match that may be watched by `who`, and a third lobby that asks to.
fn asks_to_watch(who: JoinRule) -> (World, PublicKey, PublicKey) {
    let (mut w, hk, gk) = seated();
    let token = match w.get(&hk).session() {
        Session::Host(h) => h.token,
        s => panic!("{s:?}"),
    };
    w.send(
        hk,
        Msg::MatchFlags {
            token,
            rejoin: false,
            watch: true,
            options: true,
        },
    );
    assert!(!w.get(&hk).watch_setting().unwrap().on, "off by default");
    w.send(hk, Msg::WatchOn(true));
    w.send(hk, Msg::WatchWho(who));
    w.send(hk, Msg::WatchDelay(60));
    assert_eq!(w.get(&gk).watch_setting().map(|s| s.delay), Some(60));
    let (lobby, wk) = ready("Watcher");
    w.add(lobby, wk);
    w.take(&hk);
    w.send(hk, Msg::Start);
    let watchers = w.take(&hk).into_iter().find_map(|e| match e {
        Effect::StartHost { launch, .. } => launch.watch,
        _ => None,
    });
    assert_eq!(watchers.map(|w| (w.max, w.delay)), Some((8, 60)));
    w.send(hk, Msg::BtmStarted(Ok(())));
    w.send(gk, Msg::BtmStarted(Ok(())));
    w.take(&hk);
    let listing = w.get(&wk).games()[0].clone();
    assert!(w.get(&wk).can_watch(&listing) && !w.get(&wk).can_join(&listing));
    w.send(
        wk,
        Msg::Watch {
            game: listing.game,
            host: hk,
        },
    );
    let token = token_of(&w.take(&wk));
    w.send(
        wk,
        Msg::Discovered {
            token,
            result: Ok(net(50002)),
        },
    );
    (w, hk, wk)
}

#[test]
fn a_stranger_is_not_let_watch_by_a_friends_only_room() {
    let (mut w, hk, wk) = asks_to_watch(JoinRule::Friends);
    assert!(matches!(w.get(&wk).session(), Session::None));
    assert_eq!(w.get(&wk).page(), Page::Games);
    assert!(!kinds(&w.take(&hk)).contains(&"tell-btm"));
}

#[test]
fn a_watcher_starts_btm_once_the_host_knows_its_address() {
    let (mut w, hk, wk) = asks_to_watch(JoinRule::Everyone);
    let told = w.take(&hk);
    assert!(kinds(&told).contains(&"tell-btm"), "{told:?}");
    let launch = w
        .take(&wk)
        .into_iter()
        .find_map(|e| match e {
            Effect::StartGuest { launch, .. } => Some(launch),
            _ => None,
        })
        .expect("a StartGuest");
    assert!(launch.watch && !launch.rejoin);
    assert!(w.get(&wk).is_watching());
    w.send(wk, Msg::BtmStarted(Ok(())));
    w.take(&wk);
    w.send(wk, ended(Outcome::Finished, Some(0)));
    let outcome = w.get(&wk).outcome().unwrap();
    assert!(outcome.watched);
    assert_eq!(outcome.text, "You stopped watching.");
    assert!(w.get(&wk).rejoin_offer().is_none());
    // the players' match goes on
    assert!(!kinds(&w.take(&hk)).contains(&"kill"));
    assert!(matches!(w.get(&hk).session(), Session::Host(_)));
}

#[test]
fn a_player_blocked_during_the_match_is_not_helped_back() {
    let (mut w, hk, gk) = playing();
    w.send(hk, Msg::Block(gk));
    w.take(&hk);
    w.send(gk, dropped(Outcome::ConnectionLost, 3));
    goes_back(&mut w, gk);
    assert!(!kinds(&w.take(&hk)).contains(&"tell-btm"));
}

#[test]
fn a_match_come_back_into_is_kept_as_it_runs() {
    let (mut w, _, gk) = playing();
    let map = w.get(&gk).room_map().to_string();
    w.send(gk, dropped(Outcome::ConnectionLost, 3));
    goes_back(&mut w, gk);
    w.send(gk, Msg::BtmStarted(Ok(())));
    w.take(&gk);
    let mut kept = Vec::new();
    for i in 1..=SLOW_TICKS {
        w.send(gk, Msg::Tick(NOW + 100 + i));
        kept.extend(w.take(&gk));
    }
    let saved = kept.iter().find_map(|e| match e {
        Effect::Rejoin(RejoinEffect::Save(s)) => Some(s),
        _ => None,
    });
    let saved = saved.expect("kept while it runs");
    assert!(saved.seen > NOW + 100);
    assert_eq!(saved.map, map);
    // a try that never got in still counts from the drop
    w.send(gk, dropped(Outcome::NeverStarted, 2));
    assert_eq!(w.get(&gk).rejoin_offer().unwrap().until(), NOW + 300);
}

/// A mod that has other settings than those of `a_mod`.
fn without_fog(name: &str, version: &str) -> InstalledMod {
    let json = format!(
        r#"{{"format": 1, "name": "{name}", "version": "{version}", "parts": [], "settings": [
            {{"name": "speed", "type": "int", "default": 5, "min": 1, "max": 9}}]}}"#
    );
    InstalledMod {
        digest: sha256(json.as_bytes()),
        manifest: Arc::new(btm_lobby::manifest::read_checked(json.as_bytes()).unwrap()),
    }
}

/// What a lobby hears once `ann`, whom every relay says is their only publisher, has a newer
/// version of each installed mod: `mods` has the id, the installed version and the new one.
fn updates_by(ann: &Identity, mods: &[(&str, &InstalledMod, &InstalledMod)]) -> Vec<Msg> {
    let old =
        |(id, old, _): &(&str, &InstalledMod, &InstalledMod)| published_as(id, ann, old, NOW - 9).1;
    let new = mods
        .iter()
        .map(|(id, _, new)| published_as(id, ann, new, NOW));
    let (listings, versions): (Vec<_>, Vec<_>) = new.unzip();
    let keys = mods.iter().map(|(id, ..)| ModKey {
        author: ann.public_key(),
        id: (*id).into(),
    });
    vec![
        Msg::Follows(Ok(Vec::new())),
        Msg::Mods(ModMsg::Publishers {
            digests: mods.iter().map(|(_, m, _)| m.digest).collect(),
            result: Ok((mods.iter().map(old).collect(), true)),
        }),
        Msg::Mods(ModMsg::Updates {
            mods: keys.collect(),
            result: Ok((listings, versions)),
        }),
    ]
}

/// The newest version each mod of the game can be updated to.
fn newer_in_game(l: &Lobby) -> Vec<Option<Digest>> {
    let rows = l.room_mod_rows().into_iter();
    rows.map(|r| r.newer.map(|n| n.digest)).collect()
}

#[test]
fn the_host_updates_all_mods_of_the_room_in_one_change() {
    let (mut w, hk, gk) = seated();
    let (ann, bob) = (Identity::generate(), Identity::generate());
    let [keys, keys2] = ["1", "2"].map(|v| a_mod("Keys", v));
    let [cobs, cobs2] = ["1", "2"].map(|v| a_mod("Cobs", v));
    let other = a_mod("Other", "1");
    w.send(hk, scanned(&[&keys, &other, &cobs]));
    for m in [&keys, &other, &cobs] {
        w.send(hk, Msg::Mods(ModMsg::Add(m.digest)));
    }
    w.send(hk, Msg::Mods(ModMsg::Set(0, "speed".into(), "7".into())));
    // the room's change has the store read again
    w.send(hk, scanned(&[&keys, &other, &cobs]));
    let of_bob = updates_by(&bob, &[("cobs", &cobs, &cobs2)]);
    for m in updates_by(&ann, &[("keys", &keys, &keys2)])
        .into_iter()
        .chain(of_bob)
    {
        w.send(hk, m.clone());
        w.send(gk, m);
    }
    assert_eq!(
        newer_in_game(w.get(&hk)),
        [Some(keys2.digest), None, Some(cobs2.digest)]
    );
    assert_eq!(newer_in_game(w.get(&gk)), [None; 3], "only the host");
    w.take(&gk);
    w.send(gk, Msg::Mods(ModMsg::Update(None)));
    assert!(w.take(&gk).is_empty());

    let rev = |w: &World| match w.get(&hk).session() {
        Session::Host(h) => h.room.as_ref().unwrap().mods_rev(),
        s => panic!("{s:?}"),
    };
    let before = rev(&w);
    w.take(&hk);
    w.send(hk, Msg::Mods(ModMsg::Update(None)));
    let token = match &w.take(&hk)[..] {
        [
            Effect::Mods(ModEffect::LookUp {
                token,
                digests,
                first,
                ..
            }),
        ] => {
            assert_eq!(digests, &[keys2.digest, cobs2.digest]);
            let by = [
                (keys2.digest, ann.public_key()),
                (cobs2.digest, bob.public_key()),
            ];
            assert_eq!(*first, HashMap::from(by));
            *token
        }
        other => panic!("{other:?}"),
    };
    let found = [("keys", &ann, &keys2), ("cobs", &bob, &cobs2)]
        .map(|(id, by, m)| fetch_of(m.digest, vec![published_as(id, by, m, NOW).1]));
    let result = Ok(found.to_vec());
    w.send(hk, Msg::Mods(ModMsg::LookedUp { token, result }));
    w.send(hk, Msg::Mods(ModMsg::Confirm));
    w.send(hk, got(token, &keys2));
    assert_eq!(rev(&w), before, "not before all are there");
    w.send(hk, got(token, &cobs2));
    assert_eq!(rev(&w), before + 1);
    let new = [keys2.digest, other.digest, cobs2.digest];
    assert_eq!(digests(w.get(&hk)), new);
    assert_eq!(digests(w.get(&gk)), new);
    let mods = w.get(&hk).room_mods().unwrap();
    assert_eq!(mods[0].settings["speed"], "7", "the settings stay");
    assert_eq!(newer_in_game(w.get(&hk)), [None; 3]);
}

#[test]
fn all_installed_mods_are_updated_through_one_prompt() {
    let (ann, bob) = (Identity::generate(), Identity::generate());
    let [keys, keys2] = ["1", "2"].map(|v| a_mod("Keys", v));
    let [cobs, cobs2] = ["1", "2"].map(|v| a_mod("Cobs", v));
    let other = a_mod("Other", "1");
    let (mut l, _) = ready("Me");
    l.update(scanned(&[&keys, &other, &cobs]));
    let of_bob = updates_by(&bob, &[("cobs", &cobs, &cobs2)]);
    for m in updates_by(&ann, &[("keys", &keys, &keys2)])
        .into_iter()
        .chain(of_bob)
    {
        l.update(m);
    }
    l.update(Msg::Tab(Tab::Mods));
    match &l.update(Msg::Mods(ModMsg::UpdateInstalled))[..] {
        [Effect::Mods(ModEffect::LookUp { digests, first, .. })] => {
            assert_eq!(digests, &[cobs2.digest, keys2.digest]);
            let by = [
                (keys2.digest, ann.public_key()),
                (cobs2.digest, bob.public_key()),
            ];
            assert_eq!(*first, HashMap::from(by));
        }
        other => panic!("{other:?}"),
    }
    assert!(l.mod_prompt().is_some());
    l.update(Msg::Mods(ModMsg::ClosePrompt));

    l.update(scanned(&[&keys, &keys2, &other, &cobs, &cobs2]));
    assert!(l.mod_updates().is_empty());
    assert!(l.update(Msg::Mods(ModMsg::UpdateInstalled)).is_empty());
}

#[test]
fn mods_with_the_same_newer_files_are_updated_once() {
    let (ann, bob) = (Identity::generate(), Identity::generate());
    let (keys, cobs) = (a_mod("Keys", "1"), a_mod("Cobs", "1"));
    let new = a_mod("Both", "2");
    let (mut l, _) = ready("Me");
    l.update(scanned(&[&keys, &cobs]));
    let of_bob = updates_by(&bob, &[("cobs", &cobs, &new)]);
    for m in updates_by(&ann, &[("keys", &keys, &new)])
        .into_iter()
        .chain(of_bob)
    {
        l.update(m);
    }
    assert_eq!(l.mod_updates().len(), 2);
    l.update(Msg::Tab(Tab::Mods));
    match &l.update(Msg::Mods(ModMsg::UpdateInstalled))[..] {
        [Effect::Mods(ModEffect::LookUp { digests, .. })] => assert_eq!(digests, &[new.digest]),
        other => panic!("{other:?}"),
    }
}

#[test]
fn one_mod_of_the_form_is_updated_without_the_settings_it_lost() {
    let ann = Identity::generate();
    let (keys, keys2) = (a_mod("Keys", "1"), without_fog("Keys", "2"));
    let [cobs, cobs2] = ["1", "2"].map(|v| a_mod("Cobs", v));
    let (mut l, _) = ready("Me");
    l.update(scanned(&[&keys, &cobs]));
    for m in updates_by(&ann, &[("keys", &keys, &keys2), ("cobs", &cobs, &cobs2)]) {
        l.update(m);
    }
    l.update(Msg::OpenHostForm);
    l.update(Msg::Mods(ModMsg::Add(cobs.digest)));
    l.update(Msg::Mods(ModMsg::Add(keys.digest)));
    l.update(Msg::Mods(ModMsg::Set(1, "speed".into(), "7".into())));
    l.update(Msg::Mods(ModMsg::Set(1, "fog".into(), "0".into())));

    let token = looking_up(&l.update(Msg::Mods(ModMsg::Update(Some(keys.digest)))));
    assert!(l.mod_prompt().is_some(), "on the page of the form");
    l.update(Msg::Mods(ModMsg::ClosePrompt));
    l.update(got(token, &keys2));
    assert_eq!(digests(&l), [cobs.digest, keys.digest], "it was cancelled");

    // it is here now, so there is nothing to ask
    assert_eq!(newer_in_game(&l), [Some(cobs2.digest), Some(keys2.digest)]);
    l.update(Msg::Mods(ModMsg::Update(Some(keys.digest))));
    assert!(l.mod_prompt().is_none());
    assert_eq!(digests(&l), [cobs.digest, keys2.digest]);
    let settings = &l.room_mods().unwrap()[1].settings;
    assert_eq!(settings.len(), 1);
    assert_eq!(settings["speed"], "7");
    assert!(l.notice().unwrap().contains("fog of Keys"));
}

#[test]
fn an_update_goes_with_the_form_it_was_for() {
    let ann = Identity::generate();
    let [keys, keys2] = ["1", "2"].map(|v| a_mod("Keys", v));
    let (mut l, _) = ready("Me");
    l.update(scanned(&[&keys]));
    for m in updates_by(&ann, &[("keys", &keys, &keys2)]) {
        l.update(m);
    }
    l.update(Msg::OpenHostForm);
    l.update(Msg::Mods(ModMsg::Add(keys.digest)));
    let token = looking_up(&l.update(Msg::Mods(ModMsg::Update(None))));
    confirm(&mut l, token, &keys2);
    l.update(Msg::CloseHostForm);
    l.update(Msg::OpenSinglePlayer);
    l.update(Msg::Mods(ModMsg::Add(keys.digest)));
    l.update(got(token, &keys2));
    assert_eq!(digests(&l), [keys.digest], "another game");
}

#[test]
fn an_installed_version_can_be_added_when_a_newer_one_is_listed() {
    let ann = Identity::generate();
    let [one, two] = ["1", "2"].map(|v| a_mod("Keys", v));
    let (mut l, _) = follows_ann(&ann, &[(&one, NOW - 9)], 1);
    let token = catalog_of(&l.update(Msg::Tab(Tab::Mods)));
    let (listing, second) = published(&ann, &two, NOW);
    let (_, first) = published(&ann, &one, NOW - 9);
    l.update(Msg::Mods(ModMsg::Catalog {
        token,
        result: Ok((vec![listing], vec![second, first])),
    }));
    l.update(Msg::Tab(Tab::Games));
    l.update(Msg::OpenHostForm);
    l.update(Msg::Tab(Tab::Mods));
    let rows = l.mod_rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].label.digest, two.digest);
    let here = l.installed_version(&rows[0]).unwrap();
    assert_eq!((here.digest, here.version.as_str()), (one.digest, "1"));
    l.update(Msg::Mods(ModMsg::Add(here.digest)));
    assert_eq!(digests(&l), [one.digest]);
    assert!(l.has_other_version_in_game(&rows[0]));
}
