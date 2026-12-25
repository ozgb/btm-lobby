//! A mod's own page, with its README (docs/DESIGN.md 7.5).

use std::cmp::Reverse;
use std::fmt;
use std::ops::Range;

use iced::widget::markdown::Content;
use lobby_core::marks::Subject;
use lobby_core::mods::{GithubRelease, ModVersion, source_url};
use lobby_core::text::{clean_lines, clean_text};
use pulldown_cmark::{Event, Options, Parser, Tag};
use url::Url;

use super::mods::{ModEffect, ModLabel, ModRow, Offer};
use super::{Effect, Lobby, Page};
use crate::fetch::GithubLink;

/// iced draws what is nested by recursion, so a README nested deeper could overflow the stack.
const NESTING_MAX: usize = 24;
/// iced lays every block and table cell out again at each change of the window.
const BLOCKS_MAX: usize = 4000;
/// Each time it draws, iced looks for the place of each struck out piece in its whole paragraph.
const STRUCK_MAX: usize = 200;

#[derive(Debug, Clone)]
pub enum ReadmeMsg {
    /// Shows the page of a mod of a list.
    Open(Box<ModRow>),
    /// Shows the README of the mod in the publish form.
    Preview,
    Close,
    /// Asks before it opens a link of the page.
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

/// A link of a mod's page that was pressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// Waiting for the player to say yes.
    Asking(Url),
    /// Not a web address.
    Refused(String),
}

/// An open mod page, or the preview of a README.
#[derive(Debug)]
pub struct Readme {
    /// The mod, as it was in its list; `None` for a preview.
    row: Option<Box<ModRow>>,
    /// `None` when its author published none.
    pub body: Option<Body>,
    pub link: Option<Link>,
}

impl Readme {
    fn of(row: Box<ModRow>) -> Self {
        Self {
            body: row.readme.as_deref().map(Body::new),
            row: Some(row),
            link: None,
        }
    }

    fn preview(text: &str) -> Self {
        Self {
            row: None,
            body: Some(Body::new(text)),
            link: None,
        }
    }
}

impl Body {
    fn new(text: &str) -> Self {
        let text = clean_lines(text);
        let markdown = without_metadata(&text);
        if is_laid_out_easily(&markdown) {
            Body::Markdown(Content::parse(&markdown))
        } else {
            Body::Plain(text)
        }
    }
}

/// iced drops what is between two lines of `---` or `+++` as metadata, anywhere in the text. A
/// blank line after the first makes it a rule, as elsewhere.
fn without_metadata(text: &str) -> String {
    let code: Vec<Range<usize>> = Parser::new(text)
        .into_offset_iter()
        .filter_map(|(e, at)| matches!(e, Event::Start(Tag::CodeBlock(_))).then_some(at))
        .collect();
    let mut out = String::with_capacity(text.len());
    let (mut at, mut next_code) = (0, 0);
    let mut lines = text.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        out.push_str(line);
        while code.get(next_code).is_some_and(|c| c.end <= at) {
            next_code += 1;
        }
        let in_code = code.get(next_code).is_some_and(|c| c.start <= at);
        if !in_code
            && matches!(line.trim_end(), "---" | "+++")
            && lines.peek().is_some_and(|l| !l.trim().is_empty())
        {
            out.push('\n');
        }
        at += line.len();
    }
    out
}

fn is_laid_out_easily(text: &str) -> bool {
    // those of iced's own parser
    let options = Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS
        | Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS;
    let (mut depth, mut blocks, mut struck) = (0, 0, 0);
    Parser::new_ext(text, options).all(|e| {
        match e {
            Event::Start(Tag::MetadataBlock(_)) => return false,
            Event::Start(Tag::Strikethrough) => (depth, struck) = (depth + 1, struck + 1),
            Event::Start(_) => (depth, blocks) = (depth + 1, blocks + 1),
            Event::End(_) => depth -= 1,
            Event::Rule => blocks += 1,
            _ => {}
        }
        depth <= NESTING_MAX && blocks <= BLOCKS_MAX && struck <= STRUCK_MAX
    })
}

impl Lobby {
    /// The mod page open over the mods page.
    pub fn page_readme(&self) -> Option<&Readme> {
        let readme = self.mods.readme.as_ref();
        readme.filter(|_| self.page_below() == Page::Mods)
    }

    /// The mod a page is of, as it is now: it may have been installed or its author followed since
    /// it was opened. `None` for the preview of a README.
    pub fn page_mod(&self, r: &Readme) -> Option<ModRow> {
        let mut row = ModRow::clone(r.row.as_ref()?);
        row.copies.retain(|d| self.installed_mod(d).is_some());
        if let Some(d) = row.copies.first()
            && !row.copies.contains(&row.label.digest)
        {
            row.label = self.mod_label(d);
        }
        let author = row.label.author;
        row.label.followed = author.is_some_and(|pk| self.follows_author(&pk));
        let mut versions = self.with_versions(&row.label.digest).into_iter();
        row.offer = if self.installed_mod(&row.label.digest).is_some() {
            Offer::Installed
        } else if versions.any(|d| self.installed_mod(&d).is_some()) {
            Offer::Update
        } else {
            Offer::Install
        };
        Some(row)
    }

    /// How many days ago a mod was published, by its publisher's word.
    pub fn published_days_ago(&self, l: &ModLabel) -> Option<u64> {
        let of = |v: &&_| self.is_version_of(v, l);
        let at = self.known_versions().filter(of).map(|v| v.created_at);
        Some(self.days_ago(at.min()?))
    }

    pub fn days_ago(&self, at: u64) -> u64 {
        self.now.saturating_sub(at) / (24 * 60 * 60)
    }

    fn is_version_of(&self, v: &ModVersion, l: &ModLabel) -> bool {
        v.digest == l.digest && Some(v.author) == l.author
    }

    /// The GitHub repository a mod was published from, by its publisher's word.
    pub fn github_page(&self, l: &ModLabel) -> Option<Url> {
        // publishing the same manifest again corrects where it is
        let v = self
            .known_versions()
            .filter(|v| self.is_version_of(v, l))
            .min_by_key(|v| (Reverse(v.created_at), v.id))?;
        let mut links = v.urls.iter().filter_map(|u| GithubLink::parse(u.as_str()));
        let release = || v.sources.github.as_ref().map(GithubRelease::repo);
        let repo = links.next().map(|g| g.repo()).or_else(release)?;
        source_url(&format!("https://github.com/{repo}"))
    }

    /// The other versions its author published, the newest first.
    pub fn other_versions(&self, l: &ModLabel) -> Vec<String> {
        let this = self.known_versions().find(|v| self.is_version_of(v, l));
        let Some((author, Some(id))) = this.map(|v| (v.author, v.mod_id.as_deref())) else {
            return Vec::new();
        };
        let mut all: Vec<&ModVersion> = self
            .known_versions()
            .filter(|v| v.author == author && v.mod_id.as_deref() == Some(id))
            .collect();
        all.sort_by_key(|v| (Reverse(v.created_at), v.id));
        let mut out: Vec<String> = Vec::new();
        for v in all.into_iter().filter(|v| v.digest != l.digest) {
            let version = v.shown_version();
            if version != l.version && !out.contains(&version) {
                out.push(version);
            }
        }
        out
    }

    /// Closes the page of a mod that nobody publishes and that isn't here any more.
    pub(super) fn close_page_of_gone_mod(&mut self) {
        let gone = self.mods.readme.as_ref().is_some_and(|r| {
            r.row.as_ref().is_some_and(|row| {
                let mut copies = row.copies.iter();
                !row.copies.is_empty() && copies.all(|d| self.installed_mod(d).is_none())
            })
        });
        if gone {
            self.mods.readme = None;
        }
    }

    /// Where the page on the screen keeps its README.
    fn readme_place(&mut self) -> Option<&mut Option<Readme>> {
        match self.page {
            Page::Mods => Some(&mut self.mods.readme),
            Page::Profile => self.last_profile().map(|p| &mut p.readme),
            _ => None,
        }
    }

    /// The mod or the mod pack whose page is on the screen.
    pub(super) fn open_subject(&mut self) -> Option<Subject> {
        if let Some(Some(readme)) = self.readme_place() {
            return readme.row.as_ref()?.key.clone().map(Subject::from);
        }
        let shown = self.page == Page::Mods && self.shows_packs();
        shown.then(|| self.open_pack_subject()).flatten()
    }

    pub(super) fn update_readme(&mut self, msg: ReadmeMsg) -> Vec<Effect> {
        let opened = match &msg {
            ReadmeMsg::Open(row) => Some(Readme::of(row.clone())),
            ReadmeMsg::Preview => {
                let linked = self.publish_form().and_then(|f| f.linked.as_ref());
                let text = linked.and_then(|l| l.readme.as_ref());
                text.map(|t| Readme::preview(t))
            }
            _ => None,
        };
        let of = opened.as_ref().and_then(|r| r.row.as_ref()?.key.clone());
        let Some(place) = self.readme_place() else {
            return Vec::new();
        };
        if opened.is_some() {
            *place = opened;
            return of
                .map(|of| self.ask_comments(of.into()))
                .into_iter()
                .collect();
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
        matches!(Body::new(text), Body::Markdown(_))
    }

    #[test]
    fn an_ordinary_readme_is_laid_out() {
        let text = "# A\n\n> - a\n>   - b\n>     - **[c](https://e.example)**\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n";
        assert!(is_markdown(text));
        assert!(is_markdown(&text.repeat(200)));
        assert!(is_markdown(&"word ".repeat(6500)));
    }

    #[test]
    fn text_between_two_rules_is_kept() {
        let shown = |text: &str| match Body::new(text) {
            Body::Markdown(c) => format!("{:?}", c.items()),
            Body::Plain(s) => s,
        };
        for text in [
            "Intro\n\n---\n## Install\n\nCopy it.\n\n---\n## Use\n\n---\nEnd",
            "---\ntitle: Install\n---\n\nCopy it, Use, End",
            "+++\nInstall\nCopy it.\n+++\nUse\n+++\nEnd",
            "> ---\n> Install\n> Copy it.\n> ---\n\nUse\n\nEnd",
        ] {
            let got = shown(text);
            for word in ["Install", "Copy it", "Use", "End"] {
                assert!(got.contains(word), "{word} in {text:?}: {got}");
            }
        }
        let code = "```\n---\na: 1\n---\n```\n";
        assert_eq!(without_metadata(code), code);
        assert_eq!(
            without_metadata("---\na\n\n---\n\nb"),
            "---\n\na\n\n---\n\nb"
        );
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
            fill("~~a~~ "),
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
            "---\na\n", "`a` ", "<!--", "***a",
        ] {
            let started = Instant::now();
            Body::new(&fill(s));
            let took = started.elapsed();
            assert!(took < Duration::from_secs(60), "{s}: {took:?}");
        }
    }
}
