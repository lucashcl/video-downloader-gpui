//! Tela principal de downloads: entrada de link e lista virtualizada.

use std::sync::Arc;

use gpui_kit::component::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Anchor, AnyElement, Context, Div, Focusable, FontWeight, InteractiveElement, IntoElement,
    ListOffset, ParentElement, Role, SharedString, Stateful, StatefulInteractiveElement, Styled,
    Window, div, list, px, rgb,
};

use super::components::{
    Inactive, app_icon, card, column, facts, focused_input_frame, group_header, icon_button, muted,
    outline_button, primary, progress_bar, row, row_icon_button, row_thumbnail, shared_cow,
    square_button,
};
use super::theme::{ACCENT, BORDER, CONTROL_HEIGHT, ERROR, OUTLINE, SURFACE, WARNING};
use super::{Desktop, Page, client_title_bar};
use crate::assets::AppIcon;
use crate::format;
use crate::model::{Download, FileState, Format, Status, now};
use crate::worker::Request;

/// Largura das miniaturas no bloco de downloads em andamento e no histórico.
const ACTIVE_THUMBNAIL: f32 = 80.;
const HISTORY_THUMBNAIL: f32 = 88.;
/// Espaço em volta e entre as partes de uma linha do histórico.
const ROW_PADDING: f32 = 10.;
const ROW_GAP: f32 = 14.;

/// Entrada virtualizada da lista de downloads, recalculada apenas quando o snapshot muda.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ListEntry {
    /// Item do bloco em andamento; o primeiro e o último arredondam os cantos do bloco.
    Active {
        index: usize,
        id: i64,
        first: bool,
        last: bool,
    },
    Header(format::DayGroup),
    History(usize, i64),
    LoadMore,
}

impl Desktop {
    pub(super) fn downloads(&self, link: &str, window: &Window, cx: &mut Context<Self>) -> Div {
        column()
            .flex_1()
            .min_h_0()
            .gap_0()
            .child(self.link_entry(link, window, cx))
            .children(self.missing_tools_alert(cx))
            .child(self.download_list(cx))
    }

    fn link_entry(&self, link: &str, window: &Window, cx: &Context<Self>) -> Div {
        let focused = self
            .url
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx);
        let action = if link.is_empty() {
            icon_button(
                "paste",
                "Colar link",
                app_icon(AppIcon::Clipboard, 18.),
                32.,
            )
            .on_click(cx.listener(|view, _, window, cx| {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    view.set_link(&text, window, cx);
                }
            }))
        } else {
            icon_button("clear-link", "Limpar link", IconName::Close.into(), 32.)
                .on_click(cx.listener(|view, _, window, cx| view.set_link("", window, cx)))
        };
        let url_field = focused_input_frame(focused, SURFACE)
            .flex_1()
            .min_w_0()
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
                    square_button(
                        "open-settings",
                        "Configurações",
                        app_icon(AppIcon::Gear, 18.),
                    )
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.page = Page::Settings;
                        cx.notify();
                    })),
                )
            })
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

    pub(super) fn rebuild_list_entries(&mut self) {
        let mut active: Vec<(usize, &Download)> = self.snapshot.active.iter().enumerate().collect();
        active.sort_by_key(|(_, item)| std::cmp::Reverse((item.created_at, item.id)));

        let history = &self.snapshot.history;
        let mut entries = Vec::with_capacity(active.len() + history.len() + 5);
        let last_active = active.len().saturating_sub(1);
        for (position, (index, item)) in active.into_iter().enumerate() {
            entries.push(ListEntry::Active {
                index,
                id: item.id,
                first: position == 0,
                last: position == last_active,
            });
        }
        let now = now();
        let mut current = None;
        for (index, item) in history.iter().enumerate() {
            let group = format::day_group(item.finished_at, now, self.snapshot.utc_offset);
            if current != Some(group) {
                current = Some(group);
                entries.push(ListEntry::Header(group));
            }
            entries.push(ListEntry::History(index, item.id));
        }
        if self.snapshot.more {
            entries.push(ListEntry::LoadMore);
        }
        // A retried or removed download leaves the history, and its details close with it.
        if self
            .expanded
            .is_some_and(|id| !history.iter().any(|item| item.id == id))
        {
            self.expanded = None;
        }

        if entries != self.list_entries {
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
            let top = self.list_state.logical_scroll_top();
            self.list_state.splice(prefix..old_end, new_count);
            // The list keeps its first row in place, which would push a new download above
            // the visible area. At the top, stay at the top.
            if top.item_ix == 0 && top.offset_in_item <= px(0.) {
                self.list_state.scroll_to(ListOffset {
                    item_ix: 0,
                    offset_in_item: px(0.),
                });
            }
        }
        self.sync_visible_thumbnails();
    }

    /// Informa ao worker apenas as miniaturas visíveis (com pequena margem) para manter VRAM baixa.
    pub(super) fn sync_visible_thumbnails(&mut self) {
        const MARGIN: usize = 4;
        if self.page != Page::Downloads {
            return;
        }
        let len = self.list_entries.len();
        let start = self.visible_range.start.saturating_sub(MARGIN).min(len);
        let end = self.visible_range.end.saturating_add(MARGIN).min(len);
        let mut urls: Vec<Arc<str>> = Vec::new();
        for &entry in &self.list_entries[start..end] {
            let item = match entry {
                ListEntry::Active { index, .. } => self.snapshot.active.get(index),
                ListEntry::History(idx, _) => self.snapshot.history.get(idx),
                ListEntry::Header(_) | ListEntry::LoadMore => None,
            };
            if let Some(url) = item.and_then(|item| item.thumbnail_url.as_ref())
                && !urls
                    .iter()
                    .any(|existing| existing.as_ref() == url.as_ref())
            {
                urls.push(Arc::clone(url));
            }
        }
        if urls != self.reported_thumbnails {
            self.reported_thumbnails.clone_from(&urls);
            let _ = self.requests.try_send(Request::VisibleThumbnails(urls));
        }
    }

    fn download_list(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.list_entries.is_empty() {
            if !self.ready() {
                return div().flex_1().into_any_element();
            }
            let message = column()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .text_size(px(16.))
                        .child("Cole um link acima para começar."),
                )
                .child(
                    muted("Seus downloads aparecem aqui, dos mais recentes aos mais antigos.")
                        .text_center(),
                );
            return div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .p_5()
                .child(message)
                .into_any_element();
        }

        // 10 px outer padding + 10 px row padding = 20 px, aligning thumbnails with the URL field.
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
        let empty = || div().into_any_element();
        match entry {
            ListEntry::Active {
                index, first, last, ..
            } => self.snapshot.active.get(index).map_or_else(empty, |item| {
                self.active_row(item, first, last, cx).into_any_element()
            }),
            ListEntry::Header(group) => group_header(group.label()).into_any_element(),
            ListEntry::History(index, _) => {
                self.snapshot.history.get(index).map_or_else(empty, |item| {
                    self.history_row(item, now(), window, cx).into_any_element()
                })
            }
            ListEntry::LoadMore => row()
                .justify_center()
                .pt_3()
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
        }
    }

    pub(super) fn request_load_more(&mut self, cx: &mut Context<Self>) {
        if self.snapshot.more && self.loading_more_limit != Some(self.snapshot.limit) {
            self.loading_more_limit = Some(self.snapshot.limit);
            self.send(Request::LoadMore, cx);
        }
    }

    /// Abre os detalhes do download, fechando os de outro, ou fecha se já estavam abertos.
    fn toggle_details(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let previous = self.expanded.take();
        if previous != Some(id) {
            self.expanded = Some(id);
        }
        for (index, entry) in self.list_entries.iter().enumerate() {
            if matches!(entry, ListEntry::History(_, item) if *item == id || previous == Some(*item))
            {
                self.list_state.remeasure_items(index..index + 1);
            }
        }
        if self.expanded.is_some() {
            // The first frame measures the open row; the second can scroll it into view.
            cx.on_next_frame(window, move |_, window, cx| {
                cx.on_next_frame(window, move |view, _, cx| view.reveal_details(id, cx));
                cx.notify();
            });
        }
        cx.notify();
    }

    fn reveal_details(&self, id: i64, cx: &mut Context<Self>) {
        let position = self
            .list_entries
            .iter()
            .position(|entry| matches!(entry, ListEntry::History(_, item) if *item == id));
        if let Some(index) = position
            && self.expanded == Some(id)
        {
            self.list_state.scroll_to_reveal_item(index);
            cx.notify();
        }
    }

    /// Item do bloco em andamento, com a barra de progresso e o botão de cancelar.
    fn active_row(&self, item: &Download, first: bool, last: bool, cx: &Context<Self>) -> Div {
        let id = item.id;
        let id_u64 = id.cast_unsigned();
        let row_group = SharedString::from(format!("active-row-{id}"));
        let progress = match item.status {
            Status::Pending => facts(["Na fila".into()]),
            Status::Cancelling => facts(["Cancelando…".into()]),
            _ => {
                let mut parts: Vec<SharedString> = Vec::new();
                parts.extend(item.speed.and_then(format::speed).map(SharedString::from));
                parts.extend(
                    item.eta
                        .filter(|eta| *eta > 0)
                        .map(|eta| SharedString::from(format::remaining(eta))),
                );
                row()
                    .gap(px(ROW_GAP))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{}%", item.progress)),
                    )
                    .child(facts(parts))
            }
        };
        let content = row()
            .group(row_group.clone())
            .gap(px(ROW_GAP))
            .py(px(10.))
            .when(!first, |row| row.border_t_1().border_color(rgb(BORDER)))
            .child(row_thumbnail(
                self.snapshot.thumbnail(item.thumbnail_url.as_deref()),
                item.duration,
                ACTIVE_THUMBNAIL,
                false,
            ))
            .child(
                column()
                    .flex_1()
                    .min_w_0()
                    .gap(px(5.))
                    .child(title_line(item, false).text_size(px(14.)))
                    .child(progress_bar(item.progress))
                    .child(progress),
            )
            .child(
                row_icon_button(
                    ("cancel", id_u64),
                    "Cancelar download",
                    IconName::Close.into(),
                    row_group,
                    false,
                )
                .inactive(!self.ready() || matches!(item.status, Status::Cancelling))
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.send(Request::Cancel(id), cx);
                })),
            );
        // 10 px outer margin + the list's own padding line the block up with the URL field.
        div().px(px(ROW_PADDING)).when(last, Styled::pb_1).child(
            div()
                .px(px(14.))
                .bg(rgb(SURFACE))
                .when(first, |block| block.pt_1().rounded_t(px(10.)))
                .when(last, |block| block.pb_1().rounded_b(px(10.)))
                .child(content),
        )
    }

    /// Linha do histórico. O texto abre e fecha os detalhes; as ações ficam à direita.
    fn history_row(
        &self,
        item: &Download,
        now: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = item.id;
        let id_u64 = id.cast_unsigned();
        let expanded = self.expanded == Some(id);
        let missing =
            matches!(item.status, Status::Completed(_)) && item.file == FileState::Missing;
        let row_group = SharedString::from(format!("download-row-{id}"));

        let row_focus = window
            .use_keyed_state(("download-row-focus", id_u64), cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();
        let row_focused = row_focus.contains_focused(window, cx);
        let highlighted = expanded || row_focused;

        let main = column()
            .id(("details", id_u64))
            .role(Role::Button)
            .aria_label(title_text(item))
            .aria_expanded(expanded)
            .tab_index(0)
            .cursor_pointer()
            .flex_1()
            .min_w_0()
            .gap_1()
            .rounded(px(6.))
            // Room for the focus ring around the text, without moving the text itself.
            .px(px(6.))
            .mx(px(-7.))
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .focus_visible(|style| style.border_color(rgb(ACCENT)))
            .child(title_line(item, expanded).text_size(px(15.)))
            .child(self.row_subtitle(item, missing, now))
            .on_click(cx.listener(move |view, _, window, cx| {
                view.toggle_details(id, window, cx);
            }));

        let line = div()
            .id(("download", id_u64))
            .group(row_group.clone())
            .track_focus(&row_focus)
            .flex()
            .items_center()
            .gap(px(ROW_GAP))
            .w_full()
            .map(|row| {
                if expanded {
                    row.rounded_t(px(10.))
                } else {
                    row.rounded(px(10.))
                }
            })
            .px(px(ROW_PADDING))
            .py_2()
            .hover(|style| style.bg(rgb(SURFACE)))
            .when(highlighted, |row| row.bg(rgb(SURFACE)))
            .child(row_thumbnail(
                self.snapshot.thumbnail(item.thumbnail_url.as_deref()),
                item.duration,
                HISTORY_THUMBNAIL,
                missing || matches!(item.status, Status::Failed(_)),
            ))
            .child(main)
            .child(self.row_actions(item, missing, row_group, highlighted, cx));

        div().w_full().child(line).when(expanded, |entry| {
            let indent = ROW_PADDING + HISTORY_THUMBNAIL + ROW_GAP;
            entry.child(self.row_details(item, indent, cx))
        })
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
                    .gap_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(ERROR))
                            .child("Falhou."),
                    )
                    .child(
                        div()
                            .id(("error", id_u64))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(rgb(OUTLINE))
                            .child(shared_cow(reason))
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
                let mut meta: Vec<SharedString> = Vec::new();
                if let FileState::Present(bytes) = item.file {
                    meta.push(format::size(bytes).into());
                }
                meta.push(match item.height {
                    Some(height) if item.format == Format::Video => {
                        format::height_label(height).into()
                    }
                    _ => item.format.label().into(),
                });
                if let Some(finished) = item.finished_at {
                    meta.push(format::when(finished, now, offset).into());
                }
                facts(meta)
                    .id(("meta", id_u64))
                    .when_some(item.finished_at, |el, finished| {
                        let tip = SharedString::from(format::date_time(finished, offset));
                        el.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    })
                    .into_any_element()
            }
            _ => {
                let mut meta = vec![SharedString::from("Cancelado")];
                if let Some(finished) = item.finished_at {
                    meta.push(format::when(finished, now, offset).into());
                }
                facts(meta)
                    .id(("meta", id_u64))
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

        let completed = matches!(item.status, Status::Completed(_)) && !missing;
        let actions = if completed {
            actions.child(
                row_icon_button(
                    ("open-folder", id_u64),
                    "Mostrar na pasta",
                    app_icon(AppIcon::Folder, 18.),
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
                    .icon(app_icon(AppIcon::RotateCcw, 16.))
                    .inactive(!ready)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.send(Request::Retry(id), cx);
                    })),
            )
        };
        actions.child(self.more_menu(item.id, completed, row_group, row_focused, cx))
    }

    pub(super) fn find_download(&self, id: i64) -> Option<&Download> {
        self.snapshot
            .history
            .iter()
            .chain(self.snapshot.active.iter())
            .find(|item| item.id == id)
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
            app_icon(AppIcon::More, 18.),
            row_group,
            row_focused,
        )
        .inactive(!self.ready())
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            let copy = view.clone();
            let redownload = view.clone();
            let remove = view.clone();

            let menu = menu
                .item(PopupMenuItem::new("Copiar link").on_click(move |_, _, cx| {
                    let _ = copy.update(cx, |view, cx| view.copy_download_link(id, cx));
                }))
                .item(
                    PopupMenuItem::new("Baixar de novo").on_click(move |_, _, cx| {
                        let _ =
                            redownload.update(cx, |view, cx| view.redownload(id, completed, cx));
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
}

fn title_text(item: &Download) -> SharedString {
    item.title.clone().map_or_else(
        || SharedString::from(Arc::clone(&item.url)),
        SharedString::from,
    )
}

/// Título numa linha só: o que não cabe termina em reticências e aparece inteiro no tooltip.
/// Com `full`, quebra em quantas linhas precisar e dispensa o tooltip.
fn title_line(item: &Download, full: bool) -> Stateful<Div> {
    let title = title_text(item);
    let tip = title.clone();
    div()
        .id(("title", item.id.cast_unsigned()))
        .font_weight(FontWeight::MEDIUM)
        .child(title)
        .when(!full, |line| {
            line.truncate()
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        })
}
