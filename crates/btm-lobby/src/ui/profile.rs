//! The profile page, and the names that lead to it.

use btm_lobby::lobby::mods::WARNING;
use btm_lobby::lobby::profile::{Loaded, PROFILE_MODS_MAX, Profile, ProfileMsg};
use btm_lobby::lobby::{Connection, Lobby, Msg, short_npub};
use iced::widget::{column, row, text};
use iced::{Alignment, Element, Fill};
use lobby_core::PublicKey;
use lobby_core::client::PEOPLE_MAX;
use lobby_core::identity::npub;

use super::{mod_row, trust_badge};
use crate::theme::{GAP, Tone, badge, button, group, section, title};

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

fn small(t: impl text::IntoFragment<'static>) -> Element<'static, Msg> {
    text(t).size(13).style(text::secondary).into()
}

fn failed(what: &str, why: &str) -> Element<'static, Msg> {
    row![
        text(format!("Could not read {what}: {why}"))
            .size(13)
            .style(text::danger),
        button(text("Try again").size(13))
            .style(button::secondary)
            .on_press(act(ProfileMsg::Reload)),
    ]
    .spacing(GAP)
    .align_y(Alignment::Center)
    .wrap()
    .into()
}

pub(super) fn profile(lobby: &Lobby, p: &Profile) -> Element<'static, Msg> {
    let pk = p.pubkey;
    let mine = pk == lobby.me();
    let mut name = row![title(lobby.person_label(&pk))]
        .spacing(GAP)
        .align_y(Alignment::Center);
    if let Some(t) = lobby.profile_trust(p) {
        name = name.push(trust_badge(t));
    }
    let about = column![
        name.wrap(),
        row![
            text(npub(&pk))
                .size(13)
                .wrapping(text::Wrapping::Glyph)
                .width(Fill),
            button("Copy")
                .style(button::secondary)
                .on_press(act(ProfileMsg::CopyNpub)),
        ]
        .spacing(GAP)
        .align_y(Alignment::Center),
        if mine {
            text("This is you.").into()
        } else {
            relation(lobby, p)
        },
    ]
    .spacing(GAP);
    let mut col = column![
        button("Back")
            .style(button::secondary)
            .on_press(act(ProfileMsg::Back)),
        group(about),
    ]
    .spacing(GAP * 2.0);

    let mut mods = column![section("Published mods")].spacing(GAP);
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
                mods = mods.push(mod_row(lobby, r));
            }
            if more {
                mods = mods.push(small(format!("Only {PROFILE_MODS_MAX} are shown.")));
            }
            if warn {
                mods = mods.push(text(WARNING).size(13).style(text::warning));
            }
        }
    }
    col = col.push(group(mods));

    let mut follows = column![section("Follows")].spacing(4.0);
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
    col = col.push(group(follows));

    let mut followers = column![
        section("Followed by"),
        small("The followers the relays asked know of. There can be others."),
    ]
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
    col.push(group(followers)).into()
}

fn relation(lobby: &Lobby, p: &Profile) -> Element<'static, Msg> {
    let pk = p.pubkey;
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
        button("Unfollow")
            .style(button::secondary)
            .on_press_maybe(online.then_some(Msg::Unfollow(pk)))
    } else {
        button("Follow").on_press_maybe(online.then_some(Msg::FollowBack(pk)))
    };
    row![action, text(mine).size(14), text(theirs).size(14)]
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
        line = line.push(text(short_npub(&pk)).size(12).style(text::secondary));
    }
    if pk == lobby.me() {
        line = line.push(badge("you", Tone::Good));
    } else if let Some(t) = lobby.trust(&pk) {
        line = line.push(trust_badge(t));
    }
    line.wrap().into()
}
