//! Modal de prévia/confirmação de download e seleção de formato/resolução.

use std::time::Duration;

use gpui_kit::component::IconName;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::radio::Radio;
use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Context, Div, FontWeight, Hsla, InteractiveElement, KeyDownEvent, ParentElement, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Window, div, px, relative, rgb,
};

use super::components::{
    app_icon, column, eyebrow, icon_button, modal_backdrop, modal_dialog, muted, outline_button,
    pill_tag, preview_thumbnail, primary, row, segment, segmented, shared_cow,
};
use super::theme::{ACCENT, BORDER, ERROR, INSET, MUTED, OUTLINE, TEXT};
use super::{Desktop, Page};
use crate::assets::AppIcon;
use crate::format;
use crate::model::{
    Choice, DefaultQuality, Format, Preview, QualityOption, previewable, recommended_height,
    video_url,
};
use crate::worker::Request;

impl Desktop {
    /// Consulta título, miniatura e duração quando o campo tem um link completo.
    pub(super) fn schedule_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let link = self.link(cx);
        self.link_valid = video_url(&link).is_ok();
        let known = self
            .snapshot
            .preview
            .as_ref()
            .is_some_and(|(key, _)| *key == link);
        if known && self.page == Page::Downloads {
            self.preview_focus.focus(window, cx);
        }
        self.preview_task =
            (self.link_valid && previewable(&link) && !known && self.ready()).then(|| {
                cx.spawn_in(window, async move |view, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                    let _ = view.update(cx, |view, cx| {
                        if view.link(cx) == link {
                            view.send(Request::Preview(link), cx);
                        }
                    });
                })
            });
        cx.notify();
    }

    pub(super) fn default_quality(&self) -> DefaultQuality {
        self.current_settings()
            .map_or(DefaultQuality::Ask, |settings| settings.default_quality)
    }

    /// Prévia do link no campo, quando já foi consultada.
    pub(super) fn preview_of(&self, link: &str) -> Option<&Preview> {
        self.snapshot
            .preview
            .as_ref()
            .filter(|(key, _)| !link.is_empty() && *key == link)
            .map(|(_, preview)| preview)
    }

    /// Resoluções para escolher na prévia: só para vídeo com a qualidade padrão "Perguntar".
    fn qualities<'a>(&self, preview: Option<&'a Preview>) -> Option<&'a [QualityOption]> {
        if self.format != Format::Video || self.default_quality() != DefaultQuality::Ask {
            return None;
        }
        match preview {
            Some(Preview::Ready(info)) => info
                .qualities
                .as_deref()
                .filter(|options| !options.is_empty()),
            _ => None,
        }
    }

    /// Altura máxima do download: a fixada em Configurações, a escolhida na prévia ou a
    /// recomendada. `None` baixa a melhor disponível.
    fn chosen_height(&self, link: &str) -> Option<u32> {
        if self.format != Format::Video {
            return None;
        }
        let default = self.default_quality();
        if default != DefaultQuality::Ask {
            return default.max_height();
        }
        let options = self.qualities(self.preview_of(link))?;
        self.quality
            .as_ref()
            .filter(|(key, height)| {
                key == link && options.iter().any(|option| option.height == *height)
            })
            .map(|(_, height)| *height)
            .or_else(|| recommended_height(options))
    }

    fn download_label(&self, link: &str) -> SharedString {
        match (self.format, self.chosen_height(link)) {
            (Format::Audio, _) => "Baixar áudio".into(),
            (Format::Video, Some(height)) => {
                format!("Baixar {}", format::height_label(height)).into()
            }
            (Format::Video, None) => "Baixar vídeo".into(),
        }
    }

    fn cancel_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.preview_task = None;
        self.set_link("", window, cx);
    }

    pub(super) fn start_download(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let link = self.link(cx);
        if !self.ready() || video_url(&link).is_err() {
            return;
        }
        let choice = Choice {
            format: self.format,
            max_height: self.chosen_height(&link),
            subtitles: self.subtitles && self.format == Format::Video,
        };
        if self.send(Request::Enqueue(link, choice), cx) {
            self.preview_task = None;
            self.set_link("", window, cx);
        }
    }

    fn format_picker(&self, cx: &Context<Self>) -> Div {
        segmented([Format::Video, Format::Audio].map(|format| {
            segment(
                SharedString::from(format!("format-{}", format.label())),
                format.name(),
                self.format == format,
            )
            .flex_1()
            .on_click(cx.listener(move |view, _, _, cx| {
                view.format = format;
                cx.notify();
            }))
        }))
    }

    /// Cabeçalho de mídia do modal: miniatura 16:9 com duração, título e autor.
    fn preview_media(&self, preview: &Preview) -> Div {
        let (image, duration, loading) = match preview {
            Preview::Loading => (None, None, true),
            Preview::Ready(info) => (
                self.snapshot.thumbnail(info.thumbnail_url.as_deref()),
                info.duration,
                false,
            ),
            Preview::Failed(_) => (None, None, false),
        };
        let info_col = match preview {
            Preview::Loading => column()
                .gap_2()
                .flex_1()
                .min_w_0()
                .child(Skeleton::new().h(px(18.)).w(relative(0.92)).rounded_sm())
                .child(Skeleton::new().h(px(14.)).w(relative(0.55)).rounded_sm())
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(OUTLINE))
                        .child("Buscando informações do vídeo…"),
                ),
            Preview::Ready(info) => {
                let title = SharedString::from(info.title.clone());
                let title_tip = title.clone();
                column()
                    .gap_1()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .id("preview-title")
                            .text_size(px(15.))
                            .line_clamp(2)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .child(title)
                            .tooltip(move |window, cx| {
                                Tooltip::new(title_tip.clone()).build(window, cx)
                            }),
                    )
                    .when_some(info.author.clone(), |col, author| {
                        col.child(
                            div()
                                .text_sm()
                                .text_color(rgb(MUTED))
                                .truncate()
                                .child(format!("Por {author}")),
                        )
                    })
            }
            Preview::Failed(error) => column()
                .gap_1()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(ERROR))
                        .child("Não foi possível obter as informações."),
                )
                .child(muted(shared_cow(format::error_summary(error))))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(OUTLINE))
                        .child("Você ainda pode tentar baixar."),
                ),
        };
        row()
            .items_start()
            .gap_3()
            .p_3()
            .rounded_lg()
            .bg(rgb(INSET))
            .border_1()
            .border_color(rgb(BORDER))
            .child(preview_thumbnail(image, duration, 160., loading))
            .child(info_col)
    }

    fn preview_folder_row(&self) -> Stateful<Div> {
        let folder = self
            .current_settings()
            .map(|settings| settings.output_folder.to_string_lossy().into_owned())
            .unwrap_or_default();
        let folder_tip = SharedString::from(folder.clone());
        row()
            .id("preview-folder")
            .gap_2()
            .px_3()
            .py_2()
            .rounded_lg()
            .bg(rgb(INSET))
            .border_1()
            .border_color(rgb(BORDER))
            .child(app_icon(AppIcon::Folder, 15.).text_color(rgb(OUTLINE)))
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(rgb(OUTLINE))
                    .child("Salvar em"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(folder),
            )
            .tooltip(move |window, cx| Tooltip::new(folder_tip.clone()).build(window, cx))
    }

    fn preview_body(&self, link: &str, preview: &Preview, cx: &Context<Self>) -> Stateful<Div> {
        let video = self.format == Format::Video;
        div()
            .id("preview-body")
            .min_h_0()
            .overflow_y_scroll()
            .child(
                column()
                    .p_5()
                    .gap_4()
                    .child(self.preview_media(preview))
                    .child(
                        column()
                            .gap_2()
                            .child(eyebrow("Formato"))
                            .child(self.format_picker(cx)),
                    )
                    .child(self.quality_section(link, preview, cx))
                    .when(video, |body| {
                        body.child(
                            Checkbox::new("subtitles")
                                .label("Baixar legendas, se existirem")
                                .checked(self.subtitles)
                                .tab_index(0)
                                .on_click(cx.listener(|view, checked: &bool, _, cx| {
                                    view.subtitles = *checked;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(self.preview_folder_row()),
            )
    }

    /// Modal de confirmação do download: mídia em destaque, opções organizadas e ações no rodapé.
    pub(super) fn preview_modal(
        &self,
        link: &str,
        preview: &Preview,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let header = row()
            .flex_shrink_0()
            .px_5()
            .pt_4()
            .pb_3()
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(
                div()
                    .flex_1()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Confirmar download"),
            )
            .child(
                icon_button("close-preview-x", "Fechar", IconName::Close.into(), 32.).on_click(
                    cx.listener(|view, _, window, cx| {
                        view.cancel_preview(window, cx);
                    }),
                ),
            );

        let footer = row()
            .flex_shrink_0()
            .justify_end()
            .gap_3()
            .px_5()
            .py_4()
            .border_t_1()
            .border_color(rgb(BORDER))
            .child(
                outline_button("cancel-preview", "Cancelar").on_click(cx.listener(
                    |view, _, window, cx| {
                        view.cancel_preview(window, cx);
                    },
                )),
            )
            .child(
                primary("confirm-download", self.download_label(link), self.ready())
                    .on_click(cx.listener(|view, _, window, cx| view.start_download(window, cx))),
            );

        modal_backdrop("preview-backdrop", &self.preview_focus, 0.65)
            .on_click(cx.listener(|view, _, window, cx| {
                view.cancel_preview(window, cx);
            }))
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        cx.stop_propagation();
                        view.cancel_preview(window, cx);
                    }
                    "enter" => {
                        cx.stop_propagation();
                        view.start_download(window, cx);
                    }
                    _ => {}
                }
            }))
            .child(
                modal_dialog("preview-dialog", 540.)
                    .max_h_full()
                    .gap_0()
                    .overflow_hidden()
                    .child(header)
                    .child(self.preview_body(link, preview, cx))
                    .child(footer),
            )
    }

    /// Qualidade do vídeo: lista para escolher ("Perguntar") ou a fixada em Configurações.
    fn quality_section(&self, link: &str, preview: &Preview, cx: &Context<Self>) -> Div {
        let section = column().gap_2().child(eyebrow("Qualidade"));
        if self.format == Format::Audio {
            return section.child(muted("MP3 · Melhor áudio disponível"));
        }
        let default = self.default_quality();
        if default != DefaultQuality::Ask {
            let quality = match default.max_height() {
                Some(height) => format!("Até {}", format::height_label(height)),
                None => "Melhor disponível".into(),
            };
            return section.child(
                row()
                    .gap_2()
                    .child(div().font_weight(FontWeight::MEDIUM).child(quality))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(OUTLINE))
                            .child("· definido em Configurações"),
                    ),
            );
        }
        if matches!(preview, Preview::Loading) {
            return section
                .children((0..3).map(|_| Skeleton::new().h(px(40.)).w_full().rounded_lg()))
                .child(muted("Buscando as resoluções disponíveis…"));
        }
        if matches!(preview, Preview::Failed(_)) {
            return section.child(muted("Melhor disponível"));
        }
        let Some(options) = self.qualities(Some(preview)) else {
            return section
                .child(div().child("Melhor disponível"))
                .child(muted("O site não informou as resoluções deste vídeo."));
        };
        let chosen = self.chosen_height(link);
        let recommended = recommended_height(options);
        section.children(options.iter().map(|option| {
            Self::quality_option(
                link,
                *option,
                chosen == Some(option.height),
                recommended == Some(option.height),
                cx,
            )
        }))
    }

    fn quality_option(
        link: &str,
        option: QualityOption,
        selected: bool,
        recommended: bool,
        cx: &Context<Self>,
    ) -> Radio {
        let label = format::height_label(option.height);
        let size = option.size.map(format::size);
        let mut name = vec![label.clone()];
        if recommended {
            name.push("recomendado".into());
        }
        name.extend(size.as_ref().map(|size| format!("cerca de {size}")));
        let name = name.join(", ");
        let link = link.to_owned();
        Radio::new(SharedString::from(format!("quality-{}", option.height)))
            .accessibility_label(name)
            .checked(selected)
            .w_full()
            .items_center()
            .px_3()
            .py_2()
            .rounded_lg()
            .border_1()
            .border_color(rgb(if selected { ACCENT } else { BORDER }))
            .when(selected, |radio| {
                radio.bg(Hsla::from(rgb(ACCENT)).opacity(0.08))
            })
            .tab_index(0)
            .on_click(cx.listener(move |view, _: &bool, _, cx| {
                view.quality = Some((link.clone(), option.height));
                cx.notify();
            }))
            .child(
                row()
                    .w_full()
                    .min_h(px(24.))
                    .child(
                        div()
                            .when(selected, |label| label.font_weight(FontWeight::SEMIBOLD))
                            .child(label),
                    )
                    .when(recommended, |row| {
                        row.child(pill_tag("Recomendado", ACCENT))
                    })
                    .child(div().flex_1())
                    .children(size.map(|size| muted(format!("~{size}")))),
            )
    }
}
