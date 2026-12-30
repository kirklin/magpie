#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod capture;
mod classify;
mod color;
mod commands;
mod highlight;
mod images;
mod instance;
mod library;
mod login;
mod platform;
mod preview;
mod search;
mod settings;
mod shortcut;
#[cfg(feature = "shots")]
mod shots;
mod store;
mod strings;
mod text_field;
mod text_view;
mod theme;
mod tray;
mod update;
mod widgets;
mod window;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    #[cfg(feature = "shots")]
    return shots::run();
    #[cfg(not(feature = "shots"))]
    run();
}

#[cfg_attr(feature = "shots", allow(dead_code))]
fn run() {
    if instance::signal() || update::install_waiting() {
        return;
    }
    // Closing the window leaves Magpie running, on every system.
    let application = gpui_platform::application().with_quit_mode(gpui::QuitMode::Explicit);
    application.on_reopen(app::open_if_closed);
    application.run(|cx| {
        #[cfg(target_os = "macos")]
        platform::macos::become_accessory();
        match platform::system().and_then(|platform| app::init(platform, cx)) {
            Ok(()) => app::start(cx),
            Err(error) => {
                log::error!("Magpie cannot start: {error:#}");
                cx.quit();
            }
        }
    });
}
