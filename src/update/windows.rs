use std::path::Path;
use std::process::Command;

use anyhow::Result;

const ARCHITECTURE: &str = if cfg!(target_arch = "aarch64") {
    "arm64"
} else {
    "x64"
};

/// The installer that replaces this version, if one of its kind has installed
/// it. The MSI package needs an administrator and leaves no uninstaller here.
pub fn package(version: &str) -> Option<String> {
    let executable = std::env::current_exe().ok()?;
    let uninstaller = executable.with_file_name("uninstall.exe");
    uninstaller
        .is_file()
        .then(|| format!("magpie_{version}_{ARCHITECTURE}-setup.exe"))
}

/// The installer ends Magpie if it still runs, and starts the new one.
pub fn install(package: &Path, _version: &str) -> Result<()> {
    // Silent, without new shortcuts on the desktop, and with a start at the end.
    Command::new(package).args(["/S", "/NS", "/R"]).spawn()?;
    Ok(())
}
