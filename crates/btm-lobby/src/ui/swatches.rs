//! A pick list whose open menu shows a colour beside each option. iced's menu draws only text, so
//! this draws the colours over it, in the space its padding leaves.

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Renderer as _, Shell, Widget, mouse, overlay, renderer};
use iced::{
    Border, Color, Element, Event, Length, Point, Rectangle, Renderer, Size, Theme, Vector,
};

/// `list` with these colours in its menu, one for each option and in their order; `None` for an
/// option that isn't a colour.
pub fn with_swatches<'a, M: 'a>(
    list: impl Into<Element<'a, M>>,
    colors: Vec<Option<Color>>,
    size: f32,
    left: f32,
) -> Element<'a, M> {
    Element::new(Swatched {
        list: list.into(),
        colors,
        size,
        left,
    })
}

struct Swatched<'a, M> {
    list: Element<'a, M>,
    colors: Vec<Option<Color>>,
    size: f32,
    /// From the menu's edge to a swatch.
    left: f32,
}

impl<M> Widget<M, Theme, Renderer> for Swatched<'_, M> {
    fn size(&self) -> Size<Length> {
        self.list.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.list.as_widget().size_hint()
    }

    fn tag(&self) -> tree::Tag {
        self.list.as_widget().tag()
    }

    fn state(&self) -> tree::State {
        self.list.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.list.as_widget().children()
    }

    fn diff(&self, tree: &mut Tree) {
        self.list.as_widget().diff(tree);
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.list.as_widget_mut().layout(tree, renderer, limits)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let list = self.list.as_widget();
        list.draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        let list = self.list.as_widget_mut();
        list.operate(tree, layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        self.list.as_widget_mut().update(
            tree, event, layout, cursor, renderer, clipboard, shell, viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        let list = self.list.as_widget();
        list.mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, Theme, Renderer>> {
        let list = self.list.as_widget_mut();
        let menu = list.overlay(tree, layout, renderer, viewport, translation)?;
        Some(overlay::Element::new(Box::new(Menu {
            menu,
            colors: &self.colors,
            size: self.size,
            left: self.left,
        })))
    }
}

struct Menu<'a, M> {
    menu: overlay::Element<'a, M, Theme, Renderer>,
    colors: &'a [Option<Color>],
    size: f32,
    left: f32,
}

impl<M> overlay::Overlay<M, Theme, Renderer> for Menu<'_, M> {
    fn layout(&mut self, renderer: &Renderer, bounds: Size) -> layout::Node {
        self.menu.as_overlay_mut().layout(renderer, bounds)
    }

    fn draw(
        &self,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
    ) {
        let menu = self.menu.as_overlay();
        menu.draw(renderer, theme, style, layout, cursor);
        let shown = layout.bounds();
        let Some(options) = layout.children().next().map(|l| l.bounds()) else {
            return;
        };
        // A menu too tall for the window scrolls, and doesn't say how far.
        if options.height > shown.height + 0.5 {
            return;
        }
        let height = options.height / self.colors.len() as f32;
        // between the text and the background, to be seen on the option under the pointer too
        let base = theme.extended_palette().background.base;
        let mix = |a: f32, b: f32| (a + b) / 2.0;
        let edge = Color::from_rgb(
            mix(base.text.r, base.color.r),
            mix(base.text.g, base.color.g),
            mix(base.text.b, base.color.b),
        );
        renderer.with_layer(shown, |renderer| {
            for (i, color) in self.colors.iter().enumerate() {
                let Some(color) = color else { continue };
                let middle = options.y + height * (i as f32 + 0.5);
                let at = Point::new(options.x + self.left, (middle - self.size / 2.0).round());
                let quad = renderer::Quad {
                    bounds: Rectangle::new(at, Size::new(self.size, self.size)),
                    border: Border {
                        color: edge,
                        width: 2.0,
                        radius: 0.into(),
                    },
                    ..renderer::Quad::default()
                };
                renderer.fill_quad(quad, *color);
            }
        });
    }

    fn operate(&mut self, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        let menu = self.menu.as_overlay_mut();
        menu.operate(layout, renderer, operation);
    }

    fn update(
        &mut self,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
    ) {
        let menu = self.menu.as_overlay_mut();
        menu.update(event, layout, cursor, renderer, clipboard, shell);
    }

    fn mouse_interaction(
        &self,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        let menu = self.menu.as_overlay();
        menu.mouse_interaction(layout, cursor, renderer)
    }

    fn index(&self) -> f32 {
        self.menu.as_overlay().index()
    }
}
