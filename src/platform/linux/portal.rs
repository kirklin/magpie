//! The desktop portals, for what GNOME and KDE do not let an application do by
//! itself: typing into others, and hearing of a key from anywhere.
//!
//! Each has a thread of its own that waits for the desktop, which can take
//! long when it asks the user. Nothing here holds up the start of Magpie.

use std::path::PathBuf;
use std::pin::pin;
use std::sync::{Arc, Mutex, mpsc as blocking};
use std::thread;
use std::time::Duration;

use anyhow::{Result, anyhow};
use ashpd::desktop::global_shortcuts::{
    BindShortcutsOptions, ConfigureShortcutsOptions, GlobalShortcuts, NewShortcut, Shortcut,
};
use ashpd::desktop::remote_desktop::{
    DeviceType, KeyState, NotifyKeyboardKeysymOptions, RemoteDesktop, SelectDevicesOptions,
    StartOptions,
};
use ashpd::desktop::settings::Settings;
use ashpd::desktop::{CreateSessionOptions, PersistMode, ResponseError, Session};
use ashpd::zbus;
use async_io::Timer;
use futures::channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use futures::future::{Either, select};
use futures::{FutureExt, StreamExt};

use super::{APP_ID, PasteError};
use crate::platform::Permission;

/// A connection that the portals know as Magpie's.
async fn connect() -> Result<zbus::Connection> {
    let connection = zbus::Connection::session().await?;
    let app_id = ashpd::AppID::try_from(APP_ID)?;
    // Without a registry, the desktop finds out by how Magpie was started.
    if let Err(error) = ashpd::register_host_app_with_connection(connection.clone(), app_id).await {
        log::debug!("cannot register with the desktop portal: {error}");
    }
    Ok(connection)
}

/// Whether the error means that the desktop does not have the portal, or that
/// there are no portals at all.
fn is_missing(error: &ashpd::Error) -> bool {
    const MISSING: [&str; 3] = [
        "org.freedesktop.DBus.Error.ServiceUnknown",
        "org.freedesktop.DBus.Error.UnknownInterface",
        "org.freedesktop.DBus.Error.UnknownMethod",
    ];
    let error = match error {
        ashpd::Error::PortalNotFound(_) => return true,
        ashpd::Error::Zbus(error) | ashpd::Error::Portal(ashpd::PortalError::ZBus(error)) => error,
        _ => return false,
    };
    match error {
        zbus::Error::FDO(error) => matches!(
            **error,
            zbus::fdo::Error::ServiceUnknown(_)
                | zbus::fdo::Error::UnknownInterface(_)
                | zbus::fdo::Error::UnknownMethod(_)
        ),
        zbus::Error::MethodError(name, ..) => MISSING.contains(&name.as_str()),
        _ => false,
    }
}

/// The result, or `None` when it says that there is no such portal.
fn if_offered<T>(result: ashpd::Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if is_missing(&error) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn spawn(name: &str, task: impl Future<Output = ()> + Send + 'static) -> Result<()> {
    thread::Builder::new()
        .name(name.into())
        .spawn(move || async_io::block_on(task))?;
    Ok(())
}

/// The result of `future`, unless it takes longer than `limit`.
async fn within<T>(limit: Duration, future: impl Future<Output = T>) -> Option<T> {
    match select(pin!(future), pin!(Timer::after(limit))).await {
        Either::Left((result, _)) => Some(result),
        Either::Right(_) => None,
    }
}

/// The first of these settings of the desktop that is set, each given by its
/// namespace and its key.
pub fn setting(names: &[(&str, &str)]) -> Option<String> {
    let find = async {
        let settings = Settings::new().await.ok()?;
        for (namespace, key) in names {
            if let Ok(value) = settings.read::<String>(namespace, key).await {
                return Some(value).filter(|value| !value.is_empty());
            }
        }
        None
    };
    async_io::block_on(within(Duration::from_secs(2), find)).flatten()
}

/// Names of keys from `keysymdef.h` of X11.
const CONTROL_LEFT: i32 = 0xffe3;
const LETTER_V: i32 = 0x0076;
/// Desktops show that they are controlled remotely for as long as a session is
/// open, so it is closed when nothing was pasted for this long.
const IDLE: Duration = Duration::from_secs(30);
/// How long the focus takes to go back after the desktop asked the user.
const FOCUS_RETURNS: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, PartialEq)]
enum Access {
    Possible,
    /// The desktop does not have the portal.
    Missing,
    /// The user said no. Not asked again until Magpie is started again.
    Denied,
}

type Reply = blocking::Sender<Result<(), PasteError>>;

/// Types through the RemoteDesktop portal. The desktop asks the user the first
/// time, and remembers the answer where it can.
pub struct Keyboard {
    access: Arc<Mutex<Access>>,
    requests: UnboundedSender<Reply>,
}

impl Keyboard {
    pub fn new() -> Result<Self> {
        let access = Arc::new(Mutex::new(Access::Possible));
        let (requests, received) = mpsc::unbounded();
        let shared = access.clone();
        spawn("portal-keyboard", async move {
            let portal = match open_remote_desktop().await {
                Ok(Some(portal)) => portal,
                result => {
                    if let Err(error) = result {
                        log::warn!("cannot use the RemoteDesktop portal: {error:#}");
                    }
                    *shared.lock().expect("the access is poisoned") = Access::Missing;
                    // Dropping the requests tells whoever waits for a reply.
                    return;
                }
            };
            type_on_request(&portal, received, &shared).await;
        })?;
        Ok(Self { access, requests })
    }

    pub fn is_usable(&self) -> Result<(), PasteError> {
        match *self.access.lock().expect("the access is poisoned") {
            Access::Possible => Ok(()),
            Access::Missing => Err(PasteError::Unsupported),
            Access::Denied => Err(PasteError::NotAllowed(Permission::Agree)),
        }
    }

    pub fn paste(&self) -> Result<(), PasteError> {
        /// Long enough for the user to read a question and answer it.
        const TIMEOUT: Duration = Duration::from_secs(120);
        self.is_usable()?;
        let (reply, result) = blocking::channel();
        let sent = self.requests.unbounded_send(reply);
        match sent.ok().map(|()| result.recv_timeout(TIMEOUT)) {
            Some(Ok(result)) => result,
            Some(Err(blocking::RecvTimeoutError::Timeout)) => Err(PasteError::Failed(anyhow!(
                "the desktop portal does not answer"
            ))),
            _ => Err(PasteError::Unsupported),
        }
    }
}

async fn open_remote_desktop() -> Result<Option<RemoteDesktop>> {
    let Some(portal) = if_offered(RemoteDesktop::with_connection(connect().await?).await)? else {
        return Ok(None);
    };
    // Whether the portal is there may only show when it is used.
    let devices = if_offered(portal.available_device_types().await)?;
    let has_keyboard = devices.is_some_and(|devices| devices.contains(DeviceType::Keyboard));
    Ok(has_keyboard.then_some(portal))
}

async fn type_on_request(
    portal: &RemoteDesktop,
    mut requests: UnboundedReceiver<Reply>,
    access: &Mutex<Access>,
) {
    // Older portals would ask again for every session, so it stays open.
    let remembers = portal.version() >= 2;
    let mut session = None;
    loop {
        let request = match session.take() {
            Some(open) if remembers => match within(IDLE, requests.next()).await {
                Some(request) => {
                    session = Some(open);
                    request
                }
                None => {
                    close(&open).await;
                    continue;
                }
            },
            open => {
                session = open;
                requests.next().await
            }
        };
        let Some(reply) = request else {
            return;
        };
        let result = type_paste(portal, &mut session, remembers).await;
        if let Err(PasteError::NotAllowed(Permission::Agree)) = result {
            *access.lock().expect("the access is poisoned") = Access::Denied;
        }
        let _ = reply.send(result);
    }
}

async fn close(session: &Session<RemoteDesktop>) {
    if let Err(error) = session.close().await {
        log::debug!("cannot close the remote desktop session: {error}");
    }
}

async fn type_paste(
    portal: &RemoteDesktop,
    session: &mut Option<Session<RemoteDesktop>>,
    remembers: bool,
) -> Result<(), PasteError> {
    if let Some(open) = session.take() {
        match press_ctrl_v(portal, &open).await {
            Ok(()) => {
                *session = Some(open);
                return Ok(());
            }
            // The user can end a session at any time.
            Err(error) => {
                log::debug!("the remote desktop session is over: {error}");
                close(&open).await;
            }
        }
    }
    let open = open_session(portal, remembers).await?;
    Timer::after(FOCUS_RETURNS).await;
    if let Err(error) = press_ctrl_v(portal, &open).await {
        // The desktop would go on saying that it is controlled remotely.
        close(&open).await;
        return Err(PasteError::Failed(error.into()));
    }
    *session = Some(open);
    Ok(())
}

/// Lets the next session start without asking the user.
fn token_path() -> Option<PathBuf> {
    Some(dirs::data_local_dir()?.join("Magpie/remote-desktop-token"))
}

async fn open_session(
    portal: &RemoteDesktop,
    remembers: bool,
) -> Result<Session<RemoteDesktop>, PasteError> {
    let failed = |error: ashpd::Error| match error {
        ashpd::Error::Response(ResponseError::Cancelled) => {
            PasteError::NotAllowed(Permission::Agree)
        }
        error => PasteError::Failed(error.into()),
    };
    let session = portal
        .create_session(CreateSessionOptions::default())
        .await
        .map_err(failed)?;

    let token_path = token_path();
    let token = token_path
        .as_ref()
        .and_then(|path| std::fs::read_to_string(path).ok());
    let mut options = SelectDevicesOptions::default()
        .set_devices(ashpd::enumflags2::BitFlags::from(DeviceType::Keyboard));
    if remembers {
        options = options
            .set_persist_mode(PersistMode::ExplicitlyRevoked)
            .set_restore_token(token.as_deref());
    }
    portal
        .select_devices(&session, options)
        .await
        .and_then(|request| request.response())
        .map_err(failed)?;
    let started = portal
        .start(&session, None, StartOptions::default())
        .await
        .and_then(|request| request.response())
        .map_err(failed)?;
    if !started.devices().contains(DeviceType::Keyboard) {
        close(&session).await;
        return Err(PasteError::NotAllowed(Permission::Agree));
    }
    // Each token works once, and each session comes with the next one.
    if let (Some(token), Some(path)) = (started.restore_token(), token_path)
        && let Err(error) = save_token(&path, token)
    {
        log::warn!(
            "the desktop will ask again, as {} cannot be written: {error}",
            path.display()
        );
    }
    Ok(session)
}

/// Whoever has the token can type without asking, so only the user can read it.
fn save_token(path: &std::path::Path, token: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?
        .write_all(token.as_bytes())
}

async fn press_ctrl_v(
    portal: &RemoteDesktop,
    session: &Session<RemoteDesktop>,
) -> ashpd::Result<()> {
    for (key, state) in [
        (CONTROL_LEFT, KeyState::Pressed),
        (LETTER_V, KeyState::Pressed),
        (LETTER_V, KeyState::Released),
        (CONTROL_LEFT, KeyState::Released),
    ] {
        portal
            .notify_keyboard_keysym(session, key, state, NotifyKeyboardKeysymOptions::default())
            .await?;
    }
    Ok(())
}

const SHORTCUT: &str = "toggle";

/// How the shortcut of a [`GlobalShortcut`] is set up.
#[derive(Clone, Debug, PartialEq)]
pub enum ShortcutState {
    /// The desktop has not answered yet.
    Pending,
    /// The desktop does not have the portal. The user can only set up a
    /// shortcut in its settings, for [`super::toggle_command`].
    Unavailable,
    Available {
        /// The keys in the words of the desktop. `None` until the user agrees
        /// to them or chooses some.
        trigger: Option<String>,
        /// Whether [`GlobalShortcut::configure`] does anything.
        can_configure: bool,
    },
}

/// A shortcut that belongs to the desktop, which also lets the user change it.
/// It works for as long as this exists.
pub struct GlobalShortcut {
    state: Arc<Mutex<ShortcutState>>,
    configure: UnboundedSender<()>,
}

impl GlobalShortcut {
    /// Asks the desktop for a shortcut without waiting for the answer. It shows
    /// `description` to the user, and may take up `preferred`, a shortcut as it
    /// is written in the settings. Calls `on_press` on a thread of its own.
    pub fn new(
        description: &str,
        preferred: &str,
        on_press: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        let state = Arc::new(Mutex::new(ShortcutState::Pending));
        let (configure, requests) = mpsc::unbounded();
        let shortcut = NewShortcut::new(SHORTCUT, description)
            .preferred_trigger(portal_trigger(preferred).as_deref());
        let shared = state.clone();
        spawn("portal-shortcut", async move {
            let result = listen(shortcut, requests, on_press, &shared).await;
            if let Err(error) = result {
                log::error!("cannot use the GlobalShortcuts portal: {error:#}");
                *shared.lock().expect("the state is poisoned") = ShortcutState::Unavailable;
            }
        })?;
        Ok(Self { state, configure })
    }

    pub fn state(&self) -> ShortcutState {
        self.state.lock().expect("the state is poisoned").clone()
    }

    /// Opens the desktop's own window for changing the shortcut.
    pub fn configure(&self) {
        let _ = self.configure.unbounded_send(());
    }
}

async fn open_shortcuts() -> Result<Option<(GlobalShortcuts, Session<GlobalShortcuts>)>> {
    let Some(portal) = if_offered(GlobalShortcuts::with_connection(connect().await?).await)? else {
        return Ok(None);
    };
    // Whether the portal is there may only show when it is used.
    let session = if_offered(portal.create_session(CreateSessionOptions::default()).await)?;
    Ok(session.map(|session| (portal, session)))
}

/// Sets up the shortcut and calls `on_press` until `requests` ends.
async fn listen(
    shortcut: NewShortcut,
    mut requests: UnboundedReceiver<()>,
    on_press: impl Fn(),
    state: &Mutex<ShortcutState>,
) -> Result<()> {
    let set_state = |new| *state.lock().expect("the state is poisoned") = new;
    let Some((portal, session)) = open_shortcuts().await? else {
        set_state(ShortcutState::Unavailable);
        return Ok(());
    };
    let can_configure = portal.version() >= 2;
    let set_trigger = |trigger| {
        set_state(ShortcutState::Available {
            trigger,
            can_configure,
        });
    };
    set_trigger(None);

    let mut presses = pin!(portal.receive_activated().await?.fuse());
    let mut changes = pin!(portal.receive_shortcuts_changed().await?.fuse());
    // Ends when the user has answered. The desktop may know the shortcut from
    // an earlier time and report it as pressed even before that.
    let mut bound = pin!(bind(&portal, &session, shortcut).fuse());
    loop {
        futures::select! {
            trigger = bound => match trigger {
                Ok(trigger) => set_trigger(trigger),
                Err(error) => log::warn!("the desktop did not take the shortcut: {error}"),
            },
            press = presses.select_next_some() => {
                if press.shortcut_id() == SHORTCUT {
                    on_press();
                }
            },
            change = changes.select_next_some() => set_trigger(trigger(change.shortcuts())),
            request = requests.next() => {
                if request.is_none() {
                    return Ok(());
                }
                let options = ConfigureShortcutsOptions::default();
                if let Err(error) = portal.configure_shortcuts(&session, None, options).await {
                    log::warn!("the desktop cannot change the shortcut: {error}");
                }
            },
        }
    }
}

async fn bind(
    portal: &GlobalShortcuts,
    session: &Session<GlobalShortcuts>,
    shortcut: NewShortcut,
) -> ashpd::Result<Option<String>> {
    let bound = portal
        .bind_shortcuts(session, &[shortcut], None, BindShortcutsOptions::default())
        .await?
        .response()?;
    Ok(trigger(bound.shortcuts()))
}

fn trigger(shortcuts: &[Shortcut]) -> Option<String> {
    let shortcut = shortcuts
        .iter()
        .find(|shortcut| shortcut.id() == SHORTCUT)?;
    let trigger = shortcut.trigger_description();
    (!trigger.is_empty()).then(|| trigger.to_string())
}

/// A shortcut like "CmdOrCtrl+Alt+V" the way the portal wants it, "CTRL+ALT+v":
/// modifiers from the XDG shortcuts specification, and a key named by X11.
fn portal_trigger(shortcut: &str) -> Option<String> {
    let parts: Option<Vec<String>> = shortcut
        .split('+')
        .map(|part| {
            let part = part.trim().to_ascii_lowercase();
            Some(match part.as_str() {
                "cmdorctrl" | "commandorcontrol" | "ctrl" | "control" => "CTRL".into(),
                "alt" | "option" => "ALT".into(),
                "shift" => "SHIFT".into(),
                "super" | "cmd" | "command" | "meta" => "LOGO".into(),
                key => key_name(key)?,
            })
        })
        .collect();
    Some(parts?.join("+"))
}

fn key_name(key: &str) -> Option<String> {
    // The settings may have the names of physical keys, like KeyV and Digit1.
    let key = key
        .strip_prefix("key")
        .or_else(|| key.strip_prefix("digit"))
        .filter(|rest| rest.len() == 1)
        .unwrap_or(key);
    let is_function_key = key
        .strip_prefix('f')
        .and_then(|number| number.parse().ok())
        .is_some_and(|number: u8| (1..=24).contains(&number));
    let name = match key {
        _ if is_function_key => return Some(key.to_ascii_uppercase()),
        _ if key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() => key,
        "space" => "space",
        "enter" | "return" => "Return",
        "tab" => "Tab",
        "backspace" => "BackSpace",
        "delete" => "Delete",
        "insert" => "Insert",
        "home" => "Home",
        "end" => "End",
        "pageup" => "Page_Up",
        "pagedown" => "Page_Down",
        "escape" | "esc" => "Escape",
        "up" | "arrowup" => "Up",
        "down" | "arrowdown" => "Down",
        "left" | "arrowleft" => "Left",
        "right" | "arrowright" => "Right",
        "-" | "minus" => "minus",
        "=" | "equal" => "equal",
        "[" | "bracketleft" => "bracketleft",
        "]" | "bracketright" => "bracketright",
        "\\" | "backslash" => "backslash",
        ";" | "semicolon" => "semicolon",
        "'" | "quote" => "apostrophe",
        "," | "comma" => "comma",
        "." | "period" => "period",
        "/" | "slash" => "slash",
        "`" | "backquote" => "grave",
        _ => return None,
    };
    Some(name.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_are_named_as_the_portal_does() {
        for (shortcut, trigger) in [
            ("Ctrl+Alt+V", Some("CTRL+ALT+v")),
            ("CmdOrCtrl+Shift+V", Some("CTRL+SHIFT+v")),
            ("control+alt+KeyV", Some("CTRL+ALT+v")),
            ("Super+Space", Some("LOGO+space")),
            ("Alt+F12", Some("ALT+F12")),
            ("Ctrl+.", Some("CTRL+period")),
            ("Ctrl+1", Some("CTRL+1")),
            ("Ctrl+ArrowUp", Some("CTRL+Up")),
            ("Ctrl+Nope", None),
        ] {
            assert_eq!(portal_trigger(shortcut).as_deref(), trigger);
        }
    }
}
