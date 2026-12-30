use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context as _, Result};
use rustix::fs::{Access, access};

/// The package that replaces this one, if this is an AppImage. Everything else
/// is up to the package manager.
pub fn package(version: &str) -> Option<String> {
    let image = image(
        std::env::var_os("APPIMAGE"),
        std::env::var_os("APPDIR"),
        &std::env::current_exe().ok()?,
    )?;
    let can_replace = image
        .parent()
        .is_some_and(|folder| access(folder, Access::WRITE_OK).is_ok());
    can_replace.then(|| format!("magpie_{version}_{}.AppImage", std::env::consts::ARCH))
}

/// The AppImage that `executable` runs from. The variables alone do not tell:
/// what an AppImage starts inherits them.
fn image(
    image: Option<OsString>,
    contents: Option<OsString>,
    executable: &Path,
) -> Option<PathBuf> {
    let contents = contents.filter(|contents| !contents.is_empty())?;
    let is_inside = executable.starts_with(contents);
    image.map(PathBuf::from).filter(|_| is_inside)
}

pub fn install(package: &Path, _version: &str) -> Result<()> {
    let image: PathBuf = std::env::var_os("APPIMAGE")
        .context("this is not an AppImage")?
        .into();
    // The file may be on another volume, and has to change all at once. What
    // runs keeps the old one until it quits.
    let mut temporary = image.clone().into_os_string();
    temporary.push(".part");
    let temporary = PathBuf::from(temporary);
    let mode = fs::metadata(&image)?.permissions().mode();
    let replaced = fs::copy(package, &temporary)
        .and_then(|_| {
            fs::set_permissions(&temporary, fs::Permissions::from_mode(mode | 0o100))?;
            fs::rename(&temporary, &image)
        })
        .with_context(|| format!("{} stays as it is", image.display()));
    if replaced.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    replaced?;
    Command::new("/bin/sh")
        .args(["-c", super::AFTER_QUITTING])
        .arg(std::process::id().to_string())
        .arg(&image)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_runs_from_an_appimage_is_one() {
        let of = |executable: &str| {
            image(
                Some("/home/me/Other.AppImage".into()),
                Some("/tmp/.mount_Other".into()),
                Path::new(executable),
            )
        };
        assert_eq!(
            of("/tmp/.mount_Other/usr/bin/magpie"),
            Some("/home/me/Other.AppImage".into())
        );
        assert_eq!(of("/usr/bin/magpie"), None);
        assert_eq!(image(None, None, Path::new("/usr/bin/magpie")), None);
    }
}
