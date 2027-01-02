//! The tab that runs a collection: what to run and how, the results, and earlier runs

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui_kit::assets::IconName as Icons;
use gpui_kit::component::button::*;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _,
    StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use pingpong_core::{Row, parse_rows};

use super::history::status_tag;
use super::picker::{Picked, Picker};
use super::suites::Editing;
use super::{Main, message, method_label, name_of_node};
use crate::form::CONTROL;
use crate::history::{self, moment};
use crate::project::{Kind, Node, is_run, method_and_url, owner_of, run_of};
use crate::run::{
    self, Control, Event, Item, MOST_DELAY, MOST_ROUNDS, MOST_TOGETHER, Outcome, PastRun, Plan,
    Setup, Target,
};
use crate::tabs::tab_row;

pub const SETUP: usize = 0;
pub const RESULTS: usize = 1;
const EARLIER: usize = 2;
pub const SUITES: usize = 3;

/// How often the results are shown while they arrive
const TICK: Duration = Duration::from_millis(100);

/// What starts as soon as everything is saved
#[derive(Clone)]
pub enum Start {
    New,
    /// Sends some of the requests of the run on screen again
    Again(Vec<usize>),
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Running,
    Paused,
    Done,
    Stopped,
}

/// The run on screen
struct Live {
    /// When it began, in microseconds
    id: u64,
    plan: Arc<Plan>,
    items: Vec<Item>,
    state: State,
    /// Before it went on the last time
    took: Duration,
    began: Instant,
    control: Arc<Control>,
}

impl Live {
    fn is_active(&self) -> bool {
        matches!(self.state, State::Running | State::Paused)
    }

    fn end(&mut self, state: State, why: &str, at: Instant) {
        for item in &mut self.items {
            if matches!(item.outcome, Outcome::Waiting | Outcome::Running) {
                *item = Item::not_sent(why);
            }
        }
        self.state = state;
        self.took += at.saturating_duration_since(self.began);
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.control.is_stopped.store(true, Ordering::Relaxed);
    }
}

/// The tab of one collection
pub struct Screen {
    pub section: usize,
    picker: Entity<Picker>,
    repeat: Entity<InputState>,
    delay: Entity<InputState>,
    together: Entity<InputState>,
    /// Another environment than usual, for these runs only
    environment: Option<Option<String>>,
    /// The name of a data file, and what is in it
    data: Option<(String, Vec<Row>)>,
    live: Option<Live>,
    /// An earlier run that is shown instead
    past: Option<u64>,
    shown: Option<Outcome>,
    round: Option<usize>,
    selected: Option<usize>,
    pub suite: Option<Editing>,
    _subscriptions: Vec<Subscription>,
}

/// One line of the results
enum Line {
    Folder(String),
    Item(Box<(usize, Target, Item, Option<&'static str>)>),
}

pub fn plural(count: usize, one: &str) -> String {
    format!("{count} {one}{}", if count == 1 { "" } else { "s" })
}

fn took(milliseconds: u64) -> String {
    match milliseconds {
        0..1000 => format!("{milliseconds} ms"),
        1000..60_000 => format!("{:.1} s", milliseconds as f64 / 1e3),
        _ => format!(
            "{} min {} s",
            milliseconds / 60_000,
            milliseconds / 1000 % 60
        ),
    }
}

fn now() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |now| now.as_micros() as u64)
}

/// What is in a collection
pub fn inside<'a>(nodes: &'a [Node], collection: &str) -> &'a [Node] {
    let node = nodes.iter().find(|node| node.id == collection);
    match node.map(|node| &node.kind) {
        Some(Kind::Folder(inside)) => inside,
        _ => &[],
    }
}

/// The folder of every request
fn folders(nodes: &[Node], around: &str, found: &mut HashMap<String, String>) {
    for node in nodes {
        match &node.kind {
            Kind::Folder(inside) if around.is_empty() => folders(inside, &node.name, found),
            Kind::Folder(inside) => folders(inside, &format!("{around} / {}", node.name), found),
            _ => drop(found.insert(node.id.clone(), around.into())),
        }
    }
}

/// A button that opens a list to choose from
pub fn choice<T: Clone + PartialEq + 'static>(
    id: &'static str,
    label: &'static str,
    current: &T,
    choices: Vec<(T, String)>,
    pick: impl Fn(&mut Main, T, &mut Window, &mut Context<Main>) + Clone + 'static,
    cx: &mut Context<Main>,
) -> AnyElement {
    let main = cx.entity().downgrade();
    let index = choices.iter().position(|(value, _)| value == current);
    let shown = index.map_or(String::new(), |index| choices[index].1.clone());
    Button::new(id)
        .h(CONTROL)
        .outline()
        .dropdown_caret(true)
        .accessibility_label(format!("{label}: {shown}"))
        .child(div().min_w_0().truncate().child(shown))
        .dropdown_menu(move |menu, _, _| {
            let menu = menu.scrollable(true).max_h(px(320.));
            let choices = choices.iter().enumerate();
            choices.fold(menu, |menu, (at, (value, name))| {
                let (main, value, pick) = (main.clone(), value.clone(), pick.clone());
                let item = crate::menu::row(name.clone()).checked(Some(at) == index);
                menu.item(item.on_click(move |_, window, cx| {
                    main.update(cx, |main, cx| pick(main, value.clone(), window, cx))
                        .ok();
                }))
            })
        })
        .into_any_element()
}

impl Main {
    pub(super) fn open_run(
        &mut self,
        collection: &str,
        section: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_first = false;
        self.close_past(cx);
        self.select(run_of(collection).into(), window, cx);
        if let Some(screen) = self.runs.get_mut(collection) {
            screen.section = section;
            screen.past = None;
        }
        self.show_run(collection, window, cx);
    }

    /// Runs only what is in a folder
    pub(super) fn open_run_of_folder(
        &mut self,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((collection, _)) = folder.split_once(':') else {
            return;
        };
        let collection = format!("{collection}:");
        self.open_run(&collection, SETUP, window, cx);
        if let Some(screen) = self.runs.get(&collection) {
            screen.picker.clone().update(cx, |picker, cx| {
                picker.choose_only(folder);
                cx.emit(Picked);
            });
            self.set_up(&collection, |setup| setup.suite.clear(), cx);
        }
    }

    /// Makes what the tab needs, and takes over what is in the files now
    pub(super) fn show_run(
        &mut self,
        collection: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let nodes = inside(&self.nodes, collection);
        if let Some(screen) = self.runs.get(collection) {
            screen.picker.update(cx, |picker, cx| {
                if picker.fill(nodes) {
                    cx.notify();
                }
            });
        } else {
            let setup = self.setup(collection);
            let picker = cx.new(|_| Picker::new(nodes, setup.left_out.clone()));
            let mut subscriptions = Vec::new();
            let id = collection.to_string();
            subscriptions.push(cx.subscribe(&picker, move |this, picker, _: &Picked, cx| {
                let left_out = picker.read(cx).left_out.clone();
                this.set_up(&id, |setup| setup.left_out = left_out, cx);
            }));
            type Field = fn(&mut Setup) -> &mut usize;
            let mut number = |least: usize, most: usize, field: Field| {
                let value = *field(&mut setup.clone());
                let input =
                    cx.new(|cx| InputState::new(window, cx).default_value(value.to_string()));
                let id = collection.to_string();
                let hear = move |this: &mut Self,
                                 input: &Entity<InputState>,
                                 event: &InputEvent,
                                 window: &mut Window,
                                 cx: &mut Context<Self>| {
                    let text = input.read(cx).value().trim().to_string();
                    let value = text.parse().unwrap_or(least).clamp(least, most);
                    match event {
                        InputEvent::Change => this.set_up(&id, |setup| *field(setup) = value, cx),
                        // Shows what counts
                        InputEvent::Blur if text != value.to_string() => input
                            .update(cx, |input, cx| {
                                input.set_value(value.to_string(), window, cx)
                            }),
                        _ => {}
                    }
                };
                subscriptions.push(cx.subscribe_in(&input, window, hear));
                input
            };
            let repeat = number(1, MOST_ROUNDS, |setup| &mut setup.repeat);
            let delay = number(0, MOST_DELAY, |setup| &mut setup.delay);
            let together = number(1, MOST_TOGETHER, |setup| &mut setup.together);
            let screen = Screen {
                section: SETUP,
                picker,
                repeat,
                delay,
                together,
                environment: None,
                data: None,
                live: None,
                past: None,
                shown: None,
                round: None,
                selected: None,
                suite: None,
                _subscriptions: subscriptions,
            };
            self.runs.insert(collection.into(), screen);
        }
        self.show_suite(collection, window, cx);
        cx.notify();
    }

    /// Ends the runs whose tab is closed, and lets go of their responses
    pub(super) fn drop_runs(&mut self) {
        let tabs = self.space().tabs.clone();
        let is_gone = |id: &str| !tabs.iter().any(|tab| *tab == run_of(id));
        self.answers.retain(|key, _| {
            let run = key.split_once('#').map(|(run, _)| owner_of(run));
            !run.is_some_and(is_gone)
        });
        self.runs.retain(|id, _| !is_gone(id));
    }

    fn setup(&self, collection: &str) -> Setup {
        let mut setup = self.space().setups.get(collection).cloned();
        let setup = setup.get_or_insert_default();
        // Its file can be gone
        if !self
            .suites(collection)
            .any(|(path, _)| *path == setup.suite)
        {
            setup.suite.clear();
        }
        setup.clone()
    }

    pub(super) fn set_up(
        &mut self,
        collection: &str,
        change: impl FnOnce(&mut Setup),
        cx: &mut Context<Self>,
    ) {
        let setups = &mut self.space_mut().setups;
        change(setups.entry(collection.into()).or_default());
        self.remember();
        cx.notify();
    }

    pub(super) fn suites(
        &self,
        collection: &str,
    ) -> impl Iterator<Item = (&String, &pingpong_core::Suite)> {
        let found = self
            .opened
            .iter()
            .filter_map(|opened| opened.find(collection));
        found.flat_map(|(_, collection, _)| &collection.project.suites)
    }

    /// The one that somebody chose here, the one of the suite, or the one in use
    fn environment_of(&self, collection: &str) -> Option<String> {
        let names = self.opened.as_ref()?.environments(collection);
        let chosen = self
            .runs
            .get(collection)
            .and_then(|it| it.environment.clone());
        let suite = self.setup(collection).suite;
        let own = self.suites(collection).find(|(path, _)| **path == suite);
        let own = own.and_then(|(_, suite)| suite.environment.clone());
        chosen
            .unwrap_or_else(|| own.or_else(|| self.space().environment.clone()))
            .filter(|name| names.contains(name))
    }

    /// The ids of what runs next
    fn next_requests(&self, collection: &str, cx: &App) -> Vec<String> {
        let suite = self.setup(collection).suite;
        if let Some((_, suite)) = self.suites(collection).find(|(path, _)| **path == suite) {
            let steps = suite.steps.iter();
            return steps
                .map(|step| format!("{collection}{}", step.request))
                .collect();
        }
        let screen = self.runs.get(collection);
        screen.map_or(Vec::new(), |screen| screen.picker.read(cx).chosen())
    }

    pub(super) fn target(&self, id: &str, folders: &HashMap<String, String>) -> Target {
        let opened = self.opened.as_ref();
        let request = opened
            .and_then(|opened| opened.request(id))
            .map(method_and_url);
        let (method, url) = request.unwrap_or_default();
        let path = id.split_once(':').map_or(id, |(_, path)| path);
        Target {
            id: id.into(),
            name: name_of_node(&self.nodes, id).unwrap_or_else(|| path.into()),
            method,
            url,
            folder: folders.get(id).cloned().unwrap_or_default(),
        }
    }

    /// Runs as soon as everything is saved
    pub(super) fn start_run(
        &mut self,
        collection: &str,
        start: Start,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let screen = self.runs.get(collection);
        let is_active = screen.and_then(|screen| screen.live.as_ref());
        if is_active.is_some_and(Live::is_active) || !self.is_free(cx) {
            return;
        }
        self.starting = Some((collection.into(), start));
        self.save(window, cx);
    }

    pub(super) fn start_now(
        &mut self,
        collection: String,
        start: Start,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let positions = match start {
            Start::New => {
                let setup = self.setup(&collection);
                let is_suite = !setup.suite.is_empty();
                let mut around = HashMap::new();
                // A suite has its own order, so its requests can't be put together by folder
                if !is_suite {
                    folders(inside(&self.nodes, &collection), "", &mut around);
                }
                let ids = self.next_requests(&collection, cx);
                let targets: Vec<_> = ids.iter().map(|id| self.target(id, &around)).collect();
                let suite = self
                    .suites(&collection)
                    .find(|(path, _)| **path == setup.suite);
                let goes_on = suite.is_some_and(|(_, suite)| {
                    suite.on_failure == pingpong_core::OnFailure::Continue
                });
                let environment = self.environment_of(&collection);
                let Some(screen) = self.runs.get_mut(&collection) else {
                    return;
                };
                let rounds = match &screen.data {
                    Some((_, rows)) => rows.clone(),
                    None => vec![Row::new(); setup.repeat.clamp(1, MOST_ROUNDS)],
                };
                let count = targets.len() * rounds.len();
                if count == 0 {
                    return;
                }
                let plan = Plan {
                    collection: collection.clone(),
                    environment,
                    suite: setup.suite,
                    targets,
                    rounds,
                    delay: setup.delay.min(MOST_DELAY),
                    together: if is_suite {
                        1
                    } else {
                        setup.together.clamp(1, MOST_TOGETHER)
                    },
                    // A suite says itself whether it goes on after a failure
                    stops: if is_suite { !goes_on } else { setup.stops },
                    sessions: Mutex::default(),
                };
                screen.live = Some(Live {
                    id: now(),
                    plan: Arc::new(plan),
                    items: vec![Item::default(); count],
                    state: State::Running,
                    took: Duration::ZERO,
                    began: Instant::now(),
                    control: Arc::default(),
                });
                (screen.shown, screen.round, screen.selected) = (None, None, None);
                (0..count).collect()
            }
            Start::Again(positions) => positions,
        };
        let live = self.runs.get_mut(&collection).and_then(|screen| {
            (screen.section, screen.past) = (RESULTS, None);
            screen.live.as_mut()
        });
        let Some(live) = live else {
            return;
        };
        for position in &positions {
            live.items[*position] = Item::default();
        }
        live.state = State::Running;
        live.began = Instant::now();
        live.control = Arc::default();
        let (plan, control) = (live.plan.clone(), live.control.clone());
        let start = format!("{}#", run_of(&collection));
        self.answers.retain(|key, _| {
            let position = key.strip_prefix(&start).and_then(|key| key.parse().ok());
            // The list is sorted
            !position.is_some_and(|position| positions.binary_search(&position).is_ok())
        });
        let secrets = self.secrets(&collection, plan.environment.as_deref(), cx);
        let (space, told) = (self.space().clone(), control.clone());
        let work = cx.background_executor().spawn(async move {
            match secrets.await {
                Ok(secrets) => plan.run(&space.open(), &secrets, &positions, &told),
                Err(problem) => told.tell(Event::Problem(problem)),
            }
            told.end.set(Instant::now()).ok();
        });
        work.detach();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let goes_on = this.update_in(cx, |this, window, cx| {
                    this.hear(&collection, &control, window, cx)
                });
                if !goes_on.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
        self.show_answer(window, cx);
    }

    /// Shows what came in since the last time. False when there is nothing more to wait for.
    fn hear(
        &mut self,
        collection: &str,
        control: &Arc<Control>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // First, so that nothing is left behind
        let end = control.end.get().copied();
        let before = self.shown();
        let Some(live) = self
            .runs
            .get_mut(collection)
            .and_then(|it| it.live.as_mut())
        else {
            return false;
        };
        if !Arc::ptr_eq(&live.control, control) || !live.is_active() {
            return false;
        }
        let tab = run_of(collection);
        let mut problem = None;
        let mut has_new = false;
        for event in control.news() {
            match event {
                Event::Started(position) => live.items[position].outcome = Outcome::Running,
                Event::Done(position, item, answer) => {
                    live.items[position] = item;
                    let key = SharedString::from(format!("{tab}#{position}"));
                    has_new |= before.as_ref() == Some(&key);
                    if let Some(answer) = answer {
                        self.answers.insert(key, *answer);
                    }
                }
                Event::Problem(text) => problem = Some(text),
            }
        }
        if let Some(end) = end {
            let why = problem.clone().unwrap_or_else(|| {
                let bad = live
                    .items
                    .iter()
                    .position(|item| !matches!(item.outcome, Outcome::Passed | Outcome::Waiting));
                let targets = &live.plan.targets;
                let name = bad.map_or("", |bad| &targets[bad % targets.len()].name);
                format!("The run stopped after {name} failed")
            });
            live.end(State::Done, &why, end);
            self.keep_run(collection, cx);
            self.tell_end(collection, window, cx);
        }
        if let Some(problem) = problem {
            self.problem = Some(problem.into());
        }
        if has_new || before != self.shown() {
            self.show_answer(window, cx);
        }
        cx.notify();
        end.is_none()
    }

    /// Somebody who is looking at it sees how it went
    fn tell_end(&self, collection: &str, window: &mut Window, cx: &mut Context<Self>) {
        let is_shown = self.selected.as_deref() == Some(&run_of(collection)) && self.past.is_none();
        let live = self.runs.get(collection).and_then(|it| it.live.as_ref());
        let Some(live) = live.filter(|_| !is_shown) else {
            return;
        };
        let name = name_of_node(&self.nodes, collection).unwrap_or_default();
        let passed = live
            .items
            .iter()
            .filter(|item| item.outcome == Outcome::Passed);
        let (passed, all) = (passed.count(), plural(live.items.len(), "request"));
        window.push_notification(format!("{name}: {passed} of {all} passed"), cx);
    }

    /// Keeps how the run went, without its responses
    fn keep_run(&mut self, collection: &str, cx: &mut Context<Self>) {
        let live = self.runs.get(collection).and_then(|it| it.live.as_ref());
        let is_done = |item: &Item| matches!(item.outcome, Outcome::Passed | Outcome::Failed);
        let is_sent = |live: &&Live| live.items.iter().any(is_done);
        let Some(live) = live.filter(is_sent) else {
            return;
        };
        if !self.state.settings.saves_history {
            return;
        }
        let is_stopped = live.state == State::Stopped;
        let past = PastRun::new(live.id, &live.plan, &live.items, live.took, is_stopped);
        let gone = run::add(&mut self.past_runs, past.clone());
        let folder = self.space().runs();
        let write = cx.background_executor().spawn(async move {
            gone.iter()
                .for_each(|id| history::remove_file(&folder, *id));
            // One that was sent again takes the place of what it was
            history::remove_file(&folder, past.id);
            history::write_file(&folder, past.id, &past)
        });
        cx.spawn(async move |this, cx| {
            if let Err(problem) = write.await {
                this.update(cx, |this, cx| {
                    this.problem = Some(problem.into());
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn stop_run(&mut self, collection: &str, window: &mut Window, cx: &mut Context<Self>) {
        let live = self
            .runs
            .get_mut(collection)
            .and_then(|it| it.live.as_mut());
        if let Some(live) = live.filter(|live| live.is_active()) {
            live.control.is_stopped.store(true, Ordering::Relaxed);
            live.end(
                State::Stopped,
                "The run was stopped before its answer came",
                Instant::now(),
            );
            self.keep_run(collection, cx);
            self.show_answer(window, cx);
        }
    }

    fn pause_run(&mut self, collection: &str, cx: &mut Context<Self>) {
        let live = self
            .runs
            .get_mut(collection)
            .and_then(|it| it.live.as_mut());
        if let Some(live) = live.filter(|live| live.is_active()) {
            let is_paused = live.state == State::Running;
            live.control.is_paused.store(is_paused, Ordering::Relaxed);
            live.state = if is_paused {
                State::Paused
            } else {
                State::Running
            };
            cx.notify();
        }
    }

    /// The first round with a failure, unless somebody chose another one
    fn round_of(screen: &Screen, live: &Live) -> usize {
        let failed = || {
            live.items
                .iter()
                .position(|it| it.outcome == Outcome::Failed)
        };
        let first = || failed().map_or(0, |position| live.plan.round(position));
        screen.round.unwrap_or_else(first)
    }

    /// The place of the request whose details are shown
    fn position(&self, screen: &Screen) -> usize {
        if let Some(position) = screen.selected {
            return position;
        }
        let failed = |items: &[Item]| items.iter().position(|it| it.outcome == Outcome::Failed);
        if let Some(past) = self.past_run(screen) {
            return failed(&past.items).unwrap_or(0);
        }
        let Some(live) = &screen.live else { return 0 };
        let count = live.plan.targets.len();
        let start = Self::round_of(screen, live) * count;
        start + failed(&live.items[start..start + count]).unwrap_or(0)
    }

    fn past_run(&self, screen: &Screen) -> Option<&PastRun> {
        let id = screen.past?;
        self.past_runs.iter().find(|run| run.id == id)
    }

    /// The key of the answer that a run shows
    pub(super) fn answer_of_run(&self) -> Option<SharedString> {
        let tab = self.selected.as_ref().filter(|id| is_run(id))?;
        let screen = self.runs.get(owner_of(tab))?;
        if screen.section != RESULTS || screen.past.is_some() {
            return None;
        }
        Some(format!("{tab}#{}", self.position(screen)).into())
    }

    /// What `⌘↩` does here
    pub(super) fn run_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.selected.clone().filter(|id| is_run(id)) {
            self.start_run(owner_of(&id), Start::New, window, cx);
        }
    }

    fn ask_data(&mut self, collection: String, window: &mut Window, cx: &mut Context<Self>) {
        let options = PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use".into()),
        };
        let chosen = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(files))) = chosen.await else {
                return;
            };
            let Some(file) = files.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                this.use_data(collection, file, window, cx)
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn use_data(
        &mut self,
        collection: String,
        file: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let read = cx.background_executor().spawn(async move {
            let name = crate::project::name_of(&file);
            let read = || {
                let size = std::fs::metadata(&file).map_err(|error| error.to_string())?;
                if size.len() > crate::import::MOST_BYTES {
                    return Err("It is larger than 50 MB.".to_string());
                }
                let text = std::fs::read_to_string(&file).map_err(|error| error.to_string())?;
                let ending = file.extension().unwrap_or_default();
                parse_rows(&text, ending.eq_ignore_ascii_case("json"))
                    .map_err(|problem| format!("{problem}."))
            };
            read()
                .map(|rows| (name.clone(), rows))
                .map_err(|problem| format!("{name} can't be used. {problem}"))
        });
        cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            this.update_in(cx, |this, window, cx| {
                match read {
                    Ok((name, mut rows)) => {
                        let count = rows.len();
                        rows.truncate(MOST_ROUNDS);
                        if count > MOST_ROUNDS {
                            let text = format!(
                                "{name} has {count} rows. A run uses the first {MOST_ROUNDS}."
                            );
                            window.push_notification(text, cx);
                        }
                        if let Some(screen) = this.runs.get_mut(&collection) {
                            screen.data = Some((name, rows));
                        }
                    }
                    Err(problem) => this.problem = Some(problem.into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // What it looks like

    /// Changes what this tab shows
    fn change_look(
        &mut self,
        collection: &str,
        change: impl FnOnce(&mut Screen),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(screen) = self.runs.get_mut(collection) {
            change(screen);
        }
        self.show_answer(window, cx);
    }

    pub(super) fn run_view(&self, id: &SharedString, cx: &mut Context<Self>) -> AnyElement {
        let collection = owner_of(id).to_string();
        let Some(screen) = self.runs.get(&collection) else {
            return div().into_any_element();
        };
        let past = self
            .past_runs
            .iter()
            .filter(|run| run.collection == collection);
        let counts = [0, 0, past.count(), self.suites(&collection).count()];
        let names = ["Set up", "Results", "Earlier runs", "Suites"];
        let tabs = names.iter().zip(counts).map(|(name, count)| match count {
            0 => name.to_string(),
            _ => format!("{name} {count}"),
        });
        let name = name_of_node(&self.nodes, &collection).unwrap_or_default();
        let content = match screen.section {
            SETUP => self.setup_view(&collection, screen, cx),
            RESULTS => self.results_view(&collection, screen, cx),
            EARLIER => self.earlier_view(&collection, cx),
            _ => self.suites_view(&collection, screen, cx),
        };
        let owner = collection.clone();
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .h(px(56.))
                    .flex_none()
                    .px_3()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_lg()
                            .font_semibold()
                            .child(format!("Run {name}")),
                    )
                    .children(self.run_buttons(&collection, screen, cx)),
            )
            .child(
                h_flex()
                    .h(px(36.))
                    .flex_none()
                    .px_3()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(tab_row(
                        "run-parts",
                        tabs,
                        screen.section,
                        cx.listener(move |this, index: &usize, window, cx| {
                            let index = *index;
                            let open = |screen: &mut Screen| {
                                screen.section = index;
                                if screen.past.take().is_some() {
                                    screen.selected = None;
                                }
                            };
                            this.change_look(&owner, open, window, cx)
                        }),
                    )),
            )
            .child(div().flex_1().min_h_0().child(content))
            .into_any_element()
    }

    fn run_buttons(
        &self,
        collection: &str,
        screen: &Screen,
        cx: &mut Context<Self>,
    ) -> Vec<Button> {
        let button = |id: &'static str, icon: Icons, label: String| {
            Button::new(id)
                .h(CONTROL)
                .icon(Icon::new(icon))
                .label(label)
        };
        let id = || collection.to_string();
        let live = screen.live.as_ref();
        if let Some(live) = live.filter(|live| live.is_active()) {
            let (icon, label) = match live.state {
                State::Paused => (Icons::Play, "Resume"),
                _ => (Icons::Pause, "Pause"),
            };
            let (pause, stop) = (id(), id());
            return vec![
                button("pause", icon, label.into())
                    .outline()
                    .on_click(cx.listener(move |this, _, _, cx| this.pause_run(&pause, cx))),
                button("stop", Icons::Square, "Stop".into())
                    .outline()
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.stop_run(&stop, window, cx)),
                    ),
            ];
        }
        let mut buttons = Vec::new();
        let is_shown = screen.section == RESULTS && screen.past.is_none();
        let live = live.filter(|_| is_shown);
        if let Some(live) = live {
            let is_left = |item: &Item| matches!(item.outcome, Outcome::Failed | Outcome::NotSent);
            let items = live.items.iter().enumerate();
            let left = items.filter(|(_, item)| is_left(item)).map(|(at, _)| at);
            let left: Vec<_> = left.collect();
            if !left.is_empty() {
                let retry = id();
                let label = format!("Retry {}", left.len());
                buttons.push(button("retry", Icons::RotateCw, label).outline().on_click(
                    cx.listener(move |this, _, window, cx| {
                        this.start_run(&retry, Start::Again(left.clone()), window, cx)
                    }),
                ));
            }
        }
        // There, each suite has its own
        if screen.section == SUITES {
            return buttons;
        }
        let rounds = match &screen.data {
            Some((_, rows)) => rows.len(),
            None => self.setup(collection).repeat.clamp(1, MOST_ROUNDS),
        };
        let count = self.next_requests(collection, cx).len() * rounds;
        let label = match live {
            Some(_) => "Run again".into(),
            None => format!("Run {}", plural(count, "request")),
        };
        let start = id();
        buttons.push(
            button("run", Icons::Play, label)
                .primary()
                .disabled(count == 0)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.start_run(&start, Start::New, window, cx)
                })),
        );
        buttons
    }

    fn setup_view(&self, collection: &str, screen: &Screen, cx: &mut Context<Self>) -> AnyElement {
        let quiet = cx.theme().muted_foreground;
        let setup = self.setup(collection);
        let suite = self
            .suites(collection)
            .find(|(path, _)| **path == setup.suite);
        let suite = suite.map(|(_, suite)| suite);
        let field = |label: &'static str, input: AnyElement, note: Option<String>| {
            v_flex()
                .gap_1()
                .child(div().font_medium().child(label))
                .child(input)
                .children(note.map(|note| div().text_xs().text_color(quiet).child(note)))
        };
        let number = |input: &Entity<InputState>, label: &'static str, unit: &'static str| {
            Input::new(input)
                .min_h(CONTROL)
                .aria_label(label)
                .suffix(div().text_color(quiet).child(unit))
        };

        let mut whats = vec![(String::new(), "Requests I choose".to_string())];
        let suites = self.suites(collection);
        whats.extend(suites.map(|(path, suite)| (path.clone(), suite.info.name.clone())));
        let owner = collection.to_string();
        let what = (whats.len() > 1).then(|| {
            let pick =
                move |main: &mut Main, path: String, _: &mut Window, cx: &mut Context<Main>| {
                    if let Some(screen) = main.runs.get_mut(&owner) {
                        screen.environment = None;
                    }
                    main.set_up(&owner, |setup| setup.suite = path, cx)
                };
            let what = choice("what", "What to run", &setup.suite, whats, pick, cx);
            field("What to run", h_flex().child(what).into_any_element(), None)
        });
        let count = match suite {
            Some(suite) => suite.steps.len().to_string(),
            None => {
                let picker = screen.picker.read(cx);
                format!("{} of {}", picker.chosen().len(), picker.count())
            }
        };
        let requests = match suite {
            Some(suite) => {
                let steps = suite.steps.iter().enumerate().map(|(index, step)| {
                    let target =
                        self.target(&format!("{collection}{}", step.request), &HashMap::new());
                    self.step(index, &target, cx)
                });
                let steps: Vec<_> = steps.collect();
                v_flex()
                    .id("steps")
                    .size_full()
                    .overflow_y_scroll()
                    .children(steps)
                    .into_any_element()
            }
            None => screen.picker.clone().into_any_element(),
        };
        let left = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .p_3()
            .gap_3()
            .children(what)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_semibold()
                            .child("Requests, in the order they are sent"),
                    )
                    .child(div().flex_none().text_color(quiet).child(count)),
            )
            .child(div().flex_1().min_h_0().child(requests));

        let mut environments = vec![(None, "No environment".to_string())];
        let names = self.opened.iter();
        let names = names.flat_map(|opened| opened.environments(collection));
        environments.extend(names.map(|name| (Some(name.clone()), name)));
        let owner = collection.to_string();
        let environment = choice(
            "run-environment",
            "Environment",
            &self.environment_of(collection),
            environments,
            move |main, name, window, cx| {
                main.change_look(&owner, |screen| screen.environment = Some(name), window, cx)
            },
            cx,
        );
        let (choose, forget) = (collection.to_string(), collection.to_string());
        let (data, note) = match &screen.data {
            None => (
                Button::new("data")
                    .h(CONTROL)
                    .outline()
                    .icon(Icon::new(Icons::Upload))
                    .label("Choose a CSV or JSON file")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.ask_data(choose.clone(), window, cx)
                    }))
                    .into_any_element(),
                "Runs once for each row. Each column is a variable.".to_string(),
            ),
            Some((name, rows)) => {
                let columns = rows.iter().flat_map(|row| row.keys().cloned());
                let columns = columns.collect::<std::collections::BTreeSet<_>>();
                let columns: Vec<_> = columns.into_iter().collect();
                (
                    h_flex()
                        .h(CONTROL)
                        .gap_2()
                        .child(div().min_w_0().truncate().child(name.clone()))
                        .child(div().text_color(quiet).child(plural(rows.len(), "row")))
                        .child(
                            Button::new("forget-data")
                                .ghost()
                                .small()
                                .icon(IconName::Close)
                                .accessibility_label(format!("Run without {name}"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.change_look(
                                        &forget,
                                        |screen| screen.data = None,
                                        window,
                                        cx,
                                    )
                                })),
                        )
                        .into_any_element(),
                    format!("Runs once for each row, with {}.", columns.join(", ")),
                )
            }
        };
        let owner = collection.to_string();
        let stops = match suite {
            Some(suite) => {
                let what = match suite.on_failure {
                    pingpong_core::OnFailure::Continue => "goes on after a failure",
                    _ => "stops when a request fails",
                };
                div()
                    .text_color(quiet)
                    .child(format!("{} {what}.", suite.info.name))
                    .into_any_element()
            }
            None => Checkbox::new("stops")
                .label("Stop when a request fails")
                .checked(setup.stops)
                .on_change(cx.listener(move |this, is_on: &bool, _, cx| {
                    let is_on = *is_on;
                    this.set_up(&owner, |setup| setup.stops = is_on, cx)
                }))
                .into_any_element(),
        };
        let is_risky = suite.is_none() && setup.together > 1;
        let right = v_flex()
            .id("options")
            .w(px(300.))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .p_3()
            .gap_4()
            .border_l_1()
            .border_color(cx.theme().border)
            .child(field(
                "Environment",
                h_flex().child(environment).into_any_element(),
                Some("Used here only.".into()),
            ))
            .when(screen.data.is_none(), |it| {
                let input = number(&screen.repeat, "Repeat", "times");
                it.child(field("Repeat", input.into_any_element(), None))
            })
            .child(field("Run with a data file", data, Some(note)))
            .child({
                let input = number(&screen.delay, "Wait between requests", "ms");
                field("Wait between requests", input.into_any_element(), None)
            })
            .when(suite.is_none(), |it| {
                let input = number(&screen.together, "At the same time", "requests");
                it.child(field("At the same time", input.into_any_element(), None))
            })
            .when(is_risky, |it| {
                it.child(message("A request can't rely on what another one saves when they run at the same time.".into(), cx))
            })
            .child(stops);
        h_flex()
            .size_full()
            .items_start()
            .child(left)
            .child(right)
            .into_any_element()
    }

    /// One request of a suite
    pub(super) fn step(&self, index: usize, target: &Target, cx: &App) -> Div {
        let opened = self.opened.as_ref();
        let is_there = opened.is_some_and(|opened| opened.text(&target.id).is_some());
        h_flex()
            .h(px(32.))
            .gap_2()
            .child(
                div()
                    .w(px(24.))
                    .flex_none()
                    .text_color(cx.theme().muted_foreground)
                    .child((index + 1).to_string()),
            )
            .child(if is_there {
                method_label(&target.method, cx).into_any_element()
            } else {
                div()
                    .w(px(36.))
                    .text_color(cx.theme().warning_foreground)
                    .child(IconName::TriangleAlert)
                    .into_any_element()
            })
            .child(div().flex_1().min_w_0().truncate().child(if is_there {
                target.name.clone()
            } else {
                format!("{} isn't there any more", target.name)
            }))
    }

    fn results_view(
        &self,
        collection: &str,
        screen: &Screen,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let past = self.past_run(screen);
        let quiet = cx.theme().muted_foreground;
        let (id, suite, environment, targets, all) = match (past, &screen.live) {
            (Some(past), _) => (
                past.id,
                &past.suite,
                &past.environment,
                &past.targets,
                &past.items,
            ),
            (_, Some(live)) => (
                live.id,
                &live.plan.suite,
                &live.plan.environment,
                &live.plan.targets,
                &live.items,
            ),
            _ => {
                return hint(
                    "Nothing has run here yet",
                    "Choose what to run under Set up. The results show up here.",
                    cx,
                );
            }
        };
        let live = screen.live.as_ref().filter(|_| past.is_none());
        let is_active = live.is_some_and(Live::is_active);
        let start = live.map_or(0, |live| Self::round_of(screen, live) * targets.len());
        let items = &all[start..start + targets.len()];
        let last = run::before(
            &self.past_runs,
            id,
            collection,
            suite,
            environment.as_deref(),
        );
        let count = |outcome| all.iter().filter(|item| item.outcome == outcome).count();
        let [passed, failed, not_sent] =
            [Outcome::Passed, Outcome::Failed, Outcome::NotSent].map(count);

        // How it went as a whole
        let when = |id| {
            let (day, time) = moment(id);
            format!("{day}, {time}")
        };
        let mut facts = vec![environment.clone().unwrap_or("No environment".into())];
        match (live, past) {
            (Some(live), _) if is_active => {
                let time = live.took + live.began.elapsed();
                facts.push(format!(
                    "{} of {} done",
                    passed + failed + not_sent,
                    all.len()
                ));
                facts.push(match live.state {
                    State::Paused => "Paused".into(),
                    _ => format!("{} so far", took(time.as_millis() as u64 / 100 * 100)),
                });
            }
            (Some(live), _) => {
                facts.push(when(id));
                let what = if live.state == State::Stopped {
                    "Stopped after"
                } else {
                    "Took"
                };
                facts.push(format!("{what} {}", took(live.took.as_millis() as u64)));
                let checks = all.iter().fold((0, 0), |sum, item| {
                    (sum.0 + item.checks.0, sum.1 + item.checks.1)
                });
                if checks.1 > 0 {
                    facts.push(format!("{} of {} checks passed", checks.0, checks.1));
                }
            }
            (_, Some(past)) => {
                facts.push(when(id));
                let what = if past.is_stopped {
                    "Stopped after"
                } else {
                    "Took"
                };
                facts.push(format!("{what} {}", took(past.took)));
            }
            _ => {}
        }
        let news = |index: usize, item: &Item| {
            last.and_then(|last| last.compare(&targets[index % targets.len()], item.outcome))
        };
        let since = last.filter(|_| !is_active).map(|last| {
            let count = |name| {
                let items = all.iter().enumerate();
                items
                    .filter(|(at, item)| news(*at, item) == Some(name))
                    .count()
            };
            let mut parts = Vec::new();
            match count("New failure") {
                0 => {}
                new => parts.push(plural(new, "new failure")),
            }
            match count("Fixed") {
                0 => {}
                fixed => parts.push(format!("{fixed} fixed")),
            }
            if parts.is_empty() {
                parts.push("nothing new".into());
            }
            format!("Since the run of {}: {}.", when(last.id), parts.join(", "))
        });
        let (green, red) = (cx.theme().success_foreground, cx.theme().danger_foreground);
        let summary = v_flex()
            .p_3()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_x_4()
                    .font_semibold()
                    .child(div().text_color(green).child(format!("{passed} passed")))
                    .when(failed > 0, |it| {
                        it.child(div().text_color(red).child(format!("{failed} failed")))
                    })
                    .when(not_sent > 0, |it| {
                        it.child(
                            div()
                                .text_color(quiet)
                                .child(format!("{not_sent} not sent")),
                        )
                    })
                    .child(
                        h_flex()
                            .flex_1()
                            .justify_end()
                            .gap_4()
                            .font_normal()
                            .text_color(quiet)
                            .children(facts),
                    ),
            )
            .children(since.map(|text| div().text_color(quiet).child(text)));

        // The requests of this round
        let shown = screen.shown;
        let is_shown = |item: &Item| shown.is_none_or(|shown| shown == item.outcome);
        let mut lines = Vec::new();
        let mut folder = "";
        for (index, item) in items.iter().enumerate().filter(|(_, item)| is_shown(item)) {
            let target = &targets[index];
            if target.folder != folder {
                folder = &target.folder;
                lines.push(Line::Folder(folder.to_string()));
            }
            let line = (
                start + index,
                target.clone(),
                item.clone(),
                news(index, item),
            );
            lines.push(Line::Item(Box::new(line)));
        }
        let filters = [
            ("All", None),
            ("Failed", Some(Outcome::Failed)),
            ("Not sent", Some(Outcome::NotSent)),
        ];
        let filters = filters.into_iter().filter_map(|(name, outcome)| {
            let is_it = |item: &&Item| outcome.is_none_or(|outcome| outcome == item.outcome);
            let count = items.iter().filter(is_it).count();
            if count == 0 && shown != outcome {
                return None;
            }
            let owner = collection.to_string();
            Some(
                Button::new(name)
                    .ghost()
                    .small()
                    .selected(shown == outcome)
                    .label(format!("{name} {count}"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.change_look(&owner, |screen| screen.shown = outcome, window, cx)
                    })),
            )
        });
        let filters: Vec<_> = filters.collect();
        let round = live.filter(|live| live.plan.rounds.len() > 1).map(|live| {
            let names = live.plan.rounds.iter().enumerate().map(|(index, row)| {
                let own = &live.items[index * targets.len()..][..targets.len()];
                let has_failed = own.iter().any(|item| item.outcome == Outcome::Failed);
                let mark = if has_failed { ", failed" } else { "" };
                // The first values say which row it is
                let values = row.iter().take(2).map(|(name, value)| {
                    let value = value.as_str().map_or(value.to_string(), String::from);
                    format!("{name} {value}")
                });
                let values = values.collect::<Vec<_>>().join(", ");
                let values: String = values.chars().take(40).collect();
                let name = match values.as_str() {
                    "" => format!("Round {}", index + 1),
                    _ => format!("{}: {values}", index + 1),
                };
                (index, format!("{name}{mark}"))
            });
            let owner = collection.to_string();
            let pick =
                move |main: &mut Main, round, window: &mut Window, cx: &mut Context<Main>| {
                    let look = |screen: &mut Screen| {
                        (screen.round, screen.selected) = (Some(round), None);
                    };
                    main.change_look(&owner, look, window, cx)
                };
            choice(
                "round",
                "Round",
                &(start / targets.len()),
                names.collect(),
                pick,
                cx,
            )
        });
        let position = self.position(screen);
        let (lines, owner) = (Rc::new(lines), collection.to_string());
        let is_empty = lines.is_empty();
        let rows = uniform_list(
            "results",
            lines.len(),
            cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                let line = |index: usize| line(&lines[index], position, &owner, cx);
                range.map(line).collect::<Vec<_>>()
            }),
        );
        let list = v_flex()
            .size_full()
            .child(
                h_flex()
                    .p_2()
                    .gap_1()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .children(filters)
                    .child(div().flex_1())
                    .children(round),
            )
            .when(is_empty, |list| {
                list.child(div().p_3().text_color(quiet).child("Nothing here"))
            })
            .child(rows.flex_1().min_h_0());

        let index = position % targets.len();
        let item = all.get(position).cloned().unwrap_or_default();
        let detail = self.detail(collection, position, &targets[index], &item, live, cx);
        let content = super::beside(summary, list.into_any_element(), detail);
        content.into_any_element()
    }

    /// Everything about one request of a run
    fn detail(
        &self,
        collection: &str,
        position: usize,
        target: &Target,
        item: &Item,
        live: Option<&Live>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let quiet = cx.theme().muted_foreground;
        let key = SharedString::from(format!("{}#{position}", run_of(collection)));
        let has_answer = live.is_some() && self.answers.contains_key(&key);
        let is_known = self.methods.contains_key(target.id.as_str());
        let open = SharedString::from(target.id.clone());
        let again = collection.to_string();
        let note = match item.outcome {
            Outcome::Waiting => "It waits for the requests before it.",
            Outcome::Running => "It is on its way.",
            _ if live.is_none() => "PingPong keeps how earlier runs went, not their responses.",
            Outcome::NotSent => "",
            _ => "This response isn't kept, because the run has so many. Send it again to see it.",
        };
        v_flex()
            .size_full()
            .child(
                v_flex()
                    .p_3()
                    .gap_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(method_label(&target.method, cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_semibold()
                                    .child(target.name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .text_color(quiet)
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(target.url.clone()),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .when(is_known, |it| {
                                it.child(
                                    Button::new("open-request")
                                        .h(CONTROL)
                                        .outline()
                                        .label("Open request")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.select(open.clone(), window, cx)
                                        })),
                                )
                            })
                            .when(live.is_some_and(|live| !live.is_active()), |it| {
                                it.child(
                                    Button::new("send-again")
                                        .h(CONTROL)
                                        .outline()
                                        .label("Send again")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            let start = Start::Again(vec![position]);
                                            this.start_run(&again, start, window, cx)
                                        })),
                                )
                            }),
                    ),
            )
            .child(if has_answer {
                let answer = self.response(&key, cx);
                div().flex_1().min_h_0().child(answer).into_any_element()
            } else {
                v_flex()
                    .p_3()
                    .gap_2()
                    .children(item.why.clone())
                    .child(div().text_color(quiet).child(note))
                    .into_any_element()
            })
            .into_any_element()
    }

    fn earlier_view(&self, collection: &str, cx: &mut Context<Self>) -> AnyElement {
        let quiet = cx.theme().muted_foreground;
        let (green, red) = (cx.theme().success_foreground, cx.theme().danger_foreground);
        let runs = self
            .past_runs
            .iter()
            .filter(|run| run.collection == collection);
        let rows = runs.map(|run| {
            let (day, time) = moment(run.id);
            let when = format!("{day}, {time}");
            let suite = self
                .suites(collection)
                .find(|(path, _)| **path == run.suite);
            let mut about = vec![run.environment.clone().unwrap_or("No environment".into())];
            about.push(match suite {
                Some((_, suite)) => suite.info.name.clone(),
                None if !run.suite.is_empty() => run.suite.clone(),
                None => plural(run.items.len(), "request"),
            });
            if run.rounds > 1 {
                about.push(plural(run.rounds, "round"));
            }
            if run.is_stopped {
                about.push("stopped".into());
            }
            let [passed, failed, not_sent] =
                [Outcome::Passed, Outcome::Failed, Outcome::NotSent].map(|it| run.count(it));
            let (text, color) = match (failed, not_sent) {
                (0, 0) => ("All passed".to_string(), green),
                (0, _) => (format!("{passed} passed, {not_sent} not sent"), quiet),
                (_, 0) => (format!("{failed} failed"), red),
                _ => (format!("{failed} failed, {not_sent} not sent"), red),
            };
            let (id, owner) = (run.id, collection.to_string());
            Button::new(("earlier", id))
                .ghost()
                .w_full()
                .h(px(48.))
                .accessibility_label(format!("The run of {when}, {text}"))
                .child(
                    h_flex()
                        .w_full()
                        .gap_4()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .items_start()
                                .child(div().font_medium().child(when))
                                .child(div().text_xs().text_color(quiet).child(about.join(", "))),
                        )
                        .child(div().text_color(color).child(text))
                        .child(
                            div()
                                .w(px(90.))
                                .flex_none()
                                .text_color(quiet)
                                .child(took(run.took)),
                        ),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    let live = this.runs.get(&owner).and_then(|it| it.live.as_ref());
                    // The one that is still here has its responses
                    let past = (live.map(|live| live.id) != Some(id)).then_some(id);
                    let open = |screen: &mut Screen| {
                        (screen.section, screen.past) = (RESULTS, past);
                        (screen.selected, screen.shown) = (None, None);
                    };
                    this.change_look(&owner, open, window, cx)
                }))
        });
        let rows: Vec<_> = rows.collect();
        if rows.is_empty() {
            let text = if self.state.settings.saves_history {
                "The last 20 runs of a collection are kept here, without their responses."
            } else {
                "The history is off. You can turn it on in the settings."
            };
            return hint("No runs yet", text, cx);
        }
        v_flex()
            .id("earlier-runs")
            .size_full()
            .overflow_y_scroll()
            .p_2()
            .children(rows)
            .into_any_element()
    }
}

/// What a place without anything in it is for
pub fn hint(title: &'static str, text: &'static str, cx: &App) -> AnyElement {
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_1()
        .p_3()
        .child(div().font_semibold().child(title))
        .child(div().text_color(cx.theme().muted_foreground).child(text))
        .into_any_element()
}

fn line(line: &Line, selected: usize, owner: &str, cx: &mut Context<Main>) -> AnyElement {
    let quiet = cx.theme().muted_foreground;
    let height = px(44.);
    let (position, target, item, news) = match line {
        Line::Folder(name) => {
            let name = if name.is_empty() {
                "Not in a folder"
            } else {
                name
            };
            return h_flex()
                .h(height)
                .px_3()
                .items_end()
                .pb_2()
                .font_medium()
                .child(name.to_string())
                .into_any_element();
        }
        Line::Item(line) => &**line,
    };
    let (icon, color, label) = match item.outcome {
        Outcome::Waiting => (Icon::new(Icons::Clock), quiet, "Waiting"),
        Outcome::Running => (Icon::new(Icons::Send), cx.theme().primary, "Sending"),
        Outcome::Passed => (
            IconName::CircleCheck.into(),
            cx.theme().success_foreground,
            "Passed",
        ),
        Outcome::Failed => (
            IconName::CircleX.into(),
            cx.theme().danger_foreground,
            "Failed",
        ),
        Outcome::NotSent => (IconName::Minus.into(), quiet, "Not sent"),
    };
    let why = item.why.clone().map(|why| match item.outcome {
        Outcome::NotSent => format!("Not sent: {why}"),
        _ => why,
    });
    let (position, owner) = (*position, owner.to_string());
    let is_failed = item.outcome == Outcome::Failed;
    Button::new(("result", position))
        .ghost()
        .w_full()
        .h(height)
        .px_3()
        .selected(position == selected)
        .accessibility_label(format!("{}, {label}", target.name))
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .child(div().text_color(color).child(icon.small()))
                .child(method_label(&target.method, cx))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .items_start()
                        .child(
                            h_flex()
                                .w_full()
                                .gap_2()
                                .child(div().min_w_0().truncate().child(target.name.clone()))
                                .children(news.map(|news| {
                                    let tag = if news == "Fixed" {
                                        Tag::success()
                                    } else {
                                        Tag::danger()
                                    };
                                    tag.small().child(news)
                                })),
                        )
                        .children(why.map(|why| {
                            div()
                                .w_full()
                                .truncate()
                                .text_xs()
                                .text_color(if is_failed { color } else { quiet })
                                .child(why)
                        })),
                )
                .children(
                    item.status
                        .map(|status| status_tag(status).small().child(status.to_string())),
                )
                .child(
                    div()
                        .w(px(56.))
                        .flex_none()
                        .text_right()
                        .text_color(quiet)
                        .children(item.time.map(took)),
                ),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            // The numbers and the round stay when others fail later
            let look = |screen: &mut Screen| screen.selected = Some(position);
            this.change_look(&owner, look, window, cx)
        }))
        .into_any_element()
}
