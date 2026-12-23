use std::collections::HashMap;
use std::ffi::{OsString, c_void};
use std::io::Cursor;
use std::marker::PhantomData;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use image::codecs::bmp::BmpDecoder;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Rgba, RgbaImage};
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HGLOBAL, HWND, LPARAM, SIZE, WAIT_OBJECT_0,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    GetDIBits, GetObjectW, HBITMAP, MONITOR_DEFAULTTOPRIMARY, MonitorFromWindow,
};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GHND, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::System::Ole::{CF_DIB, CF_DIBV5, CF_HDROP, CF_UNICODETEXT};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetLastInputInfo, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS,
    KEYBDINPUT, KEYEVENTF_KEYUP, LASTINPUTINFO, MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput,
    VIRTUAL_KEY, VK_CONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_V,
};
use windows::Win32::UI::Shell::{
    DragQueryFileW, HDROP, ILFree, IShellItemImageFactory, SHCreateItemFromIDList,
    SHCreateItemFromParsingName, SHSimpleIDListFromPath, SIIGBF, SIIGBF_ICONONLY,
    SIIGBF_RESIZETOFIT, SIIGBF_THUMBNAILONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, EnumChildWindows, GWL_EXSTYLE, GetForegroundWindow,
    GetWindowLongPtrW, GetWindowThreadProcessId, HWND_TOPMOST, IsIconic, IsWindow, SW_RESTORE,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, Owned, PCWSTR, PWSTR, w};

use super::{FORMATTING_LIMIT, PasteError, Platform, Target};
use crate::classify::html_to_text;
use crate::store::{App, Contents, Copied};

const HTML: PCWSTR = w!("HTML Format");
const RTF: PCWSTR = w!("Rich Text Format");
const PNG: PCWSTR = w!("PNG");

/// Set by password managers and others whose content is not for keeping. The
/// first is Windows' own, the second what older clipboard managers agreed on.
const PRIVATE: [PCWSTR; 2] = [
    w!("ExcludeClipboardContentFromMonitorProcessing"),
    w!("Clipboard Viewer Ignore"),
];
/// Says the same when it is zero.
const FOR_HISTORY: PCWSTR = w!("CanIncludeInClipboardHistory");

/// Signalled to toggle the instance that is running in this session.
const TOGGLE_EVENT: PCWSTR = w!("Local\\com.magpie.clipboard");

#[derive(Default)]
pub struct Windows {
    /// The names of executables, so that not every copy reads them again.
    names: Mutex<HashMap<String, String>>,
    /// A sequence number that only came about because Magpie read the
    /// clipboard, and the one it stands for.
    rendered: Mutex<Option<(u32, u32)>>,
}

impl Windows {
    pub fn new() -> Result<Self> {
        Ok(Self::default())
    }

    /// The sequence number of the clipboard, not counting what reading does.
    fn sequence(&self) -> u32 {
        let current = unsafe { GetClipboardSequenceNumber() };
        match *self
            .rendered
            .lock()
            .expect("the clipboard lock is poisoned")
        {
            Some((number, original)) if number == current => original,
            _ => current,
        }
    }

    fn app(&self, pid: u32) -> Option<App> {
        let id = executable(pid)?;
        let mut names = self.names.lock().expect("the name cache is poisoned");
        let name = names.entry(id.clone()).or_insert_with(|| {
            let stem = || Some(Path::new(&id).file_stem()?.to_string_lossy().into_owned());
            file_description(&id)
                .or_else(stem)
                .unwrap_or_else(|| id.clone())
        });
        Some(App {
            name: name.clone().into(),
            id: id.into(),
        })
    }
}

/// Keeps the window above others and out of the taskbar. Call it while the
/// window is hidden, because the taskbar only looks at windows as they appear.
pub fn float(window: &gpui::Window) {
    let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else {
        return;
    };
    let raw_window_handle::RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let window = HWND(handle.hwnd.get() as *mut c_void);
    let result = unsafe {
        let style = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
        let style = (style & !WS_EX_APPWINDOW.0) | WS_EX_TOOLWINDOW.0;
        SetWindowLongPtrW(window, GWL_EXSTYLE, style as isize);
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED;
        SetWindowPos(window, Some(HWND_TOPMOST), 0, 0, 0, 0, flags)
    };
    if let Err(error) = result {
        log::warn!("cannot keep the window above others: {error}");
    }
}

impl Platform for Windows {
    fn change_token(&self) -> Option<i64> {
        // Zero while the clipboard is out of reach, as on the lock screen.
        Some(self.sequence())
            .filter(|number| *number != 0)
            .map(i64::from)
    }

    fn read(&self) -> Result<Option<Copied>> {
        let clipboard = Clipboard::open()?;
        let original = self.sequence();
        let copied = read(&clipboard);
        // Applications may put a format there only when somebody asks for it,
        // which counts as a change. Nobody else can make one until the
        // clipboard is closed.
        let number = unsafe { GetClipboardSequenceNumber() };
        if number != original {
            *self
                .rendered
                .lock()
                .expect("the clipboard lock is poisoned") = Some((number, original));
        }
        copied
    }

    fn write(&self, contents: &Contents) -> Result<()> {
        // Prepared first: others have to wait while the clipboard is open.
        let formats = formats(contents)?;
        let clipboard = Clipboard::open()?;
        unsafe { EmptyClipboard() }?;
        for (format, bytes) in formats {
            clipboard.set(format, &bytes)?;
        }
        Ok(())
    }

    fn frontmost(&self) -> Option<Target> {
        let window = unsafe { GetForegroundWindow() };
        if window.is_invalid() {
            return None;
        }
        let pid = app_process(window)?;
        (pid != std::process::id()).then(|| Target {
            app: self.app(pid),
            pid: Some(pid),
            window: Some(window.0 as u64),
        })
    }

    fn activate(&self, target: &Target) -> bool {
        let Some(window) = target.window else {
            return false;
        };
        let window = HWND(window as *mut c_void);
        if !unsafe { IsWindow(Some(window)) }.as_bool() {
            return false;
        }
        if unsafe { IsIconic(window) }.as_bool() {
            let _ = unsafe { ShowWindow(window, SW_RESTORE) };
        }
        // Allowed, because Magpie got the key or click that asks for this.
        unsafe { SetForegroundWindow(window) }.as_bool()
    }

    fn can_paste(&self, _: Option<&Target>) -> Result<(), PasteError> {
        Ok(())
    }

    fn paste(&self) -> Result<(), PasteError> {
        let mut inputs = vec![key(VK_CONTROL, false)];
        // What the user still holds down would make this another shortcut.
        // Released after Ctrl is down, as Alt or Win alone would open a menu.
        for modifier in [VK_LSHIFT, VK_RSHIFT, VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN] {
            if unsafe { GetAsyncKeyState(i32::from(modifier.0)) } < 0 {
                inputs.push(key(modifier, true));
            }
        }
        inputs.extend([key(VK_V, false), key(VK_V, true), key(VK_CONTROL, true)]);
        let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
        if sent as usize != inputs.len() {
            let error = std::io::Error::last_os_error();
            return Err(PasteError::Failed(anyhow!("cannot press Ctrl+V: {error}")));
        }
        Ok(())
    }

    fn app_icon(&self, id: &str, edge: u32) -> Option<RgbaImage> {
        shell_image(Path::new(id), edge, SIIGBF_ICONONLY)
    }

    fn file_image(&self, path: &Path, edge: u32) -> Option<RgbaImage> {
        shell_image(path, edge, SIIGBF_RESIZETOFIT)
    }

    fn idle_time(&self) -> Option<Duration> {
        let mut info = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        if !unsafe { GetLastInputInfo(&mut info) }.as_bool() {
            return None;
        }
        // Both start over after 49 days.
        let elapsed = unsafe { GetTickCount() }.wrapping_sub(info.dwTime);
        Some(Duration::from_millis(elapsed.into()))
    }

    fn active_display(&self) -> Option<u64> {
        let monitor = unsafe { MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY) };
        (!monitor.is_invalid()).then_some(monitor.0 as u64)
    }

    /// Reads HEIC, RAW and whatever else the user has a codec for.
    fn decode_image(&self, path: &Path, edge: u32) -> Option<RgbaImage> {
        if ImageFormat::from_path(path).is_ok_and(|format| format.reading_enabled()) {
            return None;
        }
        shell_image(path, edge, SIIGBF_THUMBNAILONLY)
    }
}

/// The open clipboard. Nobody else can use it for as long as this exists.
struct Clipboard {
    /// It has to be closed by the thread that opened it.
    _not_send: PhantomData<*const ()>,
}

impl Clipboard {
    fn open() -> Result<Self> {
        const ATTEMPTS: u32 = 10;
        let mut attempt = 1;
        while let Err(error) = unsafe { OpenClipboard(None) } {
            if attempt == ATTEMPTS {
                return Err(error).context("another application is using the clipboard");
            }
            attempt += 1;
            thread::sleep(Duration::from_millis(5));
        }
        Ok(Self {
            _not_send: PhantomData,
        })
    }

    fn has(&self, format: u32) -> bool {
        unsafe { IsClipboardFormatAvailable(format) }.is_ok()
    }

    fn get(&self, format: u32) -> Result<Vec<u8>> {
        let memory = HGLOBAL(unsafe { GetClipboardData(format) }?.0);
        let start = unsafe { GlobalLock(memory) }.cast::<u8>();
        ensure!(
            !start.is_null(),
            "the clipboard has no memory for this format"
        );
        let bytes = unsafe { std::slice::from_raw_parts(start, GlobalSize(memory)) }.to_vec();
        let _ = unsafe { GlobalUnlock(memory) };
        Ok(bytes)
    }

    /// The bytes of a format that is not worth failing for.
    fn formatting(&self, name: PCWSTR) -> Option<Vec<u8>> {
        let format = registered(name);
        self.has(format).then(|| self.get(format).ok()).flatten()
    }

    fn files(&self) -> Result<Vec<PathBuf>> {
        let files = HDROP(unsafe { GetClipboardData(CF_HDROP.0.into()) }?.0);
        let count = unsafe { DragQueryFileW(files, u32::MAX, None) };
        let path = |index| {
            let length = unsafe { DragQueryFileW(files, index, None) } as usize;
            let mut path = vec![0; length + 1];
            unsafe { DragQueryFileW(files, index, Some(&mut path)) };
            OsString::from_wide(&path[..length]).into()
        };
        Ok((0..count).map(path).collect())
    }

    fn set(&self, format: u32, bytes: &[u8]) -> Result<()> {
        let memory = unsafe { Owned::new(GlobalAlloc(GHND, bytes.len())?) };
        let start = unsafe { GlobalLock(*memory) }.cast::<u8>();
        ensure!(!start.is_null(), "there is no memory for the clipboard");
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), start, bytes.len()) };
        let _ = unsafe { GlobalUnlock(*memory) };
        unsafe { SetClipboardData(format, Some(HANDLE(memory.0))) }?;
        // It belongs to the clipboard now.
        std::mem::forget(memory);
        Ok(())
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        if let Err(error) = unsafe { CloseClipboard() } {
            log::warn!("cannot close the clipboard: {error}");
        }
    }
}

/// The number that stands for a named format in this session.
fn registered(name: PCWSTR) -> u32 {
    unsafe { RegisterClipboardFormatW(name) }
}

fn read(clipboard: &Clipboard) -> Result<Option<Copied>> {
    let is_private = PRIVATE.iter().any(|name| clipboard.has(registered(*name)))
        || clipboard
            .formatting(FOR_HISTORY)
            .is_some_and(|value| value.starts_with(&0_u32.to_ne_bytes()));
    if is_private {
        return Ok(None);
    }
    // Copied files may come with their names as text.
    if clipboard.has(CF_HDROP.0.into()) {
        let files = clipboard.files()?;
        if !files.is_empty() {
            return Ok(Some(Copied::Files(files)));
        }
    }
    let html = clipboard
        .formatting(HTML)
        .and_then(|bytes| html_document(&bytes))
        .filter(|html| html.len() <= FORMATTING_LIMIT);
    let rtf = clipboard
        .formatting(RTF)
        .map(without_padding)
        .filter(|rtf| !rtf.is_empty() && rtf.len() <= FORMATTING_LIMIT);
    if clipboard.has(CF_UNICODETEXT.0.into()) {
        let text = text_from_wide(&clipboard.get(CF_UNICODETEXT.0.into())?);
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
    if let Some(png) = clipboard.formatting(PNG)
        && image::guess_format(&png).is_ok_and(|format| format == ImageFormat::Png)
    {
        return Ok(Some(Copied::Image(png)));
    }
    for format in [CF_DIBV5, CF_DIB] {
        if clipboard.has(format.0.into()) {
            let image = image_from_dib(clipboard.get(format.0.into())?)?;
            return Ok(Some(Copied::Pixels(image)));
        }
    }
    Ok(None)
}

/// What to put on the clipboard for `contents`, best first.
fn formats(contents: &Contents) -> Result<Vec<(u32, Vec<u8>)>> {
    Ok(match contents {
        Contents::Text { text, html, rtf } => {
            let mut formats = vec![(CF_UNICODETEXT.0.into(), text_to_wide(text))];
            if let Some(html) = html {
                formats.push((registered(HTML), html_format(html).into_bytes()));
            }
            if let Some(rtf) = rtf {
                formats.push((registered(RTF), [rtf, &[0][..]].concat()));
            }
            formats
        }
        Contents::Image { path, .. } => {
            let bytes = std::fs::read(path)?;
            let reader = ImageReader::new(Cursor::new(&bytes)).with_guessed_format()?;
            let is_png = reader.format() == Some(ImageFormat::Png);
            let image = reader.decode()?.into_rgba8();
            // Windows makes CF_DIB and CF_BITMAP out of this one.
            let dib = dib_from_image(&image);
            let png = if is_png { bytes } else { png(&image)? };
            vec![(registered(PNG), png), (CF_DIBV5.0.into(), dib)]
        }
        Contents::Files(files) => vec![(CF_HDROP.0.into(), drop_files(files))],
    })
}

/// Without the zeros that end a text and fill up its memory.
fn without_padding(mut bytes: Vec<u8>) -> Vec<u8> {
    let end = bytes.iter().rposition(|byte| *byte != 0);
    bytes.truncate(end.map_or(0, |end| end + 1));
    bytes
}

fn text_from_wide(bytes: &[u8]) -> String {
    let units = bytes
        .as_chunks()
        .0
        .iter()
        .map(|unit| u16::from_ne_bytes(*unit));
    char::decode_utf16(units.take_while(|unit| *unit != 0))
        .map(|character| character.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

fn text_to_wide(text: &str) -> Vec<u8> {
    // The first zero ends the text.
    text.encode_utf16()
        .filter(|unit| *unit != 0)
        .chain([0])
        .flat_map(u16::to_ne_bytes)
        .collect()
}

const FRAGMENT_START: &str = "<!--StartFragment-->";
const FRAGMENT_END: &str = "<!--EndFragment-->";

/// The document in "HTML Format", which starts with a header that says where
/// the document and the copied fragment of it are.
fn html_document(bytes: &[u8]) -> Option<String> {
    const LONGEST_HEADER: usize = 1024;
    let header = String::from_utf8_lossy(&bytes[..bytes.len().min(LONGEST_HEADER)]);
    let offset = |name: &str| -> Option<usize> {
        let (_, rest) = header.split_once(name)?;
        rest.split(|character: char| !character.is_ascii_digit())
            .next()?
            .parse()
            .ok()
    };
    // The whole document has the styles that the fragment refers to. Its
    // offsets are -1 when there is only a fragment.
    let (start, end) = offset("StartHTML:")
        .zip(offset("EndHTML:"))
        .or_else(|| offset("StartFragment:").zip(offset("EndFragment:")))?;
    let html = bytes.get(start..end.min(bytes.len()))?;
    let html = String::from_utf8_lossy(html);
    let html = html.trim_end_matches('\0');
    (!html.is_empty()).then(|| html.to_string())
}

fn html_format(html: &str) -> String {
    let document = if html.contains(FRAGMENT_START) && html.contains(FRAGMENT_END) {
        html.to_string()
    } else {
        format!("<html>\r\n<body>\r\n{FRAGMENT_START}{html}{FRAGMENT_END}\r\n</body>\r\n</html>")
    };
    let header = |start: usize, end: usize, fragment_start: usize, fragment_end: usize| {
        format!(
            "Version:0.9\r\nStartHTML:{start:010}\r\nEndHTML:{end:010}\r\n\
             StartFragment:{fragment_start:010}\r\nEndFragment:{fragment_end:010}\r\n"
        )
    };
    let start = header(0, 0, 0, 0).len();
    let fragment_start = document.find(FRAGMENT_START).unwrap_or(0) + FRAGMENT_START.len();
    let fragment_end = document.rfind(FRAGMENT_END).unwrap_or(document.len());
    let header = header(
        start,
        start + document.len(),
        start + fragment_start,
        start + fragment_end,
    );
    header + &document
}

/// The paths as the shell wants them: a DROPFILES structure, and after it each
/// path with a zero at its end, and one more zero.
fn drop_files(files: &[PathBuf]) -> Vec<u8> {
    // Where the paths start, no drop point (three fields), and wide characters.
    const HEADER: [u32; 5] = [20, 0, 0, 0, 1];
    let paths = files
        .iter()
        .flat_map(|path| path.as_os_str().encode_wide().chain([0]))
        .chain([0]);
    HEADER
        .into_iter()
        .flat_map(u32::to_ne_bytes)
        .chain(paths.flat_map(u16::to_ne_bytes))
        .collect()
}

fn png(image: &RgbaImage) -> Result<Vec<u8>> {
    let mut png = Vec::new();
    image.write_to(&mut Cursor::new(&mut png), ImageFormat::Png)?;
    Ok(png)
}

/// The size of a BITMAPV5HEADER.
const DIB_HEADER: usize = 124;
/// Where it has the masks of the four channels.
const MASKS: usize = 40;
const LARGEST_IMAGE: u64 = 1 << 30;
const RED: u32 = 0x00ff_0000;
const GREEN: u32 = 0x0000_ff00;
const BLUE: u32 = 0x0000_00ff;
const ALPHA: u32 = 0xff00_0000;

fn image_from_dib(mut dib: Vec<u8>) -> Result<RgbaImage> {
    const BITFIELDS: u32 = 3;
    let field = |dib: &[u8], offset: usize| {
        let bytes = dib.get(offset..)?.first_chunk()?;
        Some(u32::from_le_bytes(*bytes))
    };
    if field(&dib, 0) == Some(DIB_HEADER as u32) && dib.len() > DIB_HEADER {
        // Chromium says that there are no channels to tell apart, which would
        // mean no transparency, but sets the mask for it.
        let has_hidden_alpha = field(&dib, 12).is_some_and(|field| field >> 16 == 32)
            && field(&dib, 16) == Some(0)
            && field(&dib, 52) == Some(ALPHA);
        if has_hidden_alpha {
            dib[16..20].copy_from_slice(&BITFIELDS.to_le_bytes());
            for (index, mask) in [RED, GREEN, BLUE].into_iter().enumerate() {
                dib[MASKS + index * 4..][..4].copy_from_slice(&mask.to_le_bytes());
            }
        }
        // Some repeat the masks after the header and some do not. The decoder
        // wants them there.
        let masks: [u8; 12] = std::array::from_fn(|index| dib[MASKS + index]);
        if field(&dib, 16) == Some(BITFIELDS) && !dib[DIB_HEADER..].starts_with(&masks) {
            dib.splice(DIB_HEADER..DIB_HEADER, masks);
        }
    }
    let decoder = BmpDecoder::new_without_file_header(Cursor::new(dib))?;
    // Some headers are wrong, and running out of memory ends the process.
    ensure!(
        decoder.total_bytes() <= LARGEST_IMAGE,
        "the image is too large"
    );
    let mut image = DynamicImage::from_decoder(decoder)?.into_rgba8();
    without_empty_alpha(&mut image);
    Ok(image)
}

/// Bitmaps without transparency often have zeros where it would be.
fn without_empty_alpha(image: &mut RgbaImage) {
    if image.pixels().all(|pixel| pixel.0[3] == 0) {
        for pixel in image.pixels_mut() {
            pixel.0[3] = 255;
        }
    }
}

/// A BITMAPV5HEADER and the pixels, the bottom row first. Like Chromium, it does
/// not claim to have masks but sets them, as applications do not agree on where
/// the pixels start when it claims to.
fn dib_from_image(image: &RgbaImage) -> Vec<u8> {
    const PLANES_AND_BITS: u32 = 1 | 32 << 16;
    const RGB: u32 = 0;
    const SRGB: u32 = u32::from_be_bytes(*b"sRGB");
    const INTENT_IMAGES: u32 = 4;
    let (width, height) = image.dimensions();
    let size = width * height * 4;
    let mut header = [0; DIB_HEADER / 4];
    header[..6].copy_from_slice(&[DIB_HEADER as u32, width, height, PLANES_AND_BITS, RGB, size]);
    header[MASKS / 4..][..5].copy_from_slice(&[RED, GREEN, BLUE, ALPHA, SRGB]);
    header[27] = INTENT_IMAGES;
    let mut dib = Vec::with_capacity(DIB_HEADER + size as usize);
    dib.extend(header.into_iter().flat_map(u32::to_le_bytes));
    for row in image.rows().rev() {
        dib.extend(row.flat_map(|Rgba([red, green, blue, alpha])| [*blue, *green, *red, *alpha]));
    }
    dib
}

fn key(key: VIRTUAL_KEY, up: bool) -> INPUT {
    let scan = unsafe { MapVirtualKeyW(key.0.into(), MAPVK_VK_TO_VSC) };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                wScan: scan as u16,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// The process a window belongs to. Applications from the store are framed by
/// ApplicationFrameHost.exe and only own a child of that window.
fn app_process(window: HWND) -> Option<u32> {
    struct Search {
        host: u32,
        found: Option<u32>,
    }

    unsafe extern "system" fn visit(child: HWND, search: LPARAM) -> BOOL {
        let search = unsafe { &mut *(search.0 as *mut Search) };
        search.found = window_process(child).filter(|pid| *pid != search.host);
        search.found.is_none().into()
    }

    let pid = window_process(window)?;
    let is_framed = executable(pid).is_some_and(|path| {
        let name = Path::new(&path).file_name();
        name.is_some_and(|name| name.eq_ignore_ascii_case("ApplicationFrameHost.exe"))
    });
    if !is_framed {
        return Some(pid);
    }
    let mut search = Search {
        host: pid,
        found: None,
    };
    let argument = LPARAM(&raw mut search as isize);
    let _ = unsafe { EnumChildWindows(Some(window), Some(visit), argument) };
    Some(search.found.unwrap_or(pid))
}

fn window_process(window: HWND) -> Option<u32> {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    (pid != 0).then_some(pid)
}

/// The path of the executable a process runs.
fn executable(pid: u32) -> Option<String> {
    let process =
        unsafe { Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?) };
    let mut path = [0; 1024];
    let mut length = path.len() as u32;
    let buffer = PWSTR(path.as_mut_ptr());
    unsafe { QueryFullProcessImageNameW(*process, PROCESS_NAME_WIN32, buffer, &mut length) }
        .ok()?;
    Some(String::from_utf16_lossy(&path[..length as usize]))
}

/// The description in an executable, which is the name that the Task Manager
/// shows for it.
fn file_description(executable: &str) -> Option<String> {
    let path = wide(Path::new(executable));
    let path = PCWSTR(path.as_ptr());
    let size = unsafe { GetFileVersionInfoSizeW(path, None) };
    if size == 0 {
        return None;
    }
    let mut info = vec![0_u8; size as usize];
    unsafe { GetFileVersionInfoW(path, None, size, info.as_mut_ptr().cast()) }.ok()?;

    // The length is in bytes for the table and in characters for a text.
    let query = |name: &str| -> Option<(*const u16, usize)> {
        let name = wide(Path::new(name));
        let mut value = std::ptr::null_mut();
        let mut length = 0;
        unsafe {
            VerQueryValueW(
                info.as_ptr().cast(),
                PCWSTR(name.as_ptr()),
                &mut value,
                &mut length,
            )
        }
        .as_bool()
        .then_some((value.cast_const().cast::<u16>(), length as usize))
        .filter(|(value, length)| !value.is_null() && *length > 0)
    };

    // The languages and code pages that there are descriptions for.
    let (table, bytes) = query("\\VarFileInfo\\Translation")?;
    let table = unsafe { std::slice::from_raw_parts(table, bytes / 2) };
    table
        .as_chunks()
        .0
        .iter()
        .find_map(|[language, code_page]| {
            let name = format!("\\StringFileInfo\\{language:04x}{code_page:04x}\\FileDescription");
            let (text, length) = query(&name)?;
            let text =
                String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, length) });
            let text = text.trim_end_matches('\0').trim();
            (!text.is_empty()).then(|| text.to_string())
        })
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

/// What Explorer shows for `path`, at most `edge` pixels wide and high.
fn shell_image(path: &Path, edge: u32, flags: SIIGBF) -> Option<RgbaImage> {
    // The shell wants COM set up in a way that the threads of a pool cannot be
    // left with, so this gets a thread of its own.
    let draw = || {
        if let Err(error) = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok() {
            log::warn!("cannot use the shell: {error}");
            return None;
        }
        let image = draw_shell_item(path, edge, flags);
        unsafe { CoUninitialize() };
        image
            .inspect_err(|error| log::debug!("the shell has no picture of a file: {error:#}"))
            .ok()
    };
    thread::scope(|scope| scope.spawn(draw).join().ok().flatten())
}

fn draw_shell_item(path: &Path, edge: u32, flags: SIIGBF) -> Result<RgbaImage> {
    let name = wide(path);
    let name = PCWSTR(name.as_ptr());
    let item: IShellItemImageFactory = if path.exists() {
        unsafe { SHCreateItemFromParsingName(name, None) }?
    } else {
        // Made from the name alone, a deleted file still has the icon of its
        // type.
        let list = unsafe { SHSimpleIDListFromPath(name) };
        ensure!(!list.is_null(), "the shell does not know this path");
        let item = unsafe { SHCreateItemFromIDList(list) };
        unsafe { ILFree(Some(list)) };
        item?
    };
    let side = i32::try_from(edge)?;
    let size = SIZE { cx: side, cy: side };
    let bitmap = unsafe { Owned::new(item.GetImage(size, flags)?) };
    let image = pixels(*bitmap)?;
    if image.width() <= edge && image.height() <= edge {
        return Ok(image);
    }
    Ok(DynamicImage::from(image).thumbnail(edge, edge).into_rgba8())
}

/// The pixels of a bitmap of the shell, whose colors are multiplied by their
/// alpha.
fn pixels(bitmap: HBITMAP) -> Result<RgbaImage> {
    let mut info = BITMAP::default();
    let size = size_of::<BITMAP>() as i32;
    let written = unsafe { GetObjectW(bitmap.into(), size, Some((&raw mut info).cast())) };
    ensure!(written != 0, "the shell returned no bitmap");
    let (width, height) = (info.bmWidth, info.bmHeight.abs());
    let mut image = RgbaImage::new(width.try_into()?, height.try_into()?);

    let mut format = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // Negative for the top row first.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let context = unsafe { CreateCompatibleDC(None) };
    let rows = unsafe {
        GetDIBits(
            context,
            bitmap,
            0,
            height as u32,
            Some(image.as_mut_ptr().cast()),
            &mut format,
            DIB_RGB_COLORS,
        )
    };
    let _ = unsafe { DeleteDC(context) };
    ensure!(rows == height, "the bitmap cannot be read");

    without_empty_alpha(&mut image);
    for Rgba([blue, green, red, alpha]) in image.pixels_mut() {
        std::mem::swap(blue, red);
        let alpha = u32::from(*alpha);
        if alpha != 0 && alpha != 255 {
            for channel in [blue, green, red] {
                *channel = (u32::from(*channel) * 255 / alpha).min(255) as u8;
            }
        }
    }
    Ok(image)
}

/// Asks the instance that is running to show or hide its window. Returns
/// whether there is one.
pub fn signal_running_instance() -> bool {
    let Ok(event) = (unsafe { OpenEventW(EVENT_MODIFY_STATE, false, TOGGLE_EVENT) }) else {
        return false;
    };
    let event = unsafe { Owned::new(event) };
    // The user started this process, so only this one may bring a window to the
    // front. It passes that on.
    if let Err(error) = unsafe { AllowSetForegroundWindow(ASFW_ANY) } {
        log::debug!("cannot let the running instance come to the front: {error}");
    }
    unsafe { SetEvent(*event) }
        .inspect_err(|error| log::error!("cannot reach the running instance: {error}"))
        .is_ok()
}

/// Calls `on_signal`, on a thread of its own, whenever another process calls
/// [`signal_running_instance`]. Fails when another instance listens already.
pub fn listen(on_signal: impl Fn() + Send + 'static) -> Result<()> {
    let event = unsafe { CreateEventW(None, false, false, TOGGLE_EVENT) }?;
    let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let event = unsafe { OwnedHandle::from_raw_handle(event.0) };
    if exists {
        bail!("another instance is running");
    }
    thread::Builder::new()
        .name("instance".into())
        .spawn(move || {
            let event = HANDLE(event.as_raw_handle());
            while unsafe { WaitForSingleObject(event, INFINITE) } == WAIT_OBJECT_0 {
                on_signal();
            }
            log::error!("no longer listening for other instances");
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_keeps_its_document() {
        let format = html_format("<b>grün</b>");
        let document = html_document(format.as_bytes()).unwrap();
        assert!(document.starts_with("<html>") && document.ends_with("</html>"));
        assert_eq!(html_format(&document), format);

        let offset =
            |name: &str| -> usize { format.split_once(name).unwrap().1[..10].parse().unwrap() };
        let fragment = &format[offset("StartFragment:")..offset("EndFragment:")];
        assert_eq!(fragment, "<b>grün</b>");
        assert_eq!(offset("EndHTML:"), format.len());
    }

    #[test]
    fn html_may_be_only_a_fragment() {
        let header = "Version:0.9\r\nStartHTML:-1\r\nEndHTML:-1\r\n\
                      StartFragment:00000100\r\nEndFragment:00000108\r\n";
        let format = format!("{header:100}<b>a</b>\0\0");
        assert_eq!(
            html_document(format.as_bytes()).as_deref(),
            Some("<b>a</b>")
        );
        assert_eq!(html_document(b"<b>no header</b>"), None);
    }

    #[test]
    fn text_ends_at_the_first_zero() {
        let mut wide = text_to_wide("a\0ü🐦");
        wide.extend([1, 0, 0]);
        assert_eq!(text_from_wide(&wide), "aü🐦");
    }

    #[test]
    fn bitmaps_keep_their_pixels() {
        let image = RgbaImage::from_fn(3, 2, |x, y| Rgba([x as u8 * 80, y as u8 * 200, 7, 90]));
        assert_eq!(image_from_dib(dib_from_image(&image)).unwrap(), image);
    }

    #[test]
    fn bitmaps_may_repeat_their_masks() {
        let image = RgbaImage::from_pixel(2, 2, Rgba([10, 20, 30, 40]));
        let mut dib = dib_from_image(&image);
        dib[16] = 3;
        assert_eq!(image_from_dib(dib.clone()).unwrap(), image);
        let masks = dib[MASKS..MASKS + 12].to_vec();
        dib.splice(DIB_HEADER..DIB_HEADER, masks);
        assert_eq!(image_from_dib(dib).unwrap(), image);
    }

    #[test]
    fn bitmaps_without_alpha_are_opaque() {
        let image = RgbaImage::from_pixel(2, 2, Rgba([10, 20, 30, 0]));
        let decoded = image_from_dib(dib_from_image(&image)).unwrap();
        assert_eq!(decoded.get_pixel(0, 0), &Rgba([10, 20, 30, 255]));
    }

    #[test]
    fn describes_a_system_executable() {
        let folder = std::env::var("WINDIR").unwrap();
        let name = file_description(&format!("{folder}\\System32\\notepad.exe"));
        assert!(name.is_some_and(|name| !name.is_empty()));
    }

    #[test]
    fn the_shell_draws_files_even_when_they_are_gone() {
        let folder = PathBuf::from(std::env::var("WINDIR").unwrap());
        for name in ["System32\\notepad.exe", "no-such-file.txt"] {
            let image = shell_image(&folder.join(name), 32, SIIGBF_RESIZETOFIT).unwrap();
            assert!(image.width() <= 32 && image.height() <= 32);
            assert!(image.pixels().any(|pixel| pixel.0[3] != 0));
        }
    }
}
