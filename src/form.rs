//! The form that edits a request

mod extras;

use std::collections::HashMap;

use gpui_kit::component::button::*;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tab::TabBar;
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use serde_json::Value;

use crate::draft::{Body, Draft, Entry, is_on, is_secret, new_entry, switch, text};
use crate::window::{message, method_color};

const METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
/// The type in the file, and what people call it
const BODIES: [(&str, &str); 5] = [
    ("", "No body"),
    ("json", "JSON"),
    ("text", "Text"),
    ("xml", "XML"),
    ("form-urlencoded", "Form"),
];

pub enum FormEvent {
    Changed,
    Send,
}

#[derive(Clone, Copy, PartialEq)]
enum List {
    Params,
    Headers,
    Fields,
}
const LISTS: [List; 3] = [List::Params, List::Headers, List::Fields];

/// The inputs of one entry, at the same place as the entry in the draft
struct Row {
    name: Entity<InputState>,
    value: Entity<InputState>,
    _subscriptions: [Subscription; 2],
}

pub struct Form {
    /// The request it shows
    pub id: Option<SharedString>,
    pub draft: Draft,
    url: Entity<InputState>,
    rows: [Vec<Row>; 3],
    body: Entity<EditorState>,
    /// The fields of a form while another type of body is chosen
    fields: Vec<Entry>,
    /// The logins of other types that were chosen before
    auths: HashMap<String, Value>,
    /// For the login, the checks and the saved values
    inputs: extras::Inputs,
    /// The file as it is saved
    pub file: Entity<EditorState>,
    section: usize,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<FormEvent> for Form {}

impl Form {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let url =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://api.example.com/users"));
        let body = cx.new(|cx| EditorState::new(window, cx).language("json"));
        let subscriptions =
            vec![
                cx.subscribe_in(&url, window, |this, url, event: &InputEvent, window, cx| {
                    match event {
                        InputEvent::Change => {
                            let text = url.read(cx).value();
                            this.draft.set_url(&text);
                            this.changed(Some(url.entity_id()), window, cx);
                        }
                        InputEvent::PressEnter { .. } => cx.emit(FormEvent::Send),
                        _ => {}
                    }
                }),
                cx.subscribe_in(
                    &body,
                    window,
                    |this, body, event: &InputEvent, window, cx| {
                        let new = body.read(cx).value();
                        if let (InputEvent::Change, Body::Text { text, .. }) =
                            (event, &mut this.draft.body)
                        {
                            *text = new.to_string();
                            this.changed(Some(body.entity_id()), window, cx);
                        }
                    },
                ),
            ];
        Form {
            id: None,
            draft: Draft::default(),
            url,
            rows: Default::default(),
            body,
            fields: Vec::new(),
            auths: HashMap::new(),
            inputs: HashMap::new(),
            file: cx.new(|cx| EditorState::new(window, cx).language("yaml")),
            section: 0,
            _subscriptions: subscriptions,
        }
    }

    /// Shows another request, or this one as it is now in its file
    pub fn load(&mut self, draft: Draft, window: &mut Window, cx: &mut Context<Self>) {
        self.draft = draft;
        self.fields.clear();
        self.auths.clear();
        self.inputs.clear();
        self.body
            .update(cx, |body, cx| body.set_value("", window, cx));
        self.sync(None, window, cx);
        cx.notify();
    }

    pub fn focus_address(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.url.update(cx, |url, cx| url.focus(window, cx));
    }

    fn entries(&self, list: List) -> &[Entry] {
        match (list, &self.draft.body) {
            (List::Params, _) => self.draft.params(),
            (List::Headers, _) => &self.draft.headers,
            (List::Fields, Body::Form(fields)) => fields,
            _ => &[],
        }
    }

    fn change(&mut self, list: List, change: impl FnOnce(&mut Vec<Entry>)) {
        match (list, &mut self.draft.body) {
            (List::Params, _) => self.draft.change_params(change),
            (List::Headers, _) => change(&mut self.draft.headers),
            (List::Fields, Body::Form(fields)) => change(fields),
            _ => {}
        }
    }

    fn changed(&mut self, typing: Option<EntityId>, window: &mut Window, cx: &mut Context<Self>) {
        self.sync(typing, window, cx);
        cx.emit(FormEvent::Changed);
        cx.notify();
    }

    /// Makes the inputs show the draft. The one somebody is typing in stays alone, or its cursor would jump.
    fn sync(&mut self, typing: Option<EntityId>, window: &mut Window, cx: &mut Context<Self>) {
        let set = |input: &Entity<InputState>,
                   text: &str,
                   window: &mut Window,
                   cx: &mut Context<Self>| {
            if typing != Some(input.entity_id()) && *input.read(cx).value() != *text {
                input.update(cx, |input, cx| {
                    input.set_value(text.to_string(), window, cx)
                });
            }
        };
        set(&self.url, self.draft.url(), window, cx);
        self.sync_extras(typing, window, cx);
        for list in LISTS {
            let count = self.entries(list).len();
            self.rows[list as usize].truncate(count);
            while self.rows[list as usize].len() < count {
                let row = self.new_row(list, self.rows[list as usize].len(), window, cx);
                self.rows[list as usize].push(row);
            }
            for (row, entry) in self.rows[list as usize].iter().zip(self.entries(list)) {
                set(&row.name, text(entry, "name"), window, cx);
                set(&row.value, text(entry, "value"), window, cx);
            }
        }
        if let Body::Text { kind, text } = &self.draft.body
            && typing != Some(self.body.entity_id())
        {
            self.body.update(cx, |body, cx| {
                body.set_highlighter(if kind == "json" { "json" } else { "text" }, cx);
                if *body.value() != **text {
                    body.set_value(text.clone(), window, cx);
                }
            });
        }
    }

    fn new_row(
        &self,
        list: List,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Row {
        let mut input = |field: &'static str, placeholder: &'static str| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let subscription = cx.subscribe_in(
                &input,
                window,
                move |this, input, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        let text = input.read(cx).value().to_string();
                        this.change(list, |entries| {
                            if let Some(entry) = entries.get_mut(index) {
                                entry.insert(field.into(), text.into());
                            }
                        });
                        this.changed(Some(input.entity_id()), window, cx);
                    }
                },
            );
            (input, subscription)
        };
        let ((name, on_name), (value, on_value)) = (input("name", "Name"), input("value", "Value"));
        Row {
            name,
            value,
            _subscriptions: [on_name, on_value],
        }
    }

    fn add(&mut self, list: List, window: &mut Window, cx: &mut Context<Self>) {
        self.change(list, |entries| entries.push(new_entry()));
        self.changed(None, window, cx);
        if let Some(row) = self.rows[list as usize].last() {
            row.name.update(cx, |name, cx| name.focus(window, cx));
        }
    }

    fn body_kind(&self) -> &str {
        match &self.draft.body {
            Body::None | Body::Other => "",
            Body::Text { kind, .. } => kind,
            Body::Form(_) => "form-urlencoded",
        }
    }

    /// What was typed for another type is still there when somebody comes back to it
    fn choose_body(&mut self, kind: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Body::Form(fields) = &self.draft.body {
            self.fields = fields.clone();
        }
        self.draft.body = match kind {
            "" => Body::None,
            "form-urlencoded" => Body::Form(self.fields.clone()),
            _ => Body::Text {
                kind: kind.into(),
                text: self.body.read(cx).value().to_string(),
            },
        };
        self.changed(None, window, cx);
    }

    /// The method and the address
    pub fn address(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let form = cx.entity().downgrade();
        let current = self.draft.method.to_uppercase();
        let label = if current.is_empty() {
            "Method".to_string()
        } else {
            current.clone()
        };
        let methods = Button::new("method")
            .ghost()
            .small()
            .dropdown_caret(true)
            .accessibility_label(format!("Method {label}"))
            .child(
                div()
                    .font_semibold()
                    .text_color(method_color(&current, cx))
                    .child(label),
            )
            .dropdown_menu(move |menu, _, _| {
                METHODS.iter().fold(menu, |menu, method| {
                    let form = form.clone();
                    menu.item(
                        PopupMenuItem::new(*method)
                            .checked(*method == current)
                            .on_click(move |_, window, cx| {
                                form.update(cx, |form, cx| {
                                    form.draft.method = method.to_string();
                                    form.changed(None, window, cx);
                                })
                                .ok();
                            }),
                    )
                })
            });
        h_flex()
            .flex_1()
            .min_w_0()
            .h(px(32.))
            .pl_1()
            .border_1()
            .border_color(cx.theme().input)
            .rounded(cx.theme().radius)
            .child(methods)
            .child(
                Input::new(&self.url)
                    .appearance(false)
                    .aria_label("Address")
                    .flex_1()
                    .font_family(cx.theme().mono_font_family.clone()),
            )
    }

    fn list(&self, list: List, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (add, what, first) = match list {
            List::Params => ("Add parameter", "parameter", "Key"),
            List::Headers => ("Add header", "header", "Name"),
            List::Fields => ("Add field", "field", "Name"),
        };
        let border = cx.theme().border;
        let quiet = cx.theme().muted_foreground;
        let mono = cx.theme().mono_font_family.clone();
        // A line between the cells and under each row, as in a table
        let table_row = |on: AnyElement, name: AnyElement, value: AnyElement| {
            let cell = || h_flex().h_full().border_l_1().border_color(border);
            h_flex()
                .h(px(34.))
                .border_t_1()
                .border_color(border)
                .child(h_flex().w(px(36.)).flex_none().justify_center().child(on))
                .child(cell().w(relative(0.38)).flex_none().child(name))
                .child(cell().flex_1().min_w_0().child(value))
        };
        let rows = self.rows[list as usize]
            .iter()
            .zip(self.entries(list))
            .enumerate()
            .map(|(index, (row, entry))| {
                let name = text(entry, "name").to_string();
                // A path parameter gets its name from the address, and can't be left out
                let is_path = list == List::Params && text(entry, "type") == "path";
                let on = if is_path {
                    div()
                        .text_xs()
                        .text_color(quiet)
                        .child("/:")
                        .into_any_element()
                } else {
                    Checkbox::new(("on", index))
                        .checked(is_on(entry))
                        .accessibility_label(format!("Send the {what} {name}"))
                        .on_change(cx.listener(move |this, is_on: &bool, window, cx| {
                            this.change(list, |entries| switch(&mut entries[index], *is_on));
                            this.changed(None, window, cx);
                        }))
                        .into_any_element()
                };
                let input = Input::new(&row.name)
                    .appearance(false)
                    .disabled(is_path)
                    .aria_label(format!("Name of the {what} {}", index + 1))
                    .font_family(mono.clone());
                let value = Input::new(&row.value)
                    .appearance(false)
                    .aria_label(format!("Value of the {what} {name}"))
                    .flex_1()
                    .min_w_0()
                    .font_family(mono.clone());
                let remove = (!is_path).then(|| {
                    Button::new(("remove", index))
                        .ghost()
                        .small()
                        .icon(IconName::Close)
                        .accessibility_label(format!("Remove the {what} {name}"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.change(list, |entries| drop(entries.remove(index)));
                            this.changed(None, window, cx);
                        }))
                });
                let value = h_flex().w_full().pr_1().child(value).children(remove);
                table_row(on, input.into_any_element(), value.into_any_element())
            });
        let rows: Vec<_> = rows.collect();
        let title = |text: &'static str| div().px_3().child(text).into_any_element();
        let head = table_row(div().into_any_element(), title(first), title("Value"));
        // The empty row at the end becomes one to type in
        let empty = table_row(div().into_any_element(), title(first), title("Value"))
            .id("add")
            .text_color(quiet)
            .role(Role::Button)
            .aria_label(add)
            .tab_index(0)
            .cursor_pointer()
            .hover(|row| row.bg(cx.theme().muted))
            .on_click(cx.listener(move |this, _, window, cx| this.add(list, window, cx)));
        let table = v_flex()
            .border_1()
            .border_t_0()
            .border_color(border)
            .rounded(cx.theme().radius)
            .overflow_hidden()
            .child(head.text_color(quiet))
            .children(rows)
            .child(empty);
        let secret = self
            .entries(list)
            .iter()
            .find(|entry| list == List::Headers && is_secret(entry));
        v_flex()
            .size_full()
            .children(secret.map(|entry| {
                let text = format!("The value of {} is saved in the file, where everyone with the project can read it.", text(entry, "name"));
                message(text, cx)
            }))
            .child(
                v_flex()
                    .id(what)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_3()
                    .gap_2()
                    .children((list == List::Params).then(|| div().font_semibold().child("Query parameters")))
                    .child(table),
            )
    }

    fn body(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        if self.draft.body == Body::Other {
            return v_flex().child(message(
                "PingPong can't edit this kind of body yet. Change it in the file.".into(),
                cx,
            ));
        }
        let form = cx.entity().downgrade();
        let current = self.body_kind().to_string();
        let label = BODIES
            .iter()
            .find(|(kind, _)| *kind == current)
            .map_or("No body", |(_, label)| label);
        let kinds = Button::new("body-type")
            .outline()
            .small()
            .dropdown_caret(true)
            .label(label)
            .dropdown_menu(move |menu, _, _| {
                BODIES.iter().fold(menu, |menu, (kind, label)| {
                    let form = form.clone();
                    menu.item(
                        PopupMenuItem::new(*label)
                            .checked(*kind == current)
                            .on_click(move |_, window, cx| {
                                form.update(cx, |form, cx| form.choose_body(kind, window, cx))
                                    .ok();
                            }),
                    )
                })
            });
        v_flex()
            .size_full()
            .child(h_flex().px_3().pt_3().child(kinds))
            .child(div().flex_1().min_h_0().child(match self.draft.body {
                Body::Form(_) => self.list(List::Fields, cx).into_any_element(),
                Body::Text { .. } => editor(&self.body, "Request body").into_any_element(),
                _ => div().into_any_element(),
            }))
    }
}

pub fn editor(state: &Entity<EditorState>, label: &'static str) -> Editor {
    Editor::new(state)
        .appearance(false)
        .aria_label(label)
        .size_full()
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = |list: List| match self
            .entries(list)
            .iter()
            .filter(|entry| is_on(entry))
            .count()
        {
            0 => String::new(),
            count => format!(" {count}"),
        };
        let tabs = [
            format!("Params{}", count(List::Params)),
            format!("Auth{}", if self.has_auth() { " •" } else { "" }),
            format!("Headers{}", count(List::Headers)),
            "Body".into(),
            match self.draft.checks.len() + self.draft.saves.len() {
                0 => "After response".into(),
                count => format!("After response {count}"),
            },
            "File".into(),
        ];
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .h(px(36.))
                    .flex_none()
                    .px_3()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        TabBar::new("request-parts")
                            .underline()
                            .small()
                            .flex_1()
                            .selected_index(self.section)
                            .on_click(cx.listener(|this, index: &usize, _, cx| {
                                this.section = *index;
                                cx.notify();
                            }))
                            .children(tabs),
                    ),
            )
            .child(div().flex_1().min_h_0().map(|view| match self.section {
                0 => view.child(self.list(List::Params, cx)),
                1 => view.child(self.auth(cx)),
                2 => view.child(self.list(List::Headers, cx)),
                3 => view.child(self.body(cx)),
                4 => view.child(self.after(cx)),
                _ => view.child(editor(&self.file, "Request file").readonly(true)),
            }))
    }
}
