//! The tray icon. refrail lives there: closing the window destroys the webview and gives its
//! memory back, while the Rust core keeps watching refs, counting unread commits and fetching.
//! The icon (or launching refrail again) brings the window back.

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WebviewWindowBuilder};

use crate::schedule::Totals;

const TRAY: &str = "refrail";

/// The window's label in tauri.conf.json.
pub const WINDOW: &str = "main";

pub fn install(
    app: &AppHandle,
    fetch_all: impl Fn(&AppHandle) + Send + Sync + 'static,
) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open refrail", true, None::<&str>)?;
    let fetch = MenuItem::with_id(
        app,
        "fetch",
        "Fetch all repos now (git fetch --prune origin)",
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, "quit", "Quit refrail", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[&open, &fetch, &PredefinedMenuItem::separator(app)?, &quit],
    )?;
    let mut tray = TrayIconBuilder::with_id(TRAY)
        .tooltip("refrail")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, event| match event.id().as_ref() {
            "open" => show_window(app),
            "fetch" => fetch_all(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

/// Shows the window, building it again if it was closed.
pub fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(WINDOW) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    let Some(config) = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == WINDOW)
        .cloned()
    else {
        return;
    };
    // Off the event loop's thread: building a WebView2 window inside a tray or menu handler
    // deadlocks on Windows.
    let app = app.clone();
    std::thread::spawn(move || {
        if let Ok(window) = WebviewWindowBuilder::from_config(&app, &config).and_then(|b| b.build())
        {
            let _ = window.set_focus();
        }
    });
}

/// The tray tooltip says how much is unread.
pub fn set_unread(app: &AppHandle, totals: Totals) {
    let Some(tray) = app.tray_by_id(TRAY) else {
        return;
    };
    let text = match (totals.commits, totals.repos) {
        (_, 0) => "refrail".to_string(),
        (0, repos) => format!("refrail: branch changes in {repos} repos"),
        (1, _) => "refrail: 1 new commit".to_string(),
        (commits, 1) => format!("refrail: {commits} new commits in 1 repo"),
        (commits, repos) => format!("refrail: {commits} new commits in {repos} repos"),
    };
    let _ = tray.set_tooltip(Some(text));
}
