//! The profile page, and the names that lead to it.

use btm_lobby::lobby::mods::WARNING;
use btm_lobby::lobby::profile::{Loaded, PROFILE_MODS_MAX, Profile, ProfileMsg};
use btm_lobby::lobby::{Connection, Lobby, Msg, short_npub};
use iced::widget::{column, row, text};
use iced::{Alignment, Element, Fill};
use lobby_core::PublicKey;
use lobby_core::client::PEOPLE_MAX;
use lobby_core::identity::npub;

use super::messages::message_button;
use super::{NEVER_OPENED, mod_row, trust_badge};
use crate::theme::{self, GAP, PAD, Tone, badge, button, heading, quiet, small, strip};

fn act(m: ProfileMsg) -> Msg {
    Msg::Profile(m)
}

/// A person's name, which opens the profile of `pk`. It has no box, as a `badge` does.
pub(super) fn person_link(name: String, size: f32, pk: PublicKey) -> Element<'static, Msg> {
    button(text(name).size(size))
        .padding(0)
        .style(button::text)
        .on_press(act(ProfileMsg::Open(pk)))
        .into()
}

/// The same in the display font, for the names a page is about.
pub(super) fn name_link(name: String, size: f32, pk: PublicKey) -> Element<'static, Msg> {
    button(heading(name, size))
        .padding(0)
        .style(button::text)
        .on_press(act(ProfileMsg::Open(pk)))
        .into()
}

fn failed(what: &str, why: &str) -> Element<'static, Msg> {
    row![
        text(format!("Could not read {what}: {why}")).style(text::danger),
        quiet("Try again").on_press(act(ProfileMsg::Reload)),
    ]
    .spacing(GAP)
    .align_y(Alignment::Center)
    .wrap()
    .into()
}

pub(super) fn profile(lobby: &Lobby, p: &Profile, narrow: bool) -> Element<'static, Msg> {
    let pk = p.pubkey;
    let mine = pk == lobby.me();
    let mut name = row![heading(lobby.person_label(&pk), theme::TITLE)]
        .spacing(GAP * 2.0)
        .align_y(Alignment::Center);
    if let Some(t) = lobby.profile_trust(p) {
        name = name.push(trust_badge(t));
    }
    let about = row![
        column![
            name.wrap(),
            if mine {
                text("This is you.").into()
            } else {
                relation(lobby, p)
            },
            small(npub(&pk)).wrapping(text::Wrapping::Glyph),
        ]
        .spacing(4.0)
        .width(Fill),
        quiet("Copy key").on_press(act(ProfileMsg::CopyNpub)),
        button("Back").on_press(act(ProfileMsg::Back)),
    ]
    .spacing(GAP * 3.0)
    .align_y(Alignment::Center);
    let mut col = column![].spacing(GAP * 3.0);

    let mut mods = column![].spacing(PAD);
    match &p.mods {
        Loaded::Asking => mods = mods.push(small("Asking the relays for mods…")),
        Loaded::Failed(e) => mods = mods.push(failed("the mods", e)),
        Loaded::Ready(published) => {
            let (rows, more) = lobby.profile_mods(p, published);
            if rows.is_empty() {
                mods = mods.push(small("The relays asked know of none."));
            }
            let warn = rows.iter().any(|r| !r.label.followed);
            for r in rows {
                mods = mods.push(mod_row(lobby, r, narrow));
            }
            if more {
                mods = mods.push(small(format!("Only {PROFILE_MODS_MAX} are shown.")));
            }
            if warn {
                mods = mods.push(text(WARNING).style(text::warning));
            }
        }
    }
    col = col.push(theme::field("Mods", "", mods, narrow));

    let mut follows = column![].spacing(4.0);
    match &p.follows {
        Loaded::Asking => follows = follows.push(small("Asking the relays for the follow list…")),
        Loaded::Failed(e) => follows = follows.push(failed("the follow list", e)),
        Loaded::Ready(f) => {
            if f.people.keys.is_empty() {
                follows = follows.push(small("Nobody, as far as the relays asked know."));
            }
            for pk in &f.people.keys {
                follows = follows.push(person(lobby, *pk));
            }
            if f.people.more {
                follows = follows.push(small(format!(
                    "Only the first {PEOPLE_MAX} of a longer list are shown."
                )));
            }
        }
    }
    col = col.push(theme::field("Follows", "", follows, narrow));

    let mut followers = column![small(
        "The followers the relays asked know of. There can be others."
    ),]
    .spacing(4.0);
    match &p.followers {
        Loaded::Asking => followers = followers.push(small("Asking the relays for followers…")),
        Loaded::Failed(e) => followers = followers.push(failed("the followers", e)),
        Loaded::Ready(list) => {
            let keys = lobby.profile_followers(p, list);
            if keys.is_empty() {
                followers = followers.push(small("Nobody they know of."));
            }
            for pk in keys {
                followers = followers.push(person(lobby, pk));
            }
            if list.more {
                followers = followers.push(small(format!(
                    "At most {PEOPLE_MAX} are asked for, so some may be missing."
                )));
            }
        }
    }
    col = col.push(theme::field("Followed by", "", followers, narrow));
    column![
        theme::light(about, narrow),
        strip(col, narrow).padding([GAP * 2.0, 0.0]),
    ]
    .into()
}

fn relation(lobby: &Lobby, p: &Profile) -> Element<'static, Msg> {
    let pk = p.pubkey;
    if lobby.is_blocked(&pk) {
        return row![
            quiet("Unblock").on_press(Msg::Unblock(pk)),
            text("You blocked them."),
        ]
        .spacing(GAP)
        .align_y(Alignment::Center)
        .wrap()
        .into();
    }
    let following = lobby.is_following(&pk);
    let mine = if following {
        "You follow them."
    } else {
        "You don't follow them."
    };
    let theirs = match (lobby.profile_follows_me(p), &p.follows) {
        (Some(true), _) => "They follow you.",
        (Some(false), _) => "They don't follow you, as far as the relays asked know.",
        (None, Loaded::Failed(_)) => "Could not check whether they follow you.",
        (None, _) => "Checking whether they follow you…",
    };
    let online = matches!(lobby.connection(), Connection::Online(_));
    let action = if following {
        quiet("Unfollow").on_press_maybe(online.then_some(Msg::Unfollow(pk)))
    } else {
        button("Follow").on_press_maybe(online.then_some(Msg::FollowBack(pk)))
    };
    let block = quiet("Block").on_press(Msg::Block(pk));
    let never = lobby.never_opened(&pk).then(|| text(NEVER_OPENED));
    row![action, message_button(pk), block, text(mine), text(theirs)]
        .push(never)
        .spacing(GAP)
        .align_y(Alignment::Center)
        .wrap()
        .into()
}

fn person(lobby: &Lobby, pk: PublicKey) -> Element<'static, Msg> {
    let named = pk == lobby.me() || lobby.profile_name(&pk).is_some();
    let mut line = row![person_link(lobby.person_label(&pk), 14.0, pk)]
        .spacing(GAP)
        .align_y(Alignment::Center);
    if named {
        line = line.push(text(short_npub(&pk)).style(text::secondary));
    }
    if pk == lobby.me() {
        line = line.push(badge("you", Tone::Good));
    } else if let Some(t) = lobby.trust(&pk) {
        line = line.push(trust_badge(t));
    }
    line.wrap().into()
}
