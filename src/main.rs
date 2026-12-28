#![cfg_attr(windows, windows_subsystem = "windows")]

mod assets;
mod format;
mod http;
mod instance;
mod media;
mod model;
mod paths;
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

use gpui_kit::component::TitleBar;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Bounds, QuitMode, WindowBounds, WindowOptions, px, size,
};
use tokio::sync::{mpsc, watch};

use worker::{Backend, Request, Snapshot};

fn open_main_window(
    requests: mpsc::Sender<Request>,
    updates: watch::Receiver<Arc<Snapshot>>,
    quit_on_close: Rc<Cell<bool>>,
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
        app_id: Some(paths::APP_ID.into()),
        ..TitleBar::window_options()
    };

    if cfg!(target_os = "linux") {
        options.window_decorations = Some(gpui_kit::WindowDecorations::Client);
    }

    let (handle, _desktop) = gpui_kit::open_window(options, cx, move |window, cx| {
        window.on_window_should_close(cx, move |_window, cx| {
            if quit_on_close.get() {
                cx.quit();
            }
            true
        });
        cx.new(|cx| ui::Desktop::new(requests, updates, window, cx))
    })?;
    Ok(handle)
}

fn show_or_reopen_window(
    window_slot: &Rc<RefCell<Option<AnyWindowHandle>>>,
    requests: &mpsc::Sender<Request>,
    updates: &watch::Receiver<Arc<Snapshot>>,
    quit_on_close: &Rc<Cell<bool>>,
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

    match open_main_window(
        requests.clone(),
        updates.clone(),
        Rc::clone(quit_on_close),
        cx,
    ) {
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
            ui::theme::configure(cx);

            let quit_on_close = Rc::new(Cell::new(cfg!(windows)));

            match open_main_window(
                requests.clone(),
                updates.clone(),
                Rc::clone(&quit_on_close),
                cx,
            ) {
                Ok(window_handle) => {
                    cx.activate(true);
                    let window_slot = Rc::new(RefCell::new(Some(window_handle)));

                    // Initialize the system tray after the main window is up so slow shell IPC
                    // does not delay first paint.
                    let tray = tray::start();
                    if tray.is_some() {
                        quit_on_close.set(false);
                    }

                    let activation_slot = Rc::clone(&window_slot);
                    let activation_requests = requests.clone();
                    let activation_updates = updates.clone();
                    let activation_quit = Rc::clone(&quit_on_close);
                    cx.spawn(async move |cx| {
                        while activations.changed().await.is_ok() {
                            cx.update(|cx| {
                                show_or_reopen_window(
                                    &activation_slot,
                                    &activation_requests,
                                    &activation_updates,
                                    &activation_quit,
                                    cx,
                                );
                            });
                        }
                    })
                    .detach();

                    if let Some((tray_handle, tray_commands)) = tray {
                        spawn_tray_listener(
                            tray_handle,
                            tray_commands,
                            Rc::clone(&window_slot),
                            requests,
                            updates,
                            Rc::clone(&quit_on_close),
                            cx,
                        );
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

fn spawn_tray_listener(
    tray_handle: tray::TrayHandle,
    mut tray_commands: mpsc::UnboundedReceiver<tray::TrayCommand>,
    window_slot: Rc<RefCell<Option<AnyWindowHandle>>>,
    requests: mpsc::Sender<Request>,
    updates: watch::Receiver<Arc<Snapshot>>,
    quit_on_close: Rc<Cell<bool>>,
    cx: &App,
) {
    cx.spawn(async move |cx| {
        while let Some(command) = tray_commands.recv().await {
            match command {
                tray::TrayCommand::Show => {
                    cx.update(|cx| {
                        show_or_reopen_window(
                            &window_slot,
                            &requests,
                            &updates,
                            &quit_on_close,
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
