//! Detalhes de um download, abertos na própria linha da lista.

use std::sync::Arc;

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{Context, Div, ParentElement, SharedString, Styled, px, rgb};

use super::Desktop;
use super::components::{Inactive, column, detail_row, outline_button, row};
use super::theme::{SETTING_CONTROL_HEIGHT, SURFACE};
use crate::format;
use crate::model::{Download, FileState, Format, Status};

impl Desktop {
    /// Continuação da linha aberta: mesma superfície, com o texto alinhado ao título (`indent`).
    pub(super) fn row_details(&self, item: &Download, indent: f32, cx: &Context<Self>) -> Div {
        let id = item.id;
        let id_u64 = id.cast_unsigned();
        let resolution = (item.format == Format::Video)
            .then(|| item.height.map(format::height_label))
            .flatten();
        let format = match resolution {
            Some(resolution) => format!("{}, {resolution}", item.format.name()),
            None => item.format.name().to_owned(),
        };
        let size = match item.file {
            FileState::Present(bytes) => Some(format::size(bytes)),
            _ => None,
        };
        let date = item
            .finished_at
            .or(item.created_at)
            .map(|time| format::date_time(time, self.snapshot.utc_offset));
        // The other states already offer a new attempt on the row itself.
        let completed =
            matches!(item.status, Status::Completed(_)) && item.file != FileState::Missing;

        column()
            .pt_1()
            .pb(px(14.))
            .pl(px(indent))
            .pr_3()
            .rounded_b(px(10.))
            .bg(rgb(SURFACE))
            .child(
                column()
                    .gap(px(6.))
                    .child(detail_row("Formato", format))
                    .when_some(size, |rows, size| rows.child(detail_row("Tamanho", size)))
                    .when_some(date, |rows, date| rows.child(detail_row("Data", date)))
                    .child(detail_row(
                        "Pasta",
                        item.folder.to_string_lossy().into_owned(),
                    ))
                    .child(detail_row(
                        "Link",
                        SharedString::from(Arc::clone(&item.url)),
                    )),
            )
            .child(
                row()
                    .flex_wrap()
                    .child(
                        outline_button(("details-copy-link", id_u64), "Copiar link")
                            .h(px(SETTING_CONTROL_HEIGHT))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.copy_download_link(id, cx);
                            })),
                    )
                    .when(completed, |buttons| {
                        buttons.child(
                            outline_button(("details-redownload", id_u64), "Baixar de novo")
                                .h(px(SETTING_CONTROL_HEIGHT))
                                .inactive(!self.ready())
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.redownload(id, completed, cx);
                                })),
                        )
                    }),
            )
    }
}
