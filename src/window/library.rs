//! Workspaces, folders, and what can be done with the requests in them

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::button::*;
use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _, StyledExt as _, WindowExt as _, v_flex,
};
use gpui_kit::*;
use pingpong_core::request_paths;

use super::{Main, NewRequest, OpenFolder, SaveRequest};
use crate::project::{HOME, Opened, Root, Session, is_draft, join, name_of, short};
use crate::space::{self, Choice, Link, Space, Target, look_at};

type Act = Box<dyn Fn(&mut Main, &mut Window, &mut Context<Main>)>;
type Work = Box<dyn FnOnce(&Opened) -> Result<Option<String>, String> + std::marker::Send>;

/// Something that changes files. It runs between two saves, so it always knows what is in them. It returns the
/// request to show afterwards.
pub struct Job {
    work: Work,
    /// The request that gets another id by it
    moves: Option<SharedString>,
    is_new: bool,
}

/// How a request or a collection gets into the Trash. Tests don't fill the real one.
fn trash(path: &std::path::Path) -> Result<(), String> {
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
    pub(super) fn remember(&self) {
        self.store.save(&self.state).ok();
    }

    /// Shows the active workspace, with what was open in it
    pub(super) fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_now();
        let session = match Session::new() {
            Ok(session) => Arc::new(session),
            Err(problem) => {
                self.problem = Some(problem.into());
                return cx.notify();
            }
        };
        // Nothing of the workspace before may be sent to the servers of this one
        self.session = Some(session.clone());
        self.opened = None;
        self.answers.clear();
        self.sending.clear();
        self.waiting.clear();
        self.jobs.clear();
        self.moved.clear();
        self.closed.clear();
        self.nodes.clear();
        self.selected = None;
        self.target = None;
        self.is_working = false;
        self.version += 1;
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
                let last = this.space().selected.clone().map(SharedString::from);
                match last.filter(|id| this.methods.contains_key(id)) {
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

    /// Edits that are stuck belong to files of this workspace
    fn is_free(&mut self, cx: &mut Context<Self>) -> bool {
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
            },
        ) = (self.space().clone(), job);
        let done = cx
            .background_executor()
            .spawn(async move { (work(&opened), space.open()) });
        cx.spawn_in(window, async move |this, cx| {
            let (done, opened) = done.await;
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
                    Ok(Some(id)) => this.select(id.into(), window, cx),
                    // Something to type in is always there
                    Ok(None) if this.selected.is_none() => {
                        this.jobs.push_back(Job {
                            work: Box::new(|opened| space::new_request(opened).map(Some)),
                            moves: None,
                            is_new: false,
                        });
                    }
                    Ok(None) => {}
                    Err(problem) => this.problem = Some(problem.into()),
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
        if self.sending.remove(&old) {
            self.sending.insert(new.clone());
        }
        for (id, _) in self.waiting.iter_mut().filter(|(id, _)| *id == old) {
            *id = new.clone();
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
        let options = PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("Open".into()),
        };
        let chosen = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(folders))) = chosen.await {
                this.update_in(cx, |this, window, cx| this.accept(folders, window, cx))
                    .ok();
            }
        })
        .detach();
    }

    /// Takes any folder: a workspace opens, and a project shows up beside the collections
    pub fn accept(&mut self, folders: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let look = cx.background_executor().spawn(async move {
            let folders = folders.into_iter().map(|path| match path.parent() {
                // A file of the project is as good as its folder
                Some(folder) if path.is_file() => folder.into(),
                _ => path,
            });
            folders.map(|folder| look_at(&folder)).collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let choices = look.await;
            this.update_in(cx, |this, window, cx| {
                for choice in choices {
                    match choice {
                        Ok(Choice::Workspace(folder)) => this.open_workspace(folder, window, cx),
                        Ok(Choice::Projects(folders)) => {
                            let links =
                                folders.into_iter().map(|folder| Link { folder, new: None });
                            this.link(links.collect(), window, cx);
                        }
                        Ok(Choice::New(link)) => this.link(vec![link], window, cx),
                        Err(problem) => this.problem = Some(problem.into()),
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn open_workspace(&mut self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_free(cx) {
            match self.store.add(&mut self.state, folder) {
                Ok(()) => self.enter(window, cx),
                Err(problem) => self.problem = Some(problem.into()),
            }
        }
    }

    fn link(&mut self, links: Vec<Link>, window: &mut Window, cx: &mut Context<Self>) {
        for link in &links {
            if let Some(name) = &link.new {
                // With the folder around it, which is enough to know where that is
                let around = link.folder.parent().map(name_of).unwrap_or_default();
                let place = join(&around, &name_of(&link.folder));
                window.push_notification(
                    format!("{name} is ready. Its requests are saved in {place}."),
                    cx,
                );
            }
            let projects = &mut self.space_mut().projects;
            if !projects.iter().any(|known| known.folder == link.folder) {
                projects.push(link.clone());
            }
        }
        self.is_first = false;
        self.remember();
        let Some(folder) = links.first().map(|link| link.folder.clone()) else {
            return;
        };
        let key = folder.to_string_lossy().into_owned();
        self.target = Some(format!("{key}|:"));
        // Shows its first request, if there is one already
        let first = move |_: &Opened| {
            let root = Root::read(&key, &folder);
            let paths = root
                .collections
                .first()
                .map(|collection| request_paths(&collection.project));
            Ok(paths.and_then(|paths| Some(format!("{key}|:{}", paths.first()?))))
        };
        self.run(None, false, first, window, cx);
    }

    /// Takes a project out of the sidebar. Its files stay where they are.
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

    // Workspaces

    pub(super) fn switch_to(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index != self.state.active && self.is_free(cx) {
            // Everything is saved into the workspace that is open until then
            self.save_now();
            self.state.active = index;
            self.enter(window, cx);
        }
    }

    pub(super) fn ask_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let create =
            |this: &mut Self, name: String, window: &mut Window, cx: &mut Context<Self>| {
                if this.is_free(cx) {
                    this.save_now();
                    match this.store.create(&mut this.state, &name) {
                        Ok(()) => this.enter(window, cx),
                        Err(problem) => this.problem = Some(problem.into()),
                    }
                }
            };
        self.ask_name("New workspace", "", "Create", create, window, cx);
    }

    /// The name of the workspace, which opens the others
    pub(super) fn switcher(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (main, active) = (cx.entity().downgrade(), self.state.active);
        let names: Vec<_> = self
            .state
            .spaces
            .iter()
            .map(|space| space.name.clone())
            .collect();
        let name = names[active].clone();
        Button::new("workspace")
            .ghost()
            .dropdown_caret(true)
            .accessibility_label(format!("Workspace {name}"))
            .child(div().font_semibold().truncate().child(name))
            .dropdown_menu(move |menu, _, _| {
                let menu = names.iter().enumerate().fold(menu, |menu, (index, name)| {
                    let main = main.clone();
                    let item = PopupMenuItem::new(name.clone()).checked(index == active);
                    menu.item(item.on_click(move |_, window, cx| {
                        main.update(cx, |main, cx| main.switch_to(index, window, cx))
                            .ok();
                    }))
                });
                let (create, open) = (main.clone(), main.clone());
                menu.separator()
                    .item(
                        PopupMenuItem::new("New Workspace…").on_click(move |_, window, cx| {
                            create
                                .update(cx, |main, cx| main.ask_workspace(window, cx))
                                .ok();
                        }),
                    )
                    .item(
                        PopupMenuItem::new("Open Folder…").on_click(move |_, window, cx| {
                            open.update(cx, |main, cx| main.choose_folder(&OpenFolder, window, cx))
                                .ok();
                        }),
                    )
            })
    }

    // Requests and collections

    /// Asks for a name and a collection, for a request that isn't saved yet. All others save themselves.
    pub(super) fn save_request(
        &mut self,
        _: &SaveRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save(window, cx);
        let (Some(opened), Some(id)) = (self.opened.clone(), self.selected.clone()) else {
            return;
        };
        if !is_draft(&id) || self.stuck.contains_key(&id) || window.has_active_dialog(cx) {
            return;
        }
        let url = self.form.read(cx).draft.url().to_string();
        let name = if url.is_empty() {
            String::new()
        } else {
            short(&url)
        };
        let places = opened.places();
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
            let (form, main, id) = (form.clone(), main.clone(), id.clone());
            dialog
                .title("Save request")
                .w(px(420.))
                .child(form.clone())
                .footer(buttons("Save"))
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
                    let id = id.clone();
                    main.update(cx, |main, cx| {
                        main.keep(id, name, place, collection, window, cx)
                    })
                    .is_ok()
                })
        });
    }

    pub(super) fn keep(
        &mut self,
        id: SharedString,
        name: String,
        place: Option<String>,
        collection: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_first = false;
        self.target = place.clone();
        let target = place.map_or(Target::NewCollection(collection), Target::Place);
        let old = id.to_string();
        self.run(
            Some(id),
            false,
            move |opened| space::keep(opened, &old, &name, &target).map(Some),
            window,
            cx,
        );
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
                .child(Input::new(&input).aria_label("Name"))
                .footer(buttons(action))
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

    pub(super) fn delete(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        // What was typed in it goes with it. A collection starts the ids of everything in it.
        let is_in =
            |other: &SharedString| *other == *id || (id.ends_with(':') && other.starts_with(&id));
        self.unsaved.retain(|other, _| !is_in(other));
        self.stuck.retain(|other, _| !is_in(other));
        self.run(
            None,
            false,
            move |opened| space::remove(opened, &id, &trash).map(|()| None),
            window,
            cx,
        );
    }

    /// The menu of a row in the sidebar
    pub(super) fn row_menu(
        main: &WeakEntity<Self>,
        id: &str,
        name: &str,
        menu: PopupMenu,
        cx: &App,
    ) -> PopupMenu {
        let Some(view) = main.upgrade() else {
            return menu;
        };
        let view = view.read(cx);
        let Some(opened) = &view.opened else {
            return menu;
        };
        let found = opened.find(id);
        let key = id.split('|').next().unwrap_or_default().to_string();
        let item = |label: &'static str, act: Act| {
            let main = main.clone();
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                main.update(cx, |main, cx| act(main, window, cx)).ok();
            })
        };
        let is_request = view.methods.contains_key(id);
        let is_collection = id.ends_with(':');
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
        }
        if is_draft(id) {
            menu = menu.item(item(
                "Save…",
                Box::new(|main, window, cx| main.save_request(&SaveRequest, window, cx)),
            ));
        } else if (is_request || is_collection)
            && path
                .as_ref()
                .is_some_and(|path| path.is_file() || path.join("opencollection.yml").is_file())
        {
            let (id, name) = (id.to_string(), name.to_string());
            menu = menu.item(item(
                "Rename…",
                Box::new(move |main, window, cx| main.ask_rename(id.clone(), &name, window, cx)),
            ));
        }
        if let Some(path) = path.filter(|_| !is_draft(id)) {
            menu = menu.item(
                PopupMenuItem::new("Show in Finder")
                    .on_click(move |_, _, cx| cx.reveal_path(&path)),
            );
        }
        if is_collection && is_linked {
            menu = menu.separator().item(item(
                "Remove from the Sidebar",
                Box::new(move |main, window, cx| main.unlink(&key, window, cx)),
            ));
        } else if is_request || is_collection {
            let id = id.to_string();
            menu = menu.separator().item(item(
                "Move to Trash",
                Box::new(move |main, window, cx| main.delete(id.clone(), window, cx)),
            ));
        }
        menu
    }
}

fn buttons(action: &'static str) -> DialogFooter {
    DialogFooter::new()
        .child(DialogClose::new().trigger(|button| button.outline().label("Cancel")))
        .child(DialogAction::new().child(Button::new("ok").primary().label(action)))
}

struct SaveForm {
    name: Entity<InputState>,
    /// The name of a new collection
    collection: Entity<InputState>,
    places: Vec<(String, String)>,
    /// Without one, a new collection is made
    place: Option<String>,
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
        let place = Button::new("place")
            .outline()
            .dropdown_caret(true)
            .label(label.unwrap_or_else(|| NEW.into()))
            .dropdown_menu(move |menu, _, _| {
                let choices = places
                    .iter()
                    .map(|(id, name)| (Some(id.clone()), name.clone()));
                choices.chain([(None, NEW.to_string())]).fold(
                    menu.scrollable(true).max_h(px(320.)),
                    |menu, (id, name)| {
                        let form = form.clone();
                        menu.item(PopupMenuItem::new(name).checked(id == current).on_click(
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
            .child(Input::new(&self.name).aria_label("Name of the request"))
            .child(div().h_1())
            .child(label("Collection", cx))
            .child(place)
            .children(
                self.place
                    .is_none()
                    .then(|| Input::new(&self.collection).aria_label("Name of the collection")),
            )
    }
}

pub fn plus(id: &'static str) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .icon(IconName::Plus)
        .accessibility_label("New request")
}
