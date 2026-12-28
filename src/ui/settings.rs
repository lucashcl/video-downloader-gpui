//! Tela de configurações: pasta de saída, formato/qualidade padrão, conexões, histórico e ferramentas.

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::input::Input;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, IconName, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Context, Div, Focusable, FontWeight, InteractiveElement, ParentElement, PathPromptOptions,
    SharedString, Stateful, StatefulInteractiveElement, Styled, TextAlign, Window, div, px, rgb,
};

use super::components::{
    Inactive, accent_outline, app_icon, column, focused_input_frame, muted, outline_button,
    pill_tag, row, segment, segmented, settings_card, square_button,
};
use super::theme::{ACCENT, BORDER, CONTROL_HEIGHT, ERROR, INSET, SUCCESS, WARNING};
use super::{Desktop, Page};
use crate::assets::AppIcon;
use crate::format;
use crate::model::{
    DefaultQuality, Format, MAX_CONCURRENT_FRAGMENTS, parse_concurrent_fragments,
    step_concurrent_fragments,
};
use crate::store::THUMBNAIL_MAX_BYTES;
use crate::tools::ToolInfo;
use crate::worker::Request;

/// Resultado do último salvamento das configurações, mostrado no cabeçalho.
pub(super) enum SaveStatus {
    Saved,
    Failed(String),
}

impl Desktop {
    /// Mostra "Salvo" por alguns segundos, ou o erro até o próximo salvamento.
    pub(super) fn saved(
        &mut self,
        error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_timer = None;
        if let Some(error) = error {
            self.save_status = Some(SaveStatus::Failed(error));
            return;
        }
        self.save_status = Some(SaveStatus::Saved);
        self.save_timer = Some(cx.spawn_in(window, async move |view, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let _ = view.update(cx, |view, cx| {
                view.save_status = None;
                cx.notify();
            });
        }));
    }

    pub(super) fn save_folder(&mut self, cx: &mut Context<Self>) {
        let folder = PathBuf::from(self.folder.read(cx).value().trim());
        self.update_settings(|settings| settings.output_folder = folder, cx);
    }

    pub(super) fn save_parallel(&mut self, cx: &mut Context<Self>) {
        if let Some(value) = parse_concurrent_fragments(self.parallel.read(cx).value().as_ref()) {
            self.parallel_error = None;
            self.update_settings(|settings| settings.concurrent_fragments = value, cx);
        } else {
            self.parallel_error = Some(format!(
                "Use um número inteiro de 1 a {MAX_CONCURRENT_FRAGMENTS}. O valor salvo não mudou."
            ));
            cx.notify();
        }
    }

    fn step_parallel(&mut self, increment: bool, window: &mut Window, cx: &mut Context<Self>) {
        let value = step_concurrent_fragments(self.parallel.read(cx).value().as_ref(), increment);
        self.parallel.update(cx, |input, cx| {
            input.set_value(value.to_string(), window, cx);
        });
        self.save_parallel(cx);
    }

    fn pick_folder(window: &Window, cx: &mut Context<Self>) {
        let selected = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Selecionar pasta dos downloads".into()),
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = selected.await;
            let _ = view.update_in(cx, |view, window, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.first().and_then(|path| path.to_str()) {
                        view.folder.update(cx, |input, cx| {
                            input.set_value(path.to_owned(), window, cx);
                        });
                        view.save_folder(cx);
                    } else {
                        view.feedback = Some("Selecione um caminho em UTF-8.".into());
                        cx.notify();
                    }
                }
                Ok(Err(error)) => {
                    view.feedback = Some(format!("Não foi possível abrir o seletor. {error}"));
                    cx.notify();
                }
                _ => {}
            });
        })
        .detach();
    }

    pub(super) fn settings(&self, window: &Window, cx: &Context<Self>) -> Stateful<Div> {
        let header = row()
            .gap_4()
            .flex_wrap()
            .child(
                square_button(
                    "back",
                    "Voltar para os downloads",
                    IconName::ArrowLeft.into(),
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.page = Page::Downloads;
                    view.sync_visible_thumbnails();
                    cx.notify();
                })),
            )
            .child(
                div()
                    .text_size(px(24.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Configurações"),
            )
            .child(div().flex_1())
            .children(self.save_status.as_ref().map(|status| {
                match status {
                    SaveStatus::Saved => row()
                        .gap_2()
                        .text_color(rgb(SUCCESS))
                        .child(Icon::new(IconName::Check).with_size(px(16.)))
                        .child("Salvo"),
                    SaveStatus::Failed(error) => row()
                        .gap_2()
                        .min_w_0()
                        .text_color(rgb(WARNING))
                        .child(Icon::new(IconName::TriangleAlert).with_size(px(16.)))
                        .child(div().min_w_0().child(format!(
                            "Não foi possível salvar. {}",
                            error.lines().next().unwrap_or_default()
                        ))),
                }
            }));
        // Two columns that stack when the window is narrow. Nothing is pinned over the
        // form: it scrolls as a whole.
        let columns = row()
            .items_start()
            .flex_wrap()
            .gap_4()
            .child(
                column()
                    .gap_4()
                    .flex_1()
                    .min_w(px(320.))
                    .child(self.folder_card(cx))
                    .child(self.default_format_card(cx))
                    .child(self.default_quality_card(cx))
                    .child(self.history_card(cx)),
            )
            .child(
                column()
                    .gap_4()
                    .flex_1()
                    .min_w(px(320.))
                    .child(self.connections_card(window, cx))
                    .child(self.thumbnail_cache_card(cx))
                    .child(self.tools_card(cx)),
            );
        // The page fills the space left by the title bar and the notice, and scrolls inside
        // it. The bottom padding keeps the last card off the window edge.
        div()
            .id("settings-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.settings_scroll)
            .child(
                column()
                    .gap_5()
                    .px_5()
                    .pt_5()
                    .pb_8()
                    .child(header)
                    .child(columns),
            )
    }

    fn folder_card(&self, cx: &Context<Self>) -> Div {
        settings_card("Pasta de saída").child(
            row()
                .gap_3()
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(&self.folder)
                            .h(px(CONTROL_HEIGHT))
                            .bg(rgb(INSET))
                            .text_size(px(14.))
                            .tab_index(0),
                    ),
                )
                .child(
                    square_button("folder", "Selecionar pasta", app_icon(AppIcon::Folder, 18.))
                        .inactive(!self.ready())
                        .on_click(cx.listener(|_, _, window, cx| Self::pick_folder(window, cx))),
                ),
        )
    }

    fn default_format_card(&self, cx: &Context<Self>) -> Div {
        let default_format = self
            .current_settings()
            .map_or(Format::Video, |settings| settings.default_format);
        settings_card("Formato padrão").child(segmented([Format::Video, Format::Audio].map(
            |format| {
                segment(
                    SharedString::from(format!("default-{}", format.label())),
                    format.name(),
                    default_format == format,
                )
                .flex_1()
                .inactive(!self.ready())
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.format = format;
                    view.update_settings(|settings| settings.default_format = format, cx);
                }))
            },
        )))
    }

    fn default_quality_card(&self, cx: &Context<Self>) -> Div {
        let current = self.default_quality();
        settings_card("Qualidade padrão").child(segmented(DefaultQuality::ALL.map(|quality| {
            segment(
                SharedString::from(format!("quality-default-{}", quality.label())),
                quality.label(),
                current == quality,
            )
            .flex_1()
            .px_2()
            .inactive(!self.ready())
            .on_click(cx.listener(move |view, _, _, cx| {
                view.update_settings(|settings| settings.default_quality = quality, cx);
            }))
        })))
    }

    fn history_card(&self, cx: &Context<Self>) -> Div {
        settings_card("Histórico")
            .child(muted("Os arquivos continuam na pasta."))
            .child(
                row().child(
                    outline_button("clear-history", "Limpar histórico…")
                        .inactive(!self.ready())
                        .on_click(cx.listener(|_, _, window, cx| {
                            Self::confirm(
                                "Limpar o histórico?",
                                "Os downloads concluídos, com erro e cancelados saem da lista. \
                                 Os arquivos baixados continuam na pasta.",
                                "Limpar histórico",
                                || Request::ClearHistory,
                                window,
                                cx,
                            );
                        })),
                ),
            )
    }

    fn connections_card(&self, window: &Window, cx: &Context<Self>) -> Div {
        let ready = self.ready();
        let focused = self
            .parallel
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx);
        let parallel_field = focused_input_frame(focused, INSET)
            .size(px(CONTROL_HEIGHT))
            .child(
                Input::new(&self.parallel)
                    .appearance(false)
                    .px_1()
                    .text_align(TextAlign::Center)
                    .text_size(px(15.))
                    .disabled(!ready)
                    .tab_index(0),
            );
        settings_card("Conexões simultâneas por download")
            .child(
                row()
                    .gap_3()
                    .child(
                        square_button("fewer", "Diminuir conexões", IconName::Minus.into())
                            .inactive(!ready)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.step_parallel(false, window, cx);
                            })),
                    )
                    .child(parallel_field)
                    .child(
                        square_button(
                            "more-connections",
                            "Aumentar conexões",
                            IconName::Plus.into(),
                        )
                        .inactive(!ready)
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.step_parallel(true, window, cx);
                        })),
                    )
                    .child(muted(format!("de 1 a {MAX_CONCURRENT_FRAGMENTS}"))),
            )
            .when_some(self.parallel_error.clone(), |card, error| {
                card.child(div().text_sm().text_color(rgb(ERROR)).child(error))
            })
    }

    fn thumbnail_cache_card(&self, cx: &Context<Self>) -> Div {
        let (count, bytes) = self.snapshot.thumbnail_cache;
        let summary = match count {
            0 => "Nenhuma miniatura salva localmente.".into(),
            1 => format!(
                "1 miniatura em cache · {} (limite LRU de {}).",
                format::size(bytes),
                format::size(THUMBNAIL_MAX_BYTES),
            ),
            _ => format!(
                "{count} miniaturas em cache · {} (limite LRU de {}).",
                format::size(bytes),
                format::size(THUMBNAIL_MAX_BYTES),
            ),
        };
        settings_card("Cache de imagens")
            .child(muted(summary))
            .child(
                row().child(
                    outline_button("clear-thumbnail-cache", "Limpar cache de imagens")
                        .inactive(!self.ready() || count == 0)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.reported_thumbnails.clear();
                            view.send(Request::ClearThumbnailCache, cx);
                        })),
                ),
            )
    }

    fn tools_card(&self, cx: &Context<Self>) -> Div {
        let tools = &self.snapshot.tools;
        let busy = tools.busy.is_some();
        let yt_dlp = &tools.yt_dlp;
        let mut card = settings_card("Ferramentas")
            .child(tool_item("yt-dlp", yt_dlp, tools.checked))
            .child(tool_item("ffmpeg", &tools.ffmpeg, tools.checked));

        if let Some(text) = tools.busy.clone() {
            card = card.child(div().text_sm().text_color(rgb(ACCENT)).child(text));
        } else if let Some(text) = tools.message.clone() {
            card = card.child(muted(text));
        }

        if !tools.checked {
            return card;
        }
        if yt_dlp.managed {
            card = card
                .child(
                    Switch::new("auto-update")
                        .label("Atualizar o yt-dlp automaticamente")
                        .checked(
                            self.current_settings()
                                .is_some_and(|settings| settings.auto_update),
                        )
                        .tab_index(0)
                        .on_click(cx.listener(|view, checked: &bool, _, cx| {
                            let checked = *checked;
                            view.update_settings(|settings| settings.auto_update = checked, cx);
                        })),
                )
                .child(
                    row().child(
                        outline_button("check-updates", "Verificar atualização")
                            .loading(busy)
                            .inactive(busy)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.send(Request::CheckToolUpdates, cx);
                            })),
                    ),
                );
        } else {
            let (text, label) = if yt_dlp.version.is_some() {
                (
                    "Para receber atualizações do yt-dlp automaticamente, use a versão que vem \
                     com o aplicativo.",
                    "Usar a versão do aplicativo",
                )
            } else {
                (
                    "O yt-dlp é necessário para baixar. O aplicativo instala e mantém uma versão \
                     atualizada.",
                    "Instalar o yt-dlp",
                )
            };
            card = card.child(muted(text)).child(
                row().child(
                    accent_outline("install-yt-dlp", label)
                        .loading(busy)
                        .inactive(busy)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.send(Request::InstallTools, cx);
                        })),
                ),
            );
        }
        if tools.needs_system_ffmpeg_hint() {
            card = card.child(muted(
                "Instale o ffmpeg pelo gerenciador de pacotes do sistema.",
            ));
        }
        card
    }
}

/// Item de ferramenta: nome, versão e origem, com um selo de situação.
fn tool_item(name: &'static str, info: &ToolInfo, checked: bool) -> Div {
    let (detail, pill) = match (&info.version, checked) {
        (Some(version), _) => (
            format!(
                "{version} · {}",
                if info.managed {
                    "versão do aplicativo"
                } else {
                    "versão do sistema"
                }
            ),
            Some(("Instalado", SUCCESS)),
        ),
        (None, true) => (
            "Necessário para baixar".into(),
            Some(("Não encontrado", ERROR)),
        ),
        (None, false) => ("Verificando…".into(), None),
    };
    row()
        .gap_3()
        .px_4()
        .py_3()
        .rounded_lg()
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(INSET))
        .child(
            column()
                .gap_0()
                .flex_1()
                .min_w_0()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                .child(muted(detail)),
        )
        .children(pill.map(|(label, tone)| pill_tag(label, tone)))
}
