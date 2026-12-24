//! The window: a view of the lobby's state that only turns input into messages.

mod profile;

use std::fmt;

use btm_lobby::btm_config::{Kind, Setting, Value};
use btm_lobby::colors::{COLORS, NAMES};
use btm_lobby::fetch::LinkedMod;
use btm_lobby::install::Place;
use btm_lobby::lobby::bans::{BanMsg, BanPicker, UnitList};
use btm_lobby::lobby::install::{InstallMsg, InstallState, UpdateState};
use btm_lobby::lobby::mods::{
    ModLabel, ModMsg, ModPrompt, ModRow, ModState, NOT_FOLLOWED, Offer, PromptStage, PublishForm,
    PublishStage, RoomModRow, SettingRow, WARNING,
};
use btm_lobby::lobby::{
    AfterDownload, BtmChoice, BtmSettingsState, BtmState, Connection, GameSearch, GuestPhase,
    HostForm, JoinPrompt, JoinRule, Lobby, MapList, MapPicker, Msg, Page, ReleaseList,
    ReleaseOption, RequestRow, SeatRow, Session, Tab, Trust, VersionCheck, short_npub,
};
use btm_lobby::manifest::SettingKind;
use btm_lobby::maps::MapInfo;
use btm_lobby::units::UnitInfo;
use iced::widget::{
    checkbox, column, container, image, opaque, pick_list, responsive, row, rule, scrollable,
    stack, text, text_input, tooltip,
};
use iced::{Alignment, Border, Color, ContentFit, Element, Fill, Length, Size, Theme};
use lobby_core::protocol::{Build, Listing, MAP_MAX, MAX_TEAM, SeatKind, Side};
use lobby_core::room::DECLINES_MAX;
use lobby_net::BtmLog;

use profile::person_link;

use crate::theme::{self, GAP, PAD, Tone, badge, bar, button, empty, group, panel, section, title};
const CHAT_SHOWN: usize = 60;
pub const CHAT_INPUT: &str = "chat-input";
pub const PAGE: &str = "page";
const TILE: f32 = 96.0;
const CARD_PICTURE: f32 = 128.0;
const BIG_PICTURE: f32 = 252.0;
const ROW_PICTURE: f32 = 56.0;
const UNIT_WIDTH: f32 = 250.0;
const SWATCH: f32 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SideOpt(Side);

impl fmt::Display for SideOpt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.0 {
            Side::Arm => "ARM",
            Side::Core => "CORE",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TeamOpt(u8);

impl fmt::Display for TeamOpt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            0 => f.write_str("No team"),
            n => write!(f, "Team {n}"),
        }
    }
}

const SIDES: [SideOpt; 2] = [SideOpt(Side::Arm), SideOpt(Side::Core)];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RuleOpt(JoinRule);

impl fmt::Display for RuleOpt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.0 {
            JoinRule::Friends => "Friends",
            JoinRule::Following => "People I follow",
            JoinRule::Everyone => "Everyone",
            JoinRule::Nobody => "Nobody",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BtmOpt {
    Release(ReleaseOption),
    Local,
}

impl fmt::Display for BtmOpt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BtmOpt::Release(r) => {
                if r.prerelease {
                    write!(f, "{} (prerelease)", r.id)?;
                } else {
                    f.write_str(&r.id)?;
                }
                if !r.installed {
                    f.write_str(" (download)")?;
                }
                Ok(())
            }
            BtmOpt::Local => f.write_str("Local build…"),
        }
    }
}

fn join_rule_picker(rule: JoinRule, on: fn(JoinRule) -> Msg) -> Element<'static, Msg> {
    row![
        text("Join without asking:"),
        pick_list(
            JoinRule::ALL.map(RuleOpt).to_vec(),
            Some(RuleOpt(rule)),
            move |r| on(r.0)
        ),
    ]
    .spacing(GAP)
    .align_y(Alignment::Center)
    .into()
}

pub fn view(lobby: &Lobby) -> Element<'_, Msg> {
    // The pickers scroll only their grid, so what is above it stays in view.
    let below = lobby.page_below();
    let picking = matches!(below, Page::Games | Page::Room)
        && (lobby.map_picker().is_some() || lobby.ban_picker().is_some());
    let body: Element<'_, Msg> = match below {
        Page::Setup => setup(lobby),
        Page::Games => match (lobby.map_picker(), lobby.ban_picker()) {
            (Some(p), _) => responsive(move |size| map_picker(lobby, p, size)).into(),
            (None, Some(p)) => ban_picker(lobby, p),
            (None, None) => games(lobby),
        },
        Page::Mods => match lobby.mod_prompt() {
            Some(p) => mod_prompt(lobby, p),
            None => mods(lobby),
        },
        Page::Friends => friends(lobby),
        Page::Settings => settings(lobby),
        Page::Room => match (lobby.map_picker(), lobby.ban_picker(), lobby.mod_prompt()) {
            (Some(p), _, _) => responsive(move |size| map_picker(lobby, p, size)).into(),
            (None, Some(p), _) => ban_picker(lobby, p),
            (None, None, Some(p)) => mod_prompt(lobby, p),
            (None, None, None) => room(lobby),
        },
        Page::Match => running(lobby),
        Page::Outcome => outcome(lobby),
        Page::Profile => column![].into(),
    };
    let mut page = column![header(lobby), rule::horizontal(1)];
    if let Some(n) = lobby.notice() {
        page = page.push(
            container(
                row![
                    text(n).width(Fill),
                    button("Dismiss")
                        .style(button::secondary)
                        .on_press(Msg::DismissNotice)
                ]
                .spacing(GAP)
                .align_y(Alignment::Center),
            )
            .padding(GAP)
            .style(theme::notice),
        );
    }
    // Open profiles lie over the page, one layer each, so that Back finds every scroll position
    // as it was. Those covered by another profile are empty: only their position is needed.
    let mut layers = stack![if picking {
        Element::from(container(body).padding(PAD).width(Fill).height(Fill))
    } else {
        scrolled(body).id(PAGE).into()
    }];
    if let Some(p) = lobby.profile() {
        for _ in 1..lobby.profile_depth() {
            layers = layers.push(cover(column![].into()));
        }
        layers = layers.push(cover(match lobby.mod_prompt() {
            Some(prompt) => mod_prompt(lobby, prompt),
            None => profile::profile(lobby, p),
        }));
    }
    // iced keeps focus and scrolling by position in the tree, which a notice must not move.
    let mut window = column![page, layers.width(Fill).height(Fill)];
    if lobby.page() == Page::Room && !picking && lobby.mod_prompt().is_none() {
        window = window
            .push(rule::horizontal(1))
            .push(bar(room_actions(lobby)));
    }
    window.into()
}

/// A scrolled layer that hides what is below it.
fn cover(body: Element<'_, Msg>) -> Element<'_, Msg> {
    opaque(
        container(scrolled(body))
            .width(Fill)
            .height(Fill)
            .style(|theme: &Theme| {
                container::background(theme.extended_palette().background.base.color)
            }),
    )
}

fn scrolled(body: Element<'_, Msg>) -> scrollable::Scrollable<'_, Msg> {
    let body = container(body).max_width(theme::PAGE_WIDTH).width(Fill);
    scrollable(container(body).padding(PAD).center_x(Fill)).height(Fill)
}

fn header(lobby: &Lobby) -> Element<'_, Msg> {
    let status = match lobby.connection() {
        Connection::Offline => "offline".to_string(),
        Connection::Connecting => "connecting…".to_string(),
        Connection::Online(_) => {
            let up = lobby.relays().iter().filter(|r| r.connected).count();
            format!("relays {up}/{}", lobby.relays().len())
        }
        Connection::Failed(e) => format!("not connected: {e}"),
    };
    let mut tabs = row![title("btm-lobby").style(text::primary)]
        .spacing(GAP)
        .align_y(Alignment::Center);
    for t in lobby.tabs() {
        let (label, page) = match t {
            Tab::Games => ("Games", Page::Games),
            Tab::Mods => ("Mods", Page::Mods),
            Tab::Friends => ("Friends", Page::Friends),
            Tab::Settings => ("Settings", Page::Settings),
            Tab::Room => ("Room", Page::Room),
        };
        tabs = tabs.push(
            button(label)
                .style(button::tab(page == lobby.page_below()))
                .on_press(Msg::Tab(*t)),
        );
    }
    let mut line = row![].spacing(GAP).align_y(Alignment::Center);
    if matches!(lobby.connection(), Connection::Failed(_)) {
        // Too long to sit beside the tabs.
        tabs = tabs.push(text(status).size(14).style(text::danger));
        line = line.push(container(tabs.wrap()).width(Fill));
    } else {
        line = line.push(container(tabs.wrap()).width(Fill));
        if lobby.page() != Page::Setup {
            line = line.push(text(status).size(14).style(text::secondary));
        }
    }
    bar(line).into()
}

fn field<'a>(label: &'a str, value: &'a str, on: fn(String) -> Msg) -> Element<'a, Msg> {
    column![text(label).size(14), text_input(label, value).on_input(on)]
        .spacing(4.0)
        .into()
}

fn game_dir_field<'a>(lobby: &'a Lobby, label: &'a str) -> Element<'a, Msg> {
    let current = &lobby.form().game_dir;
    let search = lobby.game_search();
    let find = (*search != GameSearch::Running).then_some(Msg::FindGameDir);
    let mut col = column![
        text(label).size(14),
        row![
            text_input(label, current).on_input(Msg::FormGameDir),
            button("Find it").on_press_maybe(find),
        ]
        .spacing(GAP)
        .align_y(Alignment::Center),
    ]
    .spacing(4.0);
    let found = match search {
        GameSearch::NotRun => return col.into(),
        GameSearch::Running => return col.push(text("Looking for the game…").size(13)).into(),
        GameSearch::Done(found) => found,
    };
    let is_current = |dir: &str| dir == current.trim();
    let line = match found.as_slice() {
        [] => {
            "Total Annihilation 3.1 is not in the usual places. Enter the directory that has totala1.hpi and rev31.gp3."
        }
        [dir] if is_current(&dir.display().to_string()) => {
            return col.push(text("Found the game.").size(13)).into();
        }
        [_] => "Found a copy of the game:",
        _ => "Found more than one copy of the game. Choose one:",
    };
    col = col.push(text(line).size(13));
    for dir in found {
        let dir = dir.display().to_string();
        let chosen = is_current(&dir);
        col = col.push(
            row![
                text(dir.clone()).size(13).width(Fill),
                button(text(if chosen { "Chosen" } else { "Use" }).size(13))
                    .style(button::secondary)
                    .on_press_maybe((!chosen).then_some(Msg::FormGameDir(dir))),
            ]
            .spacing(GAP)
            .align_y(Alignment::Center),
        );
    }
    col.into()
}

fn version_line(lobby: &Lobby) -> Element<'_, Msg> {
    let t = match lobby.version() {
        VersionCheck::NotChecked => "Not checked yet.".to_string(),
        VersionCheck::Checking(p) | VersionCheck::Ok(p, _) | VersionCheck::Failed(p, _)
            if p.display().to_string() != lobby.local_path().trim() =>
        {
            "Not checked yet.".to_string()
        }
        VersionCheck::Checking(_) => "Checking…".to_string(),
        VersionCheck::Ok(p, v) => format!("{}: btm-playtest {}", p.display(), v.label()),
        VersionCheck::Failed(p, e) => format!("{}: {e}", p.display()),
    };
    text(t).size(14).into()
}

fn npub_line(lobby: &Lobby) -> Element<'_, Msg> {
    column![
        text("Your key (give it to friends so they can follow you):").size(14),
        row![
            text(lobby.npub())
                .size(13)
                .wrapping(text::Wrapping::Glyph)
                .width(Fill),
            button("Copy")
                .style(button::secondary)
                .on_press(Msg::CopyNpub)
        ]
        .spacing(GAP)
        .align_y(Alignment::Center),
    ]
    .spacing(4.0)
    .into()
}

fn setup(lobby: &Lobby) -> Element<'_, Msg> {
    let f = lobby.form();
    let ready = !f.name.trim().is_empty() && !f.game_dir.trim().is_empty();
    column![
        title("Welcome to btm-lobby"),
        text("Pick a name and tell the lobby where the game is. Your Nostr key was made for you; btm is chosen for each game."),
        field("Name (at most 12 characters)", &f.name, Msg::FormName),
        game_dir_field(lobby, "Game directory (Total Annihilation 3.1c)"),
        npub_line(lobby),
        button("Continue").on_press_maybe(ready.then_some(Msg::FinishSetup)),
    ]
    .spacing(GAP * 2.0)
    .max_width(720)
    .into()
}

fn games(lobby: &Lobby) -> Element<'_, Msg> {
    let mut col = column![].spacing(GAP * 2.0);
    match (lobby.host_form(), lobby.join_prompt()) {
        (Some(form), _) if form.single => col = col.push(single_form(lobby, form)),
        (Some(form), _) => col = col.push(host_form(lobby, form)),
        (None, Some(p)) => col = col.push(join_prompt(lobby, p)),
        (None, None) => {
            col = col.push(
                row![
                    title("Games").width(Fill),
                    button("Single player")
                        .style(button::secondary)
                        .on_press_maybe(lobby.can_play_single().then_some(Msg::OpenSinglePlayer)),
                    button("Host a game")
                        .on_press_maybe(lobby.can_host().then_some(Msg::OpenHostForm)),
                ]
                .spacing(GAP)
                .align_y(Alignment::Center),
            );
        }
    }
    if let Some(d) = download_line(lobby, false) {
        col = col.push(d);
    }
    if lobby.host_form().is_none()
        && lobby.join_prompt().is_none()
        && let Some(own) = own_program(lobby)
    {
        col = col.push(own);
    }
    let list = lobby.games();
    if list.is_empty() {
        col = col.push(empty(
            "No games right now.",
            "A game shows here as soon as someone hosts it.",
        ));
    }
    for l in list {
        col = col.push(game_row(lobby, l));
    }
    col.into()
}

fn host_form<'a>(lobby: &'a Lobby, form: &'a HostForm) -> Element<'a, Msg> {
    let can = lobby.can_host()
        && !form.map.trim().is_empty()
        && form.btm.is_some()
        && lobby.form_mods_refusal().is_none();
    container(
        column![
            section("Host a game"),
            field("Title", &form.title, Msg::HostTitle),
            btm_chooser(lobby, form),
            map_setting(lobby, &form.map, field("Map", &form.map, Msg::HostMap)),
            row![
                text(format!("Seats: {}", form.seats)),
                button("−")
                    .style(button::secondary)
                    .on_press(Msg::HostSeats(form.seats.saturating_sub(1))),
                button("+")
                    .style(button::secondary)
                    .on_press(Msg::HostSeats(form.seats + 1)),
            ]
            .spacing(GAP)
            .align_y(Alignment::Center),
            checkbox(form.commander_death)
                .label("Commander death ends the game for that player")
                .on_toggle(Msg::HostCommanderDeath),
            banned_units(lobby),
            room_mods(lobby),
            join_rule_picker(form.join_rule, Msg::HostJoinRule),
            text("Anyone else asks, and you accept or decline them in the room.")
                .size(13)
                .style(text::secondary),
            row![
                button("Open the room").on_press_maybe(can.then_some(Msg::CreateRoom)),
                button("Cancel")
                    .style(button::secondary)
                    .on_press(Msg::CloseHostForm),
            ]
            .spacing(GAP),
        ]
        .spacing(GAP),
    )
    .padding(PAD)
    .width(Fill)
    .style(panel)
    .into()
}

fn single_form<'a>(lobby: &'a Lobby, form: &'a HostForm) -> Element<'a, Msg> {
    let can = lobby.can_play_single() && form.btm.is_some() && lobby.form_mods_refusal().is_none();
    container(
        column![
            section("Single player"),
            text("btm opens on its own menus, where you pick a campaign or a skirmish.")
                .size(13)
                .style(text::secondary),
            btm_chooser(lobby, form),
            room_mods(lobby),
            row![
                button("Play").on_press_maybe(can.then_some(Msg::PlaySingle)),
                button("btm settings")
                    .style(button::secondary)
                    .on_press(Msg::Tab(Tab::Settings)),
                button("Close")
                    .style(button::secondary)
                    .on_press(Msg::CloseHostForm),
            ]
            .spacing(GAP),
        ]
        .spacing(GAP),
    )
    .padding(PAD)
    .width(Fill)
    .style(panel)
    .into()
}

/// The local build's path field, its Check button and what the check found.
fn local_build_field(lobby: &Lobby) -> Element<'_, Msg> {
    column![
        row![
            text_input("/path/to/btm-playtest", lobby.local_path())
                .on_input(Msg::LocalPath)
                .on_submit(Msg::CheckBtm),
            button("Check")
                .style(button::secondary)
                .on_press(Msg::CheckBtm),
        ]
        .spacing(GAP),
        version_line(lobby),
    ]
    .spacing(4.0)
    .into()
}

fn btm_chooser<'a>(lobby: &'a Lobby, form: &'a HostForm) -> Element<'a, Msg> {
    let mut options: Vec<BtmOpt> = lobby
        .release_options()
        .into_iter()
        .map(BtmOpt::Release)
        .collect();
    options.push(BtmOpt::Local);
    let selected = match &form.btm {
        Some(BtmChoice::Local) => Some(BtmOpt::Local),
        Some(BtmChoice::Release(id)) => options
            .iter()
            .find(|o| matches!(o, BtmOpt::Release(r) if r.id == *id))
            .cloned(),
        None => None,
    };
    let picker: Element<'a, Msg> = match (&form.btm, lobby.host_downloading()) {
        (Some(BtmChoice::Release(id)), true) => text(format!("{id} (downloading)")).into(),
        _ => pick_list(options, selected, |o| {
            Msg::HostBtm(match o {
                BtmOpt::Release(r) => BtmChoice::Release(r.id),
                BtmOpt::Local => BtmChoice::Local,
            })
        })
        .placeholder("Choose a build")
        .into(),
    };
    let fetching = matches!(lobby.releases(), ReleaseList::Fetching);
    let mut col = column![
        row![
            text("btm:"),
            picker,
            button("Refresh")
                .style(button::secondary)
                .on_press_maybe((!fetching).then_some(Msg::RefreshReleases)),
            checkbox(lobby.settings().show_prereleases)
                .label("Show prereleases")
                .on_toggle(Msg::ShowPrereleases),
        ]
        .spacing(GAP)
        .align_y(Alignment::Center)
        .wrap()
    ]
    .spacing(4.0);
    let status = match lobby.releases() {
        ReleaseList::Fetching => Some("Asking GitHub for btm's releases…".to_string()),
        ReleaseList::Failed(e) => Some(format!("Could not list btm's releases: {e}")),
        _ => None,
    };
    if let Some(s) = status {
        col = col.push(text(s).size(13).style(text::secondary));
    }
    match &form.btm {
        Some(BtmChoice::Local) => col = col.push(local_build_field(lobby)),
        Some(BtmChoice::Release(id)) if !lobby.installed().iter().any(|i| i.id == *id) => {
            col = col.push(
                text(if form.single {
                    "Play downloads this release first."
                } else {
                    "Opening the room downloads this release first."
                })
                .size(13)
                .style(text::secondary),
            );
        }
        _ => {}
    }
    col.into()
}

fn join_prompt<'a>(lobby: &'a Lobby, p: &'a JoinPrompt) -> Element<'a, Msg> {
    let matches = lobby.local_label().as_deref() == Some(p.label.as_str());
    let mut col = column![
        section("Join with a local build"),
        text(format!(
            "This host plays on a build of its own, {}. Give the path of your build of the same version.",
            p.label
        )),
        local_build_field(lobby),
    ]
    .spacing(GAP);
    if let Some(mine) = lobby.local_label()
        && !matches
    {
        col = col.push(
            text(format!("Your build is {mine}, not {}.", p.label))
                .size(13)
                .style(text::danger),
        );
    }
    container(
        col.push(
            row![
                button("Join").on_press_maybe(matches.then_some(Msg::JoinLocal)),
                button("Cancel")
                    .style(button::secondary)
                    .on_press(Msg::CloseJoinPrompt),
            ]
            .spacing(GAP),
        ),
    )
    .padding(PAD)
    .width(Fill)
    .style(panel)
    .into()
}

/// The download under way, if any; `all` shows it whatever it is for.
fn download_line(lobby: &Lobby, all: bool) -> Option<Element<'_, Msg>> {
    let d = lobby.download()?;
    if !all && d.then == AfterDownload::Host && lobby.host_form().is_none() {
        return None;
    }
    let what = match d.token {
        None => format!("Looking up btm {}…", d.id),
        Some(_) if d.total > 0 => format!(
            "Downloading btm {}: {:.1} of {:.1} MB",
            d.id,
            d.received as f64 / 1e6,
            d.total as f64 / 1e6
        ),
        Some(_) => format!("Downloading btm {}…", d.id),
    };
    let then = match d.then {
        AfterDownload::Host if lobby.host_form().is_some_and(|f| f.single) => {
            "btm starts when it is done."
        }
        AfterDownload::Host => "The room opens when it is done.",
        AfterDownload::Join { .. } => "You join the game when it is done.",
        AfterDownload::Keep => "You can host and join games on it when it is done.",
    };
    Some(
        container(
            row![
                column![text(what), text(then).size(13).style(text::secondary)].width(Fill),
                button("Cancel")
                    .style(button::secondary)
                    .on_press(Msg::CancelDownload),
            ]
            .spacing(GAP)
            .align_y(Alignment::Center),
        )
        .padding(GAP)
        .style(container::bordered_box)
        .into(),
    )
}

fn map_picture(m: &MapInfo, side: f32) -> Element<'static, Msg> {
    match &m.picture {
        Some(p) => image(p.handle.clone())
            .width(side)
            .height(side)
            .content_fit(ContentFit::Contain)
            .opacity(if m.room_problem().is_some() {
                0.35_f32
            } else {
                1.0
            })
            .into(),
        None => container(text("No picture").size(12).style(text::secondary))
            .center_x(side)
            .center_y(side)
            .style(container::bordered_box)
            .into(),
    }
}

/// Why a map can't be shown from the game data, if there is something to say.
fn maps_status(lobby: &Lobby) -> Option<String> {
    match lobby.maps() {
        MapList::None => None,
        MapList::Loading(_) => Some("Reading the game's maps…".into()),
        MapList::Failed(dir, e) => Some(format!("Could not read maps from {}: {e}", dir.display())),
        MapList::Ready(dir, list) if list.is_empty() => {
            Some(format!("No multiplayer maps in {}.", dir.display()))
        }
        MapList::Ready(..) => None,
    }
}

fn map_facts(m: &MapInfo) -> String {
    let mut facts = Vec::new();
    if !m.players.is_empty() {
        facts.push(format!("{} players", m.players));
    }
    if !m.size.is_empty() {
        facts.push(m.size.clone());
    }
    if !m.planet.is_empty() {
        facts.push(m.planet.clone());
    }
    facts.join(" · ")
}

fn map_conditions(m: &MapInfo) -> String {
    let mut c = Vec::new();
    if let Some((lo, hi)) = m.wind {
        c.push(format!("wind {lo}–{hi}"));
    }
    if let Some(t) = m.tidal {
        c.push(format!("tidal {t}"));
    }
    if let Some(g) = m.gravity {
        c.push(format!("gravity {g}"));
    }
    c.join(" · ")
}

fn map_details(m: &MapInfo, name_size: f32) -> iced::widget::Column<'static, Msg> {
    let mut col = column![text(m.name.clone()).size(name_size)].spacing(4.0);
    if let Some(t) = &m.title {
        col = col.push(text(format!("({t})")).size(13).style(text::secondary));
    }
    let facts = map_facts(m);
    if !facts.is_empty() {
        col = col.push(text(facts).size(14));
    }
    let conditions = map_conditions(m);
    if !conditions.is_empty() {
        col = col.push(text(conditions).size(13).style(text::secondary));
    }
    if !m.description.is_empty() {
        col = col.push(text(m.description.clone()).size(14));
    }
    col
}

/// The map \`name\` with its picture and details, as far as this player's game data has it.
fn map_card(
    lobby: &Lobby,
    name: &str,
    action: Option<Element<'static, Msg>>,
) -> Element<'static, Msg> {
    let mut line = row![].spacing(GAP * 1.5).align_y(Alignment::Center);
    let mut details = match lobby.map_info(name) {
        Some(m) => {
            line = line.push(map_picture(m, CARD_PICTURE));
            map_details(m, 18.0)
        }
        None => {
            let mut col = column![text(name.to_string()).size(18)].spacing(4.0);
            let why = match lobby.maps() {
                MapList::Ready(_, list) if !list.is_empty() => {
                    Some("This map is not in your game data.".to_string())
                }
                _ => maps_status(lobby),
            };
            if let Some(why) = why {
                col = col.push(text(why).size(13).style(text::warning));
            }
            col
        }
    };
    if let Some(a) = action {
        details = details.push(a);
    }
    container(line.push(details.width(Fill)))
        .padding(GAP)
        .width(Fill)
        .style(container::bordered_box)
        .into()
}

/// The map of the host form or room: the picker when there are maps to pick from, else \`typed\`.
fn map_setting<'a>(lobby: &'a Lobby, current: &str, typed: Element<'a, Msg>) -> Element<'a, Msg> {
    if lobby.map_list().is_empty() {
        let mut col = column![typed].spacing(4.0);
        if let Some(s) = maps_status(lobby) {
            let mut status = row![text(s).size(13).style(text::secondary).width(Fill)]
                .spacing(GAP)
                .align_y(Alignment::Center);
            if !matches!(lobby.maps(), MapList::Loading(_)) {
                status = status.push(
                    button("Reload maps")
                        .style(button::secondary)
                        .on_press(Msg::ReloadMaps),
                );
            }
            col = col.push(status);
        }
        return col.into();
    }
    map_card(
        lobby,
        current,
        Some(
            button("Choose map")
                .style(button::secondary)
                .on_press(Msg::OpenMapPicker)
                .into(),
        ),
    )
}

/// A map's picture with why a room can't use it written over it.
fn map_picture_marked(m: &MapInfo, side: f32) -> Element<'static, Msg> {
    let Some(why) = m.room_problem() else {
        return map_picture(m, side);
    };
    stack![
        map_picture(m, side),
        container(
            container(text(why).size(11).center())
                .padding([2, 4])
                .style(container::dark)
        )
        .center_x(side)
        .center_y(side),
    ]
    .into()
}

fn map_tile(m: &MapInfo, picked: bool) -> Element<'static, Msg> {
    let label = text(m.name.clone()).size(12).width(TILE).center();
    button(
        column![
            map_picture_marked(m, TILE),
            if m.room_problem().is_some() && !picked {
                label.style(text::secondary)
            } else {
                label
            },
        ]
        .spacing(4.0)
        .align_x(Alignment::Center),
    )
    .padding(6)
    .style(if picked {
        button::primary
    } else {
        button::secondary
    })
    .on_press(Msg::PickMap(m.name.clone()))
    .into()
}

fn map_picker<'a>(lobby: &'a Lobby, p: &'a MapPicker, size: Size) -> Element<'a, Msg> {
    // Sized to the window, so the maps below still have room in a small one.
    let picture = (size.height * 0.4).min(size.width * 0.35).min(BIG_PICTURE);
    let top = row![
        text_input("Search maps", &p.filter).on_input(Msg::MapFilter),
        button("Reload maps")
            .style(button::secondary)
            .on_press(Msg::ReloadMaps),
        button("Cancel")
            .style(button::secondary)
            .on_press(Msg::CloseMapPicker),
    ]
    .spacing(GAP)
    .align_y(Alignment::Center);
    let roomy = size.height > BIG_PICTURE;
    let mut col = column![].spacing(GAP);
    if roomy {
        col = col.push(title("Choose a map"));
    }
    col = col.push(top);

    let picked = p.picked.as_deref().and_then(|n| lobby.map_info(n));
    col = col.push(match picked {
        Some(m) => container(
            row![
                map_picture_marked(m, picture),
                if roomy {
                    map_details(m, 22.0)
                } else {
                    column![text(m.name.clone()).size(18)]
                }
                    .push(match m.room_problem() {
                        None => Element::from(button("Use this map").on_press(Msg::UseMap)),
                        Some(why) => text(format!(
                            "{why}: a room can carry map names of at most {MAP_MAX} plain characters, so it can't be used."
                        ))
                        .style(text::danger)
                        .into(),
                    })
                    .spacing(GAP)
                    .width(Fill),
            ]
            .spacing(GAP * 2.0),
        )
        .padding(PAD)
        .width(Fill)
        .style(panel)
        .into(),
        None => Element::from(text("Pick a map to see more about it.").style(text::secondary)),
    });

    if let Some(s) = maps_status(lobby) {
        col = col.push(text(s));
    }
    let shown: Vec<&MapInfo> = lobby
        .map_list()
        .iter()
        .filter(|m| m.matches(&p.filter))
        .collect();
    if shown.is_empty() && !lobby.map_list().is_empty() {
        col = col.push(text("No map matches."));
    }
    let picked_name = picked.map(|m| m.name.as_str());
    let tiles = shown
        .into_iter()
        .map(|m| map_tile(m, Some(m.name.as_str()) == picked_name));
    col.push(
        scrollable(container(row(tiles).spacing(GAP).wrap()).width(Fill))
            .height(Fill)
            .spacing(GAP),
    )
    .height(Fill)
    .into()
}

/// The banned units of the host form or the room.
fn banned_units(lobby: &Lobby) -> Element<'_, Msg> {
    let banned = lobby.banned_units();
    let list = if banned.is_empty() {
        text("None. Nobody can build a unit you ban, and computer players can't either.")
            .style(text::secondary)
    } else {
        let mut names: Vec<String> = banned.iter().map(|u| lobby.unit_label(u)).collect();
        names.sort_by_key(|n| n.to_lowercase());
        text(names.join(", "))
    };
    let mut col = column![section("Banned units"), list.size(13)].spacing(GAP);
    if lobby.can_edit_mods() {
        col = col.push(
            button("Choose banned units")
                .style(button::secondary)
                .on_press(Msg::Bans(BanMsg::Open)),
        );
    }
    col.into()
}

fn unit_tile(u: &UnitInfo, banned: bool) -> Element<'static, Msg> {
    let id = u.id.clone();
    column![
        checkbox(banned)
            .label(u.name.clone())
            .size(16)
            .text_size(14)
            .on_toggle(move |on| Msg::Bans(BanMsg::Ban(id.clone(), on))),
        text(format!("{} · {}", u.id, u.description))
            .size(12)
            .style(text::secondary),
    ]
    .spacing(2.0)
    .width(UNIT_WIDTH)
    .into()
}

fn ban_picker<'a>(lobby: &'a Lobby, p: &'a BanPicker) -> Element<'a, Msg> {
    let act = |m| Msg::Bans(m);
    let loading = matches!(lobby.units(), UnitList::Loading(_));
    let top = row![
        text_input("Search units", &p.filter).on_input(move |v| act(BanMsg::Filter(v))),
        button("Reload units")
            .style(button::secondary)
            .on_press_maybe((!loading).then(|| act(BanMsg::Reload))),
        button("Cancel")
            .style(button::secondary)
            .on_press(act(BanMsg::Close)),
    ]
    .spacing(GAP)
    .align_y(Alignment::Center);
    let chosen = row![
        text(format!("{} banned", p.banned.len())).width(Fill),
        button("Clear")
            .style(button::secondary)
            .on_press_maybe((!p.banned.is_empty()).then(|| act(BanMsg::Clear))),
        button("Use this list").on_press(act(BanMsg::Use)),
    ]
    .spacing(GAP)
    .align_y(Alignment::Center);
    let mut col = column![title("Choose banned units"), top, chosen,].spacing(GAP);

    let status = match lobby.units() {
        UnitList::None => Some("Set the game directory in the settings to see its units.".into()),
        UnitList::Loading(_) => Some("Reading the game's units…".into()),
        UnitList::Failed(dir, e) => {
            Some(format!("Could not read units from {}: {e}", dir.display()))
        }
        UnitList::Ready(dir, l) if l.is_empty() => Some(format!("No units in {}.", dir.display())),
        UnitList::Ready(..) => None,
    };
    if let Some(s) = status {
        col = col.push(text(s));
    }
    let shown: Vec<&UnitInfo> = lobby
        .unit_list()
        .iter()
        .filter(|u| u.matches(&p.filter))
        .collect();
    if shown.is_empty() && !lobby.unit_list().is_empty() {
        col = col.push(text("No unit matches."));
    }
    let sides = shown.chunk_by(|a, b| a.side == b.side).map(|units| {
        let side = &units[0].side;
        let tiles = units.iter().map(|u| unit_tile(u, p.banned.contains(&u.id)));
        group(
            column![
                section(if side.is_empty() { "No side" } else { side }),
                row(tiles).spacing(GAP).wrap().vertical_spacing(GAP),
            ]
            .spacing(GAP),
        )
        .into()
    });
    col.push(
        scrollable(column(sides).spacing(GAP * 2.0).width(Fill))
            .height(Fill)
            .spacing(GAP),
    )
    .height(Fill)
    .into()
}

fn game_row(lobby: &Lobby, l: Listing) -> Element<'_, Msg> {
    let host = lobby.host_label(&l);
    let taken = l
        .content
        .seats
        .iter()
        .filter(|s| s.kind != SeatKind::Open)
        .count();
    let mut who = row![].spacing(GAP / 2.0).align_y(Alignment::Center);
    if let Some(t) = lobby.trust(&l.host) {
        who = who.push(trust_badge(t));
    }
    who = who.push(person_link(host.clone(), 13.0, l.host));
    if let Some(seat) = l.content.seats.first().and_then(|s| s.name.clone())
        && seat != host
    {
        who = who.push(
            text(format!("(in game: {seat})"))
                .size(12)
                .style(text::secondary),
        );
    }
    let mut info = column![
        text(l.content.title.clone()).size(16),
        who,
        text(format!(
            "{} · {taken}/{} seats{}",
            l.content.map,
            l.content.seats.len(),
            if l.content.commander_death {
                " · commander death"
            } else {
                ""
            }
        ))
        .size(13),
    ]
    .spacing(2.0)
    .width(Fill);
    let mods = match &l.content.mods {
        Some(m) => match m.iter().filter(|m| m.bans.is_empty()).count() {
            0 => None,
            1 => Some("1 mod".to_string()),
            n => Some(format!("{n} mods")),
        },
        None => Some("Mods this lobby can't read: update btm-lobby to join".to_string()),
    };
    if let Some(m) = mods {
        info = info.push(text(m).size(13));
    }
    match l.content.mods.iter().flatten().map(|m| m.bans.len()).sum() {
        0 => {}
        1 => info = info.push(text("1 banned unit").size(13)),
        n => info = info.push(text(format!("{n} banned units")).size(13)),
    }
    if l.content.ask {
        info = info.push(text("Ask to join").size(13).style(text::secondary));
    }
    let (build, join_label) = match lobby.listing_build(&l) {
        Some((Build::Release(id), true)) => (format!("btm {id}"), "Join"),
        Some((Build::Release(id), false)) => (format!("btm {id}"), "Download and join"),
        Some((Build::Local(label), _)) => (format!("btm local build {label}"), "Join"),
        None => ("btm build unknown to this lobby".to_string(), "Join"),
    };
    info = info.push(text(build).size(13).style(text::secondary));
    let join = button(join_label).on_press_maybe(lobby.can_join(&l).then(|| Msg::Join {
        game: l.game.clone(),
        host: l.host,
    }));
    let mut line = row![].spacing(GAP).align_y(Alignment::Center);
    if let Some(m) = lobby.map_info(&l.content.map) {
        line = line.push(map_picture(m, ROW_PICTURE));
    }
    container(line.push(info).push(join))
        .padding(GAP)
        .style(container::bordered_box)
        .into()
}

// Its own widget, so no text from a listing can sit inside it or pass for it.
fn trust_badge(t: Trust) -> Element<'static, Msg> {
    let label = match t {
        Trust::Friend => "friend",
        Trust::Following => "following",
    };
    badge(label, Tone::Good)
}

fn room(lobby: &Lobby) -> Element<'_, Msg> {
    let host = lobby.is_host();
    let mut col = column![title(lobby.room_title().to_string())].spacing(GAP * 2.0);
    if let Some(s) = lobby.room_status() {
        col = col.push(text(s));
    }
    for w in lobby.btm_warnings() {
        col = col.push(text(w).style(text::warning));
    }
    if let Session::Host(h) = lobby.session()
        && h.room.is_some()
    {
        col = col.push(map_setting(
            lobby,
            lobby.room_map(),
            row![
                text_input("Map", &h.map_draft)
                    .on_input(Msg::MapDraft)
                    .on_submit(Msg::ApplyMap),
                button("Set map")
                    .style(button::secondary)
                    .on_press(Msg::ApplyMap),
            ]
            .spacing(GAP)
            .into(),
        ));
        col = col.push(
            row![
                checkbox(lobby.room_commander_death())
                    .label("Commander death")
                    .on_toggle(Msg::CommanderDeath),
                join_rule_picker(h.join_rule, Msg::JoinRule),
            ]
            .spacing(GAP * 3.0)
            .align_y(Alignment::Center)
            .wrap(),
        );
    } else {
        col = col.push(map_card(lobby, lobby.room_map(), None));
        col = col.push(text(format!(
            "Commander death {}",
            if lobby.room_commander_death() {
                "on"
            } else {
                "off"
            }
        )));
    }

    if lobby.can_edit_mods() || !lobby.banned_units().is_empty() {
        col = col.push(group(banned_units(lobby)));
    }
    if lobby.can_edit_mods()
        || !lobby.room_mod_rows().is_empty()
        || lobby.room_mods_problem().is_some()
    {
        col = col.push(group(room_mods(lobby)));
    }

    let mut seats = column![section("Seats")].spacing(GAP);
    for r in lobby.seat_rows() {
        seats = seats.push(seat_row(lobby, r));
    }
    if host && matches!(lobby.session(), Session::Host(h) if h.room.is_some()) {
        seats = seats.push(
            row![
                button("Add seat")
                    .style(button::secondary)
                    .on_press(Msg::AddSeat),
                button("Remove seat")
                    .style(button::secondary)
                    .on_press(Msg::RemoveSeat),
            ]
            .spacing(GAP),
        );
    }
    col = col.push(group(seats));

    let requests = lobby.request_rows();
    if !requests.is_empty() {
        let mut list = column![section("Asking to join")].spacing(GAP);
        for r in requests {
            list = list.push(request_row(r));
        }
        col = col.push(group(list));
    }

    let mut chat = column![section("Chat")].spacing(4.0);
    let lines = lobby.chat();
    let skip = lines.len().saturating_sub(CHAT_SHOWN);
    for line in lines.into_iter().skip(skip) {
        chat = chat.push(
            row![
                person_link(format!("{}:", lobby.name_of(&line.from)), 14.0, line.from),
                text(line.text).size(14).width(Fill),
            ]
            .spacing(GAP / 2.0),
        );
    }
    let can_chat = match lobby.session() {
        Session::Host(h) => h.room.is_some(),
        Session::Guest(g) => g.phase == GuestPhase::Seated,
        Session::None => false,
    };
    let input = row![
        text_input("Say something", lobby.chat_input())
            .id(CHAT_INPUT)
            .on_input(Msg::ChatInput)
            .on_submit_maybe(can_chat.then_some(Msg::SendChat)),
        button("Send")
            .style(button::secondary)
            .on_press_maybe(can_chat.then_some(Msg::SendChat)),
    ]
    .spacing(GAP);
    // Lines and sections come and go inside their own columns, so the input keeps its position and focus.
    column![col, group(column![chat, input].spacing(4.0))]
        .spacing(GAP * 2.0)
        .into()
}

/// Starting and leaving the room, kept in view below the page.
fn room_actions(lobby: &Lobby) -> Element<'_, Msg> {
    let host = lobby.is_host();
    let mut actions = row![].spacing(GAP).align_y(Alignment::Center);
    if host {
        let check = lobby.check_start();
        actions = actions.push(button("Start").on_press_maybe(check.is_ok().then_some(Msg::Start)));
        if let Err(why) = check {
            actions = actions.push(text(why).size(14));
        }
    }
    let waiting = matches!(lobby.session(), Session::Guest(g) if matches!(g.phase, GuestPhase::Waiting { .. }));
    let leave = if host {
        "Close the room"
    } else if waiting {
        "Cancel"
    } else {
        "Leave"
    };
    actions = actions.push(button(leave).style(button::danger).on_press(Msg::Leave));
    actions.wrap().into()
}

fn color_name(color: u8) -> &'static str {
    NAMES.get(usize::from(color)).copied().unwrap_or("Unknown")
}

/// A square of a player colour, with `mark` on it.
fn swatch(lobby: &Lobby, color: u8, mark: &'static str) -> container::Container<'static, Msg> {
    let [r, g, b] = lobby
        .player_colors()
        .get(usize::from(color))
        .copied()
        .unwrap_or_default();
    let fill = Color::from_rgb8(r, g, b);
    let ink = if fill.relative_luminance() > 0.18 {
        Color::BLACK
    } else {
        Color::WHITE
    };
    container(text(mark).size(16).line_height(1.0).color(ink))
        .center(SWATCH)
        .style(move |theme: &Theme| container::Style {
            background: Some(fill.into()),
            border: Border {
                color: theme.extended_palette().background.strongest.color,
                width: 1.0,
                radius: 2.0.into(),
            },
            ..container::Style::default()
        })
}

fn color_picker(lobby: &Lobby, slot: u8, current: u8) -> Element<'static, Msg> {
    row((0..COLORS as u8).map(|c| {
        let name = color_name(c);
        let picked = c == current;
        let holder = lobby.color_holder(slot, c);
        let (mark, tip) = match &holder {
            _ if picked => ("•", format!("{name} (this seat's)")),
            Some(who) => ("×", format!("{name}: taken by {who}")),
            None => ("", name.to_string()),
        };
        let free = holder.is_none() && !picked;
        let choice = button(swatch(lobby, c, mark))
            .padding(2)
            .style(move |theme: &Theme, status| {
                let palette = theme.extended_palette();
                button::Style {
                    border: Border {
                        color: if picked {
                            palette.background.base.text
                        } else if matches!(status, button::Status::Hovered) {
                            palette.primary.base.color
                        } else {
                            Color::TRANSPARENT
                        },
                        width: 2.0,
                        radius: 4.0.into(),
                    },
                    ..button::Style::default()
                }
            })
            .on_press_maybe(free.then_some(Msg::SeatColor(slot, c)));
        tooltip(
            choice,
            container(text(tip).size(12))
                .padding([2, 6])
                .style(container::rounded_box),
            tooltip::Position::Top,
        )
        .into()
    }))
    .into()
}

fn seat_row(lobby: &Lobby, r: SeatRow) -> Element<'static, Msg> {
    let slot = r.seat.slot;
    let label = if r.mine {
        format!("{} (you)", r.label)
    } else {
        r.label.clone()
    };
    let name = match r.seat.pubkey {
        Some(pk) if r.seat.kind == SeatKind::Human => person_link(label, 16.0, pk),
        _ => text(label).into(),
    };
    let mut line = row![
        text(format!("{}.", slot + 1)).width(Length::Fixed(28.0)),
        container(name).width(Length::Fixed(140.0)),
    ]
    .spacing(GAP)
    .align_y(Alignment::Center);
    if r.editable {
        line = line
            .push(pick_list(
                &SIDES[..],
                Some(SideOpt(r.seat.side)),
                move |s| Msg::SeatSide(slot, s.0),
            ))
            .push(color_picker(lobby, slot, r.seat.color))
            .push(pick_list(
                (0..=MAX_TEAM).map(TeamOpt).collect::<Vec<_>>(),
                Some(TeamOpt(r.seat.team)),
                move |t| Msg::SeatTeam(slot, t.0),
            ));
    } else if r.seat.kind != SeatKind::Open {
        line = line
            .push(text(SideOpt(r.seat.side).to_string()))
            .push(swatch(lobby, r.seat.color, ""))
            .push(text(format!(
                "{} · {}",
                color_name(r.seat.color),
                TeamOpt(r.seat.team)
            )));
    }
    if r.can_add_computer {
        line = line.push(
            button("Add computer")
                .style(button::secondary)
                .on_press(Msg::AddComputer(slot)),
        );
    }
    if r.can_remove_computer {
        line = line.push(
            button("Remove computer")
                .style(button::secondary)
                .on_press(Msg::RemoveComputer(slot)),
        );
    }
    if r.can_kick
        && let Some(pk) = r.seat.pubkey
    {
        line = line.push(button("Kick").style(button::danger).on_press(Msg::Kick(pk)));
    }
    line.wrap().into()
}

fn request_row(r: RequestRow) -> Element<'static, Msg> {
    let mut who = row![person_link(r.label.clone(), 16.0, r.pubkey)]
        .spacing(GAP / 2.0)
        .align_y(Alignment::Center);
    // Its own widget, like trust_badge, so the requester's chosen name can't pass for it.
    if r.follows_me {
        who = who.push(badge("follows you", Tone::Good));
    }
    if r.name != r.label {
        who = who.push(
            text(format!("(name: {})", r.name))
                .size(12)
                .style(text::secondary),
        );
    }
    let declined = match r.declined {
        0 => None,
        n if n + 1 >= DECLINES_MAX => Some(format!(
            "declined {n} times before; declining again refuses them for this room"
        )),
        1 => Some("declined once before".to_string()),
        n => Some(format!("declined {n} times before")),
    };
    if let Some(declined) = declined {
        who = who.push(text(declined).size(12).style(text::warning));
    }
    row![
        container(who.wrap()).width(Fill),
        button("Accept").on_press(Msg::AcceptRequest(r.pubkey)),
        button("Decline")
            .style(button::danger)
            .on_press(Msg::DeclineRequest(r.pubkey)),
    ]
    .spacing(GAP)
    .align_y(Alignment::Center)
    .into()
}

fn running(lobby: &Lobby) -> Element<'_, Msg> {
    let state = match lobby.btm() {
        BtmState::Starting => "Starting btm…",
        BtmState::Running if lobby.is_playing_alone() => "btm is running.",
        BtmState::Running => "btm is running. The lobby shows how the match ended when btm exits.",
        BtmState::Idle => "btm has stopped.",
    };
    let stop = if lobby.is_host() {
        "Cancel the match"
    } else {
        "Stop btm"
    };
    column![
        title(if lobby.is_playing_alone() {
            "Single player"
        } else {
            "Match"
        }),
        text(state),
        button(stop)
            .style(button::danger)
            .on_press_maybe((lobby.btm() != BtmState::Idle).then_some(Msg::StopBtm)),
    ]
    .spacing(GAP * 2.0)
    .into()
}

fn outcome(lobby: &Lobby) -> Element<'_, Msg> {
    let mut col = column![title("Match over")].spacing(GAP * 2.0);
    if let Some(f) = lobby.outcome() {
        col = col.push(text(f.text.clone()));
        if let Some(code) = f.code {
            col = col.push(text(format!("Exit code {code}")).size(14));
        }
        if let Some(l) = &f.lockstep {
            col = col.push(
                container(text(l.trim_end().to_string()).size(14))
                    .padding(GAP)
                    .style(container::rounded_box),
            );
        }
        if f.outcome.is_some() {
            col = col.push(btm_log(f.log.as_ref()));
        }
    }
    col.push(button("Back to games").on_press(Msg::CloseOutcome))
        .into()
}

fn btm_log(log: Option<&BtmLog>) -> Element<'_, Msg> {
    let Some(log) = log else {
        return text("btm's log could not be saved.").size(14).into();
    };
    let count = |n: usize, what: &str| match n {
        0 => format!("no {what}s"),
        1 => format!("1 {what}"),
        n => format!("{n} {what}s"),
    };
    column![
        text(format!(
            "btm's log has {} and {}.",
            count(log.errors, "error"),
            count(log.warnings, "warning")
        )),
        row![
            text(log.path.display().to_string())
                .size(13)
                .wrapping(text::Wrapping::Glyph)
                .width(Fill),
            button("Copy path")
                .style(button::secondary)
                .on_press(Msg::CopyLogPath)
        ]
        .spacing(GAP)
        .align_y(Alignment::Center),
    ]
    .spacing(4.0)
    .into()
}

fn friends(lobby: &Lobby) -> Element<'_, Msg> {
    let add = column![
        npub_line(lobby),
        section("Follow a friend"),
        row![
            text_input("npub1…", lobby.friend_input())
                .on_input(Msg::FriendInput)
                .on_submit(Msg::Follow),
            button("Follow").on_press(Msg::Follow),
        ]
        .spacing(GAP),
    ]
    .spacing(PAD);
    let mut col = column![group(add)].spacing(GAP * 2.0);
    let unfollow = |pk| {
        button("Unfollow")
            .style(button::secondary)
            .on_press(Msg::Unfollow(pk))
    };
    let sections = [
        ("Friends", lobby.friends(), false),
        ("Following", lobby.following_only(), false),
        ("Followers", lobby.followers_only(), true),
    ];
    for (title, keys, follow_back) in sections {
        let mut list = column![section(title)].spacing(GAP);
        if keys.is_empty() {
            list = list.push(text("Nobody yet.").size(14).style(text::secondary));
        }
        for pk in keys {
            let action = if follow_back {
                button("Follow back").on_press(Msg::FollowBack(pk))
            } else {
                unfollow(pk)
            };
            list = list.push(person_row(lobby, pk, action));
        }
        col = col.push(group(list));
    }
    col.into()
}

fn person_row<'a>(
    lobby: &Lobby,
    pk: lobby_core::PublicKey,
    action: iced::widget::Button<'a, Msg>,
) -> Element<'a, Msg> {
    let name = lobby
        .profile_name(&pk)
        .map_or_else(|| short_npub(&pk), str::to_string);
    row![
        column![
            person_link(name, 16.0, pk),
            text(lobby_core::identity::npub(&pk))
                .size(12)
                .wrapping(text::Wrapping::Glyph)
                .style(text::secondary)
        ]
        .width(Fill),
        action,
    ]
    .spacing(GAP)
    .align_y(Alignment::Center)
    .into()
}

fn settings(lobby: &Lobby) -> Element<'_, Msg> {
    if lobby.is_in_session() {
        return column![
            btm_settings(lobby),
            text("btm reads these when the match starts. To change the lobby's own settings, leave the room.")
                .size(13),
        ]
        .spacing(GAP * 2.0)
        .max_width(720)
        .into();
    }
    let f = lobby.form();
    let mut relays = column![
        text("Relays (comma-separated, ws:// or wss://)").size(14),
        text_input("wss://…", &f.relays).on_input(Msg::FormRelays),
    ]
    .spacing(4.0);
    if std::env::var_os(lobby_core::settings::RELAYS_ENV).is_some() {
        relays = relays.push(text("BTM_LOBBY_RELAYS is set and replaces this list.").size(13));
    }
    for r in lobby.relays() {
        relays = relays.push(
            text(format!(
                "{}: {}",
                r.url,
                if r.connected {
                    "connected"
                } else {
                    "not connected"
                }
            ))
            .size(13),
        );
    }
    let mut builds = column![section("btm releases you have")].spacing(GAP);
    if lobby.installed().is_empty() {
        builds = builds.push(
            text("None yet: hosting or joining downloads the release a game needs, or get the newest one now.")
                .size(13)
                .style(text::secondary),
        );
    }
    for i in lobby.installed() {
        builds = builds.push(
            row![
                text(i.id.clone()).width(Fill),
                button("Remove")
                    .style(button::secondary)
                    .on_press(Msg::RemoveBuild(i.id.clone())),
            ]
            .spacing(GAP)
            .align_y(Alignment::Center),
        );
    }
    builds = builds.push(match download_line(lobby, true) {
        Some(d) => d,
        None => newest_button(lobby),
    });
    let own = column![
        section("Lobby settings"),
        field("Name (at most 12 characters)", &f.name, Msg::FormName),
        game_dir_field(lobby, "Game directory"),
        relays,
        button("Save").on_press(Msg::SaveSettings),
    ]
    .spacing(PAD);
    column![
        group(own),
        group(builds),
        btm_settings(lobby),
        update_settings(lobby),
        text(format!(
            "Config directory: {}",
            lobby.config_dir().display()
        ))
        .size(13)
        .style(text::secondary),
    ]
    .spacing(GAP * 2.0)
    .max_width(720)
    .into()
}

/// An update of the lobby itself, or the offer to install it, when there is one.
fn own_program(lobby: &Lobby) -> Option<Element<'_, Msg>> {
    let col = match lobby.update_state() {
        UpdateState::Offered(..) | UpdateState::Downloading { .. } | UpdateState::Ready(_) => {
            update_offer(lobby)?
        }
        _ => install_offer(lobby)?,
    };
    Some(
        container(col)
            .padding(GAP)
            .width(Fill)
            .style(container::bordered_box)
            .into(),
    )
}

fn own_row<'a>(what: String, label: &'a str, on: Option<InstallMsg>) -> iced::widget::Row<'a, Msg> {
    row![
        text(what).width(Fill),
        button(label).on_press_maybe(on.map(Msg::Install))
    ]
    .spacing(GAP)
    .align_y(Alignment::Center)
}

fn update_offer(lobby: &Lobby) -> Option<Element<'_, Msg>> {
    let mine = &lobby.this_copy()?.version;
    Some(match lobby.update_state() {
        UpdateState::Offered(r, failed) => {
            let new = r.id.trim_start_matches('v');
            let mb = r.asset.as_ref().map_or(0, |a| a.size) as f64 / 1e6;
            let what = format!("btm-lobby {new} is out. You have {mine}.");
            let mut col = column![
                own_row(what, "Update", Some(InstallMsg::Update)),
                text(format!("Downloads {mb:.1} MB from GitHub."))
                    .size(13)
                    .style(text::secondary),
            ]
            .spacing(4.0);
            if let Some(e) = failed {
                col = col.push(
                    text(format!("Not updated, {mine} is still installed: {e}"))
                        .size(13)
                        .style(text::danger),
                );
            }
            col.into()
        }
        UpdateState::Downloading {
            release,
            received,
            total,
            ..
        } => {
            let what = format!(
                "Downloading btm-lobby {}: {:.1} of {:.1} MB",
                release.id.trim_start_matches('v'),
                *received as f64 / 1e6,
                *total as f64 / 1e6
            );
            own_row(what, "Cancel", Some(InstallMsg::CancelUpdate)).into()
        }
        UpdateState::Ready(new) => {
            let what = format!("btm-lobby {new} is installed. Restart the lobby to use it.");
            let on = lobby.can_restart().then_some(InstallMsg::Restart);
            own_row(what, "Restart", on).into()
        }
        _ => return None,
    })
}

fn install_offer(lobby: &Lobby) -> Option<Element<'_, Msg>> {
    let copy = lobby.this_copy()?;
    let small = |s: String| text(s).size(13).style(text::secondary);
    if let InstallState::Done(report) = lobby.install_state() {
        let on = lobby.can_restart().then_some(InstallMsg::Restart);
        let what = if report.in_menu {
            "btm-lobby is installed: it is in your applications menu."
        } else {
            "btm-lobby is installed."
        }
        .to_string();
        let mut col = column![own_row(what, "Start the installed one", on)].spacing(GAP);
        for path in &report.kept {
            col = col.push(
                text(format!(
                    "{} was there already and isn't btm-lobby's, so it was left as it is.",
                    path.display()
                ))
                .size(13)
                .style(text::warning),
            );
        }
        for e in &report.failed {
            col = col.push(
                text(format!("Could not be written: {e}"))
                    .size(13)
                    .style(text::warning),
            );
        }
        if let Some(line) = &report.path_line {
            col = col
                .push(small(
                    "To start it as btm-lobby in a terminal, log in again. If that isn't enough, add this line to ~/.profile:"
                        .into(),
                ))
                .push(
                    row![
                        text(line).size(13).width(Fill),
                        button("Copy")
                            .style(button::secondary)
                            .on_press(Msg::Install(InstallMsg::CopyPathLine)),
                    ]
                    .spacing(GAP)
                    .align_y(Alignment::Center),
                );
        }
        return Some(col.into());
    }
    if !lobby.can_install() {
        return None;
    }
    let mine = &copy.version;
    let what = match &copy.place {
        Place::Other(Some(there)) => {
            format!("btm-lobby {there} is installed. This is another copy, {mine}.")
        }
        Place::Other(None) => "The installed btm-lobby doesn't start.".to_string(),
        _ => "This copy of btm-lobby isn't installed.".to_string(),
    };
    let label = match (&copy.place, lobby.install_state()) {
        (_, InstallState::Installing) => "Installing…",
        (Place::NotInstalled, _) => "Install btm-lobby",
        _ => "Replace it with this one",
    };
    let ready = *lobby.install_state() != InstallState::Installing;
    let mut col = column![
        own_row(what, label, ready.then_some(InstallMsg::Install)),
        small(
            "Installing adds it to your applications menu and makes it a command, btm-lobby. An installed release asks GitHub for a newer one each time it starts, which shows GitHub your IP address. Settings turns that off."
                .into()
        ),
    ]
    .spacing(4.0);
    if let InstallState::Failed(e) = lobby.install_state() {
        col = col.push(
            text(format!("Could not install: {e}"))
                .size(13)
                .style(text::danger),
        );
    }
    Some(col.into())
}

fn update_settings(lobby: &Lobby) -> Option<Element<'_, Msg>> {
    let copy = lobby.this_copy()?;
    let mut col = column![
        section("Lobby updates"),
        text(format!("You have btm-lobby {}.", copy.version)).size(13),
        checkbox(lobby.settings().check_updates)
            .label("Ask GitHub for a newer btm-lobby when it starts (GitHub sees your IP address)")
            .on_toggle(|on| Msg::Install(InstallMsg::CheckAtStart(on))),
    ]
    .spacing(GAP);
    if !copy.updates {
        let why = if copy.place == Place::Installed {
            "This build isn't a release, so it isn't updated."
        } else {
            "Only an installed release does this. This copy isn't installed."
        };
        return Some(group(col.push(text(why).size(13))).into());
    }
    let status = match lobby.update_state() {
        UpdateState::NotChecked => "Not checked since the lobby started.".to_string(),
        UpdateState::Checking => "Asking GitHub…".to_string(),
        UpdateState::CheckFailed(e) => format!("Could not check: {e}"),
        UpdateState::UpToDate => "This is the newest version.".to_string(),
        _ => return Some(group(col.push(update_offer(lobby))).into()),
    };
    let on = lobby.can_check_update().then_some(InstallMsg::Check);
    col = col.push(own_row(status, "Check now", on));
    Some(group(col).into())
}

fn newest_button(lobby: &Lobby) -> Element<'_, Msg> {
    let finding = lobby.is_finding_newest();
    let mut line = row![
        button("Download the newest btm")
            .style(button::secondary)
            .on_press_maybe((!finding).then_some(Msg::DownloadNewest)),
    ]
    .spacing(GAP)
    .align_y(Alignment::Center);
    if finding {
        line = line.push(
            text("Asking GitHub for btm's releases…")
                .size(13)
                .style(text::secondary),
        );
    }
    line.into()
}

/// btm's own settings, as the btm on this machine describes them.
fn btm_settings(lobby: &Lobby) -> Element<'_, Msg> {
    let mut col = column![section("btm settings")].spacing(GAP);
    match lobby.btm_settings() {
        BtmSettingsState::NoBtm => {
            col = col.push(text("They show here once you have a btm release.").size(13));
        }
        BtmSettingsState::Loading => col = col.push(text("Asking btm for its settings…").size(13)),
        BtmSettingsState::Failed(e) => {
            col = col.push(text(e.clone()).size(13).style(text::danger));
        }
        BtmSettingsState::Ready(b) => {
            for s in &b.settings {
                col = col.push(btm_setting(lobby, s));
            }
            col = col
                .push(
                    button("Save btm settings")
                        .on_press_maybe(lobby.has_btm_changes().then_some(Msg::SaveBtmSettings)),
                )
                .push(
                    text(format!("Kept in {}", b.path.display()))
                        .size(13)
                        .style(text::secondary),
                );
        }
    }
    group(col).into()
}

fn btm_setting<'a>(lobby: &Lobby, s: &'a Setting) -> Element<'a, Msg> {
    let value = lobby.btm_value(s);
    let key = s.key.clone();
    let help = text(s.help.as_str()).size(12).style(text::secondary);
    let field: Element<'a, Msg> = match (&s.kind, &value) {
        (Kind::Size { choices, .. }, Value::Text(t)) => {
            let typed = key.clone();
            let mut line = row![
                text(s.label.as_str()),
                text_input("640x480", t)
                    .on_input(move |v| Msg::BtmSetting(typed.clone(), Value::Text(v)))
                    .width(Length::Fixed(140.0)),
            ]
            .spacing(GAP)
            .align_y(Alignment::Center);
            for c in choices {
                line = line.push(
                    button(c.as_str())
                        .style(button::secondary)
                        .on_press(Msg::BtmSetting(key.clone(), Value::Text(c.clone()))),
                );
            }
            line.into()
        }
        (_, v) => checkbox(*v == Value::Bool(true))
            .label(s.label.as_str())
            .on_toggle(move |on| Msg::BtmSetting(key.clone(), Value::Bool(on)))
            .into(),
    };
    let mut line = row![field].spacing(GAP).align_y(Alignment::Center);
    if lobby.can_reset_btm(&s.key) {
        line = line.push(
            button(text("Reset to default").size(13))
                .style(button::text)
                .on_press(Msg::ResetBtmSetting(s.key.clone())),
        );
    }
    let mut col = column![line, help].spacing(2.0);
    if let Err(why) = s.kind.check(&value) {
        col = col.push(text(format!("Takes {why}.")).size(12).style(text::danger));
    }
    col.into()
}

fn act(m: ModMsg) -> Msg {
    Msg::Mods(m)
}

fn mod_title(l: &ModLabel) -> String {
    format!("{} {}", l.name, l.version).trim_end().to_string()
}

/// Who published a mod. The marker is its own widget, so no text of an event can sit in it or
/// pass for it.
fn mod_author(lobby: &Lobby, l: &ModLabel) -> Element<'static, Msg> {
    let mut line = row![].spacing(GAP).align_y(Alignment::Center);
    if !l.followed {
        line = line.push(badge(NOT_FOLLOWED, Tone::Alert));
    }
    let who: Element<'static, Msg> = match l.author {
        Some(pk) => {
            let name = if pk == lobby.me() {
                "you".to_string()
            } else {
                lobby.person_label(&pk)
            };
            row![text("by ").size(13), person_link(name, 13.0, pk)].into()
        }
        None => text("nobody the relays know of publishes it")
            .size(13)
            .into(),
    };
    line.push(who)
        .push(text(l.digest.short()).size(12).style(text::secondary))
        .wrap()
        .into()
}

fn mods(lobby: &Lobby) -> Element<'_, Msg> {
    let mut col = column![
        row![
            title("Mods").width(Fill),
            button("Refresh")
                .style(button::secondary)
                .on_press_maybe((!lobby.is_fetching_mods()).then(|| act(ModMsg::Refresh))),
            button("Publish mod").on_press_maybe(
                lobby
                    .publish_form()
                    .is_none()
                    .then(|| act(ModMsg::OpenPublish))
            ),
        ]
        .spacing(GAP)
        .align_y(Alignment::Center)
    ]
    .spacing(GAP * 2.0);
    if let Some(f) = lobby.publish_form() {
        col = col.push(publish_form(lobby, f));
    }
    if let Some(e) = lobby.mods_problem() {
        col = col.push(text(e).style(text::danger));
    }
    let rows = lobby.mod_rows();
    if rows.is_empty() {
        col = col.push(text(if lobby.is_fetching_mods() {
            "Asking the relays for mods…"
        } else if lobby.shows_everyones_mods() {
            "No mods found."
        } else {
            "No mods by people you follow."
        }));
    }
    for r in rows {
        col = col.push(mod_row(lobby, r));
    }
    col.push(
        checkbox(lobby.shows_everyones_mods())
            .label("Show mods from authors you don't follow")
            .on_toggle(|on| act(ModMsg::Everyone(on))),
    )
    .push(text(WARNING).size(13).style(text::warning))
    .into()
}

fn mod_row(lobby: &Lobby, r: ModRow) -> Element<'static, Msg> {
    let mut info = column![
        text(mod_title(&r.label)).size(16),
        mod_author(lobby, &r.label),
    ]
    .spacing(2.0)
    .width(Fill);
    if !r.description.is_empty() {
        info = info.push(text(r.description).size(13));
    }
    let label = match r.offer {
        Offer::Installed => "Installed".to_string(),
        Offer::Install => "Install".to_string(),
        Offer::Update => format!("Update to {}", r.label.version),
    };
    let install =
        (r.offer != Offer::Installed).then(|| act(ModMsg::Install(r.label.digest, r.label.author)));
    container(
        row![info, button(text(label)).on_press_maybe(install)]
            .spacing(GAP)
            .align_y(Alignment::Center),
    )
    .padding(GAP)
    .style(container::bordered_box)
    .into()
}

fn publish_form<'a>(lobby: &Lobby, f: &'a PublishForm) -> Element<'a, Msg> {
    let input = |label, value, on: fn(String) -> ModMsg| {
        column![
            text(label).size(14),
            text_input("", value).on_input(move |v| act(on(v)))
        ]
        .spacing(4.0)
    };
    let editing = f.stage == PublishStage::Editing;
    let id = input(
        "Mod id (a-z, 0-9, _ and -); the same id again is an update",
        &f.mod_id,
        ModMsg::PublishId,
    );
    let description = input(
        if f.by_hand {
            "Description (optional); empty takes the one in mod.json"
        } else {
            "Description (optional); mod.json has none"
        },
        &f.description,
        ModMsg::PublishDescription,
    );
    let mut col = column![section("Publish a mod")].spacing(GAP);
    if f.by_hand {
        col = col
            .push(input("URL of the manifest", &f.url, ModMsg::PublishUrl))
            .push(id)
            .push(description)
            .push(input(
                "Folder of the mod's files (optional, ends in /)",
                &f.base,
                ModMsg::PublishBase,
            ))
            .push(
                row![
                    input(
                        "GitHub release (optional): owner/repo",
                        &f.repo,
                        ModMsg::PublishRepo
                    ),
                    input("Its tag", &f.tag, ModMsg::PublishTag),
                ]
                .spacing(GAP),
            );
    } else {
        let read = editing && !f.link.trim().is_empty();
        col = col.push(
            column![
                text("GitHub link to the mod's manifest (mod.json), in a repository or a release")
                    .size(14),
                row![
                    text_input("https://github.com/…/mod.json", &f.link)
                        .on_input(|v| act(ModMsg::PublishLink(v)))
                        .on_submit(act(ModMsg::ReadLink)),
                    button("Look up").on_press_maybe(read.then(|| act(ModMsg::ReadLink))),
                ]
                .spacing(GAP)
                .align_y(Alignment::Center),
            ]
            .spacing(4.0),
        );
        if let Some(l) = &f.linked {
            col = col.push(linked_mod(l, f));
            col = if f.changes_id || f.mod_id.is_empty() {
                col.push(id)
            } else {
                col.push(publish_as(lobby, f))
            };
            if l.description.is_empty() {
                col = col.push(description);
            }
        }
    }
    if let Some(old) = lobby
        .publish_updates()
        .filter(|_| f.by_hand || f.changes_id)
    {
        col = col.push(text(format!("This updates your mod {}.", old.title.trim_end())).size(13));
    }
    if let Some(warning) = lobby.publish_warning() {
        col = col.push(text(warning).size(13).style(text::warning));
    }
    let status = match f.stage {
        PublishStage::Editing if f.by_hand || f.linked.is_some() => {
            "The lobby first downloads the mod from these places, as other players would.".into()
        }
        PublishStage::Editing => "The lobby fills in the rest from the link.".to_string(),
        PublishStage::ReadingLink { .. } => "Reading the manifest and finding its files…".into(),
        PublishStage::Checking { progress: p, .. } if p.files_total > 0 => {
            format!("Checking: {} of {} files", p.files, p.files_total)
        }
        PublishStage::Checking { .. } => "Checking the manifest…".to_string(),
        PublishStage::Publishing => "Publishing…".to_string(),
    };
    let mut actions = row![].spacing(GAP);
    if f.by_hand || f.linked.is_some() {
        actions = actions.push(
            button("Check and publish").on_press_maybe(f.can_check().then(|| act(ModMsg::Publish))),
        );
    }
    let other = if f.by_hand {
        "Use a GitHub link"
    } else {
        "Enter by hand"
    };
    actions = actions
        .push(
            button(other)
                .style(button::secondary)
                .on_press_maybe(editing.then(|| act(ModMsg::PublishByHand(!f.by_hand)))),
        )
        .push(button("Cancel").style(button::secondary).on_press_maybe(
            (f.stage != PublishStage::Publishing).then(|| act(ModMsg::ClosePublish)),
        ));
    container(
        col.push(text(status).size(13).style(text::secondary))
            .push(actions),
    )
    .padding(PAD)
    .width(Fill)
    .style(panel)
    .into()
}

/// What publishing does under the id the lobby chose.
fn publish_as<'a>(lobby: &Lobby, f: &PublishForm) -> Element<'a, Msg> {
    let id = &f.mod_id;
    let says = match lobby.publish_updates() {
        Some(old) => format!("Updates your mod {} (id {id})", old.title.trim_end()),
        None if lobby.knows_own_mods() => format!("New mod, with the id {id}"),
        None => format!("Published with the id {id}"),
    };
    let editing = f.stage == PublishStage::Editing;
    row![
        text(says).size(14),
        button(text("Change").size(12))
            .style(button::secondary)
            .on_press_maybe(editing.then(|| act(ModMsg::PublishChangeId))),
    ]
    .spacing(GAP)
    .align_y(Alignment::Center)
    .into()
}

/// What the link led to: the mod, and where players will get it.
fn linked_mod<'a>(l: &'a LinkedMod, f: &'a PublishForm) -> Element<'a, Msg> {
    let line = |s: String| text(s).size(12).style(text::secondary);
    let mut col = column![text(format!("{} {}", l.name, l.version)).size(16)].spacing(4.0);
    if !l.description.is_empty() {
        col = col.push(text(&f.description).size(13));
    }
    col = col.push(line(format!("Manifest: {}", l.url)));
    if !f.repo.is_empty() {
        col = col.push(line(format!("Files: the release {} of {}", f.tag, f.repo)));
    }
    if !f.base.is_empty() {
        col = col.push(line(format!("Files: {}", f.base)));
    }
    if let Some(e) = &l.unsearched {
        col = col.push(
            text(format!(
                "Could not look for the files in the repository's releases ({e}). That only matters if some are not in the folder."
            ))
            .size(13)
            .style(text::warning),
        );
    }
    if !l.missing.is_empty() {
        let mut names = l.missing[..l.missing.len().min(3)].join(", ");
        if l.missing.len() > 3 {
            names.push_str(&format!(" and {} more", l.missing.len() - 3));
        }
        col = col.push(
            text(format!(
                "The release has no file with the digest of: {names}. Attach the exact files the manifest was made with and look up again, or enter by hand the folder they are in."
            ))
            .size(13)
            .style(text::danger),
        );
    }
    container(col)
        .padding(GAP)
        .width(Fill)
        .style(container::bordered_box)
        .into()
}

fn mod_prompt<'a>(lobby: &'a Lobby, p: &'a ModPrompt) -> Element<'a, Msg> {
    let title = match p.stage {
        PromptStage::LookingUp => "Looking up where the mods are…",
        PromptStage::Asking => "Download these mods?",
        PromptStage::Fetching => "Downloading mods",
        PromptStage::Failed => "Not every mod could be downloaded",
    };
    let mut col = column![theme::title(title)].spacing(GAP * 2.0);
    if p.to_fetch().next().is_some() {
        col = col.push(
            text(
                "Each address below may be contacted, and learns your IP address. Nothing else is.",
            )
            .size(14),
        );
    }
    let mut warn = false;
    for m in &p.mods {
        let label = lobby.prompt_label(m);
        warn |= !label.followed;
        let mut card =
            column![text(mod_title(&label)).size(16), mod_author(lobby, &label)].spacing(4.0);
        let state = match &m.state {
            ModState::Downloaded => Some("Already downloaded".to_string()),
            ModState::Waiting => None,
            ModState::Fetching(f) => Some(format!(
                "{} of {} files, {:.1} MB",
                f.files,
                f.files_total.max(1),
                f.received as f64 / 1e6
            )),
            ModState::Failed(e) => Some(format!("Failed: {e}")),
            ModState::NoSource => Some("Nobody publishes it, so it can't be downloaded.".into()),
        };
        if let Some(s) = state {
            let failed = matches!(m.state, ModState::Failed(_) | ModState::NoSource);
            card = card.push(text(s).size(14).style(if failed {
                text::danger
            } else {
                text::default
            }));
        }
        if !matches!(m.state, ModState::Downloaded | ModState::NoSource) {
            for s in m.sources() {
                card = card.push(
                    row![
                        text(s.host).size(15),
                        text(s.detail).size(12).style(text::secondary)
                    ]
                    .spacing(GAP)
                    .align_y(Alignment::Center)
                    .wrap(),
                );
            }
        }
        col = col.push(
            container(card)
                .padding(GAP)
                .width(Fill)
                .style(container::bordered_box),
        );
    }
    if warn {
        col = col.push(text(WARNING).size(14).style(text::warning));
    }
    let mut actions = row![].spacing(GAP);
    if p.stage == PromptStage::Asking {
        let some = p.to_fetch().next().is_some();
        actions =
            actions.push(button("Download").on_press_maybe(some.then(|| act(ModMsg::Confirm))));
    }
    let close = if p.stage == PromptStage::Failed {
        "Close"
    } else {
        "Cancel"
    };
    actions = actions.push(
        button(close)
            .style(button::secondary)
            .on_press(act(ModMsg::ClosePrompt)),
    );
    col.push(actions).into()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ModOpt(ModLabel);

impl fmt::Display for ModOpt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", mod_title(&self.0), self.0.digest.short())
    }
}

/// The mods of the host form or the room, in load order.
fn room_mods(lobby: &Lobby) -> Element<'_, Msg> {
    let edit = lobby.can_edit_mods();
    let rows = lobby.room_mod_rows();
    let mut col = column![section("Mods")].spacing(GAP);
    if let Some(why) = lobby.room_mods_problem() {
        col = col.push(text(why).size(13).style(text::warning));
    }
    let count = rows.len();
    let warn = rows.iter().any(|r| !r.label.followed);
    let options: Vec<ModOpt> = lobby
        .installed_mods()
        .into_iter()
        .filter(|m| !rows.iter().any(|r| r.label.digest == m.digest))
        .map(ModOpt)
        .collect();
    for (i, r) in rows.into_iter().enumerate() {
        col = col.push(room_mod_row(lobby, i, count, r, edit));
    }
    if warn {
        col = col.push(text(WARNING).size(13).style(text::warning));
    }
    if edit {
        col = col.push(if options.is_empty() && count == 0 {
            Element::from(
                text("None. Install mods on the Mods page to play with them.")
                    .size(13)
                    .style(text::secondary),
            )
        } else {
            pick_list(options, None::<ModOpt>, |o| act(ModMsg::Add(o.0.digest)))
                .placeholder("Add a mod")
                .into()
        });
    }
    if matches!(lobby.session(), Session::Guest(_)) && lobby.can_download_mods() {
        col = col.push(button("Download mods").on_press(act(ModMsg::Download)));
    }
    col.into()
}

fn room_mod_row(
    lobby: &Lobby,
    at: usize,
    count: usize,
    r: RoomModRow,
    edit: bool,
) -> Element<'static, Msg> {
    let state = if r.installed {
        text("Downloaded").size(13).style(text::success)
    } else {
        text("Missing").size(13).style(text::danger)
    };
    let mut line = row![
        text(format!("{}. {}", at + 1, mod_title(&r.label))).width(Fill),
        state,
    ]
    .spacing(GAP)
    .align_y(Alignment::Center);
    if edit {
        let step = |label, on: bool, m| {
            button(label)
                .style(button::secondary)
                .on_press_maybe(on.then(|| act(m)))
        };
        line = line
            .push(step("Earlier", at > 0, ModMsg::MoveUp(at)))
            .push(step("Later", at + 1 < count, ModMsg::MoveDown(at)))
            .push(step("Remove", true, ModMsg::Remove(at)));
    }
    let mut col = column![line, mod_author(lobby, &r.label)].spacing(4.0);
    for s in r.settings {
        col = col.push(mod_setting(at, s, edit));
    }
    container(col)
        .padding(GAP)
        .style(container::bordered_box)
        .into()
}

fn mod_setting(at: usize, s: SettingRow, edit: bool) -> Element<'static, Msg> {
    let name = s.name.clone();
    if !edit {
        let value = match (&s.kind, s.value.as_str()) {
            (SettingKind::Bool { .. }, "1") => "on".to_string(),
            (SettingKind::Bool { .. }, _) => "off".to_string(),
            (_, v) => v.to_string(),
        };
        return text(format!("{name}: {value}")).size(13).into();
    }
    let set = move |v: String| act(ModMsg::Set(at, name.clone(), v));
    match s.kind {
        SettingKind::Bool { .. } => checkbox(s.value == "1")
            .label(s.name)
            .on_toggle(move |on| set((on as u8).to_string()))
            .into(),
        SettingKind::Choice { choices, .. } => row![
            text(s.name).size(14),
            pick_list(choices, Some(s.value), set)
        ]
        .spacing(GAP)
        .align_y(Alignment::Center)
        .into(),
        SettingKind::Int { min, max, .. } => {
            let shown = s.draft.clone().unwrap_or_else(|| s.value.clone());
            let changed = s.draft.is_some_and(|d| d.trim() != s.value);
            let label = format!("{} ({min} to {max})", s.name);
            let name = s.name;
            row![
                text(label).size(14),
                text_input("", &shown)
                    .on_input(move |v| act(ModMsg::Draft(at, name.clone(), v)))
                    .on_submit(set(shown.clone()))
                    .width(Length::Fixed(120.0)),
                button("Set")
                    .style(button::secondary)
                    .on_press_maybe(changed.then(|| set(shown.clone()))),
            ]
            .spacing(GAP)
            .align_y(Alignment::Center)
            .into()
        }
    }
}
