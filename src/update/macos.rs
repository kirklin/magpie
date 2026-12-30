use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use block2::RcBlock;
use objc2_foundation::{
    NSError, NSFileManager, NSFileManagerItemReplacementOptions, NSHTTPURLResponse,
    NSMutableURLRequest, NSSearchPathDirectory, NSSearchPathDomainMask, NSString, NSURL,
    NSURLResponse, NSURLSession, NSURLSessionConfiguration,
};

const IDENTIFIER: &str = "com.magpie.clipboard";
const ARCHITECTURE: &str = if cfg!(target_arch = "aarch64") {
    "aarch64"
} else {
    "x64"
};

/// The package that replaces this app, unless it has to stay as it is: on a
/// disk image, for example, or where another user has installed it.
pub fn package(version: &str) -> Option<String> {
    let app = running_app()?;
    let can_replace = is_writable(&app) && app.parent().is_some_and(is_writable);
    can_replace.then(|| format!("Magpie_{version}_{ARCHITECTURE}.dmg"))
}

/// Downloads a file of at most `most` bytes, and tells how many are there. The
/// system does it, so the proxies in its settings apply.
pub fn fetch(address: &str, path: &Path, most: u64, mut progress: impl FnMut(u64)) -> Result<()> {
    let url = NSURL::URLWithString(&NSString::from_str(address)).context("no proper address")?;
    let request = NSMutableURLRequest::requestWithURL(&url);
    // Nothing about the user or the computer.
    for (name, value) in [("User-Agent", "Magpie"), ("Accept-Language", "*")] {
        request.setValue_forHTTPHeaderField(
            Some(&NSString::from_str(value)),
            &NSString::from_str(name),
        );
    }
    let (sender, done) = channel();
    let target = path.to_owned();
    let finish = RcBlock::new(
        move |file: *mut NSURL, response: *mut NSURLResponse, error: *mut NSError| {
            // SAFETY: Each is an object for as long as the call lasts, or null.
            let (file, response, error) =
                unsafe { (file.as_ref(), response.as_ref(), error.as_ref()) };
            // The system deletes the file when this returns.
            let _ = sender.send(keep(file, response, error, &target));
        },
    );
    // Without cookies and caches.
    let configuration = NSURLSessionConfiguration::ephemeralSessionConfiguration();
    configuration.setTimeoutIntervalForRequest(30.);
    let session = NSURLSession::sessionWithConfiguration(&configuration);
    // SAFETY: The block can be called from any thread.
    let task = unsafe { session.downloadTaskWithRequest_completionHandler(&request, &finish) };
    task.resume();
    let received = loop {
        let result = done.recv_timeout(Duration::from_millis(100));
        let received = task.countOfBytesReceived().unsigned_abs();
        if received > most {
            task.cancel();
            break Err(anyhow!("it is larger than {most} bytes"));
        }
        progress(received);
        match result {
            Ok(result) => break result,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break Err(anyhow!("there is no answer")),
        }
    };
    session.finishTasksAndInvalidate();
    received.with_context(|| format!("cannot download {address}"))
}

fn keep(
    file: Option<&NSURL>,
    response: Option<&NSURLResponse>,
    error: Option<&NSError>,
    path: &Path,
) -> Result<()> {
    if let Some(error) = error {
        bail!("{}", error.localizedDescription());
    }
    let status = response
        .and_then(|response| response.downcast_ref::<NSHTTPURLResponse>())
        .map(|response| response.statusCode());
    ensure!(status == Some(200), "the answer is {status:?}");
    let file = file.and_then(NSURL::path).context("there is no file")?;
    // It may be on another volume.
    std::fs::copy(file.to_string(), path)?;
    Ok(())
}

fn running_app() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let app = executable.ancestors().nth(3)?;
    let is_app = app.extension().is_some_and(|extension| extension == "app");
    is_app.then(|| app.to_owned())
}

fn is_writable(path: &Path) -> bool {
    let path = NSString::from_str(&path.to_string_lossy());
    NSFileManager::defaultManager().isWritableFileAtPath(&path)
}

pub fn install(package: &Path, version: &str) -> Result<()> {
    let app = running_app().context("this is not an app")?;
    let target = NSURL::fileURLWithPath(&NSString::from_str(&app.to_string_lossy()));
    let files = NSFileManager::defaultManager();
    // On the same volume as the app, so that they can trade places.
    let folder = files
        .URLForDirectory_inDomain_appropriateForURL_create_error(
            NSSearchPathDirectory::ItemReplacementDirectory,
            NSSearchPathDomainMask::UserDomainMask,
            Some(&target),
            true,
        )
        .map_err(|error| anyhow!("{}", error.localizedDescription()))?;
    let folder = folder.path().context("there is no temporary folder")?;
    let folder = PathBuf::from(folder.to_string());
    let new = folder.join("Magpie.app");
    let installed = unpack(package, &new)
        .and_then(|()| check(&new, version))
        .and_then(|()| {
            let new = NSURL::fileURLWithPath(&NSString::from_str(&new.to_string_lossy()));
            files
                .replaceItemAtURL_withItemAtURL_backupItemName_options_resultingItemURL_error(
                    &target,
                    &new,
                    None,
                    NSFileManagerItemReplacementOptions::empty(),
                    None,
                )
                .map_err(|error| anyhow!("{}", error.localizedDescription()))
        });
    let _ = std::fs::remove_dir_all(&folder);
    installed.with_context(|| format!("{} stays as it is", app.display()))?;
    open_after_quitting(&app)
}

/// Copies the app out of a disk image.
fn unpack(package: &Path, app: &Path) -> Result<()> {
    let volume = package.with_extension("volume");
    std::fs::create_dir_all(&volume)?;
    run(Command::new("/usr/bin/hdiutil")
        .args(["attach", "-quiet", "-readonly", "-nobrowse", "-noautoopen"])
        // That takes seconds, and the package has been checked already.
        .arg("-noverify")
        .arg("-mountpoint")
        .args([&volume, package]))?;
    let copied = run(Command::new("/usr/bin/ditto").args([&volume.join("Magpie.app"), app]));
    if let Err(error) = run(Command::new("/usr/bin/hdiutil")
        .args(["detach", "-quiet", "-force"])
        .arg(&volume))
    {
        log::warn!("the disk image stays open: {error:#}");
    }
    let _ = std::fs::remove_dir(volume);
    copied.map(drop)
}

/// Makes sure that an app is whole, and the one it should be.
fn check(app: &Path, version: &str) -> Result<()> {
    run(Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(format!("-R=identifier \"{IDENTIFIER}\""))
        .arg(app))?;
    let found = run(Command::new("/usr/bin/plutil")
        .args(["-extract", "CFBundleShortVersionString", "raw"])
        .arg(app.join("Contents/Info.plist")))?;
    ensure!(found == version, "it is version {found}, not {version}");
    Ok(())
}

fn run(command: &mut Command) -> Result<String> {
    let output = command.stdin(Stdio::null()).output()?;
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr);
        bail!("{:?} fails: {}", command.get_program(), reason.trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Opening the app right away would only bring this process forward.
fn open_after_quitting(app: &Path) -> Result<()> {
    let mut open = Command::new("/bin/sh");
    open.args(["-c", super::AFTER_QUITTING])
        .arg(std::process::id().to_string())
        .args(["/usr/bin/open", "-g"]);
    // `open` does not hand on the environment.
    if let Ok(folder) = std::env::var("MAGPIE_DATA") {
        open.arg("--env").arg(format!("MAGPIE_DATA={folder}"));
    }
    open.arg(app)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // The system may end what is left of the group of an app that quits.
        .process_group(0)
        .spawn()?;
    Ok(())
}
