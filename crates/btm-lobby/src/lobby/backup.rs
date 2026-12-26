//! The player's nsec: the warning on the games page to backup, the window that shows the key, and
//! the one that imports another.

use lobby_core::{Nsec, PublicKey};

use super::{BtmState, Effect, Lobby, Page};

#[derive(Debug, Clone)]
pub enum BackupMsg {
    Open,
    View,
    /// The answer to `Effect::ReadNsec`.
    Read(Nsec),
    Copy,
    Close,
    OpenImport,
    /// The text of the import field.
    Type(Nsec),
    Import,
    /// The answer to `Effect::ImportNsec`: the account that is stored now.
    Imported(Result<PublicKey, String>),
}

/// The window about the nsec, open over the settings or first-run page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backup {
    /// Says what an nsec is, without showing it.
    About,
    Shown(Nsec),
    Import(ImportForm),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportForm {
    pub typed: Nsec,
    /// The key is being stored.
    pub busy: bool,
    pub failed: Option<String>,
}

impl ImportForm {
    pub fn can_import(&self) -> bool {
        !self.busy && !self.typed.as_str().trim().is_empty()
    }
}

impl Lobby {
    /// Only on these pages: a finished download can move the player to a room or a match.
    pub fn backup(&self) -> Option<&Backup> {
        self.backup
            .as_ref()
            .filter(|_| matches!(self.page, Page::Settings | Page::Setup))
    }

    /// Whether to ask the player to backup their nsec: on the games page, where the lobby
    /// starts, until they have seen it.
    pub fn warns_of_backup(&self) -> bool {
        self.settings.nsec_viewed != Some(self.me)
            && self.page == Page::Games
            && self.host_form.is_none()
            && self.join_prompt.is_none()
    }

    fn can_change_account(&self) -> bool {
        matches!(self.page, Page::Settings | Page::Setup)
            && !self.is_in_session()
            && self.btm == BtmState::Idle
    }

    fn is_importing(&self) -> bool {
        matches!(&self.backup, Some(Backup::Import(f)) if f.busy)
    }

    pub(super) fn update_backup(&mut self, msg: BackupMsg) -> Vec<Effect> {
        match msg {
            BackupMsg::Open if self.page == Page::Settings => self.backup = Some(Backup::About),
            BackupMsg::View if self.backup() == Some(&Backup::About) => {
                return vec![Effect::ReadNsec];
            }
            // the window may have been closed since it asked
            BackupMsg::Read(nsec) if self.backup() == Some(&Backup::About) => {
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
            BackupMsg::Close if !self.is_importing() => self.backup = None,
            BackupMsg::OpenImport if self.can_change_account() => {
                self.backup = Some(Backup::Import(ImportForm {
                    typed: Nsec::from(String::new()),
                    busy: false,
                    failed: None,
                }));
            }
            BackupMsg::Type(typed) => {
                if let Some(Backup::Import(f)) = &mut self.backup
                    && !f.busy
                {
                    f.typed = typed;
                    f.failed = None;
                }
            }
            BackupMsg::Import if self.can_change_account() => {
                if let Some(Backup::Import(f)) = &mut self.backup
                    && f.can_import()
                {
                    f.busy = true;
                    let typed = f.typed.clone();
                    // when it ends it could open a room as the old account
                    self.download = None;
                    self.finding_newest = false;
                    return vec![Effect::ImportNsec(typed)];
                }
            }
            BackupMsg::Imported(Ok(account)) => {
                self.backup = None;
                // whoever has the nsec to import has a copy of it
                self.settings.nsec_viewed = Some(account);
                let settings = self.settings.clone();
                return vec![
                    Effect::SaveSettings(settings.clone()),
                    Effect::Reload(settings),
                ];
            }
            BackupMsg::Imported(Err(e)) => {
                if let Some(Backup::Import(f)) = &mut self.backup {
                    f.busy = false;
                    f.failed = Some(e);
                }
            }
            BackupMsg::Open
            | BackupMsg::View
            | BackupMsg::Read(_)
            | BackupMsg::Close
            | BackupMsg::OpenImport
            | BackupMsg::Import => {}
        }
        Vec::new()
    }
}
