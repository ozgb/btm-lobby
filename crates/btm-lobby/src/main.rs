//! btm-lobby: internet play, friends and room chat for btm, over Nostr.

// Windows would open a console window beside the lobby's own
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod notify;
#[cfg(test)]
mod shots;
mod theme;
mod ui;
mod worlds;

use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use btm_lobby::lobby::Page;
use btm_lobby::lobby::backup::BackupMsg;
use btm_lobby::lobby::comments::CommentMsg;
use btm_lobby::lobby::dms::DmMsg;
use btm_lobby::lobby::links::LinkMsg;
use btm_lobby::lobby::mods::ModMsg;
use btm_lobby::lobby::packs::PackMsg;
use btm_lobby::services::BtmFiles;
use btm_lobby::{Effect, Lobby, Msg, Services, Sub};
use iced::widget::{operation, scrollable::RelativeOffset};
use iced::{Event, Size, Subscription, Task, event, window};
use lobby_core::{Identity, Settings, settings};

/// How long the window about a link takes no answer, or the second click of a double click on the
/// link would be one.
const LINK_PAUSE: Duration = Duration::from_millis(500);

struct App {
    lobby: Lobby,
    services: Services,
    /// Counts up when another account is imported.
    run: u64,
    /// When a link was last pressed.
    link_asked: Option<Instant>,
}

/// A message with the `App::run` it is for: what the old account's lobby asked for can still be
/// answered after an import.
type Tagged = (u64, Msg);

fn boot() -> Result<(App, Vec<Effect>), String> {
    let dir = settings::config_dir().map_err(|e| e.to_string())?;
    let settings = Settings::load(&dir).map_err(|e| e.to_string())?;
    worlds::choose(&settings.world);
    start(dir, settings, 0)
}

fn start(dir: PathBuf, settings: Settings, run: u64) -> Result<(App, Vec<Effect>), String> {
    let data = settings::data_dir().map_err(|e| e.to_string())?;
    let identity = Identity::load_or_create(&dir).map_err(|e| e.to_string())?;
    let services = Services::new(
        identity.clone(),
        dir.clone(),
        &data,
        BtmFiles::locate(),
        lobby_net::Mode::from_env(),
    );
    let (lobby, effects) = Lobby::new(
        dir,
        settings,
        identity.public_key(),
        btm_lobby::services::now(),
    );
    let app = App {
        lobby,
        services,
        run,
        link_asked: None,
    };
    Ok((app, effects))
}

/// Starts the lobby anew, keeping what was typed on the first-run page.
fn reload(app: &mut App, settings: Settings) -> Task<Tagged> {
    let dir = app.lobby.config_dir().to_path_buf();
    let (mut new, mut effects) = match start(dir, settings, app.run + 1) {
        Ok(started) => started,
        Err(e) => return Task::done((app.run, Msg::Failed(e))),
    };
    if new.lobby.page() == Page::Setup {
        let form = app.lobby.form().clone();
        effects.extend(new.lobby.update(Msg::FormName(form.name)));
        if !form.game_dir.is_empty() {
            effects.extend(new.lobby.update(Msg::FormGameDir(form.game_dir)));
        }
    }
    if let Some(on) = app.lobby.focused() {
        effects.extend(new.lobby.update(Msg::Focused(on)));
    }
    let old = std::mem::replace(app, new);
    Task::batch([
        Task::future(old.services.close()).discard(),
        run(app, effects),
    ])
}

fn run(app: &App, effects: Vec<Effect>) -> Task<Tagged> {
    let services = &app.services;
    let run = app.run;
    let tasks = Task::batch(effects.into_iter().map(|e| match e {
        Effect::Copy(text) => iced::clipboard::write(text),
        Effect::CopyNsec(nsec) => iced::clipboard::write(nsec.as_str().to_string()),
        Effect::AskAttention => window::latest().and_then(|id| {
            window::request_user_attention(id, Some(window::UserAttention::Informational))
        }),
        Effect::Notify(text) => {
            notify::show(text);
            Task::none()
        }
        e => Task::future(services.run(e)).then(|m| m.map_or_else(Task::none, Task::done)),
    }));
    tasks.map(move |m| (run, m))
}

fn view(app: &App) -> iced::Element<'_, Tagged> {
    let run = app.run;
    ui::view(&app.lobby).map(move |m| (run, m))
}

fn update(app: &mut App, (of, msg): Tagged) -> Task<Tagged> {
    if of != app.run {
        return Task::none();
    }
    match &msg {
        Msg::Link(LinkMsg::Ask(_)) => app.link_asked = Some(Instant::now()),
        Msg::Link(LinkMsg::Open | LinkMsg::Close)
            if app.link_asked.is_some_and(|at| at.elapsed() < LINK_PAUSE) =>
        {
            return Task::none();
        }
        _ => {}
    }
    let page = app.lobby.page_below();
    let sent = matches!(msg, Msg::SendChat);
    let pack = app.lobby.open_pack_ref().cloned();
    let replies = match &msg {
        Msg::Mods(ModMsg::Comment(of, CommentMsg::Reply(Some(_)))) => Some(ui::reply_input(of)),
        _ => None,
    };
    let writes = matches!(msg, Msg::Dms(DmMsg::Send | DmMsg::Open(_)));
    if let Msg::World(name) = &msg {
        worlds::choose(name);
    }
    let imports = matches!(msg, Msg::Backup(BackupMsg::OpenImport));
    let names = matches!(msg, Msg::Packs(PackMsg::PublishGame | PackMsg::Bookmark(_)));
    let mut effects = app.lobby.update(msg);
    let anew = effects
        .extract_if(.., |e| matches!(e, Effect::Reload(_)))
        .next();
    let mut task = run(app, effects);
    if let Some(Effect::Reload(settings)) = anew {
        return Task::batch([task, reload(app, settings)]);
    }
    if imports {
        task = Task::batch([task, operation::focus(ui::backup::INPUT)]);
    }
    if names {
        task = Task::batch([task, operation::focus(ui::PACK_NAME)]);
    }
    if sent {
        // Pressing Send takes the focus from the input.
        task = Task::batch([task, operation::focus(ui::CHAT_INPUT)]);
    }
    if let Some(input) = replies {
        task = Task::batch([task, operation::focus(input)]);
    }
    if writes {
        // The list of messages is anchored at its end, so its start is the newest one.
        task = Task::batch([
            task,
            operation::focus(ui::messages::INPUT),
            operation::snap_to(ui::messages::TALK, RelativeOffset::START),
        ]);
    }
    if app.lobby.page_below() != page || app.lobby.open_pack_ref() != pack.as_ref() {
        // iced would keep the last page's offset.
        task = Task::batch([task, operation::snap_to(ui::PAGE, RelativeOffset::START)]);
    }
    task
}

/// A subscription's identity is its `Sub`; the services only build its stream.
struct SubKey {
    sub: Sub,
    services: Services,
}

impl Hash for SubKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.sub.hash(state);
    }
}

fn subscription(app: &App) -> Subscription<Tagged> {
    let focus = event::listen_with(|event, _, _| match event {
        Event::Window(window::Event::Focused) => Some(Msg::Focused(true)),
        Event::Window(window::Event::Unfocused) => Some(Msg::Focused(false)),
        _ => None,
    });
    let subs = app.lobby.subscriptions().into_iter().map(|sub| {
        Subscription::run_with(
            SubKey {
                sub,
                services: app.services.clone(),
            },
            |k| k.services.stream(k.sub),
        )
    });
    // the run is a part of what tells subscriptions apart, so a new one starts them all again
    Subscription::batch(subs.chain([focus])).with(app.run)
}

#[cfg(target_os = "linux")]
fn platform_settings() -> window::settings::PlatformSpecific {
    window::settings::PlatformSpecific {
        // the menu entry's name, by which a desktop finds the window's icon
        application_id: "btm-lobby".into(),
        ..Default::default()
    }
}

#[cfg(not(target_os = "linux"))]
fn platform_settings() -> window::settings::PlatformSpecific {
    Default::default()
}

/// The icon of the window's title bar and taskbar button, which Windows doesn't take from the program.
#[cfg(windows)]
fn window_icon() -> Option<window::Icon> {
    let (px, width, height) = worlds::decode(include_bytes!("../assets/btm-lobby.png"));
    window::icon::from_rgba(px, width, height).ok()
}

/// Linux finds it by the application id, and macOS shows none.
#[cfg(not(windows))]
fn window_icon() -> Option<window::Icon> {
    None
}

/// Lets what is printed show in the terminal the lobby was typed in. Not for as long as the lobby
/// runs: closing the terminal would end it too.
#[cfg(windows)]
fn use_terminal() -> bool {
    use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // SAFETY: takes no pointer
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_ok()
}

/// Says why the lobby can't start.
#[cfg(windows)]
fn say_failed(why: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    use windows::core::{HSTRING, w};
    if use_terminal() {
        eprintln!("btm-lobby: {why}");
        return;
    }
    // SAFETY: both texts end in a zero and outlive the call
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(why),
            w!("btm-lobby"),
            MB_OK | MB_ICONERROR,
        )
    };
}

#[cfg(not(windows))]
fn say_failed(why: &str) {
    eprintln!("btm-lobby: {why}");
}

fn main() -> iced::Result {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        #[cfg(windows)]
        use_terminal();
        println!("btm-lobby {}", env!("BTM_LOBBY_VERSION"));
        return Ok(());
    }
    let started = match boot() {
        Ok(b) => b,
        Err(e) => {
            say_failed(&e);
            std::process::exit(1);
        }
    };
    let started = Mutex::new(Some(started));
    iced::application(
        move || {
            let (app, effects) = started.lock().unwrap().take().expect("the app boots once");
            let mut task = run(&app, effects);
            if app.lobby.page() == Page::Setup {
                task = Task::batch([task, operation::focus(ui::SETUP_NAME)]);
            }
            (app, task)
        },
        update,
        view,
    )
    .title("btm-lobby")
    .theme(|_: &App| worlds::theme())
    .settings(iced::Settings {
        default_text_size: theme::TEXT.into(),
        fonts: vec![theme::DISPLAY_FONT.into()],
        ..iced::Settings::default()
    })
    .subscription(subscription)
    .window(window::Settings {
        size: Size::new(860.0, 640.0),
        min_size: Some(Size::new(360.0, 320.0)),
        icon: window_icon(),
        platform_specific: platform_settings(),
        ..window::Settings::default()
    })
    .run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn the_window_has_an_icon() {
        assert!(window_icon().is_some());
    }

    #[cfg(target_env = "msvc")]
    #[test]
    fn the_program_holds_its_icon() {
        // the largest picture of the icon is kept as it is, a PNG
        let ico = include_bytes!("../assets/btm-lobby.ico");
        let at = ico.windows(8).rposition(|w| w == b"\x89PNG\r\n\x1a\n");
        let largest = &ico[at.expect("a PNG in the icon")..];
        let program = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let found = program.windows(largest.len()).filter(|w| *w == largest);
        // one is this test's own copy of the file
        assert_eq!(found.count(), 2);
    }

    #[test]
    fn an_import_starts_the_lobby_anew_as_the_other_account() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().to_path_buf();
        let (mut app, _) = start(at.clone(), Settings::default(), 0).unwrap();
        let old = app.lobby.me();
        let _ = update(&mut app, (0, Msg::FormName("Vesper".into())));

        let other = Identity::generate();
        let mine = Identity::load_or_create(&at).unwrap();
        mine.replace(&at, &other.nsec()).unwrap();
        let done = BackupMsg::Imported(Ok(other.public_key()));
        let _ = update(&mut app, (0, Msg::Backup(done)));
        assert_ne!(app.lobby.me(), old);
        assert_eq!(app.lobby.me(), other.public_key());
        assert_eq!(app.lobby.settings().nsec_viewed, Some(other.public_key()));
        assert_eq!(app.lobby.form().name, "Vesper", "what was typed stays");

        let _ = update(&mut app, (0, Msg::Failed("late".into())));
        assert_eq!(app.lobby.notice(), None, "meant for the old account");
        let _ = update(&mut app, (1, Msg::Failed("new".into())));
        assert_eq!(app.lobby.notice(), Some("new"));
    }

    #[test]
    fn a_double_click_on_a_link_doesnt_answer_its_window() {
        let dir = tempfile::tempdir().unwrap();
        let (mut app, _) = start(dir.path().to_path_buf(), Settings::default(), 0).unwrap();
        let ask = || Msg::Link(LinkMsg::Ask("https://a.example/".into()));
        for answer in [LinkMsg::Open, LinkMsg::Close] {
            let _ = update(&mut app, (0, ask()));
            let _ = update(&mut app, (0, Msg::Link(answer.clone())));
            assert!(app.lobby.link().is_some(), "{answer:?} at once");
            app.link_asked = Instant::now().checked_sub(LINK_PAUSE);
            let _ = update(&mut app, (0, Msg::Link(answer.clone())));
            assert!(app.lobby.link().is_none(), "{answer:?} later");
        }
    }
}
