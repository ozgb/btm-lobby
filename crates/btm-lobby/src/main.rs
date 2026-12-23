//! btm-lobby: internet play, friends and room chat for btm, over Nostr.

mod ui;

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use btm_lobby::lobby::install::InstallEffect;
use btm_lobby::services::BtmFiles;
use btm_lobby::{Effect, Lobby, Msg, Services, Sub};
use iced::{Size, Subscription, Task, window};
use lobby_core::{Identity, Settings, settings};

/// The program to start once the window is closed.
static RESTART: Mutex<Option<PathBuf>> = Mutex::new(None);

struct App {
    lobby: Lobby,
    services: Services,
}

fn boot() -> Result<(App, Vec<Effect>), String> {
    let dir = settings::config_dir().map_err(|e| e.to_string())?;
    let settings = Settings::load(&dir).map_err(|e| e.to_string())?;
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
    Ok((App { lobby, services }, effects))
}

fn run(services: &Services, effects: Vec<Effect>) -> Task<Msg> {
    Task::batch(effects.into_iter().map(|e| match e {
        Effect::Copy(text) => iced::clipboard::write(text),
        Effect::Install(InstallEffect::Restart(program)) => {
            *RESTART.lock().unwrap() = Some(program);
            iced::exit()
        }
        e => Task::future(services.run(e)).then(|m| m.map_or_else(Task::none, Task::done)),
    }))
}

fn view(app: &App) -> iced::Element<'_, Msg> {
    ui::view(&app.lobby)
}

fn update(app: &mut App, msg: Msg) -> Task<Msg> {
    let effects = app.lobby.update(msg);
    run(&app.services, effects)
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

fn subscription(app: &App) -> Subscription<Msg> {
    Subscription::batch(app.lobby.subscriptions().into_iter().map(|sub| {
        Subscription::run_with(
            SubKey {
                sub,
                services: app.services.clone(),
            },
            |k| k.services.stream(k.sub),
        )
    }))
}

/// Becomes `program`; returns only if that fails.
#[cfg(unix)]
fn start(program: &Path) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    Err(std::process::Command::new(program).exec())
}

#[cfg(not(unix))]
fn start(program: &Path) -> std::io::Result<()> {
    std::process::Command::new(program).spawn().map(drop)
}

fn window_settings() -> window::Settings {
    let mut settings = window::Settings {
        size: Size::new(860.0, 640.0),
        min_size: Some(Size::new(360.0, 320.0)),
        ..window::Settings::default()
    };
    // the menu entry's name, by which a desktop finds the window's icon
    #[cfg(target_os = "linux")]
    {
        settings.platform_specific.application_id = "btm-lobby".into();
    }
    settings
}

fn main() -> iced::Result {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("btm-lobby {}", env!("BTM_LOBBY_VERSION"));
        return Ok(());
    }
    let started = match boot() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("btm-lobby: {e}");
            std::process::exit(1);
        }
    };
    let started = Mutex::new(Some(started));
    iced::application(
        move || {
            let (app, effects) = started.lock().unwrap().take().expect("the app boots once");
            let task = run(&app.services, effects);
            (app, task)
        },
        update,
        view,
    )
    .title("btm-lobby")
    .subscription(subscription)
    .window(window_settings())
    .run()?;
    let restart = RESTART.lock().unwrap().take();
    if let Some(program) = restart
        && let Err(e) = start(&program)
    {
        eprintln!("btm-lobby: {}: {e}", program.display());
        std::process::exit(1);
    }
    Ok(())
}
