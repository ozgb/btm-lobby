//! Reading a mod's README in the lobby (docs/DESIGN.md 7.5).

use std::fmt;
use std::sync::Arc;

use iced::widget::markdown::Content;
use lobby_core::mods::source_url;
use lobby_core::text::{clean_lines, clean_text};
use pulldown_cmark::{Event, Options, Parser};
use url::Url;

use super::mods::{ModEffect, ModLabel};
use super::{Effect, Lobby, Page};

/// iced draws what is nested by recursion, so a README nested deeper could overflow the stack.
const NESTING_MAX: usize = 24;
/// iced lays every block and table cell out again at each change of the window.
const BLOCKS_MAX: usize = 4000;

#[derive(Debug, Clone)]
pub enum ReadmeMsg {
    /// Shows the README a mod's author published.
    Open(ModLabel, Arc<str>),
    /// Shows the README of the mod in the publish form.
    Preview,
    Close,
    /// Asks before it opens a link of the README.
    Link(String),
    OpenLink,
    CopyLink,
    CloseLink,
}

/// How a README is shown.
pub enum Body {
    Markdown(Content),
    /// As written, when it is too much to lay out as Markdown.
    Plain(String),
}

impl fmt::Debug for Body {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Body::Markdown(_) => "Markdown",
            Body::Plain(_) => "Plain",
        })
    }
}

/// A link of a README that was pressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// Waiting for the player to say yes.
    Asking(Url),
    /// Not a web address.
    Refused(String),
}

/// An open README.
#[derive(Debug)]
pub struct Readme {
    label: Option<ModLabel>,
    pub body: Body,
    pub link: Option<Link>,
}

impl Readme {
    fn new(label: Option<ModLabel>, text: &str) -> Self {
        let text = clean_lines(text);
        Self {
            label,
            body: if is_laid_out_easily(&text) {
                Body::Markdown(Content::parse(&text))
            } else {
                Body::Plain(text)
            },
            link: None,
        }
    }
}

fn is_laid_out_easily(text: &str) -> bool {
    // those of iced's own parser
    let options = Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS
        | Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS;
    let (mut depth, mut blocks) = (0, 0);
    Parser::new_ext(text, options).all(|e| {
        match e {
            Event::Start(_) => (depth, blocks) = (depth + 1, blocks + 1),
            Event::End(_) => depth -= 1,
            Event::Rule => blocks += 1,
            _ => {}
        }
        depth <= NESTING_MAX && blocks <= BLOCKS_MAX
    })
}

impl Lobby {
    /// The README open over the mods page.
    pub fn page_readme(&self) -> Option<&Readme> {
        let readme = self.mods.readme.as_ref();
        readme.filter(|_| self.page_below() == Page::Mods)
    }

    /// The mod a README is of; `None` for the one in the publish form.
    pub fn readme_label(&self, r: &Readme) -> Option<ModLabel> {
        let mut label = r.label.clone()?;
        // the player may have followed the author since
        label.followed = label.author.is_some_and(|pk| self.follows_author(&pk));
        Some(label)
    }

    /// Where the page on the screen keeps its README.
    fn readme_place(&mut self) -> Option<&mut Option<Readme>> {
        match self.page {
            Page::Mods => Some(&mut self.mods.readme),
            Page::Profile => self.last_profile().map(|p| &mut p.readme),
            _ => None,
        }
    }

    pub(super) fn update_readme(&mut self, msg: ReadmeMsg) -> Vec<Effect> {
        let opened = match &msg {
            ReadmeMsg::Open(label, text) => Some(Readme::new(Some(label.clone()), text)),
            ReadmeMsg::Preview => {
                let linked = self.publish_form().and_then(|f| f.linked.as_ref());
                let text = linked.and_then(|l| l.readme.as_ref());
                text.map(|t| Readme::new(None, t))
            }
            _ => None,
        };
        let Some(place) = self.readme_place() else {
            return Vec::new();
        };
        if opened.is_some() {
            *place = opened;
            return Vec::new();
        }
        let Some(readme) = place else {
            return Vec::new();
        };
        match msg {
            ReadmeMsg::Open(..) | ReadmeMsg::Preview => {}
            ReadmeMsg::Close => *place = None,
            ReadmeMsg::Link(to) => {
                readme.link = Some(match source_url(&to) {
                    Some(url) => Link::Asking(url),
                    None => Link::Refused(clean_text(&to, 200)),
                });
            }
            ReadmeMsg::OpenLink => {
                if let Some(Link::Asking(url)) = readme.link.take() {
                    return vec![Effect::Mods(ModEffect::OpenLink(url))];
                }
            }
            ReadmeMsg::CopyLink => {
                if let Some(Link::Asking(url)) = &readme.link {
                    return vec![Effect::Copy(url.to_string())];
                }
            }
            ReadmeMsg::CloseLink => readme.link = None,
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn is_markdown(text: &str) -> bool {
        matches!(Readme::new(None, text).body, Body::Markdown(_))
    }

    #[test]
    fn an_ordinary_readme_is_laid_out() {
        let text = "# A\n\n> - a\n>   - b\n>     - **[c](https://e.example)**\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n";
        assert!(is_markdown(text));
        assert!(is_markdown(&text.repeat(200)));
        assert!(is_markdown(&"word ".repeat(6500)));
    }

    #[test]
    fn a_hostile_readme_is_shown_as_written_and_soon() {
        let most = lobby_core::mods::README_MAX;
        let fill = |s: &str| s.repeat(most / s.len());
        let table = format!(
            "{}\n{}\n{}",
            "|a".repeat(3000),
            "|-".repeat(3000),
            "|b\n".repeat(6000)
        );
        let lists = "- ".repeat(8000) + "a" + &"\n".repeat(16_000);
        for text in [
            fill(">"),
            fill("-\n"),
            fill("1. "),
            fill("***\n"),
            table,
            lists,
        ] {
            let started = Instant::now();
            assert!(!is_markdown(&text), "{}", &text[..20]);
            let took = started.elapsed();
            assert!(took < Duration::from_secs(60), "{}: {took:?}", &text[..20]);
        }
        for s in [
            "[", "![", "[a](", "*a_", "`", "~~", "<", "&#x202E;", "[a]: b\n", "[a][b] ", "|", "\\",
            "<!--", "***a",
        ] {
            let started = Instant::now();
            Readme::new(None, &fill(s));
            let took = started.elapsed();
            assert!(took < Duration::from_secs(60), "{s}: {took:?}");
        }
    }
}
