//! Mod packs: the list on the mods page, a pack's page and form, "Load pack", and the buttons that
//! save a game's mods.

use std::fmt;

use btm_lobby::lobby::mods::WARNING;
use btm_lobby::lobby::packs::{
    ModsOf, PackFilter, PackForm, PackMsg, PackRow, PackState, Question, Source,
};
use btm_lobby::lobby::{Lobby, Msg, Tab};
use btm_lobby::packs::day;
use iced::widget::{column, container, row, text};
use iced::{Alignment, Element, Fill};
use lobby_core::mods::{Digest, RoomMod, TOPICS_MAX, Topic};

use super::profile::person_link;
use super::selectable::selectable;
use super::{comments, description, dialog, mod_author, mod_title, top};
use crate::theme::{
    self, GAP, PAD, Tone, badge, button, checkbox, empty, gap, heading, pick_list, quiet, small,
    strip, text_input,
};

/// The name field of a pack to save, which has the focus once its window opens.
pub const NAME_INPUT: &str = "pack-name-input";

fn act(m: PackMsg) -> Msg {
    Msg::Packs(m)
}

fn count(n: usize, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

fn held(mods: usize, banned: usize) -> String {
    match (mods, banned) {
        (_, 0) => count(mods, "mod"),
        (0, _) => count(banned, "banned unit"),
        _ => format!("{}, {}", count(mods, "mod"), count(banned, "banned unit")),
    }
}

fn held_by(mods: &[RoomMod]) -> String {
    held(
        mods.iter().filter(|m| m.bans.is_empty()).count(),
        mods.iter().map(|m| m.bans.len()).sum(),
    )
}

/// The button that bookmarks these mods, or the name of the pack that has them already.
pub(super) fn bookmark(lobby: &Lobby, mods: &[RoomMod], of: ModsOf) -> Element<'static, Msg> {
    match lobby.bookmarked(mods) {
        Some(p) => theme::bookmarked(format!("Bookmarked: {}", p.name)),
        None => theme::bookmark(act(PackMsg::Bookmark(of))),
    }
}

/// The window that asks for the name of a pack to save, over everything else.
pub(super) fn modal(lobby: &Lobby) -> Option<Element<'_, Msg>> {
    let s = lobby.pack_to_save()?;
    let there = lobby.pack_of_that_name();
    let (title, label) = match (s.is_bookmark, there) {
        (true, _) => ("Bookmark mods", "Bookmark"),
        (false, None) => ("Publish mod pack", "Continue"),
        (false, Some(p)) if p.mods == s.mods => ("Publish mod pack", "Continue"),
        (false, Some(_)) => ("Publish mod pack", "Replace and continue"),
    };
    let public = lobby.public_pack_with(&s.mods);
    let public = public.filter(|_| !s.is_bookmark && there.is_none());
    let note = there.filter(|p| s.is_bookmark || p.mods != s.mods);
    let note = note.map(|p| {
        if s.is_bookmark {
            small("You have a pack of this name, so this one gets a number after it.")
        } else {
            text(format!(
                "You have the pack {} already. This replaces its mods.",
                p.name
            ))
            .style(text::warning)
        }
    });
    let save = (!s.name.trim().is_empty()).then(|| act(PackMsg::Save));
    let held = held_by(&s.mods);
    let says = if s.is_bookmark {
        format!("Saves {held} on this computer, to load again later. Only you can see it.")
    } else {
        format!(
            "Publishes {held} as a mod pack that everyone can see. You can describe it next, and nothing is published before that."
        )
    };
    let card = column![
        heading(title, theme::NAME),
        text(says),
        text_input("Name for the mod pack", &s.name)
            .id(NAME_INPUT)
            .on_input(|v| act(PackMsg::Name(v)))
            .on_submit_maybe(save.clone()),
    ]
    .push(note)
    .push(public.map(|p| {
        small(format!(
            "These mods are public already, as your pack {}.",
            p.name
        ))
    }))
    .push(
        row![
            quiet("Cancel").on_press(act(PackMsg::CloseSave)),
            gap(),
            button(label).on_press_maybe(save),
        ]
        .spacing(GAP)
        .align_y(Alignment::Center),
    );
    Some(dialog(card, act(PackMsg::CloseSave)))
}

/// The question over the mods page or a game's mods, with its two answers.
fn question(lobby: &Lobby) -> Option<Element<'static, Msg>> {
    let named = |at| {
        let name = lobby.source(&Source::Pack(at)).map(|(name, _)| name);
        name.unwrap_or_default()
    };
    let (says, yes) = match lobby.pack_question()? {
        Question::Load(s) => {
            let (name, mods) = lobby.source(s)?;
            let says = format!(
                "Replace this game's mods with the {} of {name}?",
                held_by(mods)
            );
            (says, "Load it")
        }
        Question::Delete(at) => {
            let p = lobby.packs().iter().find(|p| p.at() == *at)?;
            let public = p.by.is_none() && p.created_at.is_some();
            let more = if public {
                " It is made private first. Others who installed it keep their copy."
            } else {
                " Its mods stay installed."
            };
            (
                format!("Delete the mod pack {}?{more}", p.name),
                "Delete it",
            )
        }
        Question::Withdraw(id) => {
            let name = named(btm_lobby::packs::PackRef::own(id));
            let says = format!(
                "Make {name} private? The lobby stops listing it, but this can't take back what others have: installed copies stay, and a relay may keep the old one."
            );
            (says, "Make private")
        }
    };
    let answers = row![
        button(yes).on_press(act(PackMsg::Answer(true))),
        quiet("Cancel").on_press(act(PackMsg::Answer(false))),
    ]
    .spacing(GAP * 3.0)
    .align_y(Alignment::Center);
    Some(column![text(says), answers].spacing(GAP).into())
}

/// Playing the mods of a recent match again, or the question before the game's mods are replaced.
pub(super) fn game_packs(lobby: &Lobby, edit: bool) -> Option<Element<'_, Msg>> {
    let asked = matches!(lobby.pack_question(), Some(Question::Load(_)));
    if edit
        && asked
        && let Some(q) = question(lobby)
    {
        return Some(q);
    }
    let recent: Vec<RecentOpt> = (0..lobby.recent_mods().len())
        .map(|i| RecentOpt {
            at: i,
            label: recent_label(lobby, i),
        })
        .collect();
    (edit && !recent.is_empty()).then(|| {
        let pick = pick_list(recent, None::<RecentOpt>, |r| {
            act(PackMsg::Pick(Source::Recent(r.at)))
        });
        pick.placeholder("Play the same mods as…").width(280).into()
    })
}

/// Opens the packs and recent matches to load, when there are any.
pub(super) fn load_button(lobby: &Lobby) -> Option<Element<'static, Msg>> {
    let saved = !lobby.packs().is_empty() || !lobby.recent_mods().is_empty();
    saved.then(|| quiet("Load pack").on_press(act(PackMsg::OpenLoader)).into())
}

/// Bookmarking or publishing the game's mods, when it has any.
pub(super) fn save_game(lobby: &Lobby) -> Option<Element<'static, Msg>> {
    let mods = lobby.room_mods().filter(|m| !m.is_empty())?;
    let mark = match lobby.bookmarked(mods) {
        // the name can be longer than the line has room for
        Some(p) => theme::hint(theme::bookmarked("Bookmarked".into()), p.name.clone()),
        None => theme::bookmark(act(PackMsg::Bookmark(ModsOf::Game))),
    };
    let publish = theme::hint(
        quiet("Publish pack").on_press(act(PackMsg::PublishGame)),
        "Share these mods with everyone, as a public mod pack",
    );
    let line = row![mark, publish].spacing(GAP * 2.0);
    Some(line.align_y(Alignment::Center).into())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RecentOpt {
    at: usize,
    label: String,
}

impl fmt::Display for RecentOpt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label)
    }
}

fn recent_label(lobby: &Lobby, i: usize) -> String {
    let Some(r) = lobby.recent_mods().get(i) else {
        return String::new();
    };
    format!("{}, {}", lobby.recent_name(r), recent_facts(lobby, i))
}

/// Who hosted a match of the past, where and when it was, and what it was played with.
fn recent_facts(lobby: &Lobby, i: usize) -> String {
    let Some(r) = lobby.recent_mods().get(i) else {
        return String::new();
    };
    let mut facts = Vec::new();
    facts.extend(
        r.host
            .map(|h| format!("hosted by {}", lobby.person_label(&h))),
    );
    facts.extend((!r.map.is_empty()).then(|| r.map.clone()));
    facts.push(day(r.played_at));
    facts.push(names(lobby, &r.mods));
    facts.join(", ")
}

fn names(lobby: &Lobby, mods: &[RoomMod]) -> String {
    let listed = mods.iter().filter(|m| m.bans.is_empty());
    let mut names: Vec<String> = listed.map(|m| lobby.mod_label(&m.digest).name).collect();
    match mods.iter().map(|m| m.bans.len()).sum() {
        0 => {}
        n => names.push(count(n, "banned unit")),
    }
    names.join(", ")
}

pub(super) fn loader_header(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    let ticked = lobby.loader().is_some_and(|l| !l.picked.is_empty());
    let there = lobby.room_mods().is_some_and(|m| !m.is_empty());
    let load = |add| {
        let ok = ticked && lobby.combined(add).is_ok();
        ok.then(|| act(PackMsg::Load { add }))
    };
    let mut actions = vec![quiet("Cancel").on_press(act(PackMsg::CloseLoader)).into()];
    if there {
        actions.push(quiet("Replace mods").on_press_maybe(load(false)).into());
        actions.push(button("Add to mods").on_press_maybe(load(true)).into());
    } else {
        actions.push(button("Load").on_press_maybe(load(true)).into());
    }
    top("Load pack".into(), actions, narrow)
}

/// Saved packs and recent matches to tick, the versions of their mods, and where they differ.
pub(super) fn loader(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    let Some(l) = lobby.loader() else {
        return column![].into();
    };
    let mut col = column![].spacing(PAD);
    if !l.picked.is_empty() {
        let all = |label, latest: bool| {
            let on = !latest || !l.is_looking();
            quiet(label).on_press_maybe(on.then(|| act(PackMsg::Latest(latest))))
        };
        let mut line = row![
            all("Use pack's versions", false),
            all("Use latest versions", true)
        ]
        .spacing(GAP * 3.0)
        .align_y(Alignment::Center);
        if l.is_looking() {
            line = line.push(small("Looking up other versions…"));
        }
        col = col.push(line.wrap());
        col = col.push(l.failed.as_ref().map(|why| {
            selectable(
                text(format!(
                    "Newer versions can't be looked up ({why}). The pack's own can still be loaded."
                ))
                .style(text::warning),
            )
        }));
    }
    let there = lobby.room_mods().is_some_and(|m| !m.is_empty());
    match lobby.combined(true) {
        Err(e) => col = col.push(selectable(text(e).style(text::danger))),
        Ok((_, differences)) => {
            if there && let Err(e) = lobby.combined(false) {
                col = col.push(selectable(text(e).style(text::danger)));
            }
            for d in differences {
                let (there, theirs) = (entry(lobby, &d.there), entry(lobby, &d.theirs));
                let from = lobby.source(&d.source).map(|(n, _)| n).unwrap_or_default();
                let on = move |on| act(PackMsg::Theirs(d.source.clone(), d.digest, on));
                col = col.push(
                    column![
                        text(format!("{there} is there already. {from} has {theirs}."))
                            .style(text::warning),
                        checkbox(d.takes_theirs)
                            .label(format!("Take the one of {from}"))
                            .on_toggle(on),
                    ]
                    .spacing(4.0),
                );
            }
        }
    }
    let mut recents = false;
    let mut list = column![].spacing(PAD);
    for s in lobby.sources() {
        if matches!(s, Source::Recent(_)) && !recents {
            recents = true;
            let head = row![
                heading("Recent", theme::SECTION).width(Fill),
                quiet("Remove all").on_press(act(PackMsg::Forget(None))),
            ]
            .align_y(Alignment::Center);
            list = list.push(head);
        }
        list = list.push(source_row(lobby, s)).push(theme::faint_rule());
    }
    strip(col.push(list), narrow).padding([PAD, 0.0]).into()
}

/// A mod with its version and the settings that aren't at their defaults.
fn entry(lobby: &Lobby, m: &RoomMod) -> String {
    let title = mod_title(&lobby.mod_label(&m.digest));
    if m.settings.is_empty() {
        return title;
    }
    let set: Vec<String> = m
        .settings
        .iter()
        .map(|(k, v)| format!("{k}: {v}"))
        .collect();
    format!("{title} ({})", set.join(", "))
}

fn source_row(lobby: &Lobby, s: Source) -> Element<'static, Msg> {
    let Some((name, mods)) = lobby.source(&s) else {
        return column![].into();
    };
    let picked = lobby.loader().map(|l| &l.picked[..]).unwrap_or_default();
    let place = picked.iter().position(|p| *p == s);
    let facts = match &s {
        Source::Recent(i) => recent_facts(lobby, *i),
        Source::Pack(at) => {
            let by = at.by.map(|k| format!("by {}, ", lobby.person_label(&k)));
            format!("{}{}", by.unwrap_or_default(), names(lobby, mods))
        }
    };
    let label = match place {
        Some(i) => format!("{}. {name}", i + 1),
        None => name,
    };
    let tick = s.clone();
    let mut line = row![
        checkbox(place.is_some())
            .label(label)
            .on_toggle(move |_| act(PackMsg::Tick(tick.clone())))
            .width(Fill),
    ]
    .spacing(GAP * 2.0)
    .align_y(Alignment::Center);
    if let Source::Recent(i) = s {
        line = line
            .push(bookmark(lobby, mods, ModsOf::Recent(i)))
            .push(quiet("Remove").on_press(act(PackMsg::Forget(Some(i)))));
    }
    let mut col = column![line, small(facts)].spacing(4.0);
    if place.is_some() {
        for m in mods.iter().filter(|m| m.bans.is_empty()) {
            col = col.push(version_row(lobby, &s, &m.digest));
        }
    }
    col.into()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct VersionOpt {
    digest: Digest,
    label: String,
}

impl fmt::Display for VersionOpt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label)
    }
}

fn version_row(lobby: &Lobby, s: &Source, d: &Digest) -> Element<'static, Msg> {
    let label = lobby.mod_label(d);
    let chosen = lobby.chosen_version(s, d);
    let options: Vec<VersionOpt> = lobby
        .version_choices(s, d)
        .into_iter()
        .map(|c| {
            let what = match (c.packs, c.latest) {
                (true, true) => " (pack's version, the latest)",
                (true, false) => " (pack's version)",
                (false, true) => " (latest)",
                (false, false) => "",
            };
            let version = if c.version.is_empty() {
                c.digest.short()
            } else {
                c.version
            };
            VersionOpt {
                digest: c.digest,
                label: format!("{version}{what}"),
            }
        })
        .collect();
    let mut line = row![text(label.name.clone()).width(Fill)]
        .spacing(GAP * 2.0)
        .align_y(Alignment::Center);
    if chosen != *d {
        line = line.push(text("not the pack's version").style(text::warning));
    }
    if options.len() > 1 {
        let now = options.iter().find(|o| o.digest == chosen).cloned();
        let (s, d) = (s.clone(), *d);
        let pick = pick_list(options, now, move |o| {
            act(PackMsg::Version(s.clone(), d, o.digest))
        });
        line = line.push(pick.width(280));
    } else {
        line = line.push(small(label.version));
    }
    line.into()
}

/// Mods or packs, over the list of either.
pub(super) fn switch(lobby: &Lobby) -> Element<'static, Msg> {
    let tab = |label, on: bool| {
        quiet(label)
            .style(button::tab(lobby.shows_packs() == on))
            .on_press(act(PackMsg::Show(on)))
    };
    row![tab("Mods", false), tab("Mod packs", true)]
        .spacing(GAP * 3.0)
        .into()
}

/// The packs on the mods page.
pub(super) fn list(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    if let Some(f) = lobby.pack_form() {
        return form(lobby, f, narrow);
    }
    if let Some(r) = lobby.open_pack() {
        return page(lobby, r, narrow);
    }
    let mut col = column![
        strip(switch(lobby), narrow).padding([4.0, 0.0]),
        strip(filter(lobby, narrow), narrow).padding([4.0, 0.0]),
    ];
    let rows = lobby.pack_rows();
    if rows.is_empty() {
        let says = if lobby.is_fetching_packs() {
            "Asking the relays for mod packs…"
        } else if !lobby.pack_search().trim().is_empty() || lobby.pack_filter() != PackFilter::All {
            "No mod pack matches"
        } else if lobby.shows_everyones_mods() {
            "No mod packs found"
        } else {
            "No mod packs by you or people you follow"
        };
        col = col.push(empty(
            says,
            "Press Bookmark next to the mods of a game to make a private one.",
            narrow,
        ));
    }
    let strangers = rows.iter().any(|r| r.strangers > 0);
    for r in rows {
        let line = container(pack_row(lobby, r, narrow)).padding([GAP, 0.0]);
        col = col.push(strip(column![line, theme::faint_rule()], narrow));
    }
    let refresh = (!lobby.is_fetching_packs()).then(|| act(PackMsg::Refresh));
    let show = row![
        checkbox(lobby.shows_everyones_mods())
            .label("Show mod packs from authors you don't follow")
            .on_toggle(|on| super::act(btm_lobby::lobby::mods::ModMsg::Everyone(on))),
        quiet("Refresh").on_press_maybe(refresh),
    ]
    .spacing(GAP * 3.0)
    .align_y(Alignment::Center);
    let end = column![show.wrap()]
        .push(strangers.then(|| text(WARNING).style(text::warning)))
        .spacing(GAP);
    col.push(strip(end, narrow).padding([GAP, 0.0])).into()
}

fn filter(lobby: &Lobby, narrow: bool) -> Element<'_, Msg> {
    let chosen = lobby.pack_filter();
    let tabs = lobby.pack_filters().into_iter().map(|f| {
        let label = match f {
            PackFilter::All => "All",
            PackFilter::Installed => "Installed",
            PackFilter::Mine => "Mine",
            PackFilter::Topic(t) => t.name(),
        };
        quiet(label)
            .style(button::tab(f == chosen))
            .on_press(act(PackMsg::Filter(f)))
            .into()
    });
    let tabs = row(tabs).spacing(GAP * 3.0).wrap();
    let search =
        text_input("Search mod packs", lobby.pack_search()).on_input(|s| act(PackMsg::Search(s)));
    if narrow {
        return column![tabs, search].spacing(GAP).into();
    }
    row![container(tabs).width(Fill), search.width(200)]
        .spacing(GAP * 3.0)
        .align_y(Alignment::Center)
        .into()
}

fn state(r: &PackRow) -> Option<&'static str> {
    match r.state {
        PackState::Private => Some("Private"),
        PackState::Public => Some("Public"),
        PackState::Changed => Some("Changes not published"),
        PackState::Installed => Some("Installed"),
        PackState::Install => None,
    }
}

fn get(r: &PackRow) -> Option<Element<'static, Msg>> {
    let label = match r.state {
        PackState::Install => "Install",
        _ if r.newer => "Update",
        _ => return None,
    };
    let install = act(PackMsg::Install(r.at.clone()));
    Some(quiet(label).on_press(install).into())
}

fn strangers(r: &PackRow) -> Option<Element<'static, Msg>> {
    let says = match r.strangers {
        0 => return None,
        1 => "1 mod isn't from someone you follow".to_string(),
        n => format!("{n} mods aren't from people you follow"),
    };
    Some(text(says).style(text::warning).into())
}

fn title_line(lobby: &Lobby, r: &PackRow, size: f32) -> Element<'static, Msg> {
    let mut name = row![].spacing(GAP).align_y(Alignment::Center);
    if !r.followed && r.author != lobby.me() {
        name = name.push(badge(btm_lobby::lobby::mods::NOT_FOLLOWED, Tone::Alert));
    }
    name = name.push(heading(r.name.clone(), size));
    for t in &r.topics {
        name = name.push(theme::tag(t.name()));
    }
    name.wrap().into()
}

fn pack_row(lobby: &Lobby, r: PackRow, narrow: bool) -> Element<'static, Msg> {
    let by = if r.at.by.is_none() {
        "by you".to_string()
    } else {
        format!("by {}", lobby.person_label(&r.author))
    };
    let about = row![
        text(by),
        text(held(r.count(), r.banned())).style(text::secondary)
    ]
    .push(strangers(&r))
    .push(outdated(&r).map(small))
    .push((!r.description.is_empty()).then(|| description(r.description.clone())))
    .spacing(GAP * 2.0)
    .align_y(Alignment::Center);
    let about: Element<'_, Msg> = if narrow {
        about.wrap().into()
    } else {
        container(about).clip(true).into()
    };
    let open = act(PackMsg::Open(Some(r.at.clone())));
    let info = column![title_line(lobby, &r, theme::NAME), about]
        .spacing(2.0)
        .width(Fill);
    let info = button(info)
        .padding(0)
        .width(Fill)
        .style(button::row)
        .on_press(open.clone());
    let actions = row![]
        .push(state(&r).map(small))
        .push(get(&r))
        .push(quiet("Details").on_press(open))
        .spacing(GAP * 3.0)
        .align_y(Alignment::Center);
    if narrow {
        return column![info, actions].spacing(GAP).into();
    }
    row![info, actions]
        .spacing(GAP * 3.0)
        .align_y(Alignment::Center)
        .into()
}

fn outdated(r: &PackRow) -> Option<String> {
    match r.outdated {
        0 => None,
        1 => Some("1 mod has a newer version".into()),
        n => Some(format!("{n} mods have newer versions")),
    }
}

/// All of one pack, and what the player can do with it.
fn page(lobby: &Lobby, r: PackRow, narrow: bool) -> Element<'static, Msg> {
    let mut about = column![title_line(lobby, &r, theme::TITLE)].spacing(4.0);
    about = about.push(
        row![person_link(
            lobby.person_label(&r.author),
            theme::TEXT,
            r.author
        )]
        .push(state(&r).map(small))
        .push(outdated(&r).map(small))
        .spacing(GAP * 2.0)
        .align_y(Alignment::Center)
        .wrap(),
    );
    if !r.description.is_empty() {
        about = about.push(text(r.description.clone()));
    }
    about = about.push(origin(lobby, &r));
    let mut actions = row![quiet("Back to mod packs").on_press(act(PackMsg::Open(None)))]
        .spacing(GAP * 3.0)
        .align_y(Alignment::Center)
        .push(get(&r));
    let id = r.at.id.clone();
    if r.at.by.is_none() && r.state != PackState::Install {
        let publish = match r.state {
            PackState::Private => "Make public",
            PackState::Changed => "Publish changes",
            _ => "Edit",
        };
        if publish != "Edit" {
            actions = actions.push(quiet("Edit").on_press(act(PackMsg::Edit(id.clone()))));
        }
        actions = actions.push(quiet(publish).on_press(act(PackMsg::Edit(id.clone()))));
        if r.state != PackState::Private {
            let ask = act(PackMsg::Ask(Question::Withdraw(id)));
            actions = actions.push(quiet("Make private").on_press(ask));
        }
    }
    if r.state != PackState::Install {
        actions = actions.push(quiet("Fork").on_press(act(PackMsg::Fork(r.at.clone()))));
        let ask = act(PackMsg::Ask(Question::Delete(r.at.clone())));
        actions = actions.push(quiet("Delete").on_press(ask));
    }
    let asked = match lobby.pack_question() {
        Some(Question::Delete(_) | Question::Withdraw(_)) => question(lobby),
        _ => None,
    };
    let mut mods = column![].spacing(PAD);
    for m in r.mods.iter().filter(|m| m.bans.is_empty()) {
        let label = lobby.mod_label(&m.digest);
        let mut one = column![
            heading(mod_title(&label), theme::SECTION),
            mod_author(lobby, &label)
        ]
        .spacing(4.0);
        for (k, v) in &m.settings {
            one = one.push(small(format!("{k}: {v}")));
        }
        mods = mods.push(one).push(theme::faint_rule());
    }
    let banned: Vec<&str> = r
        .mods
        .iter()
        .flat_map(|m| &m.bans)
        .map(|u| &u[..])
        .collect();
    if !banned.is_empty() {
        mods = mods.push(text(format!("Banned units: {}", banned.join(", "))));
    }
    if r.strangers > 0 {
        mods = mods.push(text(WARNING).style(text::warning));
    }
    let subject = lobby.pack_subject(&r);
    let feedback = subject.as_ref().and_then(|s| comments::feedback(lobby, s));
    let feedback = feedback
        .map(|f| strip(theme::field("Feedback", "", f, narrow), narrow).padding([PAD, 0.0]));
    let said =
        subject.map(|s| strip(comments::section(lobby, s, narrow), narrow).padding([PAD, 0.0]));
    column![
        theme::light(about, narrow),
        strip(asked.unwrap_or_else(|| actions.wrap().into()), narrow).padding([PAD, 0.0]),
        // always there, so that the input of the comments keeps its place and focus
        column![].push(feedback),
        strip(mods, narrow).padding([PAD, 0.0]),
    ]
    .push(forks(lobby, &r, narrow).map(|f| strip(f, narrow).padding([PAD, 0.0])))
    .push(said)
    .into()
}

/// Which pack this one was copied from, by its author's word.
fn origin(lobby: &Lobby, r: &PackRow) -> Option<Element<'static, Msg>> {
    let from = r.forked_from.as_ref()?;
    let by = person_link(lobby.person_label(&from.author), theme::TEXT, from.author);
    let known = lobby.origin_of(r);
    let name: Element<'static, Msg> = match known {
        Some(o) => button(text(o.name))
            .padding(0)
            .style(button::text)
            .on_press(act(PackMsg::Open(Some(o.at))))
            .into(),
        None => text(from.id.clone()).into(),
    };
    let line = row![small("Forked from"), name, small("by"), by]
        .spacing(GAP)
        .align_y(Alignment::Center);
    Some(line.wrap().into())
}

/// The packs copied from this one. A private pack has none that anyone could name.
fn forks(lobby: &Lobby, r: &PackRow, narrow: bool) -> Option<Element<'static, Msg>> {
    if r.state == PackState::Private {
        return None;
    }
    let all = lobby.forks_of(r);
    let mut col = column![heading(format!("Forks ({})", all.len()), theme::SECTION)].spacing(GAP);
    if let Some(why) = lobby.forks_failed() {
        let says = text(format!("Could not look for forks: {why}"));
        col = col.push(selectable(says.style(text::warning)));
    } else if lobby.is_asking_forks() {
        col = col.push(small("Looking for forks…"));
    } else if all.is_empty() {
        col = col.push(small(if lobby.shows_everyones_mods() {
            "Nobody has published one."
        } else {
            "None by you or people you follow."
        }));
    } else {
        col = col.push(small("Their authors say they were copied from this pack."));
    }
    for f in all {
        col = col
            .push(pack_row(lobby, f, narrow))
            .push(theme::faint_rule());
    }
    Some(col.into())
}

fn form<'a>(lobby: &Lobby, f: &'a PackForm, narrow: bool) -> Element<'a, Msg> {
    let input = |label, value: &str, on: fn(String) -> PackMsg| {
        column![
            text(label),
            text_input("", value).on_input(move |v| act(on(v)))
        ]
        .spacing(4.0)
    };
    let full = f.topics.len() == TOPICS_MAX;
    let topics = Topic::ALL.map(|t| {
        let on = f.topics.contains(&t);
        let free = !f.is_publishing && (on || !full);
        checkbox(on)
            .label(t.name())
            .on_toggle_maybe(free.then_some(move |on| act(PackMsg::FormTopic(t, on))))
            .into()
    });
    let public = lobby
        .packs()
        .iter()
        .find(|p| p.by.is_none() && p.id == f.id)
        .is_some_and(|p| p.created_at.is_some());
    let says = if public {
        format!("Publishing updates your mod pack with the id {}.", f.id)
    } else {
        "Publishing makes this a new public mod pack: anyone can see its name, description, tags and mods.".to_string()
    };
    let fork = lobby
        .packs()
        .iter()
        .find(|p| p.by.is_none() && p.id == f.id);
    let fork = fork.and_then(|p| p.forked_from.as_ref()).map(|from| {
        small(format!(
            "It is published as a fork of {} by {}.",
            from.id,
            lobby.person_label(&from.author)
        ))
    });
    let mut col = column![
        input("Name", &f.name, PackMsg::FormName),
        input(
            "Description (optional)",
            &f.description,
            PackMsg::FormDescription
        ),
        column![
            text(format!("Tags (up to {TOPICS_MAX}), so players find it")),
            row(topics).spacing(GAP * 2.0).wrap(),
        ]
        .spacing(4.0),
        column![text(says)].push(fork).spacing(4.0),
    ]
    .spacing(PAD);
    for (d, versions) in &f.picks {
        let mut one = column![text(format!(
            "Several people publish {}. Whose does the pack use?",
            lobby.mod_label(d).name
        ))]
        .spacing(4.0);
        for v in versions {
            let (d, id) = (*d, v.id);
            let mut line = row![
                checkbox(f.picked.get(&d) == Some(&id))
                    .label(lobby.person_label(&v.author))
                    .on_toggle(move |_| act(PackMsg::FormPick(d, id))),
            ]
            .spacing(GAP)
            .align_y(Alignment::Center);
            if !lobby.is_following(&v.author) && v.author != lobby.me() {
                line = line.push(badge(btm_lobby::lobby::mods::NOT_FOLLOWED, Tone::Alert));
            }
            one = one.push(line);
        }
        col = col.push(one);
    }
    strip(col, narrow).padding([PAD, 0.0]).into()
}

pub(super) fn form_header(f: &PackForm, narrow: bool) -> Element<'_, Msg> {
    let free = |m| (!f.is_publishing).then(|| act(m));
    let publish = if f.is_publishing {
        "Publishing…"
    } else {
        "Check and publish"
    };
    let leave = match f.from.filter(|_| f.is_publishing) {
        Some(tab) => {
            let label = if tab == Tab::Room {
                "Back to room"
            } else {
                "Back to your game"
            };
            quiet(label).on_press(Msg::Tab(tab))
        }
        None => quiet("Cancel").on_press_maybe(free(PackMsg::CloseForm)),
    };
    let actions = vec![
        leave.into(),
        quiet("Save").on_press_maybe(free(PackMsg::FormSave)).into(),
        button(publish)
            .on_press_maybe(free(PackMsg::Publish))
            .into(),
    ];
    let title = if f.from.is_some() {
        "Publish mod pack"
    } else {
        "Edit mod pack"
    };
    top(title.into(), actions, narrow)
}
