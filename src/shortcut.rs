//! The shortcut that opens the window from anywhere.

use std::str::FromStr;

use anyhow::{Context as _, Result};
use futures::channel::mpsc::UnboundedSender;
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use gpui::{Keystroke, SharedString};

#[cfg(target_os = "linux")]
use crate::platform::linux;
use crate::tray::Event;

pub enum Shortcut {
    Keys {
        manager: GlobalHotKeyManager,
        registered: Option<HotKey>,
    },
    /// Wayland leaves shortcuts to the desktop.
    #[cfg(target_os = "linux")]
    Desktop(linux::GlobalShortcut),
}

/// How the user changes the shortcut.
pub enum Setup {
    /// By pressing the new one in the settings.
    Recorded,
    #[cfg_attr(not(target_os = "linux"), expect(dead_code))]
    Desktop {
        /// In the words of the desktop, once it has assigned any.
        keys: Option<SharedString>,
        /// Whether the desktop has a window for changing them.
        can_configure: bool,
        /// What to run when the user sets up a shortcut in its settings.
        command: String,
    },
}

impl Shortcut {
    /// `description` and `preferred` are for desktops that manage shortcuts.
    #[cfg_attr(not(target_os = "linux"), expect(unused_variables))]
    pub fn new(events: UnboundedSender<Event>, description: &str, preferred: &str) -> Result<Self> {
        #[cfg(target_os = "linux")]
        if linux::is_wayland() {
            let shortcut = linux::GlobalShortcut::new(description, preferred, move || {
                let _ = events.unbounded_send(Event::Toggle);
            })?;
            return Ok(Self::Desktop(shortcut));
        }
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.state() == HotKeyState::Pressed {
                let _ = events.unbounded_send(Event::Toggle);
            }
        }));
        Ok(Self::Keys {
            manager: GlobalHotKeyManager::new()?,
            registered: None,
        })
    }

    pub fn setup(&self) -> Setup {
        match self {
            Self::Keys { .. } => Setup::Recorded,
            #[cfg(target_os = "linux")]
            Self::Desktop(shortcut) => {
                let (keys, can_configure) = match shortcut.state() {
                    linux::ShortcutState::Available {
                        trigger,
                        can_configure,
                    } => (trigger.map(SharedString::from), can_configure),
                    linux::ShortcutState::Pending | linux::ShortcutState::Unavailable => {
                        (None, false)
                    }
                };
                let command = linux::toggle_command();
                Setup::Desktop {
                    keys,
                    can_configure,
                    command,
                }
            }
        }
    }

    /// Opens the desktop's own window for changing the shortcut, if it has one.
    pub fn configure(&self) {
        #[cfg(target_os = "linux")]
        if let Self::Desktop(shortcut) = self {
            shortcut.configure();
        }
    }

    /// Replaces the shortcut. When the new one is taken, the old one stays.
    pub fn set(&mut self, shortcut: &str) -> Result<()> {
        #[cfg_attr(not(target_os = "linux"), expect(irrefutable_let_patterns))]
        let Self::Keys {
            manager,
            registered,
        } = self
        else {
            return Ok(());
        };
        let new = HotKey::from_str(shortcut).context("not a shortcut")?;
        if *registered == Some(new) {
            return Ok(());
        }
        manager.register(new)?;
        if let Some(old) = registered.replace(new) {
            manager.unregister(old)?;
        }
        Ok(())
    }

    /// Stops listening, so that a new shortcut can be recorded.
    pub fn suspend(&mut self) {
        if let Self::Keys {
            manager,
            registered,
        } = self
            && let Some(old) = registered.take()
            && let Err(error) = manager.unregister(old)
        {
            log::warn!("cannot release the shortcut: {error}");
        }
    }
}

/// The names of the keys on a US keyboard that need Shift, without it.
const SHIFTED: [(&str, &str); 21] = [
    ("!", "1"),
    ("@", "2"),
    ("#", "3"),
    ("$", "4"),
    ("%", "5"),
    ("^", "6"),
    ("&", "7"),
    ("*", "8"),
    ("(", "9"),
    (")", "0"),
    ("_", "-"),
    ("+", "="),
    ("{", "["),
    ("}", "]"),
    ("|", "\\"),
    (":", ";"),
    ("\"", "'"),
    ("<", ","),
    (">", "."),
    ("?", "/"),
    ("~", "`"),
];

/// The keystroke as it is written in the settings, or `None` when it cannot
/// be a shortcut: it needs a modifier other than Shift, or to be a function key.
pub fn from_keystroke(keystroke: &Keystroke) -> Option<String> {
    let modifiers = &keystroke.modifiers;
    let key = keystroke.key.as_str();
    let is_function_key = key.len() > 1
        && key
            .strip_prefix('f')
            .is_some_and(|number| number.parse::<u8>().is_ok());
    if !(modifiers.platform || modifiers.control || modifiers.alt || is_function_key) {
        return None;
    }
    let key = SHIFTED
        .iter()
        .find(|(shifted, _)| *shifted == key)
        .map_or(key, |(_, plain)| plain);
    let key = match key {
        "left" => "ArrowLeft".into(),
        "right" => "ArrowRight".into(),
        "up" => "ArrowUp".into(),
        "down" => "ArrowDown".into(),
        key => {
            let mut letters = key.chars();
            letters
                .next()?
                .to_uppercase()
                .chain(letters)
                .collect::<String>()
        }
    };
    let mut parts = Vec::new();
    for (held, name) in [
        (modifiers.control, "Ctrl"),
        (modifiers.alt, "Alt"),
        (modifiers.shift, "Shift"),
        (
            modifiers.platform,
            if cfg!(target_os = "macos") {
                "Cmd"
            } else {
                "Super"
            },
        ),
    ] {
        if held {
            parts.push(name);
        }
    }
    parts.push(&key);
    let shortcut = parts.join("+");
    HotKey::from_str(&shortcut).ok()?;
    Some(shortcut)
}

/// The caps to show for a shortcut as it is written in the settings.
pub fn caps(shortcut: &str) -> Vec<SharedString> {
    let mac = cfg!(target_os = "macos");
    shortcut
        .split('+')
        .map(|part| match (part.trim(), mac) {
            ("CmdOrCtrl" | "CommandOrControl" | "Cmd" | "Command" | "Super", true) => "⌘".into(),
            ("CmdOrCtrl" | "CommandOrControl", false) => "Ctrl".into(),
            ("Ctrl" | "Control", true) => "⌃".into(),
            ("Alt" | "Option", true) => "⌥".into(),
            ("Shift", true) => "⇧".into(),
            ("ArrowLeft", _) => "←".into(),
            ("ArrowRight", _) => "→".into(),
            ("ArrowUp", _) => "↑".into(),
            ("ArrowDown", _) => "↓".into(),
            ("Enter", true) => "↵".into(),
            (part, _) => part.to_string().into(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recorded(keystroke: &'static str) -> Option<String> {
        from_keystroke(&Keystroke::parse(keystroke).unwrap())
    }

    #[test]
    fn keystrokes_become_shortcuts() {
        assert_eq!(recorded("ctrl-shift-v").as_deref(), Some("Ctrl+Shift+V"));
        assert_eq!(recorded("alt-space").as_deref(), Some("Alt+Space"));
        assert_eq!(recorded("ctrl-shift-@").as_deref(), Some("Ctrl+Shift+2"));
        assert_eq!(recorded("ctrl-up").as_deref(), Some("Ctrl+ArrowUp"));
        assert_eq!(recorded("f5").as_deref(), Some("F5"));
        assert_eq!(recorded("shift-v"), None);
        assert_eq!(recorded("f"), None);
    }

    #[test]
    fn the_default_shortcut_is_valid() {
        assert!(HotKey::from_str(crate::settings::DEFAULT_SHORTCUT).is_ok());
    }
}
