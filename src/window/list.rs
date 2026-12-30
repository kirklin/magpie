//! The search field, the list of entries with the preview next to it, and the
//! bar below them.

use std::ops::Range;
use std::sync::Arc;

use chrono::{DateTime, Local};
use gpui::{
    AnyElement, App, Context, Div, FontWeight, HighlightStyle, IntoElement, LongPressEvent,
    MouseButton, ObjectFit, SharedString, StyledText, TouchPhase, Window, div, img, prelude::*, px,
    uniform_list,
};
use lucide_icons::Icon;

use super::{MainWindow, Page, Tab, corner, drags_window};
use crate::app::{logo, magpie, strings, target_name};
use crate::color::Color;
use crate::commands::Command;
use crate::images::{Loaded, Source};
use crate::preview::{day_name, grouped};
use crate::search::Hit;
use crate::store::{Entry, Kind};
use crate::strings::fill;
use crate::text_field::text_field;
use crate::theme::theme;
use crate::widgets::{
    cap, empty, icon, keeps_focus, key_caps, on_gesture, scroll_thumb, stands_alone,
};

const LIST_WIDTH: f32 = 332.;
const ROW_HEIGHT: f32 = 40.;
const MARK_SIZE: f32 = 26.;
/// A match further into a title than this would be cut off.
const LEAD: usize = 22;

pub enum Row {
    Heading(SharedString),
    /// The index of a hit.
    Entry(usize),
}

pub fn kind_icon(kind: Kind) -> Icon {
    match kind {
        Kind::Text => Icon::AlignLeft,
        Kind::Image => Icon::Image,
        Kind::File => Icon::File,
        Kind::Url => Icon::Link,
        Kind::Color => Icon::Palette,
        Kind::Code => Icon::CodeXml,
        Kind::Email => Icon::Mail,
    }
}

/// The hits under headings: by day, or all in one group when they are the
/// results of a search.
pub fn group(hits: &[Hit], searching: bool, now: DateTime<Local>, cx: &App) -> Vec<Row> {
    let strings = strings(cx);
    let language = magpie(cx).settings.language;
    let mut rows = Vec::with_capacity(hits.len() + 16);
    if searching {
        if !hits.is_empty() {
            let count = grouped(hits.len());
            rows.push(Row::Heading(fill(strings.results, &[&count]).into()));
        }
        rows.extend((0..hits.len()).map(Row::Entry));
        return rows;
    }
    // `None` stands for the pinned entries.
    let mut current = None;
    for (index, hit) in hits.iter().enumerate() {
        let day = hit
            .entry
            .pinned
            .is_none()
            .then(|| hit.entry.used.date_naive());
        if current != Some(day) {
            current = Some(day);
            rows.push(Row::Heading(match day {
                Some(day) => day_name(day, now.date_naive(), strings, language),
                None => strings.pinned.into(),
            }));
        }
        rows.push(Row::Entry(index));
    }
    rows
}

/// The title from shortly before the first match on, if that is far inside.
fn excerpt(title: &str, ranges: &[Range<usize>]) -> (SharedString, Vec<Range<usize>>) {
    const BEFORE: usize = 8;
    let cut = ranges.first().and_then(|first| {
        let before = title[..first.start].chars().count();
        (before > LEAD).then(|| {
            let at = title
                .char_indices()
                .nth(before - BEFORE)
                .map_or(0, |(at, _)| at);
            // Preferably from the start of a word on.
            let word = title[at..first.start].find(' ').map(|space| at + space + 1);
            word.filter(|word| *word < first.start).unwrap_or(at)
        })
    });
    match cut {
        None => (title.to_string().into(), ranges.to_vec()),
        Some(cut) => {
            let shift = |at: usize| at - cut + '…'.len_utf8();
            let ranges = ranges
                .iter()
                .map(|range| shift(range.start)..shift(range.end));
            (format!("…{}", &title[cut..]).into(), ranges.collect())
        }
    }
}

impl MainWindow {
    pub(super) fn render_history(
        &mut self,
        preview: AnyElement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = theme(cx);
        let enlarged = self.enlarged;
        div()
            .key_context("History")
            .size_full()
            .flex()
            .flex_col()
            .child(self.render_search(window, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(!enlarged, |this| {
                        this.child(
                            div()
                                .w(px(LIST_WIDTH))
                                .flex_none()
                                .h_full()
                                .border_r_1()
                                .border_color(theme.border)
                                .child(self.render_list(cx)),
                        )
                    })
                    .child(div().flex_1().min_w_0().h_full().child(preview)),
            )
            .child(self.render_footer(window, cx))
    }

    fn render_search(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let theme = theme(cx);
        let strings = strings(cx);
        let label = self
            .kind
            .map_or(strings.all_kinds, |kind| strings.kind(kind));
        let field = text_field(
            &self.search,
            strings.search_placeholder,
            Some(1),
            window,
            cx,
        );
        drags_window(div())
            .h(px(54.))
            .flex_none()
            .pl(px(18.))
            .pr(px(12.))
            .flex()
            .items_center()
            .gap(px(11.))
            .border_b_1()
            .border_color(theme.border)
            .child(icon(Icon::Search, 17., theme.tertiary))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(16.))
                    .line_height(px(24.))
                    .child(field),
            )
            .child(
                stands_alone(div().id("filter"))
                    .h(px(28.))
                    .px(px(10.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .rounded(px(7.))
                    .bg(if self.kind.is_some() {
                        theme.accent.opacity(0.18)
                    } else {
                        theme.raised
                    })
                    .hover(|this| this.bg(theme.active))
                    .text_size(px(12.))
                    .text_color(if self.kind.is_some() {
                        theme.text
                    } else {
                        theme.secondary
                    })
                    .child(icon(
                        self.kind.map_or(Icon::ListFilter, kind_icon),
                        13.,
                        theme.secondary,
                    ))
                    .child(label)
                    .child(icon(Icon::ChevronDown, 12., theme.tertiary))
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_filter(window, cx))),
            )
    }

    fn render_list(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = theme(cx);
        let strings = strings(cx);
        if self.hits.is_empty() {
            if self.searching.is_some() {
                return div().into_any_element();
            }
            let filtered = self.kind.is_some() || !self.search.read(cx).text().trim().is_empty();
            let (mark, title, hint) = if filtered {
                (Icon::SearchX, strings.no_match, strings.no_match_hint)
            } else {
                (
                    Icon::Clipboard,
                    strings.history_empty,
                    strings.history_empty_hint,
                )
            };
            return empty(mark, title, hint, &theme).into_any_element();
        }
        let handle = self.scroll.0.borrow().base_handle.clone();
        div()
            .relative()
            .size_full()
            .child(
                uniform_list(
                    "entries",
                    self.rows.len(),
                    cx.processor(|this, range: Range<usize>, window, cx| {
                        range.map(|row| this.render_row(row, window, cx)).collect()
                    }),
                )
                .track_scroll(&self.scroll)
                .size_full()
                .px(px(8.))
                .pb(px(8.)),
            )
            .child(scroll_thumb(&handle, &theme))
            .into_any_element()
    }

    fn render_row(&mut self, row: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = theme(cx);
        let index = match &self.rows[row] {
            Row::Heading(title) => {
                return div()
                    .h(px(ROW_HEIGHT))
                    .px(px(8.))
                    .pb(px(6.))
                    .flex()
                    .items_end()
                    .text_size(px(11.))
                    .line_height(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.tertiary)
                    .child(title.clone())
                    .into_any_element();
            }
            Row::Entry(index) => *index,
        };
        let hit = &self.hits[index];
        let entry = hit.entry.clone();
        let selected = index == self.selected;
        let (title, ranges) = excerpt(&entry.title, &hit.ranges);
        let highlights = ranges.into_iter().map(|range| {
            let style = HighlightStyle {
                background_color: Some(theme.mark),
                ..HighlightStyle::default()
            };
            (range, style)
        });
        let title = if title.is_empty() {
            div()
                .text_color(theme.tertiary)
                .child(strings(cx).empty_text)
        } else {
            div().child(StyledText::new(title).with_highlights(highlights))
        };
        let badge = (self.badges && index < 9).then(|| cap(format!("{}", index + 1), &theme));
        keeps_focus(div().id(("entry", entry.id as u64)))
            .w_full()
            .h(px(ROW_HEIGHT))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(8.))
            .when(selected, |this| this.bg(theme.active))
            .when(!selected, |this| this.hover(|this| this.bg(theme.hover)))
            .child(self.render_mark(&entry, window, cx))
            .child(title.flex_1().min_w_0().truncate())
            .when(entry.pinned.is_some(), |this| {
                this.child(icon(Icon::Pin, 11., theme.tertiary))
            })
            .children(badge)
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    if this.selected != index {
                        this.pick(index, window, cx);
                    }
                    if event.click_count() == 2 {
                        this.double_click(window, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    window.prevent_default();
                    this.pick(index, window, cx);
                    this.open_actions(window, cx);
                }),
            )
            // A finger that stays there does the same.
            .child(on_gesture(cx.listener(
                move |this, event: &LongPressEvent, window, cx| {
                    if event.phase == TouchPhase::Started {
                        window.prevent_default();
                        this.pick(index, window, cx);
                        this.open_actions(window, cx);
                    }
                },
            )))
            .into_any_element()
    }

    /// What stands for the entry: its own picture or color, or the icon of its
    /// kind.
    fn render_mark(&self, entry: &Arc<Entry>, window: &Window, cx: &mut Context<Self>) -> Div {
        let theme = theme(cx);
        let edge = (MARK_SIZE * window.scale_factor()) as u32;
        let tile = div()
            .size(px(MARK_SIZE))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .overflow_hidden();
        if entry.kind == Kind::Color
            && let Some(color) = Color::parse(entry.body.trim())
        {
            return tile
                .border_1()
                .border_color(theme.border)
                .bg(gpui::Hsla::from(color));
        }
        let source = match (&entry.image, &entry.files) {
            (Some(image), _) => {
                let path = self.library.read(cx).store.thumbnail(image);
                Some((Source::Picture(path.into()), ObjectFit::Cover))
            }
            (_, Some((path, _))) => Some((Source::File(path.clone()), ObjectFit::Contain)),
            _ => None,
        };
        if let Some((source, fit)) = source {
            let picture = self
                .images
                .update(cx, |images, cx| images.get(source, edge, cx));
            match picture {
                Loaded::Ready(picture) => {
                    let picture = img(picture.image)
                        .size(px(MARK_SIZE))
                        .rounded(px(6.))
                        .object_fit(fit);
                    return tile.child(picture);
                }
                Loaded::Pending => return tile,
                Loaded::Failed => {}
            }
        }
        tile.bg(theme.key)
            .child(icon(kind_icon(entry.kind), 14., theme.secondary))
    }

    fn render_footer(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        let theme = theme(cx);
        let strings = strings(cx);
        let paused = magpie(cx).paused;
        let paste = match target_name(cx) {
            Some(target) => fill(strings.paste_to, &[&target]).into(),
            None => SharedString::from(strings.paste),
        };
        let action = |id: &'static str, label: SharedString, keys: &str| {
            stands_alone(div().id(id))
                .h(px(28.))
                .pl(px(9.))
                .pr(px(5.))
                .flex()
                .items_center()
                .gap(px(7.))
                .rounded(px(7.))
                .hover(|this| this.bg(theme.hover))
                .child(div().min_w_0().max_w(px(220.)).truncate().child(label))
                .child(key_caps(keys, &theme))
        };
        let divider = || div().w(px(1.)).h(px(14.)).flex_none().bg(theme.border);
        drags_window(div())
            .h(px(42.))
            .flex_none()
            .pl(px(8.))
            .pr(px(8.))
            .flex()
            .items_center()
            .gap(px(4.))
            .bg(theme.footer)
            .border_t_1()
            .border_color(theme.border)
            .text_size(px(12.))
            .text_color(theme.secondary)
            .when_some(corner(window), |this, corner| this.rounded_b(corner))
            .child(
                stands_alone(div().id("about"))
                    .h(px(28.))
                    .px(px(7.))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .rounded(px(7.))
                    .hover(|this| this.bg(theme.hover))
                    .text_color(theme.text)
                    .font_weight(FontWeight::MEDIUM)
                    .child(img(logo()).size(px(20.)).flex_none())
                    .child("Magpie")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.go_to(Page::Settings(Tab::About), window, cx);
                    })),
            )
            .when(paused, |this| {
                this.child(
                    stands_alone(div().id("paused"))
                        .h(px(24.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .rounded(px(6.))
                        .bg(theme.danger.opacity(0.16))
                        .text_color(theme.danger)
                        .child(icon(Icon::Pause, 11., theme.danger))
                        .child(strings.paused)
                        .on_click(|_, _, cx| crate::app::set_paused(false, cx)),
                )
            })
            .when(magpie(cx).update.offer().is_some(), |this| {
                this.child(
                    stands_alone(div().id("update"))
                        .h(px(24.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .rounded(px(6.))
                        .bg(theme.accent.opacity(0.16))
                        .text_color(theme.accent)
                        .child(icon(Icon::ArrowUp, 12., theme.accent))
                        .child(strings.has_update)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.go_to(Page::Settings(Tab::About), window, cx);
                        })),
                )
            })
            .child(div().flex_1())
            .when(!self.hits.is_empty(), |this| {
                this.child(
                    action("paste", paste, "enter")
                        .text_color(theme.text)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.run(Command::Paste, window, cx);
                        })),
                )
                .child(divider())
                .child(
                    action("actions", strings.actions.into(), "secondary-k").on_click(
                        cx.listener(|this, _, window, cx| this.toggle_actions(window, cx)),
                    ),
                )
                .child(divider())
            })
            // Also without entries, as it is the way back to all of them.
            .child(
                action("show-filter", strings.filter.into(), "secondary-f")
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_filter(window, cx))),
            )
            .child(divider())
            .child(
                stands_alone(div().id("settings"))
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.))
                    .hover(|this| this.bg(theme.hover))
                    .child(icon(Icon::Settings, 15., theme.secondary))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.go_to(Page::Settings(Tab::General), window, cx);
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_matches_move_into_view() {
        let (title, ranges) = excerpt("short title", &[0..5, 6..11]);
        assert_eq!((title.as_ref(), ranges), ("short title", vec![0..5, 6..11]));

        let long = "一二三四五六七八九十一二三四五六七八九十一二三四五六七八九十 needle here";
        let at = long.find("needle").unwrap();
        let (title, ranges) = excerpt(long, std::slice::from_ref(&(at..at + 6)));
        assert!(title.starts_with("…四五六七八九十 needle"), "{title}");
        assert_eq!(&title[ranges[0].clone()], "needle");
    }
}
