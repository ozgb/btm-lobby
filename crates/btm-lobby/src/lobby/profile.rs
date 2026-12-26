//! The profile page of a person (docs/DESIGN.md 5).

use lobby_core::PublicKey;
use lobby_core::client::{FollowList, KeyList, PEOPLE_MAX};
use lobby_core::identity::npub;
use lobby_core::marks::Subject;
use lobby_core::mods::{ModListing, ModVersion};

use super::mods::ModRow;
use super::readme::Readme;
use super::{Effect, Lobby, Page, Trust, short_npub};

/// The most mods a profile shows.
pub const PROFILE_MODS_MAX: usize = 50;
/// The most profiles Back goes through.
const TRAIL_MAX: usize = 16;

/// Something the relays are asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Loaded<T> {
    Asking,
    Failed(String),
    Ready(T),
}

impl<T> From<Result<T, String>> for Loaded<T> {
    fn from(r: Result<T, String>) -> Self {
        match r {
            Ok(v) => Loaded::Ready(v),
            Err(e) => Loaded::Failed(e),
        }
    }
}

type Published = (Vec<ModListing>, Vec<ModVersion>);

/// Work for the outside world about the profile that waits under `token`.
#[derive(Debug)]
pub enum ProfileEffect {
    /// Answered by `ProfileMsg::Follows`.
    Follows { token: u64, pubkey: PublicKey },
    /// Answered by `ProfileMsg::Followers`.
    Followers { token: u64, pubkey: PublicKey },
    /// Answered by `ProfileMsg::Mods`.
    Mods { token: u64, pubkey: PublicKey },
}

#[derive(Debug, Clone)]
pub enum ProfileMsg {
    Open(PublicKey),
    /// To the profile this one was opened from, else to the page.
    Back,
    /// Asks the relays again.
    Reload,
    CopyNpub,

    Follows {
        token: u64,
        result: Result<FollowList, String>,
    },
    Followers {
        token: u64,
        result: Result<KeyList, String>,
    },
    Mods {
        token: u64,
        result: Result<Published, String>,
    },
}

/// An open profile.
#[derive(Debug)]
pub struct Profile {
    pub pubkey: PublicKey,
    /// What its answers carry, so that those for another profile don't land here.
    pub token: u64,
    pub follows: Loaded<FollowList>,
    pub followers: Loaded<KeyList>,
    pub mods: Loaded<Published>,
    /// The mod page open over it.
    pub readme: Option<Readme>,
}

impl Profile {
    fn new(pubkey: PublicKey, token: u64) -> Self {
        Self {
            pubkey,
            token,
            follows: Loaded::Asking,
            followers: Loaded::Asking,
            mods: Loaded::Asking,
            readme: None,
        }
    }
}

/// The profiles opened one from another, and the page the first was opened on.
#[derive(Debug)]
pub(super) struct Trail {
    pub(super) from: Page,
    profiles: Vec<Profile>,
}

impl Default for Trail {
    fn default() -> Self {
        Self {
            from: Page::Games,
            profiles: Vec::new(),
        }
    }
}

impl Lobby {
    /// The profile on the screen.
    pub fn profile(&self) -> Option<&Profile> {
        let last = self.trail.profiles.last();
        last.filter(|_| self.page == Page::Profile)
    }

    /// The open profiles, the one on the screen last.
    pub fn profiles(&self) -> &[Profile] {
        self.profile().map_or(&[], |_| &self.trail.profiles)
    }

    pub(super) fn last_profile(&mut self) -> Option<&mut Profile> {
        self.trail.profiles.last_mut()
    }

    /// Whether Back can still lead to the profile with this token.
    pub(super) fn has_profile(&self, token: u64) -> bool {
        self.page == Page::Profile && self.trail.profiles.iter().any(|p| p.token == token)
    }

    /// The page, or the one the open profile covers.
    pub fn page_below(&self) -> Page {
        match self.page {
            Page::Profile => self.trail.from,
            page => page,
        }
    }

    /// A key's profile name, else its short npub.
    pub fn person_label(&self, pk: &PublicKey) -> String {
        if *pk == self.me {
            return self.settings.name.clone();
        }
        self.profile_name(pk)
            .map_or_else(|| short_npub(pk), str::to_string)
    }

    /// Whether `p` follows this player, once that is known.
    pub fn profile_follows_me(&self, p: &Profile) -> Option<bool> {
        match &p.follows {
            Loaded::Ready(f) => Some(f.names_me),
            _ => self.follows_me(&p.pubkey).then_some(true),
        }
    }

    /// How this player knows `p`, going by the newest answer.
    pub fn profile_trust(&self, p: &Profile) -> Option<Trust> {
        match (self.is_following(&p.pubkey), self.profile_follows_me(p)) {
            (true, Some(true)) => Some(Trust::Friend),
            (true, _) => Some(Trust::Following),
            (false, _) => None,
        }
    }

    /// The followers in `list`, with this player's own follow of `p` as it is now.
    pub fn profile_followers(&self, p: &Profile, list: &KeyList) -> Vec<PublicKey> {
        let mut keys = list.keys.clone();
        if p.pubkey != self.me {
            keys.retain(|pk| *pk != self.me);
            if self.is_following(&p.pubkey) {
                keys.insert(0, self.me);
            }
        }
        keys
    }

    /// The mods `p` published, and whether some are left out.
    pub fn profile_mods(
        &self,
        p: &Profile,
        (listings, versions): &Published,
    ) -> (Vec<ModRow>, bool) {
        let mut rows = self.rows_of(listings, versions, |pk| *pk == p.pubkey);
        let more = rows.len() > PROFILE_MODS_MAX;
        rows.truncate(PROFILE_MODS_MAX);
        (rows, more)
    }

    pub(super) fn update_profile(&mut self, msg: ProfileMsg) -> Vec<Effect> {
        match msg {
            ProfileMsg::Open(pk) => return self.open_profile(pk),
            ProfileMsg::Back => {
                if self.page == Page::Profile {
                    self.trail.profiles.pop();
                    if self.trail.profiles.is_empty() {
                        self.page = self.trail.from;
                        return self.read_open_talk();
                    }
                }
            }
            ProfileMsg::Reload => {
                if let Some(pubkey) = self.profile().map(|p| p.pubkey) {
                    self.trail.profiles.pop();
                    return self.load_profile(pubkey);
                }
            }
            ProfileMsg::CopyNpub => {
                let copy = self.profile().map(|p| Effect::Copy(npub(&p.pubkey)));
                return copy.into_iter().collect();
            }
            ProfileMsg::Follows { token, result } => {
                let Some(p) = self.waiting_profile(token) else {
                    return Vec::new();
                };
                p.follows = result.into();
                let pubkey = p.pubkey;
                let Loaded::Ready(f) = &p.follows else {
                    return Vec::new();
                };
                let (keys, names_me) = (f.people.keys.clone(), f.names_me);
                let mut fx: Vec<Effect> = self.fetch_unknown_profiles(keys).into_iter().collect();
                if pubkey != self.me && names_me != self.follows_me(&pubkey) {
                    fx.push(Effect::FetchFollowers);
                }
                return fx;
            }
            ProfileMsg::Followers { token, result } => {
                let Some(p) = self.waiting_profile(token) else {
                    return Vec::new();
                };
                p.followers = result.into();
                let Loaded::Ready(list) = &p.followers else {
                    return Vec::new();
                };
                let keys = list.keys.clone();
                return self.fetch_unknown_profiles(keys).into_iter().collect();
            }
            ProfileMsg::Mods { token, result } => {
                let keys: Vec<Subject> = match &result {
                    Ok((listings, versions)) => {
                        let rows = self.rows_of(listings, versions, |_| true);
                        let keys = rows.into_iter().filter_map(|r| r.key);
                        keys.map(Subject::from).collect()
                    }
                    Err(_) => Vec::new(),
                };
                if let Some(p) = self.waiting_profile(token) {
                    p.mods = result.into();
                    return self.ask_marks(keys).into_iter().collect();
                }
            }
        }
        Vec::new()
    }

    /// Shows the player's own follows as they are now.
    pub(super) fn refresh_own_profile(&mut self) {
        let people = KeyList {
            keys: self.follows.iter().copied().take(PEOPLE_MAX).collect(),
            more: self.follows.len() > PEOPLE_MAX,
        };
        for p in &mut self.trail.profiles {
            if p.pubkey == self.me
                && let Loaded::Ready(f) = &mut p.follows
            {
                f.people = people.clone();
            }
        }
    }

    fn waiting_profile(&mut self, token: u64) -> Option<&mut Profile> {
        self.trail.profiles.iter_mut().find(|p| p.token == token)
    }

    fn open_profile(&mut self, pubkey: PublicKey) -> Vec<Effect> {
        let mut fx = Vec::new();
        match self.page {
            Page::Games | Page::Mods | Page::Friends | Page::Messages | Page::Room => {
                self.trail = Trail {
                    from: self.page,
                    profiles: Vec::new(),
                };
                fx.push(self.scan_mods());
            }
            Page::Profile if self.profile().is_some_and(|p| p.pubkey == pubkey) => {
                return Vec::new();
            }
            Page::Profile => {}
            Page::Setup | Page::Settings | Page::Match | Page::Outcome => return Vec::new(),
        }
        self.page = Page::Profile;
        fx.extend(self.load_profile(pubkey));
        fx
    }

    fn load_profile(&mut self, pubkey: PublicKey) -> Vec<Effect> {
        let token = self.next_token();
        self.trail.profiles.push(Profile::new(pubkey, token));
        if self.trail.profiles.len() > TRAIL_MAX {
            self.trail.profiles.remove(0);
        }
        let mut fx = vec![
            Effect::Profile(ProfileEffect::Follows { token, pubkey }),
            Effect::Profile(ProfileEffect::Followers { token, pubkey }),
            Effect::Profile(ProfileEffect::Mods { token, pubkey }),
        ];
        if pubkey != self.me {
            fx.push(Effect::FetchProfiles(vec![pubkey]));
            fx.extend(self.check_users([pubkey]));
        }
        fx
    }
}
