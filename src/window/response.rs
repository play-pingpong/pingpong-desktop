//! The right side: what came back, and what can be done with it

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName as Icons;
use gpui_kit::component::button::*;
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use pingpong_core::CheckResult;
use serde_json::Value;

use super::{CancelSend, Main, SaveAnswer, heading, history, message};
use crate::checks;
use crate::form::{CONTROL, editor};
use crate::json::{self, Step};
use crate::menu::row;
use crate::project::{Answer, MOST_SHOWN, method_and_url, size};
use crate::system::keys;
use crate::tabs::tab_row;

const BODY: usize = 0;
const HEADERS: usize = 1;
const CHECKS: usize = 2;
const COOKIES: usize = 3;

/// Most answers are faster, and the last one stays on screen until then
const PATIENCE: Duration = Duration::from_millis(300);
/// A second click in this time marks a word instead
const DOUBLE_CLICK: Duration = Duration::from_millis(250);
/// Of an image that is shown
const MOST_IN_IMAGE: usize = 30_000_000;

/// A request that is on its way
pub struct Sending {
    since: Instant,
    pub stop: Arc<AtomicBool>,
}

/// What can be done with a value that somebody clicked
pub struct Picked {
    menu: Entity<PopupMenu>,
    place: Point<Pixels>,
    _closes: Subscription,
}

type Act = Box<dyn Fn(&mut Main, &mut Window, &mut Context<Main>)>;

/// `res.body.users[0].name`
fn expression(steps: &[Step]) -> String {
    let is_plain = |key: &str| {
        let is_fine = |letter: char| letter.is_ascii_alphanumeric() || "_$".contains(letter);
        key.chars().all(is_fine) && !key.starts_with(|it: char| it.is_ascii_digit())
    };
    let step = |step: &Step| match step {
        Step::Index(index) => format!("[{index}]"),
        Step::Key(key) if !key.is_empty() && is_plain(key) => format!(".{key}"),
        Step::Key(key) if key.contains('\'') => format!("[\"{key}\"]"),
        Step::Key(key) => format!("['{key}']"),
    };
    let steps: String = steps.iter().map(step).collect();
    format!("res.body{steps}")
}

/// A name for a value: its own, with what it belongs to when that says little
fn name_for(steps: &[Step], url: &str) -> String {
    let words = steps.iter().filter_map(|step| match step {
        Step::Key(key) => Some(key.as_str()),
        Step::Index(_) => None,
    });
    let mut words: Vec<_> = words.collect();
    let own = words.pop().unwrap_or("value");
    let is_word = |part: &&str| {
        let is_letter = |letter: char| letter.is_ascii_alphabetic() || "_-".contains(letter);
        let is_version =
            part.starts_with('v') && part[1..].starts_with(|it: char| it.is_ascii_digit());
        part.starts_with(|it: char| it.is_ascii_alphabetic())
            && part.chars().all(is_letter)
            && !is_version
    };
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let parent = words.pop().or_else(|| path.split('/').rfind(is_word));
    let says_little = ["id", "name", "value", "key", "code", "type"];
    let name = match parent {
        Some(parent) if says_little.contains(&own.to_lowercase().as_str()) => {
            let one = match parent.strip_suffix("ies") {
                Some(start) => format!("{start}y"),
                None => parent.strip_suffix('s').unwrap_or(parent).to_string(),
            };
            format!("{one}_{own}")
        }
        _ => own.to_string(),
    };
    let fine = |letter: char| letter.is_ascii_alphanumeric() || "_.-".contains(letter);
    name.chars()
        .map(|it| if fine(it) { it } else { '_' })
        .collect()
}

fn image(answer: &Answer) -> Option<Arc<Image>> {
    let format = match answer.kind().as_str() {
        "image/png" => ImageFormat::Png,
        "image/jpeg" | "image/jpg" => ImageFormat::Jpeg,
        "image/webp" => ImageFormat::Webp,
        "image/gif" => ImageFormat::Gif,
        "image/bmp" => ImageFormat::Bmp,
        "image/tiff" => ImageFormat::Tiff,
        _ => return None,
    };
    let body = &answer.incoming.as_ref()?.body;
    let is_shown = !body.is_empty() && body.len() <= MOST_IN_IMAGE;
    is_shown.then(|| Arc::new(Image::from_bytes(format, body.clone())))
}

impl Main {
    // Sending

    pub(super) fn start_sending(&mut self, id: SharedString, cx: &mut Context<Self>) {
        let stop = Arc::new(AtomicBool::new(false));
        let since = Instant::now();
        let sending = Sending { since, stop };
        self.sending.insert(id, sending);
        // Shows how long it takes. One clock is enough for all of them.
        if self.sending.len() > 1 {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let is_over = this.update(cx, |this, cx| {
                    cx.notify();
                    this.sending.is_empty()
                });
                if is_over.unwrap_or(true) {
                    return;
                }
            }
        })
        .detach();
    }

    pub(super) fn cancel_send(&mut self, _: &CancelSend, _: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        if let Some(sending) = self.sending.remove(&id) {
            sending.stop.store(true, Ordering::Relaxed);
            self.waiting.retain(|(other, _)| *other != id);
            cx.notify();
        }
    }

    // What came back

    pub(super) fn show_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.path.read(cx).value().trim().to_string();
        let answer = self.answer();
        let is_json = answer.is_some_and(|answer| answer.shown.is_json);
        let is_filtered = is_json && self.is_filtering && !self.is_raw && !path.is_empty();
        let (mut problem, mut text) = (None, String::new());
        if let Some(answer) = answer {
            text = match () {
                () if is_filtered => {
                    let body = answer.incoming.as_ref().map(|incoming| incoming.text());
                    let found = json::filter(&body.unwrap_or_default(), &path, MOST_SHOWN);
                    if found.is_none() {
                        problem = Some("Nothing at this path");
                    }
                    found.unwrap_or_default()
                }
                () if is_json && self.is_raw => answer.received(),
                () => answer.shown.text.clone(),
            };
        }
        self.image = answer.and_then(image);
        self.path_problem = problem;
        self.picked = None;
        self.body.update(cx, |body, cx| {
            body.set_highlighter(if is_json { "json" } else { "text" }, cx);
            body.set_value(text, window, cx);
        });
        cx.notify();
    }

    pub(super) fn save_answer(
        &mut self,
        _: &SaveAnswer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(answer) = self.answer() else { return };
        let Some(incoming) = &answer.incoming else {
            return;
        };
        let body = incoming.body.clone();
        let kind = answer.kind();
        let ending = kind.rsplit_once('/').map_or("", |(_, ending)| ending);
        let ending = ending.strip_prefix("x-").unwrap_or(ending);
        let is_known =
            (2..=5).contains(&ending.len()) && ending.chars().all(|it| it.is_ascii_alphanumeric());
        let name = match ending {
            _ if answer.shown.is_json => "response.json".into(),
            "plain" => "response.txt".into(),
            _ if is_known => format!("response.{ending}"),
            _ => "response".to_string(),
        };
        let downloads = std::env::home_dir().unwrap_or_default().join("Downloads");
        let chosen = cx.prompt_for_new_path(&downloads, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(path))) = chosen.await {
                let saved = cx.background_executor().spawn(async move {
                    fs::write(&path, body).map_err(|error| format!("{}: {error}", path.display()))
                });
                if let Err(problem) = saved.await {
                    this.update(cx, |this, cx| {
                        this.problem = Some(problem.into());
                        cx.notify();
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    /// Copies the part of the response that is on screen
    fn copy_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(answer) = self.answer() else { return };
        let lines = |list: &[(String, String)], mark: &str| {
            let lines = list
                .iter()
                .map(|(name, value)| format!("{name}{mark}{value}"));
            lines.collect::<Vec<_>>().join("\n")
        };
        let part = self.part(answer);
        let item = match (part, &self.image) {
            (BODY, Some(image)) => ClipboardItem::new_image(image),
            (HEADERS, _) => {
                let headers = answer
                    .incoming
                    .as_ref()
                    .map(|incoming| &incoming.headers[..]);
                ClipboardItem::new_string(lines(headers.unwrap_or_default(), ": "))
            }
            (COOKIES, _) => ClipboardItem::new_string(lines(&answer.cookies(), "=")),
            (CHECKS, _) => {
                let checks = answer.result.assertions.iter().flatten().map(|check| {
                    let mark = if check.passed { "Passed" } else { "Failed" };
                    format!("{mark}: {}", wanted(check))
                });
                ClipboardItem::new_string(checks.collect::<Vec<_>>().join("\n"))
            }
            _ => ClipboardItem::new_string(self.body.read(cx).value().to_string()),
        };
        cx.write_to_clipboard(item);
        window.push_notification("Copied", cx);
    }

    /// The part that is shown. Not every response has cookies.
    fn part(&self, answer: &Answer) -> usize {
        match self.tab {
            COOKIES if answer.cookies().is_empty() => BODY,
            part => part,
        }
    }

    // A click on a value

    fn click_body(&mut self, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        let place = event.position();
        self.picked = None;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(DOUBLE_CLICK).await;
            this.update_in(cx, |this, window, cx| this.pick_at(place, window, cx))
                .ok();
        })
        .detach();
    }

    fn pick_at(&mut self, place: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let is_whole = !(self.is_filtering && !self.path.read(cx).value().trim().is_empty());
        let Some(answer) = self.answer() else { return };
        // A path only fits the whole body, and only when all of it is here
        if !answer.shown.is_json || !(is_whole || self.is_raw) || answer.shown.note.is_some() {
            return;
        }
        let (text, cursor) = {
            let body = self.body.read(cx);
            // Beside a line, the cursor still goes to its end
            let cursor = body.cursor_layout().map(|(cursor, _)| cursor.right());
            let is_beside = cursor.is_none_or(|cursor| place.x > cursor + px(12.));
            if !body.selected_range().is_empty() || is_beside {
                return;
            }
            (body.value(), body.cursor())
        };
        let Some((steps, range)) = json::value_at(&text, cursor) else {
            return;
        };
        self.pick_value(steps, text[range].to_string(), place, window, cx);
    }

    pub(super) fn pick_value(
        &mut self,
        steps: Vec<Step>,
        value: String,
        place: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let expression = expression(&steps);
        let path = checks::place(&expression);
        let parsed = serde_json::from_str::<Value>(&value).unwrap_or_default();
        let shown = parsed.as_str().map_or(value.clone(), String::from);
        let short: String = shown.chars().take(40).collect();
        let title = format!("{} is {short}", if path.is_empty() { "$" } else { &path });
        // The one of the history or of a run has no form beside it
        let has_form = self.shown() == self.selected && self.opened.is_some();
        let id = self.selected.clone().unwrap_or_default();
        let has_form = has_form && self.methods.contains_key(&id) && !self.stuck.contains_key(&id);
        let mut acts: Vec<(&str, Icons, Act)> = Vec::new();
        if has_form {
            let (save, check) = (expression.clone(), expression);
            let (kept, checked) = (parsed.clone(), parsed);
            acts.push((
                "Save as a variable",
                Icons::Bookmark,
                Box::new(move |main, window, cx| {
                    main.save_value(&steps, &save, kept.clone(), window, cx)
                }),
            ));
            acts.push((
                "Check this value",
                Icons::ListChecks,
                Box::new(move |main, window, cx| {
                    let form = main.form.clone();
                    form.update(cx, |form, cx| {
                        form.check_value(&check, &checked, window, cx)
                    });
                }),
            ));
        }
        let copy = |text: String| -> Act {
            Box::new(move |_, window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                window.push_notification("Copied", cx);
            })
        };
        acts.push(("Copy the value", Icons::Copy, copy(shown)));
        acts.push(("Copy the path", Icons::Code, copy(path)));
        let main = cx.entity().downgrade();
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            let menu = menu.min_w(px(220.)).max_w(px(340.));
            let menu = menu.item(PopupMenuItem::label(title)).separator();
            acts.into_iter().fold(menu, |menu, (label, icon, act)| {
                let main = main.clone();
                menu.item(row(label).icon(icon).on_click(move |_, window, cx| {
                    main.update(cx, |main, cx| act(main, window, cx)).ok();
                }))
            })
        });
        menu.focus_handle(cx).focus(window, cx);
        let closes = cx.subscribe_in(&menu, window, |this, _, _: &DismissEvent, window, cx| {
            this.picked = None;
            // Otherwise it goes away with the menu, and no key works any more
            this.focus.focus(window, cx);
            cx.notify();
        });
        self.picked = Some(Picked {
            menu,
            place,
            _closes: closes,
        });
        cx.notify();
    }

    pub(super) fn save_value(
        &mut self,
        steps: &[Step],
        expression: &str,
        value: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let request = self.opened.as_ref().zip(self.selected.as_ref());
        let request = request.and_then(|(opened, id)| opened.request(id));
        let url = request.map(|request| method_and_url(request).1);
        let name = name_for(steps, &url.unwrap_or_default());
        let form = self.form.clone();
        let name = form.update(cx, |form, cx| {
            form.save_value(&name, expression, window, cx)
        });
        // The next request can use it now, but only where the response came from
        let place = self.answer().and_then(|answer| answer.place.clone());
        if let Some((session, place)) = self.session.as_ref().zip(place) {
            session.keep(place, name.clone(), value);
        }
        window.push_notification(format!("Saved as {name}. Use it as {{{{{name}}}}}."), cx);
    }

    // What it looks like

    fn waiting(&self, id: &SharedString, sending: &Sending, cx: &mut Context<Self>) -> AnyElement {
        let request = self.opened.as_ref().and_then(|opened| opened.request(id));
        let url = request.map(|request| method_and_url(request).1);
        let url = url.unwrap_or_default();
        let host = url.split_once("://").map(|(_, rest)| rest);
        let host = host.and_then(|rest| rest.split(['/', '?', '#']).next());
        let host = host.filter(|host| !host.is_empty() && !host.contains("{{"));
        let seconds = sending.since.elapsed().as_millis() as f64 / 1e3;
        v_flex()
            .size_full()
            .child(heading("Response".into(), cx))
            .child(
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .child(
                        div()
                            .font_semibold()
                            .child(format!("Waiting for {}", host.unwrap_or("the response"))),
                    )
                    .child(
                        div()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("Sent {seconds:.1} seconds ago")),
                    )
                    .child(
                        Button::new("cancel-send")
                            .h(CONTROL)
                            .outline()
                            .icon(Icon::new(Icons::Square))
                            .label("Cancel")
                            .tooltip_with_action("Cancel", &CancelSend, None)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.cancel_send(&CancelSend, window, cx)
                            })),
                    ),
            )
            .into_any_element()
    }

    fn body_view(&self, answer: &Answer, cx: &mut Context<Self>) -> AnyElement {
        if let Some(image) = &self.image {
            return div()
                .size_full()
                .p_3()
                .child(
                    img(image.clone())
                        .size_full()
                        .object_fit(ObjectFit::ScaleDown)
                        .with_fallback(|| {
                            div().child("This image can't be shown.").into_any_element()
                        }),
                )
                .into_any_element();
        }
        let is_filtering = self.is_filtering && answer.shown.is_json && !self.is_raw;
        let path = is_filtering.then(|| {
            v_flex()
                .px_3()
                .py_2()
                .gap_1()
                .child(
                    Input::new(&self.path)
                        .min_h(CONTROL)
                        .aria_label("Path in the response")
                        .prefix(Icon::new(Icons::Funnel).small())
                        .cleanable(true)
                        .font_family(cx.theme().mono_font_family.clone()),
                )
                .children(self.path_problem.map(|problem| {
                    div()
                        .text_color(cx.theme().danger_foreground)
                        .child(problem)
                }))
        });
        let picked = self.picked.as_ref().map(|picked| {
            deferred(
                anchored()
                    .position(picked.place)
                    .snap_to_window_with_margin(px(8.))
                    .child(div().occlude().child(picked.menu.clone())),
            )
            .with_priority(1)
        });
        v_flex()
            .size_full()
            .children(answer.shown.note.clone().map(|note| message(note, cx)))
            .children(path)
            .when(!answer.shown.text.is_empty(), |body| {
                let text = editor(&self.body, "Response body").readonly(true);
                body.child(
                    div()
                        .id("response-body")
                        .flex_1()
                        .min_h_0()
                        .on_click(cx.listener(Self::click_body))
                        .child(text),
                )
            })
            .children(picked)
            .into_any_element()
    }

    /// What else can be done with the response
    fn more(&self, answer: &Answer, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let main = cx.entity().downgrade();
        let has_text = !answer.shown.text.is_empty();
        let can_filter = answer.shown.is_json && !self.is_raw;
        let (is_filtering, wraps) = (self.is_filtering, self.wraps);
        Button::new("more-response")
            .ghost()
            .small()
            .icon(IconName::Ellipsis)
            .accessibility_label("More for this response")
            .dropdown_menu(move |menu, _, _| {
                let item = |label: &'static str, icon: Icons, act: Act| {
                    let main = main.clone();
                    row(label).icon(icon).on_click(move |_, window, cx| {
                        main.update(cx, |main, cx| act(main, window, cx)).ok();
                    })
                };
                let filter: Act = Box::new(|main, window, cx| {
                    main.is_filtering = !main.is_filtering;
                    main.tab = BODY;
                    if main.is_filtering {
                        main.path.update(cx, |path, cx| path.focus(window, cx));
                    }
                    main.show_answer(window, cx);
                });
                let wrap: Act = Box::new(|main, window, cx| {
                    main.wraps = !main.wraps;
                    let wraps = main.wraps;
                    main.body
                        .update(cx, |body, cx| body.set_soft_wrap(wraps, window, cx));
                    cx.notify();
                });
                let save: Act =
                    Box::new(|main, window, cx| main.save_answer(&SaveAnswer, window, cx));
                menu.item(
                    item("Filter by path", Icons::Funnel, filter)
                        .checked(is_filtering)
                        .disabled(!can_filter),
                )
                .item(
                    item("Wrap long lines", Icons::TextWrap, wrap)
                        .checked(wraps)
                        .disabled(!has_text),
                )
                .item(item("Save to a file", Icons::Download, save).keys(keys!("shift-s")))
            })
    }

    pub(super) fn response(&self, id: &SharedString, cx: &mut Context<Self>) -> AnyElement {
        let sending = self.sending.get(id);
        if let Some(sending) = sending.filter(|sending| sending.since.elapsed() > PATIENCE) {
            return self.waiting(id, sending, cx);
        }
        let Some(answer) = self.answers.get(id) else {
            let text = if sending.is_some() {
                "Sending…"
            } else if matches!(self.methods.get(id), Some(Some(_))) {
                "Send the request with ⌘↩ to see what comes back."
            } else {
                "This file can't be sent until its problem is fixed."
            };
            return v_flex()
                .size_full()
                .child(heading("Response".into(), cx))
                .child(
                    v_flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .text_color(cx.theme().muted_foreground)
                        .child(text),
                )
                .into_any_element();
        };
        let result = &answer.result;
        let checks = result.assertions.as_deref().unwrap_or_default();
        let failed = checks.iter().filter(|check| !check.passed).count();
        let facts = answer.incoming.as_ref().map(|incoming| {
            let status = format!("{} {}", incoming.status, incoming.status_text);
            let tag = history::status_tag(incoming.status);
            h_flex()
                .gap_3()
                .text_color(cx.theme().muted_foreground)
                .child(tag.child(status.trim().to_string()))
                .children(result.response_time.map(|time| format!("{time} ms")))
                .child(size(incoming.body.len()))
        });
        let headers = answer
            .incoming
            .as_ref()
            .map(|incoming| &incoming.headers[..]);
        let headers = headers.unwrap_or_default();
        let cookies = answer.cookies();
        let part = self.part(answer);
        let content = match part {
            HEADERS => pairs(headers, cx).into_any_element(),
            COOKIES => pairs(&cookies, cx).into_any_element(),
            CHECKS if self.past.is_some() => div()
                .px_3()
                .py_2()
                .text_color(cx.theme().muted_foreground)
                .child("The history doesn't keep checks. Send the request again to see them.")
                .into_any_element(),
            CHECKS => list_of_checks(checks, cx).into_any_element(),
            _ => self.body_view(answer, cx),
        };
        let body = if self.image.is_some() {
            "Preview"
        } else {
            "Body"
        };
        let mut parts = vec![(BODY, body, 0), (HEADERS, "Headers", headers.len())];
        if !cookies.is_empty() {
            parts.push((COOKIES, "Cookies", cookies.len()));
        }
        parts.push((CHECKS, "Checks", checks.len()));
        let names = parts.iter().map(|(_, name, count)| match count {
            0 => name.to_string(),
            _ => format!("{name} {count}"),
        });
        let names: Vec<_> = names.collect();
        let selected = parts.iter().position(|(other, ..)| *other == part);
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .h(px(36.))
                    .flex_none()
                    .px_3()
                    .gap_3()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(div().flex_1().font_semibold().child(if sending.is_some() {
                        "Sending…"
                    } else {
                        "Response"
                    }))
                    .children(facts),
            )
            .children(result.error.clone().map(|problem| message(problem, cx)))
            .when(failed > 0, |view| {
                view.child(message(
                    format!("{failed} of {} checks failed", checks.len()),
                    cx,
                ))
            })
            .when(answer.incoming.is_some(), |view| {
                view.child(
                    h_flex()
                        .h(px(36.))
                        .flex_none()
                        .px_3()
                        .border_b_1()
                        .border_color(cx.theme().border)
                        .child(
                            tab_row(
                                "parts",
                                names,
                                selected.unwrap_or(0),
                                cx.listener(move |this, index: &usize, _, cx| {
                                    this.tab = parts[*index].0;
                                    this.picked = None;
                                    cx.notify();
                                }),
                            )
                            .small(),
                        )
                        .child(
                            Button::new("copy-response")
                                .ghost()
                                .small()
                                .icon(Icon::new(Icons::Copy))
                                .tooltip("Copy")
                                .accessibility_label("Copy")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.copy_answer(window, cx)),
                                ),
                        )
                        .child(self.more(answer, cx)),
                )
                .child(div().flex_1().min_h_0().child(content))
            })
            .into_any_element()
    }
}

fn pairs(list: &[(String, String)], cx: &App) -> impl IntoElement + use<> {
    let rows = list.iter().map(|(name, value)| {
        h_flex()
            .items_start()
            .gap_3()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .w(px(200.))
                    .flex_none()
                    .text_color(cx.theme().muted_foreground)
                    .child(name.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(value.clone()),
            )
    });
    v_flex()
        .id("pairs")
        .size_full()
        .overflow_y_scroll()
        .px_3()
        .children(rows.collect::<Vec<_>>())
}

fn text_of(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), String::from)
}

/// What a check expects
fn wanted(check: &CheckResult) -> String {
    let value = check.value.as_ref().map(text_of).unwrap_or_default();
    let operator = checks::words(&check.operator);
    format!("{} {operator} {value}", check.expression)
        .trim_end()
        .into()
}

fn list_of_checks(checks: &[CheckResult], cx: &App) -> impl IntoElement + use<> {
    let rows = checks.iter().map(|check| {
        let (icon, color) = if check.passed {
            (IconName::CircleCheck, cx.theme().success_foreground)
        } else {
            (IconName::CircleX, cx.theme().danger_foreground)
        };
        h_flex()
            .items_start()
            .gap_2()
            .py_1()
            .child(div().pt(px(2.)).text_color(color).child(icon))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(wanted(check)),
                    )
                    .children(check.found.as_ref().map(|found| {
                        div()
                            .text_color(cx.theme().muted_foreground)
                            .truncate()
                            .child(format!("It was {}", text_of(found)))
                    })),
            )
    });
    v_flex()
        .id("checks")
        .size_full()
        .overflow_y_scroll()
        .px_3()
        .when(checks.is_empty(), |list| {
            list.py_2()
                .text_color(cx.theme().muted_foreground)
                .child("This request has no checks.")
        })
        .children(rows.collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use std::prelude::v1::test;

    use super::*;

    #[test]
    fn names_a_value_and_its_place() {
        let key = |key: &str| Step::Key(key.into());
        for (steps, url, place, name) in [
            (vec![key("token")], "", "res.body.token", "token"),
            (
                vec![key("categories"), Step::Index(0), key("id")],
                "",
                "res.body.categories[0].id",
                "category_id",
            ),
            (
                vec![key("id")],
                "{{host}}/v2/users/7?a=b/c",
                "res.body.id",
                "user_id",
            ),
            (vec![key("a b")], "", "res.body['a b']", "a_b"),
            (vec![Step::Index(1)], "", "res.body[1]", "value"),
        ] {
            assert_eq!(
                (&*expression(&steps), &*name_for(&steps, url)),
                (place, name)
            );
        }
    }
}
