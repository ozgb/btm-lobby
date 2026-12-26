//! Links to websites, which open only after the player has seen where they lead.

use lobby_core::mods::source_url;
use lobby_core::text::clean_text;
use url::Url;

use super::mods::ModEffect;
use super::{Effect, Lobby};

#[derive(Debug, Clone)]
pub enum LinkMsg {
    /// Asks before it opens an address.
    Ask(String),
    Open,
    Copy,
    Close,
}

/// A link that was pressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// Waiting for the player to say yes.
    Asking(Url),
    /// Not a web address.
    Refused(String),
}

impl Lobby {
    /// The link the window asks about.
    pub fn link(&self) -> Option<&Link> {
        self.link.as_ref()
    }

    pub(super) fn update_link(&mut self, msg: LinkMsg) -> Vec<Effect> {
        match msg {
            LinkMsg::Ask(to) => {
                self.link = Some(match source_url(&to) {
                    Some(url) => Link::Asking(url),
                    None => Link::Refused(clean_text(&to, 200)),
                });
            }
            LinkMsg::Open => {
                if let Some(Link::Asking(url)) = self.link.take() {
                    return vec![Effect::Mods(ModEffect::OpenLink(url))];
                }
            }
            LinkMsg::Copy => {
                if let Some(Link::Asking(url)) = &self.link {
                    return vec![Effect::Copy(url.to_string())];
                }
            }
            LinkMsg::Close => self.link = None,
        }
        Vec::new()
    }
}
