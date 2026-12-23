//! Linux, where each part is served by whatever the session offers:
//!
//! - The clipboard: the data-control protocol where the Wayland compositor has
//!   it (KDE, wlroots, Hyprland, niri, COSMIC), and otherwise X11. That also
//!   works in GNOME's Wayland session, which shares its clipboard with
//!   applications for X11.
//! - The window in front: the window manager on X11, the foreign-toplevel
//!   protocol on the Wayland compositors that have it. Unknown on GNOME and KDE.
//! - Pasting: XTest on X11, a virtual keyboard on the compositors that allow
//!   one, and the RemoteDesktop portal on GNOME and KDE.

mod desktop;
mod portal;
mod wayland;
mod x11;

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Cursor;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use image::{ImageFormat, ImageReader, RgbaImage};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, percent_encode};

use super::{FORMATTING_LIMIT, PasteError, Platform, Target};
use crate::classify::html_to_text;
use crate::store::{App, Contents, Copied};

pub use desktop::{ensure_identity_entry, toggle_command};
pub use portal::{GlobalShortcut, ShortcutState};

/// How Magpie calls itself towards the desktop: the name of its desktop entry,
/// and the `app_id` its windows need to have.
pub const APP_ID: &str = "com.magpie.clipboard";

/// Set by password managers, and heeded by KDE's own clipboard manager.
const PRIVATE: &str = "x-kde-passwordManagerHint";
/// The names that text goes by, best first. Some are from before MIME types.
const TEXT: [&str; 6] = [
    "text/plain;charset=utf-8",
    "text/plain;charset=UTF-8",
    "UTF8_STRING",
    "text/plain",
    LATIN_1,
    "TEXT",
];
const LATIN_1: &str = "STRING";
const HTML: &str = "text/html";
const RTF: [&str; 3] = ["text/rtf", "application/rtf", "text/richtext"];
const FILES: &str = "text/uri-list";
/// What the file managers of GNOME, Cinnamon, MATE and Xfce look for.
const COPIED_FILES: &str = "x-special/gnome-copied-files";
const PNG: &str = "image/png";
/// Images are made into PNGs when there is none.
const OTHER_IMAGES: [&str; 5] = [
    "image/webp",
    "image/jpeg",
    "image/gif",
    "image/tiff",
    "image/bmp",
];

/// How long the application that owns the clipboard may stay silent.
const PATIENCE: Duration = Duration::from_secs(2);

/// Whether this is a Wayland session. It may well have an X11 display too.
pub fn is_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|display| !display.is_empty())
}

/// Something to put on the clipboard, by the name of its format.
type Formats = Vec<(&'static str, Arc<[u8]>)>;

/// The clipboard as one of the two display systems has it.
trait Clipboard: Send + Sync {
    fn changes(&self) -> &Changes;

    /// The names of the formats there are. Empty when nothing was copied.
    fn formats(&self) -> Result<Vec<String>>;

    /// May take as long as the application that owns the clipboard needs.
    fn get(&self, format: &str) -> Result<Vec<u8>>;

    /// Makes Magpie the owner of the clipboard.
    fn set(&self, formats: Formats) -> Result<()>;
}

/// Counts the changes of the clipboard that a thread hears of.
#[derive(Default)]
struct Changes {
    count: Mutex<i64>,
    changed: Condvar,
}

impl Changes {
    fn add(&self) {
        *self.count.lock().expect("the counter is poisoned") += 1;
        self.changed.notify_all();
    }

    fn count(&self) -> i64 {
        *self.count.lock().expect("the counter is poisoned")
    }

    /// Waits until there are more than `seen`. Returns whether there are.
    fn wait_past(&self, seen: i64, timeout: Duration) -> bool {
        let count = self.count.lock().expect("the counter is poisoned");
        let (count, _) = self
            .changed
            .wait_timeout_while(count, timeout, |count| *count <= seen)
            .expect("the counter is poisoned");
        *count > seen
    }
}

/// A window of any application, as far as the display system tells.
struct Window {
    id: u64,
    pid: Option<u32>,
    /// The class on X11, the application's id on Wayland.
    class: Option<String>,
}

impl Window {
    fn is_own(&self) -> bool {
        self.pid == Some(std::process::id()) || self.class.as_deref() == Some(APP_ID)
    }
}

enum Windows {
    X11(Arc<x11::Desktop>),
    Wayland(wayland::Toplevels),
    /// The compositor keeps them to itself.
    Unknown,
}

enum Keyboard {
    X11(Arc<x11::Desktop>),
    Wayland,
    Portal(portal::Keyboard),
}

/// The class of a window, and the executable of its process.
type Identity = (Option<String>, Option<String>);

pub struct Linux {
    clipboard: Box<dyn Clipboard>,
    windows: Windows,
    keyboard: Keyboard,
    /// So that not every copy searches the desktop entries again.
    apps: Mutex<HashMap<Identity, Option<App>>>,
}

impl Linux {
    pub fn new() -> Result<Self> {
        let (clipboard, windows, keyboard) = if is_wayland() {
            let clipboard: Box<dyn Clipboard> = match wayland::DataControl::connect()? {
                Some(clipboard) => Box::new(clipboard),
                None => Box::new(x11::Selection::connect().context(
                    "the compositor has no data-control, and there is no X11 display either",
                )?),
            };
            let windows = wayland::Toplevels::connect()?.map_or(Windows::Unknown, Windows::Wayland);
            let keyboard = if wayland::has_virtual_keyboard()? {
                Keyboard::Wayland
            } else {
                Keyboard::Portal(portal::Keyboard::new()?)
            };
            (clipboard, windows, keyboard)
        } else {
            let desktop = Arc::new(x11::Desktop::connect()?);
            (
                Box::new(x11::Selection::connect()?) as Box<dyn Clipboard>,
                Windows::X11(desktop.clone()),
                Keyboard::X11(desktop),
            )
        };
        Ok(Self {
            clipboard,
            windows,
            keyboard,
            apps: Mutex::default(),
        })
    }

    fn window_in_front(&self) -> Option<Window> {
        match &self.windows {
            Windows::X11(desktop) => desktop
                .window_in_front()
                .inspect_err(|error| log::debug!("cannot tell what is in front: {error:#}"))
                .ok()?,
            Windows::Wayland(toplevels) => toplevels.active(),
            Windows::Unknown => None,
        }
    }

    fn app(&self, window: &Window) -> Option<App> {
        let executable = window
            .pid
            .and_then(|pid| std::fs::read_link(format!("/proc/{pid}/exe")).ok())
            .map(|path| path.to_string_lossy().into_owned());
        self.apps
            .lock()
            .expect("the application cache is poisoned")
            .entry((window.class.clone(), executable))
            .or_insert_with_key(|(class, executable)| {
                desktop::app(class.as_deref(), executable.as_deref())
            })
            .clone()
    }
}

impl Platform for Linux {
    fn change_token(&self) -> Option<i64> {
        Some(self.clipboard.changes().count())
    }

    fn read(&self) -> Result<Option<Copied>> {
        let changes = self.clipboard.changes();
        let seen = changes.count();
        let copied = read(&*self.clipboard)?;
        // Each format is asked for on its own. They have to be of the same
        // copy, all the more when the next one is a password.
        ensure!(
            changes.count() == seen,
            "the clipboard changed while it was read"
        );
        Ok(copied)
    }

    fn write(&self, contents: &Contents) -> Result<()> {
        let formats = formats(contents)?;
        let changes = self.clipboard.changes();
        let seen = changes.count();
        self.clipboard.set(formats)?;
        if !changes.wait_past(seen, Duration::from_secs(1)) {
            log::warn!("the clipboard did not report the change that Magpie made");
        }
        Ok(())
    }

    fn frontmost(&self) -> Option<Target> {
        let window = self.window_in_front().filter(|window| !window.is_own())?;
        Some(Target {
            app: self.app(&window),
            pid: window.pid,
            window: Some(window.id),
        })
    }

    /// Wayland does not let a window take the focus by itself. Where another
    /// window can be given it, Magpie's own can too: with its process as `pid`
    /// and no `window`.
    fn knows_apps(&self) -> bool {
        !matches!(self.windows, Windows::Unknown)
    }

    fn activate(&self, target: &Target) -> bool {
        let activated = match (&self.windows, target.window) {
            (Windows::X11(desktop), Some(window)) => desktop.activate(window),
            (Windows::Wayland(toplevels), Some(window)) => toplevels.activate(window),
            (Windows::Wayland(toplevels), None) if target.pid == Some(std::process::id()) => {
                toplevels.activate_own()
            }
            _ => return false,
        };
        activated
            .inspect_err(|error| log::warn!("cannot bring a window to the front: {error:#}"))
            .is_ok()
    }

    /// The portal asks for permission when something is pasted the first time.
    fn can_paste(&self, _: Option<&Target>) -> Result<(), PasteError> {
        match &self.keyboard {
            Keyboard::X11(_) | Keyboard::Wayland => Ok(()),
            Keyboard::Portal(portal) => portal.is_usable(),
        }
    }

    /// Waits for the user to answer when the portal asks for permission.
    fn paste(&self) -> Result<(), PasteError> {
        match &self.keyboard {
            Keyboard::X11(desktop) => desktop.paste().map_err(PasteError::Failed),
            Keyboard::Wayland => wayland::paste().map_err(PasteError::Failed),
            Keyboard::Portal(portal) => portal.paste(),
        }
    }

    fn app_icon(&self, id: &str, edge: u32) -> Option<RgbaImage> {
        desktop::app_icon(id, edge)
    }

    fn file_image(&self, path: &Path, edge: u32) -> Option<RgbaImage> {
        desktop::thumbnail(path, edge).or_else(|| desktop::file_icon(path, edge))
    }

    /// File managers leave thumbnails of formats that need a library to read.
    fn decode_image(&self, path: &Path, edge: u32) -> Option<RgbaImage> {
        if ImageFormat::from_path(path).is_ok_and(|format| format.reading_enabled()) {
            return None;
        }
        desktop::thumbnail(path, edge)
    }
}

fn read(clipboard: &dyn Clipboard) -> Result<Option<Copied>> {
    let offered = clipboard.formats()?;
    let first_of = |formats: &[&'static str]| {
        let is_offered = |format: &&str| offered.iter().any(|other| other == format);
        formats.iter().copied().find(is_offered)
    };
    if first_of(&[PRIVATE]).is_some() {
        return Ok(None);
    }
    // A link copied in a browser is in such a list too, but is no file.
    if first_of(&[FILES]).is_some() {
        let files = files_from_uris(&clipboard.get(FILES)?);
        if !files.is_empty() {
            return Ok(Some(Copied::Files(files)));
        }
    }
    // The text is worth keeping even when its formatting does not arrive.
    let formatting = |formats: &[&'static str]| {
        clipboard
            .get(first_of(formats)?)
            .inspect_err(|error| log::debug!("a text lost its formatting: {error:#}"))
            .ok()
            .filter(|bytes| !bytes.is_empty() && bytes.len() <= FORMATTING_LIMIT)
    };
    let html = formatting(&[HTML]).map(|html| String::from_utf8_lossy(&html).into_owned());
    let rtf = formatting(&RTF);
    if let Some(format) = first_of(&TEXT) {
        let text = decode_text(clipboard.get(format)?, format);
        if !text.is_empty() {
            return Ok(Some(Copied::Text { text, html, rtf }));
        }
    }
    // A picture copied in a browser has markup too, but no words in it.
    if let Some(html) = html {
        let text = html_to_text(&html);
        if !text.is_empty() {
            let html = Some(html);
            return Ok(Some(Copied::Text { text, html, rtf }));
        }
    }
    if first_of(&[PNG]).is_some() {
        let png = clipboard.get(PNG)?;
        ensure!(!png.is_empty(), "the image did not arrive");
        return Ok(Some(Copied::Image(png)));
    }
    if let Some(format) = first_of(&OTHER_IMAGES) {
        return Ok(Some(Copied::Image(clipboard.get(format)?)));
    }
    Ok(None)
}

/// What to offer for `contents`, best first.
fn formats(contents: &Contents) -> Result<Formats> {
    Ok(match contents {
        Contents::Text { text, html, rtf } => {
            // What old applications take the format `STRING` for.
            let latin_1: Option<Arc<[u8]>> = text
                .chars()
                .map(|character| u8::try_from(character).ok())
                .collect();
            let text: Arc<[u8]> = text.as_bytes().into();
            let mut formats: Formats = TEXT
                .into_iter()
                .filter_map(|format| {
                    let bytes = if format == LATIN_1 {
                        latin_1.clone()?
                    } else {
                        text.clone()
                    };
                    Some((format, bytes))
                })
                .collect();
            if let Some(html) = html {
                formats.push((HTML, html.as_bytes().into()));
            }
            if let Some(rtf) = rtf {
                formats.extend(RTF.map(|format| (format, rtf.clone())));
            }
            formats
        }
        Contents::Image { path, .. } => vec![(PNG, to_png(std::fs::read(path)?)?.into())],
        Contents::Files(files) => {
            let uris: Vec<String> = files.iter().map(|path| uri_from_file(path)).collect();
            let list: String = uris.iter().map(|uri| format!("{uri}\r\n")).collect();
            let copied = format!("copy\n{}", uris.join("\n"));
            vec![
                (FILES, list.into_bytes().into()),
                (COPIED_FILES, copied.into_bytes().into()),
            ]
        }
    })
}

fn decode_text(bytes: Vec<u8>, format: &str) -> String {
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) if format == LATIN_1 => {
            error.as_bytes().iter().copied().map(char::from).collect()
        }
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
    };
    text.trim_end_matches('\0').to_string()
}

/// The bytes of an image file as a PNG, which they may be already.
fn to_png(bytes: Vec<u8>) -> Result<Vec<u8>> {
    let reader = ImageReader::new(Cursor::new(&bytes)).with_guessed_format()?;
    if reader.format() == Some(ImageFormat::Png) {
        return Ok(bytes);
    }
    let mut png = Vec::new();
    // As RGBA, because PNG has no room for some of the colors of a TIFF.
    reader
        .decode()?
        .into_rgba8()
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)?;
    Ok(png)
}

/// The local files in a `text/uri-list`.
fn files_from_uris(list: &[u8]) -> Vec<PathBuf> {
    String::from_utf8_lossy(list)
        .lines()
        .filter_map(|uri| {
            let path = uri.trim_end_matches('\0').strip_prefix("file://")?;
            // The name of the computer may come first.
            let path = &path[path.find('/')?..];
            let path: Vec<u8> = percent_decode_str(path).collect();
            Some(PathBuf::from(OsString::from_vec(path)))
        })
        .collect()
}

/// Escapes what GLib does. Thumbnails are found by these exact URIs.
fn uri_from_file(path: &Path) -> String {
    const ESCAPED: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'!')
        .remove(b'$')
        .remove(b'&')
        .remove(b'\'')
        .remove(b'(')
        .remove(b')')
        .remove(b'*')
        .remove(b'+')
        .remove(b',')
        .remove(b'-')
        .remove(b'.')
        .remove(b'/')
        .remove(b':')
        .remove(b'=')
        .remove(b'@')
        .remove(b'_')
        .remove(b'~');
    format!(
        "file://{}",
        percent_encode(path.as_os_str().as_bytes(), ESCAPED)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_the_next_change() {
        let changes = Changes::default();
        assert!(!changes.wait_past(0, Duration::from_millis(20)));
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(30));
                changes.add();
            });
            assert!(changes.wait_past(0, Duration::from_secs(2)));
        });
        assert_eq!(changes.count(), 1);
    }

    #[test]
    fn files_survive_as_uris() {
        let path = PathBuf::from("/home/kirk/Bilder & mehr/日本 #1 (50%).png");
        let uri = uri_from_file(&path);
        assert_eq!(
            uri,
            "file:///home/kirk/Bilder%20&%20mehr/%E6%97%A5%E6%9C%AC%20%231%20(50%25).png"
        );
        let list = format!("# copied\r\n{uri}\r\nhttps://example.com\r\nfile://host/etc/hosts\r\n");
        assert_eq!(
            files_from_uris(list.as_bytes()),
            [path, "/etc/hosts".into()]
        );
    }

    #[test]
    fn text_is_decoded() {
        assert_eq!(decode_text("ü\0".into(), TEXT[0]), "ü");
        assert_eq!(decode_text(vec![0xfc], LATIN_1), "ü");
        assert_eq!(decode_text(vec![0xfc], TEXT[0]), "\u{fffd}");
    }

    #[test]
    fn images_become_pngs() {
        let mut bitmap = Vec::new();
        RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 255]))
            .write_to(&mut Cursor::new(&mut bitmap), ImageFormat::Bmp)
            .unwrap();
        let png = to_png(bitmap).unwrap();
        assert_eq!(image::guess_format(&png).unwrap(), ImageFormat::Png);
        assert_eq!(to_png(png.clone()).unwrap(), png);
    }
}
