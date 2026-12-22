//! What the files of a desktop say, as laid down by freedesktop.org: which
//! applications there are, what the type of a file is, the icons of both, and
//! the thumbnails that file managers have made.

use std::collections::{HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use image::{DynamicImage, ImageReader, RgbaImage};
use md5::{Digest, Md5};
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg;

use super::{APP_ID, portal, uri_from_file};
use crate::store::App;

/// The groups of a desktop entry or a theme, each with its keys and values.
type Groups<'a> = HashMap<&'a str, HashMap<&'a str, &'a str>>;

fn groups(contents: &str) -> Groups<'_> {
    let mut groups = Groups::new();
    let mut current = "";
    for line in contents.lines().map(str::trim) {
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            current = name;
        } else if !line.starts_with('#')
            && let Some((key, value)) = line.split_once('=')
        {
            groups
                .entry(current)
                .or_default()
                .insert(key.trim_end(), value.trim_start());
        }
    }
    groups
}

/// Where applications, icons and types are, the user's own first.
fn data_folders() -> Vec<PathBuf> {
    let system = std::env::var_os("XDG_DATA_DIRS")
        .filter(|folders| !folders.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    dirs::data_dir()
        .into_iter()
        .chain(std::env::split_paths(&system))
        .collect()
}

// Applications.

/// The desktop entry of an application.
#[derive(Debug, PartialEq)]
struct Entry {
    id: String,
    name: String,
    class: Option<String>,
    /// The name of the file it starts.
    executable: Option<String>,
    icon: Option<String>,
}

impl Entry {
    fn read(id: String, path: &Path) -> Option<Self> {
        let contents = std::fs::read_to_string(path).ok()?;
        Self::parse(id, &contents, &languages())
    }

    fn parse(id: String, contents: &str, languages: &[String]) -> Option<Self> {
        let groups = groups(contents);
        let entry = groups.get("Desktop Entry")?;
        let get = |key: &str| entry.get(key).copied().filter(|value| !value.is_empty());
        if get("Hidden") == Some("true") {
            return None;
        }
        let name = languages
            .iter()
            .find_map(|language| get(&format!("Name[{language}]")))
            .or_else(|| get("Name"))?;
        let executable = get("Exec").and_then(|command| {
            let path = match command.strip_prefix('"') {
                Some(quoted) => quoted.split('"').next()?,
                None => command.split_whitespace().next()?,
            };
            Some(Path::new(path).file_name()?.to_string_lossy().into_owned())
        });
        Some(Self {
            id,
            name: name.into(),
            class: get("StartupWMClass").map(Into::into),
            executable,
            icon: get("Icon").map(Into::into),
        })
    }

    /// Whether the entry is named after `class`, as in "org.gnome.Nautilus" or
    /// at least "Nautilus".
    fn is_named(&self, class: &str) -> bool {
        let name = self.id.trim_end_matches(".desktop");
        let last = name.rsplit('.').next().unwrap_or(name);
        name.eq_ignore_ascii_case(class) || last.eq_ignore_ascii_case(class)
    }
}

/// The user's languages as they are written in desktop entries, best first.
fn languages() -> Vec<String> {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|locale| !locale.is_empty())
        .unwrap_or_default();
    let locale = locale.split(['.', '@']).next().unwrap_or_default();
    let language = locale.split('_').next().unwrap_or_default();
    vec![locale.into(), language.into()]
}

fn entries() -> Vec<Entry> {
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    for folder in data_folders() {
        for (id, path) in entry_files(&folder.join("applications")) {
            // The user's own replace those of the system.
            if seen.insert(id.clone()) {
                entries.extend(Entry::read(id, &path));
            }
        }
    }
    entries
}

/// The desktop entries in a folder by their ids, in which a dash stands for
/// each folder further down.
fn entry_files(folder: &Path) -> Vec<(String, PathBuf)> {
    let Ok(files) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for file in files.flatten() {
        let path = file.path();
        let name = file.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            let below = entry_files(&path).into_iter();
            entries.extend(below.map(|(id, path)| (format!("{name}-{id}"), path)));
        } else if name.ends_with(".desktop") {
            entries.push((name, path));
        }
    }
    entries
}

/// The application behind a window. `class` is what X11 calls the class and
/// Wayland the application's id; `executable` is the path of its process.
pub fn app(class: Option<&str>, executable: Option<&str>) -> Option<App> {
    let file_name = executable
        .and_then(|path| Path::new(path).file_name())
        .map(|name| name.to_string_lossy().into_owned());
    if let Some(entry) = find_entry(entries(), class, file_name.as_deref()) {
        return Some(App {
            id: entry.id.into(),
            name: entry.name.into(),
        });
    }
    Some(App {
        id: executable.or(class)?.to_string().into(),
        name: class.map(Into::into).or(file_name)?.into(),
    })
}

fn find_entry(entries: Vec<Entry>, class: Option<&str>, file_name: Option<&str>) -> Option<Entry> {
    // An exact name is certain, everything below it a guess.
    let ranks: [&dyn Fn(&Entry) -> bool; 4] = [
        &|entry| class.is_some_and(|class| entry.id.strip_suffix(".desktop") == Some(class)),
        &|entry| {
            let declared = entry.class.as_deref().zip(class);
            declared.is_some_and(|(declared, class)| declared.eq_ignore_ascii_case(class))
        },
        &|entry| class.is_some_and(|class| entry.is_named(class)),
        &|entry| file_name.is_some() && entry.executable.as_deref() == file_name,
    ];
    let best = ranks
        .iter()
        .find_map(|matches| entries.iter().position(matches))?;
    entries.into_iter().nth(best)
}

/// The command that shows or hides the window of the running instance, for a
/// shortcut in the settings of the desktop.
pub fn toggle_command() -> String {
    let path = std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
        .map_or_else(|| "magpie".into(), |path| path.display().to_string());
    let is_plain = |character: char| character.is_alphanumeric() || "/._-+".contains(character);
    if path.chars().all(is_plain) {
        format!("{path} --toggle")
    } else {
        format!("\"{path}\" --toggle")
    }
}

/// Writes the desktop entry that portals know Magpie by, unless it was installed
/// with one. This one only names Magpie, and does not show up in menus.
pub fn ensure_identity_entry() {
    let file = format!("applications/{APP_ID}.desktop");
    let mut folders = data_folders().into_iter().map(|folder| folder.join(&file));
    let Some(path) = folders.next() else {
        return;
    };
    // An AppImage brings folders of its own, but only for itself.
    let is_app_image = std::env::var_os("APPIMAGE").is_some();
    if !is_app_image && folders.any(|installed| installed.exists()) {
        return;
    }
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=Magpie\nExec={}\nIcon=magpie\nNoDisplay=true\n",
        toggle_command()
    );
    if std::fs::read_to_string(&path).is_ok_and(|current| current == entry) {
        return;
    }
    let folder = path.parent().unwrap_or(&path);
    let written = std::fs::create_dir_all(folder).and_then(|()| std::fs::write(&path, entry));
    if let Err(error) = written {
        log::warn!("cannot write {}: {error}", path.display());
    }
}

pub fn app_icon(id: &str, edge: u32) -> Option<RgbaImage> {
    let icon = entries().into_iter().find(|entry| entry.id == id)?.icon?;
    if icon.starts_with('/') {
        return load(Path::new(&icon), edge);
    }
    // The name of an icon has no extension, but some entries give one.
    let name = icon.trim_end_matches(".png").trim_end_matches(".svg");
    themed_icon(&[name.into()], edge)
}

// Files.

/// The thumbnail that a file manager made of the file, unless the file has
/// changed since.
pub fn thumbnail(path: &Path, edge: u32) -> Option<RgbaImage> {
    const SIZES: [(&str, u32); 4] = [
        ("normal", 128),
        ("large", 256),
        ("x-large", 512),
        ("xx-large", 1024),
    ];
    let changed = std::fs::metadata(path).ok()?.modified().ok()?;
    let digest = Md5::digest(uri_from_file(path));
    let name: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    let folder = dirs::cache_dir()?.join("thumbnails");
    // The smallest that is large enough, or else the largest.
    let (small, large): (Vec<_>, Vec<_>) = SIZES.iter().partition(|(_, size)| *size < edge);
    large
        .into_iter()
        .chain(small.into_iter().rev())
        .map(|(size, _)| folder.join(size).join(format!("{name}.png")))
        .find(|thumbnail| {
            let made = std::fs::metadata(thumbnail).and_then(|metadata| metadata.modified());
            made.is_ok_and(|made| made >= changed)
        })
        .and_then(|thumbnail| load(&thumbnail, edge))
}

/// The icon for the type of a file, which may be gone.
pub fn file_icon(path: &Path, edge: u32) -> Option<RgbaImage> {
    themed_icon(&type_icons(path), edge)
}

/// The names of the icons that fit a file, best first.
fn type_icons(path: &Path) -> Vec<String> {
    let metadata = std::fs::metadata(path).ok();
    if metadata.as_ref().is_some_and(std::fs::Metadata::is_dir) {
        return vec!["folder".into(), "inode-directory".into()];
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let folders = data_folders();
    let Some(kind) = mime_type(&name, &folders) else {
        let is_program =
            metadata.is_some_and(|metadata| metadata.permissions().mode() & 0o111 != 0);
        let icon = if is_program {
            "application-x-executable"
        } else {
            "unknown"
        };
        return vec![icon.into(), "text-x-generic".into()];
    };
    let listed = |list: &str| {
        folders.iter().find_map(|folder| {
            let list = std::fs::read_to_string(folder.join("mime").join(list)).ok()?;
            let mut icons = list.lines().filter_map(|line| line.split_once(':'));
            icons
                .find(|(other, _)| *other == kind)
                .map(|(_, icon)| icon.to_string())
        })
    };
    let category = kind.split('/').next().unwrap_or_default();
    [
        listed("icons"),
        Some(kind.replace('/', "-")),
        listed("generic-icons"),
        Some(format!("{category}-x-generic")),
        Some("text-x-generic".into()),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The type of a file, going by its name alone.
fn mime_type(name: &str, folders: &[PathBuf]) -> Option<String> {
    let lowercase = name.to_lowercase();
    let mut best = None;
    for folder in folders {
        let Ok(globs) = std::fs::read_to_string(folder.join("mime/globs2")) else {
            continue;
        };
        // Like "50:text/x-c++src:*.C:cs", where "cs" is for case-sensitive.
        for line in globs.lines().filter(|line| !line.starts_with('#')) {
            let mut fields = line.split(':');
            let (Some(weight), Some(kind), Some(glob)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            let is_exact = fields
                .next()
                .is_some_and(|flags| flags.split(',').any(|flag| flag == "cs"));
            let (name, glob) = if is_exact {
                (name, glob.to_string())
            } else {
                (lowercase.as_str(), glob.to_lowercase())
            };
            let is_match = match glob.strip_prefix('*') {
                Some(end) => name.ends_with(end),
                None => name == glob,
            };
            let rank = (weight.parse::<u32>().unwrap_or(0), glob.len(), is_exact);
            if is_match && best.as_ref().is_none_or(|(other, _)| rank > *other) {
                best = Some((rank, kind.to_string()));
            }
        }
    }
    best.map(|(_, kind)| kind)
}

// Icons.

/// A folder of a theme, and for which edges in pixels its icons are made.
#[derive(Debug, PartialEq)]
struct IconFolder {
    path: String,
    smallest: u32,
    largest: u32,
}

impl IconFolder {
    /// How far off its icons are from `edge`, first of all whether they would
    /// have to be enlarged.
    fn distance(&self, edge: u32) -> (bool, u32) {
        if edge > self.largest {
            (true, edge - self.largest)
        } else {
            (false, self.smallest.saturating_sub(edge))
        }
    }
}

struct Theme {
    /// A theme can be spread over several places.
    roots: Vec<PathBuf>,
    folders: Vec<IconFolder>,
}

impl Theme {
    fn find(&self, name: &str, edge: u32) -> Option<PathBuf> {
        let mut folders: Vec<&IconFolder> = self.folders.iter().collect();
        folders.sort_by_key(|folder| folder.distance(edge));
        folders.into_iter().find_map(|folder| {
            self.roots
                .iter()
                .find_map(|root| existing_icon(&root.join(&folder.path), name))
        })
    }
}

fn existing_icon(folder: &Path, name: &str) -> Option<PathBuf> {
    ["svg", "png"]
        .into_iter()
        .map(|extension| folder.join(format!("{name}.{extension}")))
        .find(|path| path.exists())
}

fn icon_folders(index: &Groups) -> Vec<IconFolder> {
    let list = |key: &str| {
        let folders = index.get("Icon Theme").and_then(|theme| theme.get(key));
        folders.copied().unwrap_or_default().split(',')
    };
    list("Directories")
        .chain(list("ScaledDirectories"))
        .filter_map(|path| {
            let folder = index.get(path.trim())?;
            let number = |key: &str| folder.get(key)?.parse::<u32>().ok();
            let size = number("Size")?;
            let (smallest, largest) = match folder.get("Type").copied() {
                Some("Fixed") => (size, size),
                Some("Scalable") => (
                    number("MinSize").unwrap_or(size),
                    number("MaxSize").unwrap_or(size),
                ),
                _ => {
                    let threshold = number("Threshold").unwrap_or(2);
                    (size.saturating_sub(threshold), size + threshold)
                }
            };
            let scale = number("Scale").unwrap_or(1);
            Some(IconFolder {
                path: path.trim().into(),
                smallest: smallest * scale,
                largest: largest * scale,
            })
        })
        .collect()
}

/// Adds the theme and those it builds on, in the order they are searched.
fn add_theme(name: &str, places: &[PathBuf], seen: &mut HashSet<String>, themes: &mut Vec<Theme>) {
    if !seen.insert(name.into()) {
        return;
    }
    let roots: Vec<PathBuf> = places
        .iter()
        .map(|place| place.join(name))
        .filter(|root| root.is_dir())
        .collect();
    let index = roots
        .iter()
        .find_map(|root| std::fs::read_to_string(root.join("index.theme")).ok());
    let Some(index) = index else {
        return;
    };
    let index = groups(&index);
    themes.push(Theme {
        folders: icon_folders(&index),
        roots,
    });
    let parents = index
        .get("Icon Theme")
        .and_then(|theme| theme.get("Inherits"));
    // The last resort of every theme comes after all others.
    for parent in parents.into_iter().flat_map(|parents| parents.split(',')) {
        if parent.trim() != LAST_THEME {
            add_theme(parent.trim(), places, seen, themes);
        }
    }
}

const LAST_THEME: &str = "hicolor";

fn icon_places() -> Vec<PathBuf> {
    let own = dirs::home_dir().map(|home| home.join(".icons"));
    let shared = data_folders()
        .into_iter()
        .map(|folder| folder.join("icons"));
    own.into_iter().chain(shared).collect()
}

/// The themes to search for icons: the chosen one, and those that desktops
/// come with in case it lacks something.
fn themes() -> &'static [Theme] {
    static THEMES: OnceLock<Vec<Theme>> = OnceLock::new();
    THEMES.get_or_init(|| {
        let places = icon_places();
        let mut seen = HashSet::new();
        let mut themes = Vec::new();
        let chosen = chosen_theme();
        for name in chosen
            .as_deref()
            .into_iter()
            .chain(["Adwaita", "breeze", LAST_THEME])
        {
            add_theme(name, &places, &mut seen, &mut themes);
        }
        themes
    })
}

fn chosen_theme() -> Option<String> {
    let from_gtk = || {
        ["gtk-4.0", "gtk-3.0"].into_iter().find_map(|version| {
            let path = dirs::config_dir()?.join(version).join("settings.ini");
            let settings = std::fs::read_to_string(path).ok()?;
            let theme = *groups(&settings)
                .get("Settings")?
                .get("gtk-icon-theme-name")?;
            Some(theme.to_string())
        })
    };
    portal::setting(&[
        ("org.kde.kdeglobals.Icons", "Theme"),
        ("org.gnome.desktop.interface", "icon-theme"),
    ])
    .or_else(from_gtk)
}

/// The first of these icons that there is, where a better theme counts for
/// more than a better name.
fn themed_icon(names: &[String], edge: u32) -> Option<RgbaImage> {
    let in_theme = themes()
        .iter()
        .find_map(|theme| names.iter().find_map(|name| theme.find(name, edge)));
    let path = in_theme.or_else(|| {
        let mut folders = data_folders()
            .into_iter()
            .map(|folder| folder.join("pixmaps"));
        folders.find_map(|folder| names.iter().find_map(|name| existing_icon(&folder, name)))
    })?;
    load(&path, edge)
}

/// Reads an image to be at most `edge` pixels wide and high.
fn load(path: &Path, edge: u32) -> Option<RgbaImage> {
    if path.extension().is_some_and(|extension| extension == "svg") {
        return draw_svg(&std::fs::read(path).ok()?, edge);
    }
    let image = ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    Some(fit(image, edge))
}

fn fit(image: DynamicImage, edge: u32) -> RgbaImage {
    if image.width() <= edge && image.height() <= edge {
        return image.into_rgba8();
    }
    image.thumbnail(edge, edge).into_rgba8()
}

fn draw_svg(svg: &[u8], edge: u32) -> Option<RgbaImage> {
    let tree = usvg::Tree::from_data(svg, &usvg::Options::default()).ok()?;
    let size = tree.size();
    let scale = edge as f32 / size.width().max(size.height());
    let scaled = |length: f32| ((length * scale).round() as u32).clamp(1, edge);
    let mut pixmap = Pixmap::new(scaled(size.width()), scaled(size.height()))?;
    resvg::render(
        &tree,
        Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let mut image = RgbaImage::new(pixmap.width(), pixmap.height());
    for (pixel, drawn) in image.pixels_mut().zip(pixmap.pixels()) {
        let color = drawn.demultiply();
        pixel.0 = [color.red(), color.green(), color.blue(), color.alpha()];
    }
    Some(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="8">
        <rect width="16" height="8" fill="#ff0000" fill-opacity="0.5"/></svg>"##;

    fn entry(id: &str, contents: &str) -> Entry {
        let contents = format!("[Desktop Entry]\nName={id}\n{contents}");
        Entry::parse(format!("{id}.desktop"), &contents, &[]).unwrap()
    }

    /// An empty folder that is deleted again.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("magpie-{name}-{}", std::process::id());
            let path = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&path);
            Self(path)
        }

        fn write(&self, path: &str, contents: impl AsRef<[u8]>) {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn entries_are_read() {
        let contents = "# comment\n[Desktop Entry]\nName=Files\nName[zh_CN]=文件\n\
            Exec=\"/opt/my files/nautilus\" --new-window %U\nIcon=org.gnome.Nautilus\n\
            [Desktop Action new]\nName=New\n";
        let read = |languages: &[&str]| {
            let languages: Vec<String> = languages.iter().map(|name| name.to_string()).collect();
            Entry::parse("a.desktop".into(), contents, &languages).unwrap()
        };
        assert_eq!(read(&["zh_CN", "zh"]).name, "文件");
        let entry = read(&["de_DE", "de"]);
        assert_eq!(entry.name, "Files");
        assert_eq!(entry.executable.as_deref(), Some("nautilus"));
        assert_eq!(entry.icon.as_deref(), Some("org.gnome.Nautilus"));
        let hidden = "[Desktop Entry]\nName=A\nHidden=true\n";
        assert_eq!(Entry::parse("a.desktop".into(), hidden, &[]), None);
    }

    #[test]
    fn windows_find_their_entries() {
        let find = |class, file_name| {
            let entries = vec![
                entry("browser", "Exec=/usr/bin/firefox %u"),
                entry("org.gnome.Nautilus", "Exec=nautilus"),
                entry("code", "StartupWMClass=Code - OSS"),
                entry("firefox", "Exec=firefox"),
            ];
            Some(find_entry(entries, class, file_name)?.name)
        };
        assert_eq!(
            find(Some("firefox"), Some("firefox")).as_deref(),
            Some("firefox")
        );
        assert_eq!(
            find(Some("nautilus"), None).as_deref(),
            Some("org.gnome.Nautilus")
        );
        assert_eq!(find(Some("code - oss"), None).as_deref(), Some("code"));
        assert_eq!(
            find(Some("Navigator"), Some("firefox")).as_deref(),
            Some("browser")
        );
        assert_eq!(find(Some("other"), None), None);
        assert_eq!(find(None, None), None);
    }

    #[test]
    fn types_go_by_the_name() {
        let folder = Folder::new("mime");
        folder.write(
            "mime/globs2",
            "# comment\n50:text/x-csrc:*.c\n50:text/x-c++src:*.C:cs\n50:application/gzip:*.gz\n\
             50:application/x-compressed-tar:*.tar.gz\n10:text/x-readme:readme*\n\
             50:text/x-makefile:makefile\n",
        );
        let kind = |name| mime_type(name, std::slice::from_ref(&folder.0));
        assert_eq!(kind("a.c").as_deref(), Some("text/x-csrc"));
        assert_eq!(
            kind("A.TAR.GZ").as_deref(),
            Some("application/x-compressed-tar")
        );
        assert_eq!(kind("a.C").as_deref(), Some("text/x-c++src"));
        assert_eq!(kind("Makefile").as_deref(), Some("text/x-makefile"));
        assert_eq!(kind("a.unknown"), None);
    }

    #[test]
    fn themes_have_the_nearest_icon() {
        let folder = Folder::new("icons");
        folder.write(
            "Child/index.theme",
            "[Icon Theme]\nInherits=Parent,hicolor\nDirectories=16,48,scalable\n\
             [16]\nSize=16\nType=Fixed\n[48]\nSize=48\n\
             [scalable]\nSize=64\nMinSize=56\nMaxSize=512\nType=Scalable\n",
        );
        folder.write(
            "Parent/index.theme",
            "[Icon Theme]\nDirectories=32\n[32]\nSize=32\n",
        );
        folder.write("Child/16/a.png", "");
        folder.write("Child/48/a.png", "");
        folder.write("Child/scalable/a.svg", "");
        folder.write("Parent/32/b.png", "");
        let mut themes = Vec::new();
        let places = std::slice::from_ref(&folder.0);
        add_theme("Child", places, &mut HashSet::new(), &mut themes);
        assert_eq!(themes.len(), 2);
        let find = |theme: usize, name, edge| {
            let path = themes[theme].find(name, edge)?;
            Some(
                path.strip_prefix(&folder.0)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_string(),
            )
        };
        assert_eq!(find(0, "a", 16).as_deref(), Some("Child/16/a.png"));
        assert_eq!(find(0, "a", 24).as_deref(), Some("Child/48/a.png"));
        assert_eq!(find(0, "a", 256).as_deref(), Some("Child/scalable/a.svg"));
        assert_eq!(find(0, "b", 32), None);
        assert_eq!(find(1, "b", 256).as_deref(), Some("Parent/32/b.png"));
    }

    #[test]
    fn vector_icons_are_drawn() {
        let image = draw_svg(SVG.as_bytes(), 64).unwrap();
        assert_eq!(image.dimensions(), (64, 32));
        assert_eq!(image.get_pixel(30, 10).0, [255, 0, 0, 128]);
    }
}
