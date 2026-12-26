//! Shows desktop notifications. Not on macOS, which shows those of a program without an app bundle
//! as another app's.

/// Whether this desktop can show them.
pub const WORKS: bool = cfg!(not(target_os = "macos"));

#[cfg(target_os = "macos")]
pub fn show(_: String) {}

#[cfg(not(target_os = "macos"))]
pub use desktop::show;

#[cfg(not(target_os = "macos"))]
mod desktop {
    use std::collections::VecDeque;
    use std::sync::LazyLock;
    use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

    use notify_rust::Notification;

    /// By which Windows knows whose notification it is.
    #[cfg(windows)]
    const APP_ID: &str = "ozgb.btm-lobby";

    /// Notifications waiting for a slow desktop; more are dropped.
    const QUEUE: usize = 8;
    /// Handles kept.
    const KEPT: usize = 16;

    // Not one of tokio's threads: closing the lobby waits for those, and a desktop may not answer.
    static SHOWER: LazyLock<SyncSender<String>> = LazyLock::new(|| {
        let (tx, rx) = sync_channel(QUEUE);
        std::thread::spawn(move || show_all(rx));
        tx
    });

    pub fn show(text: String) {
        let _ = SHOWER.try_send(text);
    }

    fn show_all(texts: Receiver<String>) {
        // GNOME takes an app's notification away when the connection it came by closes, which the
        // handle holds open.
        let mut kept = VecDeque::new();
        for text in texts {
            match notification(&text).show() {
                Ok(handle) => kept.push_back(handle),
                Err(e) => eprintln!("btm-lobby: could not show a notification: {e}"),
            }
            if kept.len() > KEPT {
                kept.pop_front();
            }
        }
    }

    /// The text is the title, since desktops read markup in the body and it holds others' names.
    fn notification(text: &str) -> Notification {
        let mut n = Notification::new();
        n.appname("btm-lobby").summary(text);
        // the menu entry's name, by which a desktop finds the lobby's window and icon
        #[cfg(unix)]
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
}
