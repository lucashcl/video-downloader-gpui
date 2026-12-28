//! Tela de configurações: pasta de saída, formato/qualidade padrão, conexões, histórico e ferramentas.

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::input::Input;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, IconName, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnyElement, Context, Div, Focusable, FontWeight, InteractiveElement, IntoElement,
    ParentElement, PathPromptOptions, SharedString, StatefulInteractiveElement, Styled, TextAlign,
    Window, div, px, rgb,
};

use super::components::{
    Inactive, accent_outline, app_icon, column, focused_input_frame, hint, icon_button,
    outline_button, pill_tag, row, segment, segmented, setting_row, settings_group, status_row,
};
use super::theme::{ACCENT, ERROR, INSET, SETTING_CONTROL_HEIGHT, SUCCESS, WARNING};
use super::{Desktop, Page};
use crate::assets::AppIcon;
use crate::format;
use crate::model::{
    DefaultQuality, Format, MAX_CONCURRENT_FRAGMENTS, parse_concurrent_fragments,
    step_concurrent_fragments,
};
use crate::store::THUMBNAIL_MAX_BYTES;
use crate::tools::ToolsStatus;
use crate::worker::Request;

/// Largura máxima da tela, para os rótulos não se afastarem dos controles.
const SETTINGS_WIDTH: f32 = 840.;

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

    pub(super) fn settings(&self, window: &Window, cx: &Context<Self>) -> Div {
        // The header stays put, so "Voltar" and the save status are always in view; only the
        // groups scroll. Both share one width, capped so labels stay close to their controls.
        let header = row()
            .flex_shrink_0()
            .w_full()
            .max_w(px(SETTINGS_WIDTH))
            .mx_auto()
            .px_5()
            .pt_3()
            .pb_2()
            .child(
                icon_button(
                    "back",
                    "Voltar para os downloads",
                    IconName::ArrowLeft.into(),
                    SETTING_CONTROL_HEIGHT,
                )
                // Lines the arrow up with the groups below, not the button's empty edge.
                .ml(px(-10.))
                .on_click(cx.listener(|view, _, _, cx| {
                    view.page = Page::Downloads;
                    view.sync_visible_thumbnails();
                    cx.notify();
                })),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Configurações"),
            )
            .child(div().flex_1())
            .children(self.save_status.as_ref().map(save_status));
        let groups = column()
            .max_w(px(SETTINGS_WIDTH))
            .mx_auto()
            .gap_5()
            .px_5()
            .pt_1()
            .pb_8()
            .child(self.downloads_group(window, cx))
            .child(self.tools_group(cx))
            .child(self.storage_group(cx));
        column().gap_0().flex_1().min_h_0().child(header).child(
            div()
                .id("settings-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.settings_scroll)
                .child(groups),
        )
    }

    fn downloads_group(&self, window: &Window, cx: &Context<Self>) -> Div {
        settings_group(
            "Downloads",
            [
                self.folder_row(window, cx),
                self.default_format_row(cx),
                self.default_quality_row(cx),
                self.connections_row(window, cx),
            ],
        )
    }

    fn folder_row(&self, window: &Window, cx: &Context<Self>) -> Div {
        let focused = self
            .folder
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx);
        let pick = icon_button(
            "folder",
            "Selecionar pasta",
            app_icon(AppIcon::Folder, 18.),
            28.,
        )
        .inactive(!self.ready())
        .on_click(cx.listener(|_, _, window, cx| Self::pick_folder(window, cx)));
        setting_row("Pasta de saída", None).child(
            focused_input_frame(focused, INSET)
                .flex_shrink_0()
                .w(px(320.))
                .h(px(SETTING_CONTROL_HEIGHT))
                .pr_1()
                .child(
                    Input::new(&self.folder)
                        .appearance(false)
                        .text_size(px(14.))
                        .tab_index(0)
                        .suffix(pick),
                ),
        )
    }

    fn default_format_row(&self, cx: &Context<Self>) -> Div {
        let default_format = self
            .current_settings()
            .map_or(Format::Video, |settings| settings.default_format);
        setting_row("Formato padrão", None).child(setting_segmented(
            [Format::Video, Format::Audio].map(|format| {
                segment(
                    SharedString::from(format!("default-{}", format.label())),
                    format.name(),
                    default_format == format,
                )
                .inactive(!self.ready())
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.format = format;
                    view.update_settings(|settings| settings.default_format = format, cx);
                }))
            }),
        ))
    }

    fn default_quality_row(&self, cx: &Context<Self>) -> Div {
        let current = self.default_quality();
        setting_row(
            "Qualidade padrão",
            Some(hint("“Perguntar” mostra as opções ao colar o link.")),
        )
        .child(setting_segmented(DefaultQuality::ALL.map(|quality| {
            segment(
                SharedString::from(format!("quality-default-{}", quality.label())),
                quality.label(),
                current == quality,
            )
            .px_3()
            .inactive(!self.ready())
            .on_click(cx.listener(move |view, _, _, cx| {
                view.update_settings(|settings| settings.default_quality = quality, cx);
            }))
        })))
    }

    fn connections_row(&self, window: &Window, cx: &Context<Self>) -> Div {
        let ready = self.ready();
        let focused = self
            .parallel
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx);
        let detail = match &self.parallel_error {
            Some(error) => hint(error.clone()).text_color(rgb(ERROR)),
            None => hint(format!("De 1 a {MAX_CONCURRENT_FRAGMENTS}.")),
        };
        let stepper = focused_input_frame(focused, INSET)
            .flex_row()
            .items_center()
            .flex_shrink_0()
            .h(px(SETTING_CONTROL_HEIGHT))
            .px(px(3.))
            .child(
                icon_button("fewer", "Diminuir conexões", IconName::Minus.into(), 28.)
                    .inactive(!ready)
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.step_parallel(false, window, cx);
                    })),
            )
            .child(
                div().w(px(40.)).child(
                    Input::new(&self.parallel)
                        .appearance(false)
                        .px_1()
                        .text_align(TextAlign::Center)
                        .text_size(px(14.))
                        .disabled(!ready)
                        .tab_index(0),
                ),
            )
            .child(
                icon_button(
                    "more-connections",
                    "Aumentar conexões",
                    IconName::Plus.into(),
                    28.,
                )
                .inactive(!ready)
                .on_click(cx.listener(|view, _, window, cx| {
                    view.step_parallel(true, window, cx);
                })),
            );
        setting_row("Conexões por download", Some(detail)).child(stepper)
    }

    fn tools_group(&self, cx: &Context<Self>) -> Div {
        let tools = &self.snapshot.tools;
        let mut rows = vec![self.yt_dlp_row(cx)];
        if tools.checked && tools.yt_dlp.managed {
            rows.push(
                setting_row("Atualizar o yt-dlp automaticamente", None).child(
                    Switch::new("auto-update")
                        .accessibility_label("Atualizar o yt-dlp automaticamente")
                        .checked(
                            self.current_settings()
                                .is_some_and(|settings| settings.auto_update),
                        )
                        .tab_index(0)
                        .on_click(cx.listener(|view, checked: &bool, _, cx| {
                            let checked = *checked;
                            view.update_settings(|settings| settings.auto_update = checked, cx);
                        })),
                ),
            );
        }
        rows.push(
            setting_row("ffmpeg", Some(hint(ffmpeg_detail(tools)))).children(
                tools
                    .checked
                    .then(|| tool_state(tools.ffmpeg.version.is_some())),
            ),
        );
        if let Some(text) = tools.busy.clone() {
            rows.push(status_row(text).text_color(rgb(ACCENT)));
        } else if let Some(text) = tools.message.clone() {
            rows.push(status_row(text));
        }
        settings_group("Ferramentas", rows)
    }

    /// `yt-dlp` com a única ação que cabe à situação: instalar, trocar pela versão do
    /// aplicativo ou verificar atualização.
    fn yt_dlp_row(&self, cx: &Context<Self>) -> Div {
        let tools = &self.snapshot.tools;
        let busy = tools.busy.is_some();
        let row = setting_row("yt-dlp", Some(hint(yt_dlp_detail(tools))));
        if !tools.checked {
            return row;
        }
        if tools.yt_dlp.managed {
            return row.child(
                outline_button("check-updates", "Verificar atualização")
                    .h(px(SETTING_CONTROL_HEIGHT))
                    .loading(busy)
                    .inactive(busy)
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.send(Request::CheckToolUpdates, cx);
                    })),
            );
        }
        let button = if tools.yt_dlp.version.is_some() {
            outline_button("install-yt-dlp", "Usar a versão do aplicativo")
        } else {
            accent_outline("install-yt-dlp", "Instalar o yt-dlp")
        };
        row.when(tools.yt_dlp.version.is_none(), |row| {
            row.child(tool_state(false))
        })
        .child(
            button
                .h(px(SETTING_CONTROL_HEIGHT))
                .loading(busy)
                .inactive(busy)
                .on_click(cx.listener(|view, _, _, cx| {
                    view.send(Request::InstallTools, cx);
                })),
        )
    }

    fn storage_group(&self, cx: &Context<Self>) -> Div {
        let (count, bytes) = self.snapshot.thumbnail_cache;
        let history = setting_row("Histórico", Some(hint("Os arquivos continuam na pasta.")))
            .child(
                outline_button("clear-history", "Limpar histórico…")
                    .h(px(SETTING_CONTROL_HEIGHT))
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
            );
        let cache = setting_row(
            "Cache de imagens",
            Some(hint(format::thumbnail_cache(
                count,
                bytes,
                THUMBNAIL_MAX_BYTES,
            ))),
        )
        .child(
            outline_button("clear-thumbnail-cache", "Limpar cache")
                .h(px(SETTING_CONTROL_HEIGHT))
                .inactive(!self.ready() || count == 0)
                .on_click(cx.listener(|view, _, _, cx| {
                    view.reported_thumbnails.clear();
                    view.send(Request::ClearThumbnailCache, cx);
                })),
        );
        settings_group("Armazenamento", [history, cache])
    }
}

/// "Salvo", ou o motivo de o último salvamento ter falhado.
fn save_status(status: &SaveStatus) -> Div {
    match status {
        SaveStatus::Saved => row()
            .text_color(rgb(SUCCESS))
            .child(Icon::new(IconName::Check).with_size(px(16.)))
            .child("Salvo"),
        SaveStatus::Failed(error) => row()
            .min_w_0()
            .text_color(rgb(WARNING))
            .child(Icon::new(IconName::TriangleAlert).with_size(px(16.)))
            .child(div().min_w_0().child(format!(
                "Não foi possível salvar. {}",
                error.lines().next().unwrap_or_default()
            ))),
    }
}

/// Controle segmentado na altura das linhas de configuração, sem encolher.
fn setting_segmented(options: impl IntoIterator<Item = Button>) -> Div {
    segmented(options)
        .flex_shrink_0()
        .h(px(SETTING_CONTROL_HEIGHT))
}

/// Situação de uma ferramenta: discreta quando está tudo certo, em destaque quando falta.
fn tool_state(installed: bool) -> AnyElement {
    if installed {
        hint("Instalado").flex_shrink_0().into_any_element()
    } else {
        pill_tag("Não encontrado", ERROR).into_any_element()
    }
}

fn yt_dlp_detail(tools: &ToolsStatus) -> String {
    match &tools.yt_dlp.version {
        Some(version) if tools.yt_dlp.managed => format!("{version}, versão do aplicativo."),
        Some(version) => format!(
            "{version}, versão do sistema. Use a do aplicativo para receber atualizações \
             automáticas."
        ),
        None if tools.checked => {
            "Necessário para baixar. O aplicativo instala e mantém uma versão atualizada.".into()
        }
        None => "Verificando…".into(),
    }
}

fn ffmpeg_detail(tools: &ToolsStatus) -> String {
    match &tools.ffmpeg.version {
        Some(version) if tools.ffmpeg.managed => format!("{version}, versão do aplicativo."),
        Some(version) => format!("{version}, versão do sistema."),
        None if tools.needs_system_ffmpeg_hint() => {
            "Necessário para baixar. Instale pelo gerenciador de pacotes do sistema.".into()
        }
        None if tools.checked => "Necessário para baixar.".into(),
        None => "Verificando…".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::ToolInfo;

    fn tools(checked: bool, version: Option<&str>, managed: bool) -> ToolsStatus {
        let info = ToolInfo {
            version: version.map(Into::into),
            managed,
        };
        ToolsStatus {
            checked,
            yt_dlp: info.clone(),
            ffmpeg: info,
            ..ToolsStatus::default()
        }
    }

    #[test]
    fn describes_each_tool_situation() {
        let checking = tools(false, None, false);
        assert_eq!(yt_dlp_detail(&checking), "Verificando…");
        assert_eq!(ffmpeg_detail(&checking), "Verificando…");

        let system = tools(true, Some("9.0"), false);
        assert!(yt_dlp_detail(&system).starts_with("9.0, versão do sistema. Use a do aplicativo"));
        assert_eq!(ffmpeg_detail(&system), "9.0, versão do sistema.");

        let managed = tools(true, Some("9.0"), true);
        assert_eq!(yt_dlp_detail(&managed), "9.0, versão do aplicativo.");
        assert_eq!(ffmpeg_detail(&managed), "9.0, versão do aplicativo.");

        let missing = tools(true, None, false);
        assert!(yt_dlp_detail(&missing).starts_with("Necessário para baixar."));
        assert!(ffmpeg_detail(&missing).starts_with("Necessário para baixar."));
        assert_eq!(
            ffmpeg_detail(&missing).contains("gerenciador de pacotes"),
            !cfg!(windows)
        );
    }
}
