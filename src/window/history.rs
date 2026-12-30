//! The list beside the collections: what was sent from this project, and what came back

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::assets::IconName as Icons;
use gpui_kit::component::button::*;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _, StyledExt as _,
    WindowExt as _, h_flex, v_flex, v_virtual_list,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use pingpong_core::{Outcome, StepResult};

use super::library::{Job, Source, buttons};
use super::run::plural;
use super::{EDGE, List, Main, Results, SaveRequest, method_label};
use crate::form::{CONTROL, editor};
use crate::history::{self, Brief, Past};
use crate::project::{Answer, Opened, is_draft, short_path};
use crate::run::{self, PastRun};
use crate::space;
use crate::system::{self, moment};

/// Between the lines, so that two marked ones stay apart
const GAP: f32 = 4.;

/// A line of the history
pub enum Line {
    Day(String),
    /// Everything that was sent alike on a day, by its places in the history
    Sent {
        places: Vec<usize>,
        key: String,
        is_open: bool,
    },
    /// One of them, under it
    Time(usize),
}

fn key(id: u64) -> SharedString {
    format!("history|{id}").into()
}

pub fn status_tag(status: u16) -> Tag {
    match status {
        0..300 => Tag::success(),
        300..400 => Tag::warning(),
        _ => Tag::danger(),
    }
}

impl Main {
    pub(super) fn read_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.history.clear();
        self.unfolded.clear();
        self.past_runs.clear();
        self.fill_history(cx);
        let (Some(session), folder) = (self.session.clone(), self.space().history()) else {
            return;
        };
        let runs = self.space().runs();
        let read = cx.background_executor().spawn(async move {
            let list = history::read(&folder);
            (list, history::read_files(&runs, |run: &PastRun| run.id))
        });
        cx.spawn_in(window, async move |this, cx| {
            let (list, runs) = read.await;
            this.update(cx, |this, cx| {
                if this.is_open(&session) {
                    // Something can have been sent in the meantime
                    let newest = this.history.last().map(|past| past.id);
                    let older = list
                        .into_iter()
                        .filter(|past| newest.is_none_or(|newest| past.id < newest));
                    this.history.extend(older);
                    this.fill_history(cx);
                    for run in runs {
                        run::add(&mut this.past_runs, run);
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn ask_clear_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let main = cx.entity().downgrade();
        let count = plural(self.history.len(), "request");
        window.open_dialog(cx, move |dialog, _, _| {
            let main = main.clone();
            dialog
                .title("Clear the history?")
                .w(px(420.))
                .child(format!(
                    "{count} and the responses are deleted. What you saved in collections stays. It can't be undone."
                ))
                .footer(buttons("Clear History", None))
                .on_ok(move |_, window, cx| {
                    main.update(cx, |main, cx| {
                        main.clear_history(cx);
                        main.show_answer(window, cx);
                    })
                    .is_ok()
                })
        });
    }

    pub(super) fn clear_history(&mut self, cx: &mut Context<Self>) {
        let space = self.space();
        for folder in [space.history(), space.runs()] {
            if folder.exists()
                && let Err(error) = std::fs::remove_dir_all(&folder)
            {
                self.problem = Some(format!("{}: {error}", folder.display()).into());
            }
        }
        self.history.clear();
        self.past_runs.clear();
        self.unfolded.clear();
        self.close_past(cx);
        self.fill_history(cx);
    }

    /// Puts the lines together that match the search. It takes a moment with many thousands, so not for each picture.
    pub(super) fn fill_history(&mut self, cx: &mut Context<Self>) {
        let words = match self.list {
            List::History => self.filter.read(cx).value().trim().to_lowercase(),
            List::Collections => String::new(),
        };
        let results = self.results;
        let is_shown = |sent: &Brief| {
            let is_fine = match results {
                Results::All => true,
                Results::Successful => sent.status < 400,
                Results::Failed => sent.status >= 400,
            };
            let has = |text: &str| text.to_lowercase().contains(&words);
            let is_found = || {
                has(&sent.url)
                    || has(&sent.method)
                    || has(&sent.name)
                    || has(&sent.status.to_string())
            };
            is_fine && (words.is_empty() || is_found())
        };
        let is_grouped = self.state.settings.groups_history;
        let groups = history::groups(&self.history, is_shown, is_grouped, system::day_start);
        let (mut lines, mut last) = (Vec::new(), None);
        for group in groups {
            if last != Some(group.day) {
                last = Some(group.day);
                lines.push(Line::Day(moment(group.day).0));
            }
            let (places, key) = (group.places, group.key);
            let is_open = places.len() > 1 && self.unfolded.contains(&key);
            let times: Vec<_> = places.iter().copied().filter(|_| is_open).collect();
            lines.push(Line::Sent {
                places,
                key,
                is_open,
            });
            lines.extend(times.into_iter().map(Line::Time));
        }
        let height = |line: &Line| match line {
            Line::Sent { .. } => 44. + GAP,
            Line::Day(_) | Line::Time(_) => 28. + GAP,
        };
        let sizes = lines.iter().map(|line| size(px(0.), px(height(line))));
        self.sent_sizes = Rc::new(sizes.collect());
        self.sent = Rc::new(lines);
        cx.notify();
    }

    /// The answer that is shown: one from the history, or the last one of the selected request
    pub(super) fn shown(&self) -> Option<SharedString> {
        let run = || self.answer_of_run();
        self.past
            .as_ref()
            .map(|past| key(past.id))
            .or_else(run)
            .or_else(|| self.selected.clone())
    }

    fn look_at_past(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.close_past(cx);
        let Some(past) = history::load(&self.space().history(), id) else {
            self.problem = Some("This response isn't on the disk any more.".into());
            return self.forget_past(&[id], window, cx);
        };
        self.past = Some(Box::new(past));
        // The field that had it isn't there any more, and then no key would work
        self.focus.focus(window, cx);
        self.is_first = false;
        self.tab = 0;
        let Some(past) = &self.past else {
            return;
        };
        let result = StepResult {
            request: past.request.clone(),
            outcome: Outcome::Passed,
            error: None,
            status: Some(past.status),
            response_time: past.time,
            assertions: None,
            extracted: None,
        };
        let mut answer = Answer::with(result, past.incoming());
        if past.note.is_some() {
            answer.shown.note = past.note.clone();
        }
        let text = past.text.clone();
        self.answers.insert(key(id), answer);
        self.past_file
            .update(cx, |file, cx| file.set_value(text, window, cx));
        self.show_answer(window, cx);
    }

    pub(super) fn close_past(&mut self, cx: &mut Context<Self>) {
        if let Some(past) = self.past.take() {
            self.answers.remove(&key(past.id));
        }
        cx.notify();
    }

    /// Goes to the request, if it is still the same. Otherwise a copy of what it was is made, which isn't saved yet.
    pub(super) fn open_past(&mut self, sends: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(past) = self.past.clone() else {
            return;
        };
        let environment = sends.then(|| past.environment.clone());
        self.jobs.push_back(Job {
            work: Box::new(move |opened| {
                let is_same = opened.text(&past.request) == Some(&past.text);
                if is_same {
                    return Ok(Some(past.request));
                }
                space::copy_of(opened, &past.text).map(Some)
            }),
            moves: None,
            is_new: false,
            sends: environment,
        });
        self.save(window, cx);
    }

    fn forget_past(&mut self, ids: &[u64], window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.space().history();
        ids.iter().for_each(|id| history::delete(&folder, *id));
        self.history.retain(|sent| !ids.contains(&sent.id));
        if self
            .past
            .as_ref()
            .is_some_and(|past| ids.contains(&past.id))
        {
            self.close_past(cx);
        }
        self.fill_history(cx);
        self.show_answer(window, cx);
    }

    /// Saves what was sent in a collection
    pub(super) fn save_past(&mut self, past: Past, window: &mut Window, cx: &mut Context<Self>) {
        let opened = self.opened.clone();
        let is_same = |opened: &Arc<Opened>| opened.text(&past.request) == Some(&past.text);
        if opened.as_ref().is_some_and(is_same) {
            let id = SharedString::from(past.request.clone());
            if is_draft(&id) {
                // It is still open in its tab, and gets its place now
                self.select(id.clone(), window, cx);
                return self.ask_save(Source::Draft(id), &past.url, window, cx);
            }
            let name = super::name_of_node(&self.nodes, &id).unwrap_or_default();
            let text = format!("It is in your collections already, as {name}.");
            return window.push_notification(text, cx);
        }
        self.ask_save(Source::Text(past.text), &past.url, window, cx);
    }

    pub(super) fn results_picker(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (main, current) = (cx.entity().downgrade(), self.results);
        let is_empty = self.history.is_empty() && self.past_runs.is_empty();
        Button::new("results")
            .size(CONTROL)
            .outline()
            .icon(Icon::new(Icons::Funnel))
            .selected(current != Results::All)
            .accessibility_label("Show only some")
            .dropdown_menu(move |menu, _, _| {
                let choices = [
                    ("All Requests", Results::All),
                    ("Successful", Results::Successful),
                    ("Failed", Results::Failed),
                ];
                let menu = choices.into_iter().fold(menu, |menu, (label, results)| {
                    let main = main.clone();
                    let item = crate::menu::row(label).checked(results == current);
                    menu.item(item.on_click(move |_, _, cx| {
                        main.update(cx, |main, cx| {
                            main.results = results;
                            main.fill_history(cx);
                        })
                        .ok();
                    }))
                });
                let main = main.clone();
                menu.separator().item(
                    crate::menu::row("Clear history…")
                        .icon(Icons::Trash)
                        .disabled(is_empty)
                        .on_click(move |_, window, cx| {
                            main.update(cx, |main, cx| main.ask_clear_history(window, cx))
                                .ok();
                        }),
                )
            })
    }

    pub(super) fn history_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let quiet = cx.theme().muted_foreground;
        if self.sent.is_empty() {
            let (title, text) = if !self.history.is_empty() {
                ("Nothing found", "No request in the history matches.")
            } else if self.state.settings.saves_history {
                (
                    "Nothing sent yet",
                    "Each request you send shows up here, with its response. Save it to a collection to keep working with it.",
                )
            } else {
                ("The history is off", "You can turn it on in the settings.")
            };
            return v_flex()
                .px(px(EDGE))
                .py_2()
                .gap_1()
                .child(div().font_semibold().child(title))
                .child(div().text_color(quiet).child(text))
                .into_any_element();
        }
        let lines = self.sent.clone();
        let sizes = self.sent_sizes.clone();
        v_virtual_list(cx.entity(), "history", sizes, move |this, range, _, cx| {
            range
                .map(|index| this.history_line(&lines[index], cx))
                .collect::<Vec<_>>()
        })
        .track_scroll(&self.sent_scroll)
        .size_full()
        .px(px(EDGE / 2.))
        .into_any_element()
    }

    fn history_line(&self, line: &Line, cx: &mut Context<Self>) -> AnyElement {
        let quiet = cx.theme().muted_foreground;
        let shown = self.past.as_ref().map(|past| past.id);
        let taken = |sent: &Brief| match sent.time {
            Some(taken) => format!("{}, {taken} ms", moment(sent.id).1),
            None => moment(sent.id).1,
        };
        let status = |sent: &Brief| {
            status_tag(sent.status)
                .small()
                .child(sent.status.to_string())
        };
        match line {
            Line::Day(day) => h_flex()
                .h(px(28.))
                .px_2()
                .items_end()
                .pb_1()
                .text_color(quiet)
                .child(day.clone())
                .into_any_element(),
            Line::Time(place) => {
                let Some(sent) = self.history.get(*place) else {
                    return div().into_any_element();
                };
                let id = sent.id;
                Button::new(("past-time", id))
                    .ghost()
                    .w_full()
                    .h(px(28.))
                    .pl(px(52.))
                    .pr_2()
                    .selected(shown == Some(id))
                    .accessibility_label(format!("{}, {}", taken(sent), sent.status))
                    .child(
                        h_flex()
                            .w_full()
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .text_color(quiet)
                                    .child(taken(sent)),
                            )
                            .child(status(sent)),
                    )
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.look_at_past(id, window, cx)),
                    )
                    .into_any_element()
            }
            Line::Sent {
                places,
                key,
                is_open,
            } => {
                let sent = places.first().and_then(|place| self.history.get(*place));
                let Some(sent) = sent else {
                    return div().into_any_element();
                };
                let (id, is_open) = (sent.id, *is_open);
                let count = places.len();
                let is_shown = |place: &usize| self.history.get(*place).map(|it| it.id) == shown;
                let is_selected = if is_open {
                    shown == Some(id)
                } else {
                    shown.is_some() && places.iter().any(is_shown)
                };
                let row = Button::new(("past", id))
                    .ghost()
                    .w_full()
                    .h(px(44.))
                    .px_2()
                    .selected(is_selected)
                    .accessibility_label(format!(
                        "{} {}, {}, {}",
                        sent.method,
                        sent.url,
                        sent.status,
                        taken(sent)
                    ))
                    .child(
                        h_flex()
                            .w_full()
                            .h_full()
                            .gap_2()
                            .child(method_label(&sent.method, cx))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_start()
                                    .child(
                                        div()
                                            .w_full()
                                            .truncate()
                                            .font_family(cx.theme().mono_font_family.clone())
                                            .child(short_path(&sent.url)),
                                    )
                                    .child(div().text_xs().text_color(quiet).child(taken(sent))),
                            )
                            .child(
                                v_flex()
                                    .h_full()
                                    .when(count > 1, |it| it.justify_start().pt(px(4.)))
                                    .when(count == 1, |it| it.justify_center())
                                    .child(status(sent)),
                            ),
                    )
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.look_at_past(id, window, cx)),
                    );
                let key = key.clone();
                let icon = if is_open {
                    IconName::ChevronUp
                } else {
                    IconName::ChevronDown
                };
                let more = (count > 1).then(|| {
                    // The row under it must not get the click too
                    div()
                        .absolute()
                        .bottom(px(3.))
                        .right(px(6.))
                        .occlude()
                        .child(
                            Button::new(("past-count", id))
                                .ghost()
                                .xsmall()
                                .text_color(quiet)
                                .accessibility_label(if is_open {
                                    format!("Hide the {count} times")
                                } else {
                                    format!("Show all {count} times")
                                })
                                .child(div().text_xs().child(format!("×{count}")))
                                .child(Icon::new(icon).xsmall())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.unfolded.remove(&key) {
                                        this.unfolded.insert(key.clone());
                                    }
                                    this.fill_history(cx);
                                })),
                        )
                });
                let ids = places.iter().filter_map(|place| self.history.get(*place));
                let ids: Rc<Vec<_>> = Rc::new(ids.map(|sent| sent.id).collect());
                let main = cx.entity().downgrade();
                div()
                    .id(("sent", id))
                    .relative()
                    .w_full()
                    .h(px(44.))
                    .child(row)
                    .children(more)
                    .context_menu(move |menu, _, _| {
                        let (save, remove, ids) = (main.clone(), main.clone(), ids.clone());
                        let label = match count {
                            1 => "Delete".to_string(),
                            _ => format!("Delete All {count}"),
                        };
                        menu.item(PopupMenuItem::new("Save to a Collection…").on_click(
                            move |_, window, cx| {
                                save.update(cx, |main, cx| {
                                    let folder = main.space().history();
                                    if let Some(past) = history::load(&folder, id) {
                                        main.save_past(past, window, cx);
                                    }
                                })
                                .ok();
                            },
                        ))
                        .separator()
                        .item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                            let ids = ids.clone();
                            remove
                                .update(cx, |main, cx| main.forget_past(&ids, window, cx))
                                .ok();
                        }))
                    })
                    .into_any_element()
            }
        }
    }

    /// One request from the history, and its response
    pub(super) fn past_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let past = self.past.as_deref()?;
        let id = past.id;
        let (day, time) = moment(past.id);
        let mut about = format!("{day}, {time}");
        if let Some(environment) = &past.environment {
            about = format!("{about}, with {environment}");
        }
        let bar = h_flex()
            .p_3()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(method_label(&past.method, cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(past.url.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(about),
                    ),
            )
            .child(
                Button::new("delete-past")
                    .h(CONTROL)
                    .ghost()
                    .label("Delete")
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.forget_past(&[id], window, cx)),
                    ),
            )
            .child(
                Button::new("save-past")
                    .h(CONTROL)
                    .outline()
                    .icon(Icon::new(Icons::Save))
                    .label("Save…")
                    .tooltip_with_action("Save to a collection", &SaveRequest, None)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.save_request(&SaveRequest, window, cx)
                    })),
            )
            .child(
                Button::new("open-past")
                    .h(CONTROL)
                    .outline()
                    .label("Open request")
                    .on_click(cx.listener(|this, _, window, cx| this.open_past(false, window, cx))),
            )
            .child(
                Button::new("send-past")
                    .h(CONTROL)
                    .primary()
                    .label("Send again")
                    .on_click(cx.listener(|this, _, window, cx| this.open_past(true, window, cx))),
            );
        let file = v_flex()
            .size_full()
            .child(super::heading("Request as it was".into(), cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(editor(&self.past_file, "Request as it was").readonly(true)),
            );
        let response = self.response(&key(past.id), cx).into_any_element();
        Some(super::beside(bar, file.into_any_element(), response).into_any_element())
    }

    pub(super) fn show_list(&mut self, list: List, window: &mut Window, cx: &mut Context<Self>) {
        self.space_mut().shows_history = Some(list == List::History);
        self.remember();
        if self.list == list {
            return;
        }
        self.set_list(list, window, cx);
        self.fill_tree(window, cx);
        if list == List::Collections && self.past.is_some() {
            self.close_past(cx);
            self.show_answer(window, cx);
        }
    }

    pub(super) fn set_list(&mut self, list: List, window: &mut Window, cx: &mut Context<Self>) {
        self.list = list;
        let text = match list {
            List::Collections => "Search collections",
            List::History => "Search history",
        };
        self.filter.update(cx, |filter, cx| {
            filter.set_placeholder(text, window, cx);
            filter.set_value("", window, cx);
        });
        cx.notify();
    }
}
