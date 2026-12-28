#![cfg_attr(windows, windows_subsystem = "windows")]

mod assets;
mod format;
mod instance;
mod media;
mod model;
mod store;
mod thumbnail;
mod tools;
mod tray;
mod ui;
mod worker;

use std::cell::{Cell, RefCell};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::{Theme, ThemeMode, TitleBar};
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Bounds, QuitMode, WindowBounds, WindowOptions, px, rgb, size,
};
use tokio::sync::{mpsc, watch};

use worker::{Backend, Request, Snapshot};

fn configure_theme(cx: &mut App) {
    gpui_kit::init(cx);
    Theme::change(ThemeMode::Dark, None, cx);
    let theme = Theme::global_mut(cx);
    let mut tokens = theme.semantic_tokens();
    tokens.colors.background = rgb(ui::BACKGROUND).into();
    tokens.colors.surface = rgb(ui::SURFACE).into();
    tokens.colors.foreground = rgb(ui::TEXT).into();
    tokens.colors.muted = rgb(ui::SURFACE).into();
    tokens.colors.muted_foreground = rgb(ui::MUTED).into();
    tokens.colors.border = rgb(ui::BORDER).into();
    tokens.colors.input = rgb(ui::CONTROL_BORDER).into();
    tokens.colors.primary = rgb(ui::ACCENT).into();
    tokens.colors.primary_foreground = rgb(ui::ON_ACCENT).into();
    tokens.colors.ring = rgb(ui::ACCENT).into();
    tokens.radius.md = px(8.);
    theme.apply_semantic_tokens(&tokens);
    // Semantic tokens leave component colors alone: primary buttons (Baixar, the
    // selected filter) need the accent set explicitly, or they render white.
    let accent: gpui_kit::Hsla = rgb(ui::ACCENT).into();
    let on_accent: gpui_kit::Hsla = rgb(ui::ON_ACCENT).into();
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

fn open_main_window(
    requests: mpsc::Sender<Request>,
    updates: watch::Receiver<Arc<Snapshot>>,
    quit_on_close: bool,
    cx: &mut App,
) -> anyhow::Result<AnyWindowHandle> {
    let mut titlebar = TitleBar::title_bar_options();
    titlebar.title = Some("Video Downloader".into());

    let mut options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(840.), px(640.)),
            cx,
        ))),
        window_min_size: Some(size(px(620.), px(460.))),
        titlebar: Some(titlebar),
        app_id: Some("dev.lucashcl.VideoDownloaderRust".into()),
        ..TitleBar::window_options()
    };

    if cfg!(target_os = "linux") {
        options.window_decorations = Some(gpui_kit::WindowDecorations::Client);
    }

    let (handle, _desktop) = gpui_kit::open_window(options, cx, move |window, cx| {
        if quit_on_close {
            window.on_window_should_close(cx, |_window, cx| {
                cx.quit();
                true
            });
        }
        cx.new(|cx| ui::Desktop::new(requests, updates, window, cx))
    })?;
    Ok(handle)
}

fn show_or_reopen_window(
    window_slot: &Rc<RefCell<Option<AnyWindowHandle>>>,
    requests: &mpsc::Sender<Request>,
    updates: &watch::Receiver<Arc<Snapshot>>,
    quit_on_close: bool,
    cx: &mut App,
) {
    let existing = *window_slot.borrow();
    if let Some(handle) = existing
        && handle
            .update(cx, |_view, window, cx| {
                cx.activate(true);
                window.activate_window();
            })
            .is_ok()
    {
        return;
    }

    match open_main_window(requests.clone(), updates.clone(), quit_on_close, cx) {
        Ok(handle) => {
            *window_slot.borrow_mut() = Some(handle);
            cx.activate(true);
        }
        Err(error) => {
            eprintln!("Não foi possível reabrir a janela. {error:#}");
        }
    }
}

fn main() -> ExitCode {
    let mut instance = match instance::acquire() {
        Ok(instance::InstanceOutcome::Primary(guard)) => guard,
        Ok(instance::InstanceOutcome::SignaledExisting) => return ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Não foi possível iniciar o VideoDownloader. {error:#}");
            return ExitCode::FAILURE;
        }
    };

    let backend = match Backend::start(instance.take_activation_server()) {
        Ok(backend) => backend,
        Err(error) => {
            eprintln!("Não foi possível iniciar o VideoDownloader. {error:#}");
            return ExitCode::FAILURE;
        }
    };
    let requests = backend.requests.clone();
    let updates = backend.updates.clone();
    let mut activations = backend.activations.clone();

    let exit = Rc::new(Cell::new(ExitCode::SUCCESS));
    let app_exit = Rc::clone(&exit);
    let quit_mode = if cfg!(windows) {
        QuitMode::Explicit
    } else {
        QuitMode::LastWindowClosed
    };

    gpui_kit::application()
        .with_quit_mode(quit_mode)
        .with_assets(assets::Assets)
        .run(move |cx| {
            configure_theme(cx);

            let tray = tray::start();
            let quit_on_close = cfg!(windows) && tray.is_none();

            match open_main_window(requests.clone(), updates.clone(), quit_on_close, cx) {
                Ok(window_handle) => {
                    cx.activate(true);
                    let window_slot = Rc::new(RefCell::new(Some(window_handle)));

                    let activation_slot = Rc::clone(&window_slot);
                    let activation_requests = requests.clone();
                    let activation_updates = updates.clone();
                    cx.spawn(async move |cx| {
                        while activations.changed().await.is_ok() {
                            cx.update(|cx| {
                                show_or_reopen_window(
                                    &activation_slot,
                                    &activation_requests,
                                    &activation_updates,
                                    quit_on_close,
                                    cx,
                                );
                            });
                        }
                    })
                    .detach();

                    if let Some((tray_handle, mut tray_commands)) = tray {
                        let tray_slot = Rc::clone(&window_slot);
                        let tray_requests = requests;
                        let tray_updates = updates;
                        cx.spawn(async move |cx| {
                            while let Some(command) = tray_commands.recv().await {
                                match command {
                                    tray::TrayCommand::Show => {
                                        cx.update(|cx| {
                                            show_or_reopen_window(
                                                &tray_slot,
                                                &tray_requests,
                                                &tray_updates,
                                                false,
                                                cx,
                                            );
                                        });
                                    }
                                    tray::TrayCommand::Quit => {
                                        tray_handle.remove();
                                        cx.update(|cx| cx.quit());
                                        break;
                                    }
                                }
                            }
                        })
                        .detach();
                    }
                }
                Err(error) => {
                    eprintln!("Não foi possível abrir a janela. {error:#}");
                    app_exit.set(ExitCode::FAILURE);
                    cx.quit();
                }
            }
        });

    backend.shutdown();
    drop(instance);
    exit.get()
}
