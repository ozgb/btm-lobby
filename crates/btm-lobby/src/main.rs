//! btm-lobby: internet play, friends and room chat for btm, over Nostr.

#[cfg(test)]
mod shots;
mod theme;
mod ui;
mod worlds;

use std::hash::{Hash, Hasher};
use std::sync::Mutex;

use btm_lobby::lobby::Page;
use btm_lobby::lobby::comments::CommentMsg;
use btm_lobby::lobby::dms::DmMsg;
use btm_lobby::lobby::mods::ModMsg;
use btm_lobby::services::BtmFiles;
use btm_lobby::{Effect, Lobby, Msg, Services, Sub};
use iced::widget::{operation, scrollable::RelativeOffset};
use iced::{Event, Size, Subscription, Task, event, window};
use lobby_core::{Identity, Settings, settings};

struct App {
    lobby: Lobby,
    services: Services,
}

fn boot() -> Result<(App, Vec<Effect>), String> {
    let dir = settings::config_dir().map_err(|e| e.to_string())?;
    let settings = Settings::load(&dir).map_err(|e| e.to_string())?;
    let data = settings::data_dir().map_err(|e| e.to_string())?;
    let identity = Identity::load_or_create(&dir).map_err(|e| e.to_string())?;
    worlds::choose(&settings.world);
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
        Effect::CopyNsec(nsec) => iced::clipboard::write(nsec.as_str().to_string()),
        Effect::AskAttention => window::latest().and_then(|id| {
            window::request_user_attention(id, Some(window::UserAttention::Informational))
        }),
        e => Task::future(services.run(e)).then(|m| m.map_or_else(Task::none, Task::done)),
    }))
}

fn view(app: &App) -> iced::Element<'_, Msg> {
    ui::view(&app.lobby)
}

fn update(app: &mut App, msg: Msg) -> Task<Msg> {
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
    let effects = app.lobby.update(msg);
    let mut task = run(&app.services, effects);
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

fn subscription(app: &App) -> Subscription<Msg> {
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
    Subscription::batch(subs.chain([focus]))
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
            let mut task = run(&app.services, effects);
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
        platform_specific: platform_settings(),
        ..window::Settings::default()
    })
    .run()
}
