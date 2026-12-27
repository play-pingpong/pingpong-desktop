//! Requests and folders with checkboxes. The one of a folder is for everything in it.

use std::collections::BTreeSet;

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{ActiveTheme as _, StyledExt as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::method_label;
use crate::project::{Kind, Node};

#[derive(Clone, PartialEq)]
struct Row {
    id: String,
    name: String,
    /// Nothing for a folder
    method: Option<String>,
    depth: usize,
}

pub struct Picker {
    rows: Vec<Row>,
    /// The ids of the requests that aren't chosen
    pub left_out: BTreeSet<String>,
}

/// Somebody chose something else
pub struct Picked;
impl EventEmitter<Picked> for Picker {}

impl Picker {
    pub fn new(nodes: &[Node], left_out: BTreeSet<String>) -> Self {
        let mut picker = Picker {
            rows: Vec::new(),
            left_out,
        };
        picker.fill(nodes);
        picker
    }

    pub fn empty(nodes: &[Node]) -> Self {
        let mut picker = Picker::new(nodes, BTreeSet::new());
        picker.left_out = picker.requests(0).into_iter().collect();
        picker
    }

    /// True when there is something else to choose from now
    pub fn fill(&mut self, nodes: &[Node]) -> bool {
        let mut rows = vec![Row {
            id: String::new(),
            name: "All requests".into(),
            method: None,
            depth: 0,
        }];
        list(nodes, 1, &mut rows);
        let is_new = rows != self.rows;
        self.rows = rows;
        is_new
    }

    /// The requests in a folder, or the one in this row
    fn requests(&self, index: usize) -> Vec<String> {
        let row = &self.rows[index];
        if row.method.is_some() {
            return vec![row.id.clone()];
        }
        let inside = self.rows[index + 1..].iter();
        let inside = inside.take_while(|other| other.depth > row.depth);
        let requests = inside.filter(|other| other.method.is_some());
        requests.map(|other| other.id.clone()).collect()
    }

    pub fn count(&self) -> usize {
        self.rows.iter().filter(|row| row.method.is_some()).count()
    }

    /// The ids of the chosen ones, in their order
    pub fn chosen(&self) -> Vec<String> {
        let mut all = self.requests(0);
        all.retain(|id| !self.left_out.contains(id));
        all
    }

    /// Chooses only what is in a folder
    pub fn choose_only(&mut self, folder: &str) {
        let start = format!("{folder}/");
        let others = self.requests(0).into_iter();
        self.left_out = others.filter(|id| !id.starts_with(&start)).collect();
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.rows[index];
        let ids = self.requests(index);
        let on = ids.iter().filter(|id| !self.left_out.contains(*id)).count();
        let is_folder = row.method.is_none();
        let quiet = cx.theme().muted_foreground;
        let toggle = move |this: &mut Self, is_on: bool, cx: &mut Context<Self>| {
            for id in this.requests(index) {
                if is_on {
                    this.left_out.remove(&id);
                } else {
                    this.left_out.insert(id);
                }
            }
            cx.emit(Picked);
            cx.notify();
        };
        let is_all = on == ids.len() && on > 0;
        h_flex()
            .id(("pick", index))
            .h(px(28.))
            .w_full()
            .gap_2()
            .pr_2()
            .pl(px(4. + 20. * row.depth as f32))
            .rounded(cx.theme().radius)
            .hover(|row| row.bg(cx.theme().accent))
            .when(on == 0, |row| row.text_color(quiet))
            .child(
                Checkbox::new(("pick-box", index))
                    .checked(is_all)
                    .indeterminate(on > 0 && !is_all)
                    .accessibility_label(format!("Choose {}", row.name))
                    .on_change(cx.listener(move |this, is_on: &bool, _, cx| {
                        toggle(this, *is_on, cx);
                        cx.stop_propagation();
                    })),
            )
            .children(row.method.as_ref().map(|method| method_label(method, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(is_folder, |name| name.font_medium())
                    .child(row.name.clone()),
            )
            .on_click(cx.listener(move |this, _, _, cx| toggle(this, !is_all, cx)))
            .into_any_element()
    }
}

fn list(nodes: &[Node], depth: usize, rows: &mut Vec<Row>) {
    for Node { id, name, kind } in nodes {
        let mut add = |method| {
            rows.push(Row {
                id: id.clone(),
                name: name.clone(),
                method,
                depth,
            });
        };
        match kind {
            Kind::Request { method } => add(Some(method.clone())),
            // It can't be sent, and the results say why
            Kind::Broken => add(Some(String::new())),
            Kind::Folder(inside) => {
                add(None);
                list(inside, depth + 1, rows);
            }
        }
    }
}

impl Render for Picker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
            range.map(|index| this.row(index, cx)).collect::<Vec<_>>()
        });
        uniform_list("requests", self.rows.len(), rows).size_full()
    }
}
