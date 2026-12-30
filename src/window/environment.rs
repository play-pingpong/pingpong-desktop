//! The environments of a project: choosing, editing, and the values of their secret variables

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::assets::IconName as Icons;
use gpui_kit::component::button::*;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Selectable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::*;
use serde_json::Value;

use super::library::{buttons, trash};
use super::{EditEnvironments, Main, message};
use crate::draft::{Entry, is_on, is_secret, new_entry, switch, text};
use crate::form::CONTROL;
use crate::menu::{dot, row};
use crate::project::{HOME, Opened, is_draft};
use crate::space::{Environment, name_of_environment};
use crate::system::keys;
use crate::system::{COMPUTER, TRASH, VAULT};
use crate::vault::{self, Secrets};

const NONE: &str = "No environment";

impl Main {
    pub(super) fn environment_picker(
        &self,
        opened: &Opened,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = self.selected.as_deref().unwrap_or_default();
        let names = opened.environments(id);
        let current = self.environment();
        let main = cx.entity().downgrade();
        Button::new("environment")
            .h(CONTROL)
            .ghost()
            .child(dot(current.is_some(), cx))
            .child(
                div()
                    .max_w(px(160.))
                    .truncate()
                    .child(current.clone().unwrap_or_else(|| NONE.into())),
            )
            .accessibility_label(format!(
                "Environment {}",
                current.as_deref().unwrap_or("none")
            ))
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                let choices = [None].into_iter().chain(names.iter().cloned().map(Some));
                let menu = menu.min_w(px(280.)).max_w(px(340.));
                let menu = choices.fold(menu, |menu, choice| {
                    let label = choice.clone().unwrap_or_else(|| NONE.into());
                    let (main, is_current) = (main.clone(), choice == current);
                    let item = row(label).dot(is_current && choice.is_some());
                    menu.item(item.checked(is_current).on_click(move |_, _, cx| {
                        main.update(cx, |main, cx| main.choose_environment(choice.clone(), cx))
                            .ok();
                    }))
                });
                let main = main.clone();
                let edit = row("Edit environments")
                    .icon(Icons::Layers)
                    .keys(keys!("e"));
                menu.separator().item(edit.on_click(move |_, window, cx| {
                    main.update(cx, |main, cx| {
                        main.edit_environments(&EditEnvironments, window, cx)
                    })
                    .ok();
                }))
            })
    }

    /// All environments that the open request can use, to choose one to edit
    pub(super) fn edit_environments(
        &mut self,
        _: &EditEnvironments,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(opened) = self.opened.clone() else {
            return;
        };
        if window.has_active_dialog(cx) {
            return;
        }
        let names = opened.environments(self.selected.as_deref().unwrap_or_default());
        let edits = self.edits(&opened, &names);
        let (current, new) = (self.environment(), self.new_environment());
        let main = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let quiet = cx.theme().muted_foreground;
            let open = |environment: &Environment| {
                let (main, environment) = (main.clone(), environment.clone());
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    // First, because the next one is a dialog too
                    window.close_dialog(cx);
                    main.update(cx, |main, cx| {
                        main.edit_environment(environment.clone(), window, cx)
                    })
                    .ok();
                }
            };
            let rows = edits.iter().enumerate();
            let rows = rows.map(|(index, (name, place, environment))| {
                let is_current = current.as_ref() == Some(name);
                Button::new(("environment", index))
                    .ghost()
                    .w_full()
                    .h(CONTROL)
                    .px_2()
                    .accessibility_label(format!("Edit {name}"))
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .child(dot(is_current, cx))
                            .child(div().min_w_0().truncate().child(name.clone()))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(quiet)
                                    .children(place.as_ref().map(|place| format!("of {place}"))),
                            )
                            .child(Icon::new(Icons::Pencil)),
                    )
                    .on_click(open(environment))
            });
            let empty = "There are no environments yet. One holds the values that change between servers, such as an address or a token.";
            dialog.title("Environments").w(px(420.)).child(
                v_flex()
                    .gap_3()
                    .children(edits.is_empty().then(|| div().text_color(quiet).child(empty)))
                    .child(
                        v_flex()
                            .id("environments")
                            .max_h(px(320.))
                            .overflow_y_scroll()
                            .children(rows.collect::<Vec<_>>()),
                    )
                    .child(
                        h_flex().child(
                            Button::new("new-environment")
                                .h(CONTROL)
                                .outline()
                                .icon(IconName::Plus)
                                .label("New environment")
                                .on_click(open(&new)),
                        ),
                    ),
            )
        });
    }

    /// The files of these environments: the name, and the collection if it isn't of the whole project
    fn edits(
        &self,
        opened: &Opened,
        names: &[String],
    ) -> Vec<(String, Option<String>, Environment)> {
        let id = self.selected.as_deref().unwrap_or_default();
        // One of the collection and one of the project can have the same name, and both are in use then
        let files = names.iter().flat_map(|name| {
            opened
                .environment_files(id, name)
                .into_iter()
                .rev()
                .map(move |(root, path)| {
                    let around = path.split("/environments/").next().filter(|it| *it != path);
                    let around = around.and_then(|around| {
                        root.collections
                            .iter()
                            .find(|collection| collection.path == around)
                    });
                    let text = root.files.get(&path).cloned().unwrap_or_default();
                    (
                        name.clone(),
                        around.map(|collection| collection.name.clone()),
                        Environment {
                            root: root.key.clone(),
                            file: Some((path, text)),
                        },
                    )
                })
        });
        files.collect()
    }

    /// At the bottom of the list, for all environments and not only the one in use
    pub(super) fn environments_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        div()
            .flex_none()
            .p_1()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("environments")
                    .ghost()
                    .w_full()
                    .accessibility_label("Environments")
                    .child(
                        h_flex()
                            .w_full()
                            .gap_2()
                            .child(Icon::new(Icons::Layers))
                            .child(div().flex_1().child("Environments"))
                            .child(IconName::ChevronRight),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.edit_environments(&EditEnvironments, window, cx)
                    })),
            )
    }

    /// Where a new environment goes: into the project, or into the added folder of the selected request
    pub(super) fn new_environment(&self) -> Environment {
        let id = self.selected.as_deref().filter(|id| !is_draft(id));
        let root = id.and_then(|id| id.split('|').next()).unwrap_or(HOME);
        Environment {
            root: root.into(),
            file: None,
        }
    }

    pub(super) fn choose_environment(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        self.space_mut().environment = name;
        self.remember();
        cx.notify();
    }

    /// The secret values that a request can use. Those of its collection win, as all of its values do.
    pub(super) fn secrets(
        &self,
        id: &str,
        environment: Option<&str>,
        cx: &App,
    ) -> Task<Result<Secrets, String>> {
        let files = self.opened.iter().zip(environment);
        let files = files.flat_map(|(opened, name)| opened.environment_files(id, name));
        let files = files.filter(|(root, path)| root.files[path].contains("secret"));
        let read: Vec<_> = files
            .map(|(root, path)| vault::read(&root.folder.join(path), cx))
            .collect();
        cx.background_executor().spawn(async move {
            let mut secrets = Secrets::new();
            for read in read.into_iter().rev() {
                secrets.extend(read.await?);
            }
            Ok(secrets)
        })
    }

    /// The environments with secret variables in a part of the project
    pub(super) fn secret_files(&self, part: &str) -> Vec<PathBuf> {
        let home = self.opened.as_ref().and_then(|opened| opened.root(HOME));
        let files = home.into_iter().flat_map(|home| {
            let files = home.files.iter().filter(|(path, text)| {
                path.starts_with(part) && path.contains("environments/") && text.contains("secret")
            });
            files.map(|(path, _)| home.folder.join(path))
        });
        files.collect()
    }

    /// A new environment at the same place must not get the values of one that is gone
    pub(super) fn forget(files: Vec<PathBuf>, cx: &mut Context<Self>) {
        for file in files {
            vault::write(&file, &Secrets::new(), cx).detach();
        }
    }

    pub(super) fn edit_environment(
        &mut self,
        environment: Environment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(opened) = self.opened.clone() else {
            return;
        };
        let file = environment
            .file
            .as_ref()
            .zip(opened.root(&environment.root));
        let file = file.filter(|((_, text), _)| text.contains("secret"));
        let secrets = match file {
            Some(((path, _), root)) => vault::read(&root.folder.join(path), cx),
            None => Task::ready(Ok(Secrets::new())),
        };
        cx.spawn_in(window, async move |this, cx| {
            let secrets = secrets.await;
            this.update_in(cx, |this, window, cx| match secrets {
                Ok(secrets) => this.open_environment(environment, &secrets, window, cx),
                // Without them, saving would delete them
                Err(problem) => {
                    this.problem = Some(problem.into());
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn open_environment(
        &mut self,
        environment: Environment,
        secrets: &Secrets,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            return;
        }
        let old = environment.file.clone();
        let title = if old.is_some() {
            "Edit environment"
        } else {
            "New environment"
        };
        let form = cx.new(|cx| EnvironmentForm::new(environment, secrets, window, cx));
        let main = cx.entity().downgrade();
        let is_opening = Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if is_opening.replace(false) {
                form.update(cx, |form, cx| {
                    form.name.update(cx, |name, cx| name.focus(window, cx))
                });
            }
            let (saved, save) = (form.clone(), main.clone());
            let remove = old.clone().map(|(path, _)| {
                let (main, form) = (main.clone(), form.clone());
                Button::new("trash")
                    .h(CONTROL)
                    .ghost()
                    .label(format!("Move to {TRASH}…"))
                    .on_click(move |_, window, cx| {
                        let environment = form.read(cx).old.clone();
                        let name = name_of_environment(&path).to_string();
                        main.update(cx, |main, cx| {
                            main.ask_trash_environment(environment, name, window, cx)
                        })
                        .ok();
                    })
            });
            dialog
                .title(title)
                .w(px(640.))
                // A click beside it would take away everything that was typed
                .overlay_closable(false)
                .child(form.clone())
                .footer(buttons("Save", remove))
                // It closes when everything is saved
                .on_ok(move |_, window, cx| {
                    save.update(cx, |main, cx| {
                        main.save_environment(saved.clone(), window, cx)
                    })
                    .ok();
                    false
                })
        });
    }

    fn save_environment(
        &mut self,
        form: Entity<EnvironmentForm>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(opened), Some(session)) = (self.opened.clone(), self.session.clone()) else {
            return;
        };
        let read = form.update(cx, |form, cx| {
            cx.notify();
            if form.is_saving {
                return None;
            }
            let read = form.read(cx);
            form.is_saving = read.is_ok();
            form.problem = read.as_ref().err().cloned();
            read.ok()
        });
        let Some((name, variables, secrets)) = read else {
            return;
        };
        let old = form.read(cx).old.clone();
        let Some(folder) = opened.root(&old.root).map(|root| root.folder.clone()) else {
            return;
        };
        let path = old.path(&name);
        cx.spawn_in(window, async move |this, cx| {
            let file = folder.join(&path);
            let saved = store(&old, opened, name, variables, secrets, &file, cx).await;
            this.update_in(cx, |this, window, cx| {
                let problem = match saved {
                    Ok(true) => None,
                    Ok(false) => Some("Another program changed this environment while it was open here. Save again to replace its variables with these.".to_string()),
                    Err(problem) => Some(problem),
                };
                if let Some(problem) = problem {
                    return form.update(cx, |form, cx| {
                        form.is_saving = false;
                        form.problem = Some(problem);
                        if let Some((path, text)) = &mut form.old.file
                            && let Ok(now) = std::fs::read_to_string(folder.join(path))
                        {
                            *text = now;
                        }
                        cx.notify();
                    });
                }
                window.close_dialog(cx);
                if this.is_open(&session) {
                    let old_name = old.file.as_ref().map(|(path, _)| name_of_environment(path));
                    if old_name.is_none() || old_name == this.space().environment.as_deref() {
                        this.choose_environment(Some(name_of_environment(&path).into()), cx);
                    }
                    this.run(None, false, |_| Ok(None), window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn ask_trash_environment(
        &mut self,
        environment: Environment,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = "The values of its secret variables are deleted.";
        let remove = move |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            this.trash_environment(&environment, window, cx);
            window.close_all_dialogs(cx);
        };
        self.confirm_trash(&name, text, remove, window, cx);
    }

    pub(super) fn trash_environment(
        &mut self,
        environment: &Environment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = self
            .opened
            .as_ref()
            .and_then(|opened| opened.root(&environment.root));
        let Some((root, (path, _))) = root.zip(environment.file.as_ref()) else {
            return;
        };
        let file = root.folder.join(path);
        match trash(&file) {
            Ok(()) => Self::forget(vec![file], cx),
            Err(problem) => self.problem = Some(problem.into()),
        }
        self.run(None, false, |_| Ok(None), window, cx);
    }
}

/// False when another program changed the environment
async fn store(
    old: &Environment,
    opened: Arc<Opened>,
    name: String,
    variables: Vec<Entry>,
    secrets: Secrets,
    file: &Path,
    cx: &mut AsyncWindowContext,
) -> Result<bool, String> {
    if !old.is_current(&opened, &name)? {
        return Ok(false);
    }
    // The values first, because the file doesn't have them any more after that
    let written = cx.update(|_, cx| vault::write(file, &secrets, cx));
    written.map_err(|error| error.to_string())?.await?;
    let folder = opened.root(&old.root).map(|root| root.folder.clone());
    if !old.save(&opened, &name, variables)? {
        return Ok(false);
    }
    let before = folder.zip(old.file.as_ref());
    let before = before.map(|(folder, (path, _))| folder.join(path));
    if let Some(before) = before.filter(|before| before != file) {
        let gone = cx.update(|_, cx| vault::write(&before, &Secrets::new(), cx));
        gone.map_err(|error| error.to_string())?.await?;
    }
    Ok(true)
}

/// One variable, with what the form doesn't show or can't show as it is
struct Row {
    entry: Entry,
    name: Entity<InputState>,
    value: Entity<InputState>,
    /// What it was before, and how the input shows that. A value of several lines looks different there.
    before: (String, SharedString),
}

pub struct EnvironmentForm {
    old: Environment,
    name: Entity<InputState>,
    rows: Vec<Row>,
    problem: Option<String>,
    is_saving: bool,
}

/// A value can also have a type, such as `type: number` with its text in `data`
fn value_of(entry: &Entry) -> String {
    match entry.get("value") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Object(typed)) if typed["data"].is_string() => text(typed, "data").into(),
        Some(other) => other.to_string(),
    }
}

fn set_value(entry: &mut Entry, value: String) {
    match entry.get_mut("value") {
        Some(Value::Object(typed)) => drop(typed.insert("data".into(), value.into())),
        _ => drop(entry.insert("value".into(), value.into())),
    }
}

fn is_hidden(entry: &Entry) -> bool {
    entry.get("secret") == Some(&Value::Bool(true))
}

fn is_name(name: &str) -> bool {
    let is_fine = |letter: char| letter.is_ascii_alphanumeric() || "_.-".contains(letter);
    !name.is_empty() && name.chars().all(is_fine)
}

impl EnvironmentForm {
    fn new(
        old: Environment,
        secrets: &Secrets,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut variables = Vec::new();
        let mut name = "";
        if let Some((path, text)) = &old.file {
            name = name_of_environment(path);
            // Only read here. Without changes, the text stays the same.
            pingpong_core::change_file(text, |file| {
                let list = file.get("variables").and_then(Value::as_array);
                let list = list.into_iter().flatten();
                variables = list.filter_map(|it| it.as_object().cloned()).collect();
            })
            .ok();
        }
        if variables.is_empty() {
            variables.push(new_entry());
        }
        let name = name.to_string();
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("dev")
                .default_value(name)
        });
        let rows = variables.into_iter().map(|entry| {
            let secret = secrets
                .get(text(&entry, "name"))
                .filter(|_| is_hidden(&entry));
            let value = secret.cloned().unwrap_or_else(|| value_of(&entry));
            Row::new(entry, value, window, cx)
        });
        EnvironmentForm {
            old,
            name,
            rows: rows.collect(),
            problem: None,
            is_saving: false,
        }
    }

    /// The name, the variables for the file, and the values that must not get there
    fn read(&self, cx: &App) -> Result<(String, Vec<Entry>, Secrets), String> {
        let name = self.name.read(cx).value().trim().to_string();
        if name.is_empty() {
            return Err("An environment needs a name.".into());
        }
        let (mut variables, mut secrets) = (Vec::new(), Secrets::new());
        for row in &self.rows {
            let name = row.name.read(cx).value().trim().to_string();
            let shown = row.value.read(cx).value();
            if name.is_empty() && shown.is_empty() {
                continue;
            }
            if !is_name(&name) {
                return Err(format!(
                    "“{name}” can't be the name of a variable. It can have letters, numbers, dots, dashes and underscores."
                ));
            }
            let is_same = shown == row.before.1;
            let value = if is_same {
                row.before.0.clone()
            } else {
                shown.to_string()
            };
            let mut entry = row.entry.clone();
            entry.insert("name".into(), name.clone().into());
            if is_hidden(&entry) {
                entry.shift_remove("value");
                if !value.is_empty() {
                    secrets.insert(name, value);
                }
            } else if value != value_of(&entry) || !entry.contains_key("value") {
                set_value(&mut entry, value);
            }
            variables.push(entry);
        }
        Ok((name, variables, secrets))
    }
}

impl Row {
    fn new(
        entry: Entry,
        value: String,
        window: &mut Window,
        cx: &mut Context<EnvironmentForm>,
    ) -> Self {
        let mut input = |placeholder: &'static str, value: String, is_hidden: bool| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value)
                    .masked(is_hidden)
            })
        };
        let name = input("Name", text(&entry, "name").into(), false);
        let input = input("Value", value.clone(), is_hidden(&entry));
        let shown = input.read(cx).value();
        Row {
            entry,
            name,
            value: input,
            before: (value, shown),
        }
    }
}

impl Render for EnvironmentForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mono = cx.theme().mono_font_family.clone();
        let quiet = cx.theme().muted_foreground;
        let label = |text: SharedString| div().text_sm().text_color(quiet).child(text);
        let mut open = Vec::new();
        let rows = self.rows.iter().enumerate().map(|(index, row)| {
            let name = row.name.read(cx).value();
            let is_hidden = is_hidden(&row.entry);
            let typed = Entry::from_iter([
                ("name".into(), name.to_string().into()),
                (
                    "value".into(),
                    row.value.read(cx).value().to_string().into(),
                ),
            ]);
            if !is_hidden && is_secret(&typed) {
                open.push(name.to_string());
            }
            let value = Input::new(&row.value)
                .min_h(CONTROL)
                .aria_label(format!("Value of {name}"))
                .flex_1()
                .min_w_0()
                .font_family(mono.clone());
            h_flex()
                .gap_2()
                .child(
                    Checkbox::new(("on", index))
                        .checked(is_on(&row.entry))
                        .accessibility_label(format!("Use {name}"))
                        .on_change(cx.listener(move |this, is_on: &bool, _, cx| {
                            switch(&mut this.rows[index].entry, *is_on);
                            cx.notify();
                        })),
                )
                .child(
                    Input::new(&row.name)
                        .min_h(CONTROL)
                        .aria_label(format!("Name of variable {}", index + 1))
                        .w(px(170.))
                        .flex_none()
                        .font_family(mono.clone()),
                )
                .child(if is_hidden {
                    value.mask_toggle()
                } else {
                    value
                })
                .child(
                    Button::new(("secret", index))
                        .size(CONTROL)
                        .ghost()
                        .icon(Icon::new(if is_hidden {
                            Icons::Lock
                        } else {
                            Icons::LockOpen
                        }))
                        .selected(is_hidden)
                        .tooltip(if is_hidden {
                            "Secret"
                        } else {
                            "Make it secret"
                        })
                        .accessibility_label(format!("Keep {name} secret"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let row = &mut this.rows[index];
                            if is_hidden {
                                row.entry.shift_remove("secret");
                            } else {
                                row.entry.insert("secret".into(), true.into());
                            }
                            row.value
                                .update(cx, |value, cx| value.set_masked(!is_hidden, window, cx));
                            cx.notify();
                        })),
                )
                .child(
                    Button::new(("remove", index))
                        .size(CONTROL)
                        .ghost()
                        .icon(IconName::Close)
                        .accessibility_label(format!("Remove {name}"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.rows.remove(index);
                            cx.notify();
                        })),
                )
        });
        let rows: Vec<_> = rows.collect();
        v_flex()
            .gap_2()
            .children(self.problem.clone().map(|problem| message(problem, cx)))
            .child(label("Name".into()))
            .child(Input::new(&self.name).min_h(CONTROL).aria_label("Name of the environment").disabled(self.is_saving))
            .child(div().h_1())
            .child(label("Variables".into()))
            .child(
                v_flex()
                    .id("variables")
                    .max_h(px(300.))
                    .overflow_y_scroll()
                    .gap_2()
                    .children(rows),
            )
            .child(
                h_flex().child(
                    Button::new("add-variable").h(CONTROL)
                        .ghost()
                        .icon(IconName::Plus)
                        .label("Add variable")
                        .on_click(cx.listener(|this, _, window, cx| {
                            let row = Row::new(new_entry(), String::new(), window, cx);
                            row.name.update(cx, |name, cx| name.focus(window, cx));
                            this.rows.push(row);
                            cx.notify();
                        })),
                ),
            )
            .children((!open.is_empty()).then(|| {
                let text = format!("Everyone with the project can read the value of {}. The lock keeps it on this {COMPUTER}.", open.join(", "));
                message(text, cx)
            }))
            .child(label(format!("Write {{{{name}}}} in a request to use a variable. Secret values stay in the {VAULT} of this {COMPUTER}, and the project has only their names.").into()))
    }
}

#[cfg(test)]
mod tests {
    use std::prelude::v1::test;

    use super::*;

    #[test]
    fn keeps_the_type_of_a_value() {
        let entry = |value: Value| Entry::from_iter([("value".to_string(), value)]);
        let typed = serde_json::json!({ "type": "number", "data": "3" });
        let mut number = entry(typed);
        assert_eq!(value_of(&number), "3");
        set_value(&mut number, "4".into());
        assert_eq!(number["value"]["type"], "number");
        assert_eq!(value_of(&number), "4");
        assert_eq!(value_of(&entry(5.into())), "5");
        assert!(is_name("base_url-2.x") && !is_name("base url") && !is_name(""));
    }
}
