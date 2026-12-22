//! Starting Magpie when the user logs in.

use anyhow::Result;
use auto_launch::{AutoLaunch, AutoLaunchBuilder, MacOSLaunchMode};

fn entry() -> Result<AutoLaunch> {
    // An AppImage runs from a folder that is gone when it quits.
    let program = match std::env::var_os("APPIMAGE") {
        Some(image) => image.into(),
        None => std::env::current_exe()?,
    };
    Ok(AutoLaunchBuilder::new()
        .set_app_name("Magpie")
        .set_app_path(&program.to_string_lossy())
        .set_macos_launch_mode(MacOSLaunchMode::SMAppService)
        .build()?)
}

pub fn is_enabled() -> bool {
    entry()
        .and_then(|entry| Ok(entry.is_enabled()?))
        .unwrap_or(false)
}

pub fn set_enabled(enabled: bool) -> Result<()> {
    let entry = entry()?;
    if enabled {
        entry.enable()?
    } else {
        entry.disable()?
    }
    Ok(())
}
