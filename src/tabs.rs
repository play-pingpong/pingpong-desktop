//! A row of names to switch between, as in the web app. The one of the kit has a gray line under all of them.

use std::rc::Rc;

use gpui_kit::base::{Tab, Tabs};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

type Pick = Rc<dyn Fn(&usize, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct TabRow {
    id: &'static str,
    names: Vec<SharedString>,
    selected: usize,
    is_small: bool,
    pick: Pick,
}

/// Fills the height of what it is in, so its line is right above the border of that
pub fn tab_row<N: Into<SharedString>>(
    id: &'static str,
    names: impl IntoIterator<Item = N>,
    selected: usize,
    pick: impl Fn(&usize, &mut Window, &mut App) + 'static,
) -> TabRow {
    TabRow {
        id,
        names: names.into_iter().map(Into::into).collect(),
        selected,
        is_small: false,
        pick: Rc::new(pick),
    }
}

impl TabRow {
    /// Where many names have little room
    pub fn small(mut self) -> Self {
        self.is_small = true;
        self
    }
}

impl RenderOnce for TabRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let (selected, count) = (self.selected, self.names.len());
        let (gap, size) = match self.is_small {
            true => (px(12.), px(12.)),
            false => (px(16.), px(13.)),
        };
        let theme = cx.theme();
        let (quiet, text, line) = (theme.muted_foreground, theme.foreground, theme.primary);
        let accent = theme.accent;
        let tabs = self.names.into_iter().enumerate().map(|(index, name)| {
            let pick = self.pick.clone();
            let is_selected = index == selected;
            Tab::new((self.id, index))
                .relative()
                .flex_none()
                .h_full()
                .text_color(if is_selected { text } else { quiet })
                .hover(|tab| tab.text_color(text))
                .focus_visible(|tab| tab.bg(accent))
                .selected(is_selected)
                .set_position(index + 1, count)
                .accessibility_label(name.clone())
                .on_click(move |_, window, cx| pick(&index, window, cx))
                .child(name)
                .when(is_selected, |tab| {
                    tab.child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .right_0()
                            .h(px(2.))
                            .bg(line),
                    )
                })
        });
        let tabs: Vec<_> = tabs.collect();
        Tabs::new(self.id)
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .gap(gap)
            .text_size(size)
            .overflow_x_scroll()
            .children(tabs)
    }
}
