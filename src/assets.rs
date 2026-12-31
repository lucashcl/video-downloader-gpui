use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

/// Ícones SVG embutidos no binário e validados em tempo de compilação.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppIcon {
    Clipboard,
    Folder,
    Gear,
    More,
    RotateCcw,
}

impl AppIcon {
    const ALL: [Self; 5] = [
        Self::RotateCcw,
        Self::Gear,
        Self::Clipboard,
        Self::Folder,
        Self::More,
    ];

    #[must_use]
    pub const fn path(self) -> &'static str {
        match self {
            Self::RotateCcw => "lucide/rotate-ccw",
            Self::Gear => "kmp/gear",
            Self::Clipboard => "kmp/clipboard",
            Self::Folder => "kmp/folder",
            Self::More => "kmp/more",
        }
    }

    const fn bytes(self) -> &'static [u8] {
        match self {
            Self::RotateCcw => include_bytes!("../assets/rotate-ccw.svg"),
            Self::Gear => include_bytes!("../assets/gear.svg"),
            Self::Clipboard => include_bytes!("../assets/clipboard.svg"),
            Self::Folder => include_bytes!("../assets/folder.svg"),
            Self::More => include_bytes!("../assets/dots_three_vertical.svg"),
        }
    }

    fn from_path(path: &str) -> Option<Self> {
        match path {
            "lucide/rotate-ccw" => Some(Self::RotateCcw),
            "kmp/gear" => Some(Self::Gear),
            "kmp/clipboard" => Some(Self::Clipboard),
            "kmp/folder" => Some(Self::Folder),
            "kmp/more" => Some(Self::More),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(icon) = AppIcon::from_path(path) {
            return Ok(Some(Cow::Borrowed(icon.bytes())));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut assets = gpui_kit::assets::Assets.list(path)?;
        assets.extend(
            AppIcon::ALL
                .into_iter()
                .map(AppIcon::path)
                .filter(|name| name.starts_with(path))
                .map(SharedString::from),
        );
        Ok(assets)
    }
}
