use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::*;
use gpui_kit::component::input::EditorState;
use gpui_kit::component::list::ListItem;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::tab::TabBar;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::tree::{TreeEvent, TreeItem, TreeState, tree};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _, StyledExt as _, Theme, h_flex,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use pingpong_core::{CheckResult, Outcome};
use serde_json::Value;

use crate::draft::Draft;
use crate::form::{Form, FormEvent, editor};
use crate::project::{Answer, Kind, Node, Opened, Session, open, size};

actions!(pingpong, [OpenFolder, Send, SaveAnswer]);

const TABS: [&str; 3] = ["Body", "Headers", "Checks"];

/// How long after the last key the file is saved
const PAUSE: Duration = Duration::from_millis(400);

/// Changes that could not be saved. The person decides what happens with them.
struct Stuck {
    draft: Draft,
    problem: String,
}

pub struct Main {
    opened: Option<Arc<Opened>>,
    session: Option<Arc<Session>>,
    /// Why the folder could not be opened or read again
    problem: Option<SharedString>,
    /// The file that remembers the open project
    last: Option<PathBuf>,
    tree: Entity<TreeState>,
    /// What each request in the tree shows, by id. Folders are not in it.
    methods: Rc<HashMap<SharedString, Option<String>>>,
    closed: HashSet<SharedString>,
    selected: Option<SharedString>,
    environment: Option<String>,
    /// shortcut: the last answer of every request stays in memory, limit them when people send many large ones
    answers: HashMap<SharedString, Answer>,
    sending: HashSet<SharedString>,
    tab: usize,
    form: Entity<Form>,
    /// Edits that aren't in their files yet
    unsaved: BTreeMap<SharedString, Draft>,
    /// The one that is being saved. One at a time, so each starts from what the last one wrote.
    saving: Option<(SharedString, Draft)>,
    stuck: BTreeMap<SharedString, Stuck>,
    /// Requests to send, and their environments, as soon as everything is saved
    waiting: Vec<(SharedString, Option<String>)>,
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
        folder: Option<PathBuf>,
        last: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let tree = cx.new(|cx| TreeState::new(cx));
        let form = cx.new(|cx| Form::new(window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&form, window, |this, _, event, window, cx| match event {
                FormEvent::Changed => this.edited(window, cx),
                FormEvent::Send => this.send(&Send, window, cx),
            }),
            // There is no time to wait or ask any more, so what isn't saved yet is saved right away
            cx.on_release(|this, _| this.save_now()),
            cx.on_app_quit(|this, _| {
                this.save_now();
                async {}
            }),
            cx.observe_in(&tree, window, |this, tree, window, cx| {
                let id = tree.read(cx).selected_item().map(|item| item.id.clone());
                if let Some(id) = id.filter(|id| {
                    this.methods.contains_key(id) && this.selected.as_ref() != Some(id)
                }) {
                    this.selected = Some(id);
                    this.save(window, cx);
                    this.show_file(window, cx);
                    this.show_answer(window, cx);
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
            cx.observe_window_appearance(window, |_, window, cx| {
                Theme::sync_system_appearance(Some(window), cx)
            }),
        ];
        let mut this = Main {
            opened: None,
            session: None,
            problem: None,
            last,
            tree,
            methods: Rc::default(),
            closed: HashSet::new(),
            selected: None,
            environment: None,
            answers: HashMap::new(),
            sending: HashSet::new(),
            tab: 0,
            form,
            unsaved: BTreeMap::new(),
            saving: None,
            stuck: BTreeMap::new(),
            waiting: Vec::new(),
            version: 0,
            pause: None,
            nodes: Vec::new(),
            body: cx.new(|cx| EditorState::new(window, cx).language("json")),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        this.focus.focus(window, cx);
        if let Some(folder) = folder {
            this.open(folder, window, cx);
        }
        this
    }

    fn choose_folder(&mut self, _: &OpenFolder, window: &mut Window, cx: &mut Context<Self>) {
        let options = PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open".into()),
        };
        let chosen = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut folders))) = chosen.await
                && let Some(folder) = folders.pop()
            {
                this.update_in(cx, |this, window, cx| this.open(folder, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    fn open(&mut self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if !self.stuck.is_empty() {
            let problem = "Save or discard your changes before you open another project.";
            self.problem = Some(problem.into());
            return cx.notify();
        }
        let read = cx
            .background_executor()
            .spawn(async move { (open(&folder), Session::new()) });
        cx.spawn_in(window, async move |this, cx| {
            let (opened, session) = read.await;
            this.update_in(cx, |this, window, cx| {
                match opened.and_then(|opened| Ok((opened, session?))) {
                    Ok((opened, session)) => {
                        this.save_now();
                        this.remember(&opened);
                        // Nothing of the project before may be sent to the servers of this one
                        this.session = Some(Arc::new(session));
                        this.answers.clear();
                        this.sending.clear();
                        this.waiting.clear();
                        this.version += 1;
                        this.closed.clear();
                        this.selected = None;
                        this.environment = None;
                        this.show(opened, window, cx);
                        this.tree.update(cx, |tree, cx| tree.focus(window, cx));
                    }
                    Err(problem) => this.problem = Some(problem.into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opening it by hand next time is no reason to bother anyone, so this can fail quietly
    fn remember(&self, opened: &Opened) {
        if let (Some(last), Ok(folder)) = (&self.last, opened.folder.canonicalize()) {
            last.parent().map(fs::create_dir_all);
            fs::write(last, folder.as_os_str().as_encoded_bytes()).ok();
        }
    }

    fn read_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(opened), Some(session)) = (&self.opened, self.session.clone()) else {
            return;
        };
        let (folder, version) = (opened.folder.clone(), self.version);
        let read = cx.background_executor().spawn(async move { open(&folder) });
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

    fn take_over(
        &mut self,
        opened: Result<Opened, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match opened {
            Ok(opened) => self.show(opened, window, cx),
            Err(problem) => self.problem = Some(problem.into()),
        }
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
        self.unsaved.insert(id, draft);
        self.pause = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            this.update_in(cx, |this, window, cx| this.save(window, cx))
                .ok();
        }));
    }

    /// Saves one request after the other, and then sends those that wait for it
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(opened), Some(session)) = (self.opened.clone(), self.session.clone()) else {
            return;
        };
        if self.saving.is_some() {
            return;
        }
        let Some((id, draft)) = self.unsaved.pop_first() else {
            for (id, environment) in std::mem::take(&mut self.waiting) {
                if self.stuck.contains_key(&id) {
                    self.sending.remove(&id);
                } else {
                    self.send_now(id, environment, window, cx);
                }
            }
            return;
        };
        self.saving = Some((id.clone(), draft.clone()));
        self.version += 1;
        let work = cx
            .background_executor()
            .spawn(async move { (opened.save(&id, &draft), open(&opened.folder)) });
        cx.spawn_in(window, async move |this, cx| {
            let (saved, opened) = work.await;
            this.update_in(cx, |this, window, cx| {
                if !this.is_open(&session) {
                    return;
                }
                let Some((id, draft)) = this.saving.take() else {
                    return;
                };
                this.version += 1;
                let problem = match saved {
                    Ok(true) => None,
                    Ok(false) => Some("was changed by another program while you edited it".into()),
                    Err(problem) => Some(format!("could not be saved: {problem}")),
                };
                if let Some(problem) = problem {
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
        let (Some(opened), Some(session)) = (&self.opened, self.session.clone()) else {
            return;
        };
        let Some(stuck) = self.stuck.remove(&id) else {
            return;
        };
        self.unsaved.insert(id, stuck.draft);
        let folder = opened.folder.clone();
        let read = cx.background_executor().spawn(async move { open(&folder) });
        cx.spawn_in(window, async move |this, cx| {
            let opened = read.await;
            this.update_in(cx, |this, window, cx| {
                if this.is_open(&session) {
                    this.take_over(opened, window, cx);
                    this.save(window, cx);
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn discard(&mut self, id: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        self.stuck.remove(id);
        self.show_file(window, cx);
        self.read_again(window, cx);
    }

    /// Saves everything at once, for when the project closes. The files are read again first, so what another
    /// program wrote elsewhere in them stays.
    fn save_now(&mut self) {
        let Some(opened) = &self.opened else { return };
        let mut edits = std::mem::take(&mut self.unsaved);
        if let Some((id, draft)) = self.saving.take() {
            edits.entry(id).or_insert(draft);
        }
        if !edits.is_empty()
            && let Ok(opened) = open(&opened.folder)
        {
            for (id, draft) in edits {
                opened.save(&id, &draft).ok();
            }
        }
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
        if self.opened.as_ref().is_some_and(|last| {
            last.folder == opened.folder
                && last.files == opened.files
                && last.problems == opened.problems
        }) {
            return;
        }
        window.set_window_title(&opened.name);
        let nodes = opened.nodes();
        self.opened = Some(Arc::new(opened));
        if nodes == self.nodes {
            return self.show_file(window, cx);
        }
        let mut methods = HashMap::new();
        let items: Vec<_> = nodes
            .iter()
            .map(|node| self.item(node, &mut methods))
            .collect();
        self.nodes = nodes;
        self.methods = Rc::new(methods);
        self.selected = self
            .selected
            .take()
            .filter(|id| self.methods.contains_key(id));
        let selected = self.selected.clone();
        self.tree.update(cx, |tree, cx| {
            tree.set_items(items, cx);
            let index = selected.and_then(|id| tree.index_of(&id));
            tree.set_selected_index(index, cx);
        });
        self.show_file(window, cx);
    }

    fn item(&self, node: &Node, methods: &mut HashMap<SharedString, Option<String>>) -> TreeItem {
        let id = SharedString::from(node.id.clone());
        let item = TreeItem::new(id.clone(), node.name.clone());
        match &node.kind {
            Kind::Folder(nodes) => {
                let is_open = !self.closed.contains(&id);
                item.folder(true)
                    .expanded(is_open)
                    .children(nodes.iter().map(|node| self.item(node, methods)))
            }
            Kind::Request { method } => {
                methods.insert(id, Some(method.clone()));
                item
            }
            Kind::Broken => {
                methods.insert(id, None);
                item
            }
        }
    }

    /// Shows the file, and its request in the form unless somebody is still editing it
    fn show_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(opened), Some(id)) = (self.opened.clone(), self.selected.clone()) else {
            return cx.notify();
        };
        let text = opened
            .path(&id)
            .and_then(|path| opened.files.get(&path).cloned());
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

    fn show_answer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = self.selected.as_ref().and_then(|id| self.answers.get(id));
        let (text, is_json) = answer
            .map(|answer| (answer.shown.text.clone(), answer.shown.is_json))
            .unwrap_or_default();
        self.body.update(cx, |body, cx| {
            body.set_highlighter(if is_json { "json" } else { "text" }, cx);
            body.set_value(text, window, cx);
        });
        cx.notify();
    }

    /// The chosen environment, when the selected request has one with this name
    fn environment(&self) -> Option<String> {
        let names = self.opened.as_ref()?.environments(self.selected.as_ref()?);
        self.environment.clone().filter(|name| names.contains(name))
    }

    fn send(&mut self, _: &Send, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        if self.stuck.contains_key(&id) || !self.sending.insert(id.clone()) {
            return;
        }
        self.waiting.push((id, self.environment()));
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
        let (Some(opened), Some(session)) = (&self.opened, self.session.clone()) else {
            return;
        };
        let (folder, version) = (opened.folder.clone(), self.version);
        let answer = {
            let (id, session) = (id.clone(), session.clone());
            cx.background_executor().spawn(async move {
                // What is sent is what is in the file now
                let opened = open(&folder)?;
                let answer = opened.send(&id, environment, &session);
                Ok::<_, String>((opened, answer))
            })
        };
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            this.update_in(cx, |this, window, cx| {
                if !this.is_open(&session) {
                    return;
                }
                this.sending.remove(&id);
                match answer {
                    Ok((opened, answer)) => {
                        this.tab = if answer.result.outcome == Outcome::Failed {
                            2
                        } else {
                            0
                        };
                        this.answers.insert(id.clone(), answer);
                        if this.version == version {
                            this.show(opened, window, cx);
                        }
                        if this.selected.as_ref() == Some(&id) {
                            this.show_answer(window, cx);
                        }
                    }
                    Err(problem) => this.problem = Some(problem.into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn answer(&self) -> Option<&Answer> {
        self.answers.get(self.selected.as_ref()?)
    }

    fn save_answer(&mut self, _: &SaveAnswer, window: &mut Window, cx: &mut Context<Self>) {
        let Some(incoming) = self.answer().and_then(|answer| answer.incoming.as_ref()) else {
            return;
        };
        let body = incoming.body.clone();
        let is_json = self.answer().is_some_and(|answer| answer.shown.is_json);
        let downloads = std::env::home_dir().unwrap_or_default().join("Downloads");
        let chosen = cx.prompt_for_new_path(
            &downloads,
            Some(if is_json { "response.json" } else { "response" }),
        );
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

    fn welcome(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(div().text_xl().font_semibold().child("Open a project"))
            .child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child("Choose a folder with a PingPong project or workspace."),
            )
            .child(
                Button::new("open-folder")
                    .primary()
                    .label("Open Folder…")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.choose_folder(&OpenFolder, window, cx)
                    })),
            )
    }

    fn sidebar(&self, opened: &Opened, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let methods = self.methods.clone();
        let problems = opened.problems.iter().map(|(path, problem)| {
            v_flex()
                .child(div().font_medium().child(path.clone()))
                .child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child(problem.clone()),
                )
        });
        v_flex()
            .size_full()
            .bg(cx.theme().sidebar)
            .child(
                div()
                    .px_3()
                    .pt_3()
                    .pb_2()
                    .font_semibold()
                    .truncate()
                    .child(opened.name.clone()),
            )
            .child(div().flex_1().min_h_0().px_1().child(tree(
                &self.tree,
                move |index, entry, _, _, cx| {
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
                        .pl(px(8. + 14. * entry.depth() as f32))
                        .child(
                            h_flex()
                                .h_full()
                                .gap_2()
                                .items_center()
                                .child(mark)
                                .child(div().truncate().child(item.label.clone())),
                        )
                },
            )))
            .when(!opened.problems.is_empty(), |sidebar| {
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
    }

    fn environment_picker(
        &self,
        opened: &Opened,
        id: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let names = opened.environments(id);
        let current = self.environment();
        let main = cx.entity().downgrade();
        Button::new("environment")
            .outline()
            .label(current.clone().unwrap_or_else(|| "No environment".into()))
            .dropdown_caret(true)
            .disabled(names.is_empty())
            .dropdown_menu(move |menu, _, _| {
                let choices = [None].into_iter().chain(names.iter().cloned().map(Some));
                choices.fold(menu, |menu, choice| {
                    let (main, label) = (
                        main.clone(),
                        choice.clone().unwrap_or_else(|| "No environment".into()),
                    );
                    menu.item(
                        PopupMenuItem::new(label)
                            .checked(choice == current)
                            .on_click(move |_, _, cx| {
                                main.update(cx, |main, cx| {
                                    main.environment = choice.clone();
                                    cx.notify();
                                })
                                .ok();
                            }),
                    )
                })
            })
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
            .child(self.environment_picker(opened, id, cx))
            .child(
                Button::new("send")
                    .primary()
                    .label("Send")
                    .tooltip_with_action("Send", &Send, None)
                    .disabled(!is_readable || self.stuck.contains_key(id))
                    .loading(self.sending.contains(id))
                    .on_click(cx.listener(|this, _, window, cx| this.send(&Send, window, cx))),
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
        v_flex().size_full().child(bar).child(
            div().flex_1().min_h_0().child(
                h_resizable("request-and-response")
                    .child(
                        resizable_panel()
                            .size(px(500.))
                            .size_range(px(300.)..px(900.))
                            .child(request),
                    )
                    .child(resizable_panel().child(self.response(id, cx))),
            ),
        )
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

    fn response(&self, id: &SharedString, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let is_sending = self.sending.contains(id);
        let Some(answer) = self.answers.get(id) else {
            let text = if is_sending {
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
                );
        };
        let result = &answer.result;
        let checks = result.assertions.as_deref().unwrap_or_default();
        let failed = checks.iter().filter(|check| !check.passed).count();
        let facts = answer.incoming.as_ref().map(|incoming| {
            let status = format!("{} {}", incoming.status, incoming.status_text);
            let tag = match incoming.status {
                0..300 => Tag::success(),
                300..400 => Tag::warning(),
                _ => Tag::danger(),
            };
            h_flex()
                .gap_3()
                .text_color(cx.theme().muted_foreground)
                .child(tag.child(status.trim().to_string()))
                .children(result.response_time.map(|time| format!("{time} ms")))
                .child(size(incoming.body.len()))
        });
        let content = match self.tab {
            1 => headers(answer, cx).into_any_element(),
            2 => list_of_checks(checks, cx).into_any_element(),
            _ => v_flex()
                .size_full()
                .children(answer.shown.note.clone().map(|note| message(note, cx)))
                .when(!answer.shown.text.is_empty(), |body| {
                    let text = editor(&self.body, "Response body").readonly(true);
                    body.child(div().flex_1().min_h_0().child(text))
                })
                .into_any_element(),
        };
        let counts = [
            0,
            answer
                .incoming
                .as_ref()
                .map_or(0, |incoming| incoming.headers.len()),
            checks.len(),
        ];
        let tabs = TABS.iter().zip(counts).map(|(name, count)| {
            if count > 0 {
                format!("{name} {count}")
            } else {
                name.to_string()
            }
        });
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
                    .child(div().flex_1().font_semibold().child(if is_sending {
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
                        .px_3()
                        .py_1()
                        .child(
                            TabBar::new("parts")
                                .underline()
                                .small()
                                .flex_1()
                                .selected_index(self.tab)
                                .on_click(cx.listener(|this, index: &usize, _, cx| {
                                    this.tab = *index;
                                    cx.notify();
                                }))
                                .children(tabs),
                        )
                        .child(
                            Button::new("save-response")
                                .ghost()
                                .small()
                                .label("Save As…")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.save_answer(&SaveAnswer, window, cx)
                                })),
                        ),
                )
                .child(div().flex_1().min_h_0().child(content))
            })
    }
}

impl Focusable for Main {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Main {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let opened = self.opened.clone();
        v_flex()
            .size_full()
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::choose_folder))
            .on_action(cx.listener(Self::send))
            .on_action(cx.listener(Self::save_answer))
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_size(cx.theme().font_size)
            .children(
                self.problem
                    .clone()
                    .map(|problem| message(problem.to_string(), cx)),
            )
            .children(self.questions(cx))
            .child(match opened {
                None => self.welcome(cx).into_any_element(),
                Some(opened) => {
                    let content = match self.selected.clone() {
                        Some(id) => self.request(&opened, &id, cx).into_any_element(),
                        None => v_flex()
                            .size_full()
                            .items_center()
                            .justify_center()
                            .text_color(cx.theme().muted_foreground)
                            .child(if self.methods.is_empty() {
                                "This project has no requests yet."
                            } else {
                                "Pick a request on the left."
                            })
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
                                .child(resizable_panel().child(content)),
                        )
                        .into_any_element()
                }
            })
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

fn headers(answer: &Answer, cx: &App) -> impl IntoElement + use<> {
    let headers = answer
        .incoming
        .iter()
        .flat_map(|incoming| &incoming.headers)
        .map(|(name, value)| {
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
        .id("headers")
        .size_full()
        .overflow_y_scroll()
        .px_3()
        .children(headers.collect::<Vec<_>>())
}

fn list_of_checks(checks: &[CheckResult], cx: &App) -> impl IntoElement + use<> {
    let text = |value: &Value| {
        value
            .as_str()
            .map_or_else(|| value.to_string(), String::from)
    };
    let rows = checks.iter().map(|check| {
        let (icon, color) = if check.passed {
            (IconName::CircleCheck, cx.theme().success_foreground)
        } else {
            (IconName::CircleX, cx.theme().danger_foreground)
        };
        let wanted = check.value.as_ref().map(text).unwrap_or_default();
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
                            .child(format!("{} {} {wanted}", check.expression, check.operator)),
                    )
                    .children(check.found.as_ref().map(|found| {
                        div()
                            .text_color(cx.theme().muted_foreground)
                            .truncate()
                            .child(format!("It was {}", text(found)))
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
    // GPUI's macro of the same name would otherwise use itself without end
    use std::prelude::v1::test;

    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{TestAppContext, base::Root};

    use super::*;
    use crate::project::tests::{COLLECTION, TestFolder, serve};

    fn wait(cx: &mut TestAppContext) {
        cx.run_until_parked();
    }

    fn open_window(
        folder: &TestFolder,
        cx: &mut TestAppContext,
    ) -> (WindowHandle<Root>, Entity<Main>) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::use_colors(cx);
            crate::add_menus(cx);
        });
        let mut main = None;
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| Main::new(Some(folder.0.clone()), None, window, cx));
            main = Some(view.clone());
            Root::new(view, window, cx)
        });
        wait(cx);
        (window, main.unwrap())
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
        let (window, main) = open_window(&folder, cx);
        let press = |keys: &[&str], cx: &mut TestAppContext| {
            cx.update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                keys.iter().for_each(|key| window.press(key, cx));
            })
            .unwrap();
            wait(cx);
        };

        // Without an environment nothing can be sent, and the reason is shown
        press(&["down"], cx);
        press(&["cmd-enter"], cx);
        main.read_with(cx, |main, cx| {
            assert_eq!(main.selected.as_deref(), Some(":a.yml"));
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
        main.update(cx, |main, _| main.environment = Some("dev".into()));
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
            assert_eq!(main.selected.as_deref(), Some(":sub/b.yml"));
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
            assert!(main.selected.is_none() && main.methods.len() == 1)
        });
    }
    const REQUEST: &str = "# mine\ninfo:\n  name: A\n  type: http\nhttp:\n  method: GET\n  url: ADDRESS/a # here\n  headers:\n    - name: x-a\n      value: \"1\"\n";

    struct Editing<'a> {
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
            let (window, main) = open_window(&folder, cx);
            let mut this = Editing {
                folder,
                window,
                main,
                asked,
                address,
                cx,
            };
            this.press("down");
            this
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
            assert_eq!(main.selected.as_deref(), Some(":b.yml"));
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
            let id = SharedString::from(":a.yml");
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
}
