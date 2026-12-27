mod draft;
mod form;
mod json;
mod project;
mod window;

use std::fs;
use std::path::PathBuf;

use gpui_kit::component::input::{Copy, Cut, Paste, Redo, Search, SelectAll, Undo};
use gpui_kit::component::{Theme, ThemeRegistry};
use gpui_kit::*;

use window::{Main, OpenFolder, SaveAnswer, Send};

actions!(
    pingpong,
    [
        Quit,
        Hide,
        HideOthers,
        ShowAll,
        CloseWindow,
        Minimize,
        Zoom,
        FullScreen,
        Website
    ]
);

/// The file that knows which project was open last
fn last_project() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("HOME")?)
            .join("Library/Application Support/PingPong/last-project"),
    )
}

fn main() {
    let last = last_project();
    let folder = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .or_else(|| Some(fs::read_to_string(last.as_ref()?).ok()?.into()));
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            use_colors(cx);
            add_menus(cx);
            cx.set_quit_mode(QuitMode::LastWindowClosed);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1280.), px(800.)),
                    cx,
                ))),
                window_min_size: Some(size(px(800.), px(480.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("PingPong".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| Main::new(folder, last, window, cx))
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}

pub fn use_colors(cx: &mut App) {
    let registry = ThemeRegistry::global_mut(cx);
    registry
        .load_themes_from_str(include_str!("theme.json"))
        .expect("theme.json is part of the app");
    let [light, dark] =
        ["PingPong Light", "PingPong Dark"].map(|name| registry.themes()[name].clone());
    let theme = Theme::global_mut(cx);
    theme.light_theme = light;
    theme.dark_theme = dark;
    Theme::sync_system_appearance(None, cx);
}

fn add_menus(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Website, cx| cx.open_url("https://www.playpingpong.app"));
    cx.on_action(|_: &CloseWindow, cx| in_window(cx, Window::remove_window));
    cx.on_action(|_: &Minimize, cx| in_window(cx, |window| window.minimize_window()));
    cx.on_action(|_: &Zoom, cx| in_window(cx, |window| window.zoom_window()));
    cx.on_action(|_: &FullScreen, cx| in_window(cx, |window| window.toggle_fullscreen()));
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new("ctrl-cmd-f", FullScreen, None),
        KeyBinding::new("cmd-o", OpenFolder, None),
        KeyBinding::new("cmd-enter", Send, None),
        KeyBinding::new("cmd-shift-s", SaveAnswer, None),
    ]);
    cx.set_menus([
        Menu::new("PingPong").items([
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide PingPong", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit PingPong", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("Open Folder…", OpenFolder),
            MenuItem::separator(),
            MenuItem::action("Save Response As…", SaveAnswer),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
            MenuItem::separator(),
            MenuItem::action("Find", Search),
        ]),
        Menu::new("Request").items([MenuItem::action("Send", Send)]),
        Menu::new("View").items([MenuItem::action("Enter Full Screen", FullScreen)]),
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
        ]),
        Menu::new("Help").items([MenuItem::action("PingPong Website", Website)]),
    ]);
}

/// A menu can be used while no window is in front, and a window can't be changed while it handles the action itself
fn in_window(cx: &mut App, change: impl FnOnce(&mut Window) + 'static) {
    cx.defer(|cx| {
        if let Some(window) = cx.active_window() {
            window.update(cx, |_, window, _| change(window)).ok();
        }
    });
}
