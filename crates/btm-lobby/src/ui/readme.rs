//! A mod's page, over the page it was opened on, with its README. That is Markdown by a stranger:
//! it stays in its frame, below what the lobby says of the mod, and loads and opens nothing by
//! itself.

use std::sync::Arc;

use btm_lobby::lobby::links::LinkMsg;
use btm_lobby::lobby::mods::{ModMsg, ModRow};
use btm_lobby::lobby::profile::Loaded;
use btm_lobby::lobby::readme::{Body, Readme, ReadmeMsg};
use btm_lobby::lobby::{Lobby, Msg};
use iced::widget::markdown::{self, HeadingLevel, Settings, Style, Text, Uri};
use iced::widget::text::{Span, Wrapping};
use iced::widget::{column, container, rich_text, row, scrollable, span, text};
use iced::{Alignment, Element, Fill, Font, Padding, Pixels, Theme};
use lobby_core::marks::Subject;
use lobby_core::mods::source_url;
use lobby_core::text::{clean_lines, clean_text, has_hidden_in_lines};

use super::selectable::selectable;
use super::{asked_to_uninstall, comments, covering, is_local, mod_actions, mod_author, row_title};
use crate::theme::{self, GAP, PAD, TEXT, button, quiet, small, strip, title};
use crate::worlds;

/// The most settings and versions a page names.
const NAMED_MAX: usize = 24;

fn act(m: ReadmeMsg) -> Msg {
    Msg::Mods(ModMsg::Readme(m))
}

fn ask(to: String) -> Msg {
    Msg::Link(LinkMsg::Ask(to))
}

/// The layer that shows `readme`; one covered by a profile only keeps its place.
pub(super) fn layer<'a>(
    lobby: &Lobby,
    readme: Option<&'a Readme>,
    covered: bool,
    narrow: bool,
) -> Element<'a, Msg> {
    let Some(r) = readme else {
        return column![].into();
    };
    if covered {
        return covering(column![column![], scrollable(column![])]);
    }
    let shown = lobby.page_mod(r);
    let key = shown.as_ref().and_then(|m| m.key.clone());
    let mut about = match &shown {
        Some(m) => facts(lobby, m, narrow),
        None => Vec::new(),
    };
    match &r.body {
        Some(b) => about.push(framed(b)),
        None if shown.as_ref().is_some_and(|m| is_local(lobby, m)) => {}
        None if r.listing == Loaded::Asking => {
            about.push(small("Asking the relays for its README…").into());
        }
        None if let Loaded::Failed(why) = &r.listing => about.push(
            row![
                selectable(text(format!("Could not read its README: {why}")).style(text::danger)),
                quiet("Try again").on_press(act(ReadmeMsg::Reload)),
            ]
            .spacing(GAP)
            .align_y(Alignment::Center)
            .wrap()
            .into(),
        ),
        None => about.push(small("The lobby has no README for this mod.").into()),
    }
    let question = shown.as_ref().and_then(|m| {
        let uninstall = asked_to_uninstall(lobby, m);
        uninstall.or_else(|| asked_to_withdraw(lobby, m, narrow))
    });
    let page = column![theme::light(head(lobby, shown.as_ref(), narrow), narrow)]
        .push(question.map(|q| theme::news(q, narrow)))
        .push(
            // the comments apart, so that their input keeps its place and focus when a fact comes in
            scrollable(
                strip(
                    column![theme::parts(about)]
                        .push(key.map(|k| comments::section(lobby, k.into(), narrow)))
                        .spacing(PAD),
                    narrow,
                )
                .padding([PAD, 0.0]),
            )
            .width(Fill)
            .height(Fill),
        );
    covering(page)
}

/// What stays in place while the rest scrolls: which mod this is, and whose.
fn head(lobby: &Lobby, m: Option<&ModRow>, narrow: bool) -> Element<'static, Msg> {
    let back = button("Back").on_press(act(ReadmeMsg::Close));
    let Some(m) = m else {
        let words = column![title("Preview"), text("Players see your README like this.")];
        return row![words.spacing(4.0).width(Fill), back]
            .align_y(Alignment::Center)
            .into();
    };
    let repo = lobby.github_repo(&m.label).map(|repo| {
        let page = format!("https://github.com/{repo}");
        theme::github_link(repo, ask(page))
    });
    let words = column![
        title(row_title(lobby, m)).wrapping(Wrapping::WordOrGlyph),
        mod_author(lobby, &m.label),
    ]
    .push(repo)
    .spacing(4.0)
    .width(Fill);
    let withdraw = lobby.can_withdraw(m).map(|id| -> Element<'static, Msg> {
        if lobby.taking_down() == Some(id.as_str()) {
            return small("Taking it down…").into();
        }
        let ask = ModMsg::AskWithdraw(Some(id));
        quiet("Take down").on_press(super::act(ask)).into()
    });
    let actions = row![mod_actions(lobby, m, false)]
        .push(withdraw)
        .push(back)
        .spacing(GAP * 3.0)
        .align_y(Alignment::Center);
    if narrow {
        return column![words, actions.wrap()].spacing(GAP).into();
    }
    row![words, actions]
        .spacing(GAP * 3.0)
        .align_y(Alignment::Center)
        .into()
}

/// The question whether to take down the player's own mod, when they are asked about it.
fn asked_to_withdraw(lobby: &Lobby, m: &ModRow, narrow: bool) -> Option<Element<'static, Msg>> {
    let id = lobby.can_withdraw(m)?;
    (lobby.withdrawing()? == id).then(|| {
        let says = format!(
            "Take down {} (id {id})? No player's list of mods will have it. Those who have it keep it, and games can still use it.",
            m.label.name
        );
        let answers = row![
            quiet("Keep").on_press(super::act(ModMsg::AskWithdraw(None))),
            button("Take down").on_press(super::act(ModMsg::Withdraw)),
        ]
        .spacing(GAP * 3.0)
        .align_y(Alignment::Center);
        if narrow {
            return column![text(says), answers].spacing(GAP).into();
        }
        row![text(says).width(Fill), answers]
            .spacing(GAP * 3.0)
            .align_y(Alignment::Center)
            .into()
    })
}

/// What the lobby knows of a mod, a named row each.
fn facts(lobby: &Lobby, m: &ModRow, narrow: bool) -> Vec<Element<'static, Msg>> {
    let mut out = Vec::new();
    let words = |s: String| selectable(text(s).wrapping(Wrapping::WordOrGlyph));
    if !m.description.is_empty() {
        let says = words(m.description.clone());
        out.push(theme::field("About", "", says, narrow));
    }
    if !m.topics.is_empty() {
        let tags = m.topics.iter().map(|t| theme::tag(t.name()));
        out.push(theme::field("Tags", "", row(tags).spacing(GAP), narrow));
    }
    let mut version = if m.copies.len() > 1 {
        some(lobby.versions_among(&m.copies))
    } else {
        m.label.version.clone()
    };
    if let Some(days) = lobby.published_days_ago(&m.label) {
        version += &format!(", published {}", days_ago(days));
    }
    let mut lines = column![words(version)].spacing(2.0);
    let others = lobby.earlier_versions(&m.label);
    if !others.is_empty() {
        lines = lines.push(selectable(small(format!("Before that: {}", some(others)))));
    }
    out.push(theme::field("Version", "", lines, narrow));
    if let Some(key) = m.key.clone().map(Subject::from)
        && let Some(t) = lobby.tally(&key)
    {
        let ours = t.downloads.circle;
        let downloads = row![theme::downloads(t.downloads.all, false)]
            .push((ours > 0).then(|| theme::downloads(ours, true)))
            .spacing(GAP * 3.0);
        out.push(theme::field("Downloads", "", downloads, narrow));
        let feedback = comments::feedback(lobby, &key);
        out.extend(feedback.map(|f| theme::field("Feedback", "", f, narrow)));
    }
    let installed = lobby.installed_mod(&m.label.digest);
    if let Some(manifest) = installed.map(|i| &i.manifest) {
        let all = manifest.settings.iter().chain(&manifest.client_settings);
        let names: Vec<String> = all
            .map(|s| clean_text(&s.name.replace('_', " "), 64))
            .collect();
        if !names.is_empty() {
            out.push(theme::field("Settings", "", words(some(names)), narrow));
        }
    }
    out
}

pub(super) fn days_ago(days: u64) -> String {
    match days {
        0 => "today".into(),
        1 => "yesterday".into(),
        n => format!("{n} days ago"),
    }
}

fn some(mut names: Vec<String>) -> String {
    let more = names.len() > NAMED_MAX;
    names.truncate(NAMED_MAX);
    names.join(", ") + if more { "…" } else { "" }
}

/// A README, in its frame.
fn framed(b: &Body) -> Element<'_, Msg> {
    column![theme::section("README"), body(b),]
        .spacing(GAP)
        .into()
}

fn body(body: &Body) -> Element<'_, Msg> {
    let shown: Element<'_, Msg> = match body {
        Body::Markdown(content) => markdown::view_with(content.items(), settings(), &Reader),
        Body::Plain(s) => selectable(text(s).size(TEXT).wrapping(Wrapping::WordOrGlyph)),
    };
    container(shown)
        .padding(PAD)
        .width(Fill)
        .clip(true)
        .style(theme::foreign)
        .into()
}

fn settings() -> Settings {
    // iced's links have the colour of the main button, which is too dark for words
    let style = Style {
        link_color: worlds::world().mark,
        ..Style::from(worlds::theme())
    };
    Settings {
        h1_size: Pixels(22.0),
        h2_size: Pixels(19.0),
        h3_size: Pixels(17.0),
        h4_size: Pixels(16.0),
        h5_size: Pixels(TEXT),
        h6_size: Pixels(TEXT),
        code_size: Pixels(13.0),
        ..Settings::with_text_size(TEXT, style)
    }
}

struct Reader;

impl<'a> markdown::Viewer<'a, Msg> for Reader {
    fn on_link_click(to: Uri) -> Msg {
        ask(to)
    }

    fn heading(
        &self,
        settings: Settings,
        level: &'a HeadingLevel,
        text: &'a Text,
        _: usize,
    ) -> Element<'a, Msg> {
        let size = match level {
            HeadingLevel::H1 => settings.h1_size,
            HeadingLevel::H2 => settings.h2_size,
            HeadingLevel::H3 => settings.h3_size,
            HeadingLevel::H4 => settings.h4_size,
            HeadingLevel::H5 => settings.h5_size,
            HeadingLevel::H6 => settings.h6_size,
        };
        words(visible(text.spans(settings.style)), size)
    }

    fn paragraph(&self, settings: Settings, text: &Text) -> Element<'a, Msg> {
        words(visible(text.spans(settings.style)), settings.text_size)
    }

    /// The image's own words and a link to it: loading it would tell its host who reads this.
    fn image(&self, settings: Settings, url: &'a Uri, _: &'a str, alt: &Text) -> Element<'a, Msg> {
        let mut spans = visible(alt.spans(settings.style)).to_vec();
        if !spans.is_empty() {
            spans.push(span(" "));
        }
        let mark = span("[image]");
        spans.push(if source_url(url).is_some() {
            mark.color(settings.style.link_color).link(url.clone())
        } else {
            mark
        });
        words(spans.into(), settings.text_size)
    }

    fn code_block(
        &self,
        settings: Settings,
        _: Option<&'a str>,
        code: &'a str,
        _: &'a [Text],
    ) -> Element<'a, Msg> {
        container(selectable(
            text(code.trim_end())
                .size(settings.code_size)
                .font(Font::MONOSPACE)
                .wrapping(Wrapping::WordOrGlyph),
        ))
        .padding(GAP)
        .width(Fill)
        .style(|theme: &Theme| {
            container::background(theme.extended_palette().background.weakest.color)
        })
        .into()
    }
}

fn words<'a>(spans: Arc<[Span<'static, Uri>]>, size: Pixels) -> Element<'a, Msg> {
    rich_text(spans)
        .size(size)
        .wrapping(Wrapping::WordOrGlyph)
        .on_link_click(ask)
        .into()
}

/// Markdown can spell a hidden character, as `&#x202E;`, which only its parser turns into one.
/// The box around inline code goes too: it would look like one of the lobby's badges, and iced
/// looks for its place in the whole paragraph each time it draws.
fn visible(spans: Arc<[Span<'static, Uri>]>) -> Arc<[Span<'static, Uri>]> {
    if !spans
        .iter()
        .any(|s| s.highlight.is_some() || has_hidden_in_lines(&s.text))
    {
        return spans;
    }
    let clean = |s: &Span<'static, Uri>| Span {
        text: clean_lines(&s.text).into(),
        highlight: None,
        padding: Padding::ZERO,
        ..s.clone()
    };
    spans.iter().map(clean).collect()
}

#[cfg(test)]
mod tests {
    use iced::widget::markdown::{Content, Item};

    use super::*;

    #[test]
    fn a_character_spelled_out_is_hidden_too() {
        let content = Content::parse("a&#x202E;b&rlm;c &amp; d");
        let [Item::Paragraph(text)] = content.items() else {
            panic!("{:?}", content.items());
        };
        let raw = text.spans(settings().style);
        assert!(raw.iter().any(|s| s.text.contains('\u{202E}')));
        let shown: String = visible(raw).iter().map(|s| s.text.to_string()).collect();
        assert_eq!(shown, "abc & d");
    }

    #[test]
    fn links_are_readable_in_every_world() {
        for w in &worlds::WORLDS {
            let c = w.mark.relative_contrast(w.ground);
            assert!(c >= 4.5, "{}: {c:.2}", w.name);
        }
    }

    #[test]
    fn inline_code_has_no_box() {
        let content = Content::parse("press `Ctrl+B`");
        let [Item::Paragraph(text)] = content.items() else {
            panic!("{:?}", content.items());
        };
        let raw = text.spans(settings().style);
        assert!(raw.iter().any(|s| s.highlight.is_some()));
        assert!(visible(raw).iter().all(|s| s.highlight.is_none()));
    }
}
