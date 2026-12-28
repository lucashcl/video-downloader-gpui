//! Modal de detalhes do download.

use std::sync::Arc;

use gpui_kit::component::IconName;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Context, Div, FontWeight, InteractiveElement, KeyDownEvent, ParentElement, SharedString,
    Stateful, StatefulInteractiveElement, Styled, div, px, rgb,
};

use super::Desktop;
use super::components::{
    column, detail_row, icon_button, modal_backdrop, modal_dialog, muted, outline_button, row,
};
use super::theme::TEXT;
use crate::format;
use crate::model::{Download, FileState, Format};

#[derive(Clone)]
pub(super) struct DownloadDetails {
    title: SharedString,
    url: Arc<str>,
    format: &'static str,
    resolution: Option<String>,
    size: Option<String>,
    date_time: Option<String>,
}

impl Desktop {
    pub(super) fn details_for(&self, item: &Download) -> DownloadDetails {
        DownloadDetails {
            title: item.title.clone().map_or_else(
                || SharedString::from(Arc::clone(&item.url)),
                SharedString::from,
            ),
            url: Arc::clone(&item.url),
            format: item.format.name(),
            resolution: (item.format == Format::Video)
                .then(|| item.height.map(format::height_label))
                .flatten(),
            size: match item.file {
                FileState::Present(bytes) => Some(format::size(bytes)),
                _ => None,
            },
            date_time: item
                .finished_at
                .or(item.created_at)
                .map(|ts| format::date_time(ts, self.snapshot.utc_offset)),
        }
    }

    pub(super) fn details_modal(
        &self,
        details: &DownloadDetails,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let copy_url = Arc::clone(&details.url);

        modal_backdrop("details-backdrop", &self.details_focus, 0.6)
            .on_click(cx.listener(|view, _, _, cx| {
                view.details = None;
                cx.notify();
            }))
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    view.details = None;
                    cx.notify();
                }
            }))
            .child(
                modal_dialog("details-dialog", 480.)
                    .p_5()
                    .gap_4()
                    .child(
                        row()
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Detalhes do download"),
                            )
                            .child(
                                icon_button(
                                    "close-details-x",
                                    "Fechar detalhes",
                                    IconName::Close.into(),
                                    36.,
                                )
                                .on_click(cx.listener(
                                    |view, _, _, cx| {
                                        view.details = None;
                                        cx.notify();
                                    },
                                )),
                            ),
                    )
                    .child(detail_row("Título", details.title.clone()))
                    .child(detail_row("Formato", details.format))
                    .when_some(details.resolution.clone(), |dialog, resolution| {
                        dialog.child(detail_row("Resolução", resolution))
                    })
                    .when_some(details.size.clone(), |dialog, size| {
                        dialog.child(detail_row("Tamanho", size))
                    })
                    .when_some(details.date_time.clone(), |dialog, date_time| {
                        dialog.child(detail_row("Data", date_time))
                    })
                    .child(
                        column().gap_0().child(muted("URL de origem")).child(
                            div()
                                .text_sm()
                                .text_color(rgb(TEXT))
                                .child(SharedString::from(Arc::clone(&details.url))),
                        ),
                    )
                    .child(
                        row()
                            .justify_end()
                            .gap_2()
                            .pt_1()
                            .child(outline_button("details-copy-link", "Copiar link").on_click(
                                cx.listener(move |view, _, _, cx| {
                                    view.copy_link(copy_url.to_string(), cx);
                                }),
                            ))
                            .child(outline_button("details-close", "Fechar").on_click(
                                cx.listener(|view, _, _, cx| {
                                    view.details = None;
                                    cx.notify();
                                }),
                            )),
                    ),
            )
    }
}
