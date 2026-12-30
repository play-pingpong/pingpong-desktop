//! The settings behind the gear. They count for all projects, and each change is there at once.

use gpui_kit::component::button::*;
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, StyledExt as _, Theme,
    ThemeMode, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::*;

use super::run::plural;
use super::{Main, Preferences};
use crate::form::CONTROL;
use crate::space::{Appearance, Settings};
use crate::system::COMPUTER;

const SIZES: [usize; 7] = [11, 12, 13, 14, 15, 16, 18];

type Pick = fn(&mut Settings, usize);

pub fn apply(settings: &Settings, window: &mut Window, cx: &mut App) {
    match settings.appearance {
        Appearance::System => Theme::sync_system_appearance(Some(window), cx),
        Appearance::Light => Theme::change(ThemeMode::Light, Some(window), cx),
        Appearance::Dark => Theme::change(ThemeMode::Dark, Some(window), cx),
    }
    let size = px(f32::from(settings.editor_size));
    Theme::update(cx, |theme| theme.mono_font_size = size);
}

impl Main {
    pub(super) fn set(
        &mut self,
        change: impl FnOnce(&mut Settings),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        change(&mut self.state.settings);
        self.remember();
        self.fill_history(cx);
        apply(&self.state.settings, window, cx);
        cx.notify();
    }

    pub(super) fn settings(
        &mut self,
        _: &Preferences,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if window.has_active_dialog(cx) {
            return;
        }
        let main = cx.entity();
        let bytes = crate::history::size_of(&self.space().history());
        window.open_dialog(cx, move |dialog, _, cx| {
            let settings = main.read(cx).state.settings.clone();
            let count = main.read(cx).history.len();
            let project = main.read(cx).space().name.clone();
            let modes = [
                ("System", Appearance::System),
                ("Light", Appearance::Light),
                ("Dark", Appearance::Dark),
            ];
            let modes = modes.map(|(label, mode)| {
                let main = main.clone();
                Button::new(label)
                    .ghost()
                    .small()
                    .label(label)
                    .selected(settings.appearance == mode)
                    .on_click(move |_, window, cx| {
                        main.update(cx, |main, cx| {
                            main.set(|settings| settings.appearance = mode, window, cx)
                        })
                    })
            });
            let modes = h_flex()
                .h(CONTROL)
                .p(px(2.))
                .gap(px(2.))
                .border_1()
                .border_color(cx.theme().input)
                .rounded(cx.theme().radius)
                .children(modes);
            let size = picker(
                &main,
                "Text size in editors",
                usize::from(settings.editor_size),
                &SIZES,
                |settings, size| settings.editor_size = u16::try_from(size).unwrap_or(12),
            );
            let groups = main.clone();
            let groups = Switch::new("groups-history")
                .checked(settings.groups_history)
                .accessibility_label("Show repeated requests as one")
                .on_change(move |is_on: &bool, window, cx| {
                    let is_on = *is_on;
                    groups.update(cx, |main, cx| {
                        main.set(|settings| settings.groups_history = is_on, window, cx)
                    })
                });
            let (saves, clears) = (main.clone(), main.clone());
            let saves = Switch::new("saves-history")
                .checked(settings.saves_history)
                .accessibility_label("Save requests to the history")
                .on_change(move |is_on: &bool, window, cx| {
                    let is_on = *is_on;
                    saves.update(cx, |main, cx| {
                        main.set(|settings| settings.saves_history = is_on, window, cx)
                    })
                });
            let looks = main.clone();
            let looks = Switch::new("looks-for-updates")
                .checked(settings.looks_for_updates)
                .accessibility_label("Update automatically")
                .on_change(move |is_on: &bool, window, cx| {
                    let is_on = *is_on;
                    looks.update(cx, |main, cx| {
                        if !is_on {
                            main.update = None;
                        }
                        main.set(|settings| settings.looks_for_updates = is_on, window, cx)
                    })
                });
            let clear = Button::new("clear-history").h(CONTROL)
                .outline()
                .label("Clear history")
                .disabled(count == 0)
                .on_click(move |_, window, cx| {
                    clears.update(cx, |main, cx| main.ask_clear_history(window, cx))
                });
            let heading = |text: &'static str| div().pt_2().font_semibold().child(text);
            dialog.title("Settings").w(px(520.)).child(
                v_flex()
                    .gap_3()
                    .child(heading("Appearance"))
                    .child(row("Theme", None, modes, cx))
                    .child(row("Text size in editors", None, size, cx))
                    .child(heading("History"))
                    .child(row(
                        "Save requests to the history",
                        Some(format!("Responses can hold tokens. They stay on this {COMPUTER}, outside of your projects.")),
                        saves,
                        cx,
                    ))
                    .child(row(
                        "Show repeated requests as one",
                        Some("With the latest result, and how often you sent it that day.".into()),
                        groups,
                        cx,
                    ))
                    .child(row(
                        "Clear history",
                        Some(match count {
                            0 => format!("{project} has nothing in it."),
                            _ => format!(
                                "{project} has {} in it, {}. Nothing is deleted by itself.",
                                plural(count, "request"),
                                crate::project::size(bytes as usize)
                            ),
                        }),
                        clear,
                        cx,
                    ))
                    .child(heading("This app"))
                    .child(row(
                        "Update automatically",
                        Some(format!(
                            "You have PingPong {}. The app asks our website once a day for a newer one, and sends nothing about you. It is put in place when you quit.",
                            crate::update::VERSION
                        )),
                        looks,
                        cx,
                    )),
            )
        });
    }
}

fn row(label: &'static str, note: Option<String>, control: impl IntoElement, cx: &App) -> Div {
    let quiet = cx.theme().muted_foreground;
    h_flex()
        .gap_4()
        .justify_between()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(label)
                .children(note.map(|note| div().text_xs().text_color(quiet).child(note))),
        )
        .child(div().flex_none().child(control.into_any_element()))
}

fn picker(
    main: &Entity<Main>,
    name: &'static str,
    current: usize,
    choices: &'static [usize],
    pick: Pick,
) -> impl IntoElement + use<> {
    let main = main.clone();
    Button::new(name)
        .h(CONTROL)
        .outline()
        .dropdown_caret(true)
        .accessibility_label(format!("{name}: {current}"))
        .child(current.to_string())
        .dropdown_menu(move |menu, _, _| {
            choices.iter().fold(menu, |menu, choice| {
                let (main, choice) = (main.clone(), *choice);
                let item = crate::menu::row(choice.to_string()).checked(choice == current);
                menu.item(item.on_click(move |_, window, cx| {
                    main.update(cx, |main, cx| {
                        main.set(|settings| pick(settings, choice), window, cx)
                    })
                }))
            })
        })
}
