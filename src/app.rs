//! The process around the window: what it keeps while no window is open, and
//! what happens when the user asks for it from outside.
//!
//! The window is closed rather than hidden, so nothing of it stays in memory
//! while Magpie waits in the background.

use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use futures::StreamExt;
use futures::channel::mpsc::{self, UnboundedSender};
use gpui::{
    App, AppContext, AsyncApp, Bounds, DisplayId, Entity, Global, Image, ImageFormat,
    PathPromptOptions, Pixels, SharedString, Size, Task, TaskExt, Window, WindowBounds,
    WindowDecorations, WindowHandle, WindowId, WindowKind, WindowOptions, point, px, size,
};

use crate::capture;
use crate::classify;
use crate::highlight::file_extension;
use crate::images::Images;
use crate::instance;
use crate::library::Library;
use crate::platform::{PasteError, Platform, Target};
use crate::preview::grouped;
use crate::settings::Settings;
use crate::shortcut::{Setup, Shortcut};
use crate::store::{Contents, Detail, Imported, Kind, Store};
use crate::strings::{Strings, fill};
use crate::theme::{self, Theme};
use crate::tray::{Event, Labels, Tray};
use crate::update;
use crate::window::{MainWindow, Page, Tab};

const SIZE: (f32, f32) = (880., 580.);
const SMALLEST: (f32, f32) = (720., 440.);
/// A click on the tray icon first closes the window by taking its focus; it
/// should not open again right away.
const REOPEN_GUARD: Duration = Duration::from_millis(300);
/// How long an application gets to become the one in front, and then to get
/// ready for typing.
const FOCUS_TIMEOUT: Duration = Duration::from_millis(500);
const FOCUS_SETTLES: Duration = Duration::from_millis(40);
const CLEANUP_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// Images of deleted entries stay this long in case the user wants them back.
const RESTORABLE: Duration = Duration::from_secs(10 * 60);

pub struct Magpie {
    pub platform: Arc<dyn Platform>,
    pub library: Entity<Library>,
    pub images: Entity<Images>,
    pub settings: Settings,
    pub watch: capture::Watch,
    pub paused: bool,
    pub update: update::State,
    settings_path: PathBuf,
    tray: Option<Tray>,
    shortcut: Option<Shortcut>,
    events: Option<UnboundedSender<Event>>,
    window: Option<WindowHandle<MainWindow>>,
    /// How much larger the system made the window than it was asked to.
    excess: Size<Pixels>,
    closed_at: Option<Instant>,
    /// The application the window was opened over.
    target: Option<Target>,
    _tasks: Vec<Task<()>>,
}

impl Global for Magpie {}

pub fn magpie(cx: &App) -> &Magpie {
    cx.global::<Magpie>()
}

pub fn strings(cx: &App) -> &'static Strings {
    magpie(cx).settings.language.strings()
}

/// Where the history and the settings are.
pub fn folder() -> Result<PathBuf> {
    match std::env::var_os("MAGPIE_DATA") {
        Some(folder) => Ok(folder.into()),
        None => Ok(dirs::data_local_dir()
            .context("this system has no folder for application data")?
            .join("Magpie")),
    }
}

/// Reads the history and the settings, and gets everything ready for windows.
pub fn init(platform: Arc<dyn Platform>, cx: &mut App) -> Result<()> {
    let folder = folder()?;
    let settings_path = folder.join("settings.json");
    let library = Library::new(Store::open(&folder)?)?;
    let settings = Settings::load(&settings_path);

    cx.text_system()
        .add_fonts(vec![lucide_icons::LUCIDE_FONT_BYTES.into()])?;
    Theme::apply(&settings, cx.window_appearance(), cx);
    crate::text_field::bind_keys(cx);
    crate::window::bind_keys(cx);

    // Whatever is on the clipboard already was recorded last time, if ever.
    let seen = platform
        .change_token()
        .filter(|_| !library.entries().is_empty());
    let magpie = Magpie {
        library: cx.new(|_| library),
        images: cx.new(|_| Images::new(platform.clone())),
        platform,
        watch: capture::Watch::new(seen),
        paused: false,
        update: update::State::Unknown,
        settings_path,
        tray: None,
        shortcut: None,
        events: None,
        window: None,
        excess: Size::default(),
        closed_at: None,
        target: None,
        settings,
        _tasks: Vec::new(),
    };
    cx.set_global(magpie);
    // The system can close the window too.
    cx.on_window_closed(|cx, id| closed(id, cx)).detach();
    Ok(())
}

/// Starts to record, and to listen to the user outside of the window.
pub fn start(cx: &mut App) {
    let (events, mut received) = mpsc::unbounded();
    let settings = magpie_settings(cx);
    let shortcut = Shortcut::new(events.clone(), strings(cx).shortcut, &settings.shortcut)
        .inspect_err(|error| log::error!("no global shortcuts: {error:#}"))
        .ok();
    let signal = events.clone();
    if let Err(error) = instance::listen(move || {
        let _ = signal.unbounded_send(Event::Toggle);
    }) {
        log::error!("cannot listen for other instances: {error:#}");
    }
    let tasks = vec![
        cx.spawn(async move |cx| {
            while let Some(event) = received.next().await {
                cx.update(|cx| handle(event, cx));
            }
        }),
        cx.spawn(async move |cx| capture::watch(cx).await),
        cx.spawn(async move |cx| update::watch(cx).await),
        cx.spawn(async move |cx| {
            loop {
                cx.update(clean_up);
                cx.background_executor().timer(CLEANUP_INTERVAL).await;
            }
        }),
    ];
    let magpie = cx.global_mut::<Magpie>();
    magpie.shortcut = shortcut;
    magpie.events = Some(events);
    magpie._tasks = tasks;
    let first_run = !magpie.settings_path.exists();
    let left = update::finish();
    magpie.update = left.state;
    magpie.paused = left.paused;

    restore_shortcut(cx);
    show_tray(cx);
    if first_run {
        save_settings(cx);
    }
    if left.asked {
        open_about(cx);
        let text = fill(strings(cx).updated_to, &[update::VERSION]);
        if let Some(window) = cx.global::<Magpie>().window {
            let _ = window.update(cx, |main, _, cx| main.toast(text, cx));
        }
    } else if first_run || is_for_window() {
        open(Page::History, cx);
    }
}

/// Whether a shortcut of the desktop is what started Magpie.
pub fn is_for_window() -> bool {
    std::env::args().any(|argument| argument == "--toggle")
}

fn magpie_settings(cx: &App) -> Settings {
    magpie(cx).settings.clone()
}

fn handle(event: Event, cx: &mut App) {
    match event {
        Event::Toggle => toggle(cx),
        Event::IconClicked => {
            let just_closed = magpie(cx)
                .closed_at
                .is_some_and(|at| at.elapsed() < REOPEN_GUARD);
            if !just_closed {
                toggle(cx);
            }
        }
        Event::TogglePaused => set_paused(!magpie(cx).paused, cx),
        Event::OpenSettings => {
            if let Some(window) = magpie(cx).window {
                let _ = window.update(cx, |main, window, cx| {
                    main.go_to(Page::Settings(Tab::General), window, cx);
                });
            } else {
                open(Page::Settings(Tab::General), cx);
            }
        }
        Event::Update => update_now(cx),
        Event::Quit => cx.quit(),
    }
}

/// Restarts for the version that is ready, or shows where to get it.
pub fn update_now(cx: &mut App) {
    let Some((version, is_ready)) = magpie(cx).update.offer() else {
        return;
    };
    if !is_ready {
        update::open_release(&version.clone(), cx);
        return;
    }
    // Restarting would lose what the user is writing. A window that cannot be
    // asked is the one with the button, where nobody writes.
    let is_free = magpie(cx).window.is_none_or(|window| {
        window
            .update(cx, |main, window, cx| {
                let has_text = main.has_unsaved_text(cx);
                if has_text {
                    window.activate_window();
                }
                !has_text
            })
            .unwrap_or(true)
    });
    if is_free {
        update::restart(cx);
    }
}

pub fn set_update(state: update::State, cx: &mut App) {
    let magpie = cx.global_mut::<Magpie>();
    let before = std::mem::replace(&mut magpie.update, state);
    if before.offer() != magpie.update.offer() {
        relabel_tray(cx);
    }
    cx.refresh_windows();
}

pub fn open_about(cx: &mut App) {
    open(Page::Settings(Tab::About), cx);
}

pub fn set_paused(paused: bool, cx: &mut App) {
    cx.global_mut::<Magpie>().paused = paused;
    relabel_tray(cx);
    cx.refresh_windows();
}

pub fn toggle(cx: &mut App) {
    match magpie(cx).window {
        Some(handle) => {
            let _ = handle.update(cx, |main, window, cx| {
                if main.has_unsaved_text(cx) {
                    window.activate_window();
                } else {
                    close(window, cx);
                }
            });
        }
        None => open(Page::History, cx),
    }
}

/// Opening the application again, from the Finder or the Dock.
pub fn open_if_closed(cx: &mut App) {
    if cx.has_global::<Magpie>() && magpie(cx).window.is_none() {
        open(Page::History, cx);
    }
}

pub fn open(page: Page, cx: &mut App) {
    if let Some(window) = magpie(cx).window {
        let _ = window.update(cx, |main, window, cx| {
            main.go_to(page, window, cx);
            window.activate_window();
        });
        return;
    }
    // What was copied a moment ago belongs into the list.
    capture::hurry(cx);
    let magpie = cx.global_mut::<Magpie>();
    // Without an answer Magpie itself is in front, after a file dialog.
    if let Some(target) = magpie.platform.frontmost() {
        magpie.target = Some(target);
    }
    let (width, height) = magpie.settings.window_size.unwrap_or(SIZE);
    let window_size = size(px(width), px(height));
    let active = magpie.platform.active_display().map(DisplayId::new);

    let display = cx
        .displays()
        .into_iter()
        .find(|display| Some(display.id()) == active)
        .or_else(|| cx.primary_display());
    let bounds = display.as_ref().map(|display| {
        let screen = display.bounds();
        let free = screen.size - window_size;
        // A little above the middle, where the eyes are.
        let origin = screen.origin + point(free.width * 0.5, free.height * 0.42);
        WindowBounds::Windowed(Bounds::new(origin, window_size))
    });
    let options = WindowOptions {
        window_bounds: bounds,
        display_id: display.map(|display| display.id()),
        titlebar: None,
        // Elsewhere, popups cannot be resized or cannot take the focus.
        kind: if cfg!(target_os = "macos") {
            WindowKind::PopUp
        } else {
            WindowKind::Normal
        },
        show: !cfg!(target_os = "windows"),
        window_decorations: Some(WindowDecorations::Client),
        is_minimizable: false,
        window_min_size: Some(size(px(SMALLEST.0), px(SMALLEST.1))),
        window_background: theme::BACKGROUND,
        app_id: Some("com.magpie.clipboard".into()),
        ..Default::default()
    };
    match cx.open_window(options, |window, cx| {
        cx.new(|cx| MainWindow::new(page, window, cx))
    }) {
        Ok(window) => {
            let opened = window.update(cx, |_, window, _cx| {
                #[cfg(target_os = "macos")]
                crate::window::touch::listen(window, _cx);
                #[cfg(target_os = "windows")]
                {
                    crate::platform::windows::float(window);
                    window.activate_window();
                }
                window.bounds().size
            });
            let magpie = cx.global_mut::<Magpie>();
            magpie.window = Some(window);
            // Windows only gives the window its size later.
            magpie.excess = opened
                .ok()
                .filter(|_| !cfg!(target_os = "windows"))
                .map_or(Size::default(), |opened| opened - window_size);
        }
        Err(error) => log::error!("cannot open the window: {error:#}"),
    }
}

pub fn close(window: &mut Window, cx: &mut App) {
    let size = window.bounds().size;
    window.remove_window();
    let id = window.window_handle().window_id();
    let magpie = cx.global_mut::<Magpie>();
    if magpie.window.is_none_or(|open| open.window_id() != id) {
        return;
    }
    let size = size - magpie.excess;
    let size = Some((f32::from(size.width), f32::from(size.height)));
    let resized = magpie.settings.window_size.or(Some(SIZE)) != size;
    magpie.settings.window_size = size;
    if resized {
        save_settings(cx);
    }
    closed(id, cx);
}

/// Forgets the window when it is gone.
fn closed(id: WindowId, cx: &mut App) {
    let magpie = cx.global_mut::<Magpie>();
    if magpie.window.is_none_or(|open| open.window_id() != id) {
        return;
    }
    magpie.window = None;
    magpie.closed_at = Some(Instant::now());
    let images = magpie.images.clone();
    images.update(cx, |images, _| images.clear());
    // It may have closed while waiting for the keys of a new one.
    restore_shortcut(cx);
}

/// The name of the application that pasting goes to.
pub fn target_name(cx: &App) -> Option<SharedString> {
    let target = magpie(cx).target.as_ref()?;
    Some(target.app.as_ref()?.name.clone())
}

/// Changes the settings, and everything that follows from them.
pub fn change_settings(change: impl FnOnce(&mut Settings), cx: &mut App) {
    let before = magpie_settings(cx);
    change(&mut cx.global_mut::<Magpie>().settings);
    let after = magpie_settings(cx);
    if before == after {
        return;
    }
    if (before.appearance, before.accent) != (after.appearance, after.accent) {
        Theme::apply(&after, cx.window_appearance(), cx);
    }
    if before.show_tray_icon != after.show_tray_icon {
        show_tray(cx);
    } else if before.language != after.language {
        relabel_tray(cx);
    }
    if (before.max_entries, before.retention_days) != (after.max_entries, after.retention_days) {
        clean_up(cx);
    }
    save_settings(cx);
    cx.refresh_windows();
}

fn save_settings(cx: &App) {
    let magpie = magpie(cx);
    if let Err(error) = magpie.settings.save(&magpie.settings_path) {
        log::error!("cannot save the settings: {error:#}");
    }
}

/// Registers the shortcut without storing it. The previous one stays when the
/// new one is not available.
pub fn set_shortcut(shortcut: &str, cx: &mut App) -> Result<()> {
    cx.global_mut::<Magpie>()
        .shortcut
        .as_mut()
        .context("global shortcuts are not available")?
        .set(shortcut)
}

/// Goes back to the shortcut that is stored.
pub fn restore_shortcut(cx: &mut App) {
    let shortcut = magpie(cx).settings.shortcut.clone();
    if magpie(cx).shortcut.is_some()
        && let Err(error) = set_shortcut(&shortcut, cx)
    {
        log::error!("cannot register {shortcut}: {error:#}");
    }
}

pub fn suspend_shortcut(cx: &mut App) {
    if let Some(shortcut) = &mut cx.global_mut::<Magpie>().shortcut {
        shortcut.suspend();
    }
}

/// How the user changes the shortcut on this desktop.
pub fn shortcut_setup(cx: &App) -> Setup {
    magpie(cx)
        .shortcut
        .as_ref()
        .map_or(Setup::Recorded, Shortcut::setup)
}

pub fn configure_shortcut(cx: &App) {
    if let Some(shortcut) = &magpie(cx).shortcut {
        shortcut.configure();
    }
}

fn labels(cx: &App) -> Labels {
    let strings = strings(cx);
    Labels {
        toggle: strings.tray_toggle.into(),
        pause: strings.tray_pause.into(),
        paused: magpie(cx).paused,
        settings: strings.tray_settings.into(),
        update: magpie(cx).update.offer().map(|(version, is_ready)| {
            let text = if is_ready {
                strings.tray_restart
            } else {
                strings.tray_download
            };
            fill(text, &[version]).into()
        }),
        quit: strings.quit.into(),
    }
}

/// The menu bar draws the icon in its own color.
const TRAY_ICON: &[u8] = if cfg!(target_os = "macos") {
    include_bytes!("../assets/tray.png")
} else {
    LOGO
};

fn show_tray(cx: &mut App) {
    let labels = labels(cx);
    let magpie = cx.global_mut::<Magpie>();
    magpie.tray = magpie
        .settings
        .show_tray_icon
        .then(|| magpie.events.clone())
        .flatten()
        .map(|events| Tray::new(labels, TRAY_ICON, events))
        .and_then(|tray| {
            tray.inspect_err(|error| log::error!("cannot show the tray icon: {error:#}"))
                .ok()
        });
}

fn relabel_tray(cx: &App) {
    if let Some(tray) = &magpie(cx).tray {
        tray.set_labels(labels(cx));
    }
}

const LOGO: &[u8] = include_bytes!("../assets/logo.png");

/// The logo for the settings page.
pub fn logo() -> Arc<Image> {
    static IMAGE: LazyLock<Arc<Image>> =
        LazyLock::new(|| Arc::new(Image::from_bytes(ImageFormat::Png, LOGO.to_vec())));
    IMAGE.clone()
}

/// File dialogs open behind the window, so it closes for them. It comes back
/// on `page` with a message about what `work` did.
fn with_dialog<F>(page: Page, window: &mut Window, cx: &mut App, work: F)
where
    F: AsyncFnOnce(&mut AsyncApp) -> Result<Option<String>> + 'static,
{
    close(window, cx);
    cx.activate(true);
    cx.spawn(async move |cx| {
        // Windows would open the dialog for the window that is about to go.
        while cfg!(target_os = "windows") && cx.update(|cx| cx.active_window().is_some()) {
            cx.background_executor().timer(FOCUS_SETTLES).await;
        }
        let done = work(cx).await;
        cx.update(|cx| {
            open(page, cx);
            let Some(window) = magpie(cx).window else {
                return;
            };
            let _ = window.update(cx, |main, _, cx| match done {
                Ok(Some(message)) => main.toast(message, cx),
                Ok(None) => {}
                Err(error) => main.fail(&error, cx),
            });
        });
    })
    .detach();
}

fn downloads() -> PathBuf {
    dirs::download_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_default()
}

/// Writes an entry to a file the user picks.
pub fn save_as(detail: &Detail, window: &mut Window, cx: &mut App) {
    let contents = detail.contents.clone();
    let extension = match &contents {
        Contents::Image { path, .. } => path.extension().map_or("png".into(), |extension| {
            extension.to_string_lossy().into_owned()
        }),
        Contents::Text { text, .. } => detail
            .contents
            .text()
            .filter(|_| detail.kind == Kind::Code)
            .and_then(|_| classify::language(text))
            .and_then(file_extension)
            .unwrap_or("txt")
            .to_string(),
        Contents::Files(_) => return,
    };
    let name = format!(
        "Magpie {}.{extension}",
        detail.used.format("%Y-%m-%d %H.%M.%S")
    );
    let saved = strings(cx).saved;
    with_dialog(Page::History, window, cx, async move |cx| {
        let path = cx.update(|cx| cx.prompt_for_new_path(&downloads(), Some(&name)));
        let Some(path) = path.await?? else {
            return Ok(None);
        };
        cx.background_spawn(async move {
            match contents {
                Contents::Text { text, .. } => std::fs::write(&path, text.as_bytes()),
                Contents::Image { path: image, .. } => std::fs::copy(image, &path).map(drop),
                Contents::Files(_) => Ok(()),
            }
        })
        .await?;
        Ok(Some(saved.into()))
    });
}

pub fn export(window: &mut Window, cx: &mut App) {
    let strings = strings(cx);
    let store = magpie(cx).library.read(cx).store.clone();
    let name = format!("Magpie {}.json", chrono::Local::now().format("%Y-%m-%d"));
    with_dialog(Page::Settings(Tab::History), window, cx, async move |cx| {
        let path = cx.update(|cx| cx.prompt_for_new_path(&downloads(), Some(&name)));
        let Some(path) = path.await?? else {
            return Ok(None);
        };
        let count = cx
            .background_spawn(async move { store.export(&path) })
            .await?;
        Ok(Some(fill(strings.exported, &[&grouped(count)])))
    });
}

pub fn import(window: &mut Window, cx: &mut App) {
    let strings = strings(cx);
    let library = magpie(cx).library.clone();
    with_dialog(Page::Settings(Tab::History), window, cx, async move |cx| {
        let paths = cx.update(|cx| {
            cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: None,
            })
        });
        let Some(path) = paths.await??.and_then(|paths| paths.into_iter().next()) else {
            return Ok(None);
        };
        let imported = library.update(cx, |library, cx| {
            library.change(
                move |store| {
                    let imported = store.import(&path)?;
                    Ok((imported, imported.added > 0))
                },
                cx,
            )
        });
        let Imported { added, damaged } = imported.await?;
        Ok(Some(if damaged == 0 {
            fill(strings.imported, &[&grouped(added)])
        } else {
            fill(
                strings.imported_partly,
                &[&grouped(added), &grouped(damaged)],
            )
        }))
    });
}

/// Deletes what is over the limits, and images nothing refers to any more.
pub fn clean_up(cx: &mut App) {
    let settings = magpie_settings(cx);
    let library = magpie(cx).library.clone();
    library
        .update(cx, |library, cx| {
            library.change(
                move |store| {
                    let pruned = store.prune(settings.max_entries, settings.retention_days)?;
                    store.sweep(RESTORABLE)?;
                    Ok(((), pruned))
                },
                cx,
            )
        })
        .detach_and_log_err(cx);
}

/// Opens a page of the privacy settings of macOS, where the user allows Magpie
/// something. The window would cover it.
pub fn open_permissions(page: &str, window: &mut Window, cx: &mut App) {
    cx.open_url(&format!(
        "x-apple.systempreferences:com.apple.preference.security?{page}"
    ));
    close(window, cx);
}

/// Puts `contents` on the clipboard without recording it as something new.
pub fn write_clipboard(contents: &Contents, cx: &mut App) -> Result<()> {
    capture::rescue(cx);
    magpie(cx).platform.write(contents)?;
    capture::ignore_own(cx);
    Ok(())
}

/// Puts an entry on the clipboard, and at the top of the list.
pub fn copy(id: i64, plain: bool, cx: &mut App) -> Result<()> {
    let library = magpie(cx).library.clone();
    let store = &library.read(cx).store;
    // The user may have let Magpie read them only since.
    store.keep_files(id);
    let contents = store.detail(id)?.contents;
    let contents = if plain { contents.to_plain() } else { contents };
    write_clipboard(&contents, cx)?;
    library.update(cx, |library, cx| library.touch(id, cx))
}

/// Types the paste shortcut into the application the window was opened over.
/// The window closes first, or takes the focus back afterwards.
pub fn paste(keep_open: bool, window: &mut Window, cx: &mut App) -> Result<(), PasteError> {
    let magpie = magpie(cx);
    let platform = magpie.platform.clone();
    let target = magpie.target.clone();
    platform.can_paste(target.as_ref())?;
    let handle = keep_open.then(|| window.window_handle());
    if !keep_open {
        close(window, cx);
    }
    cx.spawn(async move |cx| {
        if let Some(target) = &target {
            focus(target, keep_open, &platform, cx).await;
        }
        cx.background_executor().timer(FOCUS_SETTLES).await;
        // Some desktops ask the user for permission first, and that waits.
        let typing = platform.clone();
        if let Err(error) = cx.background_spawn(async move { typing.paste() }).await {
            log::error!("cannot paste: {error:?}");
        }
        if let Some(handle) = handle {
            cx.background_executor().timer(FOCUS_SETTLES * 3).await;
            let _ = handle.update(cx, |_, window, _| window.activate_window());
            if cfg!(target_os = "linux") {
                // Windows cannot take the focus themselves on Wayland.
                platform.activate(&Target {
                    app: None,
                    pid: Some(std::process::id()),
                    window: None,
                });
            }
        }
    })
    .detach();
    Ok(())
}

async fn focus(target: &Target, force: bool, platform: &Arc<dyn Platform>, cx: &mut AsyncApp) {
    let is_in_front = || {
        platform
            .frontmost()
            .is_some_and(|front| (front.pid, front.window) == (target.pid, target.window))
    };
    if force || !is_in_front() {
        platform.activate(target);
    }
    let deadline = Instant::now() + FOCUS_TIMEOUT;
    while !is_in_front() && Instant::now() < deadline {
        cx.background_executor()
            .timer(Duration::from_millis(10))
            .await;
    }
}
