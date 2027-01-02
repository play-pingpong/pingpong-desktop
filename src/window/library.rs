//! Projects, folders, and what can be done with the requests in them

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};

use gpui_kit::assets::IconName as Icons;
use gpui_kit::component::button::*;
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, IconName, StyledExt as _, WindowExt as _, v_flex};
use gpui_kit::*;

use super::run::SETUP;
use super::{ImportFile, List, Main, NewRequest, OpenFolder, SaveRequest};
use crate::draft::Body;
use crate::form::CONTROL;
use crate::menu::row;
use crate::project::{HOME, Kind, Node, Opened, Session, is_draft, join, name_of, short};
use crate::space::{self, Copied, Found, Link, Space, State, Store, Target, look_at};
use crate::{transfer, vault};

pub type Act = Box<dyn Fn(&mut Main, &mut Window, &mut Context<Main>)>;
type Work = Box<dyn FnOnce(&Opened) -> Result<Option<String>, String> + std::marker::Send>;
type Then = Box<dyn FnOnce(&mut App) -> Task<Result<(), String>>>;

/// What somebody wants to save in a collection
#[derive(Clone)]
pub enum Source {
    /// The id of a request that isn't saved yet
    Draft(SharedString),
    /// A request from the history, as it was
    Text(String),
}

/// Something that changes files. It runs between two saves, so it always knows what is in them. It returns the
/// request to show afterwards.
pub struct Job {
    pub work: Work,
    /// The request that gets another id by it
    pub moves: Option<SharedString>,
    pub is_new: bool,
    /// Sends the request afterwards, with this environment
    pub sends: Option<Option<String>>,
    /// What follows in the keychain, once the files are changed
    pub then: Option<Then>,
}

/// How something gets into the Trash. Tests don't fill the real one.
pub fn trash(path: &std::path::Path) -> Result<(), String> {
    if cfg!(test) {
        let removed = if path.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        };
        return removed.map_err(|error| error.to_string());
    }
    space::move_to_trash(path)
}

impl Main {
    pub(super) fn space(&self) -> &Space {
        &self.state.spaces[self.state.active]
    }

    pub(super) fn space_mut(&mut self) -> &mut Space {
        &mut self.state.spaces[self.state.active]
    }

    /// Where somebody was is no reason to bother them with a problem, so this can fail quietly
    pub(super) fn remember(&mut self) {
        let stuck = self.stuck.iter();
        let stuck = stuck.map(|(id, stuck)| (id.to_string(), stuck.clone()));
        self.space_mut().stuck = stuck.collect();
        self.store.save(&self.state).ok();
    }

    /// Shows the active project, with what was open in it
    pub(super) fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let stuck = self.space().stuck.iter();
        let stuck = stuck.map(|(id, stuck)| (id.clone().into(), stuck.clone()));
        self.stuck = stuck.collect();
        let session = match Session::new() {
            Ok(session) => Arc::new(session),
            Err(problem) => {
                self.problem = Some(problem.into());
                return cx.notify();
            }
        };
        // Nothing of the project before may be sent to the servers of this one
        self.session = Some(session.clone());
        self.opened = None;
        self.answers.clear();
        self.sending.clear();
        self.waiting.clear();
        self.jobs.clear();
        self.moved.clear();
        self.closed.clear();
        self.runs.clear();
        self.starting = None;
        self.nodes.clear();
        self.past = None;
        self.loose = None;
        self.selected = None;
        self.target = None;
        self.is_working = false;
        self.version += 1;
        let list = match self.space().shows_history {
            Some(false) => List::Collections,
            _ => List::History,
        };
        self.set_list(list, window, cx);
        self.read_history(window, cx);
        let space = self.space().clone();
        self.remember();
        let read = cx.background_executor().spawn(async move { space.open() });
        cx.spawn_in(window, async move |this, cx| {
            let opened = read.await;
            this.update_in(cx, |this, window, cx| {
                if !this.is_open(&session) {
                    return;
                }
                this.show(opened, window, cx);
                this.is_first = this.nodes.is_empty();
                this.open_drafts();
                if this.space().shows_history.is_none() {
                    // Somebody who has collections already came for them
                    let has_any = this.nodes.iter().any(|node| !is_draft(&node.id));
                    let list = if has_any {
                        List::Collections
                    } else {
                        List::History
                    };
                    this.show_list(list, window, cx);
                }
                let last = this.space().selected.clone().map(SharedString::from);
                let last = last.filter(|id| this.is_known(id));
                match last.or_else(|| first(&this.nodes)) {
                    Some(id) => this.select(id, window, cx),
                    None => this.run(
                        None,
                        true,
                        |opened| space::new_request(opened).map(Some),
                        window,
                        cx,
                    ),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Edits that are stuck belong to files of this project
    pub(super) fn is_free(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.stuck.is_empty() {
            self.problem = Some("Save or discard your changes first.".into());
            cx.notify();
        }
        self.stuck.is_empty()
    }

    pub(super) fn run(
        &mut self,
        moves: Option<SharedString>,
        is_new: bool,
        work: impl FnOnce(&Opened) -> Result<Option<String>, String> + std::marker::Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.jobs.push_back(Job {
            work: Box::new(work),
            moves,
            is_new,
            sends: None,
            then: None,
        });
        self.save(window, cx);
    }

    /// Does the next job. The caller has made sure that nothing else is going on.
    pub(super) fn work(&mut self, job: Job, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(opened), Some(session)) = (self.opened.clone(), self.session.clone()) else {
            return;
        };
        self.is_working = true;
        self.version += 1;
        let (
            space,
            Job {
                work,
                moves,
                is_new,
                sends,
                then,
            },
        ) = (self.space().clone(), job);
        let done = cx
            .background_executor()
            .spawn(async move { (work(&opened), space.open()) });
        cx.spawn_in(window, async move |this, cx| {
            let (done, opened) = done.await;
            let then = then.filter(|_| done.is_ok());
            let failed = match then.and_then(|then| cx.update(|_, cx| then(cx)).ok()) {
                Some(then) => then.await.err(),
                None => None,
            };
            this.update_in(cx, |this, window, cx| {
                if !this.is_open(&session) {
                    return;
                }
                this.is_working = false;
                this.version += 1;
                if let (Some(old), Ok(Some(new))) = (moves, &done) {
                    this.moved(old, new.clone().into(), cx);
                }
                this.take_over(opened, window, cx);
                match done {
                    Ok(Some(id)) => {
                        let id = SharedString::from(id);
                        this.select(id.clone(), window, cx);
                        if let Some(environment) = sends {
                            this.send_with(id, environment, window, cx);
                        }
                    }
                    // Something to type in is always there
                    Ok(None) if this.selected.is_none() => {
                        this.jobs.push_back(Job {
                            work: Box::new(|opened| space::new_request(opened).map(Some)),
                            moves: None,
                            is_new: false,
                            sends: None,
                            then: None,
                        });
                    }
                    Ok(None) => {}
                    Err(problem) => this.problem = Some(problem.into()),
                }
                if let Some(problem) = failed {
                    this.problem = Some(problem.into());
                }
                if is_new {
                    this.form
                        .update(cx, |form, cx| form.focus_address(window, cx));
                }
                this.save(window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A request got another id. What was typed, sent and answered in the meantime goes with it.
    fn moved(&mut self, old: SharedString, new: SharedString, cx: &mut Context<Self>) {
        if let Some(draft) = self.unsaved.remove(&old) {
            self.unsaved.insert(new.clone(), draft);
        }
        if let Some(answer) = self.answers.remove(&old) {
            self.answers.insert(new.clone(), answer);
        }
        if let Some(sending) = self.sending.remove(&old) {
            self.sending.insert(new.clone(), sending);
        }
        for (id, _) in self.waiting.iter_mut().filter(|(id, _)| *id == old) {
            *id = new.clone();
        }
        for tab in self.space_mut().tabs.iter_mut().filter(|tab| **tab == *old) {
            *tab = new.to_string();
        }
        if self.selected.as_ref() == Some(&old) {
            self.selected = Some(new.clone());
            self.space_mut().selected = Some(new.to_string());
            self.remember();
        }
        self.form.update(cx, |form, _| {
            if form.id.as_ref() == Some(&old) {
                form.id = Some(new.clone());
            }
        });
        self.moved.insert(old, new);
    }

    pub(super) fn new_request(
        &mut self,
        _: &NewRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_first = false;
        self.run(
            None,
            true,
            |opened| space::new_request(opened).map(Some),
            window,
            cx,
        );
    }

    // Folders

    pub(super) fn choose_folder(
        &mut self,
        _: &OpenFolder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask_folders(Self::accept, window, cx);
    }

    fn ask_folders(
        &mut self,
        done: fn(&mut Self, Vec<PathBuf>, &mut Window, &mut Context<Self>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let options = PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("Open".into()),
        };
        let chosen = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(folders))) = chosen.await {
                this.update_in(cx, |this, window, cx| done(this, folders, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    /// Takes any folder, and opens the project in it
    pub fn accept(&mut self, folders: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        // Projects are in YAML, so JSON can only be from another tool
        if let [file] = &folders[..]
            && file.is_file()
            && let Some(ending @ ("json" | "zip")) = file.extension().and_then(|it| it.to_str())
        {
            return match ending {
                "zip" => self.import_project(file.clone(), window, cx),
                _ => self.import(file.clone(), window, cx),
            };
        }
        let open =
            |this: &mut Self, projects: Vec<Found>, window: &mut Window, cx: &mut Context<Self>| {
                let open = |store: &Store, state: &mut State| {
                    let mut projects = projects.into_iter();
                    projects.try_for_each(|project| store.add(state, project))
                };
                this.go(open, window, cx);
            };
        self.look(folders, open, window, cx);
    }

    /// Shows folders in the project that is open. They stay where they are.
    pub(super) fn add_folders(
        &mut self,
        folders: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let add =
            |this: &mut Self, projects: Vec<Found>, window: &mut Window, cx: &mut Context<Self>| {
                let space = this.space_mut();
                for project in projects {
                    let others = project.others.into_iter();
                    let mut links: Vec<_> =
                        others.map(|folder| Link { folder, new: None }).collect();
                    // One without files is only needed when there is nothing else
                    if project.new.is_none() || links.is_empty() {
                        let (folder, new) = (project.folder, project.new);
                        links.push(Link { folder, new });
                    }
                    links.retain(|link| {
                        let mut known = space.projects.iter().map(|known| &known.folder);
                        link.folder != space.folder && !known.any(|known| *known == link.folder)
                    });
                    space.projects.extend(links);
                }
                this.is_first = false;
                this.remember();
                this.run(None, false, |_| Ok(None), window, cx);
            };
        self.look(folders, add, window, cx);
    }

    fn look(
        &mut self,
        folders: Vec<PathBuf>,
        done: impl FnOnce(&mut Self, Vec<Found>, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let look = cx.background_executor().spawn(async move {
            let folders = folders.into_iter().map(|path| match path.parent() {
                // A file of the project is as good as its folder
                Some(folder) if path.is_file() => folder.into(),
                _ => path,
            });
            folders
                .map(|folder| look_at(&folder))
                .collect::<Result<Vec<_>, _>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let found = look.await;
            this.update_in(cx, |this, window, cx| {
                let found = match found {
                    Ok(found) => found,
                    Err(problem) => {
                        this.problem = Some(problem.into());
                        return cx.notify();
                    }
                };
                for Found { folder, new, .. } in &found {
                    if let Some(name) = new {
                        // With the folder around it, which is enough to know where that is
                        let around = folder.parent().map(name_of).unwrap_or_default();
                        let place = join(&around, &name_of(folder));
                        window.push_notification(
                            format!("{name} is ready. Its requests are saved in {place}."),
                            cx,
                        );
                    }
                }
                done(this, found, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Takes a folder out of the project. Its files stay where they are.
    fn unlink(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_free(cx) {
            let key = key.to_string();
            // After everything that was typed in it is saved
            self.run(None, false, |_| Ok(None), window, cx);
            self.space_mut()
                .projects
                .retain(|link| link.folder.to_string_lossy() != key);
            self.remember();
            self.run(None, false, |_| Ok(None), window, cx);
        }
    }

    // Projects

    /// Changes the list of projects, and shows the one that is active then
    pub(super) fn go(
        &mut self,
        change: impl FnOnce(&Store, &mut State) -> Result<(), String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_free(cx) {
            return;
        }
        let mut state = self.state.clone();
        let changed = change(&self.store, &mut state);
        if let Err(problem) = changed.and_then(|()| self.store.settle(&mut state)) {
            self.problem = Some(problem.into());
            return cx.notify();
        }
        if state.spaces[state.active].folder == self.space().folder {
            self.state = state;
            self.remember();
            return self.run(None, false, |_| Ok(None), window, cx);
        }
        // Into the project that is still open
        self.save_now();
        let last = self.space().clone();
        self.state = state;
        let mut spaces = self.state.spaces.iter_mut();
        if let Some(space) = spaces.find(|space| space.folder == last.folder) {
            space.stuck = last.stuck;
        }
        self.enter(window, cx);
    }

    pub(super) fn switch_to(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let switch = |_: &Store, state: &mut State| {
            state.active = index;
            Ok(())
        };
        self.go(switch, window, cx);
    }

    pub(super) fn ask_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let create =
            |this: &mut Self, name: String, window: &mut Window, cx: &mut Context<Self>| {
                this.go(|store, state| store.create(state, &name), window, cx);
            };
        self.ask_name("New project", "", "Create", create, window, cx);
    }

    pub(super) fn ask_collection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let create =
            |this: &mut Self, name: String, window: &mut Window, cx: &mut Context<Self>| {
                this.is_first = false;
                let work =
                    move |opened: &Opened| space::new_collection(opened, &name).map(|()| None);
                this.run(None, false, work, window, cx);
            };
        self.ask_name("New collection", "", "Create", create, window, cx);
    }

    /// What can be added to the list
    pub(super) fn adder(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let main = cx.entity().downgrade();
        let can_grow = self.space().can_grow();
        Button::new("add")
            .size(CONTROL)
            .outline()
            .icon(IconName::Plus)
            .accessibility_label("Add")
            .dropdown_menu(move |menu, _, _| {
                let (request, collection, import) = (main.clone(), main.clone(), main.clone());
                menu.item(
                    row("New request")
                        .icon(Icons::Send)
                        .on_click(move |_, window, cx| {
                            request
                                .update(cx, |main, cx| main.new_request(&NewRequest, window, cx))
                                .ok();
                        }),
                )
                .item(
                    row("New collection")
                        .icon(Icons::FolderPlus)
                        .disabled(!can_grow)
                        .on_click(move |_, window, cx| {
                            collection
                                .update(cx, |main, cx| main.ask_collection(window, cx))
                                .ok();
                        }),
                )
                .item(
                    row("Import from Postman or OpenAPI")
                        .icon(Icons::Upload)
                        .on_click(move |_, window, cx| {
                            import
                                .update(cx, |main, cx| main.ask_import(&ImportFile, window, cx))
                                .ok();
                        }),
                )
            })
    }

    fn rename_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rename =
            |this: &mut Self, name: String, window: &mut Window, cx: &mut Context<Self>| {
                let space = this.space_mut();
                if space.is_new {
                    space.name = name.clone();
                }
                this.run(
                    None,
                    false,
                    move |opened| space::rename_project(opened, &name).map(|()| None),
                    window,
                    cx,
                );
            };
        let name = self.space().name.clone();
        self.ask_name("Rename project", &name, "Rename", rename, window, cx);
    }

    /// Takes the project out of the list. Its files stay where they are.
    pub(super) fn close_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let close = |_: &Store, state: &mut State| {
            state.spaces[state.active].is_closed = true;
            Ok(())
        };
        self.go(close, window, cx);
    }

    fn ask_trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.space().name.clone();
        let text = "Its collections, environments, history and unsaved requests go with it. The values of its secret variables are deleted.";
        self.confirm_trash(&name, text, Self::trash_project, window, cx);
    }

    pub(super) fn confirm_trash(
        &self,
        name: &str,
        text: &'static str,
        done: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (title, done) = (
            format!("Move “{name}” to the Trash?"),
            std::rc::Rc::new(done),
        );
        let main = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let (main, done) = (main.clone(), done.clone());
            dialog
                .title(title.clone())
                .w(px(420.))
                .child(text)
                .footer(buttons("Move to Trash", None))
                .on_ok(move |_, window, cx| {
                    main.update(cx, |main, cx| done(main, window, cx)).is_ok()
                })
        });
    }

    pub(super) fn trash_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.space().folder.clone();
        let secrets = self.secret_files("");
        let remove = |_: &Store, state: &mut State| {
            let space = state.spaces.remove(state.active);
            let folders = space.folders().into_iter();
            folders
                .filter(|folder| folder.exists())
                .try_for_each(|folder| trash(&folder))
        };
        self.go(remove, window, cx);
        if self.space().folder != folder {
            Self::forget(secrets, cx);
        }
    }

    pub(super) fn move_collection(
        &mut self,
        id: String,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_free(cx) {
            let other = self.state.spaces[index].clone();
            let (tell, copies) = mpsc::channel();
            let work = move |opened: &Opened| {
                tell.send(space::move_collection(opened, &id, &other)?).ok();
                Ok(None)
            };
            let then = move |cx: &mut App| {
                let copies = copies.try_recv().unwrap_or_default().into_iter();
                let copies: Vec<_> = copies
                    .map(|Copied { from, to, is_new }| vault::copy(&from, &to, is_new, cx))
                    .collect();
                cx.background_executor().spawn(async move {
                    let mut done = Ok(());
                    for copy in copies {
                        done = copy.await.and(done);
                    }
                    done
                })
            };
            self.jobs.push_back(Job {
                work: Box::new(work),
                moves: None,
                is_new: false,
                sends: None,
                then: Some(Box::new(then)),
            });
            self.save(window, cx);
        }
    }

    /// The name of the project, which opens the others
    pub(super) fn switcher(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (main, active) = (cx.entity().downgrade(), self.state.active);
        let space = self.space();
        let (name, folder, is_own) = (
            space.name.clone(),
            space.folder.clone(),
            self.store.has(space),
        );
        let spaces = self.state.spaces.iter().enumerate();
        let own = name.clone();
        let names: Vec<_> = spaces
            .filter(|(_, space)| !space.is_closed)
            .map(|(index, space)| (index, space.name.clone()))
            .collect();
        Button::new("project")
            .ghost()
            .max_w_full()
            .dropdown_caret(true)
            .accessibility_label(format!("Project {name}"))
            .child(div().font_semibold().truncate().child(name))
            .dropdown_menu(move |menu, _, _| {
                let item = |label: String, icon: Option<Icons>, act: Act| {
                    let main = main.clone();
                    let item = icon.map_or(row(label.clone()), |icon| row(label).icon(icon));
                    item.on_click(move |_, window, cx| {
                        main.update(cx, |main, cx| act(main, window, cx)).ok();
                    })
                };
                let menu = menu.min_w(px(240.)).max_w(px(340.));
                let menu = names.iter().fold(menu, |menu, (index, name)| {
                    let index = *index;
                    let switch: Act =
                        Box::new(move |main, window, cx| main.switch_to(index, window, cx));
                    menu.item(item(name.clone(), None, switch).checked(index == active))
                });
                let reveal = folder.clone();
                let remove = if is_own {
                    let label = format!("Delete {own}");
                    item(label, Some(Icons::Trash), Box::new(Self::ask_trash)).danger()
                } else {
                    let label = format!("Close {own}");
                    item(label, Some(Icons::X), Box::new(Self::close_project))
                };
                menu.separator()
                    .item(item(
                        "New project".into(),
                        Some(Icons::Plus),
                        Box::new(Self::ask_project),
                    ))
                    .item(item(
                        "Open a folder".into(),
                        Some(Icons::FolderOpen),
                        Box::new(|main, window, cx| main.choose_folder(&OpenFolder, window, cx)),
                    ))
                    .item(item(
                        "Import a project".into(),
                        Some(Icons::Upload),
                        Box::new(|main, window, cx| main.ask_import(&ImportFile, window, cx)),
                    ))
                    .item(item(
                        format!("Export {own}"),
                        Some(Icons::Download),
                        Box::new(Self::export_project),
                    ))
                    .separator()
                    .item(item(
                        format!("Rename {own}"),
                        Some(Icons::Pencil),
                        Box::new(Self::rename_project),
                    ))
                    .item(item(
                        "Add a folder to it".into(),
                        Some(Icons::FolderPlus),
                        Box::new(|main, window, cx| {
                            main.ask_folders(Self::add_folders, window, cx)
                        }),
                    ))
                    .item(
                        row("Show in Finder")
                            .icon(Icons::FolderSearch)
                            .disabled(!folder.exists())
                            .on_click(move |_, _, cx| cx.reveal_path(&reveal)),
                    )
                    .item(remove)
            })
    }

    /// Writes the project into a zip file, as the web app does it
    fn export_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // What was typed a moment ago belongs to it
        self.save(window, cx);
        let (space, name) = (self.space().clone(), self.space().name.clone());
        let downloads = std::env::home_dir().unwrap_or_default().join("Downloads");
        let file = format!("{}.zip", space::slug(&name));
        let chosen = cx.prompt_for_new_path(&downloads, Some(&file));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            let has_folders = !space.projects.is_empty();
            let write = cx.background_executor().spawn(async move {
                let (zip, left_out) = transfer::write(&space.open())?;
                std::fs::write(&path, zip)
                    .map_err(|error| format!("{}: {error}", path.display()))?;
                Ok::<_, String>(left_out)
            });
            let written = write.await;
            this.update_in(cx, |this, window, cx| {
                match written {
                    Ok(left_out) => {
                        let mut text = format!(
                            "{name} is exported, without the values of its secret variables. Passwords typed directly into a request are in it."
                        );
                        if left_out > 0 {
                            text += &format!(" Files that can't be read stayed out: {left_out}.");
                        }
                        if has_folders {
                            text += " The folders that you added to it stayed out too.";
                        }
                        window.push_notification(text, cx);
                    }
                    Err(problem) => {
                        this.problem = Some(format!("{name} can't be exported. {problem}").into())
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Makes a new project from a zip file
    pub(super) fn import_project(
        &mut self,
        file: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let read = cx.background_executor().spawn(async move {
            let name = name_of(&file);
            let read = || {
                let size = std::fs::metadata(&file).map_err(|error| error.to_string())?;
                if size.len() > crate::import::MOST_BYTES {
                    return Err("It is larger than 50 MB.".to_string());
                }
                transfer::read(&std::fs::read(&file).map_err(|error| error.to_string())?)
            };
            let name = name.trim_end_matches(".zip").to_string();
            read()
                .map(|files| (name.clone(), files))
                .map_err(|problem| format!("{name} can't be imported. {problem}"))
        });
        cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            this.update_in(cx, |this, window, cx| match read {
                Ok((name, files)) => {
                    let add = |store: &Store, state: &mut State| store.import(state, &name, &files);
                    this.go(add, window, cx);
                }
                Err(problem) => {
                    this.problem = Some(problem.into());
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    // Requests and collections

    /// Asks for a name and a collection, for a request that isn't saved yet. All others save themselves.
    pub(super) fn save_request(
        &mut self,
        _: &SaveRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(past) = self.past.clone() {
            if !window.has_active_dialog(cx) {
                self.save_past(*past, window, cx);
            }
            return;
        }
        self.save(window, cx);
        let Some(id) = self.selected.clone() else {
            return;
        };
        if !is_draft(&id) || self.stuck.contains_key(&id) || window.has_active_dialog(cx) {
            return;
        }
        let url = self.form.read(cx).draft.url().to_string();
        self.ask_save(Source::Draft(id), &url, window, cx);
    }

    /// Asks for a name and a collection
    pub(super) fn ask_save(
        &mut self,
        source: Source,
        url: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(opened) = self.opened.clone() else {
            return;
        };
        let name = if url.is_empty() {
            String::new()
        } else {
            short(url)
        };
        let places = opened.places();
        let can_grow = opened.root(HOME).is_some_and(|home| home.can_grow());
        let place = self
            .target
            .clone()
            .filter(|place| places.iter().any(|(id, _)| id == place));
        let place = place.or_else(|| Some(places.first()?.0.clone()));
        let form = cx.new(|cx| SaveForm {
            name: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Name")
                    .default_value(name)
            }),
            collection: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Name")
                    .default_value("My collection")
            }),
            places,
            place,
            can_grow,
        });
        let main = cx.entity().downgrade();
        let is_opening = Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if is_opening.replace(false) {
                let name = form.read(cx).name.clone();
                name.update(cx, |name, cx| {
                    name.focus(window, cx);
                    name.select_all(window, cx);
                });
            }
            let (form, main, source) = (form.clone(), main.clone(), source.clone());
            dialog
                .title("Save request")
                .w(px(420.))
                .child(form.clone())
                .footer(buttons("Save", None))
                .on_ok(move |_, window, cx| {
                    let SaveForm {
                        name,
                        collection,
                        place,
                        ..
                    } = form.read(cx);
                    let name = name.read(cx).value().trim().to_string();
                    let collection = collection.read(cx).value().trim().to_string();
                    if name.is_empty() || (place.is_none() && collection.is_empty()) {
                        return false;
                    }
                    let place = place.clone();
                    let source = source.clone();
                    main.update(cx, |main, cx| {
                        main.keep(source, name, place, collection, window, cx)
                    })
                    .is_ok()
                })
        });
    }

    fn keep(
        &mut self,
        source: Source,
        name: String,
        place: Option<String>,
        collection: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_first = false;
        self.target = place.clone();
        let target = place.map_or(Target::NewCollection(collection), Target::Place);
        match source {
            Source::Draft(id) => {
                let old = id.to_string();
                let work =
                    move |opened: &Opened| space::keep(opened, &old, &name, &target).map(Some);
                self.run(Some(id), false, work, window, cx);
            }
            Source::Text(text) => {
                let work = move |opened: &Opened| {
                    space::keep_text(opened, &text, &name, &target).map(Some)
                };
                self.run(None, false, work, window, cx);
            }
        }
    }

    fn ask_name(
        &mut self,
        title: &'static str,
        value: &str,
        action: &'static str,
        done: impl Fn(&mut Self, String, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Name")
                .default_value(value.to_string())
        });
        let (main, done) = (cx.entity().downgrade(), std::rc::Rc::new(done));
        let is_opening = Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if is_opening.replace(false) {
                input.update(cx, |input, cx| {
                    input.focus(window, cx);
                    input.select_all(window, cx);
                });
            }
            let (name, main, done) = (input.clone(), main.clone(), done.clone());
            dialog
                .title(title)
                .w(px(420.))
                .child(Input::new(&input).min_h(CONTROL).aria_label("Name"))
                .footer(buttons(action, None))
                .on_ok(move |_, window, cx| {
                    let name = name.read(cx).value().trim().to_string();
                    !name.is_empty()
                        && main
                            .update(cx, |main, cx| done(main, name, window, cx))
                            .is_ok()
                })
        });
    }

    fn ask_rename(&mut self, id: String, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let rename =
            move |this: &mut Self, name: String, window: &mut Window, cx: &mut Context<Self>| {
                let id = id.clone();
                this.run(
                    None,
                    false,
                    move |opened| space::rename(opened, &id, &name).map(|()| None),
                    window,
                    cx,
                );
            };
        self.ask_name("Rename", name, "Rename", rename, window, cx);
    }

    /// Everything but the secret values of a collection can come back from the Trash
    pub(super) fn ask_delete(
        &mut self,
        id: String,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !id.ends_with(':') {
            return self.delete(id, window, cx);
        }
        let text = "Its requests, suites and environments go with it. The values of its secret variables are deleted.";
        let delete = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            this.delete(id.clone(), window, cx)
        };
        self.confirm_trash(name, text, delete, window, cx);
    }

    pub(super) fn delete(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        // What was typed in it goes with it. A collection starts the ids of everything in it.
        let is_in = |other: &SharedString| {
            *other == *id
                || (id.ends_with(':') && other.starts_with(&id))
                || other.starts_with(&format!("{id}/"))
        };
        self.unsaved.retain(|other, _| !is_in(other));
        self.stuck.retain(|other, _| !is_in(other));
        let collection = id.strip_prefix("home|").and_then(|id| id.strip_suffix(':'));
        let secrets = collection.map(|path| self.secret_files(&format!("{path}/")));
        let then = move |cx: &mut App| {
            Self::forget(secrets.unwrap_or_default(), cx);
            Task::ready(Ok(()))
        };
        self.jobs.push_back(Job {
            work: Box::new(move |opened| space::remove(opened, &id, &trash).map(|()| None)),
            moves: None,
            is_new: false,
            sends: None,
            then: Some(Box::new(then)),
        });
        self.save(window, cx);
    }

    fn ask_folder(&mut self, place: String, window: &mut Window, cx: &mut Context<Self>) {
        let create =
            move |this: &mut Self, name: String, window: &mut Window, cx: &mut Context<Self>| {
                let place = place.clone();
                let work =
                    move |opened: &Opened| space::new_folder(opened, &place, &name).map(|()| None);
                this.run(None, false, work, window, cx);
            };
        self.ask_name("New folder", "", "Create", create, window, cx);
    }

    /// Opens what a collection or folder gives to its requests
    pub(super) fn open_settings(
        &mut self,
        id: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let work = move |opened: &Opened| space::settings(opened, &id, &name).map(Some);
        self.run(None, false, work, window, cx);
    }

    pub(super) fn copy_curl(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(opened) = &self.opened else { return };
        let edited = self.unsaved.get(id).cloned();
        let Some(draft) = edited.or_else(|| opened.draft(id)) else {
            return;
        };
        if draft.body == Body::Other {
            self.problem = Some("The body of this request can't be written as cURL yet.".into());
            return cx.notify();
        }
        let (headers, auth) = opened.around(id);
        let is_oauth = |auth: &serde_json::Value| auth["type"] == "oauth2";
        let has_oauth = is_oauth(&draft.auth)
            || (draft.auth == "inherit" && auth.as_ref().is_some_and(is_oauth));
        let command = crate::curl::write(&draft, &headers, auth.as_ref());
        cx.write_to_clipboard(ClipboardItem::new_string(command));
        let text = if has_oauth {
            "Copied as cURL, without the OAuth 2.0 login."
        } else {
            "Copied as cURL."
        };
        window.push_notification(text, cx);
    }

    /// The menu of a row in the sidebar
    pub(super) fn row_menu(
        main: &WeakEntity<Self>,
        id: &str,
        name: &str,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let Some(view) = main.upgrade() else {
            return menu;
        };
        let view = view.read(cx);
        let Some(opened) = &view.opened else {
            return menu;
        };
        let found = opened.find(id);
        let is_found = found.is_some();
        let key = id.split('|').next().unwrap_or_default().to_string();
        let item = |label: &'static str, act: Act| {
            let main = main.clone();
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                main.update(cx, |main, cx| act(main, window, cx)).ok();
            })
        };
        let is_request = view.methods.contains_key(id);
        // The projects that a collection can move into
        let spaces = view.state.spaces.iter().enumerate();
        let others = spaces.filter(|(index, space)| {
            *index != view.state.active && !space.is_closed && space.can_grow()
        });
        let others: Vec<_> = others
            .map(|(index, space)| (index, space.name.clone()))
            .collect();
        // The folders that a request can move into
        let around = id
            .rsplit_once(['/', ':'])
            .map(|(around, _)| &id[..around.len()]);
        let places = opened
            .places()
            .into_iter()
            .filter(|(place, _)| Some(place.strip_suffix(':').unwrap_or(place)) != around);
        let places: Vec<_> = places.filter(|_| is_request && !is_draft(id)).collect();
        let is_collection = id.ends_with(':');
        let is_folder = !is_request && !is_collection;
        let is_linked = key != HOME && !is_draft(id);
        let path =
            found.map(|(root, collection, path)| root.folder.join(&collection.path).join(path));
        let path = path
            .or_else(|| is_linked.then(|| PathBuf::from(&key)))
            .filter(|path| path.exists());
        let mut menu = menu;
        if !is_request {
            let place = id.to_string();
            menu = menu.item(item(
                "New Request Here",
                Box::new(move |main, window, cx| {
                    main.target = Some(place.clone());
                    main.new_request(&NewRequest, window, cx);
                }),
            ));
            if is_found {
                let (run, suites) = (id.to_string(), id.to_string());
                menu = menu.item(item(
                    "Run…",
                    Box::new(move |main, window, cx| match run.ends_with(':') {
                        true => main.open_run(&run, SETUP, window, cx),
                        false => main.open_run_of_folder(&run, window, cx),
                    }),
                ));
                if is_collection {
                    menu = menu.item(item(
                        "Suites",
                        Box::new(move |main, window, cx| main.open_suites(&suites, window, cx)),
                    ));
                }
                let place = id.to_string();
                let (settings, name) = (id.to_string(), name.to_string());
                menu = menu
                    .item(item(
                        "New Folder…",
                        Box::new(move |main, window, cx| {
                            main.ask_folder(place.clone(), window, cx)
                        }),
                    ))
                    .item(item(
                        "Settings",
                        Box::new(move |main, window, cx| {
                            main.open_settings(settings.clone(), name.clone(), window, cx)
                        }),
                    ));
            }
        }
        if path.as_ref().is_some_and(|path| {
            is_folder || path.is_file() || path.join("opencollection.yml").is_file()
        }) {
            let (id, name) = (id.to_string(), name.to_string());
            menu = menu.item(item(
                "Rename…",
                Box::new(move |main, window, cx| main.ask_rename(id.clone(), &name, window, cx)),
            ));
        }
        if is_request {
            let (copied, command) = (id.to_string(), id.to_string());
            menu = menu
                .item(item(
                    "Duplicate",
                    Box::new(move |main, window, cx| {
                        let id = copied.clone();
                        let work = move |opened: &Opened| space::duplicate(opened, &id).map(Some);
                        main.run(None, false, work, window, cx)
                    }),
                ))
                .item(item(
                    "Copy as cURL",
                    Box::new(move |main, window, cx| main.copy_curl(&command, window, cx)),
                ));
        }
        if !places.is_empty() {
            let (main, id) = (main.clone(), id.to_string());
            menu = menu.submenu("Move to", window, cx, move |menu, _, _| {
                let menu = menu.scrollable(true).max_h(px(320.));
                places.iter().fold(menu, |menu, (place, name)| {
                    let (main, id, place) = (main.clone(), id.clone(), place.clone());
                    let item = PopupMenuItem::new(name.clone());
                    menu.item(item.on_click(move |_, window, cx| {
                        let (id, place) = (id.clone(), place.clone());
                        main.update(cx, |main, cx| {
                            let moves = Some(id.clone().into());
                            let work = move |opened: &Opened| {
                                space::move_request(opened, &id, &place).map(Some)
                            };
                            main.run(moves, false, work, window, cx)
                        })
                        .ok();
                    }))
                })
            });
        }
        if let Some(path) = path.filter(|_| !is_draft(id)) {
            menu = menu.item(
                PopupMenuItem::new("Show in Finder")
                    .on_click(move |_, _, cx| cx.reveal_path(&path)),
            );
        }
        // A project that is nothing but this collection has it without a path
        let can_move = is_collection && !is_linked && !id.ends_with("|:");
        if can_move && !others.is_empty() {
            let (main, id) = (main.clone(), id.to_string());
            menu = menu.submenu("Move to Project", window, cx, move |menu, _, _| {
                others.iter().fold(menu, |menu, (index, name)| {
                    let (main, id, index) = (main.clone(), id.clone(), *index);
                    menu.item(
                        PopupMenuItem::new(name.clone()).on_click(move |_, window, cx| {
                            main.update(cx, |main, cx| {
                                main.move_collection(id.clone(), index, window, cx)
                            })
                            .ok();
                        }),
                    )
                })
            });
        }
        if is_collection && is_linked {
            menu = menu.separator().item(item(
                "Remove from Project",
                Box::new(move |main, window, cx| main.unlink(&key, window, cx)),
            ));
        } else if is_request || is_folder || can_move {
            let (id, name) = (id.to_string(), name.to_string());
            let label = if is_collection {
                "Move to Trash…"
            } else {
                "Move to Trash"
            };
            menu = menu.separator().item(item(
                label,
                Box::new(move |main, window, cx| main.ask_delete(id.clone(), &name, window, cx)),
            ));
        }
        menu
    }
}

fn first(nodes: &[Node]) -> Option<SharedString> {
    nodes.iter().find_map(|node| match &node.kind {
        Kind::Folder(inside) => first(inside),
        _ => Some(node.id.clone().into()),
    })
}

/// `other` is something else that can be done, away from the two usual answers
pub fn buttons(action: &'static str, other: Option<Button>) -> DialogFooter {
    DialogFooter::new()
        .children(other)
        .child(DialogClose::new().trigger(|button| button.h(CONTROL).outline().label("Cancel")))
        .child(DialogAction::new().child(Button::new("ok").h(CONTROL).primary().label(action)))
}

struct SaveForm {
    name: Entity<InputState>,
    /// The name of a new collection
    collection: Entity<InputState>,
    places: Vec<(String, String)>,
    /// Without one, a new collection is made
    place: Option<String>,
    /// Whether the project can have another collection
    can_grow: bool,
}

impl Render for SaveForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        const NEW: &str = "New collection";
        let form = cx.entity().downgrade();
        let current = self.place.clone();
        let label = self
            .places
            .iter()
            .find(|(id, _)| Some(id) == current.as_ref())
            .map(|(_, name)| name.clone());
        let places = self.places.clone();
        let new = self.can_grow.then(|| (None, NEW.to_string()));
        let place = Button::new("place")
            .h(CONTROL)
            .outline()
            .dropdown_caret(true)
            .label(label.unwrap_or_else(|| NEW.into()))
            .dropdown_menu(move |menu, _, _| {
                let choices = places
                    .iter()
                    .map(|(id, name)| (Some(id.clone()), name.clone()));
                choices.chain(new.clone()).fold(
                    menu.scrollable(true).max_h(px(320.)),
                    |menu, (id, name)| {
                        let form = form.clone();
                        menu.item(crate::menu::row(name).checked(id == current).on_click(
                            move |_, _, cx| {
                                form.update(cx, |form, cx| {
                                    form.place = id.clone();
                                    cx.notify();
                                })
                                .ok();
                            },
                        ))
                    },
                )
            });
        let label = |text: &'static str, cx: &App| {
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(text)
        };
        v_flex()
            .gap_2()
            .child(label("Name", cx))
            .child(
                Input::new(&self.name)
                    .min_h(CONTROL)
                    .aria_label("Name of the request"),
            )
            .child(div().h_1())
            .child(label("Collection", cx))
            .child(place)
            .children(self.place.is_none().then(|| {
                Input::new(&self.collection)
                    .min_h(CONTROL)
                    .aria_label("Name of the collection")
            }))
    }
}
