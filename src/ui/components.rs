//! Componentes reutilizáveis da interface desktop.

use std::borrow::Cow;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{Disableable, Icon, IconName, Selectable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Div, ElementId, FocusHandle, FontWeight, Hsla, InteractiveElement, MouseButton, ObjectFit,
    ParentElement, RenderImage, SharedString, Stateful, StatefulInteractiveElement, Styled,
    StyledImage, div, img, px, relative, rgb,
};

use super::theme::{
    ACCENT, BORDER, CONTROL_BORDER, CONTROL_HEIGHT, DISABLED_TEXT, MUTED, ON_ACCENT, OUTLINE,
    SELECTED, SURFACE, TEXT,
};
use crate::assets::AppIcon;
use crate::format;

pub(super) fn shared_cow(text: Cow<'static, str>) -> SharedString {
    match text {
        Cow::Borrowed(text) => SharedString::from(text),
        Cow::Owned(text) => SharedString::from(text),
    }
}

pub(super) fn progress_bar(progress: u8) -> Div {
    div()
        .h(px(6.))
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

#[derive(Clone, Copy)]
struct ThumbnailStyle {
    width: f32,
    radius: f32,
    dimmed: bool,
    loading: bool,
    badge_inset: f32,
    badge_px: f32,
    play_size: f32,
    play_color: u32,
}

/// Miniatura compacta (16:9) da linha de download, com selo de duração.
pub(super) fn row_thumbnail(
    image: Option<Arc<RenderImage>>,
    duration: Option<f64>,
    width: f32,
    dimmed: bool,
) -> Div {
    thumbnail_with_style(
        image,
        duration,
        ThumbnailStyle {
            width,
            radius: 6.,
            dimmed,
            loading: false,
            badge_inset: 4.,
            badge_px: 4.,
            play_size: 16.,
            play_color: OUTLINE,
        },
    )
}

/// Miniatura 16:9 com a duração no canto. Enquanto carrega usa skeleton; sem imagem,
/// um botão de play como espaço reservado.
pub(super) fn preview_thumbnail(
    image: Option<Arc<RenderImage>>,
    duration: Option<f64>,
    width: f32,
    loading: bool,
) -> Div {
    thumbnail_with_style(
        image,
        duration,
        ThumbnailStyle {
            width,
            radius: 6.,
            dimmed: false,
            loading,
            badge_inset: 6.,
            badge_px: 5.,
            play_size: (width / 5.5).max(20.),
            play_color: MUTED,
        },
    )
}

fn thumbnail_with_style(
    image: Option<Arc<RenderImage>>,
    duration: Option<f64>,
    style: ThumbnailStyle,
) -> Div {
    let height = style.width * 9. / 16.;
    if style.loading {
        return div()
            .flex_shrink_0()
            .w(px(style.width))
            .h(px(height))
            .rounded(px(style.radius))
            .overflow_hidden()
            .child(Skeleton::new().size_full().rounded(px(style.radius)));
    }
    let frame = div()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .w(px(style.width))
        .h(px(height))
        .rounded(px(style.radius))
        .overflow_hidden()
        .bg(Hsla::from(rgb(ACCENT)).opacity(0.12))
        .when(style.dimmed, |frame| frame.opacity(0.6));
    let frame = match image {
        Some(image) => frame.child(img(image).size_full().object_fit(ObjectFit::Cover)),
        None => frame.child(
            Icon::new(IconName::Play)
                .with_size(px(style.play_size))
                .text_color(rgb(style.play_color)),
        ),
    };
    frame.when_some(duration.and_then(format::duration), |frame, duration| {
        frame.child(
            div()
                .absolute()
                .right(px(style.badge_inset))
                .bottom(px(style.badge_inset))
                .px(px(style.badge_px))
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

/// Fundo escurecido e centralizado compartilhado entre modais.
pub(super) fn modal_backdrop(id: &'static str, focus: &FocusHandle, opacity: f32) -> Stateful<Div> {
    div()
        .id(id)
        .track_focus(focus)
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .p_5()
        .bg(Hsla::from(rgb(0x0000_0000)).opacity(opacity))
}

/// Cartão de diálogo que bloqueia cliques internos de fecharem o backdrop.
pub(super) fn modal_dialog(id: &'static str, max_width: f32) -> Stateful<Div> {
    card()
        .id(id)
        .w_full()
        .max_w(px(max_width))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
}

/// Moldura de campo de entrada com destaque de foco na cor de destaque.
pub(super) fn focused_input_frame(focused: bool, bg: u32) -> Div {
    div()
        .flex()
        .flex_col()
        .justify_center()
        .rounded_lg()
        .bg(rgb(bg))
        .border_1()
        .border_color(rgb(if focused { ACCENT } else { CONTROL_BORDER }))
}

/// Selo de situação: texto na cor do tom sobre um fundo translúcido do mesmo tom.
pub(super) fn pill_tag(label: &'static str, tone: u32) -> Tag {
    let color = Hsla::from(rgb(tone));
    Tag::custom(color.opacity(0.16), color, color.opacity(0.16))
        .rounded_full()
        .child(label)
}

/// Linha de detalhe: rótulo numa coluna fixa e valor ao lado, quebrando linha se preciso.
pub(super) fn detail_row(label: &'static str, value: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .gap_4()
        .text_sm()
        .child(
            div()
                .flex_shrink_0()
                .w(px(64.))
                .text_color(rgb(OUTLINE))
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(value.into()))
}

/// Título de um grupo de dias na lista.
pub(super) fn group_header(label: &'static str) -> Div {
    div()
        .px(px(10.))
        .pt_3()
        .pb(px(6.))
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(MUTED))
        .child(label)
}

/// Fatos curtos lado a lado, separados por espaço; o que não cabe é cortado.
pub(super) fn facts(items: impl IntoIterator<Item = SharedString>) -> Div {
    row()
        .gap(px(14.))
        .min_w_0()
        .overflow_hidden()
        .text_sm()
        .text_color(rgb(OUTLINE))
        .children(
            items
                .into_iter()
                .map(|fact| div().flex_shrink_0().whitespace_nowrap().child(fact)),
        )
}

pub(super) fn muted(text: impl Into<SharedString>) -> Div {
    div().text_sm().text_color(rgb(MUTED)).child(text.into())
}

/// Controle segmentado: opções lado a lado numa moldura, a escolhida em destaque.
pub(super) fn segmented(options: impl IntoIterator<Item = Button>) -> Div {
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

pub(super) fn segment(id: SharedString, label: &'static str, selected: bool) -> Button {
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
pub(super) trait Inactive {
    fn inactive(self, disabled: bool) -> Self;
}

impl Inactive for Button {
    fn inactive(self, disabled: bool) -> Self {
        self.disabled(disabled)
            .when(disabled, |button| button.text_color(rgb(DISABLED_TEXT)))
    }
}

pub(super) fn row() -> Div {
    div().flex().items_center().gap_2()
}

pub(super) fn column() -> Div {
    div().flex().flex_col().w_full().gap_3()
}

pub(super) fn card() -> Div {
    column()
        .rounded_xl()
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER))
}

/// Grupo de configurações: título e linhas numa só superfície, separadas por divisórias.
pub(super) fn settings_group(title: &'static str, rows: impl IntoIterator<Item = Div>) -> Div {
    column()
        .gap_2()
        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
        .child(
            column()
                .gap_0()
                .px_4()
                .rounded(px(10.))
                .bg(rgb(SURFACE))
                .children(rows.into_iter().enumerate().map(|(index, row)| {
                    row.when(index > 0, |row| row.border_t_1().border_color(rgb(BORDER)))
                })),
        )
}

/// Linha de configuração: rótulo e detalhe à esquerda; o controle entra como filho à direita
/// e desce para a linha de baixo quando não cabe.
pub(super) fn setting_row(title: &'static str, detail: Option<Div>) -> Div {
    row()
        .flex_wrap()
        .gap_x_4()
        .gap_y_2()
        .min_h(px(60.))
        .py_3()
        .child(
            div()
                .flex_1()
                .min_w(px(180.))
                .child(div().child(title))
                .children(detail),
        )
}

/// Linha só com texto, para o andamento ou o resultado de uma ação do grupo.
pub(super) fn status_row(text: impl Into<SharedString>) -> Div {
    div()
        .py_3()
        .text_sm()
        .text_color(rgb(MUTED))
        .child(text.into())
}

/// Texto de apoio abaixo ou ao lado de um rótulo.
pub(super) fn hint(text: impl Into<SharedString>) -> Div {
    div().text_sm().text_color(rgb(OUTLINE)).child(text.into())
}

pub(super) fn app_icon(icon: AppIcon, size: f32) -> Icon {
    Icon::empty().path(icon.path()).with_size(px(size))
}

pub(super) fn icon_button(id: &'static str, label: &'static str, icon: Icon, size: f32) -> Button {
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
pub(super) fn row_icon_button(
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
pub(super) fn square_button(id: &'static str, label: &'static str, icon: Icon) -> Button {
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

pub(super) fn outline_button(id: impl Into<ElementId>, label: &'static str) -> Button {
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
pub(super) fn accent_outline(id: &'static str, label: &'static str) -> Button {
    outline_button(id, label)
        .border_color(rgb(ACCENT))
        .text_color(rgb(ACCENT))
}

pub(super) fn primary(id: &'static str, label: impl Into<SharedString>, enabled: bool) -> Button {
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
