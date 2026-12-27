//! The parts of the form for the login, and for what happens after the response

use std::collections::HashMap;

use gpui_kit::component::button::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, IconName, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::{Value, json};

use super::{CONTROL, Form};
use crate::checks::{self, BODY, HEADER, KINDS, STATUS, TIME};
use crate::draft::{Entry, text};
use crate::window::message;

/// The type in the file, and what people call it
const TYPES: [(&str, &str); 6] = [
    ("", "No auth"),
    ("inherit", "From its folder or collection"),
    ("bearer", "Bearer token"),
    ("basic", "Basic auth"),
    ("apikey", "API key"),
    ("oauth2", "OAuth 2.0"),
];

/// What can be typed for each type: the name, its place in the file, an example, and whether it is secret
const FIELDS: [(&str, &str, &str, &str, bool); 9] = [
    ("bearer", "Token", "/token", "{{token}}", true),
    ("basic", "User name", "/username", "", false),
    ("basic", "Password", "/password", "{{password}}", true),
    ("apikey", "Name", "/key", "X-Api-Key", false),
    ("apikey", "Key", "/value", "{{api_key}}", true),
    (
        "oauth2",
        "Token address",
        "/accessTokenUrl",
        "https://id.example.com/token",
        false,
    ),
    ("oauth2", "Client ID", "/credentials/clientId", "", false),
    (
        "oauth2",
        "Client secret",
        "/credentials/clientSecret",
        "{{client_secret}}",
        true,
    ),
    (
        "oauth2",
        "Scope",
        "/scope",
        "orders:read orders:write",
        false,
    ),
];

/// What an input changes
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Field {
    /// Its place in `FIELDS`
    Auth(usize),
    CheckPlace(usize),
    CheckValue(usize),
    SaveName(usize),
    SavePlace(usize),
}

pub struct Typed {
    input: Entity<InputState>,
    is_masked: bool,
    _subscription: Subscription,
}
pub type Inputs = HashMap<Field, Typed>;

fn kind(auth: &Value) -> &str {
    auth.as_str().or(auth["type"].as_str()).unwrap_or_default()
}

fn new_auth(kind: &str) -> Value {
    match kind {
        "" => Value::Null,
        "inherit" => "inherit".into(),
        "bearer" => json!({ "type": kind, "token": "" }),
        "basic" => json!({ "type": kind, "username": "", "password": "" }),
        "apikey" => json!({ "type": kind, "key": "", "value": "", "placement": "header" }),
        // Bruno doesn't send the token without `tokenConfig`
        _ => json!({
            "type": kind,
            "flow": "client_credentials",
            "accessTokenUrl": "",
            "credentials": { "clientId": "", "clientSecret": "" },
            "scope": "",
            "tokenConfig": { "placement": { "header": "Bearer" } }
        }),
    }
}

fn expression_of(save: &Entry) -> &str {
    save.get("selector")
        .and_then(|selector| selector["expression"].as_str())
        .unwrap_or_default()
}

fn name_of(save: &Entry) -> &str {
    save.get("variable")
        .and_then(|variable| variable["name"].as_str())
        .unwrap_or_default()
}

fn set(entry: &mut Entry, part: &str, field: &str, value: &str) {
    let part = entry.entry(part).or_insert_with(|| json!({}));
    if let Some(part) = part.as_object_mut() {
        part.insert(field.into(), value.into());
    }
}

impl Form {
    pub(super) fn has_auth(&self) -> bool {
        !self.draft.auth.is_null()
    }

    /// Every input that the draft needs now, with its text, an example, and whether it is hidden
    fn needed(&self) -> Vec<(Field, String, &'static str, bool)> {
        let auth = &self.draft.auth;
        let fields = FIELDS.iter().enumerate();
        let fields = fields.filter(|(_, field)| field.0 == kind(auth));
        let mut needed: Vec<_> = fields
            .map(|(index, (_, _, place, example, is_secret))| {
                let value = auth.pointer(place).and_then(Value::as_str);
                let value = value.unwrap_or_default().to_string();
                // The name of a variable is no secret
                let is_masked = *is_secret && !value.is_empty() && !value.starts_with("{{");
                (Field::Auth(index), value, *example, is_masked)
            })
            .collect();
        for (index, check) in self.draft.checks.iter().enumerate() {
            let expression = text(check, "expression");
            let example = match checks::kind_of(expression) {
                Some(HEADER) => Some("content-type"),
                Some(BODY) => Some("$.user.id"),
                _ => None,
            };
            if let Some(example) = example {
                let place = checks::place(expression);
                needed.push((Field::CheckPlace(index), place, example, false));
            }
            if checks::needs_value(text(check, "operator")) {
                let value = checks::expected(check).to_string();
                needed.push((Field::CheckValue(index), value, "Value", false));
            }
        }
        for (index, save) in self.draft.saves.iter().enumerate() {
            needed.push((
                Field::SaveName(index),
                name_of(save).into(),
                "order_id",
                false,
            ));
            let expression = expression_of(save);
            let example = match checks::kind_of(expression) {
                Some(HEADER) => "location",
                Some(BODY) => "$.id",
                _ => continue,
            };
            let place = checks::place(expression);
            needed.push((Field::SavePlace(index), place, example, false));
        }
        needed
    }

    fn typed(&mut self, field: Field, new: &str) {
        match field {
            Field::Auth(index) => {
                let (_, _, place, ..) = FIELDS[index];
                let mut at = &mut self.draft.auth;
                for step in place.trim_start_matches('/').split('/') {
                    if !at.is_object() {
                        *at = json!({});
                    }
                    at = &mut at[step];
                }
                *at = new.into();
            }
            Field::CheckPlace(index) => {
                if let Some(check) = self.draft.checks.get_mut(index) {
                    let kind = checks::kind_of(text(check, "expression"));
                    let expression = checks::expression(kind, new, "res.text");
                    checks::change(check, "expression", &expression);
                }
            }
            Field::CheckValue(index) => {
                if let Some(check) = self.draft.checks.get_mut(index) {
                    checks::change(check, "value", new);
                }
            }
            Field::SaveName(index) => {
                if let Some(save) = self.draft.saves.get_mut(index) {
                    set(save, "variable", "name", new.trim());
                }
            }
            Field::SavePlace(index) => {
                if let Some(save) = self.draft.saves.get_mut(index) {
                    let kind = checks::kind_of(expression_of(save));
                    let expression = checks::expression(kind, new, "res.body");
                    set(save, "selector", "expression", &expression);
                }
            }
        }
    }

    /// Makes the inputs show the draft, except the one that somebody is typing in
    pub(super) fn sync_extras(
        &mut self,
        typing: Option<EntityId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let needed = self.needed();
        self.inputs
            .retain(|field, _| needed.iter().any(|(other, ..)| other == field));
        for (field, value, example, is_masked) in needed {
            let typed = self.inputs.entry(field).or_insert_with(|| {
                let input = cx.new(|cx| InputState::new(window, cx).masked(is_masked));
                let subscription = cx.subscribe_in(
                    &input,
                    window,
                    move |this, input, event: &InputEvent, window, cx| {
                        if matches!(event, InputEvent::Change) {
                            let new = input.read(cx).value().to_string();
                            this.typed(field, &new);
                            this.changed(Some(input.entity_id()), window, cx);
                        }
                    },
                );
                Typed {
                    input,
                    is_masked,
                    _subscription: subscription,
                }
            });
            let turns = typed.is_masked != is_masked;
            typed.is_masked = is_masked;
            let is_typing = typing == Some(typed.input.entity_id());
            typed.input.update(cx, |input, cx| {
                input.set_placeholder(example, window, cx);
                if turns {
                    input.set_masked(is_masked, window, cx);
                }
                if !is_typing && *input.value() != *value {
                    input.set_value(value, window, cx);
                }
            });
        }
    }

    fn input(&self, field: Field, label: String, cx: &App) -> Option<Input> {
        let typed = self.inputs.get(&field)?;
        let is_secret = matches!(field, Field::Auth(index) if FIELDS[index].4);
        Some(
            Input::new(&typed.input)
                .min_h(CONTROL)
                .aria_label(label)
                .font_family(cx.theme().mono_font_family.clone())
                .when(is_secret, |input| input.mask_toggle()),
        )
    }

    fn picker(
        id: impl Into<ElementId>,
        label: String,
        current: String,
        choices: Vec<(String, String)>,
        pick: impl Fn(&mut Self, &str) + Clone + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let form = cx.entity().downgrade();
        let shown = choices.iter().find(|(value, _)| *value == current);
        let shown = shown.map_or(current.clone(), |(_, name)| name.clone());
        Button::new(id)
            .h(CONTROL)
            .outline()
            .dropdown_caret(true)
            .accessibility_label(format!("{label}: {shown}"))
            .child(shown)
            .dropdown_menu(move |menu, _, _| {
                choices.iter().fold(menu, |menu, (value, name)| {
                    let (form, value, pick) = (form.clone(), value.clone(), pick.clone());
                    let item = PopupMenuItem::new(name.clone()).checked(value == current);
                    menu.item(item.on_click(move |_, window, cx| {
                        form.update(cx, |form, cx| {
                            pick(form, &value);
                            form.changed(None, window, cx);
                        })
                        .ok();
                    }))
                })
            })
            .into_any_element()
    }

    pub(super) fn auth(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let quiet = cx.theme().muted_foreground;
        let auth = &self.draft.auth;
        let current = kind(auth).to_string();
        let is_settings = self.is_settings();
        // A collection or folder without its own leaves it to what is around it
        let choices = TYPES
            .iter()
            .filter(|(value, _)| !is_settings || *value != "inherit");
        let choices = choices.map(|(value, name)| (value.to_string(), name.to_string()));
        let types = Self::picker(
            "auth-type",
            "Type of authorization".into(),
            current.clone(),
            choices.collect(),
            |form, kind| {
                if kind == self::kind(&form.draft.auth) {
                    return;
                }
                // What was typed for another type is still there when somebody comes back to it
                let old = std::mem::take(&mut form.draft.auth);
                let new = form.auths.remove(kind).unwrap_or_else(|| new_auth(kind));
                form.auths.insert(self::kind(&old).into(), old);
                form.draft.auth = new;
            },
            cx,
        );
        let fields = FIELDS.iter().enumerate();
        let fields = fields.filter(|(_, field)| field.0 == current);
        let mut open = Vec::new();
        let rows = fields.filter_map(|(index, (_, label, place, _, is_secret))| {
            let value = auth
                .pointer(place)
                .and_then(Value::as_str)
                .unwrap_or_default();
            if *is_secret && !value.is_empty() && !value.contains("{{") {
                open.push(*label);
            }
            let input = self.input(Field::Auth(index), label.to_string(), cx)?;
            Some(
                v_flex()
                    .gap_1()
                    .child(div().text_color(quiet).child(*label))
                    .child(input),
            )
        });
        let rows: Vec<_> = rows.collect();
        let placement = (current == "apikey").then(|| {
            let choices = [("header", "In a header"), ("query", "In the address")];
            Self::picker(
                "placement",
                "Where to send the key".into(),
                auth["placement"].as_str().unwrap_or_default().into(),
                choices
                    .map(|(value, name)| (value.into(), name.into()))
                    .into(),
                |form, value| form.draft.auth["placement"] = value.into(),
                cx,
            )
        });
        let note = match current.as_str() {
            "" if is_settings => Some("Nothing is set here."),
            "" => Some("The request is sent without a login."),
            "inherit" => Some(
                "It uses the login of its folder, or else of its collection. In a request that isn't saved yet, there is none.",
            ),
            "oauth2" if auth["flow"] != "client_credentials" => Some(
                "This login needs a browser, which PingPong for Mac can't do yet. The request can't be sent.",
            ),
            "oauth2" => Some(
                "PingPong asks for a token with the client's own secret, and sends it with the request.",
            ),
            _ if rows.is_empty() => {
                Some("PingPong can't send this kind of login. It stays in the file as it is.")
            }
            _ => None,
        };
        v_flex()
            .size_full()
            .children(open.first().map(|label| {
                let text = format!("{label} is saved in the file, where everyone with the project can read it. Put it in a secret variable of an environment instead, and write its name here, such as {{{{token}}}}.");
                message(text, cx)
            }))
            .child(
                v_flex()
                    .id("auth")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_3()
                    .gap_3()
                    .child(h_flex().child(types))
                    .children(rows)
                    .children(placement.map(|picker| h_flex().child(picker)))
                    .children(note.map(|note| div().text_color(quiet).child(note))),
            )
    }

    pub(super) fn after(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let quiet = cx.theme().muted_foreground;
        let remove = |id: &'static str, index: usize, label: String| {
            Button::new((id, index))
                .size(CONTROL)
                .ghost()
                .icon(IconName::Close)
                .accessibility_label(label)
        };
        let mut checks_shown = Vec::new();
        for (index, check) in self.draft.checks.iter().enumerate() {
            let (expression, operator) = (text(check, "expression"), text(check, "operator"));
            let kind = checks::kind_of(expression);
            let name = format!("Check {}", index + 1);
            let kinds = KINDS
                .iter()
                .map(|(kind, _)| (kind.to_string(), kind.to_string()));
            let mut kinds: Vec<_> = kinds.collect();
            if kind.is_none() {
                kinds.push((expression.into(), expression.into()));
            }
            let what = Self::picker(
                ("check-kind", index),
                format!("{name}: what to check"),
                kind.unwrap_or(expression).into(),
                kinds,
                move |form, kind| {
                    let is_known = [STATUS, HEADER, BODY, TIME].contains(&kind);
                    if let Some(check) = form.draft.checks.get_mut(index).filter(|_| is_known) {
                        *check = checks::new_check(kind);
                    }
                },
                cx,
            );
            let condition = Self::picker(
                ("condition", index),
                format!("{name}: condition"),
                operator.into(),
                checks::conditions(kind, operator),
                move |form, operator| {
                    if let Some(check) = form.draft.checks.get_mut(index) {
                        checks::change(check, "operator", operator);
                    }
                },
                cx,
            );
            let place = self.input(Field::CheckPlace(index), format!("{name}: place"), cx);
            let value = self.input(
                Field::CheckValue(index),
                format!("{name}: expected value"),
                cx,
            );
            let remove = remove("remove-check", index, format!("Remove check {}", index + 1))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.draft.checks.remove(index);
                    this.changed(None, window, cx);
                }));
            checks_shown.push(
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .flex_wrap()
                            .gap_2()
                            .child(what)
                            .children(place.map(|input| div().w(px(140.)).child(input)))
                            .child(condition)
                            .children(
                                value.map(|input| div().flex_1().min_w(px(90.)).child(input)),
                            ),
                    )
                    .child(remove),
            );
        }
        let mut saves_shown = Vec::new();
        for (index, save) in self.draft.saves.iter().enumerate() {
            let expression = expression_of(save);
            let kind = checks::kind_of(expression);
            let label = format!("Value {}", index + 1);
            let mut places: Vec<_> = [BODY, HEADER, STATUS]
                .map(|kind| (kind.to_string(), kind.to_string()))
                .into();
            let current = kind.unwrap_or(expression);
            if !places.iter().any(|(place, _)| place == current) {
                places.push((current.into(), current.into()));
            }
            let from = Self::picker(
                ("save-from", index),
                format!("{label}: where it is"),
                current.into(),
                places,
                move |form, kind| {
                    let start = match kind {
                        BODY => "res.body",
                        HEADER => "res.headers['']",
                        STATUS => "res.status",
                        _ => return,
                    };
                    if let Some(save) = form.draft.saves.get_mut(index) {
                        set(save, "selector", "expression", start);
                    }
                },
                cx,
            );
            let name = self.input(
                Field::SaveName(index),
                format!("{label}: name of the variable"),
                cx,
            );
            let place = self.input(Field::SavePlace(index), format!("{label}: place"), cx);
            let remove = remove("remove-save", index, format!("Remove value {}", index + 1))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.draft.saves.remove(index);
                    this.changed(None, window, cx);
                }));
            let written = name_of(save);
            let is_fine = |letter: char| letter.is_ascii_alphanumeric() || "_.-".contains(letter);
            let problem = (!written.chars().all(is_fine))
                .then_some("Names can have letters, numbers, dots, dashes and underscores.");
            let about =
                |text: &'static str| div().w(px(56.)).flex_none().text_color(quiet).child(text);
            saves_shown.push(
                h_flex()
                    .items_start()
                    .gap_2()
                    .p_3()
                    .border_1()
                    .border_color(cx.theme().border)
                    .rounded(cx.theme().radius)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .child(h_flex().gap_2().child(about("Save as")).children(name))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(about("From"))
                                    .child(from)
                                    .children(place),
                            )
                            .children(problem.map(|text| {
                                div().text_color(cx.theme().danger_foreground).child(text)
                            })),
                    )
                    .child(remove),
            );
        }
        let add = |id: &'static str, label: &'static str| {
            Button::new(id)
                .h(CONTROL)
                .outline()
                .icon(IconName::Plus)
                .label(label)
        };
        let heading = |title: &'static str, note: &'static str| {
            v_flex()
                .child(div().font_semibold().child(title))
                .child(div().text_color(quiet).child(note))
        };
        v_flex()
            .id("after")
            .size_full()
            .overflow_y_scroll()
            .p_3()
            .gap_3()
            .child(heading(
                "Checks",
                "Run after each response, and when the collection runs.",
            ))
            .children(checks_shown)
            .child(
                h_flex().child(add("add-check", "Add a check").on_click(cx.listener(
                    |this, _, window, cx| {
                        this.draft.checks.push(checks::new_check(STATUS));
                        this.changed(None, window, cx);
                    },
                ))),
            )
            .child(div().h_1())
            .child(heading(
                "Save values",
                "For the requests after this one. They are kept until you close the project.",
            ))
            .children(saves_shown)
            .child(
                h_flex().child(add("add-save", "Save a value").on_click(cx.listener(
                    |this, _, window, cx| {
                        this.draft.saves.push(checks::new_save());
                        this.changed(None, window, cx);
                        let last = Field::SaveName(this.draft.saves.len() - 1);
                        if let Some(typed) = this.inputs.get(&last) {
                            typed.input.update(cx, |input, cx| input.focus(window, cx));
                        }
                    },
                ))),
            )
    }
}
