//! A mod's own page, with its README (docs/DESIGN.md 7.5).

use std::cmp::Reverse;
use std::fmt;
use std::ops::Range;

use iced::widget::markdown::Content;
use lobby_core::marks::{ModKey, Subject};
use lobby_core::mods::{DESCRIPTION_MAX, Digest, ModListing, ModVersion};
use lobby_core::text::{clean_lines, clean_text};
use pulldown_cmark::{Event, Options, Parser, Tag};

use crate::fetch::github_repo;

use super::mods::{ModEffect, ModLabel, ModRow, Offer};
use super::profile::Loaded;
use super::{Effect, Lobby, Page};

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
    /// Shows the page of a mod of the room or the host form.
    OpenGame(Digest),
    /// Asks the relays again for the README of the open page.
    Reload,
    /// Shows the README of the mod in the publish form.
    Preview,
    Close,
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

/// An open mod page, or the preview of a README.
#[derive(Debug)]
pub struct Readme {
    /// The mod, as it was in its list; `None` for a preview.
    row: Option<Box<ModRow>>,
    /// `None` when its author published none.
    pub body: Option<Body>,
    /// The mod of the room or the host form it was opened for: that very version, over the list
    /// of its mods.
    game: Option<Digest>,
    /// The answer of the relays about its listing, which has the README, when they were asked.
    pub listing: Loaded<()>,
}

impl Readme {
    fn of(row: Box<ModRow>) -> Self {
        Self {
            body: row.readme.as_deref().map(Body::new),
            row: Some(row),
            game: None,
            listing: Loaded::Ready(()),
        }
    }

    fn preview(text: &str) -> Self {
        Self {
            row: None,
            body: Some(Body::new(text)),
            game: None,
            listing: Loaded::Ready(()),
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
    /// The mod page open over the mods page, or over the mods of the room or the host form.
    pub fn page_readme(&self) -> Option<&Readme> {
        let readme = self.mods.readme.as_ref();
        readme.filter(|r| match r.game {
            Some(_) => self.shows_game_mods(),
            None => self.page_below() == Page::Mods,
        })
    }

    /// Whether the page, or the one a profile covers, lists the mods of the room or the host form.
    fn shows_game_mods(&self) -> bool {
        match self.page_below() {
            Page::Room => self.is_rules_open(),
            Page::Games => self.host_form().is_some(),
            _ => false,
        }
    }

    /// What the author of a mod of the room or the host form published it as.
    fn published_as(&self, l: &ModLabel) -> Option<&ModVersion> {
        let by_author = self.known_versions().filter(|v| self.is_version_of(v, l));
        // the same files can be published under two ids, and taken down under one
        by_author.min_by_key(|v| (v.mod_id.is_none(), self.is_of_withdrawn(v)))
    }

    /// The description of a mod of the room or the host form, empty when none is known.
    pub(super) fn game_description(&self, l: &ModLabel) -> String {
        match (self.published_as(l), self.installed_mod(&l.digest)) {
            (Some(v), _) => v.description.clone(),
            (None, Some(m)) => clean_text(&m.manifest.description, DESCRIPTION_MAX),
            (None, None) => String::new(),
        }
    }

    /// A mod of the room or the host form, as its page shows it.
    fn game_mod(&self, d: &Digest) -> ModRow {
        let label = self.mod_label(d);
        let version = self.published_as(&label);
        let key = version.and_then(|v| {
            Some(ModKey {
                author: v.author,
                id: v.mod_id.clone()?,
            })
        });
        let listing = key
            .as_ref()
            .and_then(|k| self.newest_listing(&k.author, &k.id));
        let installed = self.installed_mod(d);
        ModRow {
            description: self.game_description(&label),
            topics: version.map(|v| v.topics.clone()).unwrap_or_default(),
            offer: Offer::Install,
            copies: installed
                .filter(|_| version.is_none())
                .map(|m| m.digest)
                .into_iter()
                .collect(),
            readme: listing.and_then(|l| l.readme.clone()),
            key,
            label,
        }
    }

    fn is_in_game(&self, d: &Digest) -> bool {
        let mut mods = self.room_mods().unwrap_or_default().iter();
        mods.any(|m| m.digest == *d && m.bans.is_empty())
    }

    fn open_game_mod(&mut self, d: Digest) -> Vec<Effect> {
        if !self.shows_game_mods() || !self.is_in_game(&d) {
            return Vec::new();
        }
        let row = Box::new(self.game_mod(&d));
        let key = row.key.clone();
        self.mods.withdrawing = None;
        self.mods.readme = Some(Readme {
            game: Some(d),
            ..Readme::of(row)
        });
        key.map(|k| self.ask_about(k)).unwrap_or_default()
    }

    /// Asks the relays for what the open page of a game's mod lacks. The room only names files,
    /// so unlike a mod of a list nothing of it may be here.
    fn ask_about(&mut self, key: ModKey) -> Vec<Effect> {
        let of = Subject::from(key.clone());
        let mut fx = vec![self.ask_comments(of.clone())];
        if self.tally(&of).is_none() {
            fx.extend(self.ask_marks(vec![of]));
        }
        if self.newest_listing(&key.author, &key.id).is_none() {
            fx.extend(self.ask_listing());
        }
        fx
    }

    fn ask_listing(&mut self) -> Option<Effect> {
        let r = self.mods.readme.as_mut()?;
        let key = r.row.as_ref()?.key.clone()?;
        r.listing = Loaded::Asking;
        Some(Effect::Mods(ModEffect::Listing(key)))
    }

    pub(super) fn got_listing(
        &mut self,
        of: &ModKey,
        result: Result<(Vec<ModListing>, Vec<ModVersion>), String>,
    ) {
        let answer = result.map(|(listings, versions)| self.learn_history(listings, versions));
        if let Some(r) = &mut self.mods.readme
            && r.row.as_ref().and_then(|m| m.key.as_ref()) == Some(of)
        {
            r.listing = answer.into();
        }
    }

    /// Closes the page of a game's mod with the list it lies over, or once the game plays without
    /// that version, and else puts in what the lobby has learned of the mod since.
    pub(super) fn keep_game_page(&mut self) -> Vec<Effect> {
        let shown = self.shows_game_mods();
        self.mods.readme.take_if(|r| r.game.is_some() != shown);
        let Some(d) = self.mods.readme.as_ref().and_then(|r| r.game) else {
            return Vec::new();
        };
        if !self.is_in_game(&d) {
            self.mods.readme = None;
            return Vec::new();
        }
        let now = self.game_mod(&d);
        let Some(r) = &mut self.mods.readme else {
            return Vec::new();
        };
        let before = r.row.replace(Box::new(now.clone()));
        let (key, readme) = before.map(|m| (m.key, m.readme)).unwrap_or_default();
        if readme != now.readme {
            r.body = now.readme.as_deref().map(Body::new);
        }
        if key == now.key {
            return Vec::new();
        }
        // an answer about the one before is for another page
        r.listing = Loaded::Ready(());
        now.key.map(|k| self.ask_about(k)).unwrap_or_default()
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
        } else if r.game.is_none() && versions.any(|d| self.installed_mod(&d).is_some()) {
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

    /// `owner/repo` of the GitHub repository a mod is published from, by its publisher's word.
    pub fn github_repo(&self, l: &ModLabel) -> Option<String> {
        let of = |v: &&_| self.is_version_of(v, l);
        let published = self.known_versions().filter(of);
        github_repo(published.max_by_key(|v| v.created_at)?)
    }

    /// The versions its author published before this one, the newest first.
    pub fn earlier_versions(&self, l: &ModLabel) -> Vec<String> {
        let this = self.known_versions().find(|v| self.is_version_of(v, l));
        let Some((author, Some(id))) = this.map(|v| (v.author, v.mod_id.clone())) else {
            return Vec::new();
        };
        let key = ModKey { author, id };
        // the same files can be published again later
        let came = |d: &Digest| self.first_published(&key, d);
        let at = came(&l.digest);
        let mut all: Vec<&ModVersion> = self
            .known_versions()
            .filter(|v| v.author == key.author && v.mod_id.as_ref() == Some(&key.id))
            .filter(|v| came(&v.digest) <= at)
            .collect();
        all.sort_by_cached_key(|v| (Reverse(came(&v.digest)), v.id));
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

    /// Closes the page of this mod.
    pub(super) fn close_page_of(&mut self, key: &ModKey) {
        let of = |r: &Readme| {
            r.row
                .as_ref()
                .is_some_and(|row| row.key.as_ref() == Some(key))
        };
        self.mods.readme.take_if(|r| of(r));
        for p in &mut self.trail.profiles {
            p.readme.take_if(|r| of(r));
        }
    }

    /// Where the page on the screen keeps its README.
    fn readme_place(&mut self) -> Option<&mut Option<Readme>> {
        match self.page {
            Page::Mods => Some(&mut self.mods.readme),
            Page::Room | Page::Games if self.shows_game_mods() => Some(&mut self.mods.readme),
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
        match msg {
            ReadmeMsg::OpenGame(d) => return self.open_game_mod(d),
            ReadmeMsg::Reload => return self.ask_listing().into_iter().collect(),
            _ => {}
        }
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
            self.mods.withdrawing = None;
            return of
                .map(|of| self.ask_comments(of.into()))
                .into_iter()
                .collect();
        }
        if matches!(msg, ReadmeMsg::Close) {
            *place = None;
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
