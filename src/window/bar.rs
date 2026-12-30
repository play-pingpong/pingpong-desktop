//! The bar at the top: the project, the search and the environment. The search finds requests and everything to do.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};

use gpui_kit::assets::IconName as Icons;
use gpui_kit::component::button::*;
use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, StyledExt as _, TitleBar, WindowExt as _, h_flex,
};
use gpui_kit::*;

use super::library::Act;
use super::run::SETUP;
use super::{ImportFile, List, Main, NewRequest, OpenFolder, Preferences, SearchAll, method_label};
use crate::form::CONTROL;
use crate::project::{Kind, Node, Opened, method_and_url};
use crate::system::keys;
use crate::{Changes, Licenses};

pub const HEIGHT: f32 = 52.;

static LOGO: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("logo.svg").to_vec(),
    ))
});

/// Something that the search finds
struct Entry {
    label: String,
    /// A request can also be found by its method and address
    method: Option<String>,
    url: String,
    /// Where a request is
    place: String,
    icon: Icons,
    act: Act,
}

impl Main {
    pub(super) fn bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let border = cx.theme().border;
        let divider = || div().mx_1().h(px(20.)).w_px().bg(border);
        let quiet = cx.theme().muted_foreground;
        let left = h_flex()
            .min_w_0()
            .gap_2()
            .child(img(LOGO.clone()).size(px(28.)).flex_none())
            .child(div().text_lg().font_semibold().child("PingPong"))
            .child(divider())
            .child(div().min_w_0().max_w(px(280.)).child(self.switcher(cx)));
        let search = Button::new("search")
            .h(CONTROL)
            .outline()
            .accessibility_label("Search everything")
            .text_color(quiet)
            .child(IconName::Search)
            .child("Search")
            .children(Keystroke::parse(keys!("shift-p")).ok().map(Kbd::new))
            .on_click(cx.listener(|this, _, window, cx| this.search(&SearchAll, window, cx)));
        let environment = self
            .opened
            .clone()
            .map(|opened| self.environment_picker(&opened, cx));
        TitleBar::new()
            .h(px(HEIGHT))
            // The three buttons of macOS are in front, but not in full screen. On other systems they are at the end.
            .pl(px(
                if cfg!(target_os = "macos") && !window.is_fullscreen() {
                    88.
                } else {
                    12.
                },
            ))
            .bg(cx.theme().background)
            .child(left)
            .child(
                h_flex()
                    .flex_none()
                    .pl_2()
                    .pr_3()
                    .gap_2()
                    .child(search)
                    .children(environment)
                    .child(divider())
                    .child(
                        Button::new("settings")
                            .size(CONTROL)
                            .ghost()
                            .icon(IconName::Settings)
                            .tooltip_with_action("Settings", &Preferences, None)
                            .accessibility_label("Settings")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.settings(&Preferences, window, cx)
                            })),
                    ),
            )
    }

    pub(super) fn search(&mut self, _: &SearchAll, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        let mut requests = Vec::new();
        if let Some(opened) = &self.opened {
            find_requests(opened, &self.nodes, "", &mut requests);
        }
        let groups = Rc::new([("Requests", requests), ("Commands", self.commands())]);
        let state = cx.new(|cx| CommandState::new(window, cx));
        let main = cx.entity().downgrade();
        // Only then does the dialog know where the focus goes back to
        let is_opening = Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if is_opening.replace(false) {
                state.update(cx, |state, cx| state.focus(window, cx));
            }
            let shown = groups.iter().filter(|(_, entries)| !entries.is_empty());
            let command = shown.fold(Command::new(&state), |command, (name, entries)| {
                let items = entries.iter().map(item);
                command.group(CommandGroup::new().label(*name).items(items))
            });
            let (main, groups) = (main.clone(), groups.clone());
            let command = command
                .bordered(false)
                .max_h(px(420.))
                .placeholder("Search requests and commands")
                .empty(|_, _, cx| {
                    let quiet = cx.theme().muted_foreground;
                    div().p_4().text_color(quiet).child("Nothing found")
                })
                .on_confirm(move |index, window, cx| {
                    let mut shown = groups.iter().filter(|(_, entries)| !entries.is_empty());
                    let entry = shown
                        .nth(index.section)
                        .and_then(|(_, entries)| entries.get(index.row));
                    // First, because a command can open a dialog of its own
                    window.close_dialog(cx);
                    if let Some(entry) = entry {
                        main.update(cx, |main, cx| (entry.act)(main, window, cx))
                            .ok();
                    }
                });
            dialog.close_button(false).w(px(600.)).p_0().child(command)
        });
    }

    fn commands(&self) -> Vec<Entry> {
        let command = |label: String, icon: Icons, act: Act| Entry {
            label,
            method: None,
            url: String::new(),
            place: String::new(),
            icon,
            act,
        };
        let mut commands = vec![
            command(
                "New request".into(),
                Icons::Plus,
                Box::new(|main, window, cx| main.new_request(&NewRequest, window, cx)),
            ),
            command(
                "New project".into(),
                Icons::Folder,
                Box::new(Self::ask_project),
            ),
            command(
                "Open a folder".into(),
                Icons::FolderOpen,
                Box::new(|main, window, cx| main.choose_folder(&OpenFolder, window, cx)),
            ),
            command(
                "Import from Postman or OpenAPI".into(),
                Icons::Upload,
                Box::new(|main, window, cx| main.ask_import(&ImportFile, window, cx)),
            ),
            command(
                "New environment".into(),
                Icons::Layers,
                Box::new(|main, window, cx| {
                    let environment = main.new_environment();
                    main.edit_environment(environment, window, cx)
                }),
            ),
        ];
        commands.push(command(
            "Settings".into(),
            Icons::Settings,
            Box::new(|main, window, cx| main.settings(&Preferences, window, cx)),
        ));
        commands.push(command(
            "Show the history".into(),
            Icons::Clock,
            Box::new(|main, window, cx| main.show_list(List::History, window, cx)),
        ));
        // Only a Mac has these in a menu too
        commands.push(command(
            "What's new".into(),
            Icons::Info,
            Box::new(|_, window, cx| window.dispatch_action(Box::new(Changes), cx)),
        ));
        commands.push(command(
            "Licenses of other software".into(),
            Icons::Info,
            Box::new(|_, window, cx| window.dispatch_action(Box::new(Licenses), cx)),
        ));
        let collections = self.nodes.iter().filter(|node| {
            matches!(node.kind, Kind::Folder(_))
                && self.opened.iter().any(|it| it.find(&node.id).is_some())
        });
        commands.extend(collections.map(|node| {
            let id = node.id.clone();
            command(
                format!("Run {}", node.name),
                Icons::Play,
                Box::new(move |main, window, cx| main.open_run(&id, SETUP, window, cx)),
            )
        }));
        let current = self.environment();
        let names = self
            .opened
            .iter()
            .zip(&self.selected)
            .flat_map(|(opened, id)| opened.environments(id));
        commands.extend(
            names
                .filter(|name| current.as_ref() != Some(name))
                .map(|name| {
                    command(
                        format!("Use environment {name}"),
                        Icons::Layers,
                        Box::new(move |main, _, cx| {
                            main.choose_environment(Some(name.clone()), cx)
                        }),
                    )
                }),
        );
        let projects = self.state.spaces.iter().enumerate();
        let others =
            projects.filter(|(index, space)| *index != self.state.active && !space.is_closed);
        commands.extend(others.map(|(index, space)| {
            command(
                format!("Switch to project {}", space.name),
                Icons::Folder,
                Box::new(move |main, window, cx| main.switch_to(index, window, cx)),
            )
        }));
        commands
    }
}

fn find_requests(opened: &Opened, nodes: &[Node], around: &str, found: &mut Vec<Entry>) {
    for node in nodes {
        if let Kind::Folder(inside) = &node.kind {
            let mark = if around.is_empty() { "" } else { " / " };
            find_requests(
                opened,
                inside,
                &format!("{around}{mark}{}", node.name),
                found,
            );
            continue;
        }
        let id = SharedString::from(node.id.clone());
        let request = opened.request(&node.id).map(method_and_url);
        let (method, url) = request.unwrap_or_default();
        found.push(Entry {
            label: node.name.clone(),
            method: Some(method),
            url,
            place: around.into(),
            icon: Icons::File,
            act: Box::new(move |main, window, cx| {
                main.is_first = false;
                main.select(id.clone(), window, cx)
            }),
        });
    }
}

fn item(entry: &Entry) -> CommandItem {
    let item = CommandItem::new().label(entry.label.clone());
    let Some(method) = entry.method.clone() else {
        return item.icon(Icon::new(entry.icon));
    };
    let words = [method.clone(), entry.url.clone(), entry.place.clone()];
    let (label, place) = (entry.label.clone(), entry.place.clone());
    item.keywords(words).child(move |_, cx| {
        h_flex()
            .w_full()
            .gap_2()
            .child(method_label(&method, cx))
            .child(div().flex_1().min_w_0().truncate().child(label.clone()))
            .child(
                div()
                    .flex_none()
                    .max_w(px(260.))
                    .truncate()
                    .text_color(cx.theme().muted_foreground)
                    .child(place.clone()),
            )
    })
}
