//! The list beside the collections: what was sent from this project, and what came back

use gpui_kit::assets::IconName as Icons;
use gpui_kit::component::button::*;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Selectable as _, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::*;
use pingpong_core::{Outcome, StepResult};

use super::library::Job;
use super::{List, Main, Results, method_label};
use crate::form::{CONTROL, editor};
use crate::history::{self, Past, moment};
use crate::project::{Answer, short_path};
use crate::run::{self, PastRun};
use crate::space;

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
        self.past_runs.clear();
        let (Some(session), folder) = (self.session.clone(), self.space().history()) else {
            return;
        };
        let runs = self.space().runs();
        let read = cx.background_executor().spawn(async move {
            let list = history::read(&folder, |past: &Past| past.id);
            (list, history::read(&runs, |run: &PastRun| run.id))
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
                    this.trim_history();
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

    pub(super) fn trim_history(&mut self) {
        let (most, folder) = (self.state.settings.most_history, self.space().history());
        history::trim(&mut self.history, most, &folder);
    }

    pub(super) fn clear_history(&mut self, cx: &mut Context<Self>) {
        let folder = self.space().history();
        history::trim(&mut self.history, 0, &folder);
        let folder = self.space().runs();
        for run in self.past_runs.drain(..) {
            history::remove_file(&folder, run.id);
        }
        self.close_past(cx);
    }

    fn past(&self) -> Option<&Past> {
        let id = self.past?;
        self.history.iter().find(|past| past.id == id)
    }

    /// The answer that is shown: one from the history, or the last one of the selected request
    pub(super) fn shown(&self) -> Option<SharedString> {
        let run = || self.answer_of_run();
        self.past
            .map(key)
            .or_else(run)
            .or_else(|| self.selected.clone())
    }

    fn look_at_past(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.close_past(cx);
        self.past = Some(id);
        self.is_first = false;
        self.tab = 0;
        let Some(past) = self.past() else {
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
        if let Some(id) = self.past.take() {
            self.answers.remove(&key(id));
        }
        cx.notify();
    }

    /// Goes to the request, if it is still the same. Otherwise a copy of what it was is made, which isn't saved yet.
    pub(super) fn open_past(&mut self, sends: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(past) = self.past().cloned() else {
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

    fn delete_past(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.space().history();
        if let Some(past) = self.past() {
            past.delete(&folder);
        }
        let id = self.past;
        self.history.retain(|past| Some(past.id) != id);
        self.close_past(cx);
        self.show_answer(window, cx);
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
                    let item = PopupMenuItem::new(label).checked(results == current);
                    menu.item(item.on_click(move |_, _, cx| {
                        main.update(cx, |main, cx| {
                            main.results = results;
                            cx.notify();
                        })
                        .ok();
                    }))
                });
                let main = main.clone();
                menu.separator().item(
                    PopupMenuItem::new("Clear History")
                        .disabled(is_empty)
                        .on_click(move |_, window, cx| {
                            main.update(cx, |main, cx| {
                                main.clear_history(cx);
                                main.show_answer(window, cx);
                            })
                            .ok();
                        }),
                )
            })
    }

    pub(super) fn history_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let quiet = cx.theme().muted_foreground;
        let words = self.filter.read(cx).value().trim().to_lowercase();
        let found = self.history.iter().filter(|past| match self.results {
            Results::All => true,
            Results::Successful => past.status < 400,
            Results::Failed => past.status >= 400,
        });
        let found = found.filter(|past| {
            let status = past.status.to_string();
            [&past.url, &past.method, &past.name, &status]
                .iter()
                .any(|text| text.to_lowercase().contains(&words))
        });
        let mut last = String::new();
        let mut rows = Vec::new();
        for past in found {
            let (day, time) = moment(past.id);
            if day != last {
                rows.push(
                    div()
                        .px_2()
                        .pt_2()
                        .pb_1()
                        .text_color(quiet)
                        .child(day.clone())
                        .into_any_element(),
                );
                last = day;
            }
            let id = past.id;
            let time = match past.time {
                Some(taken) => format!("{time}, {taken} ms"),
                None => time,
            };
            let row = Button::new(("past", id))
                .ghost()
                .w_full()
                .h(px(44.))
                .px_2()
                .selected(self.past == Some(id))
                .accessibility_label(format!(
                    "{} {}, {}, {time}",
                    past.method, past.url, past.status
                ))
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .child(method_label(&past.method, cx))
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
                                        .child(short_path(&past.url)),
                                )
                                .child(div().text_xs().text_color(quiet).child(time)),
                        )
                        .child(
                            status_tag(past.status)
                                .small()
                                .child(past.status.to_string()),
                        ),
                )
                .on_click(
                    cx.listener(move |this, _, window, cx| this.look_at_past(id, window, cx)),
                );
            rows.push(row.into_any_element());
        }
        if rows.is_empty() {
            let (title, text) = if !self.history.is_empty() {
                ("Nothing found", "No request in the history matches.")
            } else if self.state.settings.saves_history {
                (
                    "Nothing sent yet",
                    "Each request you send shows up here, with its response.",
                )
            } else {
                ("The history is off", "You can turn it on in the settings.")
            };
            rows.push(
                v_flex()
                    .p_3()
                    .gap_1()
                    .child(div().font_semibold().child(title))
                    .child(div().text_color(quiet).child(text))
                    .into_any_element(),
            );
        }
        v_flex()
            .id("history")
            .size_full()
            .overflow_y_scroll()
            .px_1()
            .children(rows)
            .into_any_element()
    }

    /// One request from the history, and its response
    pub(super) fn past_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let past = self.past()?;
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
                    .on_click(cx.listener(|this, _, window, cx| this.delete_past(window, cx))),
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
        if self.list == list {
            return;
        }
        self.list = list;
        let (text, is_past) = match list {
            List::Collections => ("Search collections", self.past.is_some()),
            List::History => ("Search history", false),
        };
        self.filter.update(cx, |filter, cx| {
            filter.set_placeholder(text, window, cx);
            filter.set_value("", window, cx);
        });
        self.fill_tree(window, cx);
        if is_past {
            self.close_past(cx);
            self.show_answer(window, cx);
        }
        cx.notify();
    }
}
