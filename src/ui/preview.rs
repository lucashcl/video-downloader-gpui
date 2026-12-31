//! Modal do link colado: prévia do vídeo, formato, resolução e confirmação do download.

use std::time::Duration;

use gpui_kit::component::Selectable;
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Context, Div, Focusable, FontWeight, Hsla, InteractiveElement, KeyDownEvent, ParentElement,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, px, relative, rgb,
};

use super::components::{
    app_icon, column, hint, modal_backdrop, modal_dialog, muted, outline_button, preview_thumbnail,
    primary, row, segment, segmented, shared_cow,
};
use super::theme::{
    ACCENT, BACKGROUND, CONTROL_BORDER, ERROR, MUTED, OUTLINE, SETTING_CONTROL_HEIGHT, SURFACE,
    TEXT,
};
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
        self.focus_link(window, cx);
    }

    /// Devolve o foco ao campo de link quando o modal fecha, para colar o próximo.
    fn focus_link(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.url.read(cx).focus_handle(cx).focus(window, cx);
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
            self.focus_link(window, cx);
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
        .h(px(SETTING_CONTROL_HEIGHT))
    }

    /// Topo do modal: miniatura 16:9 com duração, título e autor. O título do vídeo é o do modal.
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
                .child(hint("Buscando informações do vídeo…")),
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
                            .text_size(px(17.))
                            .line_clamp(2)
                            .text_ellipsis()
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
                                .text_color(rgb(MUTED))
                                .truncate()
                                .child(SharedString::from(author)),
                        )
                    })
            }
            Preview::Failed(error) => column()
                .gap_1()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(17.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(ERROR))
                        .child("Não foi possível obter as informações."),
                )
                .child(muted(shared_cow(format::error_summary(error))))
                .child(hint("Você ainda pode tentar baixar.")),
        };
        row()
            .flex_shrink_0()
            .gap_4()
            .p_4()
            // `overflow_hidden` clips to a rectangle: the band follows the dialog's corners.
            .rounded_t(px(11.))
            .bg(rgb(SURFACE))
            .child(preview_thumbnail(image, duration, 200., loading))
            .child(info_col)
    }

    fn preview_folder(&self) -> Stateful<Div> {
        let folder = self
            .current_settings()
            .map(|settings| settings.output_folder.to_string_lossy().into_owned())
            .unwrap_or_default();
        let folder_tip = SharedString::from(folder.clone());
        row()
            .id("preview-folder")
            .flex_1()
            .min_w_0()
            .child(
                app_icon(AppIcon::Folder, 15.)
                    .flex_shrink_0()
                    .text_color(rgb(OUTLINE)),
            )
            .child(muted(format!("Salvar em {folder}")).min_w_0().truncate())
            .tooltip(move |window, cx| Tooltip::new(folder_tip.clone()).build(window, cx))
    }

    fn preview_body(&self, link: &str, preview: &Preview, cx: &Context<Self>) -> Stateful<Div> {
        let video = self.format == Format::Video;
        let extras = row()
            .gap_4()
            .min_h(px(20.))
            .when(video, |extras| {
                extras.child(
                    div().flex_shrink_0().child(
                        Checkbox::new("subtitles")
                            .label("Baixar legendas, se existirem")
                            .checked(self.subtitles)
                            .tab_index(0)
                            .on_click(cx.listener(|view, checked: &bool, _, cx| {
                                view.subtitles = *checked;
                                cx.notify();
                            })),
                    ),
                )
            })
            .child(self.preview_folder().when(video, Styled::justify_end));
        div()
            .id("preview-body")
            .min_h_0()
            .overflow_y_scroll()
            .child(
                column()
                    .p_4()
                    .child(self.format_picker(cx))
                    .child(self.quality_section(link, preview, cx))
                    .child(extras),
            )
    }

    /// Modal do link colado: vídeo no topo, opções no meio e ações sempre visíveis no rodapé.
    pub(super) fn preview_modal(
        &self,
        link: &str,
        preview: &Preview,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let footer = row()
            .flex_shrink_0()
            .justify_end()
            .px_4()
            .pb_4()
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

        modal_backdrop("preview-backdrop", &self.preview_focus, 0.6)
            .p_4()
            .on_click(cx.listener(|view, _, window, cx| {
                view.cancel_preview(window, cx);
            }))
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        cx.stop_propagation();
                        view.cancel_preview(window, cx);
                    }
                    // With a control focused, Enter belongs to it: on "Cancelar" it must not
                    // start the download.
                    "enter" if view.preview_focus.is_focused(window) => {
                        cx.stop_propagation();
                        view.start_download(window, cx);
                    }
                    _ => {}
                }
            }))
            .child(
                modal_dialog("preview-dialog", 560.)
                    .max_h_full()
                    .gap_0()
                    .overflow_hidden()
                    .bg(rgb(BACKGROUND))
                    .border_color(rgb(CONTROL_BORDER))
                    .child(self.preview_media(preview))
                    .child(self.preview_body(link, preview, cx))
                    .child(footer),
            )
    }

    /// Qualidade do vídeo: opções lado a lado ("Perguntar") ou uma linha com a que será usada.
    fn quality_section(&self, link: &str, preview: &Preview, cx: &Context<Self>) -> Div {
        if self.format == Format::Audio {
            return quality_line("Melhor áudio disponível", None);
        }
        let default = self.default_quality();
        if default != DefaultQuality::Ask {
            let quality = match default.max_height() {
                Some(height) => format!("Até {}", format::height_label(height)),
                None => "Melhor qualidade disponível".into(),
            };
            return quality_line(quality, Some("Definido em Configurações"));
        }
        if matches!(preview, Preview::Loading) {
            return div().child(Skeleton::new().h(px(QUALITY_HEIGHT)).w_full().rounded_lg());
        }
        if matches!(preview, Preview::Failed(_)) {
            return quality_line("Melhor qualidade disponível", None);
        }
        let Some(options) = self.qualities(Some(preview)) else {
            return quality_line(
                "Melhor qualidade disponível",
                Some("O site não informou as resoluções"),
            );
        };
        let chosen = self.chosen_height(link);
        let recommended = recommended_height(options);
        div()
            .grid()
            .grid_cols(quality_columns(options.len()))
            .gap_2()
            .children(options.iter().map(|option| {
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
    ) -> Button {
        let label = format::height_label(option.height);
        let size = option.size.map(format::size);
        let mut name = vec![label.clone()];
        if recommended {
            name.push("recomendado".into());
        }
        name.extend(size.as_ref().map(|size| format!("cerca de {size}")));
        let name = name.join(", ");
        let link = link.to_owned();
        Button::new(SharedString::from(format!("quality-{}", option.height)))
            .outline()
            .accessibility_label(name)
            .selected(selected)
            .toggled(selected)
            .w_full()
            .h(px(QUALITY_HEIGHT))
            .px_3()
            .rounded_lg()
            .border_color(rgb(if selected { ACCENT } else { CONTROL_BORDER }))
            .bg(if selected {
                Hsla::from(rgb(ACCENT)).opacity(0.14)
            } else {
                gpui_kit::transparent_black()
            })
            .tab_index(0)
            .on_click(cx.listener(move |view, _, _, cx| {
                view.quality = Some((link.clone(), option.height));
                cx.notify();
            }))
            .child(
                column()
                    .gap_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT))
                            .child(label),
                    )
                    .children(size.map(|size| {
                        div()
                            .text_xs()
                            .text_color(rgb(MUTED))
                            .truncate()
                            .child(format!("~{size}"))
                    })),
            )
    }
}

/// Altura de cada opção de resolução.
const QUALITY_HEIGHT: f32 = 48.;

/// Colunas da grade de resoluções: uma linha até quatro opções, depois linhas equilibradas.
const fn quality_columns(options: usize) -> u16 {
    match options {
        0 | 1 => 1,
        2 => 2,
        3 | 5 | 6 => 3,
        _ => 4,
    }
}

/// Qualidade sem escolha a fazer, com o motivo ao lado.
fn quality_line(quality: impl Into<SharedString>, reason: Option<&'static str>) -> Div {
    row()
        .gap_3()
        .min_h(px(SETTING_CONTROL_HEIGHT))
        .child(quality.into())
        .children(reason.map(hint))
}

#[cfg(test)]
mod tests {
    use super::quality_columns;

    #[test]
    fn balances_quality_grid() {
        assert_eq!([1, 2, 3, 4].map(quality_columns), [1, 2, 3, 4]);
        // Cinco e seis em 3 colunas, sete e oito em 4: nunca mais de duas linhas.
        assert_eq!([5, 6, 7, 8].map(quality_columns), [3, 3, 4, 4]);
    }
}
