//! Brings a collection from another tool. People see what comes in, and where it sends requests, before it is added.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::button::*;
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, StyledExt as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::*;

use super::library::buttons;
use super::{ImportFile, List, Main, message};
use crate::form::CONTROL;
use crate::import::{self, Files};
use crate::project::Opened;
use crate::space::{self, State, Store};

const MOST_SHOWN: usize = 8;

/// Everything about a file that people should know first
struct Preview {
    kind: &'static str,
    name: String,
    contents: Vec<String>,
    servers: Vec<String>,
    takes: Vec<(String, bool)>,
    needs: Vec<String>,
    has_credentials: bool,
    left_out: Vec<String>,
    files: Files,
}

impl Main {
    pub(super) fn ask_import(
        &mut self,
        _: &ImportFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let options = PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        };
        let chosen = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(files))) = chosen.await
                && let Some(file) = files.into_iter().next()
            {
                this.update_in(cx, |this, window, cx| {
                    match file.extension().is_some_and(|ending| ending == "zip") {
                        true => this.import_project(file, window, cx),
                        false => this.import(file, window, cx),
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    pub(super) fn import(&mut self, file: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let variables = self.opened.as_ref().map(|opened| opened.variables());
        let read = cx.background_executor().spawn(async move {
            let name = file
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let read = || {
                let size = std::fs::metadata(&file)
                    .map_err(|error| error.to_string())?
                    .len();
                if size > import::MOST_BYTES {
                    return Err("It is larger than 50 MB.".to_string());
                }
                let text = std::fs::read(&file).map_err(|error| error.to_string())?;
                let found = import::read(&String::from_utf8_lossy(&text))?;
                Ok(Preview {
                    kind: found.kind,
                    contents: found.contents(),
                    servers: found.servers(),
                    takes: found.takes(&variables.unwrap_or_default()),
                    needs: found.needs(),
                    has_credentials: found.has_credentials(),
                    files: found.files(),
                    name: found.name,
                    left_out: found.left_out,
                })
            };
            read().map_err(|problem| format!("{name} can't be imported. {problem}"))
        });
        cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            this.update_in(cx, |this, window, cx| match read {
                Ok(preview) => this.show_import(preview, window, cx),
                Err(problem) => {
                    this.problem = Some(problem.into());
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn show_import(&mut self, preview: Preview, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        let can_grow = self.space().can_grow();
        let title = format!("Import {}", preview.name);
        let preview = Rc::new(preview);
        // A file that wants a value of this project is better off in a project of its own
        let is_new = Rc::new(Cell::new(!can_grow || !preview.takes.is_empty()));
        let project = self.space().name.clone();
        let main = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let (add, added, to_new) = (main.clone(), preview.clone(), is_new.clone());
            dialog
                .title(title.clone())
                .w(px(560.))
                .child(body(&preview, &is_new, can_grow, &project, cx))
                .footer(buttons("Import", None))
                .on_ok(move |_, window, cx| {
                    add.update(cx, |main, cx| {
                        main.add_import(&added, to_new.get(), window, cx)
                    })
                    .is_ok()
                })
        });
    }

    fn add_import(
        &mut self,
        preview: &Preview,
        is_new: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_first = false;
        // Where it shows up
        self.show_list(List::Collections, window, cx);
        let (name, files, first) = (
            preview.name.clone(),
            preview.files.all.clone(),
            preview.files.first.clone(),
        );
        if is_new {
            let add = move |store: &Store, state: &mut State| {
                store.create(state, &name)?;
                let space = &mut state.spaces[state.active];
                let id = space::add_import(&space.open(), &name, &files, first.as_deref())?;
                space.selected = id;
                Ok(())
            };
            self.go(add, window, cx);
        } else {
            let work =
                move |opened: &Opened| space::add_import(opened, &name, &files, first.as_deref());
            self.run(None, false, work, window, cx);
        }
        if !preview.needs.is_empty() {
            let text = format!(
                "{} is here. Give {} a value first: add it to an environment, as a secret.",
                preview.name,
                preview.needs.join(", ")
            );
            window.push_notification(text, cx);
        }
    }
}

fn body(
    preview: &Rc<Preview>,
    is_new: &Rc<Cell<bool>>,
    can_grow: bool,
    project: &str,
    cx: &App,
) -> impl IntoElement + use<> {
    let quiet = cx.theme().muted_foreground;
    let row = |icon: IconName, text: String| {
        h_flex()
            .items_start()
            .gap_2()
            .child(div().pt(px(2.)).text_color(quiet).child(icon))
            .child(div().flex_1().min_w_0().child(text))
    };
    let part = |title: &'static str, rows: Vec<Div>| {
        v_flex()
            .gap_1()
            .child(div().font_semibold().child(title))
            .children(rows)
    };
    let comes = preview.contents.iter();
    let comes = comes
        .map(|text| row(IconName::Check, text.clone()))
        .collect();
    let mut goes: Vec<_> = preview.servers.iter().take(MOST_SHOWN).cloned().collect();
    if preview.servers.len() > MOST_SHOWN {
        goes.push(format!("And {} more", preview.servers.len() - MOST_SHOWN));
    }
    let goes: Vec<_> = goes
        .into_iter()
        .map(|text| row(IconName::ArrowRight, text))
        .collect();
    let mut out: Vec<_> = preview.left_out.iter().take(MOST_SHOWN).cloned().collect();
    if preview.left_out.len() > MOST_SHOWN {
        out.push(format!("And {} more", preview.left_out.len() - MOST_SHOWN));
    }
    let out: Vec<_> = out
        .into_iter()
        .map(|text| row(IconName::Minus, text))
        .collect();
    let takes = preview.takes.iter().map(|(name, is_secret)| {
        let mark = if *is_secret { " (secret)" } else { "" };
        format!("{name}{mark}")
    });
    let takes = takes.collect::<Vec<_>>().join(", ");

    let names = [
        format!("This project, {project}"),
        "A new project".to_string(),
    ];
    let current = names[usize::from(is_new.get())].clone();
    let choice = is_new.clone();
    let place = Button::new("import-to")
        .h(CONTROL)
        .outline()
        .dropdown_caret(can_grow)
        .disabled(!can_grow)
        .accessibility_label(format!("Add it to: {current}"))
        .child(current)
        .dropdown_menu(move |menu, _, _| {
            names.iter().enumerate().fold(menu, |menu, (index, name)| {
                let choice = choice.clone();
                let item = crate::menu::row(name.clone());
                let item = item.checked(usize::from(choice.get()) == index);
                menu.item(item.on_click(move |_, window, _| {
                    choice.set(index == 1);
                    window.refresh();
                }))
            })
        });
    v_flex()
        .id("import")
        .max_h(px(480.))
        .overflow_y_scroll()
        .gap_4()
        .child(div().text_color(quiet).child(preview.kind))
        .child(part("What comes in", comes))
        .children((!goes.is_empty()).then(|| part("Where it sends requests", goes)))
        .children((!takes.is_empty()).then(|| {
            let text = format!("These servers would get values of {project}: {takes}. If you don't know who made this file, import it into a new project. It can't use your values there.");
            message(text, cx)
        }))
        .children(preview.has_credentials.then(|| {
            message("It has passwords or tokens in it. They are saved in the files of the project, where everyone with the project can read them.".into(), cx)
        }))
        .children((!out.is_empty()).then(|| part("What stays out", out)))
        .child(
            v_flex()
                .gap_1()
                .child(div().font_semibold().child("Add it to"))
                .child(h_flex().child(place)),
        )
}
