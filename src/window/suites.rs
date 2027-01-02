//! The test suites of a collection. Each one sends some of its requests in an order of its own.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::assets::IconName as Icons;
use gpui_kit::component::button::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _,
    StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::*;

use super::library::{Job, buttons, trash};
use super::picker::Picker;
use super::run::{SUITES, Screen, Start, choice, hint, inside, plural};
use super::{Main, PAUSE};
use crate::form::CONTROL;
use crate::project::Opened;
use crate::run::Outcome;
use crate::space::{self, SuiteForm};

/// The suite that is open
pub struct Editing {
    path: String,
    form: SuiteForm,
    name: Entity<InputState>,
    description: Entity<InputState>,
    is_changed: bool,
    _subscriptions: [Subscription; 2],
}

type Done = Rc<dyn Fn(&mut Main, String, Vec<String>, &mut Window, &mut Context<Main>)>;

impl Main {
    /// Shows a suite as its file is now, unless somebody is editing it
    pub(super) fn show_suite(
        &mut self,
        collection: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(screen) = self.runs.get(collection) else {
            return;
        };
        let current = screen.suite.as_ref();
        if current.is_some_and(|suite| suite.is_changed) {
            return;
        }
        let same = |(path, _): &(&String, _)| current.is_some_and(|suite| suite.path == **path);
        let found = self.suites(collection).find(same);
        let found = found.or_else(|| self.suites(collection).next());
        let found = found.map(|(path, suite)| (path.clone(), SuiteForm::read(suite)));
        if current.map(|suite| (&suite.path, &suite.form)) == found.as_ref().map(|(a, b)| (a, b)) {
            return;
        }
        let new = found.map(|(path, form)| {
            let mut input = |text: &str, hint: &'static str| {
                let text = text.to_string();
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(hint)
                        .default_value(text)
                })
            };
            let name = input(&form.name, "Name");
            let description = input(&form.description, "What it goes through");
            type Field = fn(&mut SuiteForm) -> &mut String;
            let mut hear = |input: &Entity<InputState>, field: Field| {
                let id = collection.to_string();
                cx.subscribe_in(
                    input,
                    window,
                    move |this, input, event: &InputEvent, window, cx| {
                        if matches!(event, InputEvent::Change) {
                            let text = input.read(cx).value().trim().to_string();
                            this.change_suite(&id, |form| *field(form) = text, window, cx);
                        }
                    },
                )
            };
            let subscriptions = [
                hear(&name, |form| &mut form.name),
                hear(&description, |form| &mut form.description),
            ];
            Editing {
                path,
                form,
                name,
                description,
                is_changed: false,
                _subscriptions: subscriptions,
            }
        });
        if let Some(screen) = self.runs.get_mut(collection) {
            screen.suite = new;
        }
    }

    pub(super) fn change_suite(
        &mut self,
        collection: &str,
        change: impl FnOnce(&mut SuiteForm),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let screen = self.runs.get_mut(collection);
        let Some(suite) = screen.and_then(|screen| screen.suite.as_mut()) else {
            return;
        };
        change(&mut suite.form);
        suite.is_changed = true;
        self.pause = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            this.update_in(cx, |this, window, cx| this.save(window, cx))
                .ok();
        }));
        cx.notify();
    }

    /// What was changed in a suite and isn't in its file yet. One without a name waits for it.
    pub(super) fn take_suite(&mut self) -> Option<(String, String, SuiteForm)> {
        self.runs.iter_mut().find_map(|(collection, screen)| {
            let suite = screen.suite.as_mut();
            let suite = suite.filter(|it| it.is_changed && !it.form.name.is_empty())?;
            suite.is_changed = false;
            Some((collection.clone(), suite.path.clone(), suite.form.clone()))
        })
    }

    pub(super) fn suite_job(&mut self) -> Option<Job> {
        let (collection, path, form) = self.take_suite()?;
        let work = move |opened: &Opened| {
            space::save_suite(opened, &collection, Some(&path), &form).map(|_| None)
        };
        Some(Job {
            work: Box::new(work),
            moves: None,
            is_new: false,
            sends: None,
            then: None,
        })
    }

    /// Saves what was typed in the open suite, and shows another one
    fn open_suite(
        &mut self,
        collection: &str,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(job) = self.suite_job() {
            self.jobs.push_back(job);
        }
        let found = self.suites(collection).find(|(other, _)| **other == path);
        let form = found.map(|(_, suite)| SuiteForm::read(suite));
        let screen = self.runs.get_mut(collection);
        if let Some((screen, form)) = screen.zip(form) {
            // With another form, so that the fields are made again
            let name = String::new();
            let form = SuiteForm { name, ..form };
            if let Some(suite) = &mut screen.suite {
                (suite.path, suite.form, suite.is_changed) = (path, form, false);
            }
        }
        self.show_suite(collection, window, cx);
        self.save(window, cx);
        cx.notify();
    }

    fn add_suite(
        &mut self,
        collection: &str,
        form: SuiteForm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The new one is shown as soon as its file is there
        let Some(opened) = &self.opened else { return };
        let path = match space::new_suite(opened, collection, &form.name) {
            Ok(path) => path,
            Err(problem) => {
                self.problem = Some(problem.into());
                return cx.notify();
            }
        };
        if let Some(job) = self.suite_job() {
            self.jobs.push_back(job);
        }
        if let Some(suite) = self
            .runs
            .get_mut(collection)
            .and_then(|it| it.suite.as_mut())
        {
            suite.path = path.clone();
        }
        let id = collection.to_string();
        let work = move |opened: &Opened| space::save_suite(opened, &id, None, &form).map(|_| None);
        self.run(None, false, work, window, cx);
    }

    fn delete_suite(&mut self, collection: &str, window: &mut Window, cx: &mut Context<Self>) {
        let screen = self.runs.get_mut(collection);
        let Some(suite) = screen.and_then(|screen| screen.suite.as_mut()) else {
            return;
        };
        suite.is_changed = false;
        let (id, path) = (collection.to_string(), suite.path.clone());
        let work = move |opened: &Opened| {
            space::remove(opened, &format!("{id}{path}"), &trash).map(|()| None)
        };
        self.run(None, false, work, window, cx);
    }

    /// Asks for some requests, and for a name if `name` says so
    fn pick(
        &self,
        collection: &str,
        title: String,
        has_name: bool,
        done: Done,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let nodes = inside(&self.nodes, collection);
        let picker = cx.new(|_| Picker::empty(nodes));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Checkout"));
        let main = cx.entity().downgrade();
        let is_opening = Cell::new(has_name);
        window.open_dialog(cx, move |dialog, window, cx| {
            if is_opening.replace(false) {
                name.update(cx, |name, cx| name.focus(window, cx));
            }
            let quiet = cx.theme().muted_foreground;
            let label = |text: &'static str| div().text_color(quiet).child(text);
            let content = v_flex()
                .gap_2()
                .children(has_name.then(|| {
                    v_flex()
                        .gap_2()
                        .child(label("Name"))
                        .child(Input::new(&name).min_h(CONTROL).aria_label("Name"))
                }))
                .child(label(if has_name {
                    "Requests. You can change their order afterwards."
                } else {
                    "Requests"
                }))
                .child(
                    div()
                        .h(px(300.))
                        .p_1()
                        .border_1()
                        .border_color(cx.theme().border)
                        .rounded(cx.theme().radius)
                        .child(picker.clone()),
                );
            let (main, done) = (main.clone(), done.clone());
            let (name, picker) = (name.clone(), picker.clone());
            dialog
                .title(title.clone())
                .w(px(520.))
                .child(content)
                .footer(buttons(if has_name { "Create" } else { "Add" }, None))
                .on_ok(move |_, window, cx| {
                    let name = name.read(cx).value().trim().to_string();
                    let ids = picker.read(cx).chosen();
                    if ids.is_empty() || (has_name && name.is_empty()) {
                        return false;
                    }
                    main.update(cx, |main, cx| done(main, name, ids, window, cx))
                        .is_ok()
                })
        });
    }

    fn ask_suite(&mut self, collection: String, window: &mut Window, cx: &mut Context<Self>) {
        let id = collection.clone();
        let done: Done = Rc::new(move |main, name, ids, window, cx| {
            let form = SuiteForm {
                name,
                steps: paths(&id, ids),
                ..SuiteForm::default()
            };
            main.add_suite(&id, form, window, cx)
        });
        self.pick(&collection, "New suite".into(), true, done, window, cx);
    }

    pub(super) fn suites_view(
        &self,
        collection: &str,
        screen: &Screen,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let quiet = cx.theme().muted_foreground;
        let owner = collection.to_string();
        let new = Button::new("new-suite")
            .h(CONTROL)
            .outline()
            .icon(IconName::Plus)
            .label("New suite")
            .on_click(
                cx.listener(move |this, _, window, cx| this.ask_suite(owner.clone(), window, cx)),
            );
        let Some(suite) = &screen.suite else {
            return v_flex()
                .size_full()
                .pb(px(120.))
                .items_center()
                .gap_3()
                .child(div().flex_1().child(hint(
                    "No suites yet",
                    "A suite sends some of these requests in an order of its own, for example a customer who signs in, orders and pays.",
                    cx,
                )))
                .child(new)
                .into_any_element();
        };
        let rows = self
            .suites(collection)
            .enumerate()
            .map(|(index, (path, other))| {
                let last = self.past_runs.iter();
                let mut last =
                    last.filter(|run| run.collection == collection && run.suite == *path);
                let last = last
                    .next()
                    .map(|run| (run.count(Outcome::Failed), run.count(Outcome::NotSent)));
                let (went, color) = match last {
                    None => ("not run yet".to_string(), quiet),
                    Some((0, 0)) => ("passed".to_string(), quiet),
                    Some((0, _)) => ("not finished".to_string(), quiet),
                    Some((failed, _)) => (format!("{failed} failed"), cx.theme().danger_foreground),
                };
                let (owner, open) = (collection.to_string(), path.clone());
                Button::new(("suite", index))
                    .ghost()
                    .w_full()
                    .h(px(44.))
                    .px_2()
                    .selected(*path == suite.path)
                    .accessibility_label(format!("Suite {}", other.info.name))
                    .child(
                        v_flex()
                            .w_full()
                            .items_start()
                            .child(
                                div()
                                    .w_full()
                                    .truncate()
                                    .font_medium()
                                    .child(other.info.name.clone()),
                            )
                            .child(div().text_xs().text_color(color).child(format!(
                                "{}, {went}",
                                plural(other.steps.len(), "request")
                            ))),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_suite(&owner, open.clone(), window, cx)
                    }))
            });
        let rows: Vec<_> = rows.collect();
        h_flex()
            .size_full()
            .items_start()
            .child(
                v_flex()
                    .id("suites")
                    .w(px(220.))
                    .flex_none()
                    .h_full()
                    .overflow_y_scroll()
                    .p_2()
                    .gap_1()
                    .border_r_1()
                    .border_color(cx.theme().border)
                    .children(rows)
                    .child(new),
            )
            .child(self.suite_editor(collection, suite, cx))
            .into_any_element()
    }

    fn suite_editor(
        &self,
        collection: &str,
        suite: &Editing,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let quiet = cx.theme().muted_foreground;
        let form = &suite.form;
        let field = |label: &'static str, input: AnyElement| {
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(div().text_color(quiet).child(label))
                .child(input)
        };
        let id = || collection.to_string();
        let (run, copy, remove) = (id(), id(), id());
        let (path, form_copy) = (suite.path.clone(), form.clone());
        let name = form.name.clone();
        let head = h_flex()
            .items_end()
            .gap_2()
            .child(field(
                "Name",
                Input::new(&suite.name)
                    .min_h(CONTROL)
                    .aria_label("Name of the suite")
                    .into_any_element(),
            ))
            .child(
                Button::new("run-suite")
                    .h(CONTROL)
                    .outline()
                    .icon(Icon::new(Icons::Play))
                    .label("Run this suite")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let path = path.clone();
                        this.set_up(&run, |setup| setup.suite = path, cx);
                        this.start_run(&run, Start::New, window, cx)
                    })),
            )
            .child(
                Button::new("copy-suite")
                    .h(CONTROL)
                    .ghost()
                    .label("Duplicate")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let mut form = form_copy.clone();
                        form.name = format!("{} copy", form.name);
                        this.add_suite(&copy, form, window, cx)
                    })),
            )
            .child(
                Button::new("delete-suite")
                    .h(CONTROL)
                    .ghost()
                    .label("Delete…")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let owner = remove.clone();
                        this.confirm_trash(
                            &name,
                            "Its requests stay in the collection.",
                            move |this, window, cx| this.delete_suite(&owner, window, cx),
                            window,
                            cx,
                        )
                    })),
            );

        let names = self.opened.iter();
        let mut names: Vec<_> = names
            .flat_map(|opened| opened.environments(collection))
            .map(|name| (name.clone(), name))
            .collect();
        names.insert(0, (String::new(), "The one in use".into()));
        if !names.iter().any(|(name, _)| *name == form.environment) {
            let gone = form.environment.clone();
            names.push((gone.clone(), format!("{gone}, which isn't here")));
        }
        let owner = id();
        let pick = move |main: &mut Main, name, window: &mut Window, cx: &mut Context<Main>| {
            main.change_suite(&owner, |form| form.environment = name, window, cx)
        };
        let label = "Environment of the suite";
        let environment = choice(
            "suite-environment",
            label,
            &form.environment,
            names,
            pick,
            cx,
        );
        let owner = id();
        let pick = move |main: &mut Main, goes_on, window: &mut Window, cx: &mut Context<Main>| {
            main.change_suite(&owner, |form| form.goes_on = goes_on, window, cx)
        };
        let choices = [(false, "Stop the suite"), (true, "Go on with the next")];
        let choices = choices.map(|(value, name)| (value, name.to_string()));
        let label = "When a request fails";
        let failure = choice("on-failure", label, &form.goes_on, choices.into(), pick, cx);

        let count = form.steps.len();
        let steps = form.steps.iter().enumerate().map(|(index, path)| {
            let target = self.target(&format!("{collection}{path}"), &HashMap::new());
            let act = |id: &'static str,
                       icon: Icons,
                       label: String,
                       is_off: bool,
                       change: fn(&mut Vec<String>, usize)| {
                let owner = collection.to_string();
                Button::new((id, index))
                    .ghost()
                    .small()
                    .icon(Icon::new(icon))
                    .accessibility_label(label)
                    .disabled(is_off)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.change_suite(&owner, |form| change(&mut form.steps, index), window, cx)
                    }))
            };
            let name = format!("{}, number {}", target.name, index + 1);
            self.step(index, &target, cx)
                .px_2()
                .child(act(
                    "up",
                    Icons::ArrowUp,
                    format!("Move {name} up"),
                    index == 0,
                    |steps, at| steps.swap(at - 1, at),
                ))
                .child(act(
                    "down",
                    Icons::ArrowDown,
                    format!("Move {name} down"),
                    index + 1 == count,
                    |steps, at| steps.swap(at, at + 1),
                ))
                // A suite needs a request
                .child(act(
                    "leave-out",
                    Icons::X,
                    format!("Leave out {name}"),
                    count == 1,
                    |steps, at| drop(steps.remove(at)),
                ))
        });
        let steps: Vec<_> = steps.collect();
        let owner = id();
        let title = format!("Add requests to {}", form.name);
        let add = Button::new("add-steps")
            .h(CONTROL)
            .outline()
            .icon(IconName::Plus)
            .label("Add requests")
            .on_click(cx.listener(move |this, _, window, cx| {
                let id = owner.clone();
                let done: Done = Rc::new(move |main, _, ids, window, cx| {
                    let new = paths(&id, ids);
                    main.change_suite(&id, |form| form.steps.extend(new), window, cx)
                });
                this.pick(&owner, title.clone(), false, done, window, cx)
            }));
        v_flex()
            .id("suite-editor")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .p_3()
            .gap_4()
            .child(head)
            .child(
                h_flex().child(field(
                    "Description",
                    Input::new(&suite.description)
                        .min_h(CONTROL)
                        .aria_label("Description of the suite")
                        .into_any_element(),
                )),
            )
            .child(
                h_flex()
                    .gap_3()
                    .child(field(
                        "Environment",
                        h_flex().child(environment).into_any_element(),
                    ))
                    .child(field(label, h_flex().child(failure).into_any_element())),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .font_semibold()
                            .child("Requests, in the order they are sent"),
                    )
                    .child(
                        v_flex()
                            .border_1()
                            .border_color(cx.theme().border)
                            .rounded(cx.theme().radius)
                            .children(steps),
                    )
                    .child(h_flex().child(add)),
            )
            .child(div().text_xs().text_color(quiet).child(format!(
                "Saved in the collection as {}. The PingPong command line can run it too.",
                suite.path
            )))
            .into_any_element()
    }

    pub(super) fn open_suites(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_run(id, SUITES, window, cx);
    }
}

/// Suites name a request by its path in the collection
fn paths(collection: &str, ids: Vec<String>) -> Vec<String> {
    let path = |id: String| id.strip_prefix(collection).map(String::from);
    ids.into_iter().filter_map(path).collect()
}
