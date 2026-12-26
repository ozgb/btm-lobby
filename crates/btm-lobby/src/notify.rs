//! Shows desktop notifications.

use notify_rust::Notification;

/// By which Windows knows whose notification it is.
#[cfg(windows)]
const APP_ID: &str = "ozgb.btm-lobby";

pub fn show(text: String) {
    // Not one of tokio's threads: closing the lobby waits for those, and a desktop may not answer.
    std::thread::spawn(move || {
        if let Err(e) = notification(&text).show() {
            eprintln!("btm-lobby: could not show a notification: {e}");
        }
    });
}

/// The text is the title, since desktops read markup in the body and it holds others' names.
fn notification(text: &str) -> Notification {
    let mut n = Notification::new();
    n.appname("btm-lobby").summary(text);
    // the menu entry's name, by which a desktop finds the lobby's window and icon
    #[cfg(all(unix, not(target_os = "macos")))]
    n.icon("btm-lobby")
        .hint(notify_rust::Hint::DesktopEntry("btm-lobby".into()));
    #[cfg(windows)]
    if register().is_ok() {
        n.app_id(APP_ID);
    }
    n
}

/// Windows drops the notifications of an id it has no name for.
#[cfg(windows)]
fn register() -> windows_registry::Result<()> {
    windows_registry::CURRENT_USER
        .create(format!(r"Software\Classes\AppUserModelId\{APP_ID}"))?
        .set_string("DisplayName", "btm-lobby")
}
