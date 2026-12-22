//! One Magpie at a time: a second one only tells the first to show itself.

#[cfg(unix)]
use anyhow::Result;

#[cfg(windows)]
pub use crate::platform::windows::{listen, signal_running_instance as signal};

#[cfg(unix)]
fn socket() -> std::path::PathBuf {
    // Per user on macOS, and on Linux with systemd.
    dirs::runtime_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("com.magpie.clipboard.sock")
}

/// Tells the running instance to show its window. Returns whether there is one.
#[cfg(unix)]
pub fn signal() -> bool {
    std::os::unix::net::UnixStream::connect(socket()).is_ok()
}

#[cfg(unix)]
pub fn listen(on_signal: impl Fn() + Send + 'static) -> Result<()> {
    let socket = socket();
    // Nobody answered, so it is left over from an instance that crashed.
    let _ = std::fs::remove_file(&socket);
    let listener = std::os::unix::net::UnixListener::bind(socket)?;
    std::thread::Builder::new()
        .name("instance".into())
        .spawn(move || {
            for _ in listener.incoming().flatten() {
                on_signal();
            }
        })?;
    Ok(())
}
