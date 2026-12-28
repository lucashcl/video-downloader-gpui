//! Paleta de cores, dimensões base e configuração do tema GPUI Kit.

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, px, rgb};

pub(super) const BACKGROUND: u32 = 0x0014_1218;
/// Barra de título e fundo de miniaturas sem imagem.
pub(super) const RAIL: u32 = 0x001D_1B20;
/// Superfície de cards, campos e hover de linhas.
pub(super) const SURFACE: u32 = 0x0021_1F26;
/// Fundo rebaixado dentro de cards (prévia, itens de ferramentas, campo de conexões).
pub(super) const INSET: u32 = 0x001A_1820;
pub(super) const SELECTED: u32 = 0x0033_2D41;
pub(super) const BORDER: u32 = 0x002E_2B36;
/// Borda de campos de texto, botões de contorno e chips inativos.
pub(super) const CONTROL_BORDER: u32 = 0x0049_454F;
pub(super) const TEXT: u32 = 0x00E6_E0E9;
pub(super) const MUTED: u32 = 0x00CA_C4D0;
/// Metadados secundários e ícones em repouso.
pub(super) const OUTLINE: u32 = 0x0093_8F99;
/// Texto de controles desabilitados; mantém contraste mínimo de 4,5:1 sobre `SURFACE`.
pub(super) const DISABLED_TEXT: u32 = 0x008A_8494;
pub(super) const ACCENT: u32 = 0x00D0_BCFF;
pub(super) const ON_ACCENT: u32 = 0x0038_1E72;
pub(super) const ERROR: u32 = 0x00F2_B8B5;
pub(super) const SUCCESS: u32 = 0x0081_C784;
pub(super) const WARNING: u32 = 0x00FF_B74D;

/// Altura compartilhada pelo campo de URL, controles segmentados e botões principais.
pub(super) const CONTROL_HEIGHT: f32 = 40.;
/// Altura de chips de filtro e da busca.
pub(super) const CHIP_HEIGHT: f32 = 36.;
/// Altura dos controles nas linhas de Configurações e no modal do link.
pub(super) const SETTING_CONTROL_HEIGHT: f32 = 36.;

pub fn configure(cx: &mut App) {
    gpui_kit::init(cx);
    Theme::change(ThemeMode::Dark, None, cx);
    let theme = Theme::global_mut(cx);
    let mut tokens = theme.semantic_tokens();
    tokens.colors.background = rgb(BACKGROUND).into();
    tokens.colors.surface = rgb(SURFACE).into();
    tokens.colors.foreground = rgb(TEXT).into();
    tokens.colors.muted = rgb(SURFACE).into();
    tokens.colors.muted_foreground = rgb(MUTED).into();
    tokens.colors.border = rgb(BORDER).into();
    tokens.colors.input = rgb(CONTROL_BORDER).into();
    tokens.colors.primary = rgb(ACCENT).into();
    tokens.colors.primary_foreground = rgb(ON_ACCENT).into();
    tokens.colors.ring = rgb(ACCENT).into();
    tokens.radius.md = px(8.);
    theme.apply_semantic_tokens(&tokens);
    // Semantic tokens leave component colors alone: primary buttons (Baixar, the
    // selected filter) need the accent set explicitly, or they render white.
    let accent: gpui_kit::Hsla = rgb(ACCENT).into();
    let on_accent: gpui_kit::Hsla = rgb(ON_ACCENT).into();
    let accent_hover = accent.blend(gpui_kit::white().opacity(0.12));
    let accent_active = accent.blend(gpui_kit::black().opacity(0.12));
    theme.button_primary = accent;
    theme.button_primary_hover = accent_hover;
    theme.button_primary_active = accent_active;
    theme.button_primary_foreground = on_accent;
    theme.tokens.button_primary = accent.into();
    theme.tokens.button_primary_hover = accent_hover.into();
    theme.tokens.button_primary_active = accent_active.into();
    theme.tokens.button_primary_foreground = on_accent.into();
    Theme::sync_base(cx);
}
