//! The icon in the menu bar or the notification area.

use gpui::SharedString;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(not(target_os = "linux"))]
mod native;

#[cfg(target_os = "linux")]
pub use linux::Tray;
#[cfg(not(target_os = "linux"))]
pub use native::Tray;

/// What the user asks for from outside the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Toggle,
    /// A click on the icon, which may just have closed the window by taking
    /// the focus from it.
    IconClicked,
    TogglePaused,
    OpenSettings,
    /// Restart for the new version, or get it.
    Update,
    Quit,
}

#[derive(Clone)]
pub struct Labels {
    pub toggle: SharedString,
    pub pause: SharedString,
    pub paused: bool,
    pub settings: SharedString,
    /// Only while there is a new version.
    pub update: Option<SharedString>,
    pub quit: SharedString,
}
