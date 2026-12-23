//! The units a host bans, and the picker for them (docs/DESIGN.md 7.9).

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use super::{Effect, Lobby, Page};
use crate::units::{UnitInfo, ban_mod};

/// The units of the configured game directory, read when they are first needed.
#[derive(Debug, Clone, Default)]
pub enum UnitList {
    #[default]
    None,
    Loading(PathBuf),
    Ready(PathBuf, Arc<Vec<UnitInfo>>),
    Failed(PathBuf, String),
}

/// The picker, open over the host form or the hosted room.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BanPicker {
    pub filter: String,
    /// The units ticked, not yet the game's.
    pub banned: BTreeSet<String>,
}

#[derive(Debug, Default)]
pub(super) struct Bans {
    units: UnitList,
    pub(super) picker: Option<BanPicker>,
}

#[derive(Debug, Clone)]
pub enum BanMsg {
    Open,
    Close,
    Filter(String),
    /// Bans a unit in the picker, or allows it again.
    Ban(String, bool),
    Clear,
    /// Makes the picker's list the game's.
    Use,
    /// Reads the units again.
    Reload,
    Loaded {
        dir: PathBuf,
        result: Result<Arc<Vec<UnitInfo>>, String>,
    },
}

impl Lobby {
    pub fn units(&self) -> &UnitList {
        &self.bans.units
    }

    /// The units read from the game directory; empty until they are.
    pub fn unit_list(&self) -> &[UnitInfo] {
        match &self.bans.units {
            UnitList::Ready(_, list) => list,
            _ => &[],
        }
    }

    /// The picker, while it is open and there is a list to set.
    pub fn ban_picker(&self) -> Option<&BanPicker> {
        let open = matches!(self.page, Page::Games | Page::Room) && self.can_edit_mods();
        self.bans.picker.as_ref().filter(|_| open)
    }

    /// The units banned in the room or the host form.
    pub fn banned_units(&self) -> &[String] {
        let last = self.room_mods().and_then(|mods| mods.last());
        last.map_or(&[], |m| &m.bans)
    }

    /// A unit by the name in this player's game data, and its id.
    pub fn unit_label(&self, id: &str) -> String {
        match self.unit_list().iter().find(|u| u.id == id) {
            Some(u) => format!("{} ({id})", u.name),
            None => id.to_string(),
        }
    }

    /// Reads the game directory's units, unless they are there or being read.
    pub(super) fn load_units(&mut self) -> Option<Effect> {
        let dir = self.settings.game_dir.clone()?;
        if let UnitList::Loading(d) | UnitList::Ready(d, _) = &self.bans.units
            && *d == dir
        {
            return None;
        }
        self.bans.units = UnitList::Loading(dir.clone());
        Some(Effect::LoadUnits(dir))
    }

    /// Forgets the units of the game directory the player no longer uses.
    pub(super) fn units_moved(&mut self) -> Option<Effect> {
        self.bans = Bans::default();
        if self.banned_units().is_empty() {
            return None;
        }
        self.load_units()
    }

    pub(super) fn update_bans(&mut self, msg: BanMsg) -> Vec<Effect> {
        match msg {
            BanMsg::Open => {
                self.bans.picker = Some(BanPicker {
                    filter: String::new(),
                    banned: self.banned_units().iter().cloned().collect(),
                });
                return self.load_units().into_iter().collect();
            }
            BanMsg::Close => self.bans.picker = None,
            BanMsg::Filter(v) => {
                if let Some(p) = &mut self.bans.picker {
                    p.filter = v;
                }
            }
            BanMsg::Ban(id, on) => {
                if let Some(p) = &mut self.bans.picker {
                    if on {
                        p.banned.insert(id);
                    } else {
                        p.banned.remove(&id);
                    }
                }
            }
            BanMsg::Clear => {
                if let Some(p) = &mut self.bans.picker {
                    p.banned.clear();
                }
            }
            BanMsg::Use => {
                let Some(banned) = self.ban_picker().map(|p| p.banned.clone()) else {
                    return Vec::new();
                };
                self.bans.picker = None;
                return self.set_ban_mod(ban_mod(banned));
            }
            BanMsg::Reload => {
                if matches!(self.bans.units, UnitList::Ready(..)) {
                    self.bans.units = UnitList::None;
                }
                return self.load_units().into_iter().collect();
            }
            BanMsg::Loaded { dir, result } => {
                if self.settings.game_dir.as_ref() == Some(&dir) {
                    self.bans.units = match result {
                        Ok(list) => UnitList::Ready(dir, list),
                        Err(e) => UnitList::Failed(dir, e),
                    };
                }
            }
        }
        Vec::new()
    }
}
