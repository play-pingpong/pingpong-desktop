//! The tabs of open requests, and the line at the bottom

use gpui_kit::assets::IconName as Icons;
use gpui_kit::component::button::*;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{CloseTab, Main, NewRequest, method_label};
use crate::project::{is_draft, is_run, method_and_url, owner_of, short_path};
use crate::space;

impl Main {
    /// Looking through the list uses one tab for all, until somebody works with the request in it
    pub(super) fn open_tab(&mut self, id: &SharedString) {
        if self.space().tabs.iter().any(|tab| *tab == **id) {
            return;
        }
        let loose = self.loose.take();
        let stays = is_draft(id) || is_run(id);
        let tabs = &mut self.space_mut().tabs;
        let place = tabs
            .iter()
            .position(|tab| loose.as_deref() == Some(tab.as_str()));
        match place {
            Some(place) if !stays => tabs[place] = id.to_string(),
            _ => tabs.push(id.to_string()),
        }
        self.loose = if stays { loose } else { Some(id.clone()) };
    }

    pub(super) fn keep_tab(&mut self, id: &SharedString) {
        if self.loose.as_ref() == Some(id) {
            self.loose = None;
        }
    }

    /// Closes tabs. What isn't saved in a collection yet stays in the list.
    pub(super) fn close_tabs(
        &mut self,
        is_closed: impl Fn(&str) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selected = self.selected.clone().unwrap_or_default();
        let tabs = std::mem::take(&mut self.space_mut().tabs);
        let place = tabs.iter().position(|tab| *tab == *selected).unwrap_or(0);
        let before = tabs[..place.min(tabs.len())]
            .iter()
            .filter(|tab| !is_closed(tab))
            .count();
        let kept: Vec<_> = tabs.into_iter().filter(|tab| !is_closed(tab)).collect();
        let next = kept.get(before).or(kept.last()).cloned();
        self.space_mut().tabs = kept;
        self.drop_runs();
        self.remember();
        if is_closed(&selected) {
            match next {
                Some(next) => self.select(next.into(), window, cx),
                None => self.new_request(&NewRequest, window, cx),
            }
        }
        cx.notify();
    }

    pub(super) fn close_tab(&mut self, _: &CloseTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.past.is_some() {
            self.close_past(cx);
            return self.show_answer(window, cx);
        }
        let selected = self.selected.clone();
        match selected {
            Some(id) if self.space().tabs.len() > 1 => {
                self.close_tabs(|tab| *tab == *id, window, cx)
            }
            _ => window.remove_window(),
        }
    }

    pub(super) fn tabs(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let opened = self.opened.as_ref();
        let tabs = self.space().tabs.iter().enumerate().map(|(index, id)| {
            let request = opened.and_then(|opened| opened.request(id));
            let (method, url) = request.map(method_and_url).unwrap_or_default();
            let name = request.and_then(|request| request.info.name.clone());
            let is_settings = opened.is_some_and(|opened| opened.is_settings(id));
            let owner = || super::name_of_node(&self.nodes, owner_of(id)).unwrap_or_default();
            let name = if is_run(id) {
                format!("Run {}", owner())
            } else if is_settings {
                owner()
            } else {
                name.unwrap_or_else(|| short_path(&url))
            };
            let is_active = self.past.is_none() && self.selected.as_deref() == Some(id.as_str());
            let is_loose = self.loose.as_deref() == Some(id.as_str());
            let (open, close) = (SharedString::from(id.clone()), id.clone());
            let (main, others) = (cx.entity().downgrade(), id.clone());
            let copied = opened.and_then(|opened| opened.text(id));
            let copied = copied.filter(|_| !is_settings).cloned();
            h_flex()
                .id(("tab", index))
                .relative()
                .flex_none()
                .h_full()
                .max_w(px(220.))
                .pr_1()
                .border_1()
                .border_color(gpui_kit::transparent_black())
                .rounded_t(cx.theme().radius)
                .when(is_active, |tab| {
                    tab.border_color(cx.theme().border)
                        .bg(cx.theme().muted)
                        .child(
                            div()
                                .absolute()
                                .bottom_0()
                                .left_0()
                                .right_0()
                                .h(px(2.))
                                .bg(cx.theme().primary),
                        )
                })
                .child(
                    Button::new(("open-tab", index))
                        .ghost()
                        .small()
                        .min_w_0()
                        .accessibility_label(format!("Tab {name}"))
                        .child(if is_run(id) {
                            Icon::new(Icons::Play).into_any_element()
                        } else if is_settings {
                            IconName::Settings.into_any_element()
                        } else {
                            method_label(&method, cx).into_any_element()
                        })
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .when(is_loose, |it| it.italic())
                                .child(name.clone()),
                        )
                        .when(is_draft(id), |tab| {
                            tab.child(
                                div()
                                    .size(px(6.))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(cx.theme().primary),
                            )
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            // A click on the tab that is open already keeps it
                            if this.past.is_none() && this.selected.as_ref() == Some(&open) {
                                this.keep_tab(&open);
                                return cx.notify();
                            }
                            this.close_past(cx);
                            this.select(open.clone(), window, cx);
                            this.show_answer(window, cx);
                        })),
                )
                .child(
                    Button::new(("close-tab", index))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Close)
                        .accessibility_label(format!("Close {name}"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.close_tabs(|tab| *tab == close, window, cx)
                        })),
                )
                .context_menu(move |menu, _, _| {
                    let (close, all, copy) = (main.clone(), main.clone(), main.clone());
                    let (others, copied) = (others.clone(), copied.clone());
                    menu.item(
                        PopupMenuItem::new("Duplicate")
                            .disabled(copied.is_none())
                            .on_click(move |_, window, cx| {
                                let Some(text) = copied.clone() else { return };
                                let work =
                                    move |opened: &_| space::copy_of(opened, &text).map(Some);
                                copy.update(cx, |main, cx| main.run(None, false, work, window, cx))
                                    .ok();
                            }),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new("Close Others").on_click(move |_, window, cx| {
                            close
                                .update(cx, |main, cx| {
                                    main.close_tabs(|tab| *tab != others, window, cx)
                                })
                                .ok();
                        }),
                    )
                    .item(
                        PopupMenuItem::new("Close All").on_click(move |_, window, cx| {
                            all.update(cx, |main, cx| main.close_tabs(|_| true, window, cx))
                                .ok();
                        }),
                    )
                })
        });
        let tabs: Vec<_> = tabs.collect();
        h_flex()
            .h(px(40.))
            .flex_none()
            .pt_1()
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .id("tabs")
                    .h_full()
                    .min_w_0()
                    .gap_1()
                    .overflow_x_scroll()
                    .children(tabs),
            )
            .child(
                Button::new("new-tab")
                    .ghost()
                    .small()
                    .icon(IconName::Plus)
                    .tooltip_with_action("New request", &NewRequest, None)
                    .accessibility_label("New request in a tab")
                    .on_click(
                        cx.listener(|this, _, window, cx| {
                            this.new_request(&NewRequest, window, cx)
                        }),
                    ),
            )
    }

    pub(super) fn status(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let is_saving = self.is_working || !self.unsaved.is_empty();
        let (color, text) = if !self.stuck.is_empty() {
            (cx.theme().warning_foreground, "Not everything is saved")
        } else if is_saving {
            (cx.theme().muted_foreground, "Saving…")
        } else {
            (cx.theme().success_foreground, "Everything is saved")
        };
        let answer = self.answer().filter(|answer| !answer.shown.text.is_empty());
        let is_raw = self.is_raw;
        let main = cx.entity().downgrade();
        let shown = answer.map(|answer| {
            if !answer.shown.is_json {
                return div().child("Text").into_any_element();
            }
            let names = ["JSON", "As received"];
            Button::new("show-as")
                .ghost()
                .xsmall()
                .dropdown_caret(true)
                .label(names[usize::from(is_raw)])
                .accessibility_label(format!(
                    "Show the response as {}",
                    names[usize::from(is_raw)]
                ))
                .dropdown_menu(move |menu, _, _| {
                    [false, true].into_iter().fold(menu, |menu, raw| {
                        let main = main.clone();
                        let item = crate::menu::row(names[usize::from(raw)]).checked(raw == is_raw);
                        menu.item(item.on_click(move |_, window, cx| {
                            main.update(cx, |main, cx| {
                                main.is_raw = raw;
                                main.show_answer(window, cx);
                            })
                            .ok();
                        }))
                    })
                })
                .into_any_element()
        });
        h_flex()
            .h(px(30.))
            .flex_none()
            .px_3()
            .gap_3()
            .border_t_1()
            .border_color(cx.theme().border)
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(
                h_flex()
                    .flex_1()
                    .gap_2()
                    .child(div().size_2().rounded_full().bg(color))
                    .child(text),
            )
            .children(self.update.as_ref().map(|version| {
                Button::new("update")
                    .link()
                    .xsmall()
                    .label(format!("PingPong {version} is there"))
                    .on_click(|_, _, cx| cx.open_url(crate::update::DOWNLOADS))
            }))
            .children(shown)
            .children(answer.map(|answer| answer.charset()))
    }
}
