//! How the lists that drop down look, and the border of what has the focus. The same as in the web app.

use std::rc::Rc;

use gpui_kit::assets::IconName as Icons;
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

type Act = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// One line of a menu
pub struct Row {
    label: SharedString,
    icon: Option<Icons>,
    /// Whether it has a dot in front, and whether that is filled
    dot: Option<bool>,
    keys: Option<&'static str>,
    is_checked: bool,
    is_danger: bool,
    is_off: bool,
    act: Option<Act>,
}

pub fn row(label: impl Into<SharedString>) -> Row {
    Row {
        label: label.into(),
        icon: None,
        dot: None,
        keys: None,
        is_checked: false,
        is_danger: false,
        is_off: false,
        act: None,
    }
}

impl Row {
    pub fn icon(mut self, icon: Icons) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn dot(mut self, is_filled: bool) -> Self {
        self.dot = Some(is_filled);
        self
    }

    pub fn keys(mut self, keys: &'static str) -> Self {
        self.keys = Some(keys);
        self
    }

    pub fn checked(mut self, is_checked: bool) -> Self {
        self.is_checked = is_checked;
        self
    }

    pub fn danger(mut self) -> Self {
        self.is_danger = true;
        self
    }

    pub fn disabled(mut self, is_off: bool) -> Self {
        self.is_off = is_off;
        self
    }

    pub fn on_click(mut self, act: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.act = Some(Rc::new(act));
        self
    }
}

/// The mark of an environment
pub fn dot(is_filled: bool, cx: &App) -> Div {
    let dot = div().size_2().flex_none().rounded_full();
    if is_filled {
        dot.bg(cx.theme().success_foreground)
    } else {
        dot.border_1().border_color(cx.theme().muted_foreground)
    }
}

impl From<Row> for PopupMenuItem {
    fn from(row: Row) -> Self {
        let Row {
            label,
            icon,
            dot: mark,
            keys,
            is_checked,
            is_danger,
            is_off,
            act,
        } = row;
        let spoken = match is_checked {
            true => format!("{label}, chosen").into(),
            false => label.clone(),
        };
        let item = PopupMenuItem::element(move |_, cx| {
            let is_red = is_danger && !is_off;
            h_flex()
                .flex_1()
                .min_w_0()
                .h(px(28.))
                .gap_2()
                .text_size(cx.theme().font_size)
                .when(is_red, |row| row.text_color(cx.theme().danger_foreground))
                .children(icon.map(|icon| Icon::new(icon).small()))
                .children(mark.map(|is_filled| dot(is_filled, cx)))
                // The menu doesn't make it shorter by itself
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .max_w(px(280.))
                        .truncate()
                        .child(label.clone()),
                )
                .children(
                    keys.and_then(|keys| Keystroke::parse(keys).ok())
                        .map(Kbd::new),
                )
                .when(is_checked, |row| {
                    let mark = Icon::new(IconName::Check).small();
                    row.child(mark.text_color(cx.theme().ring))
                })
        });
        let item = item.accessibility_label(spoken).disabled(is_off);
        match act {
            Some(act) => item.on_click(move |event, window, cx| act(event, window, cx)),
            None => item,
        }
    }
}

/// The border around a field that has none of its own, while somebody types in it. Its place has to be `relative`.
#[derive(IntoElement)]
pub struct FocusBorder {
    pub field: FocusHandle,
    /// Whether it is there all the time, in gray. What is around the field then needs a border without a color,
    /// because that is drawn over this one.
    pub is_frame: bool,
}

impl RenderOnce for FocusBorder {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let is_focused = self.field.is_focused(window);
        div().when(is_focused || self.is_frame, |border| {
            border
                .absolute()
                .inset(px(if self.is_frame { -1. } else { 0. }))
                .border_1()
                .border_color(if is_focused {
                    cx.theme().ring
                } else {
                    cx.theme().input
                })
                .when(self.is_frame, |border| border.rounded(cx.theme().radius))
        })
    }
}
