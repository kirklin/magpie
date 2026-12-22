//! Records what other applications put on the clipboard.
//!
//! No system says when the clipboard changes in a way that works everywhere,
//! so a counter is read a few times a second. That costs next to nothing, and
//! it happens less often while the user is away.

use std::time::Duration;

use anyhow::Result;
use gpui::{App, AppContext, AsyncApp};

use crate::app::{Magpie, clean_up, magpie};
use crate::store::{self, Copied};

const INTERVAL: Duration = Duration::from_millis(150);
const IDLE_INTERVAL: Duration = Duration::from_millis(500);
const IDLE_AFTER: Duration = Duration::from_secs(5 * 60);
/// The application that owns the clipboard may need a moment to deliver.
const ATTEMPTS: u32 = 8;

/// What is known about the clipboard from one look at it to the next.
#[derive(Default)]
pub struct Watch {
    /// The change that was dealt with last.
    seen: Option<i64>,
    /// Something is being read already.
    reading: bool,
    /// Whether an excluded application was in front at the last look. What it
    /// copied may only be noticed when another one is.
    excluded: bool,
}

impl Watch {
    pub fn new(seen: Option<i64>) -> Self {
        Self {
            seen,
            ..Self::default()
        }
    }
}

/// Something new on the clipboard.
struct Change {
    token: i64,
    seen_before: Option<i64>,
    app: Option<store::App>,
}

pub async fn watch(cx: &mut AsyncApp) {
    let mut failures = 0;
    loop {
        let interval = cx.update(|cx| match magpie(cx).platform.idle_time() {
            Some(idle) if idle > IDLE_AFTER => IDLE_INTERVAL,
            _ => INTERVAL,
        });
        cx.background_executor().timer(interval).await;
        let Some(change) = cx.update(look) else {
            continue;
        };
        let token = change.token;
        match record(change, cx).await {
            Err(error) if failures < ATTEMPTS => {
                failures += 1;
                log::debug!("cannot read the clipboard yet: {error:#}");
                continue;
            }
            Err(error) => {
                log::warn!("skipping what is on the clipboard: {error:#}");
                cx.update(|cx| cx.global_mut::<Magpie>().watch.seen = Some(token));
            }
            Ok(()) => {}
        }
        failures = 0;
    }
}

/// Records a change that the next look would find, without waiting for it.
pub fn hurry(cx: &mut App) {
    if let Some(change) = look(cx) {
        cx.spawn(async move |cx| {
            // It is read again soon if this fails.
            if let Err(error) = record(change, cx).await {
                log::debug!("cannot read the clipboard yet: {error:#}");
            }
        })
        .detach();
    }
}

/// Records a change that Magpie is about to overwrite.
pub fn rescue(cx: &mut App) {
    // Elsewhere reading would block the window, and opening it has already
    // made sure that nothing is left.
    if cfg!(target_os = "macos")
        && let Some(change) = look(cx)
    {
        let copied = magpie(cx).platform.read();
        if let Err(error) = keep(copied, change, cx) {
            log::warn!("lost what was on the clipboard: {error:#}");
        }
    }
}

/// Magpie itself has just put something on the clipboard.
pub fn ignore_own(cx: &mut App) {
    let magpie = cx.global_mut::<Magpie>();
    magpie.watch.seen = magpie.platform.change_token();
}

/// Returns the current change of the clipboard if it is to be recorded.
fn look(cx: &mut App) -> Option<Change> {
    let is_own = cx.active_window().is_some();
    let magpie = cx.global_mut::<Magpie>();
    let token = magpie.platform.change_token()?;
    let excluded_apps = &magpie.settings.excluded_apps;
    let is_new = magpie.watch.seen != Some(token) && !magpie.watch.reading;
    if !is_new && excluded_apps.is_empty() {
        return None;
    }
    // Asked before reading, while it still is the application that copied.
    let app = magpie
        .platform
        .frontmost()
        .and_then(|front| front.app)
        .filter(|_| !is_own);
    let excluded = app
        .as_ref()
        .is_some_and(|app| excluded_apps.iter().any(|id| *id == app.id));
    let was_excluded = std::mem::replace(&mut magpie.watch.excluded, excluded);
    if !is_new {
        return None;
    }
    if magpie.paused || excluded || was_excluded {
        magpie.watch.seen = Some(token);
        return None;
    }
    magpie.watch.reading = true;
    Some(Change {
        token,
        seen_before: magpie.watch.seen,
        app,
    })
}

async fn record(change: Change, cx: &mut AsyncApp) -> Result<()> {
    let platform = cx.update(|cx| magpie(cx).platform.clone());
    let copied = if cfg!(target_os = "macos") {
        platform.read()
    } else {
        cx.background_spawn(async move { platform.read() }).await
    };
    cx.update(|cx| keep(copied, change, cx))
}

/// Puts what was read into the history. Storing it takes its time without
/// holding up the next change.
fn keep(copied: Result<Option<Copied>>, change: Change, cx: &mut App) -> Result<()> {
    let magpie = cx.global_mut::<Magpie>();
    magpie.watch.reading = false;
    let copied = copied?;
    // Magpie may have put something on the clipboard itself meanwhile.
    if magpie.watch.seen == change.seen_before {
        magpie.watch.seen = Some(change.token);
    }
    let Some(copied) = copied else {
        return Ok(());
    };
    let library = magpie.library.clone();
    let inserted = library.update(cx, |library, cx| library.insert(copied, change.app, cx));
    cx.spawn(async move |cx| {
        if let Err(error) = inserted.await {
            log::error!("cannot record what was copied: {error:#}");
        }
        cx.update(|cx| {
            let magpie = crate::app::magpie(cx);
            let limit = magpie.settings.max_entries;
            if limit > 0 && magpie.library.read(cx).entries().len() as i64 > limit {
                clean_up(cx);
            }
        });
    })
    .detach();
    Ok(())
}
