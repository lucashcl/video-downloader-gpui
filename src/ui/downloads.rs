//! Tela principal de downloads: entrada de link, barra de filtros e lista virtualizada.

use std::sync::Arc;

use gpui_kit::component::button::Button;
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, Selectable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Anchor, AnyElement, Context, Div, Focusable, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, list,
    px, rgb,
};

use super::components::{
    Inactive, app_icon, card, column, focused_input_frame, group_header, icon_button, muted,
    outline_button, primary, progress_bar, row, row_icon_button, row_thumbnail, shared_cow,
    square_button,
};
use super::theme::{
    ACCENT, BORDER, CHIP_HEIGHT, CONTROL_BORDER, CONTROL_HEIGHT, ERROR, MUTED, OUTLINE, SURFACE,
    TEXT, WARNING,
};
use super::{Desktop, Page, client_title_bar};
use crate::assets::AppIcon;
use crate::format;
use crate::model::{
    Choice, Download, FileState, Filter, Format, Status, matches_normalized_query, normalize_query,
    now,
};
use crate::worker::Request;

/// Entrada virtualizada da lista de downloads, recalculada apenas quando o snapshot ou filtro muda.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ListEntry {
    Header(format::DayGroup, bool),
    Active(usize, i64),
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

    pub(super) fn rebuild_list_entries(&mut self, reset_scroll: bool) {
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
            self.visible_range = 0..16;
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
                ListEntry::Active(idx, _) => self.snapshot.active.get(idx),
                ListEntry::History(idx, _) => self.snapshot.history.get(idx),
                ListEntry::Header(..) | ListEntry::LoadMore => None,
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

    pub(super) fn request_load_more(&mut self, cx: &mut Context<Self>) {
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
                    tip_parts.extend(item.height.map(format::height_label));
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
}
