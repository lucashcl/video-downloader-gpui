//! Raiz da interface desktop em GPUI Kit.

mod components;
mod details;
mod downloads;
mod preview;
mod settings;
pub mod theme;

use std::ops::Range;
use std::sync::Arc;

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{IconName, Theme};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, AppContext, ClipboardItem, Context, Div, Entity, FocusHandle, InteractiveElement,
    IntoElement, ListAlignment, ListScrollEvent, ListState, ParentElement, PromptButton,
    PromptLevel, Render, ScrollHandle, Styled, Subscription, Task, Window, div, px, rgb,
};
use tokio::sync::{mpsc, watch};

use self::components::{app_icon, card, column, icon_button};
use self::downloads::ListEntry;
use self::settings::SaveStatus;
use self::theme::{BACKGROUND, BORDER, RAIL, TEXT};
use crate::assets::AppIcon;
use crate::model::{Choice, Format, Settings};
use crate::worker::{Request, Snapshot};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Page {
    Downloads,
    Settings,
}

pub struct Desktop {
    page: Page,
    format: Format,
    /// Resolução escolhida na prévia, junto do link a que se refere.
    quality: Option<(String, u32)>,
    subtitles: bool,
    url: Entity<InputState>,
    /// Resultado em cache de `video_url(&link).is_ok()`, atualizado quando o campo de URL muda.
    link_valid: bool,
    list_state: ListState,
    list_entries: Vec<ListEntry>,
    /// Download finalizado com os detalhes abertos na lista.
    expanded: Option<i64>,
    visible_range: Range<usize>,
    reported_thumbnails: Vec<Arc<str>>,
    settings_scroll: ScrollHandle,
    /// Consulta de metadados agendada após uma pausa na digitação.
    preview_task: Option<Task<()>>,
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
    preview_focus: FocusHandle,
    save_status: Option<SaveStatus>,
    /// Esconde o "Salvo" depois de alguns segundos.
    save_timer: Option<Task<()>>,
    _subscriptions: [Subscription; 3],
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
        let folder = cx.new(|cx| InputState::new(window, cx));
        let parallel = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = Self::subscriptions(&url, &folder, &parallel, window, cx);
        let list_state = ListState::new(0, ListAlignment::Top, px(240.));
        list_state.set_scroll_handler(cx.listener(|view, event: &ListScrollEvent, _, cx| {
            view.visible_range = event.visible_range.clone();
            view.sync_visible_thumbnails();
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
            url,
            link_valid: false,
            list_state,
            list_entries: Vec::new(),
            expanded: None,
            visible_range: 0..16,
            reported_thumbnails: Vec::new(),
            settings_scroll: ScrollHandle::new(),
            preview_task: None,
            loading_more_limit: None,
            pending_settings: None,
            folder,
            parallel,
            parallel_error: None,
            requests,
            snapshot: Arc::new(Snapshot::default()),
            feedback: None,
            dismissed_notice: None,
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
        self.rebuild_list_entries();
        let is_previewing = self.page == Page::Downloads && self.preview_of(&link).is_some();
        if !was_previewing && is_previewing {
            self.preview_focus.focus(window, cx);
        }
        cx.notify();
    }

    /// Link e configurações. As configurações se salvam sozinhas: texto ao confirmar
    /// ou sair do campo, o resto na hora.
    fn subscriptions(
        url: &Entity<InputState>,
        folder: &Entity<InputState>,
        parallel: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> [Subscription; 3] {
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
                folder,
                window,
                |view, _, event: &InputEvent, _, cx| match event {
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        view.save_folder(cx);
                        cx.notify();
                    }
                    InputEvent::Focus => cx.notify(),
                    InputEvent::Change => {}
                },
            ),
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

    pub(super) fn send(&mut self, request: Request, cx: &mut Context<Self>) -> bool {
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

    pub(super) fn current_settings(&self) -> Option<&Settings> {
        self.pending_settings
            .as_ref()
            .map(|(_, settings)| settings)
            .or(self.snapshot.settings.as_ref())
    }

    pub(super) fn ready(&self) -> bool {
        !self.snapshot.stopped && self.current_settings().is_some()
    }

    pub(super) fn link(&self, cx: &App) -> String {
        self.url.read(cx).value().trim().to_owned()
    }

    pub(super) fn set_link(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.url
            .update(cx, |input, cx| input.set_value(text.to_owned(), window, cx));
        self.schedule_preview(window, cx);
    }

    /// Salva uma alteração nas configurações, se ela mudar algo.
    pub(super) fn update_settings(
        &mut self,
        change: impl FnOnce(&mut Settings),
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn copy_download_link(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(url) = self.find_download(id).map(|item| item.url.to_string()) else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        self.feedback = Some("Link copiado.".into());
        cx.notify();
    }

    /// Baixa de novo com as mesmas escolhas. Um arquivo concluído continua na lista; os
    /// demais registros são reaproveitados.
    pub(super) fn redownload(&mut self, id: i64, completed: bool, cx: &mut Context<Self>) {
        if !self.ready() {
            return;
        }
        if !completed {
            self.send(Request::Retry(id), cx);
            return;
        }
        let Some((url, choice)) = self.find_download(id).map(|item| {
            (
                item.url.to_string(),
                Choice {
                    format: item.format,
                    max_height: item.max_height,
                    subtitles: item.subtitles,
                },
            )
        }) else {
            return;
        };
        self.send(Request::Enqueue(url, choice), cx);
    }

    pub(super) fn confirm(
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
    }
}

pub(super) fn client_title_bar(window: &Window) -> bool {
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
        app_icon(AppIcon::Gear, 18.),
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
