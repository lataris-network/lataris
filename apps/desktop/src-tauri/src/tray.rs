//! The tray icon, keeping the app running when its window is closed, and starting at login.
//!
//! The tray icon is always there while the app runs (where the system has a tray). Closing the
//! window quits, unless the person chose "keep running in the background" *and* the tray icon
//! exists: a hidden app with no icon to bring it back would be lost. Started at login the app
//! opens hidden in the tray (`--background`), and shows its window when asked.

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};

use crate::native::NativeText;

/// What the app is started with at login, so it can tell that nobody opened it.
pub const BACKGROUND_ARG: &str = "--background";
/// The tray icon's id.
const TRAY_ID: &str = "lataris";
const MENU_SHOW: &str = "show";
const MENU_WALLET: &str = "wallet";
const MENU_QUIT: &str = "quit";

/// What closing the app's window does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseAction {
    /// Hide the window; the app and its programs keep running.
    Hide,
    /// Quit: stop the programs, then exit.
    Quit,
}

/// Closing the window hides it only when the person asked for that and the tray icon is there to
/// bring it back.
pub const fn close_action(keep_running: bool, tray_exists: bool) -> CloseAction {
    if keep_running && tray_exists {
        CloseAction::Hide
    } else {
        CloseAction::Quit
    }
}

/// Whether the app starts with its window hidden: it was started at login (`--background`) and the
/// tray icon is there to open it.
pub fn starts_hidden(args: &[String], tray_exists: bool) -> bool {
    tray_exists && args.iter().skip(1).any(|a| a == BACKGROUND_ARG)
}

/// What to do with the system's start-at-login entry, given what the person wants and what the
/// system has now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Autostart {
    /// Add the entry.
    Enable,
    /// Remove the entry.
    Disable,
    /// Leave it.
    Keep,
}

/// The change that makes the system's entry match the wish.
pub const fn autostart_change(wanted: bool, enabled_now: bool) -> Autostart {
    match (wanted, enabled_now) {
        (true, false) => Autostart::Enable,
        (false, true) => Autostart::Disable,
        _ => Autostart::Keep,
    }
}

/// Bring the app's window forward.
pub fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(crate::MAIN) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn menu(app: &AppHandle, text: &NativeText) -> tauri::Result<Menu<tauri::Wry>> {
    let show = MenuItem::with_id(app, MENU_SHOW, &text.tray_show, true, None::<&str>)?;
    let wallet = MenuItem::with_id(app, MENU_WALLET, &text.tray_wallet, true, None::<&str>)?;
    let quit = MenuItem::with_id(app, MENU_QUIT, &text.tray_quit, true, None::<&str>)?;
    let line = PredefinedMenuItem::separator(app)?;
    Menu::with_items(app, &[&show, &wallet, &line, &quit])
}

/// Make the tray icon. `None` where the system gives no tray (the app then quits when its window
/// closes, as it always did).
pub fn create(app: &AppHandle, text: &NativeText) -> Option<TrayIcon> {
    let icon = app.default_window_icon()?.clone();
    let menu = menu(app, text).ok()?;
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .tooltip(&text.tray_tooltip)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            MENU_SHOW => show_main(app),
            MENU_WALLET => crate::open_wallet_from_tray(app),
            MENU_QUIT => crate::begin_quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        })
        .build(app)
        .ok()
}

/// Put new texts on the tray icon's menu and tooltip.
pub fn retext(app: &AppHandle, text: &NativeText) {
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        if let Ok(m) = menu(app, text) {
            let _ = tray.set_menu(Some(m));
        }
        let _ = tray.set_tooltip(Some(&text.tray_tooltip));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_hides_only_when_asked_and_the_tray_can_bring_it_back() {
        assert_eq!(close_action(true, true), CloseAction::Hide);
        assert_eq!(close_action(true, false), CloseAction::Quit);
        assert_eq!(close_action(false, true), CloseAction::Quit);
        assert_eq!(close_action(false, false), CloseAction::Quit);
    }

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn a_login_start_is_hidden_only_with_a_tray() {
        assert!(starts_hidden(&args(&["app", "--background"]), true));
        assert!(!starts_hidden(&args(&["app", "--background"]), false));
        assert!(!starts_hidden(&args(&["app"]), true));
        assert!(
            !starts_hidden(&args(&["--background"]), true),
            "the first argument is the program"
        );
        assert!(!starts_hidden(&args(&["app", "lataris:tlt1x"]), true));
        assert!(starts_hidden(
            &args(&["app", "lataris:tlt1x", "--background"]),
            true
        ));
    }

    #[test]
    fn the_login_entry_follows_the_wish() {
        assert_eq!(autostart_change(true, false), Autostart::Enable);
        assert_eq!(autostart_change(false, true), Autostart::Disable);
        assert_eq!(autostart_change(true, true), Autostart::Keep);
        assert_eq!(autostart_change(false, false), Autostart::Keep);
    }
}
