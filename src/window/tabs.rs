//! The tabs of open requests, and the line at the bottom

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::assets::IconName as Icons;
use gpui_kit::component::button::*;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::library::{buttons, trash};
use super::{CloseTab, Main, NewRequest, SaveRequest, method_label};
use crate::form::CONTROL;
use crate::history;
use crate::project::{Opened, is_draft, is_run, method_and_url, owner_of, short_path};
use crate::space;
use crate::system::TRASH;
use crate::update::{CHANGES, DOWNLOADS, Update, VERSION};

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

    /// What isn't saved in a collection is only in its tab, so all of it has one
    pub(super) fn open_drafts(&mut self) {
        let Some(opened) = self.opened.clone() else {
            return;
        };
        for node in self.nodes.iter().filter(|node| is_draft(&node.id)) {
            let space = &mut self.state.spaces[self.state.active];
            if !space.tabs.contains(&node.id) && !space::is_untouched(&opened, &node.id) {
                space.tabs.push(node.id.clone());
            }
        }
    }

    /// Whether somebody could want to save it. An empty one isn't worth a mark.
    fn is_unsaved(&self, id: &str) -> bool {
        let is_touched = |opened: &Arc<Opened>| !space::is_untouched(opened, id);
        is_draft(id) && self.opened.as_ref().is_some_and(is_touched)
    }

    /// Whether nothing is lost with an unsaved request: it is empty, or in the history as it is now
    fn is_kept(&self, id: &str) -> bool {
        if self.unsaved.contains_key(id) || self.stuck.contains_key(id) {
            return false;
        }
        let opened = self.opened.as_ref();
        let Some((opened, text)) = opened.and_then(|it| Some((it, it.text(id)?))) else {
            return true;
        };
        let last = self.history.iter().find(|sent| sent.request == id);
        let last = || history::load(&self.space().history(), last?.id);
        space::is_untouched(opened, id) || last().is_some_and(|last| last.text == *text)
    }

    /// Closes tabs, and asks when something would be lost with them
    pub(super) fn close_tabs(
        &mut self,
        is_closed: impl Fn(&str) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let closed = self.space().tabs.iter().filter(|tab| is_closed(tab));
        let closed: Rc<HashSet<String>> = Rc::new(closed.cloned().collect());
        let lost = closed.iter().filter(|id| is_draft(id) && !self.is_kept(id));
        let lost: Vec<_> = lost.cloned().collect();
        let Some(first) = lost.first().cloned() else {
            return self.close_now(&closed, window, cx);
        };
        if window.has_active_dialog(cx) {
            return;
        }
        let name = super::name_of_node(&self.nodes, &first).unwrap_or_default();
        let (title, text) = match lost.len() {
            1 => (
                format!("Move “{name}” to the {TRASH}?"),
                "It isn't in a collection, and you haven't sent it as it is now.",
            ),
            count => (
                format!("Move {count} requests to the {TRASH}?"),
                "They aren't in a collection, and you haven't sent them as they are now.",
            ),
        };
        let (main, is_one) = (cx.entity().downgrade(), lost.len() == 1);
        window.open_dialog(cx, move |dialog, _, _| {
            let (close, closed) = (main.clone(), closed.clone());
            let save = is_one.then(|| {
                let (main, id) = (main.clone(), SharedString::from(first.clone()));
                Button::new("save-first")
                    .h(CONTROL)
                    .ghost()
                    .label("Save…")
                    .on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        main.update(cx, |main, cx| {
                            main.select(id.clone(), window, cx);
                            main.save_request(&SaveRequest, window, cx);
                        })
                        .ok();
                    })
            });
            dialog
                .title(title.clone())
                .w(px(440.))
                .child(text)
                .footer(buttons(format!("Move to {TRASH}"), save))
                .on_ok(move |_, window, cx| {
                    close
                        .update(cx, |main, cx| main.close_now(&closed, window, cx))
                        .is_ok()
                })
        });
    }

    fn close_now(&mut self, closed: &HashSet<String>, window: &mut Window, cx: &mut Context<Self>) {
        let is_closed = |tab: &str| closed.contains(tab);
        for id in closed.iter().filter(|id| is_draft(id)) {
            let is_kept = self.is_kept(id);
            self.unsaved.remove(id.as_str());
            self.stuck.remove(id.as_str());
            let id = id.clone();
            let work = move |opened: &Opened| {
                // Its file can be gone already
                if opened.text(&id).is_some() {
                    let remove = if is_kept { space::delete_file } else { trash };
                    space::remove(opened, &id, &remove)?;
                }
                Ok(None)
            };
            self.run(None, false, work, window, cx);
        }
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
                        .when(self.is_unsaved(id), |tab| {
                            tab.child(
                                div()
                                    .id("not-saved")
                                    .tooltip(|window, cx| {
                                        Tooltip::new("Not saved in a collection. ⌘S saves it.")
                                            .build(window, cx)
                                    })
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
        } else if self.past.is_none()
            && self.selected.as_ref().is_some_and(|id| self.is_unsaved(id))
        {
            (cx.theme().primary, "Not saved in a collection")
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
            .children((self.is_updated && self.update.is_none()).then(|| {
                Button::new("whats-new")
                    .link()
                    .xsmall()
                    .label(format!("What's new in {VERSION}"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.is_updated = false;
                        cx.open_url(CHANGES);
                        cx.notify();
                    }))
            }))
            .children(self.update.as_ref().map(|update| {
                let (version, changes) = (update.version(), update.changes());
                let button = Button::new("update").link().xsmall();
                h_flex()
                    .gap_3()
                    .child(
                        Button::new("update-changes")
                            .link()
                            .xsmall()
                            .label("What's new")
                            .on_click(move |_, _, cx| cx.open_url(&changes)),
                    )
                    .child(match update {
                        Update::Ready(_) => button
                            .label(format!("Restart to update to {version}"))
                            .on_click(cx.listener(|this, _, _, cx| this.restart_to_update(cx))),
                        Update::ByHand { .. } => button
                            .label(format!("PingPong {version} is there"))
                            .on_click(|_, _, cx| cx.open_url(DOWNLOADS)),
                    })
            }))
            .children(shown)
            .children(answer.map(|answer| answer.charset()))
    }
}
