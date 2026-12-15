use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

const ICONS: &[(&str, &[u8])] = &[
    ("lucide/download", include_bytes!("../assets/download.svg")),
    (
        "lucide/rotate-ccw",
        include_bytes!("../assets/rotate-ccw.svg"),
    ),
    ("kmp/house", include_bytes!("../assets/house.svg")),
    ("kmp/house-fill", include_bytes!("../assets/house-fill.svg")),
    (
        "kmp/history",
        include_bytes!("../assets/ic_ph_clock_counter_clockwise.svg"),
    ),
    (
        "kmp/history-fill",
        include_bytes!("../assets/ic_ph_clock_counter_clockwise_fill.svg"),
    ),
    ("kmp/gear", include_bytes!("../assets/gear.svg")),
    ("kmp/gear-fill", include_bytes!("../assets/gear-fill.svg")),
    ("kmp/clipboard", include_bytes!("../assets/clipboard.svg")),
    ("kmp/folder", include_bytes!("../assets/folder.svg")),
    (
        "kmp/more",
        include_bytes!("../assets/dots_three_vertical.svg"),
    ),
    (
        "kmp/caret",
        include_bytes!("../assets/ic_ph_caret_down.svg"),
    ),
];

#[derive(Clone, Copy, Debug, Default)]
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = ICONS.iter().find(|(name, _)| *name == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut assets = gpui_kit::assets::Assets.list(path)?;
        assets.extend(
            ICONS
                .iter()
                .filter(|(name, _)| name.starts_with(path))
                .map(|(name, _)| SharedString::from(*name)),
        );
        Ok(assets)
    }
}
