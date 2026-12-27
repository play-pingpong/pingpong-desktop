use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::*;
use gpui_kit::component::input::{Editor, EditorState};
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

use crate::project::{Answer, Kind, Node, Opened, Session, method_and_url, open, size};

actions!(pingpong, [OpenFolder, Send, SaveAnswer]);

const TABS: [&str; 3] = ["Body", "Headers", "Checks"];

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
    file: Entity<EditorState>,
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
        let subscriptions = vec![
            cx.observe_in(&tree, window, |this, tree, window, cx| {
                let id = tree.read(cx).selected_item().map(|item| item.id.clone());
                if let Some(id) = id.filter(|id| {
                    this.methods.contains_key(id) && this.selected.as_ref() != Some(id)
                }) {
                    this.selected = Some(id);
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
            file: cx.new(|cx| EditorState::new(window, cx).language("yaml")),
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
        let read = cx
            .background_executor()
            .spawn(async move { (open(&folder), Session::new()) });
        cx.spawn_in(window, async move |this, cx| {
            let (opened, session) = read.await;
            this.update_in(cx, |this, window, cx| {
                match opened.and_then(|opened| Ok((opened, session?))) {
                    Ok((opened, session)) => {
                        this.remember(&opened);
                        // Nothing of the project before may be sent to the servers of this one
                        this.session = Some(Arc::new(session));
                        this.answers.clear();
                        this.sending.clear();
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
        let folder = opened.folder.clone();
        let read = cx.background_executor().spawn(async move { open(&folder) });
        cx.spawn_in(window, async move |this, cx| {
            let opened = read.await;
            this.update_in(cx, |this, window, cx| {
                if this.is_open(&session) {
                    match opened {
                        Ok(opened) => this.show(opened, window, cx),
                        Err(problem) => this.problem = Some(problem.into()),
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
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
        let mut methods = HashMap::new();
        let items: Vec<_> = nodes
            .iter()
            .map(|node| self.item(node, &mut methods))
            .collect();
        self.methods = Rc::new(methods);
        self.selected = self
            .selected
            .take()
            .filter(|id| self.methods.contains_key(id));
        self.opened = Some(Arc::new(opened));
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

    fn show_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self
            .opened
            .as_ref()
            .zip(self.selected.as_ref())
            .and_then(|(opened, id)| opened.files.get(&opened.path(id)?).cloned());
        self.file.update(cx, |file, cx| {
            file.set_value(text.unwrap_or_default(), window, cx)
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
        let (Some(opened), Some(session), Some(id)) =
            (&self.opened, self.session.clone(), self.selected.clone())
        else {
            return;
        };
        if !self.sending.insert(id.clone()) {
            return;
        }
        let (folder, environment) = (opened.folder.clone(), self.environment());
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
                        this.show(opened, window, cx);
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
        let (method, url) = opened.request(id).map(method_and_url).unwrap_or_default();
        let is_readable = opened.request(id).is_some();
        let bar = h_flex()
            .p_3()
            .gap_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h(px(32.))
                    .px_3()
                    .gap_2()
                    .border_1()
                    .border_color(cx.theme().border)
                    .rounded(cx.theme().radius)
                    .when(is_readable, |bar| bar.child(method_label(&method, cx)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(url),
                    ),
            )
            .child(self.environment_picker(opened, id, cx))
            .child(
                Button::new("send")
                    .primary()
                    .label("Send")
                    .tooltip_with_action("Send", &Send, None)
                    .disabled(!is_readable)
                    .loading(self.sending.contains(id))
                    .on_click(cx.listener(|this, _, window, cx| this.send(&Send, window, cx))),
            );
        let file = v_flex()
            .size_full()
            .child(heading(opened.path(id).unwrap_or_default(), cx))
            .children(
                opened
                    .problem(id)
                    .map(|problem| message(problem.clone(), cx)),
            )
            .child(
                Editor::new(&self.file)
                    .readonly(true)
                    .appearance(false)
                    .aria_label("Request file")
                    .flex_1()
                    .min_h_0(),
            );
        v_flex().size_full().child(bar).child(
            div().flex_1().min_h_0().child(
                h_resizable("request-and-response")
                    .child(
                        resizable_panel()
                            .size(px(420.))
                            .size_range(px(240.)..px(900.))
                            .child(file),
                    )
                    .child(resizable_panel().child(self.response(id, cx))),
            ),
        )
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
                    body.child(
                        Editor::new(&self.body)
                            .readonly(true)
                            .appearance(false)
                            .aria_label("Response body")
                            .flex_1()
                            .min_h_0(),
                    )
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
fn message(text: String, cx: &App) -> impl IntoElement + use<> {
    div()
        .flex_none()
        .px_3()
        .py_2()
        .bg(cx.theme().warning)
        .text_color(cx.theme().warning_foreground)
        .child(text)
}

fn method_label(method: &str, cx: &App) -> impl IntoElement + use<> {
    let color = match method {
        "GET" => cx.theme().green,
        "POST" => cx.theme().yellow,
        "PUT" => cx.theme().blue,
        "PATCH" => cx.theme().magenta,
        "DELETE" => cx.theme().red,
        _ => cx.theme().muted_foreground,
    };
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
        let main = main.unwrap();
        wait(cx);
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
            assert!(main.file.read(cx).value().starts_with("info:\n  name: A"));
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
            assert!(main.file.read(cx).value().contains("/changed"))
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
}
