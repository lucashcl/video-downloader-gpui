use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::radio::Radio;
use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable, Icon, IconName, Selectable, Sizable, Theme};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Anchor, AnyElement, App, AppContext, ClipboardItem, Context, Div, ElementId, Entity,
    FocusHandle, Focusable, FontWeight, Hsla, InteractiveElement, IntoElement, KeyDownEvent,
    ListAlignment, ListScrollEvent, ListState, MouseButton, ObjectFit, ParentElement,
    PathPromptOptions, PromptButton, PromptLevel, Render, RenderImage, ScrollHandle, SharedString,
    Stateful, StatefulInteractiveElement, Styled, StyledImage, Subscription, Task, TextAlign,
    Window, div, img, list, px, relative, rgb,
};
use tokio::sync::{mpsc, watch};

use crate::format;
use crate::model::{
    Choice, DefaultQuality, Download, FILTERS_FROM, FileState, Filter, Format,
    MAX_CONCURRENT_FRAGMENTS, Preview, QualityOption, Settings, Status, height_label,
    matches_normalized_query, normalize_query, now, parse_concurrent_fragments, previewable,
    recommended_height, step_concurrent_fragments, video_url,
};
use crate::worker::{Request, Snapshot};

pub const BACKGROUND: u32 = 0x0014_1218;
/// Barra de título e fundo de miniaturas sem imagem.
pub const RAIL: u32 = 0x001a_1820;
/// Fundo dos cards.
pub const SURFACE: u32 = 0x001d_1b24;
/// Fundo de campos dentro de cards e do item selecionado em controles segmentados.
pub const INSET: u32 = 0x0016_141b;
pub const SELECTED: u32 = 0x002e_2b3a;
/// Borda decorativa de cards.
pub const BORDER: u32 = 0x002f_2c38;
pub const TEXT: u32 = 0x00e6_e0e9;
pub const MUTED: u32 = 0x00ca_c4d0;
/// Texto terciário: 5,1:1 sobre `SURFACE`, acima do mínimo de 4,5:1.
pub const OUTLINE: u32 = 0x0093_8f99;
/// Texto de controles desabilitados. A biblioteca usa `MUTED` a 50% (3,5:1), que some no fundo.
pub const DISABLED_TEXT: u32 = OUTLINE;
/// Borda de campos e botões de contorno: 3,2:1 sobre `SURFACE`, o mínimo para indicar um
/// controle é 3:1.
pub const CONTROL_BORDER: u32 = 0x006f_6b78;
pub const ACCENT: u32 = 0x00d0_bcff;
/// Texto sobre a cor de destaque.
pub const ON_ACCENT: u32 = 0x0038_1e72;
pub const ERROR: u32 = 0x00f2_b8b5;
pub const SUCCESS: u32 = 0x0094_d8a4;
pub const WARNING: u32 = 0x00f0_c674;
const CONTROL_HEIGHT: f32 = 40.;
/// Altura de chips de filtro e da busca.
const CHIP_HEIGHT: f32 = 36.;

/// Resultado do último salvamento das configurações, mostrado no cabeçalho.
enum SaveStatus {
    Saved,
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Downloads,
    Settings,
}

#[derive(Clone)]
struct DownloadDetails {
    title: SharedString,
    url: Arc<str>,
    format: &'static str,
    resolution: Option<String>,
    size: Option<String>,
    date_time: Option<String>,
}

/// Entrada virtualizada da lista de downloads, recalculada apenas quando o snapshot ou filtro muda.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ListEntry {
    Header(format::DayGroup, bool),
    Active(usize, i64),
    History(usize, i64),
    LoadMore,
}

pub struct Desktop {
    page: Page,
    format: Format,
    /// Resolução escolhida na prévia, junto do link a que se refere.
    quality: Option<(String, u32)>,
    subtitles: bool,
    filter: Filter,
    url: Entity<InputState>,
    /// Resultado em cache de `video_url(&link).is_ok()`, atualizado quando o campo de URL muda.
    link_valid: bool,
    search: Entity<InputState>,
    list_state: ListState,
    list_entries: Vec<ListEntry>,
    settings_scroll: ScrollHandle,
    /// Consulta de metadados agendada após uma pausa na digitação.
    preview_task: Option<Task<()>>,
    /// Consulta de busca agendada após uma pausa na digitação.
    search_task: Option<Task<()>>,
    /// Limite do snapshot para o qual um `LoadMore` já foi enviado.
    loading_more_limit: Option<usize>,
    /// Configurações salvas otimistamente até o worker avançar `snapshot.saves`.
    pending_settings: Option<(u64, Settings)>,
    folder: Entity<InputState>,
    parallel: Entity<InputState>,
    /// Erro de validação do campo de conexões, mostrado abaixo dele.
    parallel_error: Option<String>,
    requests: mpsc::Sender<Request>,
    snapshot: Arc<Snapshot>,
    feedback: Option<String>,
    dismissed_notice: Option<u64>,
    details: Option<DownloadDetails>,
    details_focus: FocusHandle,
    preview_focus: FocusHandle,
    save_status: Option<SaveStatus>,
    /// Esconde o "Salvo" depois de alguns segundos.
    save_timer: Option<Task<()>>,
    _subscriptions: [Subscription; 4],
    _updates: Task<()>,
}

impl Desktop {
    pub fn new(
        requests: mpsc::Sender<Request>,
        mut updates: watch::Receiver<Arc<Snapshot>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let url = cx.new(|cx| InputState::new(window, cx).placeholder("Cole o link do vídeo aqui"));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Buscar"));
        let folder = cx.new(|cx| InputState::new(window, cx));
        let parallel = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = Self::subscriptions(&url, &search, &folder, &parallel, window, cx);
        let list_state = ListState::new(0, ListAlignment::Top, px(240.));
        list_state.set_scroll_handler(cx.listener(|view, event: &ListScrollEvent, _, cx| {
            if event.is_scrolled && event.visible_range.end + 4 >= event.count {
                view.request_load_more(cx);
            }
        }));

        let task = cx.spawn_in(window, async move |view, cx| {
            loop {
                let snapshot = Arc::clone(&*updates.borrow_and_update());
                let result = view.update_in(cx, |view, window, cx| {
                    view.apply_snapshot(snapshot, window, cx);
                });
                if result.is_err() || updates.changed().await.is_err() {
                    break;
                }
            }
        });

        Self {
            page: Page::Downloads,
            format: Format::Video,
            quality: None,
            subtitles: false,
            filter: Filter::All,
            url,
            link_valid: false,
            search,
            list_state,
            list_entries: Vec::new(),
            settings_scroll: ScrollHandle::new(),
            preview_task: None,
            search_task: None,
            loading_more_limit: None,
            pending_settings: None,
            folder,
            parallel,
            parallel_error: None,
            requests,
            snapshot: Arc::new(Snapshot::default()),
            feedback: None,
            dismissed_notice: None,
            details: None,
            details_focus: cx.focus_handle(),
            preview_focus: cx.focus_handle(),
            save_status: None,
            save_timer: None,
            _subscriptions: subscriptions,
            _updates: task,
        }
    }

    fn apply_snapshot(
        &mut self,
        snapshot: Arc<Snapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let filter_or_query_changed =
            snapshot.filter != self.snapshot.filter || snapshot.query != self.snapshot.query;
        if self.snapshot.settings.is_none()
            && let Some(settings) = &snapshot.settings
        {
            self.folder.update(cx, |input, cx| {
                input.set_value(
                    settings.output_folder.to_string_lossy().into_owned(),
                    window,
                    cx,
                );
            });
            self.parallel.update(cx, |input, cx| {
                input.set_value(settings.concurrent_fragments.to_string(), window, cx);
            });
            self.format = settings.default_format;
        }
        if snapshot.notice.is_none() {
            self.dismissed_notice = None;
        }
        if self
            .pending_settings
            .as_ref()
            .is_some_and(|(saves, _)| *saves != snapshot.saves)
        {
            self.pending_settings = None;
        }
        if !snapshot.more
            || filter_or_query_changed
            || self
                .loading_more_limit
                .is_some_and(|limit| snapshot.limit != limit)
        {
            self.loading_more_limit = None;
        }
        if snapshot.saves != self.snapshot.saves {
            self.saved(snapshot.save_error.clone(), window, cx);
        }
        for image in self.snapshot.removed_thumbnails(&snapshot) {
            let _ = window.drop_image(image);
        }
        let link = self.link(cx);
        let was_previewing = self.page == Page::Downloads && self.preview_of(&link).is_some();
        self.snapshot = snapshot;
        self.rebuild_list_entries(filter_or_query_changed);
        let is_previewing = self.page == Page::Downloads && self.preview_of(&link).is_some();
        if !was_previewing && is_previewing {
            self.preview_focus.focus(window, cx);
        }
        self.reset_empty_filter(window, cx);
        cx.notify();
    }

    /// Link, busca e configurações. As configurações se salvam sozinhas: texto ao confirmar
    /// ou sair do campo, o resto na hora.
    fn subscriptions(
        url: &Entity<InputState>,
        search: &Entity<InputState>,
        folder: &Entity<InputState>,
        parallel: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> [Subscription; 4] {
        [
            cx.subscribe_in(
                url,
                window,
                |view, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => view.start_download(window, cx),
                    InputEvent::Change => view.schedule_preview(window, cx),
                    InputEvent::Focus | InputEvent::Blur => cx.notify(),
                },
            ),
            cx.subscribe_in(
                search,
                window,
                |view, input, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        let query = input.read(cx).value().to_string();
                        if query == view.snapshot.query {
                            view.search_task = None;
                        } else if query.is_empty() {
                            view.search_task = None;
                            view.send(Request::Filter(view.filter, query), cx);
                        } else {
                            view.search_task = Some(cx.spawn_in(window, async move |view, cx| {
                                cx.background_executor()
                                    .timer(Duration::from_millis(180))
                                    .await;
                                let _ = view.update(cx, |view, cx| {
                                    let current = view.search.read(cx).value().to_string();
                                    if current == query && current != view.snapshot.query {
                                        view.send(Request::Filter(view.filter, query), cx);
                                    }
                                });
                            }));
                        }
                    }
                },
            ),
            cx.subscribe_in(folder, window, |view, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    view.save_folder(cx);
                }
            }),
            cx.subscribe_in(
                parallel,
                window,
                |view, _, event: &InputEvent, _, cx| match event {
                    InputEvent::PressEnter { .. } | InputEvent::Blur => view.save_parallel(cx),
                    InputEvent::Change => {
                        view.parallel_error = None;
                        cx.notify();
                    }
                    InputEvent::Focus => cx.notify(),
                },
            ),
        ]
    }

    fn send(&mut self, request: Request, cx: &mut Context<Self>) -> bool {
        if self.snapshot.notice.is_some() {
            self.dismissed_notice = Some(self.snapshot.notice_id);
        }
        self.feedback = match self.requests.try_send(request) {
            Ok(()) => None,
            Err(mpsc::error::TrySendError::Full(_)) => {
                Some("Aguarde a fila processar as ações.".into())
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                Some("O serviço de downloads está indisponível.".into())
            }
        };
        cx.notify();
        self.feedback.is_none()
    }

    /// Quantos downloads cada filtro mostra, sem considerar a busca.
    fn count(&self, filter: Filter) -> usize {
        let active = self.snapshot.active.len();
        let (finished, completed, failed) = self.snapshot.history_counts;
        match filter {
            Filter::All => finished + active,
            Filter::Active => active,
            Filter::Completed => completed,
            Filter::Failed => failed,
        }
    }

    fn shows_filters(&self) -> bool {
        self.count(Filter::All) >= FILTERS_FROM
    }

    /// Volta para "Todos" quando o filtro ativo fica vazio, e limpa a busca quando a linha de
    /// filtros some, para a lista nunca ficar presa num filtro que não aparece.
    fn reset_empty_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ready() {
            return;
        }
        let hidden = !self.shows_filters();
        let mut query = self.snapshot.query.clone();
        if hidden && !query.is_empty() {
            query.clear();
            self.search_task = None;
            self.search
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        let filter = self
            .filter
            .or_all(self.count(Filter::All), self.count(self.filter));
        if filter != self.snapshot.filter || query != self.snapshot.query {
            self.filter = filter;
            self.search_task = None;
            self.rebuild_list_entries(true);
            self.send(Request::Filter(filter, query), cx);
        }
    }

    fn current_settings(&self) -> Option<&Settings> {
        self.pending_settings
            .as_ref()
            .map(|(_, settings)| settings)
            .or(self.snapshot.settings.as_ref())
    }

    fn ready(&self) -> bool {
        !self.snapshot.stopped && self.current_settings().is_some()
    }

    fn link(&self, cx: &App) -> String {
        self.url.read(cx).value().trim().to_owned()
    }

    fn set_link(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.url
            .update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
        self.schedule_preview(window, cx);
    }

    /// Consulta título, miniatura e duração quando o campo tem um link completo.
    fn schedule_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    fn default_quality(&self) -> DefaultQuality {
        self.current_settings()
            .map_or(DefaultQuality::Ask, |settings| settings.default_quality)
    }

    /// Prévia do link no campo, quando já foi consultada.
    fn preview_of(&self, link: &str) -> Option<&Preview> {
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
            (Format::Video, Some(height)) => format!("Baixar {}", height_label(height)).into(),
            (Format::Video, None) => "Baixar vídeo".into(),
        }
    }

    fn cancel_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.preview_task = None;
        self.set_link("", window, cx);
    }

    fn start_download(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    /// Salva uma alteração nas configurações, se ela mudar algo.
    fn update_settings(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        let Some(current) = self.current_settings().cloned() else {
            return;
        };
        let mut settings = current.clone();
        change(&mut settings);
        if settings != current && self.send(Request::SaveSettings(settings.clone()), cx) {
            // Show the new value at once; the worker confirms it or reports an error.
            self.pending_settings = Some((self.snapshot.saves, settings));
        }
    }

    /// Mostra "Salvo" por alguns segundos, ou o erro até o próximo salvamento.
    fn saved(&mut self, error: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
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

    fn save_folder(&mut self, cx: &mut Context<Self>) {
        let folder = PathBuf::from(self.folder.read(cx).value().trim());
        self.update_settings(|settings| settings.output_folder = folder, cx);
    }

    fn save_parallel(&mut self, cx: &mut Context<Self>) {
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

    fn copy_link(&mut self, url: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        self.feedback = Some("Link copiado.".into());
        cx.notify();
    }

    fn redownload(
        &mut self,
        id: i64,
        url: String,
        choice: Choice,
        completed: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.ready() {
            return;
        }
        if completed {
            self.send(Request::Enqueue(url, choice), cx);
        } else {
            self.send(Request::Retry(id), cx);
        }
    }

    fn confirm(
        title: &'static str,
        detail: &'static str,
        action: &'static str,
        request: impl FnOnce() -> Request + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let answer = window.prompt(
            PromptLevel::Warning,
            title,
            Some(detail),
            &[PromptButton::cancel("Cancelar"), PromptButton::new(action)],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            if matches!(answer.await, Ok(1)) {
                let _ = view.update_in(cx, |view, _, cx| {
                    view.send(request(), cx);
                });
            }
        })
        .detach();
    }

    // ── Downloads ────────────────────────────────────────────────────────────────────

    fn downloads(&self, link: &str, window: &Window, cx: &mut Context<Self>) -> Div {
        column()
            .flex_1()
            .min_h_0()
            .gap_0()
            .child(self.link_entry(link, window, cx))
            .children(self.missing_tools_alert(cx))
            .children(self.list_toolbar(cx))
            .child(self.download_list(cx))
    }

    fn link_entry(&self, link: &str, window: &Window, cx: &Context<Self>) -> Div {
        let focused = self
            .url
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx);
        let action = if link.is_empty() {
            icon_button("paste", "Colar link", app_icon("kmp/clipboard", 18.), 32.).on_click(
                cx.listener(|view, _, window, cx| {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        view.set_link(&text, window, cx);
                    }
                }),
            )
        } else {
            icon_button("clear-link", "Limpar link", IconName::Close.into(), 32.)
                .on_click(cx.listener(|view, _, window, cx| view.set_link("", window, cx)))
        };
        let url_field = div()
            .flex()
            .flex_col()
            .justify_center()
            .flex_1()
            .min_w_0()
            .rounded_lg()
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(if focused { ACCENT } else { CONTROL_BORDER }))
            .h(px(CONTROL_HEIGHT))
            .pr_1()
            .child(
                Input::new(&self.url)
                    .appearance(false)
                    .text_size(px(14.))
                    .tab_index(0)
                    .suffix(action),
            );
        row()
            .gap_3()
            .p_5()
            .child(url_field)
            .child(
                primary("download", "Baixar", self.ready() && self.link_valid)
                    .on_click(cx.listener(|view, _, window, cx| view.start_download(window, cx))),
            )
            .when(!client_title_bar(window), |row| {
                row.child(
                    square_button("open-settings", "Configurações", app_icon("kmp/gear", 18.))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.page = Page::Settings;
                            cx.notify();
                        })),
                )
            })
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
            .child(thumbnail(image, duration, 160., loading))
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
            .child(app_icon("kmp/folder", 15.).text_color(rgb(OUTLINE)))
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
    fn preview_modal(&self, link: &str, preview: &Preview, cx: &Context<Self>) -> Stateful<Div> {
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

        div()
            .id("preview-backdrop")
            .track_focus(&self.preview_focus)
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p_5()
            .bg(Hsla::from(rgb(0x0000_0000)).opacity(0.65))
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
                card()
                    .id("preview-dialog")
                    .w_full()
                    .max_w(px(540.))
                    .max_h_full()
                    .gap_0()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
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
                Some(height) => format!("Até {}", height_label(height)),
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
        let label = height_label(option.height);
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

    fn list_toolbar(&self, cx: &Context<Self>) -> Option<Div> {
        if !self.shows_filters() {
            return None;
        }
        Some(
            row()
                .px_5()
                .pb_4()
                .gap_2()
                .flex_wrap()
                .children(Filter::ALL.into_iter().map(|filter| {
                    let count = self.count(filter);
                    let selected = self.filter == filter;
                    let empty = count == 0 && !selected;
                    Button::new(SharedString::from(format!("filter-{}", filter.label())))
                        .outline()
                        .label(format!("{} · {count}", filter.label()))
                        .selected(selected)
                        .rounded_full()
                        .h(px(CHIP_HEIGHT))
                        .px_4()
                        .bg(gpui_kit::transparent_black())
                        .map(|chip| {
                            if selected {
                                chip.border_color(rgb(ACCENT))
                                    .text_color(rgb(TEXT))
                                    .bg(Hsla::from(rgb(ACCENT)).opacity(0.14))
                                    .font_weight(FontWeight::SEMIBOLD)
                            } else if empty {
                                // Nothing to show: dimmed border, readable text, not clickable.
                                chip.border_color(rgb(BORDER))
                            } else {
                                chip.border_color(rgb(CONTROL_BORDER))
                                    .text_color(rgb(MUTED))
                            }
                        })
                        .inactive(empty)
                        .tab_index(0)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            if view.filter != filter {
                                view.filter = filter;
                                view.search_task = None;
                                view.rebuild_list_entries(true);
                                let query = view.search.read(cx).value().to_string();
                                view.send(Request::Filter(filter, query), cx);
                            }
                        }))
                }))
                .child(div().flex_1())
                .child(
                    div().w(px(220.)).child(
                        Input::new(&self.search)
                            .prefix(Icon::new(IconName::Search).with_size(px(16.)))
                            .cleanable(true)
                            .h(px(CHIP_HEIGHT))
                            .rounded_full()
                            .px_4()
                            .bg(gpui_kit::transparent_black())
                            .border_color(rgb(CONTROL_BORDER))
                            .tab_index(0),
                    ),
                ),
        )
    }

    fn rebuild_list_entries(&mut self, reset_scroll: bool) {
        let query = normalize_query(&self.snapshot.query);
        let mut active: Vec<(usize, &Download)> = self
            .snapshot
            .active
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                self.filter.accepts(&item.status) && matches_normalized_query(item, &query)
            })
            .collect();
        active.sort_by_key(|(_, item)| std::cmp::Reverse((item.created_at, item.id)));

        let history = &self.snapshot.history;
        let mut entries = Vec::with_capacity(active.len() + history.len() + 5);
        if !active.is_empty() || !history.is_empty() {
            let now = now();
            let offset = self.snapshot.utc_offset;
            let mut current = None;
            let mut first_group = true;
            // In-progress downloads are happening now, so they open the "Hoje" group.
            for (index, item) in active {
                let group = format::DayGroup::Today;
                if current != Some(group) {
                    current = Some(group);
                    entries.push(ListEntry::Header(group, first_group));
                    first_group = false;
                }
                entries.push(ListEntry::Active(index, item.id));
            }
            for (index, item) in history.iter().enumerate() {
                let group = format::day_group(item.finished_at, now, offset);
                if current != Some(group) {
                    current = Some(group);
                    entries.push(ListEntry::Header(group, first_group));
                    first_group = false;
                }
                entries.push(ListEntry::History(index, item.id));
            }
            if self.snapshot.more {
                entries.push(ListEntry::LoadMore);
            }
        }

        if reset_scroll {
            self.list_entries = entries;
            self.list_state.reset(self.list_entries.len());
        } else if entries != self.list_entries {
            let old = &self.list_entries;
            let prefix = old
                .iter()
                .zip(entries.iter())
                .take_while(|(a, b)| a == b)
                .count();
            let suffix = old[prefix..]
                .iter()
                .rev()
                .zip(entries[prefix..].iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            let old_end = old.len() - suffix;
            let new_count = entries.len() - prefix - suffix;
            self.list_entries = entries;
            self.list_state.splice(prefix..old_end, new_count);
        }
    }

    fn download_list(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.list_entries.is_empty() {
            if !self.ready() {
                return div().flex_1().into_any_element();
            }
            let filtered = self.filter != Filter::All || !self.snapshot.query.trim().is_empty();
            let message = if filtered {
                column()
                    .items_center()
                    .child(muted("Nenhum download corresponde à busca ou ao filtro."))
                    .child(
                        Button::new("clear-filters")
                            .outline()
                            .label("Mostrar todos")
                            .tab_index(0)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.filter = Filter::All;
                                view.search_task = None;
                                view.search.update(cx, |input, cx| {
                                    input.set_value("", window, cx);
                                });
                                view.rebuild_list_entries(true);
                                view.send(Request::Filter(Filter::All, String::new()), cx);
                            })),
                    )
            } else {
                column()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(16.))
                            .child("Cole um link acima para começar."),
                    )
                    .child(muted(
                        "Seus downloads aparecem aqui, dos mais recentes aos mais antigos.",
                    ))
            };
            return div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .p_5()
                .child(message)
                .into_any_element();
        }

        // 10 px outer padding + 10 px row padding = 20 px, aligning thumbnails with the toolbar.
        list(
            self.list_state.clone(),
            cx.processor(|view, index, window, cx| view.render_list_entry(index, window, cx)),
        )
        .flex_1()
        .min_h_0()
        .w_full()
        .px(px(10.))
        .pb_8()
        .into_any_element()
    }

    fn render_list_entry(
        &self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(&entry) = self.list_entries.get(index) else {
            return div().into_any_element();
        };
        let content = match entry {
            ListEntry::Header(group, first) => {
                group_header(group.label(), first).into_any_element()
            }
            ListEntry::Active(idx, _) => self.snapshot.active.get(idx).map_or_else(
                || div().into_any_element(),
                |item| {
                    self.download_row(item, now(), window, cx)
                        .into_any_element()
                },
            ),
            ListEntry::History(idx, _) => self.snapshot.history.get(idx).map_or_else(
                || div().into_any_element(),
                |item| {
                    self.download_row(item, now(), window, cx)
                        .into_any_element()
                },
            ),
            ListEntry::LoadMore => row()
                .justify_center()
                .pt_2()
                .child(
                    Button::new("load-more")
                        .outline()
                        .label("Carregar mais")
                        .tab_index(0)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.request_load_more(cx);
                        })),
                )
                .into_any_element(),
        };
        div().w_full().pb_1().child(content).into_any_element()
    }

    fn request_load_more(&mut self, cx: &mut Context<Self>) {
        if self.snapshot.more && self.loading_more_limit != Some(self.snapshot.limit) {
            self.loading_more_limit = Some(self.snapshot.limit);
            self.send(Request::LoadMore, cx);
        }
    }

    fn download_row(
        &self,
        item: &Download,
        now: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = item.id;
        let id_u64 = id.cast_unsigned();
        let missing =
            matches!(item.status, Status::Completed(_)) && item.file == FileState::Missing;
        let title = item.title.clone().map_or_else(
            || SharedString::from(Arc::clone(&item.url)),
            SharedString::from,
        );
        let row_group = SharedString::from(format!("download-row-{id}"));

        let row_focus = window
            .use_keyed_state(("download-row-focus", id_u64), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();
        let row_focused = row_focus.contains_focused(window, cx);

        let body = self.row_body(item, &title, missing, now);
        let thumb = row_thumbnail(
            self.snapshot.thumbnail(item.thumbnail_url.as_deref()),
            item.duration,
            missing,
        );
        let actions = self.row_actions(item, missing, row_group.clone(), row_focused, cx);

        div()
            .id(("download", id_u64))
            .group(row_group)
            .track_focus(&row_focus)
            .flex()
            .items_center()
            .gap_3()
            .w_full()
            .rounded(px(10.))
            .px(px(10.))
            .py(px(8.))
            .hover(|style| style.bg(rgb(SURFACE)))
            .when(row_focused, |row| row.bg(rgb(SURFACE)))
            .child(thumb)
            .child(body)
            .child(actions)
    }

    fn row_body(&self, item: &Download, title: &SharedString, missing: bool, now: i64) -> Div {
        let id_u64 = item.id.cast_unsigned();
        let title_tip = title.clone();
        // Long titles are cut with an ellipsis; the full title shows on hover.
        let body = column().gap_1().flex_1().min_w_0().child(
            div()
                .id(("title", id_u64))
                .truncate()
                .text_size(px(15.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(TEXT))
                .child(title.clone())
                .tooltip(move |window, cx| Tooltip::new(title_tip.clone()).build(window, cx)),
        );

        if item.status.is_active() {
            let detail = match item.status {
                Status::Pending => "Na fila".to_owned(),
                Status::Cancelling => "Cancelando…".to_owned(),
                _ => {
                    let mut parts = vec![format!("{}%", item.progress)];
                    parts.extend(item.speed.and_then(format::speed));
                    parts.extend(item.eta.filter(|eta| *eta > 0).map(format::remaining));
                    parts.join(" · ")
                }
            };
            return body.gap(px(3.)).child(progress_bar(item.progress)).child(
                div()
                    .text_sm()
                    .text_color(rgb(OUTLINE))
                    .truncate()
                    .child(detail),
            );
        }

        body.child(self.row_subtitle(item, missing, now))
    }

    fn row_subtitle(&self, item: &Download, missing: bool, now: i64) -> AnyElement {
        let id_u64 = item.id.cast_unsigned();
        let offset = self.snapshot.utc_offset;
        match &item.status {
            Status::Failed(error) => {
                let reason = format::error_summary(error);
                let tip = match item.finished_at {
                    Some(finished) => SharedString::from(format!(
                        "{reason} · {}",
                        format::date_time(finished, offset)
                    )),
                    None => shared_cow(reason.clone()),
                };
                row()
                    .gap_0()
                    .min_w_0()
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(ERROR))
                            .child("Falhou"),
                    )
                    .child(
                        div()
                            .id(("error", id_u64))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(rgb(OUTLINE))
                            .child(format!(" · {reason}"))
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)),
                    )
                    .into_any_element()
            }
            Status::Completed(_) if missing => div()
                .id(("meta", id_u64))
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(WARNING))
                .truncate()
                .child("Arquivo não encontrado")
                .when_some(item.finished_at, |el, finished| {
                    let tip = SharedString::from(format::date_time(finished, offset));
                    el.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                })
                .into_any_element(),
            Status::Completed(_) => {
                let mut meta = Vec::new();
                if let FileState::Present(bytes) = item.file {
                    meta.push(format::size(bytes));
                }
                meta.push(item.format.label().into());
                if let Some(finished) = item.finished_at {
                    meta.push(format::when(finished, now, offset));
                }
                let mut tip_parts = Vec::new();
                if item.format == Format::Video {
                    tip_parts.extend(item.height.map(height_label));
                }
                if let Some(finished) = item.finished_at {
                    tip_parts.push(format::date_time(finished, offset));
                }
                let tip =
                    (!tip_parts.is_empty()).then(|| SharedString::from(tip_parts.join(" · ")));
                div()
                    .id(("meta", id_u64))
                    .text_sm()
                    .text_color(rgb(OUTLINE))
                    .truncate()
                    .child(meta.join(" · "))
                    .when_some(tip, |el, tip| {
                        el.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    })
                    .into_any_element()
            }
            _ => {
                let mut meta = vec!["Cancelado".to_owned()];
                if let Some(finished) = item.finished_at {
                    meta.push(format::when(finished, now, offset));
                }
                div()
                    .id(("meta", id_u64))
                    .text_sm()
                    .text_color(rgb(OUTLINE))
                    .truncate()
                    .child(meta.join(" · "))
                    .when_some(item.finished_at, |el, finished| {
                        let tip = SharedString::from(format::date_time(finished, offset));
                        el.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    })
                    .into_any_element()
            }
        }
    }

    fn row_actions(
        &self,
        item: &Download,
        missing: bool,
        row_group: SharedString,
        row_focused: bool,
        cx: &Context<Self>,
    ) -> Div {
        let id = item.id;
        let id_u64 = id.cast_unsigned();
        let ready = self.ready();
        let actions = row().flex_shrink_0().gap_1();

        if item.status.is_active() {
            return actions.child(
                row_icon_button(
                    ("cancel", id_u64),
                    "Cancelar download",
                    IconName::Close.into(),
                    row_group,
                    row_focused,
                )
                .inactive(!ready || matches!(item.status, Status::Cancelling))
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.send(Request::Cancel(id), cx);
                })),
            );
        }

        let completed = matches!(item.status, Status::Completed(_)) && !missing;
        let actions = if completed {
            actions.child(
                row_icon_button(
                    ("open-folder", id_u64),
                    "Mostrar na pasta",
                    app_icon("kmp/folder", 18.),
                    row_group.clone(),
                    row_focused,
                )
                .inactive(!ready)
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.send(Request::OpenFolder(id), cx);
                })),
            )
        } else if missing {
            actions.gap_2().child(
                outline_button(("redownload", id_u64), "Baixar de novo")
                    .inactive(!ready)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.send(Request::Retry(id), cx);
                    })),
            )
        } else {
            actions.gap_2().child(
                outline_button(("retry", id_u64), "Tentar de novo")
                    .icon(app_icon("lucide/rotate-ccw", 16.))
                    .inactive(!ready)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.send(Request::Retry(id), cx);
                    })),
            )
        };
        actions.child(self.more_menu(item.id, completed, row_group, row_focused, cx))
    }

    fn find_download(&self, id: i64) -> Option<&Download> {
        self.snapshot
            .history
            .iter()
            .chain(self.snapshot.active.iter())
            .find(|item| item.id == id)
    }

    fn details_for(&self, item: &Download) -> DownloadDetails {
        DownloadDetails {
            title: item.title.clone().map_or_else(
                || SharedString::from(Arc::clone(&item.url)),
                SharedString::from,
            ),
            url: Arc::clone(&item.url),
            format: item.format.name(),
            resolution: (item.format == Format::Video)
                .then(|| item.height.map(height_label))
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

    fn more_menu(
        &self,
        id: i64,
        completed: bool,
        row_group: SharedString,
        row_focused: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let view = cx.weak_entity();

        row_icon_button(
            ("actions", id.cast_unsigned()),
            "Mais opções",
            app_icon("kmp/more", 18.),
            row_group,
            row_focused,
        )
        .inactive(!self.ready())
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            let show_details = view.clone();
            let copy = view.clone();
            let redownload = view.clone();
            let remove = view.clone();

            let menu = menu
                .item(
                    PopupMenuItem::new("Detalhes").on_click(move |_, window, cx| {
                        let _ = show_details.update(cx, |view, cx| {
                            if let Some(item) = view.find_download(id) {
                                view.details = Some(view.details_for(item));
                                view.details_focus.focus(window, cx);
                                cx.notify();
                            }
                        });
                    }),
                )
                .item(PopupMenuItem::new("Copiar link").on_click(move |_, _, cx| {
                    let _ = copy.update(cx, |view, cx| {
                        if let Some(url) = view.find_download(id).map(|item| item.url.to_string()) {
                            view.copy_link(url, cx);
                        }
                    });
                }))
                .item(
                    PopupMenuItem::new("Baixar de novo").on_click(move |_, _, cx| {
                        let _ = redownload.update(cx, |view, cx| {
                            if let Some((url, choice)) = view.find_download(id).map(|item| {
                                (
                                    item.url.to_string(),
                                    Choice {
                                        format: item.format,
                                        max_height: item.max_height,
                                        subtitles: item.subtitles,
                                    },
                                )
                            }) {
                                view.redownload(id, url, choice, completed, cx);
                            }
                        });
                    }),
                )
                .separator()
                .item(
                    PopupMenuItem::new("Remover da lista").on_click(move |_, _, cx| {
                        let _ = remove.update(cx, |view, cx| {
                            view.send(
                                Request::Remove {
                                    id,
                                    delete_file: false,
                                },
                                cx,
                            );
                        });
                    }),
                );
            if !completed {
                return menu;
            }
            let view = view.clone();
            menu.item(PopupMenuItem::new("Excluir arquivo e remover").on_click(
                move |_, window, cx| {
                    let _ = view.update(cx, |_, cx| {
                        Self::confirm(
                            "Apagar o arquivo baixado?",
                            "O arquivo e o registro serão removidos permanentemente.",
                            "Apagar arquivo",
                            move || Request::Remove {
                                id,
                                delete_file: true,
                            },
                            window,
                            cx,
                        );
                    });
                },
            ))
        })
    }

    fn details_modal(&self, details: &DownloadDetails, cx: &Context<Self>) -> Stateful<Div> {
        let copy_url = Arc::clone(&details.url);

        div()
            .id("details-backdrop")
            .track_focus(&self.details_focus)
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p_5()
            .bg(Hsla::from(rgb(0x0000_0000)).opacity(0.6))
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
                card()
                    .id("details-dialog")
                    .w_full()
                    .max_w(px(480.))
                    .p_5()
                    .gap_4()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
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

    /// Alerta em fluxo na tela de downloads, apenas quando falta uma ferramenta.
    fn missing_tools_alert(&self, cx: &Context<Self>) -> Option<Div> {
        let tools = &self.snapshot.tools;
        if !tools.missing() || tools.busy.is_some() {
            return None;
        }
        let mut names = Vec::new();
        if tools.yt_dlp.version.is_none() {
            names.push("yt-dlp");
        }
        if tools.ffmpeg.version.is_none() {
            names.push("ffmpeg");
        }
        Some(
            card()
                .flex_row()
                .items_center()
                .mx_5()
                .mb_4()
                .px_4()
                .py_2()
                .border_color(rgb(WARNING))
                .child(
                    div()
                        .flex_1()
                        .text_color(rgb(WARNING))
                        .child(format!("Para baixar, instale: {}.", names.join(" e "))),
                )
                .child(
                    outline_button("open-tools", "Abrir Ferramentas").on_click(cx.listener(
                        |view, _, _, cx| {
                            view.page = Page::Settings;
                            cx.notify();
                        },
                    )),
                ),
        )
    }

    // ── Configurações ────────────────────────────────────────────────────────────────

    fn settings(&self, window: &Window, cx: &Context<Self>) -> Stateful<Div> {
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
                    square_button("folder", "Selecionar pasta", app_icon("kmp/folder", 18.))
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
        let parallel_field = div()
            .flex()
            .flex_col()
            .justify_center()
            .size(px(CONTROL_HEIGHT))
            .rounded_lg()
            .bg(rgb(INSET))
            .border_1()
            .border_color(rgb(if focused { ACCENT } else { CONTROL_BORDER }))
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
        // The managed ffmpeg only exists on Windows; elsewhere it comes from the system.
        if tools.ffmpeg.version.is_none() && !cfg!(windows) {
            card = card.child(muted(
                "Instale o ffmpeg pelo gerenciador de pacotes do sistema.",
            ));
        }
        card
    }
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let link = (self.page == Page::Downloads).then(|| self.link(cx));
        let page = match self.page {
            Page::Downloads => self
                .downloads(link.as_deref().unwrap_or_default(), window, cx)
                .into_any_element(),
            Page::Settings => self.settings(window, cx).into_any_element(),
        };
        let feedback = self.feedback.as_ref().or(self
            .snapshot
            .notice
            .as_ref()
            .filter(|_| self.dismissed_notice != Some(self.snapshot.notice_id)));
        column()
            .relative()
            .size_full()
            .gap_0()
            .bg(rgb(BACKGROUND))
            .text_color(rgb(TEXT))
            .font_family(Theme::global(cx).font_family.clone())
            .text_size(px(14.))
            .when(client_title_bar(window), |layout| {
                layout.child(
                    gpui_kit::component::TitleBar::new()
                        .bg(rgb(RAIL))
                        .border_color(rgb(BORDER))
                        .text_color(rgb(TEXT))
                        .child(div().text_sm().child("Video Downloader"))
                        .when(self.page == Page::Downloads, |bar| {
                            // On Windows the bar's drag area would otherwise claim the
                            // press as a caption drag, and the button would never click.
                            bar.child(div().pr_1().occlude().child(settings_button(cx)))
                        }),
                )
            })
            // The notice takes its own row below the page, so it never covers content.
            .child(column().gap_0().flex_1().min_h_0().child(page))
            .when_some(feedback.cloned(), |layout, feedback| {
                layout.child(notice_bar(feedback, cx))
            })
            .when_some(link.as_deref(), |layout, link| {
                layout.when_some(self.preview_of(link), |layout, preview| {
                    layout.child(self.preview_modal(link, preview, cx))
                })
            })
            .when_some(self.details.as_ref(), |layout, details| {
                layout.child(self.details_modal(details, cx))
            })
    }
}

fn shared_cow(text: Cow<'static, str>) -> SharedString {
    match text {
        Cow::Borrowed(text) => SharedString::from(text),
        Cow::Owned(text) => SharedString::from(text),
    }
}

fn client_title_bar(window: &Window) -> bool {
    cfg!(any(target_os = "windows", target_os = "macos"))
        || (cfg!(target_os = "linux")
            && matches!(
                window.window_decorations(),
                gpui_kit::Decorations::Client { .. }
            ))
}

fn settings_button(cx: &Context<Desktop>) -> Button {
    icon_button(
        "open-settings",
        "Configurações",
        app_icon("kmp/gear", 18.),
        36.,
    )
    .on_click(cx.listener(|view, _, _, cx| {
        view.page = Page::Settings;
        cx.notify();
    }))
}

fn notice_bar(text: String, cx: &Context<Desktop>) -> Div {
    card()
        .flex_row()
        .items_center()
        .flex_shrink_0()
        .w_auto()
        .mx_5()
        .mb_5()
        .pl_4()
        .pr_1()
        .py_1()
        .child(div().flex_1().min_w_0().py_2().child(text))
        .child(
            icon_button(
                "dismiss-notice",
                "Fechar aviso",
                IconName::Close.into(),
                40.,
            )
            .on_click(cx.listener(|view, _, _, cx| {
                view.feedback = None;
                view.dismissed_notice = view
                    .snapshot
                    .notice
                    .as_ref()
                    .map(|_| view.snapshot.notice_id);
                cx.notify();
            })),
        )
}

fn progress_bar(progress: u8) -> Div {
    div()
        .my(px(2.))
        .h(px(4.))
        .w_full()
        .bg(rgb(SELECTED))
        .rounded_full()
        .child(
            div()
                .h_full()
                .w(relative(f32::from(progress.min(100)) / 100.))
                .bg(rgb(ACCENT))
                .rounded_full(),
        )
}

/// Miniatura compacta 96×54 (16:9) da linha de download, com selo de duração.
fn row_thumbnail(image: Option<Arc<RenderImage>>, duration: Option<f64>, dimmed: bool) -> Div {
    let frame = div()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .w(px(96.))
        .h(px(54.))
        .rounded(px(8.))
        .overflow_hidden()
        .bg(Hsla::from(rgb(ACCENT)).opacity(0.12))
        .when(dimmed, |frame| frame.opacity(0.6));
    let frame = match image {
        Some(image) => frame.child(img(image).size_full().object_fit(ObjectFit::Cover)),
        None => frame.child(
            Icon::new(IconName::Play)
                .with_size(px(16.))
                .text_color(rgb(OUTLINE)),
        ),
    };
    frame.when_some(duration.and_then(format::duration), |frame, duration| {
        frame.child(
            div()
                .absolute()
                .right(px(5.))
                .bottom(px(5.))
                .px(px(4.))
                .py(px(1.))
                .rounded(px(4.))
                .bg(Hsla::from(rgb(0x0000_0000)).opacity(0.78))
                .text_size(px(11.))
                .line_height(relative(1.1))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(TEXT))
                .child(duration),
        )
    })
}

/// Miniatura 16:9 com a duração no canto. Enquanto carrega usa skeleton; sem imagem,
/// um botão de play como espaço reservado.
fn thumbnail(
    image: Option<Arc<RenderImage>>,
    duration: Option<f64>,
    width: f32,
    loading: bool,
) -> Div {
    let height = width * 9. / 16.;
    if loading {
        return div()
            .flex_shrink_0()
            .w(px(width))
            .h(px(height))
            .rounded_md()
            .overflow_hidden()
            .child(Skeleton::new().size_full().rounded_md());
    }
    let frame = div()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .w(px(width))
        .h(px(height))
        .rounded_md()
        .overflow_hidden()
        .bg(Hsla::from(rgb(ACCENT)).opacity(0.12));
    let frame = match image {
        Some(image) => frame.child(img(image).size_full().object_fit(ObjectFit::Cover)),
        None => frame.child(
            Icon::new(IconName::Play)
                .with_size(px((width / 5.5).max(20.)))
                .text_color(rgb(MUTED)),
        ),
    };
    frame.when_some(duration.and_then(format::duration), |frame, duration| {
        frame.child(
            div()
                .absolute()
                .right(px(6.))
                .bottom(px(6.))
                .px(px(5.))
                .py(px(1.))
                .rounded(px(4.))
                .bg(Hsla::from(rgb(0x0000_0000)).opacity(0.78))
                .text_size(px(11.))
                .line_height(relative(1.1))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(TEXT))
                .child(duration),
        )
    })
}

/// Item de ferramenta: nome, versão e origem, com um selo de situação.
fn tool_item(name: &'static str, info: &crate::tools::ToolInfo, checked: bool) -> Div {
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

/// Selo de situação: texto na cor do tom sobre um fundo translúcido do mesmo tom.
fn pill_tag(label: &'static str, tone: u32) -> Tag {
    let color = Hsla::from(rgb(tone));
    Tag::custom(color.opacity(0.16), color, color.opacity(0.16))
        .rounded_full()
        .child(label)
}

fn detail_row(label: &'static str, value: impl Into<SharedString>) -> Div {
    column()
        .gap_0()
        .child(muted(label))
        .child(div().truncate().child(value.into()))
}

/// Rótulo de seção pequeno, em caixa alta.
fn eyebrow(label: &'static str) -> Div {
    div()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(MUTED))
        .child(label.to_uppercase())
}

fn group_header(label: &'static str, first: bool) -> Div {
    eyebrow(label)
        .px(px(10.))
        .pt(px(if first { 2. } else { 10. }))
        .pb(px(2.))
}

fn muted(text: impl Into<SharedString>) -> Div {
    div().text_sm().text_color(rgb(MUTED)).child(text.into())
}

/// Controle segmentado: opções lado a lado numa moldura, a escolhida em destaque.
fn segmented(options: impl IntoIterator<Item = Button>) -> Div {
    row()
        .gap_1()
        .p_1()
        .h(px(CONTROL_HEIGHT))
        .rounded_lg()
        .border_1()
        .border_color(rgb(CONTROL_BORDER))
        .bg(rgb(SURFACE))
        .children(options)
}

fn segment(id: SharedString, label: &'static str, selected: bool) -> Button {
    Button::new(id)
        .label(label)
        .selected(selected)
        .h_full()
        .px_4()
        .rounded_md()
        .border_0()
        // Selected: solid accent matching the active primary button, without an inner outline.
        .map(|button| {
            if selected {
                button
                    .primary()
                    .bg(rgb(ACCENT))
                    .text_color(rgb(ON_ACCENT))
                    .font_weight(FontWeight::SEMIBOLD)
            } else {
                button.ghost().text_color(rgb(MUTED))
            }
        })
        .tab_index(0)
}

/// Desabilita um botão mantendo o texto legível (`DISABLED_TEXT`).
trait Inactive {
    fn inactive(self, disabled: bool) -> Self;
}

impl Inactive for Button {
    fn inactive(self, disabled: bool) -> Self {
        self.disabled(disabled)
            .when(disabled, |button| button.text_color(rgb(DISABLED_TEXT)))
    }
}

fn row() -> Div {
    div().flex().items_center().gap_2()
}

fn column() -> Div {
    div().flex().flex_col().w_full().gap_3()
}

fn card() -> Div {
    column()
        .rounded_xl()
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER))
}

fn settings_card(title: &'static str) -> Div {
    card().gap_4().p_5().child(
        div()
            .text_size(px(15.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(title),
    )
}

fn app_icon(path: &'static str, size: f32) -> Icon {
    Icon::empty().path(path).with_size(px(size))
}

fn icon_button(id: &'static str, label: &'static str, icon: Icon, size: f32) -> Button {
    Button::new(id)
        .ghost()
        .child(icon)
        .size(px(size))
        .p_0()
        .accessibility_label(label)
        .tooltip(label)
        .tab_index(0)
}

/// Botão de ícone sem borda das linhas de download: esmaecido em repouso (contraste > 5:1)
/// e mais claro quando a linha está em hover ou foco.
fn row_icon_button(
    id: impl Into<ElementId>,
    label: &'static str,
    icon: Icon,
    row_group: SharedString,
    row_focused: bool,
) -> Button {
    Button::new(id)
        .ghost()
        .child(icon)
        .size(px(40.))
        .p_0()
        .text_color(rgb(if row_focused { TEXT } else { OUTLINE }))
        .group_hover(row_group, |style| style.text_color(rgb(TEXT)))
        .accessibility_label(label)
        .tooltip(label)
        .tab_index(0)
}

/// Botão quadrado de contorno, só com ícone (fechar, pasta, voltar).
fn square_button(id: &'static str, label: &'static str, icon: Icon) -> Button {
    Button::new(id)
        .outline()
        .child(icon.with_size(px(18.)))
        .size(px(CONTROL_HEIGHT))
        .p_0()
        .bg(gpui_kit::transparent_black())
        .border_color(rgb(CONTROL_BORDER))
        .accessibility_label(label)
        .tooltip(label)
        .tab_index(0)
}

fn outline_button(id: impl Into<ElementId>, label: &'static str) -> Button {
    Button::new(id)
        .outline()
        .label(label)
        .h(px(CONTROL_HEIGHT))
        .px_4()
        .bg(gpui_kit::transparent_black())
        .border_color(rgb(CONTROL_BORDER))
        .tab_index(0)
}

/// Ação principal de um card: contorno e texto na cor de destaque.
fn accent_outline(id: &'static str, label: &'static str) -> Button {
    outline_button(id, label)
        .border_color(rgb(ACCENT))
        .text_color(rgb(ACCENT))
}

fn primary(id: &'static str, label: impl Into<SharedString>, enabled: bool) -> Button {
    Button::new(id)
        .primary()
        .label(label)
        .disabled(!enabled)
        // Solid accent when it can act. Disabled, a faint accent fill keeps it recognizable
        // as the main action, apart from the outline buttons, with readable text (4,8:1).
        .border_1()
        .map(|button| {
            if enabled {
                button
                    .border_color(rgb(ACCENT))
                    .bg(rgb(ACCENT))
                    .text_color(rgb(ON_ACCENT))
            } else {
                let faint = Hsla::from(rgb(ACCENT)).opacity(0.10);
                button
                    .border_color(faint)
                    .bg(faint)
                    .text_color(rgb(DISABLED_TEXT))
            }
        })
        .font_weight(FontWeight::SEMIBOLD)
        .h(px(CONTROL_HEIGHT))
        .px_6()
        .tab_index(0)
}
