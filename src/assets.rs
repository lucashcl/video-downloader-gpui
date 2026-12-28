use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

const ICON_NAMES: &[&str] = &[
    "lucide/rotate-ccw",
    "kmp/gear",
    "kmp/clipboard",
    "kmp/folder",
    "kmp/more",
];

fn embedded_icon(path: &str) -> Option<&'static [u8]> {
    match path {
        "lucide/rotate-ccw" => Some(include_bytes!("../assets/rotate-ccw.svg")),
        "kmp/gear" => Some(include_bytes!("../assets/gear.svg")),
        "kmp/clipboard" => Some(include_bytes!("../assets/clipboard.svg")),
        "kmp/folder" => Some(include_bytes!("../assets/folder.svg")),
        "kmp/more" => Some(include_bytes!("../assets/dots_three_vertical.svg")),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = embedded_icon(path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut assets = gpui_kit::assets::Assets.list(path)?;
        assets.extend(
            ICON_NAMES
                .iter()
                .filter(|name| name.starts_with(path))
                .map(|name| SharedString::from(*name)),
        );
        Ok(assets)
    }
}
