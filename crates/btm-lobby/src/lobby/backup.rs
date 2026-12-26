//! Backing up the player's nsec: the warning on the games page and the window that shows the key.

use lobby_core::Nsec;

use super::{Effect, Lobby, Page};

#[derive(Debug, Clone)]
pub enum BackupMsg {
    Open,
    View,
    /// The answer to `Effect::ReadNsec`.
    Read(Nsec),
    Copy,
    Close,
}

/// The window about the nsec, open over the settings page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backup {
    /// Says what an nsec is, without showing it.
    About,
    Shown(Nsec),
}

impl Lobby {
    /// Only on the settings page: a finished download can move the player to a room or a match.
    pub fn backup(&self) -> Option<&Backup> {
        self.backup.as_ref().filter(|_| self.page == Page::Settings)
    }

    /// Whether to ask the player to back up their nsec: on the games page, where the lobby
    /// starts, until they have seen it.
    pub fn warns_of_backup(&self) -> bool {
        self.settings.nsec_viewed != Some(self.me)
            && self.page == Page::Games
            && self.host_form.is_none()
            && self.join_prompt.is_none()
    }

    pub(super) fn update_backup(&mut self, msg: BackupMsg) -> Vec<Effect> {
        match msg {
            BackupMsg::Open if self.page == Page::Settings => self.backup = Some(Backup::About),
            BackupMsg::View if self.backup().is_some() => return vec![Effect::ReadNsec],
            // the window may have been closed since it asked
            BackupMsg::Read(nsec) if self.backup().is_some() => {
                self.backup = Some(Backup::Shown(nsec));
                if self.settings.nsec_viewed != Some(self.me) {
                    self.settings.nsec_viewed = Some(self.me);
                    return vec![Effect::SaveSettings(self.settings.clone())];
                }
            }
            BackupMsg::Copy => {
                if let Some(Backup::Shown(nsec)) = self.backup() {
                    return vec![Effect::CopyNsec(nsec.clone())];
                }
            }
            BackupMsg::Close => self.backup = None,
            BackupMsg::Open | BackupMsg::View | BackupMsg::Read(_) => {}
        }
        Vec::new()
    }
}
