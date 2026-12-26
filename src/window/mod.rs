//! The window: the list with its search, the preview, and what opens on top.

mod list;
mod overlay;
mod settings;
#[cfg(target_os = "macos")]
pub mod touch;

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result};
use chrono::Local;
#[cfg(target_os = "macos")]
use gpui::TouchDragEvent;
use gpui::{
    App, BoxShadow, Context, CursorStyle, Decorations, Div, Entity, FocusHandle, Focusable,
    IntoElement, ModifiersChangedEvent, MouseButton, Pixels, Render, ResizeEdge, ScrollStrategy,
    SharedString, StyleRefinement, Subscription, Task, UniformListScrollHandle, Window,
    WindowControlArea, actions, black, div, prelude::*, px,
};

use crate::app::{self, magpie, strings};
use crate::commands::{self, Command, QuickPaste, Run, Subject, binding};
use crate::images::Images;
use crate::library::Library;
use crate::platform::{PasteError, Permission};
use crate::preview::Preview;
use crate::search::{Hit, Query, search};
use crate::settings::DefaultAction;
use crate::store::{Contents, Copied, Deleted, Entry, Kind};
use crate::strings::fill;
use crate::text_field::{Changed, TextField};
use crate::theme::{Theme, theme};
#[cfg(target_os = "macos")]
use crate::widgets::on_gesture;
use list::{Row, group};
use overlay::Overlay;
pub use settings::Tab;

actions!(
    magpie,
    [
        Previous,
        Next,
        PreviousPage,
        NextPage,
        First,
        Last,
        Confirm,
        Save,
        CopySelection,
        UndoDelete,
        ToggleFilter,
        NextKind,
        PreviousKind,
        ToggleActions,
        Close,
        CloseWindow,
        OpenSettings,
        Quit
    ]
);

const PAGE_ROWS: isize = 10;
const BADGE_DELAY: Duration = Duration::from_millis(250);
/// Searching nearly always finishes before the next frame.
const SEARCH_WAIT: Duration = Duration::from_millis(8);
/// Longer than a press of a key.
const FOCUS_RETURNS: Duration = Duration::from_millis(200);
const TOAST_TIME: Duration = Duration::from_millis(2400);
/// Longer, for what takes a while to read or to react to.
const LONG_TOAST_TIME: Duration = Duration::from_secs(8);
/// Long enough to read what to do and get to the button.
const PERMISSION_TOAST_TIME: Duration = Duration::from_secs(12);

pub fn bind_keys(cx: &mut App) {
    // The search field would otherwise take some of these for editing.
    let lists = ["History", "History > TextField", "Menu", "Menu > TextField"];
    let mut bindings = Vec::new();
    for context in lists.map(Some) {
        bindings.extend([
            binding("up", Previous, context, cx),
            binding("down", Next, context, cx),
            binding("ctrl-p", Previous, context, cx),
            binding("ctrl-n", Next, context, cx),
            binding("pageup", PreviousPage, context, cx),
            binding("pagedown", NextPage, context, cx),
            binding("secondary-up", First, context, cx),
            binding("secondary-down", Last, context, cx),
            binding("secondary-k", ToggleActions, context, cx),
            binding("secondary-f", ToggleFilter, context, cx),
            binding("tab", NextKind, context, cx),
            binding("shift-tab", PreviousKind, context, cx),
            binding("secondary-c", CopySelection, context, cx),
            binding("secondary-z", UndoDelete, context, cx),
        ]);
    }
    cx.bind_keys(bindings);
    commands::bind_keys(&lists, cx);
    // Later bindings win, so Enter does something else in a menu.
    cx.bind_keys([
        binding("up", Previous, Some("Settings"), cx),
        binding("down", Next, Some("Settings"), cx),
        binding("ctrl-p", Previous, Some("Settings"), cx),
        binding("ctrl-n", Next, Some("Settings"), cx),
        binding("enter", Confirm, Some("Settings"), cx),
        binding("enter", Confirm, Some("Menu"), cx),
        binding("enter", Confirm, Some("Menu > TextField"), cx),
        binding("enter", Confirm, Some("Dialog"), cx),
        binding("secondary-enter", Save, Some("Dialog"), cx),
        binding("escape", Close, Some("Magpie"), cx),
        binding("secondary-w", CloseWindow, Some("Magpie"), cx),
        binding("secondary-q", Quit, None, cx),
        binding("secondary-,", OpenSettings, Some("Magpie"), cx),
    ]);
    cx.on_action(|_: &Quit, cx| cx.quit());
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Page {
    History,
    Settings(Tab),
}

/// What the button of a toast does.
#[derive(Clone)]
enum Offer {
    PutBack(Rc<Deleted>),
    OpenPermissions,
}

struct Toast {
    text: SharedString,
    failed: bool,
    offer: Option<Offer>,
    id: usize,
    _expiry: Task<()>,
}

pub struct MainWindow {
    page: Page,
    library: Entity<Library>,
    images: Entity<Images>,
    preview: Entity<Preview>,
    search: Entity<TextField>,
    /// Has the keyboard where there is nothing to type into.
    focus: FocusHandle,
    hits: Vec<Hit>,
    rows: Rc<Vec<Row>>,
    selected: usize,
    kind: Option<Kind>,
    overlay: Option<Overlay>,
    toast: Option<Toast>,
    toasts: usize,
    enlarged: bool,
    /// Numbers on the first nine entries while ⌘ is held.
    badges: bool,
    badge_timer: Option<Task<()>>,
    searching: Option<Task<()>>,
    /// What to do with the first entry once it is found.
    pending: Option<Command>,
    /// Nothing was selected by hand yet, so a new entry gets selected when it
    /// arrives at the top.
    fresh: bool,
    scroll: UniformListScrollHandle,
    settings: settings::State,
    /// Losing the focus does not close the window until it has had it again.
    stays_open: bool,
    _subscriptions: Vec<Subscription>,
}

impl MainWindow {
    pub fn new(page: Page, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let library = magpie(cx).library.clone();
        let images = magpie(cx).images.clone();
        let search = cx.new(|cx| TextField::new(false, window, cx));
        window.focus(&search.focus_handle(cx), cx);
        let subscriptions = vec![
            cx.subscribe_in(&search, window, |this, _, _: &Changed, window, cx| {
                this.fresh = false;
                this.pending = None;
                this.find(None, window, cx);
            }),
            cx.observe_in(&library, window, |this, _, window, cx| {
                let follows = this.fresh && this.overlay.is_none();
                let keep = this.selected_id().filter(|_| !follows);
                this.find(keep, window, cx);
            }),
            cx.observe(&images, |_, _, cx| cx.notify()),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.stays_open = false;
                } else if cfg!(target_os = "linux") {
                    // On X11 every global shortcut takes the focus for as long
                    // as it is pressed, Magpie's own included.
                    cx.spawn_in(window, async move |this, cx| {
                        cx.background_executor().timer(FOCUS_RETURNS).await;
                        let _ = this.update_in(cx, |this, window, cx| {
                            if !window.is_window_active() {
                                this.close_unattended(window, cx);
                            }
                        });
                    })
                    .detach();
                } else {
                    this.close_unattended(window, cx);
                }
            }),
            cx.observe_window_appearance(window, |_, window, cx| {
                let settings = magpie(cx).settings.clone();
                Theme::apply(&settings, window.appearance(), cx);
            }),
            cx.observe_global_in::<Theme>(window, |this, window, cx| {
                this.preview
                    .update(cx, |preview, cx| preview.recolor(window, cx));
                cx.notify();
            }),
        ];
        let mut this = Self {
            page,
            preview: cx.new(|cx| Preview::new(images.clone(), cx)),
            library,
            images,
            search,
            focus: cx.focus_handle(),
            hits: Vec::new(),
            rows: Rc::default(),
            selected: 0,
            kind: None,
            overlay: None,
            toast: None,
            toasts: 0,
            enlarged: false,
            badges: false,
            badge_timer: None,
            searching: None,
            pending: None,
            fresh: true,
            scroll: UniformListScrollHandle::new(),
            settings: settings::State::new(),
            stays_open: false,
            _subscriptions: subscriptions,
        };
        this.find(None, window, cx);
        if page != Page::History {
            window.focus(&this.focus, cx);
        }
        this
    }

    /// Closes the window because the user is doing something else.
    fn close_unattended(&self, window: &mut Window, cx: &mut Context<Self>) {
        let stays_open = self.stays_open
            || self.has_unsaved_text(cx)
            || std::env::var_os("MAGPIE_STAY_OPEN").is_some();
        if !stays_open {
            app::close(window, cx);
        }
    }

    pub fn go_to(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.page = page;
        self.stop_recording(cx);
        self.close_overlay(window, cx);
        cx.notify();
    }

    /// Looks for what is in the search field and selects the entry with the
    /// id `keep`, or else the first.
    fn find(&mut self, keep: Option<i64>, window: &mut Window, cx: &mut Context<Self>) {
        let (entries, store) = {
            let library = self.library.read(cx);
            (library.entries().clone(), library.store.clone())
        };
        let query = Query::new(self.search.read(cx).text(), self.kind, strings(cx));
        let hits = cx.background_spawn(async move {
            search(&entries, &query, Local::now(), |id, term| {
                store.contains(id, term)
            })
        });
        // Replacing the task drops the previous one, so only the latest search
        // ever reaches the list.
        self.searching = None;
        match cx
            .foreground_executor()
            .block_with_timeout(SEARCH_WAIT, hits)
        {
            Ok(hits) => self.found(hits, keep, window, cx),
            Err(hits) => {
                self.searching = Some(cx.spawn_in(window, async move |this, cx| {
                    let hits = hits.await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.searching = None;
                        this.found(hits, keep, window, cx);
                    });
                }));
            }
        }
    }

    fn found(
        &mut self,
        hits: Vec<Hit>,
        keep: Option<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show(hits, keep, window, cx);
        if let Some(command) = self.pending.take() {
            self.run(command, window, cx);
        }
    }

    fn show(
        &mut self,
        hits: Vec<Hit>,
        keep: Option<i64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let searching = !self.search.read(cx).text().trim().is_empty();
        self.rows = Rc::new(group(&hits, searching, Local::now(), cx));
        let kept = keep.and_then(|id| hits.iter().position(|hit| hit.entry.id == id));
        // The entry after a deleted one takes its place.
        let next = if keep.is_some() {
            self.selected.min(hits.len().saturating_sub(1))
        } else {
            0
        };
        self.hits = hits;
        self.select(kept.unwrap_or(next), window, cx);
    }

    fn selected_entry(&self) -> Option<&Arc<Entry>> {
        self.hits.get(self.selected).map(|hit| &hit.entry)
    }

    fn selected_id(&self) -> Option<i64> {
        self.selected_entry().map(|entry| entry.id)
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = index;
        let row = self
            .rows
            .iter()
            .position(|row| matches!(row, Row::Entry(entry) if *entry == index));
        // Selecting the first entry brings the heading above it into view too.
        let row = row.filter(|_| index > 0).unwrap_or(0);
        self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        let detail = self.selected_id().and_then(|id| {
            self.library
                .read(cx)
                .store
                .detail(id)
                .inspect_err(|error| log::error!("cannot read entry {id}: {error:#}"))
                .ok()
        });
        // What matched by its pinyin is marked in the preview as well.
        let mut query = self.search.read(cx).text().to_string();
        if let Some(hit) = self.hits.get(index) {
            for range in &hit.ranges {
                let matched = &hit.entry.title[range.clone()];
                // The initials of words would be marked everywhere.
                if matched.len() > 1 {
                    query.push(' ');
                    query.push_str(matched);
                }
            }
        }
        let query = SharedString::from(query);
        self.preview
            .update(cx, |preview, cx| preview.show(detail, query, window, cx));
        cx.notify();
    }

    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            self.step_in_overlay(by, cx);
        } else if let Page::Settings(tab) = self.page {
            self.go_to(Page::Settings(tab.step(by)), window, cx);
        } else if let Some(last) = self.hits.len().checked_sub(1) {
            let index = self.selected.saturating_add_signed(by).min(last);
            self.pick(index, window, cx);
        }
    }

    /// Selects an entry because the user wants that one.
    fn pick(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.fresh = false;
        self.pending = None;
        self.select(index, window, cx);
    }

    fn set_kind(&mut self, kind: Option<Kind>, window: &mut Window, cx: &mut Context<Self>) {
        self.kind = kind;
        self.pending = None;
        self.close_overlay(window, cx);
        self.find(None, window, cx);
    }

    fn step_kind(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let count = Kind::ALL.len() as isize + 1;
        let current = self.kind.map_or(0, |kind| {
            1 + Kind::ALL
                .iter()
                .position(|other| *other == kind)
                .unwrap_or(0) as isize
        });
        let next = (current + by).rem_euclid(count) as usize;
        self.set_kind(
            next.checked_sub(1).map(|index| Kind::ALL[index]),
            window,
            cx,
        );
    }

    pub fn toast(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.show_toast(text.into(), false, None, TOAST_TIME, cx);
    }

    pub fn fail(&mut self, error: &anyhow::Error, cx: &mut Context<Self>) {
        log::error!("{error:#}");
        let text = fill(strings(cx).failed, &[&error.to_string()]);
        self.show_toast(text.into(), true, None, LONG_TOAST_TIME, cx);
    }

    fn show_toast(
        &mut self,
        text: SharedString,
        failed: bool,
        offer: Option<Offer>,
        time: Duration,
        cx: &mut Context<Self>,
    ) {
        self.toasts += 1;
        let id = self.toasts;
        let expiry = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(time).await;
            let _ = this.update(cx, |this: &mut Self, cx| {
                this.toast = None;
                cx.notify();
            });
        });
        self.toast = Some(Toast {
            text,
            failed,
            offer,
            id,
            _expiry: expiry,
        });
        cx.notify();
    }

    fn subject<'a>(&self, detail: &'a crate::store::Detail, cx: &App) -> Subject<'a> {
        Subject {
            detail,
            target: app::target_name(cx),
            has_views: self.preview.read(cx).has_views(),
            enlarged: self.enlarged,
        }
    }

    /// Runs a command from the keyboard. Someone who types quickly means what
    /// the search is about to find, not what is still selected.
    fn run_on_found(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        if self.searching.is_some() && self.overlay.is_none() && self.page == Page::History {
            self.pending = Some(command);
        } else {
            self.run(command, window, cx);
        }
    }

    fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        self.fresh = false;
        if matches!(self.overlay, Some(Overlay::Filter { .. })) && command == Command::Paste {
            self.confirm(window, cx);
            return;
        }
        let Some(detail) = self.preview.read(cx).detail().cloned() else {
            return;
        };
        if self.page != Page::History || !command.is_available(&self.subject(&detail, cx)) {
            return;
        }
        self.close_overlay(window, cx);
        if let Err(error) = self.try_run(command, &detail, window, cx) {
            self.fail(&error, cx);
        }
    }

    fn try_run(
        &mut self,
        command: Command,
        detail: &crate::store::Detail,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let id = detail.id;
        let strings = strings(cx);
        match command {
            Command::Paste => self.paste(id, false, false, window, cx)?,
            Command::PastePlain => self.paste(id, true, false, window, cx)?,
            Command::PasteKeep => self.paste(id, false, true, window, cx)?,
            Command::Copy => {
                app::copy(id, false, cx)?;
                app::close(window, cx);
            }
            Command::Open => {
                match &detail.contents {
                    Contents::Text { text, .. } => {
                        let text = text.trim();
                        if detail.kind == Kind::Email && !text.starts_with("mailto:") {
                            cx.open_url(&format!("mailto:{text}"));
                        } else {
                            cx.open_url(text);
                        }
                    }
                    Contents::Image { path, .. } => cx.open_with_system(path),
                    Contents::Files(files) => {
                        for path in files.iter() {
                            cx.open_with_system(path);
                        }
                    }
                }
                app::close(window, cx);
            }
            Command::Reveal => {
                if let Contents::Files(files) = &detail.contents
                    && let Some(path) = files.first()
                {
                    cx.reveal_path(path);
                    app::close(window, cx);
                }
            }
            Command::Enlarge => {
                self.enlarged = !self.enlarged;
                cx.notify();
            }
            Command::SwitchView => self
                .preview
                .update(cx, |preview, cx| preview.switch_view(window, cx)),
            Command::Append => {
                let added = detail.contents.text().cloned().unwrap_or_default();
                let platform = magpie(cx).platform.clone();
                cx.spawn(async move |this, cx| {
                    let copied = if cfg!(target_os = "macos") {
                        platform.read()
                    } else {
                        // It may be Magpie that has to answer.
                        cx.background_spawn(async move { platform.read() }).await
                    };
                    let _ = this.update(cx, |this, cx| match append(copied, &added, cx) {
                        Ok(()) => this.toast(strings.appended, cx),
                        Err(error) => this.fail(&error, cx),
                    });
                })
                .detach();
            }
            Command::Edit => self.open_editor(detail, window, cx),
            Command::Rename => self.open_rename(detail, window, cx),
            Command::Pin => {
                let pinned = detail.pinned.is_none();
                self.library
                    .update(cx, |library, cx| library.set_pinned(id, pinned, cx))?;
                let text = if pinned {
                    strings.pinned_toast
                } else {
                    strings.unpinned_toast
                };
                self.toast(text, cx);
            }
            Command::SaveAs => app::save_as(detail, window, cx),
            Command::ExcludeApp => {
                if let Some(app) = &detail.app {
                    let excluded = app.id.to_string();
                    app::change_settings(
                        |settings| {
                            if !settings.excluded_apps.contains(&excluded) {
                                settings.excluded_apps.push(excluded);
                            }
                        },
                        cx,
                    );
                    self.toast(fill(strings.excluded, &[&app.name]), cx);
                }
            }
            Command::Delete => {
                let deleted = self
                    .library
                    .update(cx, |library, cx| library.delete(id, cx))?;
                let text = strings.deleted.into();
                let offer = Offer::PutBack(Rc::new(deleted));
                self.show_toast(text, false, Some(offer), LONG_TOAST_TIME, cx);
            }
            Command::ClearAll => self.open_clear(window, cx),
        }
        Ok(())
    }

    fn paste(
        &mut self,
        id: i64,
        plain: bool,
        keep_open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        app::copy(id, plain, cx)?;
        // The system may ask for a permission, or another window comes to the
        // front; neither is a reason to close this one.
        self.stays_open = true;
        let strings = strings(cx);
        let problem = match app::paste(keep_open, window, cx) {
            Ok(()) => {
                if keep_open {
                    self.toast(strings.pasted_kept, cx);
                }
                return Ok(());
            }
            Err(PasteError::NotAllowed(missing)) => {
                let target = app::target_name(cx).unwrap_or_default();
                let (text, offer) = match missing {
                    Permission::TurnOn => (strings.allow_turn_on, true),
                    Permission::Add => (strings.allow_add, true),
                    Permission::AddTarget => (strings.allow_target, true),
                    Permission::Agree => (strings.allow_agree, false),
                };
                let offer = offer.then_some(Offer::OpenPermissions);
                let text = fill(text, &[&target]).into();
                self.show_toast(text, true, offer, PERMISSION_TOAST_TIME, cx);
                return Ok(());
            }
            Err(PasteError::Unsupported) => strings.paste_unsupported,
            Err(PasteError::Failed(error)) => return Err(error).context("cannot paste"),
        };
        self.show_toast(problem.into(), true, None, LONG_TOAST_TIME, cx);
        Ok(())
    }

    /// Opens the page of the system settings where the user allows Magpie to
    /// paste. The window would cover it.
    fn open_permissions(window: &mut Window, cx: &mut App) {
        cx.open_url(
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
        );
        app::close(window, cx);
    }

    fn quick_paste(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(hit) = self.hits.get(index) {
            let id = hit.entry.id;
            if let Err(error) = self.paste(id, false, false, window, cx) {
                self.fail(&error, cx);
            }
        }
    }

    fn double_click(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let command = match magpie(cx).settings.default_action {
            DefaultAction::Paste => Command::Paste,
            DefaultAction::Copy => Command::Copy,
        };
        self.run(command, window, cx);
    }

    /// Copies what is selected in the search field or in the preview, or else
    /// the whole entry.
    fn copy_selection(&mut self, cx: &mut Context<Self>) {
        if !self.search.read(cx).selection().is_empty() {
            cx.propagate();
            return;
        }
        let selected = self.preview.read(cx).selected_text(cx);
        let copied = match (selected, self.selected_id()) {
            (Some(text), _) => {
                let contents = Contents::Text {
                    text,
                    html: None,
                    rtf: None,
                };
                app::write_clipboard(&contents, cx)
            }
            (None, Some(id)) => app::copy(id, false, cx),
            (None, None) => return,
        };
        match copied {
            Ok(()) => self.toast(strings(cx).copied, cx),
            Err(error) => self.fail(&error, cx),
        }
    }

    fn undo_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let offer = self.toast.as_ref().and_then(|toast| toast.offer.clone());
        let Some(Offer::PutBack(deleted)) = offer else {
            cx.propagate();
            return;
        };
        self.toast = None;
        let restored = self
            .library
            .update(cx, |library, cx| library.restore(&deleted, cx));
        match restored {
            Ok(()) => self.find(Some(deleted.id), window, cx),
            Err(error) => self.fail(&error, cx),
        }
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            self.close_overlay(window, cx);
        } else if self.page != Page::History {
            self.go_to(Page::History, window, cx);
        } else if self.enlarged {
            self.enlarged = false;
            cx.notify();
        } else {
            app::close(window, cx);
        }
    }

    /// Holding ⌘ alone numbers the first nine entries.
    fn modifiers_changed(&mut self, event: &ModifiersChangedEvent, cx: &mut Context<Self>) {
        let modifiers = event.modifiers;
        if modifiers.secondary(cx) && modifiers.number_of_modifiers() == 1 {
            self.badge_timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(BADGE_DELAY).await;
                let _ = this.update(cx, |this, cx| {
                    this.badges = true;
                    cx.notify();
                });
            }));
        } else {
            self.badge_timer = None;
            if std::mem::take(&mut self.badges) {
                cx.notify();
            }
        }
    }
}

/// Puts `added` on the clipboard after the text that was there.
fn append(copied: Result<Option<Copied>>, added: &str, cx: &mut App) -> Result<()> {
    let text = match copied? {
        Some(Copied::Text { text, .. }) => format!("{text}\n{added}"),
        _ => added.to_string(),
    };
    let contents = Contents::Text {
        text: text.into(),
        html: None,
        rtf: None,
    };
    app::write_clipboard(&contents, cx)
}

/// Lets the user move the window by an empty part of it.
fn drags_window(element: Div) -> Div {
    // Other systems move it themselves, whatever the user drags it with.
    #[cfg(target_os = "macos")]
    let element = element.child(on_gesture(|event: &TouchDragEvent, window, cx| {
        window.prevent_default();
        touch::drag_window(event, window, cx);
    }));
    element
        // Windows asks which parts these are, others are told when to start.
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, |_, window, _| {
            window.prevent_default();
            window.start_window_move();
        })
}

/// The shadow around a window that the desktop does not decorate. The window
/// can be resized by it.
const SHADOW: Pixels = px(12.);
const CORNER: Pixels = px(12.);

/// How round the corners are, when Magpie has to draw them.
fn corner(window: &Window) -> Option<Pixels> {
    match window.window_decorations() {
        Decorations::Client { tiling } if !tiling.is_tiled() => Some(CORNER),
        _ => None,
    }
}

/// Gives `content` round corners, a shadow, and edges to resize the window by
/// where the desktop leaves that to applications.
fn framed(content: Div, window: &mut Window, theme: &Theme) -> Div {
    let Some(corner) = corner(window) else {
        window.set_client_inset(px(0.));
        return content;
    };
    window.set_client_inset(SHADOW);
    let shadow = BoxShadow::new(px(0.), px(2.), black().opacity(0.35)).blur_radius(SHADOW / 2.);
    div()
        .size_full()
        .relative()
        .p(SHADOW)
        .child(
            content
                .rounded(corner)
                .border_1()
                .border_color(theme.border)
                .shadow(vec![shadow]),
        )
        .children(EDGES.map(|(edge, cursor)| {
            let handle = div().absolute().occlude().cursor(cursor);
            let wide = SHADOW * 2.;
            match edge {
                ResizeEdge::Top => handle.top_0().left(wide).right(wide).h(SHADOW),
                ResizeEdge::Bottom => handle.bottom_0().left(wide).right(wide).h(SHADOW),
                ResizeEdge::Left => handle.left_0().top(wide).bottom(wide).w(SHADOW),
                ResizeEdge::Right => handle.right_0().top(wide).bottom(wide).w(SHADOW),
                ResizeEdge::TopLeft => handle.top_0().left_0().size(SHADOW * 1.5),
                ResizeEdge::TopRight => handle.top_0().right_0().size(SHADOW * 1.5),
                ResizeEdge::BottomLeft => handle.bottom_0().left_0().size(SHADOW * 1.5),
                ResizeEdge::BottomRight => handle.bottom_0().right_0().size(SHADOW * 1.5),
            }
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                window.start_window_resize(edge);
            })
        }))
}

const EDGES: [(ResizeEdge, CursorStyle); 8] = [
    (ResizeEdge::Top, CursorStyle::ResizeUpDown),
    (ResizeEdge::Bottom, CursorStyle::ResizeUpDown),
    (ResizeEdge::Left, CursorStyle::ResizeLeftRight),
    (ResizeEdge::Right, CursorStyle::ResizeLeftRight),
    (ResizeEdge::TopLeft, CursorStyle::ResizeUpLeftDownRight),
    (ResizeEdge::BottomRight, CursorStyle::ResizeUpLeftDownRight),
    (ResizeEdge::TopRight, CursorStyle::ResizeUpRightDownLeft),
    (ResizeEdge::BottomLeft, CursorStyle::ResizeUpRightDownLeft),
];

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme(cx);
        let covered = self.overlay.is_some() || self.page != Page::History;
        let changed = self
            .preview
            .update(cx, |preview, cx| preview.set_covered(covered, cx));
        let page = match self.page {
            Page::History => {
                // Laying out a long text takes a while, so the preview stays as
                // it is while only the list moves.
                let preview = if changed {
                    self.preview.clone().into_any_element()
                } else {
                    let style = StyleRefinement::default().size_full();
                    self.preview.clone().cached(style).into_any_element()
                };
                self.render_history(preview, window, cx).into_any_element()
            }
            Page::Settings(tab) => self.render_settings(tab, cx).into_any_element(),
        };
        let content = div()
            .key_context(match self.page {
                Page::History => "Magpie",
                // The keyboard is with the window itself there.
                Page::Settings(_) => "Magpie Settings",
            })
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme.background)
            .text_color(theme.text)
            .text_size(px(13.))
            .line_height(px(18.))
            .on_action(cx.listener(|this, _: &Previous, window, cx| this.step(-1, window, cx)))
            .on_action(cx.listener(|this, _: &Next, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousPage, window, cx| {
                this.step(-PAGE_ROWS, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextPage, window, cx| {
                this.step(PAGE_ROWS, window, cx);
            }))
            .on_action(cx.listener(|this, _: &First, window, cx| {
                this.step(isize::MIN, window, cx);
            }))
            .on_action(cx.listener(|this, _: &Last, window, cx| {
                this.step(isize::MAX, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextKind, window, cx| this.step_kind(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousKind, window, cx| {
                this.step_kind(-1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| this.confirm(window, cx)))
            .on_action(cx.listener(|this, _: &Save, window, cx| this.save(window, cx)))
            .on_action(cx.listener(|this, _: &CopySelection, _, cx| this.copy_selection(cx)))
            .on_action(cx.listener(|this, _: &UndoDelete, window, cx| {
                this.undo_delete(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleFilter, window, cx| {
                this.toggle_filter(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleActions, window, cx| {
                this.toggle_actions(window, cx);
            }))
            .on_action(cx.listener(|this, action: &Run, window, cx| {
                this.run_on_found(action.0, window, cx);
            }))
            .on_action(cx.listener(|this, action: &QuickPaste, window, cx| {
                this.quick_paste(action.0, window, cx);
            }))
            .on_action(cx.listener(|this, _: &Close, window, cx| this.close(window, cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.go_to(Page::Settings(Tab::General), window, cx);
            }))
            .on_action(cx.listener(|_, _: &CloseWindow, window, cx| app::close(window, cx)))
            .on_modifiers_changed(cx.listener(|this, event, _, cx| {
                this.modifiers_changed(event, cx);
            }))
            .child(page)
            .children(self.render_overlay(window, cx))
            .children(self.render_toast(cx));
        framed(content, window, &theme)
    }
}
