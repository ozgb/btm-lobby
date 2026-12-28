//! What guests suggest to the host: maps and mods (docs/DESIGN.md 2.4).

use lobby_core::protocol::Suggestion;
use lobby_core::room::ChatLine;

use super::mods::{ModLabel, ModRow};
use super::{Effect, Lobby, Session, send};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SuggestionMsg {
    /// Sends a suggestion to the host.
    Make(Suggestion),
    /// Plays what a guest suggested, after the download prompt for a mod that isn't installed.
    Accept(Suggestion),
    Dismiss(Suggestion),
}

/// What a suggestion is of, as the host's own files and the relays have it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SuggestedItem {
    Map {
        name: String,
        /// Why the host can't choose it.
        problem: Option<String>,
    },
    Mod {
        label: ModLabel,
        /// The version of it in the room, which it would take the place of.
        replaces: Option<ModLabel>,
        /// The host has to download it first, which accepting it asks about.
        is_missing: bool,
    },
}

/// A suggestion in the room's chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestionRow {
    pub what: Suggestion,
    pub item: SuggestedItem,
    /// This player is the host, and has neither accepted nor dismissed it.
    pub is_waiting: bool,
    /// What the host did with it, once it did.
    pub accepted: Option<bool>,
}

impl Lobby {
    /// Whether this player is a guest whose host takes suggestions now.
    pub fn can_suggest(&self) -> bool {
        matches!(&self.session, Session::Guest(g) if g.view.can_suggest())
    }

    /// The suggestion in a line of the chat, when it is one.
    pub fn suggestion_row(&self, line: &ChatLine) -> Option<SuggestionRow> {
        let what = line.suggests.clone()?;
        let is_waiting = match &self.session {
            Session::Host(h) => h.room.as_ref().is_some_and(|r| r.is_waiting(line)),
            _ => false,
        };
        let item = match &what {
            Suggestion::Map(name) => SuggestedItem::Map {
                name: self
                    .map_info(name)
                    .map_or_else(|| name.clone(), |m| m.name.clone()),
                problem: is_waiting
                    .then(|| self.suggested_map_problem(name))
                    .flatten(),
            },
            Suggestion::Mod(d) => SuggestedItem::Mod {
                label: self.mod_label(d),
                replaces: is_waiting.then(|| self.version_in_game(d)).flatten(),
                is_missing: is_waiting && self.installed_mod(d).is_none(),
            },
        };
        Some(SuggestionRow {
            what,
            item,
            is_waiting,
            accepted: line.accepted,
        })
    }

    /// The versions a guest can suggest of a mod in the list: those that are published, as the host
    /// could download no other, and not in the room.
    pub fn versions_to_suggest(&self, r: &ModRow) -> Vec<ModLabel> {
        if !self.can_suggest() {
            return Vec::new();
        }
        let copies = if r.copies.is_empty() {
            std::slice::from_ref(&r.label.digest)
        } else {
            &r.copies
        };
        let mods = self.room_mods().unwrap_or_default();
        copies
            .iter()
            .filter(|d| !mods.iter().any(|m| m.digest == **d))
            // a row of a profile or of an update knows its author where `mod_label` may not
            .map(|d| match *d == r.label.digest {
                true => r.label.clone(),
                false => self.mod_label(d),
            })
            .filter(|l| l.author.is_some() || self.known_versions().any(|v| v.digest == l.digest))
            .collect()
    }

    fn suggested_map_problem(&self, name: &str) -> Option<String> {
        let unusable = self.map_info(name).and_then(|m| m.room_problem());
        if unusable.is_some() {
            return unusable.map(str::to_string);
        }
        let why = self.map_problem(name)?;
        let is_missing = !self.is_reading_mod_maps() && !self.mods_leave_no_maps();
        Some(if is_missing {
            format!("Neither your game nor the room's mods have {name}.")
        } else {
            why
        })
    }

    pub(super) fn update_suggestions(&mut self, msg: SuggestionMsg) -> Vec<Effect> {
        match msg {
            SuggestionMsg::Make(what) => self.suggest(what),
            SuggestionMsg::Accept(what) => self.accept_suggestion(&what),
            SuggestionMsg::Dismiss(what) => {
                // not `with_room`, which would undo what the host is typing as the map
                if let Session::Host(h) = &mut self.session
                    && let Some(room) = &mut h.room
                {
                    return send(room.dismiss_suggestion(&what));
                }
                Vec::new()
            }
        }
    }

    pub(super) fn suggest(&mut self, what: Suggestion) -> Vec<Effect> {
        let (name, is_played) = match &what {
            Suggestion::Map(m) => (m.clone(), m.eq_ignore_ascii_case(self.room_map())),
            Suggestion::Mod(d) => {
                let mut mods = self.room_mods().unwrap_or_default().iter();
                let label = self.mod_label(d);
                let mut known = self.known_versions();
                let name = match known.find(|v| v.digest == *d) {
                    Some(v) if label.author.is_none() && self.installed_mod(d).is_none() => {
                        v.shown_name()
                    }
                    _ => label.name,
                };
                (name, mods.any(|m| m.digest == *d))
            }
        };
        // so that the chat can name it
        let find = match &what {
            Suggestion::Mod(d) => self.find([*d]),
            Suggestion::Map(_) => None,
        };
        if is_played {
            return self.fail(&format!("The room already has {name}."));
        }
        let Session::Guest(g) = &mut self.session else {
            return Vec::new();
        };
        if g.view.is_dismissed(&what) {
            return self.fail(&format!("The host has dismissed {name}."));
        }
        let Some(out) = g.view.suggest(what) else {
            return Vec::new();
        };
        self.notice = Some(format!("You suggested {name} to the host."));
        let mut fx = send(vec![out]);
        fx.extend(find);
        fx
    }

    /// The room takes a suggestion off its list once it plays it, so one whose download is
    /// cancelled stays there.
    fn accept_suggestion(&mut self, what: &Suggestion) -> Vec<Effect> {
        let lines = self.chat();
        let mut rows = lines.iter().filter_map(|l| self.suggestion_row(l));
        let Some(row) = rows.find(|r| r.is_waiting && r.what == *what) else {
            return Vec::new();
        };
        match row.item {
            SuggestedItem::Map {
                problem: Some(why), ..
            } => self.fail(&why),
            SuggestedItem::Map { name, .. } => self.with_room(|r| r.set_map(&name)),
            SuggestedItem::Mod { label, .. } => self.choose(label.digest, label.author),
        }
    }
}
