//! New versions: finding, fetching and installing them.
//!
//! Every release comes with a list of its packages. It is signed with the key
//! of the certificate that the macOS app is signed with, so Magpie installs
//! nothing that was changed on the way. A package that was fetched waits in a
//! folder until Magpie starts the next time, or until the user asks for it.

#[cfg(not(target_os = "macos"))]
mod fetch;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(not(target_os = "macos"))]
use fetch::fetch;
#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos::{self as system, fetch};
#[cfg(target_os = "windows")]
use windows as system;

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result, ensure};
use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use futures::StreamExt;
use futures::channel::mpsc;
use gpui::{App, AppContext, AsyncApp, SharedString, Task};
use rsa::PublicKey;
use rsa::pkcs1v15::{Signature, VerifyingKey};
use rsa::pkcs8::DecodePublicKey;
use rsa::signature::Verifier;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::app::{self, magpie};
use crate::settings::Settings;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Where releases are. Builds that try out updates have their own place and key.
const RELEASES: &str = match option_env!("MAGPIE_RELEASES") {
    Some(address) => address,
    None => concat!(env!("CARGO_PKG_REPOSITORY"), "/releases"),
};
const KEY: &str = match option_env!("MAGPIE_UPDATE_KEY") {
    Some(key) => key,
    None => include_str!("../../assets/update-key.pem"),
};
const LIST: &str = "magpie.update";
/// Larger than any list will ever be.
const LIST_SIZE: u64 = 64 * 1024;

/// Starting along with the system is slow enough already, and the network may
/// not be there yet.
const FIRST_CHECK: Duration = Duration::from_secs(30);
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// How often to see whether it is time. Timers stand still while a computer
/// sleeps, and a check that failed is due again.
const LOOK_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// Waits for the process `$0` to quit and then runs the rest. It gives up after
/// ten seconds, as whoever started Magpie may not have noticed that it is gone.
#[cfg(unix)]
const AFTER_QUITTING: &str = r#"n=0
while [ $n -lt 100 ] && kill -0 "$0" 2>/dev/null; do sleep 0.1; n=$((n + 1)); done
exec "$@""#;

#[derive(Clone, PartialEq, Debug, Default)]
pub enum State {
    #[default]
    Unknown,
    Checking,
    /// There is nothing newer.
    Current,
    /// The check did not work.
    Failed,
    Downloading {
        version: SharedString,
        percent: u8,
    },
    /// Magpie only has to start again.
    Ready(SharedString),
    Installing(SharedString),
    /// The user has to install it: a package manager is in charge, or Magpie
    /// has tried and could not.
    Available {
        version: SharedString,
        failed: bool,
    },
}

impl State {
    /// The version the user can have now, and whether Magpie installs it.
    pub fn offer(&self) -> Option<(&SharedString, bool)> {
        match self {
            Self::Ready(version) => Some((version, true)),
            Self::Available { version, .. } => Some((version, false)),
            _ => None,
        }
    }

    fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Checking | Self::Downloading { .. } | Self::Installing(_)
        )
    }
}

/// What the signed list of a release says.
#[derive(Deserialize, Debug)]
struct Release {
    version: String,
    packages: Vec<Package>,
}

#[derive(Deserialize, Debug)]
struct Package {
    name: String,
    size: u64,
    sha256: String,
}

/// A package in the folder, kept in a file next to it.
#[derive(Serialize, Deserialize, Debug)]
struct Waiting {
    version: String,
    package: String,
    sha256: String,
    /// Magpie tries once. Otherwise an update that does not work would keep it
    /// from starting.
    tried: bool,
    /// The user asked for it and wants to see what became of it.
    asked: bool,
    /// What the user had set when Magpie quit for the update.
    paused: bool,
}

impl Waiting {
    const FILE: &str = "waiting.json";

    fn load(folder: &Path) -> Option<Self> {
        let contents = fs::read(folder.join(Self::FILE)).ok()?;
        serde_json::from_slice(&contents)
            .inspect_err(|error| log::warn!("ignoring what waits to be installed: {error}"))
            .ok()
    }

    fn save(&self, folder: &Path) -> Result<()> {
        let path = folder.join(Self::FILE);
        let temporary = path.with_extension("json.tmp");
        fs::write(&temporary, serde_json::to_vec_pretty(self)?)?;
        fs::rename(&temporary, path)?;
        Ok(())
    }

    fn is_whole(&self, folder: &Path) -> bool {
        digest(&folder.join(&self.package)).is_ok_and(|digest| digest == self.sha256)
    }

    /// Puts it in place of this version, and starts it once this one has quit.
    fn install(&mut self, folder: &Path) -> Result<()> {
        self.tried = true;
        self.save(folder)?;
        ensure!(self.is_whole(folder), "the package is damaged");
        system::install(&folder.join(&self.package), &self.version)
    }
}

/// The three numbers of a version, which compare as versions do.
fn numbers(version: &str) -> Option<[u64; 3]> {
    let mut numbers = version.split('.').map(|part| part.parse().ok());
    let version = [numbers.next()??, numbers.next()??, numbers.next()??];
    numbers.next().is_none().then_some(version)
}

fn is_newer(version: &str) -> bool {
    numbers(version) > numbers(VERSION)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn digest(path: &Path) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut file = File::open(path)?;
    let mut buffer = vec![0; 256 * 1024];
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(hex(&hasher.finalize())),
            count => hasher.update(&buffer[..count]),
        }
    }
}

/// Reads a list: the signature in the first line, then what was signed.
fn read_list(list: &[u8], key: &str) -> Result<Release> {
    let end = list
        .iter()
        .position(|byte| *byte == b'\n')
        .context("the list has no signature")?;
    let (signature, text) = (&list[..end], &list[end + 1..]);
    let signature = BASE64_STANDARD.decode(signature.trim_ascii())?;
    VerifyingKey::<Sha256>::new(PublicKey::from_public_key_pem(key)?)
        .verify(text, &Signature::try_from(signature.as_slice())?)
        .context("the list is not signed by Magpie")?;
    let release: Release = serde_json::from_slice(text)?;
    // It becomes part of addresses and paths.
    numbers(&release.version).context("the list has no proper version")?;
    Ok(release)
}

fn get_list(folder: &Path) -> Result<Release> {
    let path = folder.join(LIST);
    let address = format!("{RELEASES}/latest/download/{LIST}");
    fetch(&address, &path, LIST_SIZE, |_| ())?;
    let list = fs::read(&path)?;
    fs::remove_file(path)?;
    read_list(&list, KEY)
}

/// Downloads a package, and leaves nothing at `path` unless it is the right one.
fn download(
    address: &str,
    package: &Package,
    path: &Path,
    mut progress: impl FnMut(u8),
) -> Result<()> {
    let temporary = path.with_extension("part");
    let mut shown = 0;
    let received = fetch(address, &temporary, package.size, |received| {
        let percent = (received * 100 / package.size.max(1)).min(100) as u8;
        if percent != shown {
            shown = percent;
            progress(percent);
        }
    })
    .and_then(|()| {
        ensure!(
            digest(&temporary)? == package.sha256,
            "the package is not the one in the list"
        );
        Ok(fs::rename(&temporary, path)?)
    });
    if received.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    received
}

/// Asks for the newest version, and gets it here if Magpie can install it.
fn look(folder: &Path, report: impl Fn(State)) -> Result<State> {
    fs::create_dir_all(folder)?;
    let release = get_list(folder)?;
    if !is_newer(&release.version) {
        // Whatever waits was taken back.
        clear(folder);
        return Ok(State::Current);
    }
    let version = SharedString::from(&release.version);
    let waiting = Waiting::load(folder).filter(|waiting| waiting.version == release.version);
    let failed = waiting.as_ref().is_some_and(|waiting| waiting.tried);
    let name = system::package(&release.version).filter(|_| !failed);
    let Some(name) = name else {
        return Ok(State::Available { version, failed });
    };
    let package = release
        .packages
        .iter()
        .find(|package| package.name == name)
        .with_context(|| format!("{name} is not in the list"))?;
    let is_here =
        waiting.is_some_and(|waiting| waiting.sha256 == package.sha256 && waiting.is_whole(folder));
    if !is_here {
        clear(folder);
        fs::create_dir_all(folder)?;
        let progress = |percent| {
            report(State::Downloading {
                version: version.clone(),
                percent,
            });
        };
        progress(0);
        let address = format!("{RELEASES}/download/v{version}/{name}");
        download(&address, package, &folder.join(&name), progress)?;
        Waiting {
            version: release.version.clone(),
            package: name,
            sha256: package.sha256.clone(),
            tried: false,
            asked: false,
            paused: false,
        }
        .save(folder)?;
    }
    Ok(State::Ready(version))
}

fn folder() -> Result<PathBuf> {
    Ok(app::folder()?.join("updates"))
}

fn clear(folder: &Path) {
    // First, as it must not outlast the package.
    let _ = fs::remove_file(folder.join(Waiting::FILE));
    if let Err(error) = fs::remove_dir_all(folder)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        // On Windows, the installer that started Magpie is still running.
        log::info!("{} stays for now: {error}", folder.display());
    }
}

/// Looks for new versions for as long as Magpie runs.
pub async fn watch(cx: &mut AsyncApp) {
    // Builds of a developer are not from a release.
    if cfg!(debug_assertions) {
        return;
    }
    cx.background_executor().timer(FIRST_CHECK).await;
    let mut checked: Option<SystemTime> = None;
    loop {
        // The clock may have been set back.
        let is_due =
            checked.is_none_or(|at| at.elapsed().is_ok_and(|since| since >= CHECK_INTERVAL));
        if is_due && cx.update(|cx| magpie(cx).settings.automatic_updates) && cx.update(check).await
        {
            checked = Some(SystemTime::now());
        }
        cx.background_executor().timer(LOOK_INTERVAL).await;
    }
}

/// Looks for a new version now. Returns whether there was an answer.
pub fn check(cx: &mut App) -> Task<bool> {
    let before = magpie(cx).update.clone();
    if before.is_busy() {
        return Task::ready(true);
    }
    // What is ready stays so while Magpie looks for something even newer.
    let is_ready = matches!(before, State::Ready(_));
    if !is_ready {
        app::set_update(State::Checking, cx);
    }
    let (sender, mut reports) = mpsc::unbounded();
    let found = cx.background_spawn(async move {
        look(&folder()?, |state| {
            let _ = sender.unbounded_send(state);
        })
    });
    cx.spawn(async move |cx| {
        while let Some(state) = reports.next().await {
            cx.update(|cx| app::set_update(state, cx));
        }
        let found = found.await;
        let has_answer = found.is_ok();
        let state = found.unwrap_or_else(|error| {
            log::warn!("cannot look for a new version: {error:#}");
            // It had to go if the download of a newer one had begun.
            let is_here = folder().is_ok_and(|folder| Waiting::load(&folder).is_some());
            if is_ready && is_here {
                before
            } else {
                State::Failed
            }
        });
        cx.update(|cx| app::set_update(state, cx));
        has_answer
    })
}

/// Installs what is ready and starts it in place of this version.
pub fn restart(cx: &mut App) {
    let State::Ready(version) = magpie(cx).update.clone() else {
        return;
    };
    let paused = magpie(cx).paused;
    app::set_update(State::Installing(version.clone()), cx);
    let installed = cx.background_spawn(async move {
        let folder = folder()?;
        let mut waiting = Waiting::load(&folder).context("nothing waits to be installed")?;
        (waiting.asked, waiting.paused) = (true, paused);
        waiting.install(&folder)
    });
    cx.spawn(async move |cx| {
        let installed = installed.await;
        cx.update(|cx| match installed {
            Ok(()) => cx.quit(),
            Err(error) => {
                log::error!("cannot install {version}: {error:#}");
                let failed = true;
                app::set_update(State::Available { version, failed }, cx);
                app::open_about(cx);
            }
        });
    })
    .detach();
}

/// Where the user gets a version that Magpie cannot install.
pub fn open_release(version: &str, cx: &App) {
    cx.open_url(&format!("{RELEASES}/tag/v{version}"));
}

/// Whether Magpie can replace itself where it is.
pub fn is_in_charge() -> bool {
    system::package(VERSION).is_some()
}

/// Installs what has been waiting, before anything else happens. Returns
/// whether another process takes over.
pub fn install_waiting() -> bool {
    let Ok(folder) = folder() else {
        return false;
    };
    let Some(mut waiting) = Waiting::load(&folder) else {
        return false;
    };
    let settings = Settings::load(&folder.with_file_name("settings.json"));
    if waiting.tried || !is_newer(&waiting.version) || !settings.automatic_updates {
        return false;
    }
    waiting.asked = app::is_for_window();
    waiting
        .install(&folder)
        .inspect_err(|error| log::error!("cannot install {}: {error:#}", waiting.version))
        .is_ok()
}

/// What an update has left behind.
#[derive(Default)]
pub struct Left {
    pub state: State,
    /// Magpie was updated because the user asked for it, and maybe while it was
    /// not recording.
    pub asked: bool,
    pub paused: bool,
}

/// Looks at what became of the last update, and cleans up after it.
pub fn finish() -> Left {
    folder().map_or_else(|_| Left::default(), |folder| finish_in(&folder))
}

fn finish_in(folder: &Path) -> Left {
    let waiting = Waiting::load(folder);
    if let Some(waiting) = &waiting
        && is_newer(&waiting.version)
    {
        let version = SharedString::from(&waiting.version);
        let failed = waiting.tried;
        return Left {
            state: if failed {
                State::Available { version, failed }
            } else {
                State::Ready(version)
            },
            ..Default::default()
        };
    }
    clear(folder);
    let asked = waiting.filter(|waiting| waiting.asked && waiting.version == VERSION);
    Left {
        state: State::Unknown,
        paused: asked.as_ref().is_some_and(|waiting| waiting.paused),
        asked: asked.is_some(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Signed with the key below by `openssl dgst -sha256 -sign`, as a release is.
    const TEST_LIST: &[u8] = include_bytes!("tests/list");
    const TEST_KEY: &str = include_str!("tests/key.pem");

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let folder =
                std::env::temp_dir().join(format!("magpie-update-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&folder);
            fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }

        fn wait_for(&self, version: &str, tried: bool, asked: bool) {
            Waiting {
                version: version.into(),
                package: "package".into(),
                sha256: String::new(),
                tried,
                asked,
                paused: true,
            }
            .save(&self.0)
            .unwrap();
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn versions_compare_by_their_numbers() {
        assert!(numbers("0.10.0") > numbers("0.9.12"));
        assert!(numbers("1.0.0") > numbers("0.99.99"));
        assert!(!is_newer(VERSION));
        assert!(is_newer("999.0.0"));
        for version in ["", "1", "1.2", "1.2.3.4", "1.2.x", "1.2.3-beta", "../1.2.3"] {
            assert_eq!(numbers(version), None, "{version}");
            assert!(!is_newer(version), "{version}");
        }
    }

    #[test]
    fn a_signed_list_can_be_read() {
        let release = read_list(TEST_LIST, TEST_KEY).unwrap();
        assert_eq!(release.version, "1.2.3");
        let [package] = release.packages.as_slice() else {
            panic!("one package is listed");
        };
        assert_eq!(package.name, "Magpie_1.2.3_aarch64.dmg");
        assert_eq!(package.size, 7);
        assert_eq!(package.sha256, hex(&Sha256::digest(b"package")));
    }

    #[test]
    fn a_list_that_was_changed_is_refused() {
        let changed = String::from_utf8(TEST_LIST.to_vec())
            .unwrap()
            .replace("1.2.3", "1.2.4");
        assert!(read_list(changed.as_bytes(), TEST_KEY).is_err());
        // Signed, but by someone else.
        assert!(read_list(TEST_LIST, include_str!("../../assets/update-key.pem")).is_err());
        let end = TEST_LIST.iter().position(|byte| *byte == b'\n').unwrap();
        assert!(read_list(&TEST_LIST[end + 1..], TEST_KEY).is_err());
        assert!(read_list(b"", TEST_KEY).is_err());
    }

    #[test]
    fn the_key_of_the_releases_is_one() {
        assert!(
            PublicKey::from_public_key_pem(include_str!("../../assets/update-key.pem")).is_ok()
        );
    }

    #[test]
    fn an_update_that_worked_is_cleaned_up() {
        let folder = Folder::new("worked");
        folder.wait_for(VERSION, true, true);
        let left = finish_in(&folder.0);
        assert_eq!(left.state, State::Unknown);
        assert!(left.asked && left.paused);
        assert!(!folder.0.exists());
        // Only the first start after it.
        assert!(!finish_in(&folder.0).asked);
    }

    #[test]
    fn an_update_that_did_not_work_is_left_to_the_user() {
        let folder = Folder::new("failed");
        folder.wait_for("999.0.0", true, true);
        let left = finish_in(&folder.0);
        assert_eq!(
            left.state,
            State::Available {
                version: "999.0.0".into(),
                failed: true
            }
        );
        assert!(!left.asked && !left.paused);

        folder.wait_for("999.0.0", false, false);
        assert_eq!(finish_in(&folder.0).state, State::Ready("999.0.0".into()));
    }

    /// Answers one request, and gives the address to ask.
    fn serve(answer: &'static str) -> String {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/package", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let request = BufReader::new(stream.try_clone().unwrap());
            let agent = request
                .lines()
                .map_while(Result::ok)
                .take_while(|line| !line.is_empty())
                .find(|line| line.to_lowercase().starts_with("user-agent"));
            assert_eq!(agent.unwrap()["user-agent: ".len()..], *"Magpie");
            let _ = stream.write_all(answer.as_bytes());
        });
        address
    }

    #[test]
    fn only_the_listed_package_is_downloaded() {
        let folder = Folder::new("download");
        let path = folder.0.join("package.dmg");
        let package = Package {
            name: "package.dmg".into(),
            size: 7,
            sha256: hex(&Sha256::digest(b"package")),
        };
        for wrong in [
            "HTTP/1.1 404 Not Found\r\nContent-Length: 7\r\n\r\npackage",
            "HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\npackagf",
            "HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\npackages",
            "HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\npack",
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n",
        ] {
            assert!(
                download(&serve(wrong), &package, &path, |_| ()).is_err(),
                "{wrong}"
            );
            assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 0, "{wrong}");
        }
        let right = "HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\npackage";
        let mut last = 0;
        download(&serve(right), &package, &path, |percent| last = percent).unwrap();
        assert_eq!(last, 100);
        assert_eq!(fs::read(&path).unwrap(), b"package");
        // Nobody listens there any more.
        assert!(download("http://127.0.0.1:9/package", &package, &path, |_| ()).is_err());
    }

    #[test]
    fn a_damaged_package_is_not_installed() {
        let folder = Folder::new("damaged");
        fs::write(folder.0.join("package"), b"something else").unwrap();
        folder.wait_for("999.0.0", false, false);
        let mut waiting = Waiting::load(&folder.0).unwrap();
        waiting.sha256 = hex(&Sha256::digest(b"package"));
        assert!(waiting.install(&folder.0).is_err());
        assert!(Waiting::load(&folder.0).unwrap().tried);
    }
}
