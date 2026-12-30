//! The window: a view of the lobby's state that only turns input into messages.

pub mod backup;
mod colors;
mod comments;
mod links;
pub mod messages;
mod packs;
mod profile;
mod readme;
mod selectable;
mod suggestions;
mod swatches;

use std::collections::BTreeMap;
use std::fmt;

use btm_lobby::btm_config::{Kind, Setting, Value};
use btm_lobby::builds::release_page;
use btm_lobby::colors::{COLORS, NAMES};
use btm_lobby::conflicts::Conflict;
use btm_lobby::fetch::LinkedMod;
use btm_lobby::install::Place;
use btm_lobby::lobby::bans::{BanMsg, BanPicker, UnitList};
use btm_lobby::lobby::computers::ComputerChoice;
use btm_lobby::lobby::install::{InstallMsg, InstallState, UpdateState};
use btm_lobby::lobby::links::LinkMsg;
use btm_lobby::lobby::mods::{
    ModFilter, ModLabel, ModMsg, ModPrompt, ModRow, ModState, NOT_FOLLOWED, Offer, PromptStage,
    PublishForm, PublishStage, RoomModRow, SettingRow, WARNING,
};
use btm_lobby::lobby::packs::{ModsOf, PackMsg};
use btm_lobby::lobby::readme::ReadmeMsg;
use btm_lobby::lobby::{
    AfterDownload, BtmChoice, BtmSettingsState, BtmState, Connection, GameSearch, GuestPhase,
    HostForm, JoinPrompt, JoinRule, Lobby, MapList, MapPicker, Msg, NO_MAPS_LEFT, NOSTR_URL, Page,
    REJOIN_CHOICES, ReleaseList, ReleaseOption, RequestRow, SeatRow, Session, Tab, Trust,
    VersionCheck, WATCH_DELAYS, WATCH_RULES, WatchSetting, short_npub,
};
use btm_lobby::manifest::SettingKind;
use btm_lobby::maps::{MapInfo, MapSource};
use btm_lobby::units::UnitInfo;
use iced::widget::{
    Column, Text, column, container, image, mouse_area, opaque, responsive, row, scrollable, space,
    stack, text, themer, tooltip,
};
use iced::{Alignment, Border, Color, ContentFit, Element, Fill, Length, Padding, Size, Theme};
use lobby_core::PublicKey;
use lobby_core::marks::Subject;
use lobby_core::mods::{TOPICS_MAX, Topic};
use lobby_core::protocol::ListingState;
use lobby_core::protocol::{
    Build, Difficulty, Listing, MAP_MAX, MAX_TEAM, MatchOptions, RESOURCES_MAX, RESOURCES_MIN,
    SeatKind, Side, Sight,
};
use lobby_core::room::DECLINES_MAX;
use lobby_core::settings::News;
use lobby_net::{BtmLog, Outcome};

use profile::person_link;
use selectable::selectable;

use crate::theme::{
    self, GAP, PAD, Tone, badge, button, checkbox, empty, gap, heading, pick_list, quiet, small,
    strip, text_input, title,
};
use crate::worlds::{WORLDS, landscape, landscape_height, light_theme};

const CHAT_SHOWN: usize = 60;
const DIALOG: f32 = 520.0;
pub const CHAT_INPUT: &str = "chat-input";
pub const PAGE: &str = "page";
pub const PACK_NAME: &str = packs::NAME_INPUT;
/// The first run's name field, which has the focus from the start.
pub const SETUP_NAME: &str = "setup-name";
/// A window less wide than this stacks its rows.
pub(crate) const NARROW: f32 = 700.0;
/// A window less wide than this has the tabs on a line of their own.
const ONE_LINE_HEADER: f32 = 860.0;
/// The height of that line, with what is above it.
const TABS_LINE: f32 = 36.0;
/// A window less wide than this has shorter labels for the buttons beside the tabs.
const FULL_HEADER: f32 = 1000.0;
/// Above and below the header's line.
const HEADER: f32 = 18.0;
const TILE: f32 = 112.0;
const BIG_PICTURE: f32 = 160.0;
const ROW_PICTURE: f32 = 56.0;
const UNIT_WIDTH: f32 = 250.0;
const UNIT_PICTURE: f32 = 64.0;
const SWATCH: f32 = 14.0;
/// From the edge of a list of colours to its swatches.
const SWATCH_LEFT: f32 = 11.0;
/// The height of a mod in the list, of what is around the list on its page but for
/// the landscape, and of the warning about mods by strangers.
const MOD_ROW: f32 = 68.0;
/// How far the light behind a mod under the pointer reaches above and below its words: to the lines
/// between the mods.
const ROW_LIGHT: f32 = 6.0;
/// The light strip with the mods of a game over the mods to choose from.
const CHOSEN_HEIGHT: f32 = 52.0;
const SWITCH_HEIGHT: f32 = 39.0;
const MODS_AROUND: f32 = 76.0 + 44.0 + 44.0;
const WARNING_HEIGHT: f32 = 48.0;
/// The longest description a mod's row shows, in characters.
const DESCRIPTION_SHOWN: usize = 64;
/// How many mods with a newer version the games page names.
const UPDATES_NAMED: usize = 3;
/// A name in a list of people.
const PERSON: f32 = 220.0;
/// The buttons that add a mod to a game.
const ADD_WIDTH: f32 = 144.0;
/// What a group of people is, beside them.
const GROUP: f32 = 210.0;
/// The side, colour and team of a seat.
const SEAT_WIDTH: f32 = 376.0;
/// The width of the list of AIs for a computer's seat, which leaves room for "Remove".
const COMPUTER_WIDTH: f32 = 280.0;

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

/// The world to show, by name; empty for another one each start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WorldOpt(&'static str);

impl fmt::Display for WorldOpt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_empty() {
            "Surprise me"
        } else {
            self.0
        })
    }
}

fn window(lobby: &Lobby, size: Size) -> Element<'_, Msg> {
    let narrow = size.width < NARROW;
    // The pickers scroll only their grid, so what is above it stays in view.
    let below = lobby.page_below();
    // So does a conversation, which has its input below it.
    let picking = is_picking(lobby) || below == Page::Messages;
    let body: Element<'_, Msg> = match below {
        Page::Setup => setup(lobby, narrow),
        Page::Games => match (lobby.map_picker(), lobby.ban_picker(), lobby.mod_prompt()) {
            (Some(p), _, _) => map_picker(lobby, p, narrow),
            (None, Some(p), _) => ban_picker(lobby, p, narrow),
            (None, None, Some(p)) => mod_prompt(lobby, p, narrow),
            (None, None, None) if lobby.loader().is_some() => packs::loader(lobby, narrow),
            (None, None, None) => games(lobby, narrow),
        },
        Page::Mods => match lobby.mod_prompt() {
            Some(p) => mod_prompt(lobby, p, narrow),
            None => {
                let tabs = if size.width < ONE_LINE_HEADER {
                    TABS_LINE
                } else {
                    0.0
                };
                mods(lobby, narrow, size.height - landscape_height(size) - tabs)
            }
        },
        Page::Friends => friends(lobby, narrow),
        Page::Messages => messages::messages(lobby, narrow),
        Page::Settings => settings(lobby, narrow),
        Page::Room => match (lobby.map_picker(), lobby.ban_picker(), lobby.mod_prompt()) {
            (Some(p), _, _) => map_picker(lobby, p, narrow),
            (None, Some(p), _) => ban_picker(lobby, p, narrow),
            (None, None, Some(p)) => mod_prompt(lobby, p, narrow),
            (None, None, None) if lobby.loader().is_some() => packs::loader(lobby, narrow),
            (None, None, None) if let Some(p) = lobby.color_picker() => {
                colors::picker(lobby, p, narrow)
            }
            (None, None, None) if lobby.is_rules_open() => rules(lobby, narrow),
            (None, None, None) if lobby.is_watching() => watch_room(lobby, narrow),
            (None, None, None) => room(lobby, narrow),
        },
        Page::Match => running(lobby, narrow),
        Page::Outcome => outcome(lobby, narrow),
        Page::Profile => column![].into(),
    };
    let mut page = column![header(lobby, size.width)];
    if let Some(says) = missing_relays(lobby) {
        page = page.push(theme::news(says, narrow));
    }
    page = page.push(backup::banner(lobby, narrow));
    if let Some(n) = lobby.notice() {
        page = page.push(theme::news(
            row![
                selectable(text(n).width(Fill)),
                quiet("Dismiss").on_press(Msg::DismissNotice)
            ]
            .spacing(GAP * 2.0)
            .align_y(Alignment::Center),
            narrow,
        ));
    }
    // Open profiles lie over the page, one layer each, so that Back finds every scroll position
    // as it was. Those covered by another profile are empty: only their position is needed.
    // The page and each profile have a layer above them for a mod's page.
    let mut layers = stack![if picking {
        Element::from(container(body).width(Fill).height(Fill))
    } else {
        scrollable(body).id(PAGE).width(Fill).height(Fill).into()
    }];
    let profiles = lobby.profiles();
    // the download prompt takes the place of what it was opened from
    let asked = lobby.mod_prompt().is_some();
    layers = layers.push(readme::layer(
        lobby,
        lobby.page_readme().filter(|_| !asked),
        !profiles.is_empty(),
        narrow,
    ));
    for (i, p) in profiles.iter().enumerate() {
        let covered = i + 1 < profiles.len();
        layers = layers.push(cover(match lobby.mod_prompt() {
            _ if covered => column![].into(),
            Some(prompt) => mod_prompt(lobby, prompt, narrow),
            None => profile::profile(lobby, p, narrow),
        }));
        let readme = p.readme.as_ref().filter(|_| !asked);
        layers = layers.push(readme::layer(lobby, readme, covered, narrow));
    }
    // iced keeps focus and scrolling by position in the tree, which a notice must not move.
    stack![column![
        page,
        layers.width(Fill).height(Fill),
        join_popup(lobby, narrow),
        if below == Page::Settings {
            space().into()
        } else {
            landscape(size)
        }
    ]]
    .push(backup::modal(lobby))
    .push(packs::modal(lobby))
    .push(links::modal(lobby))
    .into()
}

/// Whether a picker takes the whole page.
fn is_picking(lobby: &Lobby) -> bool {
    matches!(lobby.page_below(), Page::Games | Page::Room)
        && (lobby.map_picker().is_some() || lobby.ban_picker().is_some())
}

/// Who asks to join, below whatever page the host is on, so that nothing of it is covered; the
/// room itself lists them.
fn join_popup(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    let Some((first, more)) = lobby.join_popup() else {
        return space().into();
    };
    let mut card = column![request_row(first)].spacing(4.0);
    if more > 0 {
        card = card.push(small(format!("and {more} more in the room")));
    }
    theme::light(card, narrow)
}

fn mod_prompt_header(p: &ModPrompt, narrow: bool) -> Element<'_, Msg> {
    let to_install = p.to_fetch().count();
    let one = p.mods.len() == 1;
    let title = match p.stage {
        PromptStage::LookingUp => "Looking for mods…",
        PromptStage::Asking if one || to_install == 1 => "Install this mod?",
        PromptStage::Asking => "Install these mods?",
        PromptStage::Fetching if one => "Installing the mod",
        PromptStage::Fetching => "Installing the mods",
        PromptStage::Failed if one => "The mod wasn't installed",
        PromptStage::Failed => "Not every mod was installed",
    };
    let close = if p.stage == PromptStage::Failed {
        "Close"
    } else {
        "Cancel"
    };
    let mut actions = vec![quiet(close).on_press(act(ModMsg::ClosePrompt)).into()];
    if p.stage == PromptStage::Asking {
        let on = (to_install > 0).then(|| act(ModMsg::Confirm));
        let label = if one || to_install == 1 {
            "Install mod"
        } else {
            "Install mods"
        };
        actions.push(button(label).on_press_maybe(on).into());
    }
    top(title.into(), actions, narrow)
}

/// The top of a page that has no tabs.
fn top<'a>(label: String, actions: Vec<Element<'a, Msg>>, narrow: bool) -> Element<'a, Msg> {
    strip(top_line(label, actions, narrow), narrow)
        .padding([HEADER, 0.0])
        .into()
}

fn top_line<'a>(label: String, actions: Vec<Element<'a, Msg>>, narrow: bool) -> Element<'a, Msg> {
    let actions = row(actions)
        .spacing(GAP * 3.0)
        .align_y(Alignment::Center)
        .height(40);
    if narrow {
        column![title(label).size(theme::NAME), actions]
            .spacing(4.0)
            .into()
    } else {
        row![title(label).width(Fill), actions]
            .spacing(GAP * 3.0)
            .align_y(Alignment::Center)
            .into()
    }
}

fn can_open(lobby: &Lobby, form: &HostForm) -> bool {
    lobby.can_host()
        && !form.map.trim().is_empty()
        && form.btm.is_some()
        && lobby.form_mods_refusal().is_none()
}

fn can_play(lobby: &Lobby, form: &HostForm) -> bool {
    lobby.can_play_single() && form.btm.is_some() && lobby.form_mods_refusal().is_none()
}

/// One step of a number.
fn counter(sign: &'static str, on: Msg) -> Element<'static, Msg> {
    button(text(sign).width(Fill).center())
        .style(button::outlined)
        .padding([7, 0])
        .width(36)
        .on_press(on)
        .into()
}

/// The map `name` with its picture and facts, as far as this player's game data has it.
fn map_line(lobby: &Lobby, name: &str) -> Element<'static, Msg> {
    let mut line = row![].spacing(GAP * 2.0).align_y(Alignment::Center);
    let words = match lobby.map_info(name) {
        Some(m) => {
            line = line.push(map_picture(m, ROW_PICTURE));
            column![text(m.name.clone()), small(map_facts(m))]
        }
        None => column![text(name.to_string())].push(map_missing(lobby)),
    };
    line.push(words.width(Fill)).width(Fill).into()
}

/// What to say of a map this player's game data doesn't have.
fn map_missing(lobby: &Lobby) -> Option<Element<'static, Msg>> {
    let why = match lobby.maps() {
        MapList::Ready(_, list) if !list.is_empty() => {
            match (lobby.is_reading_mod_maps(), lobby.mod_maps_error()) {
                (true, _) => "Reading the maps of the mods…".to_string(),
                (_, Some(e)) => format!("Could not read the maps of the mods: {e}"),
                _ => "This map is in neither your game nor the mods you have.".to_string(),
            }
        }
        _ => maps_status(lobby)?,
    };
    Some(selectable(text(why).style(text::warning)))
}

fn leave_button(lobby: &Lobby) -> Element<'_, Msg> {
    let waiting = matches!(lobby.session(), Session::Guest(g) if matches!(g.phase, GuestPhase::Waiting { .. }));
    let leave = if lobby.is_host() {
        "Close room"
    } else if waiting {
        "Cancel"
    } else {
        "Leave"
    };
    quiet(leave).on_press(Msg::Leave).into()
}

/// The room's title and map, and the button that starts the match.
fn room_header(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    let host = matches!(lobby.session(), Session::Host(h) if h.room.is_some());
    let mut actions = vec![
        quiet("Settings").on_press(Msg::Tab(Tab::Settings)).into(),
        leave_button(lobby),
    ];
    let why = if host {
        let check = lobby.check_start();
        let on = check.is_ok().then_some(Msg::Start);
        let label = if narrow { "Start" } else { "Start match" };
        actions.push(button(label).on_press_maybe(on).into());
        check.err()
    } else {
        if let Session::Guest(g) = lobby.session()
            && g.view.is_ready_asked()
        {
            actions.push(if g.view.is_ready() {
                quiet("Cancel ready").on_press(Msg::Ready(false)).into()
            } else {
                let on = g.view.is_mods_ready().then_some(Msg::Ready(true));
                button("Ready up")
                    .style(button::accept)
                    .on_press_maybe(on)
                    .into()
            });
        }
        lobby.guest_waits()
    };
    let map = lobby.room_map();
    let info = lobby.map_info(map);
    let mut about = row![text(map.to_string())]
        .spacing(GAP * 2.0)
        .align_y(Alignment::Center);
    if let Some(m) = info.filter(|_| !narrow) {
        about = about.push(small(map_facts(m)));
    }
    about = about.push(map_missing_in_room(lobby, info.is_some()));
    let label = if host {
        Some("Change map")
    } else {
        lobby.can_suggest().then_some("Suggest a map")
    };
    let boxed = |label, on| button(label).style(button::outlined).on_press(on);
    let choose = label
        .filter(|_| !lobby.map_list().is_empty())
        .map(|l| boxed(l, Msg::OpenMapPicker));
    let buttons = row![]
        .push(choose)
        .push(boxed("Rules and mods", Msg::RoomRules(true)))
        .spacing(GAP * 2.0);

    let unread = lobby.unread_dms();
    if unread > 0 {
        let label = format!("Messages ({unread})");
        about = about.push(quiet(label).on_press(Msg::Tab(Tab::Messages)));
    }

    let about: Element<'_, Msg> = if narrow {
        column![about.wrap(), buttons].spacing(GAP).into()
    } else {
        row![container(about.wrap()).width(Fill), buttons]
            .spacing(GAP * 2.0)
            .align_y(Alignment::Center)
            .into()
    };

    let picture = info.filter(|_| !narrow).map(|m| map_picture(m, 64.0));
    let mut lines = column![
        top_line(lobby.room_title().to_string(), actions, narrow),
        about,
    ]
    .spacing(4.0)
    .width(Fill);
    if let Some(why) = why {
        lines = lines.push(small(why));
    }
    strip(
        row![]
            .push(picture)
            .push(lines)
            .spacing(20.0)
            .align_y(Alignment::Center),
        narrow,
    )
    .padding([PAD, 0.0])
    .into()
}

fn map_missing_in_room(lobby: &Lobby, known: bool) -> Option<Element<'static, Msg>> {
    (!known).then(|| map_missing(lobby)).flatten()
}

/// What the host can change of a room beside its seats. Guests read the same page.
fn rules(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    let mut parts = Vec::new();
    let on = lobby.room_commander_death();
    let commander: Element<'_, Msg> = match lobby.session() {
        Session::Host(h) if h.room.is_some() => {
            if lobby.map_list().is_empty() {
                let typed = row![
                    text_input("Map", &h.map_draft)
                        .on_input(Msg::MapDraft)
                        .on_submit(Msg::ApplyMap),
                    quiet("Set map").on_press(Msg::ApplyMap),
                ]
                .spacing(GAP * 2.0)
                .align_y(Alignment::Center);
                parts.push(theme::field(
                    "Map",
                    "",
                    map_setting(lobby, lobby.room_map(), typed.into()),
                    narrow,
                ));
            }
            checkbox(on)
                .label("Losing your commander puts you out")
                .on_toggle(Msg::CommanderDeath)
                .into()
        }
        _ if on => text("Losing your commander puts you out").into(),
        _ => text("You play on when you lose your commander").into(),
    };
    parts.push(theme::field("Commander", "", commander, narrow));
    match_options(lobby, narrow, &mut parts);
    if let Some((secs, mine)) = lobby.rejoin_setting() {
        let kept: Element<'_, Msg> = if mine {
            pick_list(
                REJOIN_CHOICES.map(KeptFor).to_vec(),
                Some(KeptFor(secs)),
                |k| Msg::RejoinSecs(k.0),
            )
            .into()
        } else {
            text(KeptFor(secs).to_string()).into()
        };
        parts.push(theme::field(
            "Players who drop can come back for",
            "",
            kept,
            narrow,
        ));
    }
    if let Session::Host(h) = lobby.session() {
        let rule = join_rule_picker(h.join_rule, Msg::JoinRule);
        parts.push(theme::field("Who can join", "", rule, narrow));
    }
    if let Some(w) = lobby.watch_setting() {
        parts.push(theme::field("Watching", "", watch_rules(w), narrow));
    }
    parts.push(theme::list_field("Mods", room_mods(lobby, narrow), narrow));
    parts.push(theme::field(
        "Banned units",
        "",
        banned_units(lobby),
        narrow,
    ));
    strip(theme::parts(parts), narrow)
        .padding([PAD, 0.0])
        .into()
}

/// The game's own match options, as the host picks them and guests read them.
fn match_options<'a>(lobby: &'a Lobby, narrow: bool, parts: &mut Vec<Element<'a, Msg>>) {
    fn choice<T: Copy + PartialEq + 'static>(
        all: Vec<T>,
        now: T,
        says: fn(T) -> String,
        mine: bool,
        set: impl Fn(T) -> MatchOptions + 'static,
    ) -> Element<'static, Msg> {
        if !mine {
            return text(says(now)).into();
        }
        let all: Vec<_> = all.into_iter().map(|v| Said(v, says)).collect();
        pick_list(all, Some(Said(now, says)), move |s| {
            Msg::MatchOptions(set(s.0))
        })
        .into()
    }

    let o = lobby.room_options();
    let mine = lobby.can_set_options();
    let starts = choice(
        vec![false, true],
        o.random_starts,
        |random| match random {
            false => "Fixed: each seat has its own".into(),
            true => "Random".into(),
        },
        mine,
        move |random_starts| MatchOptions { random_starts, ..o },
    );
    let mapping = choice(
        vec![false, true],
        o.mapped,
        |mapped| match mapped {
            false => "Unmapped: black until explored".into(),
            true => "Mapped: visible from the start".into(),
        },
        mine,
        move |mapped| MatchOptions { mapped, ..o },
    );
    let sight = choice(
        vec![Sight::True, Sight::Circular, Sight::Permanent],
        o.sight,
        |sight| match sight {
            Sight::True => "True: hills block the view".into(),
            Sight::Circular => "Circular: hills don't block the view".into(),
            Sight::Permanent => "Permanent: explored land stays in view".into(),
        },
        mine,
        move |sight| MatchOptions { sight, ..o },
    );
    let metal = choice(
        resource_choices(o.metal),
        o.metal,
        |n| format!("{n} metal"),
        mine,
        move |metal| MatchOptions { metal, ..o },
    );
    let energy = choice(
        resource_choices(o.energy),
        o.energy,
        |n| format!("{n} energy"),
        mine,
        move |energy| MatchOptions { energy, ..o },
    );
    let difficulty = choice(
        vec![Difficulty::Easy, Difficulty::Medium, Difficulty::Hard],
        o.difficulty,
        |d| match d {
            Difficulty::Easy => "Easy".into(),
            Difficulty::Medium => "Medium".into(),
            Difficulty::Hard => "Hard".into(),
        },
        mine,
        move |difficulty| MatchOptions { difficulty, ..o },
    );
    let resources = row![metal, energy].spacing(GAP * 2.0).wrap();
    parts.extend([
        theme::field("Start positions", "", starts, narrow),
        theme::field("Mapping", "", mapping, narrow),
        theme::field("Line of sight", "", sight, narrow),
        theme::field("Everyone starts with", "", resources, narrow),
        theme::field("Computer players", "", difficulty, narrow),
    ]);
    if matches!(lobby.session(), Session::Host(h) if h.takes_options == Some(false)) {
        parts.push(
            small("This room's btm is too old to change these: host with a newer one.").into(),
        );
    }
}

/// What a row of the games list says of options that aren't the game's usual ones.
fn unusual_options(o: &MatchOptions) -> Vec<String> {
    let usual = MatchOptions::default();
    let mut says = Vec::new();
    if o.random_starts {
        says.push("random starts".to_string());
    }
    if o.mapped {
        says.push("mapped".to_string());
    }
    match o.sight {
        Sight::True => {}
        Sight::Circular => says.push("circular line of sight".to_string()),
        Sight::Permanent => says.push("permanent line of sight".to_string()),
    }
    if o.metal != usual.metal {
        says.push(format!("{} metal", o.metal));
    }
    if o.energy != usual.energy {
        says.push(format!("{} energy", o.energy));
    }
    says
}

/// The amounts btm's own skirmish screen offers, and the room's when it isn't one of them.
fn resource_choices(now: u32) -> Vec<u32> {
    let mut all = vec![RESOURCES_MIN];
    all.extend((500..=RESOURCES_MAX).step_by(500));
    if let Err(at) = all.binary_search(&now) {
        all.insert(at, now);
    }
    all
}

/// A value of a list, with the words for it.
#[derive(Clone, Copy)]
struct Said<T>(T, fn(T) -> String);

impl<T: PartialEq> PartialEq for Said<T> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl<T: Copy> fmt::Display for Said<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&(self.1)(self.0))
    }
}

/// "Let people watch", with who may and how far behind, as the host sets it and guests read it.
fn watch_rules(w: WatchSetting) -> Element<'static, Msg> {
    let behind = match w.delay {
        0 => "Watchers see the match as it happens.".to_string(),
        s => format!("Watchers see the match {} behind the players.", KeptFor(s)),
    };
    if !w.mine {
        let says = match w.on {
            true => format!("People may watch this match. {behind}"),
            false => "Nobody can watch this match.".to_string(),
        };
        return text(says).into();
    }
    let mut col = column![
        checkbox(w.on)
            .label("Let people watch")
            .on_toggle(Msg::WatchOn)
    ]
    .spacing(GAP);
    if let Some(who) = w.who.filter(|_| w.on) {
        let who = pick_list(WATCH_RULES.map(RuleOpt).to_vec(), Some(RuleOpt(who)), |r| {
            Msg::WatchWho(r.0)
        })
        .width(190);
        let delay = pick_list(
            WATCH_DELAYS.map(Behind).to_vec(),
            Some(Behind(w.delay)),
            |d| Msg::WatchDelay(d.0),
        )
        .width(190);
        col = col.push(row![who, delay].spacing(GAP * 2.0).wrap());
    }
    col.into()
}

/// The room of a player who only watches: no seats, and nothing to choose.
fn watch_room(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    let status = lobby
        .room_status()
        .unwrap_or_else(|| "Getting ready to watch…".into());
    let mut col = column![theme::light(heading(status, theme::NAME), narrow)];
    if let Some(why) = lobby.room_mods_problem() {
        let says = selectable(text(why).style(text::warning));
        col = col.push(strip(says, narrow).padding([4.0, 0.0]));
    }
    if lobby.can_download_mods() {
        let line = row![
            text("The match plays with mods you don't have.").width(Fill),
            button("Install mods").on_press(act(ModMsg::Download)),
        ]
        .align_y(Alignment::Center);
        col = col.push(theme::news(line, narrow));
    }
    let mut about = column![
        heading(lobby.room_title().to_string(), theme::NAME),
        text(lobby.room_map().to_string()),
    ]
    .spacing(GAP);
    if let Some(w) = lobby.watch_setting() {
        about = about.push(watch_rules(w));
    }
    col.push(strip(about, narrow).padding([PAD, 0.0])).into()
}

/// How far behind the players watchers are, in seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Behind(u32);

impl fmt::Display for Behind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            0 => f.write_str("No delay"),
            s => write!(f, "{} behind", KeptFor(s)),
        }
    }
}

/// How long a dropped player's seat is kept, in seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KeptFor(u32);

impl fmt::Display for KeptFor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            0 => f.write_str("Off"),
            60 => f.write_str("1 minute"),
            s if s % 60 == 0 => write!(f, "{} minutes", s / 60),
            s => write!(f, "{s} seconds"),
        }
    }
}

/// Minutes and seconds, as btm counts a seat down.
fn clock(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// The way back into the match this player was dropped from, while its time lasts.
fn rejoin_offer(lobby: &Lobby) -> Option<Element<'_, Msg>> {
    let offer = lobby.rejoin_offer()?;
    let on = lobby.can_rejoin().then_some(Msg::Rejoin);
    let left = format!(
        "Your seat in {} is kept: {} left to come back.",
        offer.saved.title,
        clock(offer.left(lobby.now()))
    );
    let line = row![
        text(left).width(Fill),
        button("Rejoin the match")
            .style(button::accept)
            .on_press_maybe(on),
    ]
    .spacing(GAP * 2.0)
    .align_y(Alignment::Center);
    Some(line.into())
}

fn stop_button(lobby: &Lobby) -> Element<'_, Msg> {
    let stop = if lobby.is_host() {
        "Cancel the match"
    } else {
        "Stop btm"
    };
    quiet(stop)
        .on_press_maybe((lobby.btm() != BtmState::Idle).then_some(Msg::StopBtm))
        .into()
}

/// No btm yet: the port of a player on its way back is being looked up.
fn is_preparing_to_return(lobby: &Lobby) -> bool {
    lobby.btm() == BtmState::Idle && matches!(lobby.session(), Session::Guest(g) if g.returning)
}

fn outcome_title(lobby: &Lobby) -> String {
    if lobby.outcome().is_some_and(|f| f.watched) {
        return "Watching".to_string();
    }
    match lobby.outcome().and_then(|f| f.outcome.as_ref()) {
        Some(Outcome::Finished) => "The match ended",
        Some(Outcome::Desync) => "The match went out of sync",
        _ => "Match over",
    }
    .to_string()
}

fn join_rule_picker(rule: JoinRule, on: fn(JoinRule) -> Msg) -> Element<'static, Msg> {
    row![
        pick_list(
            JoinRule::ALL.map(RuleOpt).to_vec(),
            Some(RuleOpt(rule)),
            move |r| on(r.0)
        )
        .width(190),
    ]
    .push((rule != JoinRule::Everyone).then(|| small("Anyone else asks you first.")))
    .spacing(GAP * 2.0)
    .align_y(Alignment::Center)
    .wrap()
    .into()
}

pub fn view(lobby: &Lobby) -> Element<'_, Msg> {
    responsive(move |size| window(lobby, size)).into()
}

/// A scrolled layer that hides what is below it.
fn cover(body: Element<'_, Msg>) -> Element<'_, Msg> {
    covering(scrollable(body).width(Fill).height(Fill))
}

/// The page of a pack stays there under that of a mod, so each has its own.
pub fn reply_input(of: &Subject) -> String {
    format!("reply-input {}", of.address())
}

/// A window over everything else, which a press beside it closes.
fn dialog<'a>(card: Column<'a, Msg>, close: Msg) -> Element<'a, Msg> {
    let card = container(scrollable(card.spacing(PAD).padding(PAD * 2.0)))
        .max_width(DIALOG)
        .style(theme::note);
    let behind = container(opaque(card))
        .padding(PAD)
        .center(Fill)
        .style(|_| {
            container::background(Color {
                a: 0.7,
                ..Color::BLACK
            })
        });
    opaque(mouse_area(behind).on_press(close))
}

/// A layer that hides what is below it.
fn covering<'a>(content: impl Into<Element<'a, Msg>>) -> Element<'a, Msg> {
    opaque(
        container(content)
            .width(Fill)
            .height(Fill)
            .style(|theme: &Theme| {
                container::background(theme.extended_palette().background.base.color)
            }),
    )
}

fn connection(lobby: &Lobby) -> Text<'_> {
    match lobby.connection() {
        Connection::Offline => small("Offline"),
        Connection::Connecting => small("Connecting…"),
        Connection::Online(_) => {
            let up = lobby.relays().iter().filter(|r| r.connected).count();
            if up == lobby.relays().len() {
                small("Connected")
            } else {
                small(format!("{up} of {} relays", lobby.relays().len()))
            }
        }
        Connection::Failed(_) => text("Not connected").style(text::danger),
    }
}

/// Says that relays are missing, on the pages whose top has no place for it: chat, requests and
/// changes of a room go over them.
fn missing_relays(lobby: &Lobby) -> Option<Element<'_, Msg>> {
    let missing = match lobby.connection() {
        Connection::Failed(_) => true,
        Connection::Online(_) => lobby.relays().iter().any(|r| !r.connected),
        Connection::Offline | Connection::Connecting => false,
    };
    let says = || {
        row![
            connection(lobby),
            small("The room needs a relay to reach the others.")
        ]
    };
    (missing && lobby.is_in_session()).then(|| says().spacing(GAP).into())
}

/// The top of the window: the tabs, or on a page that leads back to another its title and what
/// to do there.
fn header(lobby: &Lobby, width: f32) -> Element<'_, Msg> {
    let narrow = width < NARROW;
    let short = width < FULL_HEADER;
    let back = |label: &'static str, on: Msg| Element::from(quiet(label).on_press(on));
    if let Some(p) = lobby.mod_prompt() {
        return mod_prompt_header(p, narrow);
    }
    if lobby.profile().is_none() {
        match lobby.page_below() {
            Page::Mods
                if let Some(f) = lobby.publish_form().filter(|_| !lobby.publishes_game()) =>
            {
                let close =
                    (f.stage != PublishStage::Publishing).then(|| act(ModMsg::ClosePublish));
                let mut actions = vec![quiet("Cancel").on_press_maybe(close).into()];
                if f.by_hand || f.linked.is_some() {
                    let on = f.can_check().then(|| act(ModMsg::Publish));
                    actions.push(button("Check and publish").on_press_maybe(on).into());
                }
                return top("Publish a mod".into(), actions, narrow);
            }
            Page::Mods if let Some(f) = lobby.pack_form().filter(|_| lists_packs(lobby)) => {
                return packs::form_header(f, narrow);
            }
            Page::Mods if lobby.can_edit_mods() || lobby.is_in_session() => {
                let (label, to) = if lobby.is_in_session() {
                    ("Back to room", Tab::Room)
                } else {
                    ("Back to your game", Tab::Games)
                };
                let done = button(label).on_press(Msg::Tab(to));
                let title = if lobby.can_edit_mods() {
                    "Add mods to your game"
                } else if lobby.can_suggest() {
                    "Suggest mods to the host"
                } else {
                    "Mods"
                };
                return top(title.into(), vec![done.into()], narrow);
            }
            Page::Setup => return top("Welcome to btm-lobby".into(), vec![], narrow),
            Page::Match => {
                let what = if lobby.is_playing_alone() {
                    "Single player"
                } else {
                    "Match"
                };
                let action = if is_preparing_to_return(lobby) {
                    leave_button(lobby)
                } else {
                    stop_button(lobby)
                };
                return top(what.into(), vec![action], narrow);
            }
            Page::Outcome => {
                let done = button("Back to games").on_press(Msg::CloseOutcome);
                return top(outcome_title(lobby), vec![done.into()], narrow);
            }
            Page::Games | Page::Room if let Some(p) = lobby.map_picker() => {
                let find = text_input("Search maps", &p.filter).on_input(Msg::MapFilter);
                let actions = vec![
                    find.width(if narrow { Fill } else { 220.into() }).into(),
                    back("Reload maps", Msg::ReloadMaps),
                    back("Cancel", Msg::CloseMapPicker),
                ];
                let title = if lobby.can_suggest() {
                    "Suggest a map to the host"
                } else {
                    "Choose a map"
                };
                return top(title.into(), actions, narrow);
            }
            Page::Games | Page::Room if let Some(p) = lobby.ban_picker() => {
                let actions = vec![
                    back("Cancel", Msg::Bans(BanMsg::Close)),
                    button("Use this list")
                        .on_press(Msg::Bans(BanMsg::Use))
                        .into(),
                ];
                let title = format!("Ban units ({})", p.banned.len());
                return top(title, actions, narrow);
            }
            Page::Games | Page::Room if lobby.loader().is_some() => {
                return packs::loader_header(lobby, narrow);
            }
            Page::Games if let Some(form) = lobby.host_form().filter(|f| f.single) => {
                let can = can_play(lobby, form).then_some(Msg::PlaySingle);
                let actions = vec![
                    back("btm settings", Msg::Tab(Tab::Settings)),
                    back("Close", Msg::CloseHostForm),
                    button("Play").on_press_maybe(can).into(),
                ];
                return top("Single player".into(), actions, narrow);
            }
            Page::Games if let Some(form) = lobby.host_form() => {
                let can = can_open(lobby, form).then_some(Msg::CreateRoom);
                let actions = vec![
                    back("Cancel", Msg::CloseHostForm),
                    button("Open room").on_press_maybe(can).into(),
                ];
                return top("Host a game".into(), actions, narrow);
            }
            Page::Games if let Some(p) = lobby.join_prompt() => {
                let same = lobby.local_label().as_deref() == Some(p.label.as_str());
                let actions = vec![
                    back("Cancel", Msg::CloseJoinPrompt),
                    button("Join")
                        .on_press_maybe(same.then_some(Msg::JoinLocal))
                        .into(),
                ];
                return top("Join on a local build".into(), actions, narrow);
            }
            Page::Room if let Some(p) = lobby.color_picker() => {
                return colors::picker_header(lobby, p, narrow);
            }
            Page::Room => {
                if lobby.is_rules_open() {
                    let done = button("Back to room").on_press(Msg::RoomRules(false));
                    return top("Rules and mods".into(), vec![done.into()], narrow);
                }
                if lobby.is_watching() {
                    return top("Watching".into(), vec![leave_button(lobby)], narrow);
                }
                return room_header(lobby, narrow);
            }
            Page::Messages if lobby.is_in_session() => {
                let done = button("Back to room").on_press(Msg::Tab(Tab::Room));
                return top("Messages".into(), vec![done.into()], narrow);
            }
            Page::Settings if lobby.is_in_session() => {
                let done = button("Back to room").on_press(Msg::Tab(Tab::Room));
                return top("Settings".into(), vec![done.into()], narrow);
            }
            _ => {}
        }
    }
    let status = connection(lobby);
    let mut tabs = row![].spacing(GAP * 3.0).align_y(Alignment::Center);
    for t in lobby.tabs() {
        let (label, page) = match t {
            Tab::Games => ("Games", Page::Games),
            Tab::Mods => ("Mods", Page::Mods),
            Tab::Friends => ("Friends", Page::Friends),
            Tab::Messages => ("Messages", Page::Messages),
            Tab::Settings => ("Settings", Page::Settings),
            Tab::Room => ("Room", Page::Room),
        };
        let new = match t {
            Tab::Mods => lobby.mod_updates().len(),
            Tab::Messages => lobby.unread_dms(),
            _ => 0,
        };
        let label = match new {
            0 => label.to_string(),
            n => format!("{label} ({n})"),
        };
        tabs = tabs.push(
            quiet(label)
                .style(button::tab(page == lobby.page_below()))
                .on_press(Msg::Tab(*t)),
        );
    }
    let action: Option<Element<'_, Msg>> = match lobby.page() {
        Page::Games => Some(
            button(if short { "Host" } else { "Host a game" })
                .on_press_maybe(lobby.can_host().then_some(Msg::OpenHostForm))
                .into(),
        ),
        Page::Mods => Some(
            button(if narrow { "Publish" } else { "Publish a mod" })
                .on_press(act(ModMsg::OpenPublish))
                .into(),
        ),
        _ => None,
    };
    let single = (lobby.page() == Page::Games).then(|| {
        quiet(if short { "Solo" } else { "Single player" })
            .on_press_maybe(lobby.can_play_single().then_some(Msg::OpenSinglePlayer))
    });
    let name = title("btm-lobby").wrapping(text::Wrapping::None);
    let line: Element<'_, Msg> = if width < ONE_LINE_HEADER {
        column![
            row![name.size(theme::NAME), gap(), status]
                .push(action)
                .spacing(GAP * 2.0)
                .align_y(Alignment::Center),
            row![container(tabs.wrap().vertical_spacing(4.0)).width(Fill)]
                .push(single)
                .spacing(GAP * 2.0),
        ]
        .spacing(GAP)
        .into()
    } else {
        row![name, container(tabs).width(Fill), status]
            .push(single)
            .push(action)
            .spacing(GAP * 2.5)
            .align_y(Alignment::Center)
            .into()
    };
    strip(line, narrow).padding([HEADER, 0.0]).into()
}

/// The directory of the game on the settings page, with the copies a search found.
fn game_dir_field<'a>(lobby: &'a Lobby) -> Element<'a, Msg> {
    let current = &lobby.form().game_dir;
    let search = lobby.game_search();
    let looking = matches!(search, GameSearch::Running | GameSearch::Further);
    let mut col = column![
        row![
            text_input("Folder with the game in it", current).on_input(Msg::FormGameDir),
            quiet("Find it").on_press_maybe((!looking).then_some(Msg::FindGameDir)),
        ]
        .spacing(GAP * 2.0)
        .align_y(Alignment::Center),
    ]
    .spacing(4.0);
    let found = match search {
        GameSearch::NotRun => return col.into(),
        GameSearch::Running => return col.push(small("Looking for the game…")).into(),
        GameSearch::Further => {
            return col
                .push(small("Looking through your folders and disks…"))
                .into();
        }
        GameSearch::Done(found) => found,
    };
    if found.is_empty() {
        return col
            .push(small(
                "Couldn't find Total Annihilation 3.1. Enter the folder that has totala1.hpi and rev31.gp3 in it.",
            ))
            .into();
    }
    for dir in found {
        let dir = dir.display().to_string();
        let chosen = dir == current.trim();
        col = col.push(
            row![
                small(dir.clone())
                    .wrapping(text::Wrapping::Glyph)
                    .width(Fill),
                quiet(if chosen { "Chosen" } else { "Use" })
                    .on_press_maybe((!chosen).then_some(Msg::FormGameDir(dir))),
            ]
            .spacing(GAP * 2.0)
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
    selectable(text(t))
}

fn npub_line(lobby: &Lobby) -> Element<'_, Msg> {
    row![
        column![text("Your key"), small(short_npub(&lobby.me())),].width(Fill),
        quiet("Copy my key").on_press(Msg::CopyNpub)
    ]
    .spacing(GAP * 2.0)
    .align_y(Alignment::Center)
    .into()
}

/// The first run: a name, while the lobby finds the game by itself.
fn setup(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    let f = lobby.form();
    let has_game = !f.game_dir.trim().is_empty();
    let go = (has_game && !f.name.trim().is_empty()).then_some(Msg::FinishSetup);
    let input = text_input("", &f.name)
        .id(SETUP_NAME)
        .on_input(Msg::FormName)
        .on_submit_maybe(go.clone())
        .font(theme::DISPLAY)
        .size(theme::NAME)
        .width(280);
    let entry = row![input, small("Up to 12 characters")]
        .spacing(GAP * 2.0)
        .align_y(Alignment::Center)
        .wrap();
    let mut line = row![container(entry).width(Fill)]
        .spacing(GAP * 2.0)
        .align_y(Alignment::Center);
    if has_game {
        line = line.push(button("Continue").padding([13, 24]).on_press_maybe(go));
    }
    let who = theme::light(
        container(theme::field(
            "Your name",
            "Other players see this",
            line,
            narrow,
        ))
        .padding([PAD, 0.0]),
        narrow,
    );

    let typed = || -> Element<'_, Msg> {
        text_input("Folder with the game in it", &f.game_dir)
            .on_input(Msg::FormGameDir)
            .into()
    };
    let search = lobby.game_search();
    let game: Element<'_, Msg> = match search {
        GameSearch::Running | GameSearch::Further if !has_game => {
            let (what, wher) = if *search == GameSearch::Running {
                (
                    "Looking for your game",
                    "Steam, GOG, Heroic, Lutris and Wine",
                )
            } else {
                (
                    "Not in the usual places, so looking through your folders and disks",
                    "This takes a minute at most.",
                )
            };
            column![
                column![text(what), small(wher)],
                theme::field("The game", "Or enter its folder", typed(), narrow),
            ]
            .spacing(GAP * 3.0)
            .into()
        }
        GameSearch::Done(found) if found.iter().any(|d| d.display().to_string() == f.game_dir) => {
            let one = found.len() == 1;
            let using = row![
                column![
                    text(if one {
                        "Found your game"
                    } else {
                        "Found more than one copy of the game. Using this one:"
                    }),
                    small(f.game_dir.as_str()).wrapping(text::Wrapping::Glyph),
                ]
                .width(Fill)
            ]
            .push(one.then(|| quiet("Change").on_press(Msg::FormGameDir(String::new()))))
            .spacing(GAP * 2.0)
            .align_y(Alignment::Center);
            let mut col = column![using];
            for dir in found.iter().map(|d| d.display().to_string()) {
                if dir != f.game_dir {
                    col = col.push(
                        row![
                            small(dir.clone())
                                .wrapping(text::Wrapping::Glyph)
                                .width(Fill),
                            quiet("Use this one").on_press(Msg::FormGameDir(dir)),
                        ]
                        .spacing(GAP * 2.0)
                        .align_y(Alignment::Center),
                    );
                }
            }
            col.into()
        }
        GameSearch::Done(found) => theme::field(
            "The game",
            "Needs version 3.1",
            column![
                typed(),
                small(if found.is_empty() {
                    "Couldn't find it. Enter the folder that has totala1.hpi and rev31.gp3 in it."
                } else {
                    "Enter the folder that has totala1.hpi and rev31.gp3 in it."
                }),
            ]
            .spacing(4.0),
            narrow,
        ),
        _ => theme::field("The game", "Needs version 3.1", typed(), narrow),
    };
    let rest = column![game, backup::setup_field(narrow)].spacing(GAP * 3.0);
    column![who, strip(rest, narrow).padding([GAP * 3.0, 0.0])].into()
}

fn games(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    match (lobby.host_form(), lobby.join_prompt()) {
        (Some(form), _) if form.single => return single_form(lobby, form, narrow),
        (Some(form), _) => return host_form(lobby, form, narrow),
        (None, Some(p)) => return join_prompt(lobby, p, narrow),
        (None, None) => {}
    }
    let mut col = column![];
    if let Some(offer) = rejoin_offer(lobby) {
        col = col.push(theme::news(offer, narrow));
    }
    if let Some(d) = download_line(lobby, false) {
        col = col.push(theme::news(d, narrow));
    }
    if let Some(btm) = newer_btm(lobby, narrow) {
        col = col.push(theme::news(btm, narrow));
    }
    if let Some(updates) = mod_updates(lobby) {
        col = col.push(theme::news(updates, narrow));
    }
    let list = lobby.games();
    if let Connection::Failed(e) = lobby.connection() {
        col = col.push(theme::light(
            row![
                column![
                    heading("Not connected", theme::NAME),
                    selectable(small(e.as_str())),
                    small("Check your internet connection, then the relays in Settings."),
                ]
                .width(Fill),
                button("Open Settings").on_press(Msg::Tab(Tab::Settings)),
            ]
            .spacing(GAP * 2.0)
            .align_y(Alignment::Center),
            narrow,
        ));
    } else if list.is_empty() {
        col = col.push(empty(
            "No games right now",
            "Games show here as soon as someone hosts one. Host your own and your friends will see it.",
            narrow,
        ));
    }
    let selected = lobby.selected_game(&list).map(str::to_string);
    for l in list {
        let lit = selected.as_ref() == Some(&l.game);
        col = col.push(game_row(lobby, l, lit, narrow));
    }
    if let Some(own) = own_program(lobby) {
        col = col.push(theme::news(own, narrow));
    }
    col.into()
}

fn host_form<'a>(lobby: &'a Lobby, form: &'a HostForm, narrow: bool) -> Element<'a, Msg> {
    let fields = theme::parts([
        theme::field(
            "Map",
            "",
            map_setting(
                lobby,
                &form.map,
                text_input("Map", &form.map).on_input(Msg::HostMap).into(),
            ),
            narrow,
        ),
        theme::field(
            "Seats",
            "",
            row![
                counter("−", Msg::HostSeats(form.seats.saturating_sub(1))),
                text(form.seats.to_string()),
                counter("+", Msg::HostSeats(form.seats + 1)),
                checkbox(form.commander_death)
                    .label("Losing your commander puts you out")
                    .on_toggle(Msg::HostCommanderDeath),
            ]
            .spacing(GAP * 2.0)
            .align_y(Alignment::Center)
            .wrap(),
            narrow,
        ),
        theme::field(
            "Who can join",
            "",
            join_rule_picker(form.join_rule, Msg::HostJoinRule),
            narrow,
        ),
        theme::list_field("Mods", room_mods(lobby, narrow), narrow),
        theme::field("Banned units", "", banned_units(lobby), narrow),
        theme::field("btm version", "", btm_chooser(lobby, form), narrow),
    ]);
    let mut col = column![theme::light(
        theme::field(
            "Title",
            "",
            text_input("Title", &form.title).on_input(Msg::HostTitle),
            narrow
        ),
        narrow
    )];
    if let Some(d) = download_line(lobby, false) {
        col = col.push(theme::news(d, narrow));
    }
    col.push(strip(fields, narrow).padding([PAD, 0.0])).into()
}

fn single_form<'a>(lobby: &'a Lobby, form: &'a HostForm, narrow: bool) -> Element<'a, Msg> {
    let fields = column![
        theme::field("Mods", "", room_mods(lobby, narrow), narrow),
        theme::field("btm version", "", btm_chooser(lobby, form), narrow),
    ]
    .spacing(PAD);
    let mut col = column![theme::light(
        text("btm opens on its own menus, where you pick a campaign or a skirmish."),
        narrow
    )];
    if let Some(d) = download_line(lobby, false) {
        col = col.push(theme::news(d, narrow));
    }
    col.push(strip(fields, narrow).padding([PAD, 0.0])).into()
}

/// The local build's path field, its Check button and what the check found.
fn local_build_field(lobby: &Lobby) -> Element<'_, Msg> {
    column![
        row![
            text_input("/path/to/btm-playtest", lobby.local_path())
                .on_input(Msg::LocalPath)
                .on_submit(Msg::CheckBtm),
            quiet("Check").on_press(Msg::CheckBtm),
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
            picker,
            quiet("Refresh").on_press_maybe((!fetching).then_some(Msg::RefreshReleases)),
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
        col = col.push(selectable(text(s).style(text::secondary)));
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
                .style(text::secondary),
            );
        }
        _ => {}
    }
    col.into()
}

fn join_prompt<'a>(lobby: &'a Lobby, p: &'a JoinPrompt, narrow: bool) -> Element<'a, Msg> {
    let mut col = column![theme::light(
        column![
            selectable(text(format!(
                "This host plays on a build of its own, {}. You need the same one to join.",
                p.label
            ))),
            local_build_field(lobby),
        ]
        .spacing(GAP),
        narrow
    )];
    if let Some(mine) = lobby.local_label()
        && mine != p.label
    {
        let says = text(format!("Your build is {mine}, not {}.", p.label)).style(text::danger);
        col = col.push(strip(selectable(says), narrow).padding([PAD, 0.0]));
    }
    col.into()
}

/// The download under way, if any; `all` shows it whatever it is for.
fn download_line(lobby: &Lobby, all: bool) -> Option<Element<'_, Msg>> {
    let d = lobby.download()?;
    if !all && d.then == AfterDownload::Host && lobby.host_form().is_none() {
        return None;
    }
    let then = match d.then {
        AfterDownload::Host if lobby.host_form().is_some_and(|f| f.single) => {
            "btm starts when it is done."
        }
        AfterDownload::Host => "The room opens when it is done.",
        AfterDownload::Join { .. } => "You join the game when it is done.",
        AfterDownload::Keep => "You can host and join games on it when it is done.",
    };
    let mut col = column![
        row![
            column![text(format!("Getting btm {}", d.id)), small(then)].width(Fill),
            quiet("Cancel").on_press(Msg::CancelDownload),
        ]
        .spacing(GAP * 2.0)
        .align_y(Alignment::Center)
    ]
    .spacing(4.0);
    if d.total > 0 {
        let size = format!(
            "{:.1} of {:.1} MB",
            d.received as f64 / 1e6,
            d.total as f64 / 1e6
        );
        let how_far = theme::progress(d.received as f32 / d.total as f32);
        col = col.push(
            row![how_far, small(size)]
                .spacing(GAP * 2.0)
                .align_y(Alignment::Center),
        );
    }
    Some(col.into())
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
        None => container(text("No picture").style(text::secondary))
            .center_x(side)
            .center_y(side)
            .style(container::bordered_box)
            .into(),
    }
}

/// Why a map can't be shown from the game data, if there is something to say.
fn maps_status(lobby: &Lobby) -> Option<String> {
    if lobby.mods_leave_no_maps() {
        return Some(NO_MAPS_LEFT.into());
    }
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

fn map_details(m: &MapInfo) -> iced::widget::Column<'static, Msg> {
    let mut col = column![heading(m.name.clone(), theme::TITLE)].spacing(4.0);
    if let Some(t) = &m.title {
        col = col.push(small(format!("({t})")));
    }
    for facts in [map_facts(m), map_conditions(m)] {
        if !facts.is_empty() {
            col = col.push(small(facts));
        }
    }
    col = col.push(small(format!("From {}", m.source.label())));
    if !m.description.is_empty() {
        col = col.push(text(m.description.clone()));
    }
    col
}

/// The map of the host form or the room's rules: the picker when there are maps to pick from,
/// else `typed`.
fn map_setting<'a>(lobby: &'a Lobby, current: &str, typed: Element<'a, Msg>) -> Element<'a, Msg> {
    if lobby.map_list().is_empty() {
        let mut col = column![typed].spacing(4.0);
        if let Some(s) = maps_status(lobby) {
            let mut status = row![selectable(small(s).width(Fill))]
                .spacing(GAP * 2.0)
                .align_y(Alignment::Center);
            if !matches!(lobby.maps(), MapList::Loading(_)) {
                status = status.push(quiet("Reload maps").on_press(Msg::ReloadMaps));
            }
            col = col.push(status);
        }
        return col.into();
    }
    row![
        map_line(lobby, current),
        quiet("Choose map").on_press(Msg::OpenMapPicker),
    ]
    .spacing(GAP * 2.0)
    .align_y(Alignment::Center)
    .into()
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
    let label = text(m.name.clone()).width(TILE).center();
    let tile = button(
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
    .padding(GAP)
    .style(button::bare)
    .on_press(Msg::PickMap(m.name.clone()));
    if !picked {
        return tile.into();
    }
    let lit = container(tile).style(|theme: &Theme| {
        container::background(theme.extended_palette().background.base.color)
    });
    themer(Some(light_theme()), lit).into()
}

/// Maps under one title, grouped by where they come from.
fn map_section(title: String, maps: Vec<&MapInfo>, picked: Option<&str>) -> Element<'static, Msg> {
    let mut sources: BTreeMap<&MapSource, Vec<&MapInfo>> = BTreeMap::new();
    for m in maps {
        sources.entry(&m.source).or_default().push(m);
    }
    let groups = sources.into_iter().map(|(source, maps)| {
        let title = format!("{} ({})", source.label(), maps.len());
        let tiles = maps
            .into_iter()
            .map(|m| map_tile(m, Some(m.name.as_str()) == picked));
        let grid = row(tiles).spacing(GAP).wrap().vertical_spacing(GAP);
        column![heading(title, theme::SECTION), grid]
            .spacing(GAP)
            .into()
    });
    column![heading(title, theme::TITLE)]
        .extend(groups)
        .spacing(GAP * 3.0)
        .width(Fill)
        .into()
}

fn map_picker<'a>(lobby: &'a Lobby, p: &'a MapPicker, narrow: bool) -> Element<'a, Msg> {
    let picked = p.picked.as_deref().and_then(|n| lobby.map_info(n));
    let picture = if narrow { ROW_PICTURE } else { BIG_PICTURE };
    let mut col = column![match picked {
        Some(m) => theme::light(
            row![
                map_picture_marked(m, picture),
                if narrow {
                    column![text(m.name.clone()), small(map_facts(m))]
                } else {
                    map_details(m)
                }
                .push(m.room_problem().map(|why| {
                    text(format!(
                        "{why}: a room can carry map names of at most {MAP_MAX} plain characters, so it can't be used."
                    ))
                    .style(text::danger)
                }))
                .width(Fill),
                button(if lobby.can_suggest() {
                    "Suggest this map"
                } else {
                    "Use this map"
                })
                .on_press_maybe(m.room_problem().is_none().then_some(Msg::UseMap)),
            ]
            .spacing(GAP * 3.0)
            .align_y(Alignment::Center),
            narrow,
        ),
        None => strip(small("Pick a map to see more about it."), narrow).into(),
    }];
    if let Some(s) = maps_status(lobby) {
        col = col.push(strip(selectable(text(s)), narrow).padding([PAD, 0.0]));
    }
    if lobby.is_reading_mod_maps() {
        let reading = strip(text("Reading the maps of the mods…"), narrow);
        col = col.push(reading.padding([PAD, 0.0]));
    } else if let Some(e) = lobby.mod_maps_error() {
        let failed = text(format!("Could not read the maps of the mods: {e}"));
        let failed = selectable(failed.style(text::warning));
        col = col.push(strip(failed, narrow).padding([PAD, 0.0]));
    }
    let shown: Vec<&MapInfo> = lobby
        .map_list()
        .iter()
        .filter(|m| m.matches(&p.filter))
        .collect();
    if shown.is_empty() && !lobby.map_list().is_empty() {
        col = col.push(strip(text("No map matches."), narrow).padding([PAD, 0.0]));
    }
    let picked_name = picked.map(|m| m.name.as_str());
    let seats = lobby.picker_seats();
    let any = !shown.is_empty();
    let (fitting, others): (Vec<_>, Vec<_>) = shown.into_iter().partition(|m| m.is_for(seats));
    let mut sections = column![].spacing(GAP * 5.0).width(Fill);
    if any {
        let title = format!("Maps for {seats} players ({})", fitting.len());
        sections = sections.push(map_section(title, fitting, picked_name));
    }
    if !others.is_empty() {
        let title = format!("Other maps ({})", others.len());
        sections = sections.push(map_section(title, others, picked_name));
    }
    col.push(scrollable(strip(sections, narrow).padding([PAD, 0.0])).height(Fill))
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
    let mut line = row![list.width(Fill)]
        .spacing(GAP * 2.0)
        .align_y(Alignment::Center);
    if lobby.can_edit_mods() {
        line = line.push(quiet("Choose units").on_press(Msg::Bans(BanMsg::Open)));
    }
    line.into()
}

fn unit_tile(u: &UnitInfo, banned: bool) -> Element<'static, Msg> {
    let ban = |id: &str, on| Msg::Bans(BanMsg::Ban(id.to_string(), on));
    let picture: Element<'static, Msg> = match &u.picture {
        Some(p) => image(p.handle.clone())
            .width(UNIT_PICTURE)
            .height(UNIT_PICTURE)
            .content_fit(ContentFit::Contain)
            .opacity(if banned { 0.35_f32 } else { 1.0 })
            .into(),
        None => container(space())
            .width(UNIT_PICTURE)
            .height(UNIT_PICTURE)
            .style(container::bordered_box)
            .into(),
    };
    let id = u.id.clone();
    let about = column![
        checkbox(banned)
            .label(u.name.clone())
            .text_size(14)
            .on_toggle(move |on| ban(&id, on)),
        text(format!("{} · {}", u.id, u.description)).style(text::secondary),
    ]
    .spacing(2.0)
    .width(Fill);
    button(row![picture, about].spacing(GAP))
        .padding(0)
        .style(button::bare)
        .width(UNIT_WIDTH)
        .on_press(ban(&u.id, !banned))
        .into()
}

fn ban_picker<'a>(lobby: &'a Lobby, p: &'a BanPicker, narrow: bool) -> Element<'a, Msg> {
    let act = |m| Msg::Bans(m);
    let loading = matches!(lobby.units(), UnitList::Loading(_));
    let top = row![
        text_input("Search units", &p.filter).on_input(move |v| act(BanMsg::Filter(v))),
        quiet("Clear").on_press_maybe((!p.banned.is_empty()).then(|| act(BanMsg::Clear))),
        quiet("Reload units").on_press_maybe((!loading).then(|| act(BanMsg::Reload))),
    ]
    .spacing(GAP * 3.0)
    .align_y(Alignment::Center);
    let mut col = column![theme::light(top, narrow)];

    let status = match lobby.units() {
        UnitList::None => Some("Set the game directory in the settings to see its units.".into()),
        UnitList::Loading(_) => Some("Reading the game's units…".into()),
        UnitList::Failed(dir, e) => {
            Some(format!("Could not read units from {}: {e}", dir.display()))
        }
        UnitList::Ready(dir, l) if l.is_empty() => Some(format!("No units in {}.", dir.display())),
        UnitList::Ready(..) => None,
    };
    let shown: Vec<&UnitInfo> = lobby
        .unit_list()
        .iter()
        .filter(|u| u.matches(&p.filter))
        .collect();
    let none =
        (shown.is_empty() && !lobby.unit_list().is_empty()).then(|| "No unit matches.".into());
    if let Some(s) = status.or(none) {
        col = col.push(strip(selectable(text(s)), narrow).padding([PAD, 0.0]));
    }
    let sides = shown.chunk_by(|a, b| a.side == b.side).map(|units| {
        let side = &units[0].side;
        let tiles = units.iter().map(|u| unit_tile(u, p.banned.contains(&u.id)));
        column![
            heading(if side.is_empty() { "No side" } else { side }, 24.0),
            row(tiles).spacing(GAP).wrap().vertical_spacing(PAD),
        ]
        .spacing(GAP)
        .into()
    });
    let list = column(sides).spacing(GAP * 3.0).width(Fill);
    col.push(scrollable(strip(list, narrow).padding([PAD, 0.0])).height(Fill))
        .height(Fill)
        .into()
}

fn game_row(lobby: &Lobby, l: Listing, lit: bool, narrow: bool) -> Element<'_, Msg> {
    let host = lobby.host_label(&l);
    let all = l.content.seats.len();
    let open = |s: &&lobby_core::protocol::Seat| s.kind == SeatKind::Open;
    let taken = all - l.content.seats.iter().filter(open).count();
    // The badge is a widget of its own, so a host's chosen name can't pass for it.
    let mut who = row![person_link(host.clone(), theme::TEXT, l.host)]
        .spacing(GAP)
        .align_y(Alignment::Center);
    if let Some(t) = lobby.trust(&l.host) {
        who = who.push(trust_badge(t));
    }
    if let Some(seat) = l.content.seats.first().and_then(|s| s.name.clone())
        && seat != host
    {
        who = who.push(small(format!("(name: {seat})")));
    }

    let mut more = Vec::new();
    match &l.content.mods {
        Some(m) => match m.iter().filter(|m| m.bans.is_empty()).count() {
            0 => {}
            1 => more.push("1 mod".to_string()),
            n => more.push(format!("{n} mods")),
        },
        None => more.push("mods this lobby can't read: update btm-lobby to join".to_string()),
    }
    match l.content.mods.iter().flatten().map(|m| m.bans.len()).sum() {
        0 => {}
        1 => more.push("1 banned unit".to_string()),
        n => more.push(format!("{n} banned units")),
    }
    if l.content.commander_death {
        more.push("commander death".to_string());
    }
    more.extend(unusual_options(&l.content.options));
    let (needs, get) = match lobby.listing_build(&l) {
        Some((Build::Release(_), true)) => (None, false),
        Some((Build::Release(id), false)) => (Some(format!("needs btm {id}")), true),
        Some((Build::Local(label), _)) => (Some(format!("on btm local build {label}")), false),
        None => (Some("on a btm unknown to this lobby".to_string()), false),
    };
    more.extend(needs);
    let running = l.content.watch && l.content.state == ListingState::Started;
    if running {
        more.insert(0, "match running".to_string());
    }
    let bookmark = l.content.mods.as_deref().filter(|m| !m.is_empty() && lit);
    let bookmark = bookmark.map(|m| {
        let of = ModsOf::Listing {
            game: l.game.clone(),
            host: l.host,
        };
        packs::bookmark(lobby, m, of)
    });
    let more = (!more.is_empty() || bookmark.is_some()).then(|| {
        row![small(more.join(", "))]
            .push(bookmark)
            .spacing(GAP * 2.0)
            .align_y(Alignment::Center)
            .wrap()
    });

    let label = match (get, l.content.ask) {
        (true, _) => "Get and join",
        (false, true) => "Ask to join",
        (false, false) => "Join",
    };
    let label = match (running, get) {
        (true, true) => "Get and watch",
        (true, false) => "Watch",
        (false, _) => label,
    };
    let on = if running {
        lobby.can_watch(&l).then(|| Msg::Watch {
            game: l.game.clone(),
            host: l.host,
        })
    } else {
        lobby.can_join(&l).then(|| Msg::Join {
            game: l.game.clone(),
            host: l.host,
        })
    };
    let action = if lit {
        button(label).on_press_maybe(on)
    } else {
        quiet(label).on_press_maybe(on)
    };
    let picture = lobby
        .map_info(&l.content.map)
        .map(|m| map_picture(m, ROW_PICTURE));
    let name = l.content.title.clone();
    let line = if narrow {
        row![container(picture).width(ROW_PICTURE)]
            .push(
                column![
                    heading(name, 24.0),
                    who.wrap(),
                    small(l.content.map.clone())
                ]
                .push(more)
                .push(theme::seats(taken, all))
                .spacing(2.0)
                .width(Fill),
            )
            .push(action)
            .spacing(PAD)
    } else {
        row![container(picture).width(ROW_PICTURE)]
            .push(
                column![heading(name, theme::TITLE)]
                    .push(more)
                    .width(Length::FillPortion(3)),
            )
            .push(
                column![who.wrap(), small(l.content.map.clone())]
                    .spacing(2.0)
                    .width(Length::FillPortion(2)),
            )
            .push(
                column![
                    theme::seats(taken, all),
                    text(format!("{taken} of {all} seats"))
                ]
                .spacing(5.0)
                .width(100),
            )
            .push(container(action).align_right(120))
            .spacing(20.0)
    }
    .align_y(Alignment::Center);
    let body: Element<'_, Msg> = if lit {
        theme::light(line, narrow)
    } else {
        strip(line, narrow).padding([GAP, 0.0]).into()
    };
    mouse_area(body)
        .on_enter(Msg::PointGame(l.game.clone()))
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

const NEVER_OPENED: &str = "This player has never opened btm-lobby.";

fn room(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    let mut news = column![];
    if let Some(s) = lobby.room_status() {
        news = news.push(theme::light(heading(s, theme::NAME), narrow));
    }
    for w in lobby.btm_warnings() {
        let says = selectable(text(w).style(text::warning));
        news = news.push(strip(says, narrow).padding([4.0, 0.0]));
    }
    for w in lobby.color_warnings() {
        let fix = Msg::FixColors(w.slots.0, w.slots.1);
        let line = row![text(w.says).style(text::warning)]
            .push(w.can_fix.then(|| quiet("Fix colours").on_press(fix)))
            .spacing(GAP * 2.0)
            .align_y(Alignment::Center)
            .wrap();
        news = news.push(strip(line, narrow).padding([4.0, 0.0]));
    }
    if let Some(why) = lobby.room_mods_problem() {
        let says = selectable(text(why).style(text::warning));
        news = news.push(strip(says, narrow).padding([4.0, 0.0]));
    }
    if let Some(line) = shader_warning(lobby) {
        news = news.push(strip(line, narrow).padding([4.0, 0.0]));
    }
    if matches!(lobby.session(), Session::Guest(_)) && lobby.can_download_mods() {
        let (says, label) = if lobby.missing_mods().len() == 1 {
            ("This room plays with a mod you don't have.", "Install mod")
        } else {
            ("This room plays with mods you don't have.", "Install mods")
        };
        let line = row![
            text(says).width(Fill),
            button(label).on_press(act(ModMsg::Download)),
        ]
        .align_y(Alignment::Center);
        news = news.push(theme::news(line, narrow));
    }
    // in a column of its own, so that an open list stays with its seat when a line comes or goes
    let mut col = column![news];
    let rows = lobby.seat_rows();
    let many = rows.len() > 6;
    for r in rows {
        col = col.push(seat_row(lobby, r, many, narrow));
    }
    if matches!(lobby.session(), Session::Host(h) if h.room.is_some()) {
        let more = row![
            quiet("Add seat").on_press(Msg::AddSeat),
            quiet("Remove seat").on_press(Msg::RemoveSeat),
        ]
        .spacing(GAP * 3.0);
        col = col.push(strip(more, narrow).padding([4.0, 0.0]));
    }
    for r in lobby.request_rows() {
        col = col.push(strip(request_row(r), narrow).padding([GAP, 0.0]));
    }

    let mut chat = column![].spacing(4.0);
    let lines = lobby.chat();
    let skip = lines.len().saturating_sub(CHAT_SHOWN);
    for (i, line) in lines.into_iter().enumerate() {
        let suggestion = lobby.suggestion_row(&line);
        // one that the host has to answer stays in view
        if i < skip && !suggestion.as_ref().is_some_and(|s| s.is_waiting) {
            continue;
        }
        if let Some(s) = suggestion {
            chat = chat.push(suggestions::card(lobby, line.from, s));
            continue;
        }
        chat = chat.push(
            row![
                person_link(
                    format!("{}:", lobby.name_of(&line.from)),
                    theme::TEXT,
                    line.from
                ),
                selectable(text(line.text).width(Fill)),
            ]
            .spacing(GAP),
        );
    }
    let can_chat = match lobby.session() {
        Session::Host(h) => h.room.is_some(),
        Session::Guest(g) => g.phase == GuestPhase::Seated,
        Session::None => false,
    };
    let input = text_input("Say something", lobby.chat_input())
        .id(CHAT_INPUT)
        .on_input(Msg::ChatInput)
        .on_submit_maybe(can_chat.then_some(Msg::SendChat));
    // Lines and rows come and go inside their own columns, so the input keeps its position and focus.
    column![
        col,
        strip(column![chat, input].spacing(GAP), narrow).padding([PAD, 0.0])
    ]
    .into()
}

pub(crate) fn seat_row(
    lobby: &Lobby,
    r: SeatRow,
    many: bool,
    narrow: bool,
) -> Element<'static, Msg> {
    let slot = r.seat.slot;
    let open = r.seat.kind == SeatKind::Open;
    let size = if many || narrow { 24.0 } else { theme::TITLE };
    let chosen = ComputerChoice {
        computer: r.seat.computer.clone(),
        label: r.label.clone(),
    };
    let has_choice = !r.computers.is_empty();
    // up to 64 characters, where a player's name has 12
    let size = if r.seat.computer.is_some() && r.label.chars().count() > 20 {
        20.0
    } else {
        size
    };
    let mut name = row![match r.seat.pubkey {
        Some(pk) if r.seat.kind == SeatKind::Human => profile::name_link(r.label.clone(), size, pk),
        _ if open => heading(r.label.clone(), size).style(text::secondary).into(),
        _ if has_choice => pick_list(r.computers, Some(chosen), move |c| {
            Msg::SeatComputer(slot, c.computer)
        })
        .width(if narrow { 220.0 } else { COMPUTER_WIDTH })
        .into(),
        _ => heading(r.label.clone(), size).into(),
    }]
    .spacing(GAP * 2.0)
    .align_y(Alignment::Center);
    // a mod's title for its AI can look like a player's name
    if r.seat.computer.is_some() && !has_choice {
        name = name.push(small("computer"));
    }
    if r.mine {
        name = name.push(small("you"));
    }
    // Its own widget, like trust_badge, so a player's chosen name can't pass for it.
    match r.seat.is_ready() {
        Some(true) => name = name.push(badge("ready", Tone::Good)),
        Some(false) => name = name.push(small("not ready")),
        None => {}
    }
    if r.can_add_computer {
        name = name.push(quiet("Add computer").on_press(Msg::AddComputer(slot)));
    }
    if r.can_remove_computer {
        name = name.push(quiet("Remove").on_press(Msg::RemoveComputer(slot)));
    }
    if r.can_kick
        && let Some(pk) = r.seat.pubkey
    {
        name = name.push(quiet("Kick").on_press(Msg::Kick(pk)));
    }

    let (side, team) = (r.seat.side, r.seat.team);
    let what: Element<'static, Msg> = if r.editable {
        row![
            pick_list(&SIDES[..], Some(SideOpt(side)), move |s| Msg::SeatSide(
                slot, s.0
            ))
            .width(Length::FillPortion(10)),
            container(colors::choice(lobby, &r.seat)).width(Length::FillPortion(14)),
            pick_list(
                (0..=MAX_TEAM).map(TeamOpt).collect::<Vec<_>>(),
                Some(TeamOpt(team)),
                move |t| Msg::SeatTeam(slot, t.0),
            )
            .width(Length::FillPortion(11)),
        ]
        .spacing(PAD)
        .into()
    } else if r.frozen {
        let part = |e: Element<'static, Msg>, part| {
            container(theme::frozen(e)).width(Length::FillPortion(part))
        };
        row![
            part(text(SideOpt(side).to_string()).into(), 10),
            part(colors::shown(lobby, &r.seat), 14),
            part(text(TeamOpt(team).to_string()).into(), 11),
        ]
        .spacing(PAD)
        .into()
    } else if open {
        space().into()
    } else {
        // as far in as the words of the lists above and below
        let inset = |e: Element<'static, Msg>, part| {
            container(e)
                .padding([0, 12])
                .width(Length::FillPortion(part))
        };
        row![
            inset(text(SideOpt(side).to_string()).into(), 10),
            inset(colors::shown(lobby, &r.seat), 14),
            inset(text(TeamOpt(team).to_string()).into(), 11),
        ]
        .spacing(PAD)
        .into()
    };
    let height = match (r.mine, many) {
        (true, _) => Length::Shrink,
        (_, true) => 36.into(),
        (_, false) => 44.into(),
    };
    let line: Element<'static, Msg> = if narrow {
        column![name.wrap(), what].spacing(4.0).into()
    } else {
        row![
            // this holds the row at its height, which grows when the name's line wraps
            container(small(format!("{}", slot + 1)))
                .width(20)
                .center_y(height),
            container(name.wrap()).width(Fill),
            container(what).width(SEAT_WIDTH),
        ]
        .spacing(PAD)
        .align_y(Alignment::Center)
        .into()
    };
    if r.mine {
        return theme::light(line, narrow);
    }
    strip(line, narrow)
        .padding([if narrow { 6.0 } else { 0.0 }, 0.0])
        .into()
}

fn request_row(r: RequestRow) -> Element<'static, Msg> {
    let mut who = row![
        profile::name_link(r.label.clone(), theme::NAME, r.pubkey),
        small("asks to join"),
    ]
    .spacing(GAP)
    .align_y(Alignment::Center);
    // Its own widget, like trust_badge, so the requester's chosen name can't pass for it.
    if r.follows_me {
        who = who.push(badge("follows you", Tone::Good));
    }
    if r.name != r.label {
        who = who.push(small(format!("(name: {})", r.name)));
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
        who = who.push(text(declined).style(text::warning));
    }
    row![
        container(who.wrap()).width(Fill),
        quiet("Decline").on_press(Msg::DeclineRequest(r.pubkey)),
        button("Accept")
            .style(button::accept)
            .on_press(Msg::AcceptRequest(r.pubkey)),
    ]
    .spacing(GAP * 3.0)
    .align_y(Alignment::Center)
    .into()
}

fn running(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    let state = match lobby.btm() {
        BtmState::Starting => "Starting btm…",
        BtmState::Running if lobby.is_playing_alone() => "btm is running",
        BtmState::Running if lobby.is_watching() => "Watching the match",
        BtmState::Running => "The match is running",
        BtmState::Idle => "btm has stopped",
    };
    let (about, hint) = if lobby.is_watching() {
        let behind = lobby.watch_setting().filter(|w| w.delay > 0).map(|w| {
            let delay = KeptFor(w.delay);
            small(format!("You see it {delay} behind the players."))
        });
        let about = column![small(lobby.room_title())].push(behind);
        (
            Some(about.into()),
            "Leave the lobby open. It says how watching ended when you close btm.",
        )
    } else if lobby.is_playing_alone() {
        (
            None::<Element<'_, Msg>>,
            "Leave the lobby open. It goes back to the single-player page when you close the game.",
        )
    } else {
        (
            Some(small(lobby.room_title()).into()),
            "Leave the lobby open. It says how the match ended when you close the game.",
        )
    };
    let state = if is_preparing_to_return(lobby) {
        "Setting up the network…"
    } else {
        state
    };
    column![
        theme::light(column![heading(state, theme::NAME)].push(about), narrow),
        strip(small(hint), narrow).padding([GAP * 3.0, 0.0]),
    ]
    .into()
}

fn outcome(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    let Some(f) = lobby.outcome() else {
        return column![].into();
    };
    let says = if f.outcome == Some(Outcome::Finished) {
        "btm has closed. Find another game, or host one.".to_string()
    } else if f.outcome == Some(Outcome::Desync) {
        "Your game and another player's no longer agreed, so btm stopped the match. It isn't something you did.".to_string()
    } else {
        f.text.clone()
    };
    let mut col = column![].spacing(GAP * 2.0);
    if let Some(l) = &f.lockstep {
        // lockstep.txt also says why a match was lost or a return refused
        let label = if f.outcome == Some(Outcome::Desync) {
            "What differed"
        } else {
            "What btm said"
        };
        col = col.push(theme::field(
            label,
            "",
            selectable(text(l.trim_end().to_string())),
            narrow,
        ));
    }
    if f.outcome.is_some() {
        col = col.push(theme::field("Log", "", btm_log(f.log.as_ref()), narrow));
    }
    if let Some(code) = f.code.filter(|c| *c != 0) {
        col = col.push(theme::field(
            "Exit code",
            "",
            selectable(text(code.to_string())),
            narrow,
        ));
    }
    let again = lobby
        .last_match_mods()
        .filter(|m| !m.is_empty())
        .map(|mods| {
            let play = lobby.can_host().then_some(Msg::Packs(PackMsg::PlayAgain));
            let line = row![
                button("Play again with these mods").on_press_maybe(play),
                packs::bookmark(lobby, mods, ModsOf::LastMatch),
            ]
            .spacing(GAP * 3.0)
            .align_y(Alignment::Center);
            strip(line.wrap(), narrow).padding([GAP * 2.0, 0.0])
        });
    let back = rejoin_offer(lobby).map(|line| theme::news(line, narrow));
    column![theme::light(selectable(text(says)), narrow)]
        .push(back)
        .push(again)
        .push(strip(col, narrow).padding([GAP * 2.0, 0.0]))
        .into()
}

fn btm_log(log: Option<&BtmLog>) -> Element<'_, Msg> {
    let Some(log) = log else {
        return text("btm's log could not be saved.").into();
    };
    let count = |n: usize, what: &str| match n {
        0 => format!("no {what}s"),
        1 => format!("1 {what}"),
        n => format!("{n} {what}s"),
    };
    row![
        column![
            text(format!(
                "btm's log has {} and {}.",
                count(log.errors, "error"),
                count(log.warnings, "warning")
            )),
            selectable(small(log.path.display().to_string()).wrapping(text::Wrapping::Glyph)),
        ]
        .width(Fill),
        quiet("Copy path").on_press(Msg::CopyLogPath)
    ]
    .spacing(GAP * 2.0)
    .align_y(Alignment::Center)
    .into()
}

fn friends(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    let add = row![
        text_input("Paste a friend's key", lobby.friend_input())
            .on_input(Msg::FriendInput)
            .on_submit(Msg::Follow),
        button("Follow").on_press(Msg::Follow),
    ]
    .spacing(PAD);
    let entry: Element<'_, Msg> = if narrow {
        column![add, npub_line(lobby)].spacing(PAD).into()
    } else {
        row![
            container(add).width(Fill),
            container(npub_line(lobby)).width(Fill)
        ]
        .spacing(GAP * 4.0)
        .align_y(Alignment::Center)
        .into()
    };
    let mut col = column![theme::light(container(entry).padding([PAD, 0.0]), narrow)];
    let groups = [
        ("Friends", "You follow each other.", lobby.friends()),
        (
            "You follow",
            "They don't follow you back.",
            lobby.following_only(),
        ),
        (
            "Follow you",
            "You don't follow them back.",
            lobby.followers_only(),
        ),
    ];
    let groups = groups.map(|(title, says, mut people)| {
        people.retain(|pk| !lobby.is_blocked(pk));
        (title, says, people)
    });
    let blocked = (
        "Blocked",
        "They can't message you or join your games.",
        lobby.blocked().to_vec(),
    );
    let mut any = false;
    for (title, says, people) in groups.into_iter().chain([blocked]) {
        if people.is_empty() {
            continue;
        }
        if any {
            col = col.push(strip(theme::rule(), narrow));
        }
        any = true;
        col =
            col.push(strip(group(lobby, title, says, people, narrow), narrow).padding([PAD, 0.0]));
    }
    if !any {
        col = col.push(empty(
            "Nobody here yet",
            "Send a friend your key and paste theirs above. Once you follow each other, you are friends.",
            narrow,
        ));
    }
    col.into()
}

/// People who stand in the same way to the player, beside what that is.
fn group<'a>(
    lobby: &Lobby,
    title: &str,
    says: &'a str,
    people: Vec<PublicKey>,
    narrow: bool,
) -> Element<'a, Msg> {
    let about = column![
        heading(format!("{title} ({})", people.len()), theme::SECTION),
        small(says),
    ]
    .spacing(2.0);
    let rows = column(people.into_iter().map(|pk| person_row(lobby, pk, narrow)));
    if narrow {
        return column![about, rows].spacing(GAP).into();
    }
    row![
        container(about).padding([PAD / 2.0, 0.0]).width(GROUP),
        rows
    ]
    .spacing(GAP * 3.0)
    .into()
}

fn person_row<'a>(lobby: &Lobby, pk: PublicKey, narrow: bool) -> Element<'a, Msg> {
    let key = short_npub(&pk);
    let (name, beside) = match lobby.profile_name(&pk) {
        Some(name) => (name.to_string(), key),
        None => (key, "has no name yet".to_string()),
    };
    let blocked = lobby.is_blocked(&pk);
    let action = if blocked {
        quiet("Unblock").on_press(Msg::Unblock(pk))
    } else if lobby.is_following(&pk) {
        quiet("Unfollow").on_press(Msg::Unfollow(pk))
    } else {
        button("Follow back")
            .style(button::accept)
            .on_press(Msg::FollowBack(pk))
    };
    let name = container(profile::name_link(name, theme::NAME, pk)).clip(true);
    let who: Element<'a, Msg> = if narrow {
        column![name, small(beside)].width(Fill).into()
    } else {
        row![name.width(PERSON), small(beside).width(Fill)]
            .spacing(GAP * 2.0)
            .align_y(Alignment::Center)
            .width(Fill)
            .into()
    };
    row![who]
        .push((!blocked).then(|| messages::message_button(pk)))
        .push(action)
        .spacing(GAP * 2.0)
        .height(if narrow { 60 } else { 44 })
        .align_y(Alignment::Center)
        .into()
}

fn count_setting(lobby: &Lobby) -> Element<'static, Msg> {
    column![
        checkbox(lobby.settings().count_downloads)
            .label("Count the mods I download")
            .on_toggle(Msg::CountDownloads),
        small("Anyone can then see which mods your key downloaded from now on."),
    ]
    .spacing(4.0)
    .into()
}

fn notify_setting(lobby: &Lobby, narrow: bool) -> Option<Element<'static, Msg>> {
    let is_on = lobby.settings().notifications;
    let muted = &lobby.settings().muted_notifications;
    let mut setting = column![
        checkbox(is_on)
            .label("Notify me when I'm in another window")
            .on_toggle(Msg::Notifications),
        small("Not while you play."),
    ]
    .spacing(4.0);
    if is_on {
        let kind = |news: &News| {
            let news = *news;
            checkbox(!muted.contains(&news))
                .label(news_label(news))
                .on_toggle(move |on| Msg::NotifyOf(news, on))
                .into()
        };
        let in_each = News::ALL.len().div_ceil(if narrow { 1 } else { 2 });
        let columns = News::ALL
            .chunks(in_each)
            .map(|some| column(some.iter().map(kind)).spacing(4.0).into());
        let kinds = row(columns).spacing(GAP * 3.0);
        setting = setting.push(container(kinds).padding(Padding::ZERO.top(4.0).left(PAD)));
    }
    crate::notify::WORKS.then(|| theme::list_field("Notifications", setting, narrow))
}

fn news_label(news: News) -> &'static str {
    match news {
        News::Message => "Messages",
        News::Hosting => "Friends' new games",
        News::Request => "Players who ask to join my game",
        News::Joined => "Players who join my game",
        News::Suggested => "Suggestions for my game",
        News::Accepted => "A host lets me in",
        News::ModUpdate => "Updates of my mods",
        News::NewBtm => "New versions of btm",
    }
}

fn settings(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    if lobby.is_in_session() {
        let col = column![
            notify_setting(lobby, narrow),
            theme::field("Mods", "", count_setting(lobby), narrow),
            btm_settings(lobby, narrow),
            small("btm reads its settings when the match starts. To change the lobby's others, leave the room."),
        ]
        .spacing(GAP * 2.0);
        return strip(col, narrow).padding([PAD, 0.0]).into();
    }
    let f = lobby.form();
    let mut relays =
        column![text_input("wss://…", &f.relays).on_input(Msg::FormRelays)].spacing(4.0);
    if std::env::var_os(lobby_core::settings::RELAYS_ENV).is_some() {
        relays = relays.push(small("BTM_LOBBY_RELAYS is set and replaces this list."));
    }
    for r in lobby.relays() {
        relays = relays.push(
            row![
                selectable(text(r.url.clone())),
                if r.connected {
                    small("connected")
                } else {
                    text("not connected").style(text::danger)
                }
            ]
            .spacing(GAP),
        );
    }
    let mut builds = column![].spacing(4.0);
    if lobby.installed().is_empty() {
        builds = builds.push(small(
            "None yet: hosting or joining gets the release a game needs, or get the newest one now.",
        ));
    }
    for i in lobby.installed() {
        builds = builds.push(
            row![
                text(i.id.clone()).width(Fill),
                quiet("Remove").on_press(Msg::RemoveBuild(i.id.clone())),
            ]
            .spacing(GAP * 2.0)
            .align_y(Alignment::Center),
        );
    }
    builds = builds.push(match download_line(lobby, true) {
        Some(d) => d,
        None => newest_button(lobby),
    });
    builds = builds.push(
        checkbox(lobby.settings().check_btm)
            .label("Look for a newer btm every hour (GitHub sees your IP address)")
            .on_toggle(Msg::LookForBtm),
    );
    let chosen = lobby.settings().world.as_str();
    let mut options = vec![WorldOpt("")];
    options.extend(WORLDS.iter().map(|w| WorldOpt(w.name)));
    let world = options
        .iter()
        .find(|w| w.0 == chosen)
        .copied()
        .unwrap_or(WorldOpt(""));
    let background = row![
        pick_list(options, Some(world), |w| Msg::World(w.0.to_string())).width(170),
        small("Surprise me picks another one at each start."),
    ]
    .spacing(GAP * 2.0)
    .align_y(Alignment::Center)
    .wrap();

    let rest = column![
        theme::field("Background", "", background, narrow),
        notify_setting(lobby, narrow),
        theme::field("btm versions", "", builds, narrow),
        theme::field("Mods", "", count_setting(lobby), narrow),
        btm_settings(lobby, narrow),
    ]
    .push(update_settings(lobby, narrow))
    .push(selectable(small(format!(
        "Settings are kept in {}",
        lobby.config_dir().display()
    ))))
    .push(
        row![
            small("Powered by Nostr, the open social protocol."),
            quiet("nostr.org").on_press(Msg::Link(LinkMsg::Ask(NOSTR_URL.into()))),
        ]
        .spacing(GAP * 2.0)
        .align_y(Alignment::Center)
        .wrap(),
    )
    .spacing(GAP * 3.0);
    column![
        theme::light(
            theme::field(
                "Name",
                "",
                row![
                    text_input("Name", &f.name).on_input(Msg::FormName).width(240),
                    small(if narrow { "" } else { "Up to 12 characters" }).width(Fill),
                    button("Save").on_press(Msg::SaveSettings),
                ]
                .spacing(GAP * 2.0)
                .align_y(Alignment::Center),
                narrow
            ),
            narrow
        ),
        strip(
            column![
                backup::field(narrow),
                theme::field("The game", "Version 3.1", game_dir_field(lobby), narrow),
                theme::field("Relays", "How players find you", relays, narrow),
            ]
            .spacing(GAP * 2.0),
            narrow
        )
        .padding([PAD, 0.0]),
        theme::news(small("Save keeps the name, the game and the relays. The rest below is kept as you change it."), narrow),
        strip(rest, narrow).padding([GAP * 2.0, 0.0]),
    ]
    .into()
}

/// The newer release of btm, when there is one and no btm is downloading.
fn newer_btm(lobby: &Lobby, narrow: bool) -> Option<Element<'_, Msg>> {
    let (new, mine) = lobby.newer_btm()?;
    if lobby.download().is_some() {
        return None;
    }
    let mb = new.asset.as_ref().map_or(0, |a| a.size) as f64 / 1e6;
    let notes = LinkMsg::Ask(release_page(&new.id));
    let says = column![
        text(format!("btm {} is out. You have {mine}.", new.id)),
        small(format!("Downloads {mb:.1} MB from GitHub.")),
    ]
    .width(Fill);
    let buttons = row![
        quiet("Release notes").on_press(Msg::Link(notes)),
        quiet("Download now").on_press(Msg::DownloadBtm(new.id.clone())),
    ]
    .spacing(GAP * 2.0);
    Some(if narrow {
        column![says, buttons].spacing(GAP).into()
    } else {
        row![says, buttons]
            .spacing(GAP * 2.0)
            .align_y(Alignment::Center)
            .into()
    })
}

/// Which installed mods have a newer version, when some do.
fn mod_updates(lobby: &Lobby) -> Option<Element<'_, Msg>> {
    let (says, label) = match lobby.mod_updates() {
        [] => return None,
        [u] => {
            let version = &u.row.label.version;
            (format!("{} has an update: {version}", u.name), "See it")
        }
        all => {
            let names: Vec<&str> = all.iter().map(|u| u.name.as_str()).collect();
            let more = match all.len().saturating_sub(UPDATES_NAMED) {
                0 => String::new(),
                n => format!(" and {n} more"),
            };
            let names = names[..all.len().min(UPDATES_NAMED)].join(", ");
            let says = format!("{} of your mods have updates: {names}{more}", all.len());
            (says, "See them")
        }
    };
    let line = row![
        text(says).width(Fill).wrapping(text::Wrapping::WordOrGlyph),
        quiet(label).on_press(act(ModMsg::ShowUpdates)),
    ];
    Some(line.spacing(GAP * 2.0).align_y(Alignment::Center).into())
}

/// An update of the lobby itself, or the offer to install it, when there is one.
fn own_program(lobby: &Lobby) -> Option<Element<'_, Msg>> {
    match lobby.update_state() {
        UpdateState::Offered(..) | UpdateState::Downloading { .. } | UpdateState::Ready(_) => {
            update_offer(lobby)
        }
        _ => install_offer(lobby),
    }
}

fn own_row<'a>(what: String, label: &'a str, on: Option<InstallMsg>) -> iced::widget::Row<'a, Msg> {
    row![
        selectable(text(what).width(Fill)),
        quiet(label).on_press_maybe(on.map(Msg::Install))
    ]
    .spacing(GAP * 2.0)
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
                text(format!("Downloads {mb:.1} MB from GitHub.")).style(text::secondary),
            ]
            .spacing(4.0);
            if let Some(e) = failed {
                col = col.push(selectable(
                    text(format!("Not updated, {mine} is still installed: {e}"))
                        .style(text::danger),
                ));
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

/// What the player's system calls the menu that installing adds the lobby to.
const MENU: &str = if cfg!(windows) {
    "Start menu"
} else {
    "applications menu"
};

fn install_offer(lobby: &Lobby) -> Option<Element<'_, Msg>> {
    let copy = lobby.this_copy()?;
    let small = |s: String| text(s).style(text::secondary);
    if let InstallState::Done(report) = lobby.install_state() {
        let on = lobby.can_restart().then_some(InstallMsg::Restart);
        let what = if report.in_menu {
            format!("btm-lobby is installed: it is in your {MENU}.")
        } else {
            "btm-lobby is installed.".to_string()
        };
        let mut col = column![own_row(what, "Start the installed one", on)].spacing(GAP);
        for path in &report.kept {
            col = col.push(selectable(
                text(format!(
                    "{} was there already and isn't btm-lobby's, so it was left as it is.",
                    path.display()
                ))
                .style(text::warning),
            ));
        }
        for e in &report.failed {
            let says = text(format!("Could not be written: {e}"));
            col = col.push(selectable(says.style(text::warning)));
        }
        if let Some(line) = &report.path_line {
            col = col
                .push(small(
                    "To start it as btm-lobby in a terminal, log in again. If that isn't enough, add this line to ~/.profile:"
                        .into(),
                ))
                .push(
                    row![
                        selectable(text(line).width(Fill)),
                        quiet("Copy")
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
        small(format!(
            "Installing adds it to your {MENU}{}. An installed release asks GitHub for a newer one each time it starts, which shows GitHub your IP address. Settings turns that off.",
            if cfg!(windows) { "" } else { " and makes it a command, btm-lobby" }
        )),
    ]
    .spacing(4.0);
    if let InstallState::Failed(e) = lobby.install_state() {
        let says = text(format!("Could not install: {e}"));
        col = col.push(selectable(says.style(text::danger)));
    }
    Some(col.into())
}

fn update_settings(lobby: &Lobby, narrow: bool) -> Option<Element<'_, Msg>> {
    let group =
        move |col: iced::widget::Column<'static, Msg>| theme::field("Updates", "", col, narrow);
    let copy = lobby.this_copy()?;
    let mut col = column![
        selectable(text(format!("You have btm-lobby {}.", copy.version))),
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
        return Some(group(col.push(text(why))));
    }
    let status = match lobby.update_state() {
        UpdateState::NotChecked => "Not checked since the lobby started.".to_string(),
        UpdateState::Checking => "Asking GitHub…".to_string(),
        UpdateState::CheckFailed(e) => format!("Could not check: {e}"),
        UpdateState::UpToDate => "This is the newest version.".to_string(),
        _ => {
            return Some(theme::field(
                "Updates",
                "",
                col.push(update_offer(lobby)),
                narrow,
            ));
        }
    };
    let on = lobby.can_check_update().then_some(InstallMsg::Check);
    col = col.push(own_row(status, "Check now", on));
    Some(group(col))
}

fn newest_button(lobby: &Lobby) -> Element<'_, Msg> {
    let finding = lobby.is_finding_newest();
    let mut line = row![
        quiet("Download the newest btm").on_press_maybe((!finding).then_some(Msg::DownloadNewest)),
    ]
    .spacing(GAP)
    .align_y(Alignment::Center);
    if finding {
        line = line.push(text("Asking GitHub for btm's releases…").style(text::secondary));
    }
    line.into()
}

/// btm's own settings, as the btm on this machine describes them.
fn btm_settings(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    let mut col = column![].spacing(PAD);
    match lobby.btm_settings() {
        BtmSettingsState::NoBtm => {
            col = col.push(text("They show here once you have a btm release."));
        }
        BtmSettingsState::Loading => col = col.push(text("Asking btm for its settings…")),
        BtmSettingsState::Failed(e) => {
            col = col.push(selectable(text(e.clone()).style(text::danger)));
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
                .push(selectable(
                    text(format!("Kept in {}", b.path.display())).style(text::secondary),
                ));
        }
    }
    theme::field("In the game", "btm's own settings", col, narrow)
}

fn btm_setting<'a>(lobby: &Lobby, s: &'a Setting) -> Element<'a, Msg> {
    let value = lobby.btm_value(s);
    let key = s.key.clone();
    let help = text(s.help.as_str()).style(text::secondary);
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
                    quiet(c.as_str())
                        .on_press(Msg::BtmSetting(key.clone(), Value::Text(c.clone()))),
                );
            }
            line.into()
        }
        (Kind::Choice { choices, .. }, Value::Text(t)) => row![
            text(s.label.as_str()),
            pick_list(choices.as_slice(), Some(t.clone()), move |v| {
                Msg::BtmSetting(key.clone(), Value::Text(v))
            }),
        ]
        .spacing(GAP)
        .align_y(Alignment::Center)
        .into(),
        (_, v) => checkbox(*v == Value::Bool(true))
            .label(s.label.as_str())
            .on_toggle(move |on| Msg::BtmSetting(key.clone(), Value::Bool(on)))
            .into(),
    };
    let mut line = row![field].spacing(GAP).align_y(Alignment::Center);
    if lobby.can_reset_btm(&s.key) {
        line = line.push(
            button(text("Reset to default"))
                .style(button::text)
                .on_press(Msg::ResetBtmSetting(s.key.clone())),
        );
    }
    let mut col = column![line, help].spacing(2.0);
    if let Err(why) = s.kind.check(&value) {
        col = col.push(text(format!("Takes {why}.")).style(text::danger));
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
fn mod_publisher(lobby: &Lobby, l: &ModLabel) -> Element<'static, Msg> {
    match l.author {
        Some(pk) => {
            let name = if pk == lobby.me() {
                "you".to_string()
            } else {
                lobby.person_label(&pk)
            };
            row![text("by "), person_link(name, theme::TEXT, pk)].into()
        }
        None => text("nobody the relays know of publishes it").into(),
    }
}

fn mod_author(lobby: &Lobby, l: &ModLabel) -> Element<'static, Msg> {
    let mut line = row![].spacing(GAP).align_y(Alignment::Center);
    let local = lobby.is_local(&l.digest);
    if !l.followed && !local {
        line = line.push(badge(NOT_FOLLOWED, Tone::Alert));
    }
    let by = if local {
        text("not published, so others can't download it").into()
    } else {
        mod_publisher(lobby, l)
    };
    line.push(by)
        .push(selectable(text(l.digest.short()).style(text::secondary)))
        .wrap()
        .into()
}

/// Whether the mods page shows packs: a game's mods are chosen from the mods.
fn lists_packs(lobby: &Lobby) -> bool {
    lobby.publishes_game() || (lobby.shows_packs() && !lobby.can_edit_mods())
}

fn mods(lobby: &Lobby, narrow: bool, height: f32) -> Element<'_, Msg> {
    if let Some(f) = lobby.publish_form().filter(|_| !lobby.publishes_game()) {
        return publish_form(lobby, f, narrow);
    }
    let choosing = lobby.can_edit_mods();
    if lists_packs(lobby) {
        return packs::list(lobby, narrow);
    }
    let mut col = column![]
        .push(choosing.then(|| chosen_mods(lobby, narrow)))
        .push((!choosing).then(|| {
            let update = update_all(lobby.mod_updates().len(), ModMsg::UpdateInstalled);
            let line = row![container(packs::switch(lobby)).width(Fill)]
                .push(update)
                .align_y(Alignment::Center);
            strip(line, narrow).padding([4.0, 0.0])
        }))
        .push(strip(mod_filter(lobby, narrow), narrow).padding([4.0, 0.0]));
    if let Some(e) = lobby.mods_problem() {
        let says = selectable(text(e).style(text::danger));
        col = col.push(strip(says, narrow).padding([GAP, 0.0]));
    }
    let rows = lobby.mod_rows();
    if rows.is_empty() {
        let says = if lobby.is_fetching_mods() {
            "Asking the relays for mods…"
        } else if !lobby.mod_search().trim().is_empty() || lobby.mod_filter() != ModFilter::All {
            "No mod matches"
        } else if lobby.shows_everyones_mods() {
            "No mods found"
        } else {
            "No mods by people you follow"
        };
        col = col.push(empty(says, "", narrow));
    }
    let strangers = rows.iter().any(|r| is_strangers(lobby, r));
    // As many as fit. A narrow window's rows have no one height, so it scrolls.
    let taken = MODS_AROUND
        + if strangers { WARNING_HEIGHT } else { 0.0 }
        + if choosing {
            CHOSEN_HEIGHT
        } else {
            SWITCH_HEIGHT
        };
    let per = if narrow {
        usize::MAX
    } else {
        (((height - taken) / MOD_ROW) as usize).max(1)
    };
    let pages = rows.len().div_ceil(per).max(1);
    let page = lobby.mod_page().min(pages - 1);
    for r in rows.into_iter().skip(page.saturating_mul(per)).take(per) {
        let row = container(mod_row(lobby, r, narrow));
        let row = if narrow {
            row.padding([GAP - ROW_LIGHT, 0.0])
        } else {
            row.center_y(MOD_ROW - 1.0)
        };
        col = col.push(strip(column![row, theme::faint_rule()], narrow));
    }
    let mut show = row![
        checkbox(lobby.shows_everyones_mods())
            .label("Show mods from authors you don't follow")
            .on_toggle(|on| act(ModMsg::Everyone(on))),
        quiet("Refresh").on_press_maybe((!lobby.is_fetching_mods()).then(|| act(ModMsg::Refresh))),
    ]
    .spacing(GAP * 3.0)
    .align_y(Alignment::Center);
    if pages > 1 {
        let turn = |label, to: Option<usize>| {
            quiet(label).on_press_maybe(to.map(|p| act(ModMsg::Page(p))))
        };
        show = show
            .push(gap())
            .push(turn("Previous", page.checked_sub(1)))
            .push(text(format!("{} of {pages}", page + 1)))
            .push(turn("Next", (page + 1 < pages).then_some(page + 1)));
    }
    let show: Element<'_, Msg> = if narrow {
        show.wrap().into()
    } else {
        show.into()
    };
    let end = column![show]
        .push(strangers.then(|| text(WARNING).style(text::warning)))
        .spacing(GAP);
    col.push(strip(end, narrow).padding([GAP, 0.0])).into()
}

/// What is in the game already, over the mods to choose from.
fn chosen_mods(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    let rows = lobby.room_mod_rows();
    let says: Element<'_, Msg> = if rows.is_empty() {
        text("Nothing yet. Press Add on a mod below.").into()
    } else {
        let names = rows.iter().enumerate();
        let names = names.map(|(i, r)| {
            text(format!("{}. {}", i + 1, mod_title(&r.label)))
                .wrapping(text::Wrapping::None)
                .into()
        });
        // one line however many there are, so that the list below keeps its place
        container(row(names).spacing(GAP * 3.0)).clip(true).into()
    };
    theme::light(theme::field("In your game", "", says, narrow), narrow)
}

/// Which mods to show, and a search in them.
fn mod_filter(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    let chosen = lobby.mod_filter();
    let tabs = row(lobby.mod_filters().into_iter().map(|f| {
        let label = match f {
            ModFilter::All => "All",
            ModFilter::Installed => "Installed",
            ModFilter::Topic(t) => t.name(),
        };
        quiet(label)
            .style(button::tab(f == chosen))
            .on_press(act(ModMsg::Show(f)))
            .into()
    }))
    .spacing(GAP * 3.0)
    .wrap();
    let search = text_input("Search mods", lobby.mod_search()).on_input(|v| act(ModMsg::Search(v)));
    if narrow {
        return column![tabs, search].spacing(GAP).into();
    }
    row![container(tabs).width(Fill), search.width(200)]
        .spacing(GAP * 3.0)
        .align_y(Alignment::Center)
        .into()
}

/// Whether a mod is, or may be, by someone the player doesn't follow: not when the relays have
/// said that nobody publishes it.
fn is_strangers(lobby: &Lobby, r: &ModRow) -> bool {
    !r.label.followed && !is_local(lobby, r)
}

/// A mod to install or uninstall.
fn mod_row(lobby: &Lobby, r: ModRow, narrow: bool) -> Element<'static, Msg> {
    let mut name = row![].spacing(GAP).align_y(Alignment::Center);
    // First, as the rest is as long as its author likes and gets what is left of the line.
    // In a narrow window that would be nothing, so there it has its own line.
    let marker = is_strangers(lobby, &r).then(|| badge(NOT_FOLLOWED, Tone::Alert));
    let (above, marker) = if narrow {
        (marker, None)
    } else {
        (None, marker)
    };
    name = name.push(marker);
    let title = row_title(lobby, &r);
    name = name.push(heading(title.clone(), theme::NAME).wrapping(text::Wrapping::None));
    for t in &r.topics {
        name = name.push(theme::tag(t.name()));
    }
    let by = row_publisher(lobby, &r);
    let versions = lobby.versions_among(&r.copies);
    // its own widget and look, as a version is any text its author likes
    let several = (versions.len() > 1).then(|| description(versions.join(", ")));
    let about = row![by]
        .push(downloads(lobby, &r))
        .push(several)
        .push((!r.description.is_empty()).then(|| description(r.description.clone())))
        .spacing(GAP * 2.0)
        .align_y(Alignment::Center);
    // one line each, so that every row has the same height
    let info = column![]
        .push(above)
        .push(container(name).clip(true))
        .push(container(about).clip(true))
        .spacing(2.0)
        .width(Fill);
    let open = act(ModMsg::Readme(ReadmeMsg::Open(Box::new(r.clone()))));
    let info = button(info)
        .padding([ROW_LIGHT, 0.0])
        .width(Fill)
        .style(button::row)
        .on_press(open.clone());
    if let Some(question) = asked_to_uninstall(lobby, &r) {
        return question;
    }
    row![info]
        .push((!narrow).then(|| quiet("Details").on_press(open)))
        .push(mod_actions(lobby, &r, narrow))
        .spacing(GAP * 3.0)
        .align_y(Alignment::Center)
        .into()
}

/// How many downloaded a mod, when anyone did.
fn downloads(lobby: &Lobby, r: &ModRow) -> Option<Element<'static, Msg>> {
    let n = lobby.tally(&r.key.clone()?.into())?.downloads.all;
    (n > 0).then(|| theme::download_count(n))
}

/// A mod's name, with its version when the row stands for only one.
fn row_title(lobby: &Lobby, r: &ModRow) -> String {
    if lobby.versions_among(&r.copies).len() > 1 {
        r.label.name.clone()
    } else {
        mod_title(&r.label)
    }
}

fn row_publisher(lobby: &Lobby, r: &ModRow) -> Element<'static, Msg> {
    let unknown = if is_local(lobby, r) {
        "not published"
    } else {
        "publisher unknown"
    };
    if r.label.author.is_some() || r.copies.is_empty() {
        mod_publisher(lobby, &r.label)
    } else if r.copies.len() == 1 {
        text(unknown).into()
    } else {
        text(format!("{} copies, {unknown}", r.copies.len())).into()
    }
}

/// The question in place of a mod's row, when the player is asked about that mod.
fn asked_to_uninstall(lobby: &Lobby, r: &ModRow) -> Option<Element<'static, Msg>> {
    let (d, again) = lobby.uninstalling()?;
    let this = d == r.label.digest || r.copies.contains(&d);
    (this && !lobby.can_edit_mods()).then(|| {
        // the row of a newer version doesn't say how many older ones are here
        let copies = r.copies.len().max(lobby.uninstall_count());
        uninstall_question(lobby, row_title(lobby, r), copies, again)
    })
}

/// What the player can do with a mod: put it in the game they are setting up, or else install
/// and uninstall it.
fn mod_actions(lobby: &Lobby, r: &ModRow, narrow: bool) -> Element<'static, Msg> {
    if lobby.can_edit_mods() {
        return game_action(lobby, r, narrow);
    }
    let install = act(ModMsg::Install(r.label.digest, r.label.author));
    let get: Element<'static, Msg> = match r.offer {
        Offer::Installed => small("Installed").into(),
        Offer::Install => quiet("Install").on_press(install).into(),
        Offer::Update => update_button(&r.label.version, install),
    };
    let ask = (r.offer != Offer::Install).then(|| {
        let several = match r.copies.len() {
            0 => lobby.uninstalls(&r.label.digest) > 1,
            n => n > 1,
        };
        let label = if several {
            "Uninstall all"
        } else {
            "Uninstall"
        };
        quiet(label).on_press(act(ModMsg::AskUninstall(Some(r.label.digest))))
    });
    if narrow && r.offer == Offer::Update {
        // beside each other they would leave the name no room
        let all = column![get].push(ask).push(suggest_action(lobby, r));
        return all.spacing(GAP).align_x(Alignment::Center).into();
    }
    row![get]
        .push(ask)
        .push(suggest_action(lobby, r))
        .spacing(GAP * 3.0)
        .align_y(Alignment::Center)
        .into()
}

/// What a guest can suggest of a mod's row.
fn suggest_action(lobby: &Lobby, r: &ModRow) -> Option<Element<'static, Msg>> {
    let mut versions = lobby.versions_to_suggest(r);
    if versions.len() > 1 {
        let versions: Vec<ModOpt> = versions.into_iter().map(ModOpt).collect();
        let list = pick_list(versions, None::<ModOpt>, |o| {
            suggestions::suggest(o.0.digest)
        });
        return Some(list.placeholder("Suggest").width(ADD_WIDTH).into());
    }
    if let Some(l) = versions.pop() {
        let label = if r.copies.len() > 1 {
            format!("Suggest {}", l.version)
        } else {
            "Suggest".into()
        };
        let suggest = button(text(label)).style(button::outlined);
        return Some(suggest.on_press(suggestions::suggest(l.digest)).into());
    }
    let is_in_room = lobby.can_suggest() && lobby.place_in_game(r).is_some();
    is_in_room.then(|| small("In the room").into())
}

/// Whether every copy a row stands for is one that nobody publishes.
fn is_local(lobby: &Lobby, r: &ModRow) -> bool {
    !r.copies.is_empty() && r.copies.iter().all(|d| lobby.is_local(d))
}

/// What a mod's row offers while the player chooses mods for a game.
fn game_action(lobby: &Lobby, r: &ModRow, narrow: bool) -> Element<'static, Msg> {
    if let Some(at) = lobby.place_in_game(r) {
        return row![
            text("Added").style(text::success),
            quiet("Remove").on_press(act(ModMsg::Remove(at))),
        ]
        .spacing(GAP * 3.0)
        .align_y(Alignment::Center)
        .into();
    }
    let copies: Vec<ModOpt> = lobby
        .mods_to_add()
        .into_iter()
        .filter(|m| r.copies.contains(&m.digest))
        .map(ModOpt)
        .collect();
    if copies.len() > 1 {
        return pick_list(copies, None::<ModOpt>, |o| act(ModMsg::Add(o.0.digest)))
            .placeholder("Add a copy")
            .width(230)
            .into();
    }
    let choose = act(ModMsg::Choose(r.label.digest, r.label.author));
    if lobby.has_other_version_in_game(r) {
        return row![
            small("Another version added"),
            quiet(format!("Use {}", r.label.version)).on_press(choose),
        ]
        .spacing(GAP * 3.0)
        .align_y(Alignment::Center)
        .into();
    }
    let here = lobby.installed_version(r).map(|l| {
        let label = format!("Add {}", l.version);
        quiet(label.trim_end().to_string()).on_press(act(ModMsg::Add(l.digest)))
    });
    let (label, style): (_, fn(&Theme, _) -> _) = match r.offer {
        Offer::Installed => ("Add", button::accept),
        Offer::Install | Offer::Update => ("Install and add", button::outlined),
    };
    let add = button(text(label).width(Fill).center())
        .style(style)
        .width(ADD_WIDTH)
        .on_press(choose);
    if narrow {
        // beside each other they would leave the name no room
        let both = column![].push(here).push(add).spacing(GAP);
        return both.align_x(Alignment::Center).into();
    }
    row![]
        .push(here)
        .push(add)
        .spacing(GAP * 3.0)
        .align_y(Alignment::Center)
        .into()
}

/// The start of a mod's description, and all of it under the pointer.
fn description(says: String) -> Element<'static, Msg> {
    if says.chars().count() <= DESCRIPTION_SHOWN {
        return small(says).wrapping(text::Wrapping::None).into();
    }
    let cut: String = says.chars().take(DESCRIPTION_SHOWN).collect();
    let whole_words = cut
        .rsplit_once(' ')
        .map_or(cut.as_str(), |(start, _)| start);
    let short = small(format!("{}…", whole_words.trim_end_matches([',', '.'])))
        .wrapping(text::Wrapping::None);
    let all = container(text(says))
        .padding(PAD)
        .max_width(420)
        .style(theme::note);
    tooltip(short, all, tooltip::Position::Bottom).into()
}

/// A mod's row while the player is asked whether to uninstall it.
fn uninstall_question(
    lobby: &Lobby,
    name: String,
    copies: usize,
    again: Option<bool>,
) -> Element<'static, Msg> {
    let count = lobby.uninstall_count();
    let name = heading(name, theme::NAME).wrapping(text::Wrapping::None);
    let (what, them) = if count > 1 && count < copies {
        (format!("Uninstall {count} of the {copies} copies?"), "them")
    } else if count > 1 && copies > 1 {
        (format!("Uninstall all {count} copies?"), "them")
    } else {
        ("Uninstall it?".to_string(), "it")
    };
    let says = match again {
        Some(true) => format!("{what} You can install {them} again later."),
        Some(false) => {
            format!("{what} Nobody seems to publish {them}, so this may be for good.")
        }
        None if !lobby.can_uninstall() => {
            format!("{what} First the relays have to say whether anyone publishes {them}.")
        }
        None => format!("{what} The lobby doesn't know yet whether you could get {them} again."),
    };
    let (packs, recent) = lobby.uninstall_breaks();
    let mut says = says;
    if !packs.is_empty() {
        says += &format!(" In your mod packs: {}.", packs.join(", "));
    }
    if recent > 0 {
        says += &format!(" Recent matches played with {them}: {recent}.");
    }
    // the buttons get their room first, however long the name is
    row![
        column![container(name).clip(true), small(says)].width(Fill),
        quiet("Keep").on_press(act(ModMsg::AskUninstall(None))),
        button("Uninstall").on_press_maybe(lobby.can_uninstall().then(|| act(ModMsg::Uninstall))),
    ]
    .spacing(GAP * 3.0)
    .align_y(Alignment::Center)
    .into()
}

fn publish_form<'a>(lobby: &Lobby, f: &'a PublishForm, narrow: bool) -> Element<'a, Msg> {
    let input = |label, value, on: fn(String) -> ModMsg| {
        column![
            text(label),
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
    let mut col = column![].spacing(PAD);
    let mut link = None;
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
        link = Some(theme::light(
            column![
                text("GitHub link to the mod's manifest (mod.json), in a repository or a release"),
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
            narrow,
        ));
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
    if f.by_hand || f.linked.is_some() {
        col = col.push(topic_choice(f));
    }
    if let Some(old) = lobby
        .publish_updates()
        .filter(|_| f.by_hand || f.changes_id)
    {
        let title = old.title.trim_end();
        col = col.push(text(if old.is_withdrawn {
            format!("This lists your mod {title} again, which you took down.")
        } else {
            format!("This updates your mod {title}.")
        }));
    }
    if let Some(warning) = lobby.publish_warning() {
        col = col.push(text(warning).style(text::warning));
    }
    let status = match f.stage {
        PublishStage::Editing if f.by_hand => {
            "The lobby first downloads the mod from these places, as other players would. If mod.json names a README, its whole text is published too.".into()
        }
        PublishStage::Editing if f.linked.is_some() => {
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
    let other = if f.by_hand {
        "Use a GitHub link"
    } else {
        "Enter by hand"
    };
    col = col.push(
        row![
            small(status),
            quiet(other).on_press_maybe(editing.then(|| act(ModMsg::PublishByHand(!f.by_hand)))),
        ]
        .spacing(GAP * 3.0)
        .align_y(Alignment::Center)
        .wrap(),
    );
    column![]
        .push(link)
        .push(strip(col, narrow).padding([PAD, 0.0]))
        .into()
}

/// What the mod to publish is about, so that players find it.
fn topic_choice(f: &PublishForm) -> Element<'static, Msg> {
    let full = f.topics.len() == TOPICS_MAX;
    let editing = f.stage == PublishStage::Editing;
    let choices = Topic::ALL.map(|t| {
        let on = f.topics.contains(&t);
        let free = editing && (on || !full);
        checkbox(on)
            .label(t.name())
            .on_toggle_maybe(free.then_some(move |on| act(ModMsg::PublishTopic(t, on))))
            .into()
    });
    column![
        text(format!("Tags (up to {TOPICS_MAX}), so players find it")),
        row(choices).spacing(GAP * 2.0).wrap(),
    ]
    .spacing(4.0)
    .into()
}

/// What publishing does under the id the lobby chose.
fn publish_as<'a>(lobby: &Lobby, f: &PublishForm) -> Element<'a, Msg> {
    let id = &f.mod_id;
    let says = match lobby.publish_updates() {
        Some(old) if old.is_withdrawn => {
            let title = old.title.trim_end();
            format!("Lists your mod {title} again, which you took down (id {id})")
        }
        Some(old) => format!("Updates your mod {} (id {id})", old.title.trim_end()),
        None if lobby.knows_own_mods() => format!("New mod, with the id {id}"),
        None => format!("Published with the id {id}"),
    };
    let editing = f.stage == PublishStage::Editing;
    row![
        text(says),
        quiet("Change").on_press_maybe(editing.then(|| act(ModMsg::PublishChangeId))),
    ]
    .spacing(GAP)
    .align_y(Alignment::Center)
    .into()
}

/// What the link led to: the mod, and where players will get it.
fn linked_mod<'a>(l: &'a LinkedMod, f: &'a PublishForm) -> Element<'a, Msg> {
    let line = |s: String| selectable(text(s).style(text::secondary));
    let mut col = column![text(format!("{} {}", l.name, l.version))].spacing(4.0);
    if !l.description.is_empty() {
        col = col.push(text(&f.description));
    }
    if let Some(readme) = &l.readme {
        let size = (readme.len() as f64 / 1e3).max(0.1);
        col = col.push(
            row![
                text(format!(
                    "The whole README ({size:.1} KB) is published too, for players to read in the lobby."
                )),
                quiet("Preview").on_press(act(ModMsg::Readme(ReadmeMsg::Preview))),
            ]
            .spacing(GAP * 2.0)
            .align_y(Alignment::Center)
            .wrap(),
        );
    }
    col = col.push(line(format!("Manifest: {}", l.url)));
    if !f.repo.is_empty() {
        col = col.push(line(format!("Files: the release {} of {}", f.tag, f.repo)));
    }
    if !f.base.is_empty() {
        col = col.push(line(format!("Files: {}", f.base)));
    }
    if let Some(e) = &l.unsearched {
        col = col.push(selectable(
            text(format!(
                "Could not look for the files in the repository's releases ({e}). That only matters if some are not in the folder."
            ))
            .style(text::warning),
        ));
    }
    if !l.missing.is_empty() {
        let mut names = l.missing[..l.missing.len().min(3)].join(", ");
        if l.missing.len() > 3 {
            names.push_str(&format!(" and {} more", l.missing.len() - 3));
        }
        col = col.push(selectable(
            text(format!(
                "The release has no file with the digest of: {names}. Attach the exact files the manifest was made with and look up again, or enter by hand the folder they are in."
            ))
            .style(text::danger),
        ));
    }
    col.into()
}

fn mod_prompt<'a>(lobby: &'a Lobby, p: &'a ModPrompt, narrow: bool) -> Element<'a, Msg> {
    let mut col = column![];
    if p.to_fetch().next().is_some() {
        let says =
            "Each address below may be contacted, and learns your IP address. Nothing else is.";
        let counted = p
            .to_fetch()
            .any(|m| lobby.counts_download(&m.fetch).is_some());
        let counted = counted.then(|| {
            small("Your download is counted in public, under your key. The settings can turn that off.")
        });
        let says = column![text(says)].push(counted).spacing(4.0);
        col = col.push(strip(says, narrow).padding([PAD, 0.0]));
    }
    let mut warn = false;
    for m in &p.mods {
        let label = lobby.prompt_label(m);
        warn |= !label.followed;
        let mut card = column![
            heading(mod_title(&label), theme::NAME),
            mod_author(lobby, &label)
        ]
        .spacing(4.0);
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
            let says = text(s).style(if failed { text::danger } else { text::default });
            card = card.push(selectable(says));
        }
        if !matches!(m.state, ModState::Downloaded | ModState::NoSource) {
            for s in m.sources() {
                card = card.push(
                    row![
                        selectable(text(s.host).size(15)),
                        selectable(text(s.detail).style(text::secondary)),
                    ]
                    .spacing(GAP)
                    .align_y(Alignment::Center)
                    .wrap(),
                );
            }
        }
        // light when it is what the page is about, and not one of several
        col = col.push(if p.mods.len() == 1 {
            theme::light(card, narrow)
        } else {
            strip(card, narrow).padding([PAD, 0.0]).into()
        });
    }
    if warn {
        let says = text(WARNING).style(text::warning);
        col = col.push(strip(says, narrow).padding([PAD, 0.0]));
    }
    col.into()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ModOpt(ModLabel);

impl fmt::Display for ModOpt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", mod_title(&self.0), self.0.digest.short())
    }
}

/// The mods of the host form or the room, in load order.
fn room_mods(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    let edit = lobby.can_edit_mods();
    let rows = lobby.room_mod_rows();
    let mut col = column![].spacing(PAD);
    let count = rows.len();
    let names: Vec<String> = rows.iter().map(|r| mod_title(&r.label)).collect();
    let warn = rows
        .iter()
        .any(|r| !r.label.followed && !lobby.is_local(&r.label.digest));
    // above the list, so that they stay in place however many mods there are
    let none = (count == 0).then(|| small("None yet"));
    let change = if edit {
        let outdated = rows.iter().filter(|r| r.newer.is_some()).count();
        let update = update_all(outdated, ModMsg::Update(None));
        // the form is still there on the way back
        let browse = button("Browse mods")
            .style(button::outlined)
            .on_press(Msg::Tab(Tab::Mods));
        Some(
            row![]
                .push(update)
                .push(browse)
                .push(packs::load_button(lobby))
                .push(none),
        )
    } else {
        lobby
            .can_suggest()
            .then(|| row![quiet("Suggest a mod").on_press(Msg::Tab(Tab::Mods))].push(none))
    };
    let change = change.map(|c| c.spacing(GAP * 2.0).align_y(Alignment::Center).wrap());
    let save = packs::save_game(lobby);
    let controls = change.is_some() || save.is_some();
    col = col.push(controls.then(|| -> Element<'_, Msg> {
        if narrow {
            return column![].push(change).push(save).spacing(GAP).into();
        }
        row![container(column![].push(change)).width(Fill)]
            .push(save)
            .spacing(GAP * 2.0)
            .align_y(Alignment::Center)
            .into()
    }));
    let packs = packs::game_packs(lobby, edit);
    let controls = controls || packs.is_some();
    let problem = lobby.room_mods_problem();
    col = col.push(packs);
    if controls && (count > 0 || problem.is_some()) {
        col = col.push(theme::faint_rule());
    }
    col = col.push(problem.map(|why| selectable(text(why).style(text::warning))));
    col = col.push(shader_warning(lobby));
    for (i, r) in rows.into_iter().enumerate() {
        if i > 0 {
            col = col.push(theme::faint_rule());
        }
        col = col.push(room_mod_row(lobby, i, count, r, edit, narrow));
    }
    if warn {
        col = col.push(text(WARNING).style(text::warning));
    }
    let conflicts = lobby.mod_conflicts();
    if !conflicts.is_empty() {
        let mut list = column![].spacing(GAP);
        for c in &conflicts {
            list = list.push(conflict(c, &names, edit));
        }
        col = col.push(theme::faint_rule()).push(list);
    }
    if matches!(lobby.session(), Session::Guest(_)) && lobby.can_download_mods() {
        col = col.push(button("Download mods").on_press(act(ModMsg::Download)));
    }
    col.into()
}

/// The mods whose shaders btm won't run, with a button that has it run them.
fn shader_warning(lobby: &Lobby) -> Option<Element<'_, Msg>> {
    let says = text(lobby.shader_warning()?).style(text::warning);
    let on = lobby.can_turn_on_shaders().then_some(Msg::TurnOnShaders);
    Some(
        row![
            column![selectable(says)].width(Fill),
            quiet("Turn on").on_press_maybe(on),
        ]
        .spacing(GAP * 2.0)
        .align_y(Alignment::Center)
        .into(),
    )
}

/// What two of the game's mods do to each other, and the way out when there is one.
fn conflict(c: &Conflict, names: &[String], edit: bool) -> Element<'static, Msg> {
    let (earlier, later) = c.places();
    let (Some(a), Some(b)) = (names.get(earlier), names.get(later)) else {
        return column![].into();
    };
    let fix = || quiet("Fix order").on_press(act(ModMsg::MoveAfter(earlier, later)));
    match c {
        Conflict::SameModule { module, .. } => text(format!(
            "{a} and {b} both replace btm's module {module}, so they can't be played together."
        ))
        .style(text::danger)
        .into(),
        Conflict::SameMod { .. } => text(format!("{a} and {b} look like the same mod. Keep one."))
            .style(text::warning)
            .into(),
        Conflict::Files {
            lost,
            of,
            example,
            looks_only,
            swap,
            ..
        } => {
            let files = match (lost, of) {
                (1, 1) => format!("the only file of {a} ({example})"),
                (l, o) if l == o => format!("all {o} files of {a}"),
                (l, o) => format!("{l} of the {o} files of {a} (such as {example})"),
            };
            let looks = if *looks_only {
                " Only what you see and hear changes."
            } else {
                ""
            };
            let says = text(format!("{b} replaces {files}.{looks}")).width(Fill);
            row![if *swap {
                says.style(text::warning)
            } else {
                says.style(text::secondary)
            }]
            .push((*swap && edit).then(fix))
            .spacing(GAP * 2.0)
            .align_y(Alignment::Center)
            .into()
        }
    }
}

fn update_button(version: &str, press: Msg) -> Element<'static, Msg> {
    let label = format!("Update to {version}");
    button(text(label.trim_end().to_string()))
        .style(button::accept)
        .on_press(press)
        .into()
}

/// The button that updates every mod of a list, when `outdated` of them have a newer version.
fn update_all(outdated: usize, press: ModMsg) -> Option<Element<'static, Msg>> {
    (outdated > 0).then(|| {
        button(text(format!("Update all ({outdated})")))
            .style(button::accept)
            .on_press(act(press))
            .into()
    })
}

fn room_mod_row(
    lobby: &Lobby,
    at: usize,
    count: usize,
    r: RoomModRow,
    edit: bool,
    narrow: bool,
) -> Element<'static, Msg> {
    let state = if r.installed {
        text("Downloaded").style(text::success)
    } else {
        text("Missing").style(text::danger)
    };
    let open = act(ModMsg::Readme(ReadmeMsg::OpenGame(r.label.digest)));
    let name = format!("{}. {}", at + 1, mod_title(&r.label));
    let name = button(heading(name, theme::SECTION).width(Fill))
        .padding([ROW_LIGHT, 0.0])
        .width(Fill)
        .style(button::row)
        .on_press(open.clone());
    // beside the buttons a narrow window would leave the name no room
    let (above, name) = if narrow {
        (Some(name), None)
    } else {
        (None, Some(name))
    };
    let mut line = row![
        name,
        (!narrow).then(|| quiet("Details").on_press(open)),
        state,
    ]
    .spacing(GAP)
    .align_y(Alignment::Center);
    if edit {
        let step = |label, on: bool, m| quiet(label).on_press_maybe(on.then(|| act(m)));
        line = line
            .push(step("Earlier", at > 0, ModMsg::MoveUp(at)))
            .push(step("Later", at + 1 < count, ModMsg::MoveDown(at)))
            .push(step("Remove", true, ModMsg::Remove(at)));
    }
    let update = r.newer.map(|new| {
        let update = act(ModMsg::Update(Some(r.label.digest)));
        update_button(&new.version, update)
    });
    let about = row![mod_author(lobby, &r.label)]
        .push(update)
        .spacing(GAP * 2.0)
        .align_y(Alignment::Center);
    let says =
        (!r.description.is_empty()).then(|| container(description(r.description)).clip(true));
    let mut col = column![above, line, about.wrap(), says].spacing(4.0);
    let (own, shared): (Vec<_>, Vec<_>) = r.settings.into_iter().partition(|s| s.own);
    for s in shared {
        col = col.push(mod_setting(at, s, edit));
    }
    if !own.is_empty() {
        col = col.push(small("Only for you, and kept for your next games:"));
    }
    for s in own {
        col = col.push(mod_setting(at, s, true));
    }
    col.into()
}

fn mod_setting(at: usize, s: SettingRow, edit: bool) -> Element<'static, Msg> {
    let name = s.name.clone();
    if !edit {
        let value = match (&s.kind, s.value.as_str()) {
            (SettingKind::Bool { .. }, "1") => "on".to_string(),
            (SettingKind::Bool { .. }, _) => "off".to_string(),
            (_, v) => v.to_string(),
        };
        return text(format!("{name}: {value}")).into();
    }
    let set = move |v: String| act(ModMsg::Set(at, name.clone(), v));
    match s.kind {
        SettingKind::Bool { .. } => checkbox(s.value == "1")
            .label(s.name)
            .on_toggle(move |on| set((on as u8).to_string()))
            .into(),
        SettingKind::Choice { choices, .. } => {
            row![text(s.name), pick_list(choices, Some(s.value), set)]
                .spacing(GAP)
                .align_y(Alignment::Center)
                .into()
        }
        SettingKind::Int { min, max, .. } => {
            let shown = s.draft.clone().unwrap_or_else(|| s.value.clone());
            let changed = s.draft.is_some_and(|d| d.trim() != s.value);
            let label = format!("{} ({min} to {max})", s.name);
            let name = s.name;
            row![
                text(label),
                text_input("", &shown)
                    .on_input(move |v| act(ModMsg::Draft(at, name.clone(), v)))
                    .on_submit(set(shown.clone()))
                    .width(Length::Fixed(120.0)),
                quiet("Set").on_press_maybe(changed.then(|| set(shown.clone()))),
            ]
            .spacing(GAP)
            .align_y(Alignment::Center)
            .into()
        }
    }
}
