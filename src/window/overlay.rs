//! What opens on top of the list: the filter, the action panel, the dialogs,
//! and the messages at the bottom.

use gpui::{
    AnyElement, App, Context, Div, Entity, FocusHandle, Focusable, FontWeight, IntoElement,
    MouseButton, ScrollHandle, SharedString, Stateful, Subscription, Window, div, prelude::*, px,
};
use lucide_icons::Icon;

use super::list::kind_icon;
use super::settings::Choice;
use super::{MainWindow, Offer, Page};
use crate::app::{magpie, open_permissions, strings};
use crate::commands::{Command, GROUPS};
use crate::preview::grouped;
use crate::search::fold;
use crate::store::{Contents, Detail, Kind};
use crate::strings::fill;
use crate::text_field::{Changed, TextField, text_field};
use crate::theme::{Theme, theme};
use crate::widgets::{Tone, appear, button, floating, icon, keeps_focus, key_caps, stands_alone};

pub enum Overlay {
    Filter {
        selected: usize,
    },
    /// The menu of a setting, below what it is set to.
    Choices {
        choice: Choice,
        selected: usize,
    },
    Actions {
        search: Entity<TextField>,
        selected: usize,
        scroll: ScrollHandle,
        _subscription: Subscription,
    },
    Edit {
        id: i64,
        field: Entity<TextField>,
        original: SharedString,
        problem: Option<&'static str>,
        _subscription: Subscription,
    },
    Rename {
        id: i64,
        field: Entity<TextField>,
    },
    Clear {
        focus: FocusHandle,
    },
}

/// Every choice of the filter, `None` for all kinds.
fn filters() -> impl Iterator<Item = Option<Kind>> {
    [None].into_iter().chain(Kind::ALL.into_iter().map(Some))
}

pub(super) fn menu_item(
    id: impl Into<gpui::ElementId>,
    selected: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let hover = theme.hover;
    keeps_focus(div().id(id))
        .h(px(32.))
        .px(px(9.))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(10.))
        .rounded(px(7.))
        .when(selected, |this| this.bg(theme.active))
        .when(!selected, |this| this.hover(move |this| this.bg(hover)))
}

impl MainWindow {
    pub(super) fn toggle_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.overlay, Some(Overlay::Filter { .. })) {
            self.close_overlay(window, cx);
            return;
        }
        self.close_overlay(window, cx);
        let selected = filters().position(|kind| kind == self.kind).unwrap_or(0);
        self.overlay = Some(Overlay::Filter { selected });
        cx.notify();
    }

    pub(super) fn toggle_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.overlay, Some(Overlay::Actions { .. })) {
            self.close_overlay(window, cx);
        } else {
            self.open_actions(window, cx);
        }
    }

    pub(super) fn open_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_entry().is_none() || self.page != Page::History {
            return;
        }
        let search = cx.new(|cx| TextField::new(false, window, cx));
        window.focus(&search.focus_handle(cx), cx);
        let subscription = cx.subscribe(&search, |this, _, _: &Changed, cx| {
            if let Some(Overlay::Actions { selected, .. }) = &mut this.overlay {
                *selected = 0;
            }
            cx.notify();
        });
        self.overlay = Some(Overlay::Actions {
            search,
            selected: 0,
            scroll: ScrollHandle::new(),
            _subscription: subscription,
        });
        cx.notify();
    }

    pub(super) fn open_editor(
        &mut self,
        detail: &Detail,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Contents::Text { text, .. } = &detail.contents else {
            return;
        };
        let field = cx.new(|cx| {
            let mut field = TextField::new(true, window, cx);
            field.set_text(text.clone(), cx);
            field.select_range(0..0, cx);
            field
        });
        window.focus(&field.focus_handle(cx), cx);
        let subscription = cx.subscribe(&field, |this, _, _: &Changed, cx| {
            if let Some(Overlay::Edit { problem, .. }) = &mut this.overlay {
                *problem = None;
            }
            cx.notify();
        });
        self.overlay = Some(Overlay::Edit {
            id: detail.id,
            field,
            original: text.clone(),
            problem: None,
            _subscription: subscription,
        });
        cx.notify();
    }

    pub(super) fn open_rename(
        &mut self,
        detail: &Detail,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = detail.name.clone().unwrap_or_default();
        let field = cx.new(|cx| {
            let mut field = TextField::new(false, window, cx);
            let length = name.len();
            field.set_text(name, cx);
            field.select_range(0..length, cx);
            field
        });
        window.focus(&field.focus_handle(cx), cx);
        self.overlay = Some(Overlay::Rename {
            id: detail.id,
            field,
        });
        cx.notify();
    }

    pub(super) fn open_clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.overlay = Some(Overlay::Clear { focus });
        cx.notify();
    }

    /// Whether closing would lose what the user has typed.
    pub fn has_unsaved_text(&self, cx: &App) -> bool {
        match &self.overlay {
            Some(Overlay::Edit {
                field, original, ..
            }) => field.read(cx).text() != original,
            _ => false,
        }
    }

    pub(super) fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = None;
        let focus = match self.page {
            Page::History => self.search.focus_handle(cx),
            Page::Settings(_) => self.focus.clone(),
        };
        window.focus(&focus, cx);
        cx.notify();
    }

    /// The commands of the action panel that match what is typed there.
    fn commands(&self, search: &Entity<TextField>, cx: &App) -> Vec<Vec<(Command, SharedString)>> {
        let Some(detail) = self.preview.read(cx).detail().cloned() else {
            return Vec::new();
        };
        let subject = self.subject(&detail, cx);
        let strings = strings(cx);
        let query = fold(search.read(cx).text().trim());
        GROUPS
            .iter()
            .map(|group| {
                group
                    .iter()
                    .filter(|command| command.is_available(&subject))
                    .map(|command| (*command, command.label(&subject, strings)))
                    .filter(|(_, label)| {
                        let label = fold(label);
                        query.split_whitespace().all(|word| label.contains(word))
                    })
                    .collect::<Vec<_>>()
            })
            .filter(|group| !group.is_empty())
            .collect()
    }

    pub(super) fn step_in_overlay(&mut self, by: isize, cx: &mut Context<Self>) {
        let count = match &self.overlay {
            Some(Overlay::Filter { .. }) => filters().count(),
            Some(Overlay::Choices { choice, .. }) => choice.count(),
            Some(Overlay::Actions { search, .. }) => {
                self.commands(search, cx).iter().map(Vec::len).sum()
            }
            _ => 0,
        };
        if let Some(
            Overlay::Filter { selected }
            | Overlay::Choices { selected, .. }
            | Overlay::Actions { selected, .. },
        ) = &mut self.overlay
            && count > 0
        {
            *selected = match by {
                // Single steps go around, larger ones stop at the ends.
                -1 | 1 => (*selected as isize + by).rem_euclid(count as isize) as usize,
                by => selected.saturating_add_signed(by).min(count - 1),
            };
            cx.notify();
        }
        self.scroll_to_command(cx);
    }

    fn scroll_to_command(&self, cx: &App) {
        let Some(Overlay::Actions {
            search,
            selected,
            scroll,
            ..
        }) = &self.overlay
        else {
            return;
        };
        // The lines between the groups are children of the list too.
        let mut before = 0;
        let mut lines = 0;
        for group in self.commands(search, cx) {
            before += group.len();
            if before > *selected {
                break;
            }
            lines += 1;
        }
        scroll.scroll_to_item(selected + lines);
    }

    pub(super) fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.overlay {
            Some(Overlay::Filter { selected }) => {
                let kind = filters().nth(*selected).flatten();
                self.set_kind(kind, window, cx);
            }
            Some(Overlay::Choices { choice, selected }) => {
                self.choose(*choice, *selected, window, cx);
            }
            Some(Overlay::Actions {
                search, selected, ..
            }) => {
                let command = self
                    .commands(search, cx)
                    .into_iter()
                    .flatten()
                    .nth(*selected);
                if let Some((command, _)) = command {
                    self.run(command, window, cx);
                }
            }
            Some(Overlay::Rename { id, field }) => {
                let (id, name) = (*id, field.read(cx).text().trim().to_string());
                self.close_overlay(window, cx);
                let renamed = self
                    .library
                    .update(cx, |library, cx| library.rename(id, &name, cx));
                match renamed {
                    Ok(()) => self.toast(strings(cx).renamed, cx),
                    Err(error) => self.fail(&error, cx),
                }
            }
            Some(Overlay::Clear { .. }) => {
                self.close_overlay(window, cx);
                self.clear_history(cx);
            }
            // Enter starts a new line there.
            Some(Overlay::Edit { .. }) | None => {}
        }
    }

    pub(super) fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Overlay::Edit { id, field, .. }) = &self.overlay else {
            self.confirm(window, cx);
            return;
        };
        let (id, text) = (*id, field.read(cx).text().clone());
        let saved = self
            .library
            .update(cx, |library, cx| library.set_text(id, &text, cx));
        match saved {
            Ok(true) => {
                self.close_overlay(window, cx);
                self.toast(strings(cx).updated, cx);
            }
            Ok(false) => {
                let message = strings(cx).same_text;
                if let Some(Overlay::Edit { problem, .. }) = &mut self.overlay {
                    *problem = Some(message);
                }
                cx.notify();
            }
            Err(error) => self.fail(&error, cx),
        }
    }

    pub(super) fn clear_history(&mut self, cx: &mut Context<Self>) {
        let cleared = self.library.update(cx, |library, cx| {
            library.change(|store| Ok((store.clear()?, true)), cx)
        });
        cx.spawn(async move |this, cx| {
            let cleared = cleared.await;
            this.update(cx, |this, cx| match cleared {
                Ok(()) => this.toast(strings(cx).cleared, cx),
                Err(error) => this.fail(&error, cx),
            })
        })
        .detach_and_log_err(cx);
    }

    pub(super) fn render_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let theme = theme(cx);
        let is_dialog = matches!(
            self.overlay,
            Some(Overlay::Edit { .. } | Overlay::Rename { .. } | Overlay::Clear { .. })
        );
        let content = match self.overlay.as_ref()? {
            Overlay::Filter { selected } => self.render_filter(*selected, cx),
            // The settings draw it where it belongs, above this.
            Overlay::Choices { .. } => gpui::Empty.into_any_element(),
            Overlay::Actions {
                search,
                selected,
                scroll,
                ..
            } => {
                let scroll = scroll.clone();
                self.render_actions(search.clone(), *selected, &scroll, window, cx)
            }
            Overlay::Edit { field, problem, .. } => {
                self.render_editor(field.clone(), *problem, window, cx)
            }
            Overlay::Rename { field, .. } => self.render_rename(field.clone(), window, cx),
            Overlay::Clear { focus } => self.render_clear(focus.clone(), cx),
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .when(is_dialog, |this| {
                    this.key_context("Dialog")
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(gpui::black().opacity(if theme.dark { 0.4 } else { 0.18 }))
                })
                .when(!is_dialog, |this| this.key_context("Menu"))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        window.prevent_default();
                        if !this.has_unsaved_text(cx) {
                            this.close_overlay(window, cx);
                        }
                    }),
                )
                .child(content)
                .into_any_element(),
        )
    }

    fn render_filter(&self, selected: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = theme(cx);
        let strings = strings(cx);
        let items = filters().enumerate().map(|(index, kind)| {
            let label = kind.map_or(strings.all_kinds, |kind| strings.kind(kind));
            menu_item(("kind", index), index == selected, &theme)
                .child(icon(
                    kind.map_or(Icon::Layers, kind_icon),
                    15.,
                    theme.secondary,
                ))
                .child(div().flex_1().child(label))
                .when(kind == self.kind, |this| {
                    this.child(icon(Icon::Check, 14., theme.accent))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.set_kind(kind, window, cx);
                }))
        });
        let menu = stands_alone(floating(&theme))
            .w(px(204.))
            .p(px(6.))
            .flex()
            .flex_col()
            .children(items);
        div()
            .absolute()
            .top(px(48.))
            .right(px(12.))
            .child(appear(menu, "filter-menu", -6.))
            .into_any_element()
    }

    fn render_actions(
        &self,
        search: Entity<TextField>,
        selected: usize,
        scroll: &ScrollHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme(cx);
        let strings = strings(cx);
        let groups = self.commands(&search, cx);
        let is_empty = groups.is_empty();
        let mut index = 0;
        let mut items: Vec<AnyElement> = Vec::new();
        for (position, group) in groups.into_iter().enumerate() {
            if position > 0 {
                let line = div()
                    .h(px(1.))
                    .flex_none()
                    .mx(px(6.))
                    .my(px(5.))
                    .bg(theme.border);
                items.push(line.into_any_element());
            }
            for (command, label) in group {
                let color = if command.is_dangerous() {
                    theme.danger
                } else {
                    theme.text
                };
                let mark = if command.is_dangerous() {
                    theme.danger
                } else {
                    theme.secondary
                };
                let item = menu_item(("command", index), index == selected, &theme)
                    .text_color(color)
                    .child(icon(command.icon(), 15., mark))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .children(command.keys().map(|keys| key_caps(keys, &theme)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.run(command, window, cx);
                    }));
                items.push(item.into_any_element());
                index += 1;
            }
        }
        let field = text_field(&search, strings.search_actions, Some(1), window, cx);
        let panel = stands_alone(floating(&theme))
            .w(px(336.))
            .max_h(window.viewport_size().height - px(62.))
            .flex()
            .flex_col()
            .child(
                div()
                    .id("commands")
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(scroll)
                    .p(px(6.))
                    .flex()
                    .flex_col()
                    .children(items)
                    .when(is_empty, |this| {
                        this.child(
                            div()
                                .py(px(18.))
                                .text_center()
                                .text_color(theme.tertiary)
                                .child(strings.no_action),
                        )
                    }),
            )
            .child(
                div()
                    .h(px(42.))
                    .flex_none()
                    .px(px(14.))
                    .flex()
                    .items_center()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(field),
            );
        div()
            .absolute()
            .bottom(px(48.))
            .right(px(10.))
            .child(appear(panel, "action-panel", 8.))
            .into_any_element()
    }

    fn dialog(&self, width: f32, title: &'static str, theme: &Theme) -> Div {
        // Clicks inside must not reach the backdrop, which closes the dialog.
        floating(theme)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .w(px(width))
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .text_size(px(15.))
                    .line_height(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
    }

    fn dialog_buttons(&self, confirm: &'static str, tone: Tone, cx: &mut Context<Self>) -> Div {
        let this = cx.entity();
        let other = this.clone();
        div()
            .flex()
            .flex_none()
            .justify_end()
            .gap(px(8.))
            .child(button(
                "cancel",
                strings(cx).cancel,
                Tone::Plain,
                cx,
                move |_, window, cx| {
                    this.update(cx, |this, cx| this.close_overlay(window, cx));
                },
            ))
            .child(button(
                "confirm",
                confirm,
                tone,
                cx,
                move |_, window, cx| {
                    other.update(cx, |this, cx| this.save(window, cx));
                },
            ))
    }

    fn render_editor(
        &self,
        field: Entity<TextField>,
        problem: Option<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme(cx);
        let strings = strings(cx);
        let (characters, lines) = {
            let text = field.read(cx).text();
            (
                grouped(text.chars().count()),
                grouped(text.lines().count().max(1)),
            )
        };
        let size = window.viewport_size();
        let rows = ((f32::from(size.height) - 230.) / 20.).clamp(6., 22.) as usize;
        let width = (f32::from(size.width) - 80.).min(680.);
        let editor = text_field(&field, "", Some(rows), window, cx);
        let dialog = self
            .dialog(width, strings.edit, &theme)
            .child(
                div()
                    .h(px(rows as f32 * 20. + 20.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(theme.raised)
                    .border_1()
                    .border_color(theme.border)
                    .overflow_hidden()
                    .font_family(crate::preview::MONOSPACE)
                    .text_size(px(12.))
                    .line_height(px(20.))
                    .child(editor),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(if problem.is_some() {
                                theme.danger
                            } else {
                                theme.tertiary
                            })
                            .child(match problem {
                                Some(problem) => SharedString::from(problem),
                                None => fill(strings.characters_and_lines, &[&characters, &lines])
                                    .into(),
                            }),
                    )
                    .child(self.dialog_buttons(strings.save, Tone::Accent, cx)),
            );
        appear(dialog, "editor", 10.)
    }

    fn render_rename(
        &self,
        field: Entity<TextField>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = theme(cx);
        let strings = strings(cx);
        let input = text_field(&field, strings.name_placeholder, Some(1), window, cx);
        let dialog = self
            .dialog(400., strings.rename, &theme)
            .child(
                div()
                    .h(px(36.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded(px(8.))
                    .bg(theme.raised)
                    .border_1()
                    .border_color(theme.border)
                    .child(input),
            )
            .child(self.dialog_buttons(strings.save, Tone::Accent, cx));
        appear(dialog, "rename", 10.)
    }

    fn render_clear(&self, focus: FocusHandle, cx: &mut Context<Self>) -> AnyElement {
        let theme = theme(cx);
        let strings = strings(cx);
        let dialog = self
            .dialog(360., strings.clear_title, &theme)
            .track_focus(&focus)
            .child(
                div()
                    .text_color(theme.secondary)
                    .child(strings.clear_message),
            )
            .child(self.dialog_buttons(strings.clear, Tone::Danger, cx));
        appear(dialog, "clear", 10.)
    }

    pub(super) fn render_toast(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = theme(cx);
        let toast = self.toast.as_ref()?;
        let (mark, color) = if toast.failed {
            (Icon::CircleAlert, theme.danger)
        } else {
            (Icon::CircleCheck, theme.accent)
        };
        let content = floating(&theme)
            .max_w(px(520.))
            .px(px(12.))
            .py(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(icon(mark, 15., color))
            .child(div().min_w_0().child(toast.text.clone()))
            .children(toast.offer.clone().map(|offer| {
                let button = keeps_focus(div().id("offer"))
                    .flex_none()
                    .ml(px(4.))
                    .h(px(24.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(6.))
                    .hover(|this| this.bg(theme.hover))
                    .font_weight(FontWeight::MEDIUM);
                match offer {
                    Offer::PutBack(_) => button
                        .child(strings(cx).undo)
                        .child(key_caps("secondary-z", &theme))
                        .on_click(cx.listener(|this, _, window, cx| this.undo_delete(window, cx))),
                    Offer::OpenPermissions => button
                        .bg(theme.key)
                        .child(strings(cx).go_allow)
                        .on_click(|_, window, cx| {
                            open_permissions("Privacy_Accessibility", window, cx);
                        }),
                }
            }));
        Some(
            div()
                .absolute()
                .bottom(px(54.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(appear(content, ("toast", toast.id), 8.))
                .into_any_element(),
        )
    }
}

/// The names of applications by their ids, as far as the history knows them.
pub fn app_name(id: &str, cx: &App) -> SharedString {
    let library = magpie(cx).library.read(cx);
    library
        .entries()
        .iter()
        .filter_map(|entry| entry.app.as_ref())
        .find(|app| app.id == id)
        .map_or_else(|| id.to_string().into(), |app| app.name.clone())
}
