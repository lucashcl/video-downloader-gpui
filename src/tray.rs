use tokio::sync::mpsc;

#[cfg_attr(
    all(not(windows), not(test)),
    expect(
        dead_code,
        reason = "variantes construídas apenas na bandeja do Windows"
    )
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayCommand {
    Show,
    Quit,
}

#[cfg(any(windows, test))]
const MENU_SHOW_ID: &str = "show";
#[cfg(any(windows, test))]
const MENU_QUIT_ID: &str = "quit";

#[cfg(any(windows, test))]
fn command_for_menu_id(id: &str) -> Option<TrayCommand> {
    match id {
        MENU_SHOW_ID => Some(TrayCommand::Show),
        MENU_QUIT_ID => Some(TrayCommand::Quit),
        _ => None,
    }
}

pub struct TrayHandle {
    #[cfg(windows)]
    icon: tray_icon::TrayIcon,
}

impl TrayHandle {
    #[cfg_attr(
        not(windows),
        expect(
            clippy::unused_self,
            reason = "no Windows descarta o ícone da bandeja imediatamente"
        )
    )]
    pub fn remove(self) {
        #[cfg(windows)]
        {
            tray_icon::TrayIconEvent::set_event_handler(None::<fn(tray_icon::TrayIconEvent)>);
            tray_icon::menu::MenuEvent::set_event_handler(None::<fn(tray_icon::menu::MenuEvent)>);
            drop(self.icon);
        }
    }
}

#[cfg(windows)]
pub fn start() -> Option<(TrayHandle, mpsc::UnboundedReceiver<TrayCommand>)> {
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    let icon = match load_tray_icon() {
        Ok(icon) => icon,
        Err(error) => {
            eprintln!("Não foi possível carregar o ícone da bandeja. {error:#}");
            return None;
        }
    };

    let menu = Menu::new();
    let show_item = MenuItem::with_id(MENU_SHOW_ID, "Abrir Video Downloader", true, None);
    let separator = PredefinedMenuItem::separator();
    let quit_item = MenuItem::with_id(MENU_QUIT_ID, "Sair", true, None);
    if let Err(error) = menu.append_items(&[&show_item, &separator, &quit_item]) {
        eprintln!("Não foi possível montar o menu da bandeja. {error:#}");
        return None;
    }

    let tray_icon = match TrayIconBuilder::new()
        .with_tooltip("Video Downloader")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_icon(icon)
        .build()
    {
        Ok(tray_icon) => tray_icon,
        Err(error) => {
            eprintln!("Não foi possível criar o ícone na bandeja. {error:#}");
            return None;
        }
    };

    let (tx, rx) = mpsc::unbounded_channel();
    let icon_tx = tx.clone();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| match event {
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        }
        | TrayIconEvent::DoubleClick {
            button: MouseButton::Left,
            ..
        } => {
            let _ = icon_tx.send(TrayCommand::Show);
        }
        _ => {}
    }));
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        if let Some(command) = command_for_menu_id(event.id.as_ref()) {
            let _ = tx.send(command);
        }
    }));

    Some((TrayHandle { icon: tray_icon }, rx))
}

#[cfg(windows)]
fn load_tray_icon() -> anyhow::Result<tray_icon::Icon> {
    if let Ok(icon) = tray_icon::Icon::from_resource(1, Some((32, 32))) {
        return Ok(icon);
    }
    let decoded =
        image::load_from_memory(include_bytes!("../packaging/videodownloader-desktop.png"))
            .map_err(anyhow::Error::from)?
            .into_rgba8();
    let (width, height) = decoded.dimensions();
    tray_icon::Icon::from_rgba(decoded.into_raw(), width, height).map_err(anyhow::Error::from)
}

#[cfg(not(windows))]
pub fn start() -> Option<(TrayHandle, mpsc::UnboundedReceiver<TrayCommand>)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_menu_ids_to_tray_commands() {
        assert_eq!(command_for_menu_id("show"), Some(TrayCommand::Show));
        assert_eq!(command_for_menu_id("quit"), Some(TrayCommand::Quit));
        assert_eq!(command_for_menu_id("unknown"), None);
    }
}
