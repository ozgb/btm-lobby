//! What guests suggest to the host: maps and mods (docs/DESIGN.md 2.4).

use lobby_core::PublicKey;
use lobby_core::protocol::Suggestion;

use super::mods::{ModLabel, ModRow};
use super::{Effect, HostPhase, Lobby, Page, Session, send};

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
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestionRow {
    /// The guests who want it, the first to say so first.
    pub by: Vec<PublicKey>,
    pub what: Suggestion,
    pub item: SuggestedItem,
}

impl Lobby {
    /// Whether this player is a guest whose host takes suggestions now.
    pub fn can_suggest(&self) -> bool {
        matches!(&self.session, Session::Guest(g) if g.view.can_suggest())
    }

    /// What the host is asked to play, oldest first. Only where the download prompt can open,
    /// and not over a page that the host is choosing something on.
    pub fn suggestion_rows(&self) -> Vec<SuggestionRow> {
        let Session::Host(h) = &self.session else {
            return Vec::new();
        };
        let Some(room) = h.room.as_ref().filter(|_| h.phase == HostPhase::Open) else {
            return Vec::new();
        };
        let is_free = matches!(self.page_below(), Page::Room | Page::Mods)
            && self.map_picker().is_none()
            && self.color_picker().is_none()
            && self.ban_picker().is_none()
            && self.loader().is_none()
            && self.mod_prompt().is_none();
        if !is_free {
            return Vec::new();
        }
        let rows = room.suggestions().iter().map(|s| SuggestionRow {
            by: s.by.clone(),
            what: s.what.clone(),
            item: match &s.what {
                Suggestion::Map(name) => SuggestedItem::Map {
                    name: self
                        .map_info(name)
                        .map_or_else(|| name.clone(), |m| m.name.clone()),
                    problem: self.suggested_map_problem(name),
                },
                Suggestion::Mod(d) => SuggestedItem::Mod {
                    label: self.mod_label(d),
                    replaces: self.version_in_game(d),
                },
            },
        });
        rows.collect()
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
            .map(|d| self.mod_label(d))
            .filter(|l| l.author.is_some())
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
                    room.dismiss_suggestion(&what);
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
                (self.mod_label(d).name, mods.any(|m| m.digest == *d))
            }
        };
        let Session::Guest(g) = &self.session else {
            return Vec::new();
        };
        if is_played {
            return self.fail(&format!("The room already has {name}."));
        }
        let Some(out) = g.view.suggest(what) else {
            return Vec::new();
        };
        self.notice = Some(format!("You suggested {name} to the host."));
        send(vec![out])
    }

    /// The room takes a suggestion off its list once it plays it, so one whose download is
    /// cancelled stays there.
    fn accept_suggestion(&mut self, what: &Suggestion) -> Vec<Effect> {
        let mut rows = self.suggestion_rows().into_iter();
        let Some(row) = rows.find(|r| r.what == *what) else {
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
