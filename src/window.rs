pub mod bar;
mod environment;
mod history;
mod import;
mod library;
mod picker;
mod response;
mod run;
mod settings;
mod start;
mod suites;
mod tabs;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use gpui_kit::assets::IconName as Icons;
use gpui_kit::component::VirtualListScrollHandle;
use gpui_kit::component::button::*;
use gpui_kit::component::input::{EditorState, Input, InputEvent, InputState};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::tree::{TreeEvent, TreeItem, TreeState, tree};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use pingpong_core::Outcome;

use crate::draft::Draft;
use crate::form::{CONTROL, Form, FormEvent, editor};
use crate::history::{Brief, Past, Sent};
use crate::project::{
    Answer, HOME, Kind, Node, Opened, Session, is_draft, is_run, method_and_url, owner_of,
};
use crate::run::PastRun;
use crate::space::{self, State, Store, Stuck};
use crate::tabs::tab_row;
use crate::update::{self, Update};
use library::Job;
use response::Sending;

actions!(
    pingpong,
    [
        NewRequest,
        NewProject,
        OpenFolder,
        SaveRequest,
        Send,
        SaveAnswer,
        CancelSend,
        SearchAll,
        Preferences,
        CloseTab,
        ImportFile,
        EditEnvironments
    ]
);

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// What the side shows
#[derive(Clone, Copy, PartialEq)]
pub enum List {
    History,
    Collections,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Results {
    All,
    Successful,
    Failed,
}

/// From the edge of the sidebar to everything in it. Half of it is around the rows, and the rest inside of them.
pub const EDGE: f32 = 12.;

/// How long after the last key the file is saved
const PAUSE: Duration = Duration::from_millis(400);

/// Why changes aren't in their file
fn problem_of(saved: Result<bool, String>) -> Option<String> {
    match saved {
        Ok(true) => None,
        Ok(false) => Some("was changed by another program while you edited it".into()),
        Err(problem) => Some(format!("could not be saved: {problem}")),
    }
}

pub struct Main {
    opened: Option<Arc<Opened>>,
    session: Option<Arc<Session>>,
    problem: Option<SharedString>,
    /// A newer version that somebody can get
    update: Option<Update>,
    /// This is the first start after an update
    is_updated: bool,
    /// A problem that stays until the app starts again
    notice: Option<SharedString>,
    store: Store,
    /// All projects, and which one is open
    state: State,
    /// Nobody has done anything in this project yet, so it says how to start
    is_first: bool,
    /// Where the next request is saved, unless somebody chooses another place
    target: Option<String>,
    tree: Entity<TreeState>,
    /// What each request in the tree shows, by id. Folders are not in it.
    methods: Rc<HashMap<SharedString, Option<String>>>,
    closed: HashSet<SharedString>,
    selected: Option<SharedString>,
    /// shortcut: the last answer of every request stays in memory, limit them when people send many large ones
    answers: HashMap<SharedString, Answer>,
    sending: HashMap<SharedString, Sending>,
    tab: usize,
    list: List,
    /// Narrows the list down
    filter: Entity<InputState>,
    /// What was sent from this project, the newest first
    history: Vec<Brief>,
    /// The lines of the history as it is shown, and their heights
    sent: Rc<Vec<history::Line>>,
    sent_sizes: Rc<Vec<Size<Pixels>>>,
    sent_scroll: VirtualListScrollHandle,
    /// The groups in it that are open
    unfolded: HashSet<String>,
    /// The one from the history that is shown instead of the selected request
    past: Option<Box<Past>>,
    past_file: Entity<EditorState>,
    /// The tab that the next request from the list takes over
    loose: Option<SharedString>,
    /// Shows only a part of the response
    path: Entity<InputState>,
    is_filtering: bool,
    path_problem: Option<&'static str>,
    /// Whether long lines of a response go on in the next one
    wraps: bool,
    /// The response, if it is an image
    image: Option<Arc<Image>>,
    picked: Option<response::Picked>,
    /// Whether a response is shown as it arrived
    is_raw: bool,
    /// What the history shows: everything, or only what went well or wrong
    results: Results,
    form: Entity<Form>,
    /// Edits that aren't in their files yet
    unsaved: BTreeMap<SharedString, Draft>,
    /// The one that is being saved. One at a time, so each starts from what the last one wrote.
    saving: Option<(SharedString, Draft)>,
    stuck: BTreeMap<SharedString, Stuck>,
    /// Stuck edits that somebody wants to have in the file, once it has been read again
    retry: Vec<SharedString>,
    jobs: VecDeque<Job>,
    /// A save or a job is going on
    is_working: bool,
    /// The new ids of requests that were saved somewhere else
    moved: HashMap<SharedString, SharedString>,
    /// Requests to send, and their environments, as soon as everything is saved
    waiting: Vec<(SharedString, Option<String>)>,
    /// The tabs that run collections, by the id of the collection
    runs: HashMap<String, run::Screen>,
    /// How earlier runs went, the newest first
    past_runs: Vec<PastRun>,
    /// A run that starts as soon as everything is saved
    starting: Option<(String, run::Start)>,
    /// Counts the saves. What was read before the last one is out of date.
    version: usize,
    pause: Option<Task<()>>,
    nodes: Vec<Node>,
    body: Entity<EditorState>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl Main {
    pub fn new(
        store: Store,
        state: State,
        folder: Option<PathBuf>,
        problem: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let tree = cx.new(|cx| TreeState::new(cx));
        let form = cx.new(|cx| Form::new(window, cx));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Search collections"));
        let path = cx.new(|cx| InputState::new(window, cx).placeholder("$.items[0].sku"));
        let subscriptions = vec![
            cx.subscribe_in(&path, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.show_answer(window, cx);
                }
            }),
            cx.subscribe_in(
                &filter,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.fill_tree(window, cx);
                        cx.notify();
                    }
                },
            ),
            cx.subscribe_in(&form, window, |this, _, event, window, cx| match event {
                FormEvent::Changed => this.edited(window, cx),
                FormEvent::Send => this.send(&Send, window, cx),
            }),
            // There is no time to wait or ask any more, so what isn't saved yet is saved right away
            cx.on_release(|this, _| this.finish()),
            cx.on_app_quit(|this, _| {
                this.finish();
                async {}
            }),
            cx.observe_in(&tree, window, |this, tree, window, cx| {
                let id = tree.read(cx).selected_item().map(|item| item.id.clone());
                if let Some(id) = id.filter(|id| {
                    this.methods.contains_key(id) && this.selected.as_ref() != Some(id)
                }) {
                    this.choose(id, window, cx);
                }
            }),
            cx.subscribe(&tree, |this, _, event, _| match event {
                TreeEvent::Collapsed(id) => drop(this.closed.insert(id.clone())),
                TreeEvent::Expanded(id) => drop(this.closed.remove(id)),
            }),
            // The files can change in another app
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.read_again(window, cx);
                }
            }),
            cx.observe_window_appearance(window, |this, window, cx| {
                settings::apply(&this.state.settings, window, cx)
            }),
        ];
        let mut this = Main {
            opened: None,
            session: None,
            problem: None,
            update: None,
            is_updated: false,
            notice: None,
            store,
            state,
            is_first: false,
            target: None,
            tree,
            methods: Rc::default(),
            closed: HashSet::new(),
            selected: None,
            answers: HashMap::new(),
            sending: HashMap::new(),
            tab: 0,
            list: List::Collections,
            filter,
            history: Vec::new(),
            sent: Rc::default(),
            sent_sizes: Rc::default(),
            sent_scroll: VirtualListScrollHandle::new(),
            unfolded: HashSet::new(),
            past: None,
            loose: None,
            path,
            is_filtering: false,
            path_problem: None,
            wraps: false,
            image: None,
            picked: None,
            is_raw: false,
            results: Results::All,
            past_file: cx.new(|cx| EditorState::new(window, cx).language("yaml")),
            form,
            unsaved: BTreeMap::new(),
            saving: None,
            stuck: BTreeMap::new(),
            retry: Vec::new(),
            jobs: VecDeque::new(),
            is_working: false,
            moved: HashMap::new(),
            waiting: Vec::new(),
            runs: HashMap::new(),
            past_runs: Vec::new(),
            starting: None,
            version: 0,
            pause: None,
            nodes: Vec::new(),
            body: cx.new(|cx| EditorState::new(window, cx).language("json")),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        settings::apply(&this.state.settings, window, cx);
        this.focus.focus(window, cx);
        this.enter(window, cx);
        this.notice = problem.map(Into::into);
        this.is_updated = this.state.version != update::VERSION;
        this.state.version = update::VERSION.into();
        this.look_for_update(cx);
        if let Some(folder) = folder {
            this.accept(vec![folder], window, cx);
        }
        this
    }

    /// At the start and once a day, because some people never quit the app
    fn look_for_update(&self, cx: &mut Context<Self>) {
        let Some(site) = update::site() else { return };
        cx.spawn(async move |this, cx| {
            loop {
                let asked = this.read_with(cx, |this, _| {
                    let have = this
                        .update
                        .as_ref()
                        .map_or(update::VERSION, Update::version);
                    let looks = this.state.settings.looks_for_updates;
                    looks.then(|| (have.to_string(), this.store.0.join("Update")))
                });
                let Ok(asked) = asked else { return };
                if let Some((have, folder)) = asked {
                    let site = site.clone();
                    let look = async move { update::look(&site, &have, folder) };
                    let found = cx.background_executor().spawn(look).await;
                    let show = this.update(cx, |this, cx| {
                        // Somebody can have switched it off in the meantime
                        if found.is_some() && this.state.settings.looks_for_updates {
                            this.update = found;
                            cx.notify();
                        }
                    });
                    if show.is_err() {
                        return;
                    }
                }
                cx.background_executor().timer(DAY).await;
            }
        })
        .detach();
    }

    /// The last thing the app does
    fn finish(&mut self) {
        self.save_now();
        if let Some(Update::Ready(ready)) = self.update.take()
            && let Err(problem) = ready.install(false)
        {
            eprintln!("The new version couldn't be installed: {problem}");
        }
    }

    /// Velopack opens the app again. It can't do that itself, because its files are being replaced.
    fn restart_to_update(&mut self, cx: &mut Context<Self>) {
        let Some(Update::Ready(ready)) = self.update.take() else {
            return;
        };
        match ready.install(true) {
            Ok(()) => cx.quit(),
            Err(problem) => {
                eprintln!("The new version couldn't be installed: {problem}");
                let version = Update::Ready(ready).version().into();
                self.update = Some(Update::ByHand { version });
                cx.notify();
            }
        }
    }

    fn read_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone().filter(|_| self.opened.is_some()) else {
            return;
        };
        let (space, version) = (self.space().clone(), self.version);
        let read = cx.background_executor().spawn(async move { space.open() });
        cx.spawn_in(window, async move |this, cx| {
            let opened = read.await;
            this.update_in(cx, |this, window, cx| {
                if this.is_open(&session) && this.version == version {
                    this.take_over(opened, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn take_over(&mut self, opened: Opened, window: &mut Window, cx: &mut Context<Self>) {
        self.show(opened, window, cx);
        cx.notify();
    }

    fn edited(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = self.form.read(cx);
        let Some(id) = form.id.clone() else { return };
        let draft = form.draft.clone();
        if let Some(stuck) = self.stuck.get_mut(&id) {
            stuck.draft = draft;
            return;
        }
        self.keep_tab(&id);
        self.unsaved.insert(id, draft);
        self.pause = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            this.update_in(cx, |this, window, cx| this.save(window, cx))
                .ok();
        }));
    }

    /// Saves one request after the other, does what waits for that, and then sends
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(opened), Some(session)) = (self.opened.clone(), self.session.clone()) else {
            return;
        };
        if self.is_working {
            return;
        }
        let Some((id, draft)) = self.unsaved.pop_first() else {
            if let Some(job) = self.suite_job().or_else(|| self.jobs.pop_front()) {
                return self.work(job, window, cx);
            }
            for (id, environment) in std::mem::take(&mut self.waiting) {
                if self.stuck.contains_key(&id) {
                    self.sending.remove(&id);
                } else {
                    self.send_now(id, environment, window, cx);
                }
            }
            if let Some((collection, start)) = self.starting.take() {
                self.start_now(collection, start, window, cx);
            }
            return;
        };
        self.is_working = true;
        self.saving = Some((id.clone(), draft.clone()));
        let space = self.space().clone();
        self.version += 1;
        let work = cx
            .background_executor()
            .spawn(async move { (opened.save(&id, &draft), space.open()) });
        cx.spawn_in(window, async move |this, cx| {
            let (saved, opened) = work.await;
            this.update_in(cx, |this, window, cx| {
                if !this.is_open(&session) {
                    return;
                }
                let Some((id, draft)) = this.saving.take() else {
                    return;
                };
                this.is_working = false;
                this.version += 1;
                if let Some(problem) = problem_of(saved) {
                    // Somebody can have typed on in the meantime
                    let draft = this.unsaved.remove(&id).unwrap_or(draft);
                    this.stuck.insert(id, Stuck { draft, problem });
                }
                this.take_over(opened, window, cx);
                this.save(window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Puts the edits into the file as it is now, also when somebody else changed it
    fn save_anyway(&mut self, id: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        // The file was read again when the edits got stuck, but it can have changed since then
        let retry = id.clone();
        if self.stuck.contains_key(&id) {
            self.run(None, false, |_| Ok(None), window, cx);
            self.retry.push(retry);
        }
        cx.notify();
    }

    fn discard(&mut self, id: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.stuck.remove(id);
        self.remember();
        self.show_file(window, cx);
        self.read_again(window, cx);
    }

    /// Saves everything at once, for when the project closes. The files are read again first, so what another
    /// program wrote elsewhere in them stays. What can't be saved is asked about the next time.
    fn save_now(&mut self) {
        let mut edits = std::mem::take(&mut self.unsaved);
        if let Some((id, draft)) = self.saving.take() {
            edits.entry(id).or_insert(draft);
        }
        let suites: Vec<_> = std::iter::from_fn(|| self.take_suite()).collect();
        if self.opened.is_some() && !(edits.is_empty() && suites.is_empty()) {
            let opened = self.space().open();
            for (collection, path, form) in suites {
                space::save_suite(&opened, &collection, Some(&path), &form).ok();
            }
            for (id, draft) in edits {
                if let Some(problem) = problem_of(opened.save(&id, &draft)) {
                    self.stuck.insert(id, Stuck { draft, problem });
                }
            }
        }
        self.remember();
    }

    /// Another project can be open by the time something is finished
    fn is_open(&self, session: &Arc<Session>) -> bool {
        self.session
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, session))
    }

    /// Takes over what is in the folder now, and keeps what is open and selected
    fn show(&mut self, opened: Opened, window: &mut Window, cx: &mut Context<Self>) {
        self.problem = None;
        for id in std::mem::take(&mut self.retry) {
            if let Some(stuck) = self.stuck.remove(&id) {
                self.unsaved.entry(id).or_insert(stuck.draft);
            }
        }
        if self
            .opened
            .as_ref()
            .is_some_and(|last| last.is_same(&opened))
        {
            return;
        }
        if let Some(home) = opened.root(HOME) {
            // Without files it is new, or its disk isn't there right now
            if !home.files.is_empty() {
                let space = self.space_mut();
                space.name = home.name.clone();
                space.is_new = false;
            }
            window.set_window_title(&self.space().name);
        }
        // A planned collection has its files now
        for link in &mut self.space_mut().projects {
            if link.folder.join("opencollection.yml").exists() {
                link.new = None;
            }
        }
        self.remember();
        let nodes = opened.nodes();
        self.opened = Some(Arc::new(opened));
        if nodes == self.nodes {
            return self.show_file(window, cx);
        }
        let mut methods = HashMap::new();
        list_methods(&nodes, &mut methods);
        self.nodes = nodes;
        self.methods = Rc::new(methods);
        self.selected = self.selected.take().filter(|id| self.is_known(id));
        let mut tabs = std::mem::take(&mut self.space_mut().tabs);
        tabs.retain(|tab| self.is_known(tab));
        self.space_mut().tabs = tabs;
        self.drop_runs();
        self.fill_tree(window, cx);
        self.show_file(window, cx);
    }

    /// Puts the requests that match the search into the list
    fn fill_tree(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let words = match self.list {
            List::Collections => self.filter.read(cx).value().trim().to_lowercase(),
            List::History => String::new(),
        };
        if self.list == List::History {
            self.fill_history(cx);
        }
        // What isn't saved in a collection is only in its tab
        let nodes = self.nodes.iter().filter(|node| !is_draft(&node.id));
        let items: Vec<_> = nodes.filter_map(|node| self.item(node, &words)).collect();
        let selected = self.selected.clone();
        self.tree.update(cx, |tree, cx| {
            tree.set_items(items, cx);
            let index = selected.and_then(|id| tree.index_of(&owner_of(&id).to_string().into()));
            tree.set_selected_index(index, cx);
        });
    }

    /// A folder is there with everything in it when its own name matches
    fn item(&self, node: &Node, words: &str) -> Option<TreeItem> {
        let id = SharedString::from(node.id.clone());
        let item = TreeItem::new(id.clone(), node.name.clone());
        let is_found = node.name.to_lowercase().contains(words);
        let Kind::Folder(nodes) = &node.kind else {
            let opened = self.opened.as_ref();
            let request = opened.and_then(|opened| opened.request(&node.id));
            let url = request.map(|request| method_and_url(request).1);
            let is_found = is_found || url.is_some_and(|url| url.to_lowercase().contains(words));
            return is_found.then_some(item);
        };
        let inside = if is_found { "" } else { words };
        let inside: Vec<_> = nodes
            .iter()
            .filter_map(|node| self.item(node, inside))
            .collect();
        let is_open = !words.is_empty() || !self.closed.contains(&id);
        (is_found || !inside.is_empty())
            .then(|| item.folder(true).expanded(is_open).children(inside))
    }

    /// Shows the file, and its request in the form unless somebody is still editing it
    fn show_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(opened), Some(id)) = (self.opened.clone(), self.selected.clone()) else {
            return cx.notify();
        };
        if is_run(&id) {
            return self.show_run(owner_of(&id), window, cx);
        }
        let text = opened.path(&id).and_then(|_| opened.text(&id).cloned());
        let text = text.unwrap_or_default();
        let saving = self.saving.iter().find(|(saving, _)| *saving == id);
        let stuck = self.stuck.get(&id).map(|stuck| &stuck.draft);
        let edited = stuck
            .or(self.unsaved.get(&id))
            .or(saving.map(|(_, draft)| draft));
        let is_edited = edited.is_some();
        let draft = edited.cloned().or_else(|| opened.draft(&id));
        self.form.update(cx, |form, cx| {
            form.file.update(cx, |file, cx| {
                if *file.value() != *text {
                    file.set_value(text, window, cx);
                }
            });
            // An entry without a name yet is only in the form, and stays there
            let is_shown = |draft: &Draft| {
                form.id.as_ref() == Some(&id)
                    && (is_edited || *draft == form.draft.without_unnamed())
            };
            if let Some(draft) = draft.filter(|draft| !is_shown(draft)) {
                form.id = Some(id);
                form.load(draft, window, cx);
            }
        });
        cx.notify();
    }

    /// Whether it is a request, the settings of a collection or folder, or the tab that runs a collection
    fn is_known(&self, id: &str) -> bool {
        let opened = self.opened.as_ref();
        let is_other = |opened: &Arc<Opened>| {
            opened.is_settings(id) || (is_run(id) && opened.find(owner_of(id)).is_some())
        };
        self.methods.contains_key(id) || opened.is_some_and(is_other)
    }

    /// Shows a request, and where it is in the sidebar
    fn select(&mut self, id: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_known(&id) {
            return;
        }
        let was_past = self.past.is_some();
        self.close_past(cx);
        let open = id.clone();
        // Settings are where their collection or folder is
        let id = SharedString::from(owner_of(&id).to_string());
        // One that the search hides couldn't be shown in the list
        let is_hidden = self.list == List::Collections
            && !is_draft(&id)
            && self.tree.read(cx).index_of(&id).is_none();
        if is_hidden && !self.filter.read(cx).value().is_empty() {
            self.filter
                .update(cx, |filter, cx| filter.set_value("", window, cx));
            self.fill_tree(window, cx);
        }
        self.tree.update(cx, |tree, cx| {
            tree.reveal_item(&id, ScrollStrategy::Nearest, cx);
            let index = tree.index_of(&id);
            tree.set_selected_index(index, cx);
        });
        self.choose(open, window, cx);
        if was_past {
            self.show_answer(window, cx);
        }
    }

    fn choose(&mut self, id: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.open_tab(&id);
        if is_run(&id) {
            // The form isn't there then, and a field in it can have had it
            self.focus.focus(window, cx);
        }
        if self.selected.as_ref() == Some(&id) {
            return cx.notify();
        }
        self.space_mut().selected = Some(id.to_string());
        self.selected = Some(id);
        self.is_filtering = false;
        self.remember();
        self.save(window, cx);
        self.show_file(window, cx);
        self.show_answer(window, cx);
    }

    /// The chosen environment, when the selected request has one with this name
    fn environment(&self) -> Option<String> {
        let names = self.opened.as_ref()?.environments(self.selected.as_ref()?);
        let chosen = self.space().environment.clone();
        chosen.filter(|name| names.contains(name))
    }

    fn send(&mut self, _: &Send, window: &mut Window, cx: &mut Context<Self>) {
        if self.past.is_some() {
            return self.open_past(true, window, cx);
        }
        self.run_again(window, cx);
        if let Some(id) = self
            .selected
            .clone()
            .filter(|id| self.methods.contains_key(id))
        {
            self.send_with(id, self.environment(), window, cx);
        }
    }

    fn send_with(
        &mut self,
        id: SharedString,
        environment: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.stuck.contains_key(&id) || self.sending.contains_key(&id) {
            return;
        }
        self.is_first = false;
        self.start_sending(id.clone(), cx);
        self.keep_tab(&id);
        self.waiting.push((id, environment));
        // Sends it when there is nothing to save, or as soon as it is saved
        self.save(window, cx);
        cx.notify();
    }

    fn send_now(
        &mut self,
        id: SharedString,
        environment: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let (space, version) = (self.space().clone(), self.version);
        let secrets = self.secrets(&id, environment.as_deref(), cx);
        let history = self.state.settings.saves_history.then(|| space.history());
        let Some(stop) = self.sending.get(&id).map(|it| it.stop.clone()) else {
            return;
        };
        let answer = {
            let (id, session) = (id.clone(), session.clone());
            let stop = stop.clone();
            cx.background_executor().spawn(async move {
                let secrets = secrets.await;
                // What is sent is what is in the file now
                let opened = space.open();
                let sent = opened.request(&id).map(|request| {
                    let (method, url) = method_and_url(request);
                    Sent {
                        request: id.to_string(),
                        name: request.info.name.clone().unwrap_or_default(),
                        method,
                        url,
                        environment: environment.clone(),
                        text: opened.text(&id).cloned().unwrap_or_default(),
                    }
                });
                let answer = match secrets {
                    Ok(secrets) => opened.send(&id, environment, &secrets, &session, &stop),
                    Err(problem) => Answer::without(&id, problem),
                };
                // Sending is what matters, so a full disk only means that it isn't in the history
                let past = history.zip(sent).and_then(|(folder, sent)| {
                    let past = Past::new(sent, &answer)?;
                    past.save(&folder).ok().map(|()| past.brief())
                });
                (opened, answer, past)
            })
        };
        cx.spawn_in(window, async move |this, cx| {
            let (opened, answer, past) = answer.await;
            this.update_in(cx, |this, window, cx| {
                if !this.is_open(&session) || stop.load(Ordering::Relaxed) {
                    return;
                }
                // It can have been saved somewhere else in the meantime
                let id = this.moved.get(&id).cloned().unwrap_or(id);
                this.sending.remove(&id);
                this.is_first = false;
                if let Some(past) = past {
                    // Another one can have been faster
                    let place = this.history.partition_point(|other| other.id > past.id);
                    this.history.insert(place, past);
                    this.fill_history(cx);
                }
                if this.past.is_none() {
                    this.tab = if answer.result.outcome == Outcome::Failed {
                        2
                    } else {
                        0
                    };
                }
                this.answers.insert(id.clone(), answer);
                if this.version == version {
                    this.show(opened, window, cx);
                }
                if this.shown().as_ref() == Some(&id) {
                    this.show_answer(window, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn answer(&self) -> Option<&Answer> {
        self.answers.get(&self.shown()?)
    }

    fn sidebar(&self, opened: &Opened, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let methods = self.methods.clone();
        let (main, problems) = (cx.entity().downgrade(), opened.problems());
        let has_problems = !problems.is_empty();
        let problems = problems.into_iter().map(|(path, problem)| {
            v_flex()
                .child(div().font_medium().child(path.clone()))
                .child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child(problem.clone()),
                )
        });
        let problems: Vec<_> = problems.collect();
        let is_history = self.list == List::History;
        v_flex()
            .size_full()
            .bg(cx.theme().sidebar)
            .child(
                h_flex()
                    .h(px(40.))
                    .flex_none()
                    .px(px(EDGE))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(tab_row(
                        "lists",
                        ["History", "Collections"],
                        self.list as usize,
                        cx.listener(|this, index: &usize, window, cx| {
                            let list = [List::History, List::Collections][*index];
                            this.show_list(list, window, cx)
                        }),
                    )),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .px(px(EDGE))
                    .py_2()
                    .child(
                        Input::new(&self.filter)
                            .min_h(CONTROL)
                            .prefix(IconName::Search)
                            .cleanable(true)
                            .aria_label(if is_history {
                                "Search history"
                            } else {
                                "Search collections"
                            })
                            .flex_1(),
                    )
                    .child(if is_history {
                        self.results_picker(cx).into_any_element()
                    } else {
                        self.adder(cx).into_any_element()
                    }),
            )
            .child(if is_history {
                div().flex_1().min_h_0().child(self.history_list(cx))
            } else {
                div().flex_1().min_h_0().px(px(EDGE / 2.)).child(
                    tree(&self.tree, move |index, entry, _, _, cx| {
                        let item = entry.item();
                        let mark = match methods.get(&item.id) {
                            Some(Some(method)) => method_label(method, cx).into_any_element(),
                            Some(None) => div()
                                .w(px(36.))
                                .text_color(cx.theme().warning_foreground)
                                .child(IconName::TriangleAlert)
                                .into_any_element(),
                            None if entry.is_expanded() => IconName::ChevronDown.into_any_element(),
                            None => IconName::ChevronRight.into_any_element(),
                        };
                        ListItem::new(index)
                            .h(px(28.))
                            .py_0()
                            .pl(px(EDGE / 2. + 14. * entry.depth() as f32))
                            .child(
                                h_flex().h_full().gap_2().items_center().child(mark).child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .child(item.label.clone()),
                                ),
                            )
                    })
                    .context_menu(move |_, entry, menu, window, cx| {
                        let item = entry.item();
                        Self::row_menu(&main, &item.id, &item.label, menu, window, cx)
                    }),
                )
            })
            .when(has_problems && !is_history, |sidebar| {
                sidebar.child(
                    v_flex()
                        .id("problems")
                        .max_h(px(180.))
                        .overflow_y_scroll()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .p_3()
                        .gap_2()
                        .text_xs()
                        .child(
                            div()
                                .font_semibold()
                                .text_color(cx.theme().warning_foreground)
                                .child("These files can't be read"),
                        )
                        .children(problems),
                )
            })
            .child(self.environments_button(cx))
    }

    fn settings_view(&self, id: &SharedString, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let owner = owner_of(id);
        let run = owner.to_string();
        let name = name_of_node(&self.nodes, owner).unwrap_or_default();
        let note = if owner.ends_with(':') {
            "Every request in this collection gets these. A folder or the request itself can set its own."
        } else {
            "Every request in this folder gets these. They come before those of the collection, and the request itself can set its own."
        };
        v_flex()
            .size_full()
            .child(
                v_flex()
                    .p_3()
                    .child(
                        h_flex()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_lg()
                                    .font_semibold()
                                    .child(format!("Settings of {name}")),
                            )
                            .child(
                                Button::new("run-this")
                                    .h(CONTROL)
                                    .outline()
                                    .icon(Icon::new(Icons::Play))
                                    .label("Run…")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        match run.ends_with(':') {
                                            true => this.open_run(&run, run::SETUP, window, cx),
                                            false => this.open_run_of_folder(&run, window, cx),
                                        }
                                    })),
                            ),
                    )
                    .child(div().text_color(cx.theme().muted_foreground).child(note)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .max_w(px(760.))
                    .child(self.form.clone()),
            )
    }

    fn request(
        &self,
        opened: &Opened,
        id: &SharedString,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let is_readable = opened.request(id).is_some();
        let address = self
            .form
            .update(cx, |form, cx| form.address(cx).into_any_element());
        let bar = h_flex()
            .p_3()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(if is_readable {
                address
            } else {
                div().flex_1().into_any_element()
            })
            .child(
                Button::new("send")
                    .h(CONTROL)
                    .primary()
                    .icon(Icon::new(Icons::Send))
                    .label("Send")
                    .tooltip_with_action("Send", &Send, None)
                    .disabled(!is_readable || self.stuck.contains_key(id))
                    .loading(self.sending.contains_key(id))
                    .on_click(cx.listener(|this, _, window, cx| this.send(&Send, window, cx))),
            )
            .child(
                Button::new("save-request")
                    .size(CONTROL)
                    .outline()
                    .icon(Icon::new(Icons::Save))
                    .map(|button| {
                        if is_draft(id) {
                            button.tooltip_with_action("Save to a collection", &SaveRequest, None)
                        } else {
                            button.tooltip("Saved. Your changes are saved as you type.")
                        }
                    })
                    .accessibility_label("Save to a collection")
                    .disabled(!is_draft(id))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.save_request(&SaveRequest, window, cx)
                    })),
            );
        let request = if is_readable {
            self.form.clone().into_any_element()
        } else {
            let file = self.form.read(cx).file.clone();
            let problem = opened.problem(id).cloned();
            v_flex()
                .size_full()
                .child(heading(opened.path(id).unwrap_or_default(), cx))
                .children(problem.map(|problem| message(problem, cx)))
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(editor(&file, "Request file").readonly(true)),
                )
                .into_any_element()
        };
        beside(bar, request, self.response(id, cx).into_any_element())
    }

    /// Asks what happens with changes that could not be saved
    fn questions(&self, cx: &mut Context<Self>) -> Vec<impl IntoElement + use<>> {
        let ask = |(index, (id, stuck)): (usize, (&SharedString, &Stuck))| {
            let path = self.opened.as_ref().and_then(|opened| opened.path(id));
            let (save, discard) = (id.clone(), id.clone());
            h_flex()
                .flex_none()
                .gap_2()
                .px_3()
                .py_2()
                .bg(cx.theme().warning)
                .text_color(cx.theme().warning_foreground)
                .child(div().flex_1().min_w_0().child(format!(
                    "{} {}.",
                    path.unwrap_or_default(),
                    stuck.problem.trim_end_matches('.')
                )))
                .child(
                    Button::new(("save-anyway", index))
                        .outline()
                        .small()
                        .label("Save my changes")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.save_anyway(save.clone(), window, cx)
                        })),
                )
                .child(
                    Button::new(("discard", index))
                        .outline()
                        .small()
                        .label("Use the file")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.discard(&discard, window, cx)
                        })),
                )
        };
        self.stuck.iter().enumerate().map(ask).collect()
    }
}

impl Focusable for Main {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Main {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let opened = self.opened.clone();
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::choose_folder))
            .on_action(cx.listener(Self::new_request))
            .on_action(cx.listener(Self::save_request))
            .on_action(cx.listener(|this, _: &NewProject, window, cx| this.ask_project(window, cx)))
            .on_drop(cx.listener(|this, dropped: &ExternalPaths, window, cx| {
                this.accept(dropped.paths().to_vec(), window, cx)
            }))
            .on_action(cx.listener(Self::send))
            .on_action(cx.listener(Self::save_answer))
            .on_action(cx.listener(Self::cancel_send))
            .on_action(cx.listener(Self::search))
            .on_action(cx.listener(Self::settings))
            .on_action(cx.listener(Self::ask_import))
            .on_action(cx.listener(Self::edit_environments))
            .on_action(cx.listener(Self::close_tab))
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_size(cx.theme().font_size)
            .child(self.bar(window, cx))
            .children(
                self.notice
                    .iter()
                    .chain(&self.problem)
                    .map(|problem| message(problem.to_string(), cx)),
            )
            .children(self.questions(cx))
            .child(match opened {
                // Only for the blink of an eye
                None => div().flex_1().into_any_element(),
                Some(opened) => {
                    let past = self.past_view(cx);
                    let content = match (past, self.selected.clone()) {
                        (Some(past), _) => past,
                        (_, Some(id)) if self.is_first => self.start(&id, cx).into_any_element(),
                        (_, Some(id)) if is_run(&id) => self.run_view(&id, cx),
                        (_, Some(id)) if opened.is_settings(&id) => {
                            self.settings_view(&id, cx).into_any_element()
                        }
                        (_, Some(id)) => self.request(&opened, &id, cx).into_any_element(),
                        (_, None) => v_flex()
                            .size_full()
                            .items_center()
                            .justify_center()
                            .text_color(cx.theme().muted_foreground)
                            .child("Pick a request on the left, or press ⌘N for a new one.")
                            .into_any_element(),
                    };
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(
                            h_resizable("sidebar-and-request")
                                .child(
                                    resizable_panel()
                                        .size(px(260.))
                                        .size_range(px(180.)..px(480.))
                                        .child(self.sidebar(&opened, cx)),
                                )
                                .child(
                                    resizable_panel().child(
                                        v_flex()
                                            .size_full()
                                            .children((!self.is_first).then(|| self.tabs(cx)))
                                            .child(div().flex_1().min_h_0().child(content)),
                                    ),
                                ),
                        )
                        .into_any_element()
                }
            })
            .child(self.status(cx))
    }
}

fn beside(bar: impl IntoElement, request: AnyElement, response: AnyElement) -> impl IntoElement {
    v_flex().size_full().child(bar).child(
        div().flex_1().min_h_0().child(
            h_resizable("request-and-response")
                .child(
                    resizable_panel()
                        .size(px(500.))
                        .size_range(px(300.)..px(900.))
                        .child(request),
                )
                .child(resizable_panel().child(response)),
        ),
    )
}

fn name_of_node(nodes: &[Node], id: &str) -> Option<String> {
    nodes.iter().find_map(|node| match &node.kind {
        _ if node.id == id => Some(node.name.clone()),
        Kind::Folder(inside) => name_of_node(inside, id),
        _ => None,
    })
}

/// The method of each request. One that can't be read has none.
fn list_methods(nodes: &[Node], methods: &mut HashMap<SharedString, Option<String>>) {
    for Node { id, kind, .. } in nodes {
        let method = match kind {
            Kind::Folder(inside) => {
                list_methods(inside, methods);
                continue;
            }
            Kind::Request { method } => Some(method.clone()),
            Kind::Broken => None,
        };
        methods.insert(id.clone().into(), method);
    }
}

fn heading(text: String, cx: &App) -> impl IntoElement + use<> {
    h_flex()
        .h(px(36.))
        .flex_none()
        .px_3()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(div().font_semibold().truncate().child(text))
}

/// Something that needs attention, above what it is about
pub fn message(text: String, cx: &App) -> impl IntoElement + use<> {
    div()
        .flex_none()
        .px_3()
        .py_2()
        .bg(cx.theme().warning)
        .text_color(cx.theme().warning_foreground)
        .child(text)
}

pub fn method_color(method: &str, cx: &App) -> Hsla {
    match method {
        "GET" => cx.theme().green,
        "POST" => cx.theme().yellow,
        "PUT" => cx.theme().blue,
        "PATCH" => cx.theme().magenta,
        "DELETE" => cx.theme().red,
        _ => cx.theme().muted_foreground,
    }
}

fn method_label(method: &str, cx: &App) -> impl IntoElement + use<> {
    let color = method_color(method, cx);
    div()
        .w(px(36.))
        .flex_none()
        .truncate()
        .text_xs()
        .font_semibold()
        .text_color(color)
        .child(if method == "DELETE" {
            "DEL".into()
        } else {
            method.to_string()
        })
}

#[cfg(test)]
mod tests {
    // GPUI's macro of the same name would otherwise use itself without end
    use std::fs;
    use std::prelude::v1::test;

    use gpui_kit::component::WindowExt as _;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{TestAppContext, base::Root};

    use super::*;
    use crate::project::tests::{COLLECTION, TestFolder, serve};
    use crate::vault::{self, Secrets};

    fn wait(cx: &mut TestAppContext) {
        cx.run_until_parked();
    }

    /// Starts the app. `app` is its own folder, and `folder` one that somebody opens.
    fn open_window(
        app: &TestFolder,
        folder: Option<&TestFolder>,
        cx: &mut TestAppContext,
    ) -> (WindowHandle<Root>, Entity<Main>) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::use_colors(cx);
            crate::add_menus(cx);
            cx.set_reduce_motion(true);
        });
        let store = Store(app.0.canonicalize().unwrap());
        let state = store.load().unwrap();
        let folder = folder.map(|folder| folder.0.clone());
        let mut main = None;
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| Main::new(store, state, folder, None, window, cx));
            main = Some(view.clone());
            Root::new(view, window, cx)
        });
        wait(cx);
        (window, main.unwrap())
    }

    fn app() -> TestFolder {
        TestFolder::new(&[("empty", "")])
    }

    fn id(path: &str) -> SharedString {
        format!("{HOME}|:{path}").into()
    }

    fn focus_tree(window: WindowHandle<Root>, main: &Entity<Main>, cx: &mut TestAppContext) {
        let tree = main.read_with(cx, |main, _| main.tree.clone());
        cx.update_window(window.into(), |_, window, cx| {
            tree.update(cx, |tree, cx| tree.focus(window, cx))
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn sends_with_the_keyboard_and_reads_changed_files(cx: &mut TestAppContext) {
        let (address, asked) = serve(|head| {
            (
                "application/json",
                if head.starts_with("GET /a ") {
                    b"{\"a\":1}".to_vec()
                } else {
                    b"{\"b\":2}".to_vec()
                },
            )
        });
        let request = |name: &str, path: &str| {
            format!(
                "info:\n  name: {name}\n  type: http\nhttp:\n  method: GET\n  url: \"{{{{baseUrl}}}}/{path}\"\nruntime:\n  assertions:\n    - expression: res.body.a\n      operator: eq\n      value: \"1\"\n"
            )
        };
        let folder = TestFolder::new(&[
            COLLECTION,
            ("a.yml", &request("A", "a")),
            ("sub/b.yml", &request("B", "b")),
            (
                "environments/dev.yml",
                &format!("variables:\n  - name: baseUrl\n    value: {address}\n"),
            ),
        ]);
        let app = app();
        let (window, main) = open_window(&app, Some(&folder), cx);
        focus_tree(window, &main, cx);
        let press = |keys: &[&str], cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                keys.iter().for_each(|key| window.press(key, cx));
            })
            .unwrap();
            wait(cx);
        };

        // Without an environment nothing can be sent, and the reason is shown
        press(&["cmd-enter"], cx);
        main.read_with(cx, |main, cx| {
            assert_eq!(main.selected, Some(id("a.yml")));
            assert!(
                main.answer()
                    .unwrap()
                    .result
                    .error
                    .as_ref()
                    .unwrap()
                    .contains("baseUrl")
            );
            assert!(
                main.form
                    .read(cx)
                    .file
                    .read(cx)
                    .value()
                    .starts_with("info:\n  name: A")
            );
        });
        main.update(cx, |main, _| {
            main.space_mut().environment = Some("dev".into())
        });
        press(&["cmd-enter"], cx);
        main.read_with(cx, |main, cx| {
            assert_eq!(
                (&*main.body.read(cx).value(), main.tab),
                ("{\n  \"a\": 1\n}", 0)
            );
        });

        // A failed check is what matters then
        press(&["down", "down"], cx);
        press(&["cmd-enter"], cx);
        main.read_with(cx, |main, cx| {
            assert_eq!(main.selected, Some(id("sub/b.yml")));
            assert_eq!(
                (&*main.body.read(cx).value(), main.tab),
                ("{\n  \"b\": 2\n}", 2)
            );
        });

        // What is sent is what is in the file now, and the answer of another request stays its own
        folder.write("sub/b.yml", &request("B", "changed"));
        press(&["cmd-enter"], cx);
        assert!(
            asked
                .lock()
                .unwrap()
                .last()
                .unwrap()
                .starts_with("GET /changed ")
        );
        main.read_with(cx, |main, cx| {
            assert!(
                main.form
                    .read(cx)
                    .file
                    .read(cx)
                    .value()
                    .contains("/changed")
            )
        });
        press(&["up", "up"], cx);
        main.read_with(cx, |main, cx| {
            assert_eq!(&*main.body.read(cx).value(), "{\n  \"a\": 1\n}")
        });

        // A request that is gone is not selected any more
        std::fs::remove_file(folder.0.join("a.yml")).unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            main.update(cx, |main, cx| main.read_again(window, cx))
        })
        .unwrap();
        wait(cx);
        main.read_with(cx, |main, _| {
            assert!(main.selected.is_none() && !main.methods.contains_key(&id("a.yml")))
        });
    }
    const REQUEST: &str = "# mine\ninfo:\n  name: A\n  type: http\nhttp:\n  method: GET\n  url: ADDRESS/a # here\n  headers:\n    - name: x-a\n      value: \"1\"\n";

    struct Editing<'a> {
        _app: TestFolder,
        folder: TestFolder,
        window: WindowHandle<Root>,
        main: Entity<Main>,
        asked: Arc<std::sync::Mutex<Vec<String>>>,
        address: String,
        cx: &'a mut TestAppContext,
    }

    impl<'a> Editing<'a> {
        fn new(cx: &'a mut TestAppContext) -> Self {
            let (address, asked) = serve(|_| ("text/plain", b"hello".to_vec()));
            let file = REQUEST.replace("ADDRESS", &address);
            let folder = TestFolder::new(&[
                COLLECTION,
                ("a.yml", &file),
                ("b.yml", &file.replace("name: A", "name: B")),
            ]);
            let app = app();
            let (window, main) = open_window(&app, Some(&folder), cx);
            focus_tree(window, &main, cx);
            Editing {
                _app: app,
                folder,
                window,
                main,
                asked,
                address,
                cx,
            }
        }

        fn press(&mut self, key: &str) {
            self.cx
                .update_window(self.window.into(), |_, window, cx| {
                    window.render_frame(cx);
                    window.press(key, cx);
                })
                .unwrap();
            wait(self.cx);
        }

        /// Changes the draft as the form does it
        fn edit(&mut self, change: impl FnOnce(&mut Draft)) {
            let form = self.main.read_with(self.cx, |main, _| main.form.clone());
            form.update(self.cx, |form, cx| {
                change(&mut form.draft);
                cx.emit(FormEvent::Changed);
            });
        }

        fn pause(&mut self) {
            self.cx.executor().advance_clock(PAUSE * 2);
            wait(self.cx);
        }

        fn act(&mut self, act: impl FnOnce(&mut Main, &mut Window, &mut Context<Main>)) {
            let main = self.main.clone();
            self.cx
                .update_window(self.window.into(), |_, window, cx| {
                    main.update(cx, |main, cx| act(main, window, cx))
                })
                .unwrap();
            wait(self.cx);
        }

        fn file(&self, name: &str) -> String {
            fs::read_to_string(self.folder.0.join(name)).unwrap()
        }

        fn original(&self) -> String {
            REQUEST.replace("ADDRESS", &self.address)
        }
    }

    #[gpui_kit::test]
    fn saves_what_is_typed(cx: &mut TestAppContext) {
        let mut test = Editing::new(cx);
        // Typed into the real field: the address is in front, and the cursor starts there
        let form = test.main.read_with(test.cx, |main, _| main.form.clone());
        test.cx
            .update_window(test.window.into(), |_, window, cx| {
                window.render_frame(cx);
                form.update(cx, |form, cx| form.focus_address(window, cx));
                window.render_frame(cx);
                window.press("end", cx);
                window.input("?page=2", cx);
            })
            .unwrap();
        assert_eq!(test.file("a.yml"), test.original());
        test.pause();
        let saved = test.file("a.yml");
        assert!(
            saved.starts_with("# mine\n")
                && saved.contains("/a?page=2 # here\n")
                && saved.contains("- name: page\n"),
            "{saved}"
        );
        // The form keeps what it shows, also an entry that has no name yet
        test.edit(|draft| draft.headers.push(crate::draft::new_entry()));
        test.pause();
        assert_eq!(test.file("a.yml"), saved);
        test.main.read_with(test.cx, |main, cx| {
            assert_eq!(main.form.read(cx).draft.headers.len(), 2);
            assert!(main.stuck.is_empty() && main.unsaved.is_empty());
        });
    }

    #[gpui_kit::test]
    fn sends_and_switches_only_after_saving(cx: &mut TestAppContext) {
        let mut test = Editing::new(cx);
        test.edit(|draft| draft.method = "DELETE".into());
        test.press("cmd-enter");
        assert!(test.asked.lock().unwrap()[0].starts_with("DELETE /a "));
        // Right after typing, the next request is chosen
        test.edit(|draft| draft.method = "PUT".into());
        test.press("down");
        assert!(test.file("a.yml").contains("method: PUT"));
        test.main.read_with(test.cx, |main, cx| {
            assert_eq!(main.selected, Some(id("b.yml")));
            assert_eq!(main.form.read(cx).draft.method, "GET");
        });
        assert_eq!(
            test.file("b.yml"),
            test.original().replace("name: A", "name: B")
        );
        // And closing the window saves what was typed a moment ago
        test.edit(|draft| draft.method = "PATCH".into());
        test.cx
            .update_window(test.window.into(), |_, window, _| window.remove_window())
            .unwrap();
        let (main, folder) = (test.main.downgrade(), test.folder);
        drop(test.main);
        // The app cleans up on its next round
        test.cx.update(|_| {});
        assert!(main.upgrade().is_none());
        assert!(
            fs::read_to_string(folder.0.join("b.yml"))
                .unwrap()
                .contains("method: PATCH")
        );
    }

    #[gpui_kit::test]
    fn asks_when_another_program_changed_the_file(cx: &mut TestAppContext) {
        let mut test = Editing::new(cx);
        let others = test
            .original()
            .replace("# mine", "# theirs")
            .replace("GET", "POST");
        for is_mine in [false, true] {
            test.edit(|draft| drop(draft.headers[0].insert("value".into(), "2".into())));
            test.folder.write("a.yml", &others);
            test.pause();
            // Nothing is written or sent before somebody decided
            assert_eq!(test.file("a.yml"), others);
            test.press("cmd-enter");
            assert!(test.asked.lock().unwrap().is_empty());
            let id = id("a.yml");
            test.main.read_with(test.cx, |main, cx| {
                assert!(
                    main.stuck[&id].problem.contains("another program") && main.sending.is_empty()
                );
                assert_eq!(main.form.read(cx).draft.headers[0]["value"], "2");
            });
            if is_mine {
                test.act(|main, window, cx| main.save_anyway(id, window, cx));
                // Only what the form shows is mine, the rest of the file stays theirs
                let expected = others.replace("POST", "GET").replace("\"1\"", "\"2\"");
                assert_eq!(test.file("a.yml"), expected);
            } else {
                test.act(|main, window, cx| main.discard(&id, window, cx));
                assert_eq!(test.file("a.yml"), others);
                test.main.read_with(test.cx, |main, cx| {
                    assert_eq!(main.form.read(cx).draft.method, "POST")
                });
                test.folder.write("a.yml", &test.original());
                test.act(|main, window, cx| main.read_again(window, cx));
            }
            assert!(test.main.read_with(test.cx, |main, _| main.stuck.is_empty()
                && main.unsaved.is_empty()));
        }
    }

    #[gpui_kit::test]
    fn asks_about_changes_again_after_quitting(cx: &mut TestAppContext) {
        let mut test = Editing::new(cx);
        let others = test.original().replace("# mine", "# theirs");
        test.edit(|draft| draft.method = "PUT".into());
        test.folder.write("a.yml", &others);
        test.pause();
        // Quitting does it twice: for the app, and for its window
        for _ in 0..2 {
            test.act(|main, _, _| main.finish());
        }
        assert_eq!(test.file("a.yml"), others);

        // And this is another change that could not be saved any more
        let (app, folder) = (test._app, test.folder);
        let (window, main) = open_window(&app, None, test.cx);
        main.read_with(test.cx, |main, cx| {
            assert_eq!(main.form.read(cx).draft.method, "PUT");
        });
        let act = |act: fn(&mut Main, &mut Window, &mut Context<Main>), cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| {
                main.update(cx, |main, cx| act(main, window, cx))
            })
            .unwrap();
            wait(cx);
        };
        act(
            |main, window, cx| main.save_anyway(id("a.yml"), window, cx),
            test.cx,
        );
        let mine = fs::read_to_string(folder.0.join("a.yml")).unwrap();
        assert_eq!(mine, others.replace("GET", "PUT"));
        act(|main, _, _| main.finish(), test.cx);
        let (_, main) = open_window(&app, None, test.cx);
        assert!(main.read_with(test.cx, |main, _| main.stuck.is_empty()));
    }

    /// Somebody who opens the app for the first time
    struct Newcomer<'a> {
        app: TestFolder,
        window: WindowHandle<Root>,
        main: Entity<Main>,
        cx: &'a mut TestAppContext,
    }

    impl<'a> Newcomer<'a> {
        fn new(app: TestFolder, cx: &'a mut TestAppContext) -> Self {
            let (window, main) = open_window(&app, None, cx);
            Newcomer {
                app,
                window,
                main,
                cx,
            }
        }

        fn act(&mut self, act: impl FnOnce(&mut Window, &mut App)) {
            self.cx
                .update_window(self.window.into(), |_, window, cx| {
                    window.render_frame(cx);
                    act(window, cx);
                })
                .unwrap();
            wait(self.cx);
        }

        fn press(&mut self, key: &str) {
            self.act(|window, cx| window.press(key, cx));
        }

        /// The keyboard works again when the dialog is gone
        fn confirm(&mut self) {
            self.press("enter");
            self.cx.executor().advance_clock(Duration::from_secs(1));
            wait(self.cx);
        }

        fn write(&mut self, text: &str) {
            self.act(|window, cx| window.input(text, cx));
        }

        fn accept(&mut self, folder: PathBuf) {
            let main = self.main.clone();
            self.act(|window, cx| {
                main.update(cx, |main, cx| main.accept(vec![folder], window, cx))
            });
        }

        fn project(&self) -> String {
            self.main
                .read_with(self.cx, |main, _| main.space().name.clone())
        }

        fn names(&self) -> Vec<String> {
            self.main.read_with(self.cx, |main, _| {
                main.nodes.iter().map(|node| node.name.clone()).collect()
            })
        }
    }

    #[gpui_kit::test]
    fn sends_first_and_saves_later(cx: &mut TestAppContext) {
        let (address, asked) = serve(|_| ("application/json", b"{}".to_vec()));
        let mut test = Newcomer::new(app(), cx);
        assert!(test.main.read_with(test.cx, |main, _| main.is_first));
        assert_eq!(test.names(), ["New request"]);

        // The cursor is in the address from the start
        test.write(&format!("{address}/users"));
        test.press("enter");
        assert!(asked.lock().unwrap()[0].starts_with("GET /users "));
        test.main.read_with(test.cx, |main, cx| {
            assert!(!main.is_first && main.problem.is_none());
            assert_eq!(&*main.body.read(cx).value(), "{}");
        });

        // The dialog suggests everything, so Return is enough
        test.press("cmd-s");
        test.write("Users");
        test.press("enter");
        assert_eq!(test.names(), ["My collection"]);
        let saved = "home|collections/my-collection:users.yml";
        test.main.read_with(test.cx, |main, _| {
            assert_eq!(main.selected.as_deref(), Some(saved));
            // Its response is still there
            assert!(main.answer().is_some() && main.sending.is_empty() && main.unsaved.is_empty());
        });

        // The next start shows the same
        let app = test.app;
        let mut test = Newcomer::new(app, cx);
        test.main.read_with(test.cx, |main, _| {
            assert_eq!(main.selected.as_deref(), Some(saved));
            assert!(!main.is_first);
        });
        test.press("cmd-n");
        assert_eq!(test.names(), ["New request", "My collection"]);

        // Something to type in is there again after the last one is gone
        for _ in 0..2 {
            let main = test.main.clone();
            let gone = test
                .main
                .read_with(test.cx, |main, _| main.selected.clone().unwrap());
            test.act(|window, cx| {
                main.update(cx, |main, cx| main.delete(gone.to_string(), window, cx))
            });
            assert!(test.main.read_with(test.cx, |main, _| {
                main.selected.as_ref().is_some_and(|id| is_draft(id))
            }));
        }
    }

    #[gpui_kit::test]
    fn opens_every_folder_as_a_project(cx: &mut TestAppContext) {
        let folder = TestFolder::new(&[
            ("shop/docker-compose.yml", "services: {}\n"),
            ("api/opencollection.yml", COLLECTION.1),
            ("api/a.yml", REQUEST),
        ]);
        let mut test = Newcomer::new(app(), cx);
        test.write("http://localhost/one");
        test.accept(folder.0.join("shop"));
        assert_eq!(test.project(), "shop");
        assert_eq!(test.names(), ["New request"]);
        assert!(!folder.0.join("shop/pingpong").exists());

        test.press("cmd-s");
        test.write("Health");
        test.confirm();
        let saved = folder.0.join("shop/pingpong/collections/my-collection");
        assert!(saved.join("health.yml").is_file());

        // A project shows its first request, and only what belongs to it
        test.accept(folder.0.join("api"));
        assert_eq!((&*test.project(), &*test.names()[0]), ("Shop", "Shop"));
        test.main.read_with(test.cx, |main, _| {
            assert_eq!(main.selected, Some(id("a.yml")));
        });
        // It is nothing but a collection, so the dialog doesn't offer another one
        test.press("cmd-n");
        test.press("cmd-s");
        test.write("B");
        test.confirm();
        assert!(folder.0.join("api/b.yml").is_file());

        // Choosing a folder again goes back to where somebody was, also after the next start
        test.accept(folder.0.join("shop"));
        assert_eq!(test.names(), ["My collection"]);
        let mut test = Newcomer::new(test.app, cx);
        assert_eq!(test.project(), "shop");
        test.accept(folder.0.join("api"));
        test.accept(folder.0.join("api"));
        test.main.read_with(test.cx, |main, _| {
            assert_eq!(
                (main.state.spaces.len(), &main.selected),
                (3, &Some(id("b.yml")))
            );
        });
        test.accept(folder.0.join("nowhere"));
        assert_eq!(test.project(), "Shop");
        assert!(
            test.main
                .read_with(test.cx, |main, _| main.problem.is_some())
        );

        // A folder can still be a part of another project
        let main = test.main.clone();
        test.act(|window, cx| main.update(cx, |main, cx| main.switch_to(0, window, cx)));
        assert_eq!(test.names(), ["localhost/one"]);
        let api = folder.0.join("api");
        test.act(|window, cx| main.update(cx, |main, cx| main.add_folders(vec![api], window, cx)));
        assert_eq!(test.names(), ["localhost/one", "Shop"]);
    }

    #[gpui_kit::test]
    fn keeps_projects_apart(cx: &mut TestAppContext) {
        let folder = TestFolder::new(&[("shop/a.txt", "")]);
        let mut test = Newcomer::new(app(), cx);
        test.write("http://localhost/one");
        // Switching doesn't lose what was typed a moment ago
        test.press("shift-cmd-n");
        test.write("Work");
        test.confirm();
        assert_eq!(test.names(), ["New request"]);
        test.main.read_with(test.cx, |main, _| {
            assert_eq!((main.state.active, &*main.space().name), (1, "Work"));
            assert!(main.is_first && main.answers.is_empty());
        });
        let main = test.main.clone();
        test.act(|window, cx| main.update(cx, |main, cx| main.switch_to(0, window, cx)));
        assert_eq!(test.names(), ["localhost/one"]);
        let mut test = Newcomer::new(test.app, cx);
        assert_eq!(test.project(), "Default project");

        // Closing a project keeps everything for the next time it is opened
        test.accept(folder.0.join("shop"));
        test.write("http://localhost/two");
        let main = test.main.clone();
        test.act(|window, cx| main.update(cx, |main, cx| main.close_project(window, cx)));
        assert_eq!(test.project(), "Default project");
        test.accept(folder.0.join("shop"));
        assert_eq!(test.names(), ["localhost/two"]);

        // There is always a project, also after the last one is gone
        test.act(|window, cx| main.update(cx, |main, cx| main.close_project(window, cx)));
        for project in ["Default project", "Work"] {
            assert_eq!(test.project(), project);
            test.act(|window, cx| main.update(cx, |main, cx| main.trash_project(window, cx)));
        }
        assert_eq!(test.project(), "Default project");
        assert_eq!(test.names(), ["New request"]);
        assert!(folder.0.join("shop/a.txt").is_file());
    }

    #[gpui_kit::test]
    fn keeps_secret_values_out_of_the_project(cx: &mut TestAppContext) {
        let (address, asked) = serve(|_| ("application/json", b"{}".to_vec()));
        let mut test = Newcomer::new(app(), cx);
        test.write(&format!("{address}/{{{{token}}}}"));
        let new = crate::space::Environment {
            root: HOME.into(),
            file: None,
        };
        let main = test.main.clone();
        test.act(|window, cx| main.update(cx, |main, cx| main.edit_environment(new, window, cx)));
        // The dialog starts in the name, and Tab goes through the first variable
        test.write("Dev");
        for text in ["token", "s3cret"] {
            test.press("tab");
            if text == "token" {
                test.press("tab");
            }
            test.write(text);
        }
        test.act(|window, cx| window.click(("secret", 0usize), cx));
        test.confirm();

        let folder = test
            .main
            .read_with(test.cx, |main, _| main.space().folder.clone());
        let file = folder.join("environments/dev.yml");
        let text = fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("secret: true") && !text.contains("s3cret"),
            "{text}"
        );
        test.press("cmd-enter");
        assert!(asked.lock().unwrap()[0].starts_with("GET /s3cret "));

        // A new environment at the same place doesn't get the values of the one that is gone
        let old = crate::space::Environment {
            root: HOME.into(),
            file: Some(("environments/dev.yml".into(), text.clone())),
        };
        test.act(|window, cx| main.update(cx, |main, cx| main.trash_environment(&old, window, cx)));
        assert!(!file.exists());
        fs::write(&file, text).unwrap();
        test.act(|window, cx| main.update(cx, |main, cx| main.read_again(window, cx)));
        test.press("cmd-enter");
        test.main.read_with(test.cx, |main, _| {
            let problem = main.answer().unwrap().result.error.clone().unwrap();
            assert!(problem.contains("no value"), "{problem}");
        });
        assert_eq!(asked.lock().unwrap().len(), 1);
    }

    #[gpui_kit::test]
    fn secret_values_go_where_their_environment_goes(cx: &mut TestAppContext) {
        let mut test = Newcomer::new(app(), cx);
        let main = test.main.clone();
        let folder = |test: &Newcomer| {
            let folder = |main: &Main, _: &App| main.space().folder.clone();
            test.main.read_with(test.cx, folder)
        };
        let home = folder(&test);
        let secret = |value: &str| Secrets::from([("token".to_string(), value.to_string())]);
        let write = |path: PathBuf, value: &str, test: &mut Newcomer| {
            let secrets = secret(value);
            test.act(|_, cx| vault::write(&path, &secrets, cx).detach());
        };
        let read = |path: PathBuf, test: &mut Newcomer| {
            let (tell, told) = std::sync::mpsc::channel();
            test.cx.update(|cx| {
                let found = vault::read(&path, cx);
                cx.spawn(async move |_| tell.send(found.await).ok())
                    .detach()
            });
            wait(test.cx);
            told.try_recv().unwrap().unwrap()
        };
        let environment = "variables:\n  - name: token\n    secret: true\n";
        for (path, text) in [
            (
                "workspace.yml",
                "opencollection: \"1.0.0\"\ninfo:\n  name: Home\n  type: workspace\ncollections:\n  - name: Shop\n    path: collections/shop\n",
            ),
            ("collections/shop/opencollection.yml", COLLECTION.1),
            ("collections/shop/environments/own.yml", environment),
            ("environments/dev.yml", environment),
            ("environments/live.yml", environment),
        ] {
            let path = home.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        for name in [
            "collections/shop/environments/own.yml",
            "environments/dev.yml",
            "environments/live.yml",
        ] {
            write(home.join(name), name, &mut test);
        }

        test.press("shift-cmd-n");
        test.write("Work");
        test.confirm();
        let work = folder(&test);
        // One that is gone left a value, and the other is there with its own
        write(work.join("environments/dev.yml"), "stale", &mut test);
        fs::create_dir_all(work.join("environments")).unwrap();
        fs::write(work.join("environments/live.yml"), environment).unwrap();
        write(work.join("environments/live.yml"), "theirs", &mut test);

        let shop = "home|collections/shop:";
        test.act(|window, cx| main.update(cx, |main, cx| main.switch_to(0, window, cx)));
        test.act(|window, cx| {
            main.update(cx, |main, cx| {
                main.move_collection(shop.into(), 1, window, cx)
            })
        });
        let own = "collections/shop/environments/own.yml";
        assert_eq!(
            main.read_with(test.cx, |main, _| main.problem.clone()),
            None
        );
        assert!(work.join(own).is_file() && !home.join(own).exists());
        for (folder, name, value) in [
            (&work, own, Some(own)),
            (&work, "environments/dev.yml", Some("environments/dev.yml")),
            (&work, "environments/live.yml", Some("theirs")),
            (&home, own, None),
            (&home, "environments/dev.yml", Some("environments/dev.yml")),
        ] {
            let expected = value.map(secret).unwrap_or_default();
            assert_eq!(read(folder.join(name), &mut test), expected, "{name}");
        }

        // Nothing is gone before somebody said yes, and then only what belongs to the collection
        test.act(|window, cx| main.update(cx, |main, cx| main.switch_to(1, window, cx)));
        test.act(|window, cx| {
            main.update(cx, |main, cx| {
                main.ask_delete(shop.into(), "Shop", window, cx)
            })
        });
        assert!(work.join(own).is_file());
        assert_eq!(read(work.join(own), &mut test), secret(own));
        test.act(|window, cx| window.click("ok", cx));
        assert!(!work.join(own).exists());
        assert_eq!(read(work.join(own), &mut test), Secrets::new());
        assert_eq!(
            read(work.join("environments/live.yml"), &mut test),
            secret("theirs")
        );
    }

    #[gpui_kit::test]
    fn finds_requests_and_commands(cx: &mut TestAppContext) {
        let folder = TestFolder::new(&[
            COLLECTION,
            ("a.yml", REQUEST),
            (
                "sub/b.yml",
                &REQUEST
                    .replace("name: A", "name: B")
                    .replace("/a", "/orders"),
            ),
        ]);
        let mut test = Newcomer::new(app(), cx);
        test.accept(folder.0.clone());
        // By its address, which the list doesn't show
        for (text, found) in [("orders", "sub/b.yml"), ("GET", "a.yml")] {
            test.press("cmd-shift-p");
            test.write(text);
            test.confirm();
            test.main.read_with(test.cx, |main, _| {
                assert_eq!(main.selected, Some(id(found)), "{text}");
            });
        }
        test.press("cmd-shift-p");
        test.write("default project");
        test.confirm();
        assert_eq!(test.project(), "Default project");
        // A command can ask something itself
        test.press("cmd-shift-p");
        test.write("new project");
        test.confirm();
        test.write("Work");
        test.confirm();
        assert_eq!(test.project(), "Work");
    }

    #[gpui_kit::test]
    fn keeps_a_history(cx: &mut TestAppContext) {
        let (address, asked) = serve(|_| ("application/json", b"{\"a\":1}".to_vec()));
        let mut test = Newcomer::new(app(), cx);
        test.write(&format!("{address}/one"));
        test.press("enter");
        test.write("/two");
        test.press("enter");
        let mut test = Newcomer::new(test.app, cx);
        let main = test.main.clone();
        test.act(|window, cx| {
            main.update(cx, |main, cx| main.show_list(List::History, window, cx))
        });
        let past = |test: &Newcomer| {
            test.main.read_with(test.cx, |main, _| {
                let list = main.history.iter();
                list.map(|past| (past.id, past.url.clone()))
                    .collect::<Vec<_>>()
            })
        };
        let list = past(&test);
        assert_eq!(list.len(), 2);
        assert!(list[0].1.ends_with("/one/two") && list[1].1.ends_with("/one"));

        // It is shown as it was, and a copy is made because the request is another one now
        test.act(|window, cx| window.click(("past", list[1].0), cx));
        test.main.read_with(test.cx, |main, cx| {
            assert_eq!(&*main.body.read(cx).value(), "{\n  \"a\": 1\n}");
        });
        test.press("cmd-enter");
        assert!(asked.lock().unwrap()[2].starts_with("GET /one "));
        test.main.read_with(test.cx, |main, _| {
            assert!(main.past.is_none() && main.list == List::History);
            assert_eq!((main.nodes.len(), main.history.len()), (2, 3));
        });

        // The settings stay, and nothing is written when it is off
        let main = test.main.clone();
        test.act(|window, cx| {
            main.update(cx, |main, cx| {
                main.clear_history(cx);
                main.set(|settings| settings.saves_history = false, window, cx)
            })
        });
        test.press("cmd-enter");
        assert_eq!(asked.lock().unwrap().len(), 4);
        let test = Newcomer::new(test.app, cx);
        assert!(past(&test).is_empty());
        assert!(
            !test
                .main
                .read_with(test.cx, |main, _| main.state.settings.saves_history)
        );
    }

    #[gpui_kit::test]
    fn narrows_the_list_down(cx: &mut TestAppContext) {
        let folder = TestFolder::new(&[
            COLLECTION,
            ("a.yml", REQUEST),
            ("sub/b.yml", &REQUEST.replace("name: A", "name: B")),
        ]);
        let mut test = Newcomer::new(app(), cx);
        test.accept(folder.0.clone());
        let filter = test.main.read_with(test.cx, |main, _| main.filter.clone());
        let is_there = |test: &Newcomer, path: &str| {
            test.main.read_with(test.cx, |main, cx| {
                main.tree.read(cx).index_of(&id(path)).is_some()
            })
        };
        test.act(|window, cx| filter.update(cx, |filter, cx| filter.focus(window, cx)));
        test.write("sub");
        assert!(is_there(&test, "sub/b.yml") && !is_there(&test, "a.yml"));
        // What is chosen somewhere else is shown again
        let main = test.main.clone();
        test.act(|window, cx| main.update(cx, |main, cx| main.select(id("a.yml"), window, cx)));
        assert!(is_there(&test, "sub/b.yml") && is_there(&test, "a.yml"));
    }

    #[gpui_kit::test]
    fn keeps_requests_open_in_tabs(cx: &mut TestAppContext) {
        let folder = TestFolder::new(&[
            COLLECTION,
            ("a.yml", REQUEST),
            ("b.yml", &REQUEST.replace("name: A", "name: B")),
            ("c.yml", &REQUEST.replace("name: A", "name: C")),
        ]);
        let mut test = Newcomer::new(app(), cx);
        test.accept(folder.0.clone());
        let main = test.main.clone();
        let tabs = |test: &Newcomer| {
            let tabs = test
                .main
                .read_with(test.cx, |main, _| main.space().tabs.clone());
            let names = tabs
                .iter()
                .map(|tab| tab.rsplit(':').next().unwrap().to_string());
            names.collect::<Vec<_>>()
        };
        // Looking around uses one tab, and what was changed keeps its own
        test.act(|window, cx| main.update(cx, |main, cx| main.select(id("b.yml"), window, cx)));
        assert_eq!(tabs(&test), ["b.yml"]);
        test.act(|_, cx| {
            main.update(cx, |main, cx| {
                main.form.update(cx, |form, cx| {
                    form.draft.method = "PUT".into();
                    cx.emit(FormEvent::Changed);
                })
            })
        });
        test.act(|window, cx| main.update(cx, |main, cx| main.select(id("c.yml"), window, cx)));
        test.press("cmd-n");
        assert_eq!(tabs(&test), ["b.yml", "c.yml", "request.yml"]);

        // They are there after the next start, and the one beside follows a closed one
        let mut test = Newcomer::new(test.app, cx);
        let main = test.main.clone();
        test.act(|window, cx| main.update(cx, |main, cx| main.select(id("b.yml"), window, cx)));
        test.press("cmd-w");
        assert_eq!(tabs(&test), ["c.yml", "request.yml"]);
        test.main.read_with(test.cx, |main, _| {
            assert_eq!(main.selected, Some(id("c.yml")))
        });
        test.act(|window, cx| main.update(cx, |main, cx| main.close_tabs(|_| true, window, cx)));
        // There is always one, and closing never deletes a request
        assert_eq!(tabs(&test), ["request.yml"]);
        assert_eq!(test.names(), ["New request", "Shop"]);
    }

    #[test]
    fn shortens_an_address() {
        use crate::project::short_path;
        for (url, short) in [
            ("https://a.test/users/7?x=1", "/users/7?x=1"),
            ("{{host}}/users", "/users"),
            ("https://a.test", "https://a.test"),
            ("", "New request"),
        ] {
            assert_eq!(short_path(url), short);
        }
    }

    #[gpui_kit::test]
    fn sends_a_login_and_checks_the_response(cx: &mut TestAppContext) {
        let (address, asked) = serve(|_| ("application/json", b"{\"id\":7}".to_vec()));
        let mut test = Newcomer::new(app(), cx);
        test.write(&format!("{address}/me"));
        test.press("enter");
        let form = test.main.read_with(test.cx, |main, _| main.form.clone());
        test.act(|_, cx| {
            form.update(cx, |form, cx| {
                form.draft.auth = serde_json::json!({ "type": "bearer", "token": "abc" });
                form.draft
                    .checks
                    .push(crate::checks::new_check(crate::checks::STATUS));
                let mut check = crate::checks::new_check(crate::checks::BODY);
                crate::checks::change(&mut check, "expression", "res.body.id");
                crate::checks::change(&mut check, "operator", "eq");
                crate::checks::change(&mut check, "value", "8");
                form.draft.checks.push(check);
                cx.emit(FormEvent::Changed);
            })
        });
        test.press("cmd-enter");
        let head = asked.lock().unwrap()[1].to_lowercase();
        assert!(head.contains("authorization: bearer abc"), "{head}");
        test.main.read_with(test.cx, |main, _| {
            let result = &main.answer().unwrap().result;
            let checks = result.assertions.as_ref().unwrap();
            let passed: Vec<_> = checks.iter().map(|check| check.passed).collect();
            assert_eq!((passed, main.tab), (vec![true, false], 2));
        });
    }

    #[gpui_kit::test]
    fn gives_a_login_to_a_whole_collection(cx: &mut TestAppContext) {
        let (address, asked) = serve(|_| ("text/plain", b"ok".to_vec()));
        let request = REQUEST.replace("ADDRESS", &address);
        let request = format!("{request}  auth: inherit\n");
        let folder = TestFolder::new(&[COLLECTION, ("a.yml", &request)]);
        let mut test = Newcomer::new(app(), cx);
        test.accept(folder.0.clone());
        let main = test.main.clone();
        test.act(|window, cx| {
            main.update(cx, |main, cx| {
                main.open_settings("home|:".into(), "Shop".into(), window, cx)
            })
        });
        let form = test.main.read_with(test.cx, |main, cx| {
            assert_eq!(main.selected, Some(id("opencollection.yml")));
            assert!(main.form.read(cx).is_settings());
            main.form.clone()
        });
        test.act(|_, cx| {
            form.update(cx, |form, cx| {
                form.draft.auth = serde_json::json!({ "type": "bearer", "token": "abc" });
                cx.emit(FormEvent::Changed);
            })
        });
        // There is nothing to send here
        test.press("cmd-enter");
        test.act(|window, cx| main.update(cx, |main, cx| main.select(id("a.yml"), window, cx)));
        assert!(asked.lock().unwrap().is_empty());
        test.press("cmd-enter");
        assert!(
            asked.lock().unwrap()[0]
                .to_lowercase()
                .contains("authorization: bearer abc")
        );

        // A command that is pasted into the address becomes the request
        test.press("cmd-n");
        test.write(&format!(
            "curl {address}/new -X PUT -H 'x-b: 2' --json '{{}}'"
        ));
        test.press("cmd-enter");
        let head = asked.lock().unwrap()[1].to_lowercase();
        assert!(
            head.starts_with("put /new ") && head.contains("x-b: 2"),
            "{head}"
        );
    }

    #[gpui_kit::test]
    fn brings_a_collection_from_postman(cx: &mut TestAppContext) {
        let file = r#"{"info":{"name":"Shop"},"item":[{"name":"List","request":"https://a.test/{{token}}"}]}"#;
        let folder = TestFolder::new(&[("shop.json", file), ("other.json", "{}")]);
        let mut test = Newcomer::new(app(), cx);
        test.accept(folder.0.join("other.json"));
        test.main.read_with(test.cx, |main, _| {
            assert!(
                main.problem
                    .as_ref()
                    .unwrap()
                    .contains("other.json can't be imported")
            );
        });
        // Nothing is written before somebody agrees
        test.accept(folder.0.join("shop.json"));
        assert_eq!(test.names(), ["New request"]);
        test.act(|window, cx| window.click("ok", cx));
        test.cx.executor().advance_clock(Duration::from_secs(1));
        wait(test.cx);
        assert_eq!(
            (&*test.project(), test.names()),
            (
                "Default project",
                vec!["New request".to_string(), "Shop".into()]
            )
        );
        test.main.read_with(test.cx, |main, _| {
            assert_eq!(
                main.selected.as_deref(),
                Some("home|collections/shop:list.yml")
            );
        });

        // One that wants a value of this project gets a project of its own, unless somebody chooses otherwise
        let main = test.main.clone();
        let space = test
            .main
            .read_with(test.cx, |main, _| main.space().folder.clone());
        std::fs::create_dir_all(space.join("environments")).unwrap();
        let secret = "name: dev\nvariables:\n  - name: token\n    secret: true\n";
        std::fs::write(space.join("environments/dev.yml"), secret).unwrap();
        test.act(|window, cx| main.update(cx, |main, cx| main.read_again(window, cx)));
        test.accept(folder.0.join("shop.json"));
        test.act(|window, cx| window.click("ok", cx));
        test.cx.executor().advance_clock(Duration::from_secs(1));
        wait(test.cx);
        assert_eq!(
            (&*test.project(), test.names()),
            ("Shop", vec!["Shop".to_string()])
        );
    }

    #[gpui_kit::test]
    fn runs_a_collection_and_its_suites(cx: &mut TestAppContext) {
        use crate::run::Outcome::{Failed, NotSent, Passed};
        let mut test = Editing::new(cx);
        let collection = format!("{HOME}|:");
        let check = |value: &str| {
            format!(
                "runtime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"{value}\"\n"
            )
        };
        test.folder.write(
            "b.yml",
            &format!(
                "{}{}",
                test.original().replace("name: A", "name: B"),
                check("201")
            ),
        );
        test.act(|main, window, cx| main.read_again(window, cx));
        let finish = |test: &mut Editing| {
            for _ in 0..3 {
                test.cx.executor().advance_clock(Duration::from_millis(200));
                wait(test.cx);
            }
        };
        let outcomes = |test: &Editing| {
            test.main.read_with(test.cx, |main, _| {
                main.past_runs[0]
                    .items
                    .iter()
                    .map(|item| item.outcome)
                    .collect::<Vec<_>>()
            })
        };

        // What was typed a moment ago is saved first
        test.edit(|draft| draft.method = "PUT".into());
        test.act(|main, window, cx| main.open_run(&collection, run::SETUP, window, cx));
        test.press("cmd-enter");
        finish(&mut test);
        assert!(test.asked.lock().unwrap()[0].starts_with("PUT /a"));
        assert_eq!(outcomes(&test), [Passed, Failed]);
        test.main.read_with(test.cx, |main, _| {
            // The one that failed is shown, with its response
            assert_eq!(main.answer().unwrap().result.status, Some(200));
            assert!(main.shown().unwrap().ends_with(":run#1"));
        });

        // Only the one that failed is sent again, and it takes the place of what it was
        test.folder.write(
            "b.yml",
            &format!(
                "{}{}",
                test.original().replace("name: A", "name: B"),
                check("200")
            ),
        );
        test.act(|main, window, cx| {
            main.start_run(&collection, run::Start::Again(vec![1]), window, cx)
        });
        finish(&mut test);
        assert_eq!(
            (outcomes(&test), test.asked.lock().unwrap().len()),
            (vec![Passed, Passed], 3)
        );
        let runs = test.main.read_with(test.cx, |main, _| {
            assert_eq!(main.past_runs.len(), 1);
            main.space().runs()
        });
        assert_eq!(fs::read_dir(&runs).unwrap().count(), 1);

        // A suite has its own order, and stops after a failure
        test.folder.write("b.yml", "info: [");
        let suite = "# mine\npingpong: \"1.0\"\ninfo:\n  name: Smoke\nsteps:\n  - request: a.yml\n";
        test.folder.write("suites/smoke.suite.yaml", suite);
        test.act(|main, window, cx| main.read_again(window, cx));
        test.act(|main, window, cx| {
            main.open_suites(&collection, window, cx);
            main.change_suite(
                &collection,
                |form| form.steps.insert(0, "b.yml".into()),
                window,
                cx,
            );
        });
        test.pause();
        let saved = test.file("suites/smoke.suite.yaml");
        assert!(
            saved.starts_with("# mine\n") && saved.contains("- request: b.yml\n"),
            "{saved}"
        );
        test.act(|main, window, cx| {
            main.set_up(
                &collection,
                |setup| setup.suite = "suites/smoke.suite.yaml".into(),
                cx,
            );
            main.start_run(&collection, run::Start::New, window, cx);
        });
        finish(&mut test);
        assert_eq!(
            (outcomes(&test), test.asked.lock().unwrap().len()),
            (vec![Failed, NotSent], 3)
        );

        // A data file gives each round its values
        test.folder.write("rows.csv", "n\n1\n2\n3\n");
        let rows = test.folder.0.join("rows.csv");
        test.act(|main, window, cx| main.use_data(collection.clone(), rows, window, cx));
        test.folder.write("b.yml", &test.original());
        test.act(|main, window, cx| {
            main.set_up(&collection, |setup| setup.suite.clear(), cx);
            main.start_run(&collection, run::Start::New, window, cx);
        });
        finish(&mut test);
        assert_eq!(
            (outcomes(&test), test.asked.lock().unwrap().len()),
            (vec![Passed, Passed], 9)
        );

        // Closing its tab lets go of the run, and the next start still knows how earlier ones went
        test.act(|main, window, cx| {
            main.close_tabs(|_| true, window, cx);
            assert!(main.runs.is_empty() && main.answers.keys().all(|key| !key.contains('#')));
            main.read_history(window, cx);
        });
        test.main
            .read_with(test.cx, |main, _| assert_eq!(main.past_runs.len(), 3));
    }

    #[gpui_kit::test]
    fn opens_a_project_from_a_zip(cx: &mut TestAppContext) {
        let mut test = Newcomer::new(app(), cx);
        test.act(|window, cx| window.press("cmd-e", cx));
        test.act(|window, cx| assert!(window.has_active_dialog(cx)));
        test.act(|window, cx| window.close_dialog(cx));
        let folder = TestFolder::new(&[
            COLLECTION,
            (
                "a.yml",
                "info:\n  name: A\n  type: http\nhttp:\n  method: GET\n  url: http://a.test\n",
            ),
            ("no.zip", "no"),
        ]);
        let opened = Opened {
            roots: vec![crate::project::Root::read(HOME, &folder.0)],
        };
        let (zip, _) = crate::transfer::write(&opened).unwrap();
        fs::write(folder.0.join("mine.zip"), zip).unwrap();
        test.accept(folder.0.join("no.zip"));
        test.main.read_with(test.cx, |main, _| {
            assert!(
                main.problem
                    .as_ref()
                    .unwrap()
                    .contains("no can't be imported")
            );
        });
        test.accept(folder.0.join("mine.zip"));
        assert_eq!(
            (&*test.project(), test.names()),
            ("Shop", vec!["Shop".to_string()])
        );
        test.main
            .read_with(test.cx, |main, _| assert!(main.store.has(main.space())));
    }

    #[gpui_kit::test]
    fn uses_what_came_back(cx: &mut TestAppContext) {
        let mut test = Editing::new(cx);
        let a = id("a.yml");
        // Cancelled before it was sent, it never is
        test.act(|main, window, cx| {
            main.start_sending(a.clone(), cx);
            main.waiting.push((a.clone(), None));
            main.cancel_send(&CancelSend, window, cx);
            main.save(window, cx);
        });
        assert!(test.asked.lock().unwrap().is_empty());
        test.main
            .read_with(test.cx, |main, _| assert!(main.sending.is_empty()));

        test.press("cmd-enter");
        let answer = r#"{"users":[{"id":7}]}"#;
        test.act(|main, window, cx| {
            let answer_ = main.answers.get_mut(&a).unwrap();
            answer_.incoming.as_mut().unwrap().body = answer.into();
            let place = answer_.place.clone();
            let result = std::mem::replace(answer_, Answer::without("", String::new()));
            *answer_ = Answer::with(result.result, result.incoming.unwrap());
            answer_.place = place;
            main.is_filtering = true;
            main.path
                .update(cx, |path, cx| path.set_value("users[*].id", window, cx));
            main.show_answer(window, cx);
            assert_eq!(*main.body.read(cx).value(), *"[\n  7\n]");
            main.path
                .update(cx, |path, cx| path.set_value("nope", window, cx));
            main.show_answer(window, cx);
            assert!(main.path_problem.is_some());
            let (steps, _) = crate::json::value_at(answer, 16).unwrap();
            main.save_value(&steps, "res.body.users[0].id", 7.into(), window, cx);
            main.form.update(cx, |form, cx| {
                form.check_value("res.body.users[0].id", &7.into(), window, cx)
            });
        });
        test.pause();
        let saved = test.file("a.yml");
        assert!(
            saved.contains("name: user_id") && saved.contains("operator: eq"),
            "{saved}"
        );
        // The keyboard still works after the menu of a value is gone
        let place = point(px(700.), px(300.));
        test.act(|main, window, cx| main.pick_value(Vec::new(), "7".into(), place, window, cx));
        test.press("escape");
        assert!(
            test.main
                .read_with(test.cx, |main, _| main.picked.is_none())
        );
        let count = test.asked.lock().unwrap().len();
        test.press("cmd-enter");
        assert_eq!(test.asked.lock().unwrap().len(), count + 1);
        // The next request has the value already
        test.act(|main, _, _| {
            let place = main.answers[&a].place.clone().unwrap();
            assert_eq!(main.session.as_ref().unwrap().values(&place)["user_id"], 7);
        });
    }

    #[gpui_kit::test]
    fn starts_with_the_history_and_saves_from_it(cx: &mut TestAppContext) {
        let (address, _) = serve(|_| ("application/json", b"{}".to_vec()));
        let mut test = Newcomer::new(app(), cx);
        let main = test.main.clone();
        test.main
            .read_with(test.cx, |main, _| assert!(main.list == List::History));
        test.write(&format!("{address}/users"));
        for _ in 0..3 {
            test.press("cmd-enter");
        }
        let lines = |test: &Newcomer| {
            test.main.read_with(test.cx, |main, _| {
                let line = |line: &history::Line| match line {
                    history::Line::Day(_) => 0,
                    history::Line::Sent { places, .. } => places.len(),
                    history::Line::Time(_) => 100,
                };
                main.sent.iter().map(line).collect::<Vec<_>>()
            })
        };
        assert_eq!(lines(&test), [0, 3]);
        let last = test.main.read_with(test.cx, |main, _| main.history[0].id);
        test.act(|window, cx| window.click(("past-count", last), cx));
        assert_eq!(lines(&test), [0, 3, 100, 100, 100]);
        // Only the count was clicked, and not the row under it
        assert!(test.main.read_with(test.cx, |main, _| main.past.is_none()));
        test.act(|window, cx| {
            main.update(cx, |main, cx| {
                main.set(|settings| settings.groups_history = false, window, cx)
            })
        });
        assert_eq!(lines(&test), [0, 1, 1, 1]);

        // Nothing of an unsaved request is in the list of collections
        test.main.read_with(test.cx, |main, cx| {
            let id = main.selected.clone().unwrap();
            assert!(is_draft(&id) && main.tree.read(cx).index_of(&id).is_none());
        });

        // What was sent can be closed, because it is in the history. Anything else asks first.
        let close = |test: &mut Newcomer| {
            test.act(|window, cx| {
                main.update(cx, |main, cx| main.close_tabs(|_| true, window, cx))
            });
            let mut asks = false;
            test.act(|window, cx| asks = window.has_active_dialog(cx));
            asks
        };
        assert!(!close(&mut test));
        assert_eq!(test.names(), ["New request"]);
        test.act(|window, cx| {
            main.update(cx, |main, cx| {
                main.form
                    .update(cx, |form, cx| form.focus_address(window, cx))
            })
        });
        test.write("http://localhost/never-sent");
        test.cx.executor().advance_clock(PAUSE * 2);
        wait(test.cx);
        assert!(close(&mut test));
        test.act(|window, cx| window.click("ok", cx));
        test.cx.executor().advance_clock(Duration::from_secs(1));
        wait(test.cx);
        assert_eq!(test.names(), ["New request"]);

        // From the history into a collection, with the same keys as from a tab
        test.act(|window, cx| window.click(("past", last), cx));
        test.press("cmd-s");
        test.write("Users");
        test.confirm();
        let saved = "home|collections/my-collection:users.yml";
        test.main.read_with(test.cx, |main, _| {
            assert_eq!(main.selected.as_deref(), Some(saved));
            assert!(main.past.is_none() && main.list == List::History);
        });

        // The next start opens the same list, and one that has collections begins with those
        test.act(|window, cx| {
            main.update(cx, |main, cx| main.show_list(List::Collections, window, cx))
        });
        let mut test = Newcomer::new(test.app, cx);
        test.main
            .read_with(test.cx, |main, _| assert!(main.list == List::Collections));
        let folder = TestFolder::new(&[COLLECTION, ("a.yml", REQUEST)]);
        test.accept(folder.0.clone());
        test.main
            .read_with(test.cx, |main, _| assert!(main.list == List::Collections));
    }
}
