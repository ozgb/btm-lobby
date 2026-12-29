//! Which AI plays a computer's seat: btm's own, or one that a mod of the room offers
//! (docs/DESIGN.md 7.15).

use std::collections::HashMap;
use std::fmt;

use lobby_core::mods::{Digest, RoomMod};
use lobby_core::protocol::{Difficulty, MatchOptions, Rgb, SeatComputer, SeatKind, Sight};
use lobby_core::room::SeatChange;
use lobby_core::text::clean_text;

use super::{Effect, HostPhase, Lobby, Session};
use crate::manifest::{Manifest, SettingKind};

/// btm's own AI, without and with a mod that changes it.
const OWN_LABELS: [&str; 2] = ["Computer", "Computer (mod)"];
/// The mod's name, its version, its digest.
const MOST_DETAILS: u8 = 3;
/// The longest match text btm takes for a match between people, in bytes.
const MATCH_TEXT_MAX: usize = 4096;

/// btm's line of the match text for an AI. The player's number, 0 to 9, isn't known before the
/// start, but always has one digit.
fn computer_line(place: usize, name: &str) -> String {
    format!("player0.computer {place} {name}\n")
}

/// btm's lines of the match text for the options that aren't its defaults, with this many players.
/// It always writes the start positions, which are left out here.
fn option_lines(o: &MatchOptions, players: usize) -> String {
    let usual = MatchOptions::default();
    let mut lines = String::new();
    if o.mapped {
        lines += "mapping 0\n";
    }
    lines += match o.sight {
        Sight::True => "",
        Sight::Circular => "los_type 0\n",
        Sight::Permanent => "line_of_sight 0\n",
    };
    if o.difficulty != Difficulty::default() {
        lines += "difficulty 0\n";
    }
    for (key, n, usual) in [
        ("metal", o.metal, usual.metal),
        ("energy", o.energy, usual.energy),
    ] {
        if n != usual {
            lines += &format!("player0.{key} {n}\n").repeat(players);
        }
    }
    lines
}

/// btm's lines of the match text for a set of mods (its spec 4.8), with zeros for the set's
/// digest, which only btm knows.
fn mod_lines<'a>(mods: impl Iterator<Item = (&'a RoomMod, &'a Manifest)>) -> String {
    let (mut lines, mut settings) = (String::new(), String::new());
    for (i, (m, manifest)) in mods.enumerate() {
        lines += &format!("mod {}\n", m.digest);
        for s in &manifest.settings {
            let Some(value) = m.settings.get(&s.name) else {
                continue;
            };
            let value = match (&s.kind, value.parse::<i32>()) {
                (SettingKind::Int { .. }, Ok(n)) => n.to_string(),
                _ => value.clone(),
            };
            if value != s.kind.default_text() {
                settings += &format!("mod_setting {} {} {value}\n", i + 1, s.name);
            }
        }
    }
    format!("{lines}{settings}mod_set {}\n", "0".repeat(64))
}

/// An AI to choose for a computer's seat, and how it is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputerChoice {
    /// `None` is btm's own.
    pub computer: Option<SeatComputer>,
    pub label: String,
}

impl fmt::Display for ComputerChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label)
    }
}

impl Lobby {
    /// The AIs of the room's mods, in load order, with their titles. Only a mod's manifest names
    /// them, so those of a mod that isn't installed are left out.
    fn offered_computers(&self) -> Vec<(SeatComputer, String)> {
        let mods = self.room_mods().unwrap_or_default().iter();
        let installed = mods.filter_map(|m| self.installed_mod(&m.digest));
        installed
            .flat_map(|m| {
                m.manifest.computers.iter().map(|c| {
                    let computer = SeatComputer {
                        digest: m.digest,
                        name: c.name.clone(),
                    };
                    let title = clean_text(&c.title, 64);
                    let title = if title.is_empty() {
                        c.name.clone()
                    } else {
                        title
                    };
                    (computer, title)
                })
            })
            .collect()
    }

    /// How a computer's seat is shown.
    pub(super) fn computer_label(&self, computer: Option<&SeatComputer>) -> String {
        let Some(computer) = computer else {
            return self.own_label().into();
        };
        let mut labels = self.computer_labels().into_iter();
        let label = labels.find(|(c, _)| c == computer).map(|(_, l)| l);
        label.unwrap_or_else(|| computer.name.clone())
    }

    fn own_label(&self) -> &'static str {
        if self.has_modded_computers() {
            OWN_LABELS[1]
        } else {
            OWN_LABELS[0]
        }
    }

    /// The offered AIs, then those of seats whose mod isn't installed, each with a label that no
    /// other has.
    fn computer_labels(&self) -> Vec<(SeatComputer, String)> {
        let mut all = self.offered_computers();
        for c in self.seats().iter().filter_map(|s| s.computer.as_ref()) {
            if !all.iter().any(|(o, _)| o == c) {
                all.push((c.clone(), c.name.clone()));
            }
        }
        // a title can be made to look like the longer label of another AI, so all are compared
        // again after each change
        let mut details = vec![0; all.len()];
        loop {
            let labels: Vec<String> = all
                .iter()
                .zip(&details)
                .map(|((c, title), n)| self.detailed_label(c, title, *n))
                .collect();
            let mut uses: HashMap<String, usize> =
                OWN_LABELS.map(|l| (l.to_ascii_lowercase(), 1)).into();
            for l in &labels {
                *uses.entry(l.to_ascii_lowercase()).or_default() += 1;
            }
            let mut is_done = true;
            for (n, l) in details.iter_mut().zip(&labels) {
                if *n < MOST_DETAILS && uses[&l.to_ascii_lowercase()] > 1 {
                    *n += 1;
                    is_done = false;
                }
            }
            if is_done {
                return all.into_iter().map(|(c, _)| c).zip(labels).collect();
            }
        }
    }

    fn detailed_label(&self, c: &SeatComputer, title: &str, details: u8) -> String {
        if details == 0 {
            return title.into();
        }
        let of = self.mod_label(&c.digest);
        let mut words = vec![of.name];
        if details > 1 && !of.version.is_empty() {
            words.push(of.version);
        }
        if details == MOST_DETAILS {
            // first, as the host's list cuts off the end of a long label
            words.insert(0, c.digest.short());
        }
        format!("{title} ({}: {})", words.join(" "), c.name)
    }

    /// The AIs the host can choose from for a computer's seat; none when there is only btm's own.
    pub fn computer_choices(&self) -> Vec<ComputerChoice> {
        let Session::Host(h) = &self.session else {
            return Vec::new();
        };
        let takes = self.mod_support().is_some_and(|btm| btm.takes_computers());
        let offered = self.offered_computers().len();
        if h.phase != HostPhase::Open || !takes || offered == 0 {
            return Vec::new();
        }
        let own = ComputerChoice {
            computer: None,
            label: self.own_label().into(),
        };
        let of_mods = self.computer_labels().into_iter().take(offered);
        std::iter::once(own)
            .chain(of_mods.map(|(c, label)| ComputerChoice {
                computer: Some(c),
                label,
            }))
            .collect()
    }

    /// Why btm would find the match text too long with the AIs of the seats and the match options,
    /// which its check of the mods alone doesn't see. The rest of the text isn't counted.
    pub(super) fn match_text_problem(&self) -> Option<String> {
        let mods = self.room_mods()?;
        let chosen = self.seats().iter().filter_map(|s| s.computer.as_ref());
        let computers: usize = chosen
            .filter_map(|c| {
                let at = mods.iter().position(|m| m.digest == c.digest)?;
                Some(computer_line(at + 1, &c.name).len())
            })
            .sum();
        let seats = self.seats().iter();
        let players = seats.filter(|s| s.kind != SeatKind::Open).count();
        let options = option_lines(&self.room_options(), players).len();
        if mods.is_empty() || computers + options == 0 {
            return None;
        }
        let installed = mods.iter().filter_map(|m| {
            let i = self.installed_mod(&m.digest)?;
            Some((m, &*i.manifest))
        });
        let bytes = mod_lines(installed).len() + computers + options;
        (bytes > MATCH_TEXT_MAX).then(|| {
            let less = match computers {
                0 => "set the match options back to the usual ones",
                _ => "give a computer player btm's own AI",
            };
            format!(
                "btm would refuse this match: the mods, their settings, the match options and the \
                 AIs of the computer players are too many for a match between people. Remove a \
                 mod, or {less}."
            )
        })
    }

    pub(super) fn set_computer(&mut self, slot: u8, computer: Option<SeatComputer>) -> Vec<Effect> {
        if !self
            .computer_choices()
            .iter()
            .any(|c| c.computer == computer)
        {
            return Vec::new();
        }
        let before = self.computer_colors();
        let mut fx = self.with_room(|r| r.set_computer(slot, computer));
        fx.extend(self.recolor_computers(&before));
        fx
    }

    /// The colour that the AI of each seat comes with.
    pub(super) fn computer_colors(&self) -> Vec<Option<Rgb>> {
        let of = |c: &SeatComputer| {
            let all = &self.installed_mod(&c.digest)?.manifest.computers;
            all.iter().find(|o| o.name == c.name)?.color
        };
        let seats = self.seats().iter();
        seats.map(|s| s.computer.as_ref().and_then(of)).collect()
    }

    /// Gives the seats whose AI is now one with another colour that colour, where nobody else has
    /// it, and takes the colour of the AI before off the others.
    pub(super) fn recolor_computers(&mut self, before: &[Option<Rgb>]) -> Vec<Effect> {
        let mut fx = Vec::new();
        for (i, (was, now)) in before.iter().zip(self.computer_colors()).enumerate() {
            let Some(seat) = self.seats().get(i).filter(|_| *was != now) else {
                continue;
            };
            let free =
                now.filter(|c| self.takes_own_colors() && self.rgb_holder(seat.slot, *c).is_none());
            let change = match free {
                Some(rgb) => self.color_change(rgb),
                None if seat.rgb.is_some() && seat.rgb == *was => SeatChange {
                    color: Some(seat.color),
                    ..SeatChange::default()
                },
                None => continue,
            };
            let slot = seat.slot;
            fx.extend(self.with_room(|r| r.change_seat(slot, change)));
        }
        fx
    }

    /// For the AIs of seats whose mod isn't in `mods`, the version of it that is there and has an
    /// AI of the same name.
    pub(super) fn newer_computers(&self, mods: &[RoomMod]) -> HashMap<SeatComputer, Digest> {
        let chosen = self.seats().iter().filter_map(|s| s.computer.as_ref());
        chosen
            .filter(|c| !mods.iter().any(|m| m.digest == c.digest))
            .filter_map(|c| {
                let versions = self.with_versions(&c.digest);
                let has_it = |m: &&RoomMod| {
                    versions.contains(&m.digest)
                        && self
                            .installed_mod(&m.digest)
                            .is_some_and(|i| i.manifest.computers.iter().any(|o| o.name == c.name))
                };
                let new = mods.iter().find(has_it)?;
                Some((c.clone(), new.digest))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::read_checked;

    #[test]
    fn the_lines_of_the_match_text_are_btms() {
        let json = r#"{"format": 1, "name": "A", "version": "1", "parts": [], "settings": [
            {"name": "n", "type": "int", "default": 3, "min": -5, "max": 10},
            {"name": "same", "type": "int", "default": 3, "min": 0, "max": 10},
            {"name": "on", "type": "bool", "default": true},
            {"name": "mode", "type": "choice", "default": "a", "choices": ["a", "b c"]}]}"#;
        let manifest = read_checked(json.as_bytes()).unwrap();
        let of = |c: &str, settings: &[(&str, &str)]| RoomMod {
            digest: c.repeat(64).parse().unwrap(),
            settings: settings
                .iter()
                .map(|(n, v)| (n.to_string(), v.to_string()))
                .collect(),
            bans: Vec::new(),
        };
        let mods = [
            of("a", &[]),
            of(
                "b",
                &[("mode", "b c"), ("n", "007"), ("on", "0"), ("same", "03")],
            ),
        ];
        let (a, b, zeros) = ("a".repeat(64), "b".repeat(64), "0".repeat(64));
        assert_eq!(
            mod_lines(mods.iter().map(|m| (m, &manifest))),
            format!(
                "mod {a}\nmod {b}\nmod_setting 2 n 7\nmod_setting 2 on 0\nmod_setting 2 mode b c\nmod_set {zeros}\n"
            )
        );
        assert_eq!(computer_line(12, "hard"), "player0.computer 12 hard\n");
    }
}
