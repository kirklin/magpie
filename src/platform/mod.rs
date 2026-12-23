//! Everything that talks to the operating system beyond what GPUI covers: the
//! clipboard, the application in front, typing the paste shortcut into it, and
//! the pictures the system has for applications and files.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use image::RgbaImage;

use crate::store::{App, Contents, Copied};

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

/// Formatting beyond this is dropped; the text itself is always kept whole.
const FORMATTING_LIMIT: usize = 1024 * 1024;

/// An application in front, to paste into.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    /// `None` when the system does not say which application it is.
    pub app: Option<App>,
    pub pid: Option<u32>,
    /// The native window, where windows rather than applications are activated.
    pub window: Option<u64>,
}

/// What the user has to do before Magpie can paste for them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Permission {
    /// Turn Magpie on in a list.
    #[cfg_attr(not(target_os = "macos"), expect(dead_code))]
    TurnOn,
    /// Add Magpie to a list by hand, and choose what it may control.
    #[cfg_attr(not(target_os = "macos"), expect(dead_code))]
    Add,
    /// Let Magpie, which is in the list, control this application too.
    #[cfg_attr(not(target_os = "macos"), expect(dead_code))]
    AddTarget,
    /// Agree when the desktop asks. The user did not.
    #[cfg_attr(not(target_os = "linux"), expect(dead_code))]
    Agree,
}

#[derive(Debug)]
pub enum PasteError {
    /// The user has to allow Magpie to type into other applications first.
    #[cfg_attr(windows, expect(dead_code))]
    NotAllowed(Permission),
    /// This desktop has no way to do it.
    #[cfg_attr(not(target_os = "linux"), expect(dead_code))]
    Unsupported,
    Failed(anyhow::Error),
}

pub trait Platform: Send + Sync {
    /// Changes whenever something is put on the clipboard. `None` when it
    /// cannot be read right now, which does not mean that nothing changed.
    /// Called several times a second on the main thread, so it has to be cheap.
    fn change_token(&self) -> Option<i64>;

    /// What is on the clipboard, or `None` when it is nothing to keep: a
    /// format Magpie does not know, or something a password manager marked as
    /// confidential. An error means that it is worth trying again shortly.
    ///
    /// Called on the main thread on macOS and in the background elsewhere.
    fn read(&self) -> Result<Option<Copied>>;

    /// Puts `contents` on the clipboard, with the formatting it has. When this
    /// returns, [`Platform::change_token`] already counts the change.
    fn write(&self, contents: &Contents) -> Result<()>;

    /// The application in front, unless it is Magpie or unknown.
    fn frontmost(&self) -> Option<Target>;

    /// Whether this system tells which application something was copied from.
    fn knows_apps(&self) -> bool {
        true
    }

    /// Brings `target` to the front. Returns whether the system went along.
    fn activate(&self, target: &Target) -> bool;

    /// Whether the user would have to allow something before Magpie can paste
    /// into `target`, or pasting is not possible at all. May ask the user for
    /// the permission.
    fn can_paste(&self, target: Option<&Target>) -> Result<(), PasteError>;

    /// Presses ⌘V or Ctrl+V in the focused window.
    fn paste(&self) -> Result<(), PasteError>;

    /// The icon of an application, about `edge` pixels wide. Called in the
    /// background, as is [`Platform::file_image`].
    fn app_icon(&self, id: &str, edge: u32) -> Option<RgbaImage>;

    /// A thumbnail of the file, or else the icon of its type, at most `edge`
    /// pixels wide and high.
    fn file_image(&self, path: &Path, edge: u32) -> Option<RgbaImage>;

    /// Whether a folder is something the user thinks of as a single file, such
    /// as an application on macOS.
    fn is_package(&self, _path: &Path) -> bool {
        false
    }

    /// How long the user has not touched the keyboard or the mouse, if known.
    fn idle_time(&self) -> Option<Duration> {
        None
    }

    /// The display the user is working on, if known.
    fn active_display(&self) -> Option<u64> {
        None
    }

    /// Decodes an image file scaled to fit `edge`, better or in more formats
    /// than the `image` crate, which is used when this returns `None`.
    fn decode_image(&self, _path: &Path, _edge: u32) -> Option<RgbaImage> {
        None
    }
}

pub fn system() -> Result<Arc<dyn Platform>> {
    #[cfg(target_os = "macos")]
    return Ok(Arc::new(macos::Mac));
    #[cfg(target_os = "windows")]
    return Ok(Arc::new(windows::Windows::new()?));
    #[cfg(target_os = "linux")]
    {
        linux::ensure_identity_entry();
        Ok(Arc::new(linux::Linux::new()?))
    }
}
