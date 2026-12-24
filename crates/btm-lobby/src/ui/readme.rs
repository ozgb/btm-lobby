//! A mod's README, over the page it was opened on. It is Markdown by a stranger: it stays in its
//! frame, below what the lobby says of the mod, and loads and opens nothing by itself.

use std::sync::Arc;

use btm_lobby::lobby::mods::ModMsg;
use btm_lobby::lobby::readme::{Body, Link, Readme, ReadmeMsg};
use btm_lobby::lobby::{Lobby, Msg};
use iced::widget::markdown::{self, HeadingLevel, Settings, Style, Text, Uri};
use iced::widget::text::{Span, Wrapping};
use iced::widget::{column, container, rich_text, row, scrollable, span, text};
use iced::{Alignment, Element, Fill, Font, Padding, Pixels, Theme};
use lobby_core::mods::source_url;
use lobby_core::text::{clean_lines, has_hidden_in_lines};

use super::{covering, mod_author, mod_title, over_landscape};
use crate::theme::{self, GAP, PAD, TEXT, button, quiet, small, strip, title};
use crate::worlds;

fn act(m: ReadmeMsg) -> Msg {
    Msg::Mods(ModMsg::Readme(m))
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
        return covering(column![column![], over_landscape(scrollable(column![]))]);
    }
    let framed = strip(body(&r.body), narrow).padding([PAD, 0.0]);
    let mut page = column![
        theme::light(head(lobby, r), narrow),
        over_landscape(scrollable(framed)),
    ];
    if let Some(l) = &r.link {
        page = page.push(theme::news(link(l), narrow));
    }
    covering(page)
}

fn head(lobby: &Lobby, r: &Readme) -> Element<'static, Msg> {
    let (name, whose) = match lobby.readme_label(r) {
        Some(l) => (mod_title(&l), mod_author(lobby, &l)),
        None => (
            "Preview".to_string(),
            text("Players see your README like this.").into(),
        ),
    };
    row![
        column![
            title(name).wrapping(Wrapping::WordOrGlyph),
            whose,
            small("The README in the frame is the author's own text. btm-lobby hasn't checked it."),
        ]
        .spacing(4.0)
        .width(Fill),
        button("Back").on_press(act(ReadmeMsg::Close)),
    ]
    .spacing(GAP * 3.0)
    .align_y(Alignment::Center)
    .into()
}

fn body(body: &Body) -> Element<'_, Msg> {
    let shown: Element<'_, Msg> = match body {
        Body::Markdown(content) => markdown::view_with(content.items(), settings(), &Reader),
        Body::Plain(s) => text(s).size(TEXT).wrapping(Wrapping::WordOrGlyph).into(),
    };
    container(shown)
        .padding(PAD)
        .width(Fill)
        .clip(true)
        .style(theme::foreign)
        .into()
}

fn link(l: &Link) -> Element<'_, Msg> {
    let close = |label| quiet(label).on_press(act(ReadmeMsg::CloseLink));
    let address = |s: String| text(s).wrapping(Wrapping::Glyph);
    match l {
        Link::Asking(url) => column![
            text(format!(
                "Open {} in your browser?",
                url.host_str().unwrap_or_default()
            ))
            .wrapping(Wrapping::WordOrGlyph),
            address(url.to_string()),
            row![
                button("Open").on_press(act(ReadmeMsg::OpenLink)),
                quiet("Copy").on_press(act(ReadmeMsg::CopyLink)),
                close("Cancel"),
            ]
            .spacing(GAP * 3.0)
            .align_y(Alignment::Center),
        ],
        Link::Refused(to) => column![
            text("The lobby opens only links to web addresses. This one leads to:"),
            address(to.clone()),
            close("Close"),
        ],
    }
    .spacing(GAP)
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
        act(ReadmeMsg::Link(to))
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
        container(
            text(code.trim_end())
                .size(settings.code_size)
                .font(Font::MONOSPACE)
                .wrapping(Wrapping::WordOrGlyph),
        )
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
        .on_link_click(|to| act(ReadmeMsg::Link(to)))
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
