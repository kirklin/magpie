//! Read-only text of any length that can be selected with the mouse.
//!
//! The text is wrapped once, with cached character widths, and only the rows
//! on screen are shaped and painted.

use std::collections::HashMap;
use std::ops::Range;

use gpui::{
    App, AvailableSpace, Bounds, Context, CursorStyle, DispatchPhase, Element, ElementId, Entity,
    Font, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId, LayoutId,
    LongPressEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    Render, ScrollHandle, ShapedLine, SharedString, Style, TextAlign, TextRun, TouchPhase, Window,
    div, fill, point, prelude::*, px, relative, size,
};
use icu_segmenter::LineSegmenter;
use unicode_segmentation::UnicodeSegmentation;

use crate::theme::theme;
use crate::widgets::scroll_thumb;

const NUMBER_GAP: f32 = 14.;
/// Below the last row.
const BOTTOM: Pixels = px(12.);
/// Layout asks for the height at several widths in every frame.
const WIDTHS: usize = 3;

/// A wrapped row: its text, and the number of the line it begins.
struct Row {
    text: Range<usize>,
    number: Option<u32>,
}

/// The rows of the text at some width.
struct Wrapped {
    width: Pixels,
    gutter: Pixels,
    rows: Vec<Row>,
}

#[derive(Clone, Copy, PartialEq)]
enum Unit {
    Character,
    Word,
    Line,
}

struct Selection {
    /// What the first click selected; it stays selected while dragging.
    anchor: Range<usize>,
    range: Range<usize>,
    unit: Unit,
}

pub struct TextView {
    text: SharedString,
    font: Font,
    size: Pixels,
    line_height: Pixels,
    numbered: bool,
    colors: Vec<(Range<usize>, Hsla)>,
    marks: Vec<Range<usize>>,
    /// Brings the first mark into view once the rows are known.
    reveal_mark: bool,
    /// The last one is on screen.
    wrapped: Vec<Wrapped>,
    selection: Option<Selection>,
    dragging: bool,
    scroll: ScrollHandle,
}

impl TextView {
    pub fn new(text: SharedString, font: Font, size: Pixels, line_height: Pixels) -> Self {
        Self {
            text,
            font,
            size,
            line_height,
            numbered: false,
            colors: Vec::new(),
            marks: Vec::new(),
            reveal_mark: false,
            wrapped: Vec::new(),
            selection: None,
            dragging: false,
            scroll: ScrollHandle::new(),
        }
    }

    /// Shows line numbers.
    pub fn numbered(mut self) -> Self {
        self.numbered = true;
        self
    }

    /// Marks parts of the text and scrolls to the first of them.
    pub fn marked(mut self, marks: Vec<Range<usize>>) -> Self {
        self.reveal_mark = !marks.is_empty();
        self.marks = marks;
        self
    }

    pub fn set_colors(&mut self, colors: Vec<(Range<usize>, Hsla)>, cx: &mut Context<Self>) {
        self.colors = colors;
        cx.notify();
    }

    pub fn selected_text(&self) -> Option<SharedString> {
        let range = self.selection.as_ref()?.range.clone();
        (!range.is_empty()).then(|| self.text[range].to_string().into())
    }

    fn rows(&self) -> &[Row] {
        self.wrapped.last().map_or(&[], |wrapped| &wrapped.rows)
    }

    fn gutter(&self) -> Pixels {
        self.wrapped.last().map_or(px(0.), |wrapped| wrapped.gutter)
    }

    /// Puts the rows at `width` last.
    fn wrap(&mut self, width: Pixels, window: &Window) {
        let known = self
            .wrapped
            .iter()
            .position(|wrapped| wrapped.width == width);
        let wrapped = match known {
            Some(index) => self.wrapped.remove(index),
            None => self.wrapped_at(width, window),
        };
        if self.wrapped.len() == WIDTHS {
            self.wrapped.remove(0);
        }
        self.wrapped.push(wrapped);
    }

    fn wrapped_at(&self, width: Pixels, window: &Window) -> Wrapped {
        let mut gutter = px(0.);
        if self.numbered {
            let digits = (self.text.lines().count().max(1).ilog10() + 1).max(2);
            let digit = self.shape("0".into(), 0..0, gpui::black(), window).width();
            gutter = digit * digits as f32 + px(NUMBER_GAP);
        }
        let room = (width - gutter).max(px(1.));
        let text_system = window.text_system();
        let font = text_system.resolve_font(&self.font);
        let mut widths = HashMap::new();
        let mut width_of = |character: char| {
            // At the start of a line, and so on its own, macOS draws this
            // punctuation at half its width.
            let character = if is_wide_punctuation(character) {
                '中'
            } else {
                character
            };
            *widths
                .entry(character)
                .or_insert_with(|| text_system.layout_width(font, self.size, character))
        };
        let measure = |text: &'static str| {
            // Not a part of the text, so none of its colors apply.
            self.shape(text.into(), 0..0, gpui::black(), window).width()
        };
        let gap = (measure("中a") - measure("中") - measure("a")).max(px(0.));
        let mut rows = Vec::new();
        let mut start = 0;
        for (index, line) in self.text.split_inclusive('\n').enumerate() {
            let text = line.trim_end_matches(['\n', '\r']);
            let mut from = 0;
            let mut number = Some(index as u32 + 1);
            for cut in cuts(text, room, gap, &mut width_of) {
                rows.push(Row {
                    text: start + from..start + cut,
                    number: number.take(),
                });
                from = cut;
            }
            rows.push(Row {
                text: start + from..start + text.len(),
                number,
            });
            start += line.len();
        }
        Wrapped {
            width,
            gutter,
            rows,
        }
    }

    fn reveal_mark(&mut self) {
        if std::mem::take(&mut self.reveal_mark) {
            let row = self.row_of(self.marks[0].start);
            if row > 8 {
                let top = self.line_height * row.saturating_sub(3) as f32;
                self.scroll.set_offset(point(px(0.), -top));
            }
        }
    }

    fn height(&self) -> Pixels {
        self.line_height * self.rows().len() as f32 + BOTTOM
    }

    fn row_of(&self, offset: usize) -> usize {
        self.rows()
            .partition_point(|row| row.text.start <= offset)
            .saturating_sub(1)
    }

    /// Shapes `text`, which is the part of the content at `range` or, when
    /// that is empty, something else in `color`.
    fn shape(
        &self,
        text: SharedString,
        range: Range<usize>,
        color: Hsla,
        window: &Window,
    ) -> ShapedLine {
        let run = |len: usize, color: Hsla| TextRun {
            len,
            font: self.font.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let mut runs = Vec::new();
        let mut at = range.start;
        let first = self
            .colors
            .partition_point(|(span, _)| span.end <= range.start);
        for (span, color_of_span) in &self.colors[first..] {
            if span.start >= range.end {
                break;
            }
            let start = span.start.max(at);
            let end = span.end.min(range.end);
            if start > at {
                runs.push(run(start - at, color));
            }
            if end > start {
                runs.push(run(end - start, *color_of_span));
                at = end;
            }
        }
        let covered: usize = runs.iter().map(|run| run.len).sum();
        if covered < text.len() {
            runs.push(run(text.len() - covered, color));
        }
        window
            .text_system()
            .shape_line(text, self.size, &runs, None)
    }

    fn shape_row(&self, row: usize, color: Hsla, window: &Window) -> ShapedLine {
        let range = self.rows()[row].text.clone();
        self.shape(
            self.text[range.clone()].to_string().into(),
            range,
            color,
            window,
        )
    }

    fn offset_at(&self, position: Point<Pixels>, bounds: Bounds<Pixels>, window: &Window) -> usize {
        let row = ((position.y - bounds.top()) / self.line_height).floor();
        if row < 0. {
            return 0;
        }
        let Some(last) = self.rows().len().checked_sub(1) else {
            return 0;
        };
        if row as usize > last {
            return self.text.len();
        }
        let row = row as usize;
        let x = position.x - bounds.left() - self.gutter();
        self.rows()[row].text.start
            + self
                .shape_row(row, gpui::black(), window)
                .closest_index_for_x(x.max(px(0.)))
    }

    fn unit_at(&self, offset: usize, unit: Unit) -> Range<usize> {
        match unit {
            Unit::Character => offset..offset,
            Unit::Word => {
                let line = self.unit_at(offset, Unit::Line);
                self.text[line.clone()]
                    .split_word_bound_indices()
                    .map(|(at, word)| line.start + at..line.start + at + word.len())
                    .find(|word| offset < word.end)
                    .unwrap_or(offset..offset)
            }
            Unit::Line => {
                let start = self.text[..offset].rfind('\n').map_or(0, |at| at + 1);
                let end = self.text[offset..]
                    .find('\n')
                    .map_or(self.text.len(), |at| offset + at);
                start..end
            }
        }
    }

    fn begin(&mut self, offset: usize, clicks: usize, extend: bool, cx: &mut Context<Self>) {
        self.dragging = true;
        if extend && self.selection.is_some() {
            self.drag_to(offset, cx);
            return;
        }
        let unit = match clicks {
            0 | 1 => Unit::Character,
            2 => Unit::Word,
            _ => Unit::Line,
        };
        let range = self.unit_at(offset, unit);
        self.selection = Some(Selection {
            anchor: range.clone(),
            range,
            unit,
        });
        cx.notify();
    }

    fn drag_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let Some(selection) = &self.selection else {
            return;
        };
        let (unit, anchor) = (selection.unit, selection.anchor.clone());
        let reached = self.unit_at(offset, unit);
        let range = anchor.start.min(reached.start)..anchor.end.max(reached.end);
        self.selection = Some(Selection {
            anchor,
            range,
            unit,
        });
        cx.notify();
    }

    /// Scrolls while the user drags beyond the edge.
    fn follow(&mut self, position: Point<Pixels>) {
        let view = self.scroll.bounds();
        let beyond = if position.y < view.top() {
            position.y - view.top()
        } else if position.y > view.bottom() {
            position.y - view.bottom()
        } else {
            return;
        };
        let offset = self.scroll.offset();
        let y = (offset.y - beyond).clamp(-self.scroll.max_offset().y, px(0.));
        self.scroll.set_offset(point(offset.x, y));
    }
}

impl Render for TextView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .id("text")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(Rows { view: cx.entity() }),
            )
            .child(scroll_thumb(&self.scroll, &theme(cx)))
    }
}

fn is_wide_punctuation(character: char) -> bool {
    matches!(character, '\u{3000}'..='\u{303f}' | '\u{ff00}'..='\u{ff60}' | '“' | '”' | '‘' | '’')
}

fn has_gap(ideograph: char, other: char) -> bool {
    let is_ideograph = |character| matches!(character, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}');
    is_ideograph(ideograph)
        && !is_ideograph(other)
        && !is_wide_punctuation(other)
        && !other.is_whitespace()
}

/// Where to continue a line on the next row so that every row fits in `room`:
/// between words, or inside of one that is too long by itself. Some fonts put
/// a `gap` between a Chinese or Japanese character and a letter.
fn cuts(
    text: &str,
    room: Pixels,
    gap: Pixels,
    mut width_of: impl FnMut(char) -> Pixels,
) -> Vec<usize> {
    let mut cuts = Vec::new();
    // No character is wider than this many times the widest letter.
    if (width_of('中').max(width_of('W')) + gap) * text.len() as f32 <= room {
        return cuts;
    }
    let mut breaks = LineSegmenter::new_for_non_complex_scripts(Default::default())
        .segment_str(text)
        .peekable();
    let mut start = 0;
    let mut width = px(0.);
    // The last place to break at, and how wide the row is up to there.
    let mut candidate = (0, px(0.));
    let mut last = ' ';
    for (at, grapheme) in text.grapheme_indices(true) {
        while let Some(place) = breaks.next_if(|place| *place <= at) {
            if place == at {
                candidate = (at, width);
            }
        }
        let mut added = px(0.);
        for character in grapheme.chars() {
            if has_gap(last, character) || has_gap(character, last) {
                added += gap;
            }
            added += width_of(character);
            last = character;
        }
        // Spaces at the end of a row may hang over the edge.
        if width + added > room && at > start && !grapheme.trim().is_empty() {
            let (cut, before) = if candidate.0 > start {
                candidate
            } else {
                (at, width)
            };
            cuts.push(cut);
            start = cut;
            width -= before;
        }
        width += added;
    }
    cuts
}

struct Rows {
    view: Entity<TextView>,
}

impl Element for Rows {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let view = self.view.clone();
        let layout = window.request_measured_layout(style, move |known, available, window, cx| {
            let width = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(width) => width,
                _ => px(0.),
            });
            view.update(cx, |view, _| {
                if width > px(0.) {
                    view.wrap(width, window);
                }
                size(width, view.height())
            })
        });
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        self.view.update(cx, |view, _| {
            view.wrap(bounds.size.width, window);
            view.reveal_mark();
        });
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let theme = theme(cx);
        let color = window.text_style().color;
        let visible = window.content_mask().bounds;
        let mut lines = Vec::new();
        {
            let view = self.view.read(cx);
            let height = view.line_height;
            let first = ((visible.top() - bounds.top()) / height).floor().max(0.) as usize;
            let last = ((visible.bottom() - bounds.top()) / height).ceil().max(0.) as usize;
            let left = bounds.left() + view.gutter();
            let selection = view
                .selection
                .as_ref()
                .map(|selection| selection.range.clone());
            for row in first..last.min(view.rows().len()) {
                let top = bounds.top() + height * row as f32;
                let Row { text, number } = &view.rows()[row];
                let line = view.shape_row(row, color, window);
                let background = |range: &Range<usize>, color: Hsla, whole_line: bool| {
                    let start = range.start.max(text.start);
                    let end = range.end.min(text.end);
                    if start > end || (start == end && !whole_line) {
                        return None;
                    }
                    let from = line.x_for_index(start - text.start);
                    let to = line.x_for_index(end - text.start);
                    // Shows that the line break is selected too.
                    let to = if whole_line { to + px(5.) } else { to };
                    let origin = point(left + from, top);
                    Some(fill(Bounds::new(origin, size(to - from, height)), color))
                };
                let marks = view.marks.partition_point(|mark| mark.end <= text.start);
                for mark in &view.marks[marks..] {
                    if mark.start >= text.end {
                        break;
                    }
                    if let Some(quad) = background(mark, theme.mark, false) {
                        window.paint_quad(quad.corner_radii(px(3.)));
                    }
                }
                if let Some(range) = &selection
                    && range.start < range.end
                    && let Some(quad) = background(
                        range,
                        theme.selection,
                        range.start <= text.end && range.end > text.end,
                    )
                {
                    window.paint_quad(quad);
                }
                if view.numbered
                    && let Some(number) = number
                {
                    let label = number.to_string().into();
                    let number = view.shape(label, 0..0, theme.tertiary, window);
                    let x = left - px(NUMBER_GAP) - number.width();
                    lines.push((number, point(x, top)));
                }
                lines.push((line, point(left, top)));
            }
        }
        let height = self.view.read(cx).line_height;
        for (line, origin) in lines {
            if let Err(error) = line.paint(origin, height, TextAlign::Left, None, window, cx) {
                log::warn!("cannot paint a line: {error}");
            }
        }
        window.set_cursor_style(CursorStyle::IBeam, hitbox);

        let view = self.view.clone();
        let (hitbox, pressed) = (hitbox.clone(), hitbox.clone());
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Left
                || !hitbox.is_hovered(window)
            {
                return;
            }
            // The search field keeps the focus.
            window.prevent_default();
            cx.stop_propagation();
            view.update(cx, |view, cx| {
                let offset = view.offset_at(event.position, bounds, window);
                view.begin(offset, event.click_count, event.modifiers.shift, cx);
            });
        });
        let view = self.view.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble
                && event.pressed_button == Some(MouseButton::Left)
                && view.read(cx).dragging
            {
                view.update(cx, |view, cx| {
                    let offset = view.offset_at(event.position, bounds, window);
                    view.drag_to(offset, cx);
                    view.follow(event.position);
                });
            }
        });
        // A finger scrolls, unless it stays for a moment first.
        let view = self.view.clone();
        window.on_mouse_event(move |event: &LongPressEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let starts = event.phase == TouchPhase::Started && pressed.is_hovered(window);
            if !starts && !view.read(cx).dragging {
                return;
            }
            window.prevent_default();
            cx.stop_propagation();
            view.update(cx, |view, cx| {
                let offset = view.offset_at(event.position, bounds, window);
                match event.phase {
                    TouchPhase::Started => view.begin(offset, 2, false, cx),
                    TouchPhase::Moved => {
                        view.drag_to(offset, cx);
                        view.follow(event.position);
                    }
                    TouchPhase::Ended | TouchPhase::Cancelled => view.dragging = false,
                }
            });
        });
        let view = self.view.clone();
        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble && view.read(cx).dragging {
                view.update(cx, |view, _| view.dragging = false);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::font;

    fn view(text: &'static str) -> TextView {
        TextView::new(text.into(), font("Menlo"), px(12.), px(20.))
    }

    fn rows(text: &str, room: f32) -> Vec<&str> {
        let width = |character: char| if character.is_ascii() { px(1.) } else { px(2.) };
        let cuts = cuts(text, px(room), px(0.5), width);
        let starts = [0].into_iter().chain(cuts.iter().copied());
        let ends = cuts.iter().copied().chain([text.len()]);
        starts
            .zip(ends)
            .map(|(start, end)| &text[start..end])
            .collect()
    }

    #[test]
    fn rows_break_between_words() {
        assert_eq!(
            rows("the quick brown fox", 10.),
            ["the quick ", "brown fox"]
        );
        assert_eq!(
            rows("a verylongword b", 6.),
            ["a ", "verylo", "ngword ", "b"]
        );
        assert_eq!(
            rows("搜索、预览、再次粘贴。", 12.),
            ["搜索、预览、", "再次粘贴。"]
        );
        assert_eq!(rows("随时搜索，预览", 8.), ["随时搜", "索，预览"]);
        assert_eq!(rows("short", 10.), ["short"]);
        assert_eq!(rows("预览a预览b", 9.5), ["预览a预", "览b"]);
        assert_eq!(rows("预览a预览b", 11.5), ["预览a预览b"]);
    }

    #[gpui::test]
    fn a_finger_selects_once_it_stayed(cx: &mut gpui::TestAppContext) {
        use crate::settings::Accent;
        use crate::theme::Theme;
        use gpui::{TouchEvent, TouchId};

        cx.update(|cx| cx.set_global(Theme::new(true, Accent::Blue)));
        let (view, cx) = cx.add_window_view(|_, _| view("some_name\nsecond line\nlast"));
        let mut touch = |phase, y| {
            cx.simulate_event(TouchEvent {
                id: TouchId(1),
                phase,
                position: point(px(20.), px(y)),
                predicted_position: None,
                force: None,
            });
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(1));
            cx.run_until_parked();
            view.read_with(cx, |view, _| {
                let selection = view.selection.as_ref();
                selection.map(|selection| view.text[selection.range.clone()].to_owned())
            })
        };
        assert_eq!(
            touch(TouchPhase::Started, 10.).as_deref(),
            Some("some_name")
        );
        let both = Some("some_name\nsecond".to_owned());
        assert_eq!(touch(TouchPhase::Moved, 30.), both);
        assert_eq!(touch(TouchPhase::Ended, 30.), both);
        view.read_with(cx, |view, _| assert!(!view.dragging));
    }

    #[test]
    fn clicking_more_often_selects_more() {
        let view = view("first line\nlet some_name = 1;\nlast");
        assert_eq!(view.unit_at(17, Unit::Character), 17..17);
        assert_eq!(&view.text[view.unit_at(17, Unit::Word)], "some_name");
        assert_eq!(
            &view.text[view.unit_at(17, Unit::Line)],
            "let some_name = 1;"
        );
        assert_eq!(
            &view.text[view.unit_at(view.text.len(), Unit::Line)],
            "last"
        );
    }
}
