//! What the players have published: all but the rooms, and what they write to `--me`.

use std::collections::HashMap;

use lobby_core::comments::{CommentVote, ModComment};
use lobby_core::marks::{ModKey, ModMark, Subject, Vote};
use lobby_core::mods::{Topic, listing_withdrawal};
use lobby_core::packs::{PackContent, PackKey, withdrawal};
use lobby_core::{EventId, users};
use nostr_sdk::prelude::{Event, EventBuilder, FinalizeEvent, Kind, Tag, Timestamp};
use serde_json::json;

use crate::Res;
use crate::mods::{MODS, named};
use crate::people::{DAY, HOUR, MINUTE, PEOPLE};

/// The same events for the same `filled`, the time the relay was first filled. The first is the
/// one that time is read from. `server` has the mods' files.
pub fn events(filled: u64, server: &str) -> Res<Vec<Event>> {
    let mut out = Vec::new();
    for person in &PEOPLE {
        out.push(users::to_event(&person.keys(), Timestamp::from(filled))?);
    }
    people(filled, &mut out)?;
    let versions = mods(filled, server, &mut out)?;
    packs(filled, &versions, &mut out)?;
    marks(filled, &mut out)?;
    comments(filled, &mut out)?;
    Ok(out)
}

fn people(filled: u64, out: &mut Vec<Event>) -> Res<()> {
    for person in &PEOPLE {
        let sign = |b: EventBuilder| {
            b.custom_created_at(Timestamp::from(filled - 30 * DAY))
                .finalize(&person.keys())
        };
        if let Some(name) = person.name {
            let profile = json!({"name": name}).to_string();
            out.push(sign(EventBuilder::new(Kind::Metadata, profile))?);
        }
        let follows = person
            .follows
            .iter()
            .map(|i| Tag::public_key(PEOPLE[*i].key()));
        out.push(sign(
            EventBuilder::new(Kind::ContactList, "").tags(follows),
        )?);
    }
    Ok(())
}

/// Gives the event of each mod's latest version, by the mod's id.
fn mods(filled: u64, server: &str, out: &mut Vec<Event>) -> Res<HashMap<&'static str, EventId>> {
    let mut latest = HashMap::new();
    for (i, m) in MODS.iter().enumerate() {
        let keys = PEOPLE[m.author].keys();
        let newest = filled - (i as u64 + 1) * 7 * HOUR;
        for (age, version) in m.versions.iter().rev().enumerate() {
            let at = Timestamp::from(newest - age as u64 * 5 * DAY);
            let (event, listing) = m.draft(version, server)?.to_events(&keys, at, at)?;
            if age == 0 {
                latest.insert(m.id, event.id);
                out.push(if m.listed {
                    listing
                } else {
                    listing_withdrawal(m.id, &keys, at)?
                });
            }
            out.push(event);
        }
    }
    Ok(latest)
}

const BIG_BATTLES: &str = "big-battles";

fn packs(filled: u64, versions: &HashMap<&'static str, EventId>, out: &mut Vec<Event>) -> Res<()> {
    let holding = |name: &str, description: &str, topics: &[Topic], ids: &[&str]| PackContent {
        name: name.into(),
        description: description.into(),
        topics: topics.to_vec(),
        mods: ids.iter().map(|id| named(id).in_room()).collect(),
        versions: ids.iter().map(|id| versions[id]).collect(),
        forked_from: None,
    };
    let [ann, _, cleo, dmitri, esra, ..] = &PEOPLE;
    let original = holding(
        "Big battles",
        "More units that last longer, for an evening with friends.",
        &[Topic::Gameplay, Topic::Units],
        &["large-armies", "thick-armour", "match-clock"],
    );
    let fork = PackContent {
        forked_from: Some(PackKey {
            author: ann.key(),
            id: BIG_BATTLES.into(),
        }),
        ..holding(
            "Bigger battles",
            "Ann's pack with more to spend.",
            &[Topic::Gameplay],
            &["large-armies", "thick-armour", "match-clock", "rich-seams"],
        )
    };
    let duel = holding("Duel night", "", &[], &["quick-reload", "poor-seams"]);
    let at = |days: u64| Timestamp::from(filled - days * DAY);
    out.push(original.to_event(BIG_BATTLES, &ann.keys(), at(3))?);
    out.push(fork.to_event("bigger-battles", &dmitri.keys(), at(1))?);
    out.push(duel.to_event("duel-night", &cleo.keys(), at(2))?);
    out.push(withdrawal("secret-plans", &esra.keys(), at(1))?);
    Ok(())
}

fn of_mod(id: &str) -> Subject {
    let m = named(id);
    let author = PEOPLE[m.author].key();
    ModKey {
        author,
        id: id.into(),
    }
    .into()
}

fn big_battles() -> Subject {
    PackKey {
        author: PEOPLE[0].key(),
        id: BIG_BATTLES.into(),
    }
    .into()
}

fn marks(filled: u64, out: &mut Vec<Event>) -> Res<()> {
    // downloads, and of those players the thumbs up and down
    let on_mods = [
        ("thick-armour", 9, 6, 1),
        ("large-armies", 7, 4, 0),
        ("match-clock", 5, 5, 0),
        ("quick-reload", 4, 1, 1),
        ("huge-armies", 4, 0, 3),
        ("rich-seams", 2, 0, 0),
        ("sitting-ducks", 1, 1, 0),
    ];
    let on_mods = on_mods.map(|(id, downloads, up, down)| (of_mod(id), true, downloads, up, down));
    let on_pack = (big_battles(), false, 4, 3, 1);
    for (of, downloaded, players, up, down) in on_mods.into_iter().chain([on_pack]) {
        let others = PEOPLE.iter().filter(|p| p.key() != of.author);
        for (i, person) in others.take(players).enumerate() {
            let mark = ModMark {
                by: person.key(),
                of: of.clone(),
                created_at: filled - (i as u64 + 1) * HOUR,
                downloaded,
                vote: if i < up {
                    Some(Vote::Up)
                } else if i < up + down {
                    Some(Vote::Down)
                } else {
                    None
                },
            };
            out.push(mark.to_event(&person.keys())?);
        }
    }
    Ok(())
}

/// Who says what, and in answer to which of the ones before it.
type Said = (usize, Option<usize>, &'static str);

const ON_THICK_ARMOUR: &[Said] = &[
    (
        1,
        None,
        "Battles finally last long enough to bring up reinforcements.",
    ),
    (2, None, "Does this work together with Quick reload?"),
    (0, Some(1), "Yes, they change different things."),
    (2, Some(2), "Thanks! We'll try both tonight."),
    (
        8,
        None,
        "I have played with this for a week now, on small maps and on large ones, with two players and with eight, and I keep coming back to the same thought: the early game is slower, which I like, but the late game is slower too, which I like less. A setting that lowers the armour as the match goes on would make it perfect.",
    ),
    (9, None, "too slow for me"),
    (5, Some(5), "Set the level to 3, then it is quick again."),
];

const ON_BIG_BATTLES: &[Said] = &[
    (3, None, "Forked it with Rich seams added."),
    (0, Some(0), "Nice, I'll try that one."),
];

/// The players who vote on a comment on Thick armour, by its place there.
const VOTES: &[(usize, &[usize], Vote)] = &[
    (0, &[0, 2, 3, 4], Vote::Up),
    (2, &[1, 2], Vote::Up),
    (5, &[0, 1, 3], Vote::Down),
    (5, &[7], Vote::Up),
];

fn comments(filled: u64, out: &mut Vec<Event>) -> Res<()> {
    let on_mod = say(&of_mod("thick-armour"), ON_THICK_ARMOUR, filled, out)?;
    say(&big_battles(), ON_BIG_BATTLES, filled, out)?;
    for (on, players, vote) in VOTES {
        for person in players.iter().map(|i| &PEOPLE[*i]) {
            let vote = CommentVote {
                by: person.key(),
                on: on_mod[*on].id,
                created_at: filled - 5 * MINUTE,
                vote: Some(*vote),
            };
            out.push(vote.to_event(&person.keys())?);
        }
    }
    Ok(())
}

fn say(of: &Subject, lines: &[Said], filled: u64, out: &mut Vec<Event>) -> Res<Vec<ModComment>> {
    let mut said: Vec<ModComment> = Vec::new();
    for (i, (by, to, text)) in lines.iter().enumerate() {
        let at = Timestamp::from(filled - (lines.len() - i) as u64 * 3 * HOUR);
        let parent = to.map(|n| &said[n]);
        let event = ModComment::to_event(of, parent, text, &PEOPLE[*by].keys(), at)?;
        said.push(ModComment::from_event(&event).ok_or("not a comment")?);
        out.push(event);
    }
    Ok(said)
}
