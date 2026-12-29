// Without this, Windows opens a black window for text next to the app
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod checks;
mod curl;
mod draft;
mod form;
mod history;
mod import;
mod json;
mod menu;
mod project;
mod rows;
mod run;
mod space;
mod system;
mod tabs;
mod transfer;
mod update;
mod vault;
mod window;

use std::borrow::Cow;
use std::path::PathBuf;

use gpui_kit::assets::Assets;
use gpui_kit::component::input::{Copy, Cut, Paste, Redo, Search, SelectAll, Undo};
use gpui_kit::component::{Theme, ThemeRegistry};
use gpui_kit::*;

use space::Store;
use system::keys;
use window::{
    CancelSend, CloseTab, EditEnvironments, ImportFile, Main, NewProject, NewRequest, OpenFolder,
    Preferences, SaveAnswer, SaveRequest, SearchAll, Send,
};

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
        Website,
        Changes,
        Licenses
    ]
);

gpui_kit::assets::icon_assets!(
    MoreIcons,
    [
        ArrowDown,
        ArrowUp,
        Bookmark,
        Clock,
        Code,
        Download,
        FolderPlus,
        FolderSearch,
        Funnel,
        Info,
        Layers,
        Lock,
        ListChecks,
        LockOpen,
        Pause,
        Pencil,
        Play,
        RotateCw,
        Save,
        Send,
        Square,
        Trash,
        Upload,
        TextWrap,
        X
    ]
);

/// The icons of the components, and those that only this app needs
struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        match MoreIcons.load(path)? {
            None => Assets.load(path),
            found => Ok(found),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Assets.list(path)
    }
}

fn main() {
    update::start();
    let mut store = Store(system::data_folder());
    let (state, problem) = match store.load() {
        Ok(state) => (state, None),
        // Sending works all the same
        Err(problem) => {
            store = Store(std::env::temp_dir().join("PingPong"));
            let state = store.load().expect("one of the two folders can be used");
            let problem = format!(
                "What you save now is gone after the next restart of your {}. {problem}",
                system::COMPUTER
            );
            (state, Some(problem))
        }
    };
    let folder = std::env::args_os().nth(1).map(PathBuf::from);
    gpui_kit::application().with_assets(Icons).run(move |cx| {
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
                appears_transparent: true,
                traffic_light_position: Some(point(px(18.), px((window::bar::HEIGHT - 14.) / 2.))),
            }),
            // The bar at the top moves the window
            app_owns_titlebar_drag: true,
            app_id: Some(update::NAME.into()),
            #[cfg(target_os = "linux")]
            icon: image::load_from_memory(include_bytes!("../packaging/PingPong.png"))
                .ok()
                .map(|icon| icon.into_rgba8().into()),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, |window, cx| {
            cx.new(|cx| Main::new(store, state, folder, problem, window, cx))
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
    // One thin border on what has the focus, and nothing around it that a scrolling part would cut off
    theme.focus_ring = false;
    // The top has the button that is used most
    theme.notification.placement = Anchor::BottomRight;
    Theme::sync_system_appearance(None, cx);
}

fn add_menus(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Changes, cx| cx.open_url(update::CHANGES));
    cx.on_action(|_: &Website, cx| cx.open_url("https://www.playpingpong.app"));
    cx.on_action(|_: &Licenses, cx| {
        // Only an app for other people has this file
        let place = system::pick("../Resources/Licenses.txt", "Licenses.txt", "Licenses.txt");
        let app = std::env::current_exe().ok();
        match app.and_then(|app| Some(app.parent()?.join(place))) {
            Some(file) if file.exists() => cx.open_with_system(&file),
            _ => cx.open_url(
                "https://github.com/play-pingpong/pingpong-desktop/blob/trunk/Cargo.lock",
            ),
        }
    });
    cx.on_action(|_: &CloseWindow, cx| in_window(cx, Window::remove_window));
    cx.on_action(|_: &Minimize, cx| in_window(cx, |window| window.minimize_window()));
    cx.on_action(|_: &Zoom, cx| in_window(cx, |window| window.zoom_window()));
    cx.on_action(|_: &FullScreen, cx| in_window(cx, |window| window.toggle_fullscreen()));
    cx.bind_keys([
        KeyBinding::new(keys!("q"), Quit, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        KeyBinding::new(keys!("w"), CloseTab, None),
        KeyBinding::new(keys!("shift-w"), CloseWindow, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new(system::FULL_SCREEN, FullScreen, None),
        KeyBinding::new(keys!("n"), NewRequest, None),
        KeyBinding::new(keys!("shift-n"), NewProject, None),
        KeyBinding::new(keys!("o"), OpenFolder, None),
        KeyBinding::new(keys!("s"), SaveRequest, None),
        KeyBinding::new(keys!("e"), EditEnvironments, None),
        KeyBinding::new(keys!("enter"), Send, None),
        KeyBinding::new(keys!("shift-s"), SaveAnswer, None),
        KeyBinding::new(keys!("."), CancelSend, None),
        KeyBinding::new(keys!(","), Preferences, None),
        KeyBinding::new(keys!("shift-p"), SearchAll, None),
    ]);
    cx.set_menus([
        Menu::new("PingPong").items([
            MenuItem::action("Settings…", Preferences),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide PingPong", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit PingPong", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Request", NewRequest),
            MenuItem::action("New Project…", NewProject),
            MenuItem::action("Open Folder…", OpenFolder),
            MenuItem::action("Import…", ImportFile),
            MenuItem::separator(),
            MenuItem::action("Save Request…", SaveRequest),
            MenuItem::action("Save Response As…", SaveAnswer),
            MenuItem::separator(),
            MenuItem::action("Close Tab", CloseTab),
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
            MenuItem::action("Search Everything…", SearchAll),
        ]),
        Menu::new("Request").items([
            MenuItem::action("Send", Send),
            MenuItem::action("Cancel", CancelSend),
            MenuItem::action("Edit Environments…", EditEnvironments),
        ]),
        Menu::new("View").items([MenuItem::action("Enter Full Screen", FullScreen)]),
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
        ]),
        Menu::new("Help").items([
            MenuItem::action("What's New", Changes),
            MenuItem::action("PingPong Website", Website),
            MenuItem::action("Licenses of Other Software", Licenses),
        ]),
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
