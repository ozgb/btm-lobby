//! Installing the lobby itself, and updating it (docs/DESIGN.md 8).

use std::path::PathBuf;

use super::{BtmState, Effect, Lobby, Sub};
use crate::builds::Release;
use crate::install::{Place, Report, ThisCopy, is_older};

/// Work for the services.
#[derive(Debug)]
pub enum InstallEffect {
    /// Finds out which copy is running; answered by `InstallMsg::Looked`.
    Look,
    /// Installs the running copy; answered by `InstallMsg::Installed`.
    Install,
    /// Asks GitHub for a newer lobby; answered by `InstallMsg::Checked`.
    Check,
    /// Replaces the installed lobby; `Sub::Update(token)` carries its progress and end.
    Update { token: u64, release: Box<Release> },
    /// Sends the relay writes still waiting, then becomes the installed lobby.
    Restart(PathBuf),
}

#[derive(Debug, Clone)]
pub enum InstallMsg {
    Install,
    CopyPathLine,
    Check,
    CheckAtStart(bool),
    Update,
    CancelUpdate,
    Restart,

    /// `None` where the lobby can't install itself.
    Looked(Option<ThisCopy>),
    Installed(Result<Report, String>),
    Checked(Result<Option<Release>, String>),
    Progress {
        token: u64,
        received: u64,
        total: u64,
    },
    /// The version that is installed now.
    Updated {
        token: u64,
        result: Result<String, String>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum InstallState {
    #[default]
    Idle,
    Installing,
    Done(Report),
    Failed(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum UpdateState {
    #[default]
    NotChecked,
    Checking,
    CheckFailed(String),
    UpToDate,
    /// A newer release, and why the last try to install it failed.
    Offered(Release, Option<String>),
    Downloading {
        token: u64,
        release: Release,
        received: u64,
        total: u64,
    },
    /// This version is installed and runs after a restart.
    Ready(String),
}

#[derive(Debug, Default)]
pub(super) struct Own {
    copy: Option<ThisCopy>,
    install: InstallState,
    update: UpdateState,
}

impl Lobby {
    /// The running copy, once looked at, where the lobby can install itself.
    pub fn this_copy(&self) -> Option<&ThisCopy> {
        self.own.copy.as_ref()
    }

    pub fn install_state(&self) -> &InstallState {
        &self.own.install
    }

    pub fn update_state(&self) -> &UpdateState {
        &self.own.update
    }

    /// Whether the running copy can be installed: it isn't the installed one, nor older than it.
    pub fn can_install(&self) -> bool {
        self.own.copy.as_ref().is_some_and(|c| match &c.place {
            Place::Installed => false,
            Place::NotInstalled | Place::Other(None) => true,
            Place::Other(Some(there)) => !is_older(&c.version, there),
        })
    }

    /// Whether the player can have a newer release looked for now.
    pub fn can_check_update(&self) -> bool {
        let busy = matches!(
            self.own.update,
            UpdateState::Checking | UpdateState::Downloading { .. } | UpdateState::Ready(_)
        );
        !busy && self.own.copy.as_ref().is_some_and(|c| c.updates)
    }

    /// Whether the installed lobby can be started in place of this one now.
    pub fn can_restart(&self) -> bool {
        let there = matches!(self.own.update, UpdateState::Ready(_))
            || matches!(self.own.install, InstallState::Done(_));
        there
            && !self.is_in_session()
            && self.btm == BtmState::Idle
            && self.download.is_none()
            && !self.finding_newest
            && !self.is_downloading_mods()
            && !self.is_publishing_mod()
    }

    pub(super) fn update_subscription(&self) -> Option<Sub> {
        match self.own.update {
            UpdateState::Downloading { token, .. } => Some(Sub::Update(token)),
            _ => None,
        }
    }

    fn check_update(&mut self) -> Vec<Effect> {
        if !self.can_check_update() {
            return Vec::new();
        }
        self.own.update = UpdateState::Checking;
        vec![Effect::Install(InstallEffect::Check)]
    }

    pub(super) fn update_install(&mut self, msg: InstallMsg) -> Vec<Effect> {
        match msg {
            InstallMsg::Looked(copy) => {
                self.own.copy = copy;
                if self.settings.check_updates {
                    return self.check_update();
                }
            }
            InstallMsg::Install => {
                if self.can_install() && self.own.install != InstallState::Installing {
                    self.own.install = InstallState::Installing;
                    return vec![Effect::Install(InstallEffect::Install)];
                }
            }
            InstallMsg::Installed(Ok(report)) => {
                self.own.install = InstallState::Done(report);
                if let Some(c) = &mut self.own.copy {
                    c.place = Place::Other(Some(c.version.clone()));
                }
            }
            InstallMsg::Installed(Err(e)) => self.own.install = InstallState::Failed(e),
            InstallMsg::CopyPathLine => {
                if let InstallState::Done(Report {
                    path_line: Some(line),
                    ..
                }) = &self.own.install
                {
                    return vec![Effect::Copy(line.clone())];
                }
            }
            InstallMsg::Check => return self.check_update(),
            InstallMsg::CheckAtStart(on) => {
                self.settings.check_updates = on;
                return vec![Effect::SaveSettings(self.settings.clone())];
            }
            InstallMsg::Checked(result) => {
                if self.own.update == UpdateState::Checking {
                    self.own.update = match result {
                        Ok(Some(r)) => UpdateState::Offered(r, None),
                        Ok(None) => UpdateState::UpToDate,
                        Err(e) => UpdateState::CheckFailed(e),
                    };
                }
            }
            InstallMsg::Update => {
                if let UpdateState::Offered(release, _) = &self.own.update {
                    let release = release.clone();
                    let token = self.next_token();
                    self.own.update = UpdateState::Downloading {
                        token,
                        received: 0,
                        total: release.asset.as_ref().map_or(0, |a| a.size),
                        release: release.clone(),
                    };
                    return vec![Effect::Install(InstallEffect::Update {
                        token,
                        release: Box::new(release),
                    })];
                }
            }
            InstallMsg::CancelUpdate => {
                if let UpdateState::Downloading { release, .. } = &self.own.update {
                    self.own.update = UpdateState::Offered(release.clone(), None);
                }
            }
            InstallMsg::Progress {
                token,
                received,
                total,
            } => {
                if let UpdateState::Downloading {
                    token: t,
                    received: r,
                    total: all,
                    ..
                } = &mut self.own.update
                    && *t == token
                {
                    *r = received;
                    *all = total;
                }
            }
            InstallMsg::Updated { token, result } => {
                if let UpdateState::Downloading {
                    token: t, release, ..
                } = &self.own.update
                    && *t == token
                {
                    self.own.update = match result {
                        Ok(version) => UpdateState::Ready(version),
                        Err(e) => UpdateState::Offered(release.clone(), Some(e)),
                    };
                }
            }
            InstallMsg::Restart => {
                if self.can_restart()
                    && let Some(c) = &self.own.copy
                {
                    return vec![Effect::Install(InstallEffect::Restart(c.program.clone()))];
                }
            }
        }
        Vec::new()
    }
}
