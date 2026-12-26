//! What to show for a copied file.

use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::Encoding;

use crate::platform::Platform;

pub enum Content {
    Missing,
    /// It is there, but Magpie may not read it.
    Locked,
    Folder {
        items: Vec<PathBuf>,
        /// How many there are, of which `items` may only be the first.
        count: usize,
    },
    Picture,
    /// The beginning of a text file, and the language it is in.
    Text(String, String),
    /// Something the system knows how to show.
    Other,
}

const LISTED: usize = 300;
const READ_LIMIT: u64 = 1024 * 1024;

const PICTURES: [&str; 8] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff"];
/// Only the system decodes these.
const SYSTEM_PICTURES: [&str; 6] = ["heic", "heif", "avif", "icns", "jxl", "ico"];
/// Text files that say more when the system lays them out.
const LAID_OUT: [&str; 6] = ["svg", "rtf", "html", "htm", "webloc", "ics"];

fn extension(path: &Path) -> String {
    path.extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// Reads as much of the file as the preview needs. Takes a while for files on
/// slow disks, so it runs in the background.
pub fn inspect(path: &Path, platform: &dyn Platform) -> Content {
    let is_locked = |error: &std::io::Error| error.kind() == ErrorKind::PermissionDenied;
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if is_locked(&error) => return Content::Locked,
        Err(_) => return Content::Missing,
    };
    // The files of other applications can be seen, but not opened.
    let opened = if metadata.is_dir() {
        std::fs::read_dir(path).map(drop)
    } else {
        std::fs::File::open(path).map(drop)
    };
    if opened.is_err_and(|error| is_locked(&error)) {
        return Content::Locked;
    }
    if metadata.is_dir() {
        if platform.is_package(path) {
            return Content::Other;
        }
        return folder(path);
    }
    let extension = extension(path);
    let system_shows = cfg!(target_os = "macos");
    if PICTURES.contains(&extension.as_str())
        || (system_shows && SYSTEM_PICTURES.contains(&extension.as_str()))
    {
        return Content::Picture;
    }
    if system_shows && LAID_OUT.contains(&extension.as_str()) {
        return Content::Other;
    }
    match text(path) {
        Some(text) => {
            let language = if extension.is_empty() {
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            } else {
                extension
            };
            Content::Text(text, language)
        }
        None => Content::Other,
    }
}

fn folder(path: &Path) -> Content {
    let mut items: Vec<PathBuf> = std::fs::read_dir(path)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    let is_hidden = |path: &PathBuf| {
        path.file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with('.'))
    };
    items.retain(|path| !is_hidden(path));
    items.sort_by_cached_key(|path| {
        (
            !path.is_dir(),
            path.file_name().unwrap_or_default().to_ascii_lowercase(),
        )
    });
    let count = items.len();
    items.truncate(LISTED);
    Content::Folder { items, count }
}

/// The beginning of the file if it is text.
fn text(path: &Path) -> Option<String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(READ_LIMIT)
        .read_to_end(&mut bytes)
        .ok()?;
    let is_cut = bytes.len() as u64 == READ_LIMIT;
    decode(bytes, is_cut)
}

/// Reads text in whatever encoding it seems to be in. The last character may
/// be incomplete if the text `is_cut`.
fn decode(bytes: Vec<u8>, is_cut: bool) -> Option<String> {
    let bytes = match String::from_utf8(bytes) {
        Ok(text) => return (!text.contains('\0')).then_some(text),
        Err(error) => {
            let valid = error.utf8_error().valid_up_to();
            let mut bytes = error.into_bytes();
            if is_cut && bytes.len() - valid <= 3 && !bytes.contains(&0) {
                bytes.truncate(valid);
                return String::from_utf8(bytes).ok();
            }
            bytes
        }
    };
    let encoding = match Encoding::for_bom(&bytes) {
        Some((encoding, _)) => encoding,
        // Text has no control characters but these.
        None if bytes
            .iter()
            .any(|byte| *byte < 0x20 && !b"\t\n\r\x0c\x1b".contains(byte)) =>
        {
            return None;
        }
        None => {
            let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
            detector.feed(&bytes, true);
            detector.guess(None, Utf8Detection::Deny)
        }
    };
    let (text, _) = encoding.decode_with_bom_removal(&bytes);
    let mut text = text.into_owned();
    if is_cut && text.ends_with('\u{fffd}') {
        text.pop();
    }
    (!text.contains(['\0', '\u{fffd}'])).then_some(text)
}

/// The path with the home folder shortened to `~`.
pub fn short_path(path: &Path) -> String {
    match dirs::home_dir().and_then(|home| path.strip_prefix(home).ok().map(Path::to_path_buf)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => path.display().to_string(),
    }
}

pub fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

pub fn shared(path: &Path) -> Arc<Path> {
    Arc::from(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Nothing;
    impl Platform for Nothing {
        fn change_token(&self) -> Option<i64> {
            None
        }
        fn read(&self) -> anyhow::Result<Option<crate::store::Copied>> {
            Ok(None)
        }
        fn write(&self, _: &crate::store::Contents) -> anyhow::Result<()> {
            Ok(())
        }
        fn frontmost(&self) -> Option<crate::platform::Target> {
            None
        }
        fn activate(&self, _: &crate::platform::Target) -> bool {
            false
        }
        fn can_paste(
            &self,
            _: Option<&crate::platform::Target>,
        ) -> Result<(), crate::platform::PasteError> {
            Ok(())
        }
        fn paste(&self) -> Result<(), crate::platform::PasteError> {
            Ok(())
        }
        fn app_icon(&self, _: &str, _: u32) -> Option<image::RgbaImage> {
            None
        }
        fn file_image(&self, _: &Path, _: u32) -> Option<image::RgbaImage> {
            None
        }
    }

    #[test]
    fn files_are_told_apart_by_what_is_in_them() {
        let folder = std::env::temp_dir().join(format!("magpie-files-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        std::fs::write(folder.join("main.rs"), "fn main() {}").unwrap();
        std::fs::write(folder.join("data"), [0u8, 159, 146, 150]).unwrap();
        std::fs::write(folder.join(".hidden"), "").unwrap();
        let inspect = |name: &str| inspect(&folder.join(name), &Nothing);
        assert!(
            matches!(inspect("main.rs"), Content::Text(text, language) if text == "fn main() {}" && language == "rs")
        );
        assert!(matches!(inspect("data"), Content::Other));
        assert!(matches!(inspect("gone"), Content::Missing));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let locked = folder.join("locked.jpg");
            std::fs::write(&locked, "").unwrap();
            std::fs::set_permissions(&locked, PermissionsExt::from_mode(0o0)).unwrap();
            // The administrator may read everything.
            if std::fs::File::open(&locked).is_err() {
                assert!(matches!(inspect("locked.jpg"), Content::Locked));
            }
            std::fs::remove_file(locked).unwrap();
        }
        let Content::Folder { items, count } = inspect("") else {
            panic!("a folder")
        };
        assert_eq!(count, 3);
        assert!(items[0].ends_with("sub"), "folders come first");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn text_is_read_in_any_encoding() {
        let text = "剪贴板里的中文内容，换行\n再来一行 abc\n";
        for encoding in [encoding_rs::GBK, encoding_rs::BIG5] {
            let sample = if encoding == encoding_rs::BIG5 {
                "剪貼簿裡的中文內容，換行\n再來一行 abc\n"
            } else {
                text
            };
            let bytes = encoding.encode(sample).0.into_owned();
            assert_eq!(decode(bytes, false).as_deref(), Some(sample));
        }
        let utf16 = [0xff, 0xfe]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(decode(utf16, false).as_deref(), Some(text));
        let mut cut = text.as_bytes()[..4].to_vec();
        assert_eq!(decode(cut.clone(), true).as_deref(), Some("剪"));
        cut.push(0);
        assert_eq!(decode(cut, true), None);
        assert_eq!(decode(vec![0x89, b'P', 1, 2, 0xff], false), None);
    }
}
