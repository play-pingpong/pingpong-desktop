//! What a new project shows, while there is nothing else yet

use std::sync::{Arc, LazyLock};

use gpui_kit::assets::IconName as Icons;
use gpui_kit::component::button::*;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, StyledExt as _, h_flex, v_flex};
use gpui_kit::*;

use super::{ImportFile, List, Main, OpenFolder, Send};
use crate::form::CONTROL;
use crate::{space, system};

static BALL: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("ball.svg").to_vec(),
    ))
});

impl Main {
    pub(super) fn start(
        &self,
        id: &SharedString,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let address = self
            .form
            .update(cx, |form, cx| form.address(cx).into_any_element());
        let look = cx.listener(|this, _, window, cx| {
            this.is_first = false;
            this.show_list(List::Collections, window, cx);
            this.run(
                None,
                false,
                |opened| space::add_example(opened).map(Some),
                window,
                cx,
            );
        });
        let choose = cx.listener(|this, _, window, cx| this.choose_folder(&OpenFolder, window, cx));
        let note = "A small collection with checks, ready to send";
        let example = option(
            "example",
            IconName::BookOpen,
            "Look at an example",
            note,
            cx,
        );
        let example = example.on_click(look);
        let bring = cx.listener(|this, _, window, cx| this.ask_import(&ImportFile, window, cx));
        let note = "From Postman, or from an OpenAPI description";
        let import = option("bring", Icons::Upload, "Bring your collections", note, cx);
        let import = import.on_click(bring);
        let note = "A project that you have, or any folder for a new one";
        let folder = option("folder", IconName::FolderOpen, "Open a folder", note, cx);
        let folder = folder.on_click(choose);
        v_flex().size_full().items_center().justify_center().p_6().child(
            v_flex()
                .w_full()
                .max_w(px(560.))
                .gap_6()
                .child(img(BALL.clone()).w_full().h(px(130.)))
                .child(
                    v_flex()
                        .gap_2()
                        .child(div().text_3xl().font_bold().child("Send a request, see what comes back"))
                        .child(
                            div()
                                .text_base()
                                .text_color(cx.theme().muted_foreground)
                                .child(system::pick("Type an address and press Return. You can save the request later.","Type an address and press Enter. You can save the request later.","Type an address and press Enter. You can save the request later.")),
                        ),
                )
                .child(
                    h_flex().gap_2().child(address).child(
                        Button::new("send").h(CONTROL)
                            .primary()
                            .label("Send")
                            .loading(self.sending.contains_key(id))
                            .on_click(cx.listener(|this, _, window, cx| this.send(&Send, window, cx))),
                    ),
                )
                .child(
                    v_flex()
                        .border_1()
                        .border_color(cx.theme().border)
                        .rounded(cx.theme().radius)
                        .child(example)
                        .child(div().h_px().bg(cx.theme().border))
                        .child(import)
                        .child(div().h_px().bg(cx.theme().border))
                        .child(folder),
                ),
        )
    }
}

fn option(
    id: &'static str,
    icon: impl Into<Icon>,
    title: &'static str,
    note: &'static str,
    cx: &App,
) -> Button {
    let quiet = cx.theme().muted_foreground;
    Button::new(id)
        .ghost()
        .w_full()
        .h(px(60.))
        .px_3()
        .accessibility_label(title)
        .child(
            h_flex()
                .w_full()
                .gap_3()
                .child(div().text_color(quiet).child(icon.into()))
                .child(
                    v_flex()
                        .flex_1()
                        .items_start()
                        .child(div().font_medium().child(title))
                        .child(div().text_color(quiet).child(note)),
                )
                .child(div().text_color(quiet).child(IconName::ChevronRight)),
        )
}
