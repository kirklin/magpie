//! Text fields: editing with the keyboard, the mouse and input methods.

use std::ops::Range;
use std::time::{Duration, Instant};

use gpui::{
    App, AvailableSpace, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, Div, Element,
    ElementId, ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle,
    Focusable, GlobalElementId, Hsla, InspectorElementId, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ScrollEvent,
    SharedString, Style, Subscription, Task, TextAlign, TextRun, TouchDragEvent, UTF16Selection,
    UnderlineStyle, Window, WrappedLine, actions, div, fill, point, prelude::*, px, relative, size,
};
use smallvec::SmallVec;
use unicode_segmentation::UnicodeSegmentation;

use crate::theme::theme;
use crate::widgets::on_gesture;

actions!(
    text_field,
    [
        Backspace,
        Delete,
        DeleteWordLeft,
        DeleteWordRight,
        DeleteToLineStart,
        MoveLeft,
        MoveRight,
        MoveUp,
        MoveDown,
        MoveWordLeft,
        MoveWordRight,
        MoveToLineStart,
        MoveToLineEnd,
        MoveToStart,
        MoveToEnd,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectWordLeft,
        SelectWordRight,
        SelectToLineStart,
        SelectToLineEnd,
        SelectToStart,
        SelectToEnd,
        SelectAll,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        Newline,
        ShowCharacterPalette,
    ]
);

pub fn bind_keys(cx: &mut App) {
    let field = Some("TextField");
    let lines = Some("TextField && multiline");
    let mut bindings = vec![
        KeyBinding::new("backspace", Backspace, field),
        KeyBinding::new("shift-backspace", Backspace, field),
        KeyBinding::new("delete", Delete, field),
        KeyBinding::new("left", MoveLeft, field),
        KeyBinding::new("right", MoveRight, field),
        KeyBinding::new("up", MoveUp, lines),
        KeyBinding::new("down", MoveDown, lines),
        KeyBinding::new("shift-left", SelectLeft, field),
        KeyBinding::new("shift-right", SelectRight, field),
        KeyBinding::new("shift-up", SelectUp, lines),
        KeyBinding::new("shift-down", SelectDown, lines),
        KeyBinding::new("home", MoveToLineStart, field),
        KeyBinding::new("end", MoveToLineEnd, field),
        KeyBinding::new("shift-home", SelectToLineStart, field),
        KeyBinding::new("shift-end", SelectToLineEnd, field),
        KeyBinding::new("enter", Newline, lines),
        KeyBinding::new("shift-enter", Newline, lines),
    ];

    if cfg!(target_os = "macos") {
        bindings.extend([
            KeyBinding::new("alt-backspace", DeleteWordLeft, field),
            KeyBinding::new("alt-delete", DeleteWordRight, field),
            KeyBinding::new("cmd-backspace", DeleteToLineStart, field),
            KeyBinding::new("alt-left", MoveWordLeft, field),
            KeyBinding::new("alt-right", MoveWordRight, field),
            KeyBinding::new("cmd-left", MoveToLineStart, field),
            KeyBinding::new("cmd-right", MoveToLineEnd, field),
            KeyBinding::new("ctrl-a", MoveToLineStart, field),
            KeyBinding::new("ctrl-e", MoveToLineEnd, field),
            KeyBinding::new("cmd-up", MoveToStart, field),
            KeyBinding::new("cmd-down", MoveToEnd, field),
            KeyBinding::new("shift-alt-left", SelectWordLeft, field),
            KeyBinding::new("shift-alt-right", SelectWordRight, field),
            KeyBinding::new("shift-cmd-left", SelectToLineStart, field),
            KeyBinding::new("shift-cmd-right", SelectToLineEnd, field),
            KeyBinding::new("shift-cmd-up", SelectToStart, field),
            KeyBinding::new("shift-cmd-down", SelectToEnd, field),
            KeyBinding::new("cmd-a", SelectAll, field),
            KeyBinding::new("cmd-c", Copy, field),
            KeyBinding::new("cmd-x", Cut, field),
            KeyBinding::new("cmd-v", Paste, field),
            KeyBinding::new("cmd-z", Undo, field),
            KeyBinding::new("shift-cmd-z", Redo, field),
            KeyBinding::new("ctrl-cmd-space", ShowCharacterPalette, field),
        ]);
    } else {
        bindings.extend([
            KeyBinding::new("ctrl-backspace", DeleteWordLeft, field),
            KeyBinding::new("ctrl-delete", DeleteWordRight, field),
            KeyBinding::new("ctrl-left", MoveWordLeft, field),
            KeyBinding::new("ctrl-right", MoveWordRight, field),
            KeyBinding::new("ctrl-home", MoveToStart, field),
            KeyBinding::new("ctrl-end", MoveToEnd, field),
            KeyBinding::new("shift-ctrl-left", SelectWordLeft, field),
            KeyBinding::new("shift-ctrl-right", SelectWordRight, field),
            KeyBinding::new("shift-ctrl-home", SelectToStart, field),
            KeyBinding::new("shift-ctrl-end", SelectToEnd, field),
            KeyBinding::new("ctrl-a", SelectAll, field),
            KeyBinding::new("ctrl-c", Copy, field),
            KeyBinding::new("ctrl-x", Cut, field),
            KeyBinding::new("ctrl-v", Paste, field),
            KeyBinding::new("ctrl-z", Undo, field),
            KeyBinding::new("ctrl-y", Redo, field),
            KeyBinding::new("shift-ctrl-z", Redo, field),
        ]);
    }

    cx.bind_keys(bindings);
}

const BLINK_INTERVAL: Duration = Duration::from_millis(500);
const TYPING_GROUP: Duration = Duration::from_millis(1000);
const CURSOR_WIDTH: Pixels = px(1.5);

/// The user changed the text.
pub struct Changed;

#[derive(Clone)]
struct Snapshot {
    text: SharedString,
    selection: Range<usize>,
}

/// Editing state shared by every text field: content, selection, IME composition, undo
/// history and the layout from the last paint.
pub struct TextField {
    focus_handle: FocusHandle,
    text: SharedString,
    selection: Range<usize>,
    reversed: bool,
    marked: Option<Range<usize>>,
    /// What an input method started from.
    composed_from: Option<Snapshot>,
    multiline: bool,
    layout: Option<TextLayout>,
    scroll: Point<Pixels>,
    selecting: bool,
    preferred_x: Option<Pixels>,
    /// Keeps the cursor in view, until the user scrolls away from it.
    follows_cursor: bool,
    cursor_visible: bool,
    blink_epoch: usize,
    blink_task: Option<Task<()>>,
    undo_stack: Vec<Snapshot>,
    redo_stack: Vec<Snapshot>,
    last_insert_at: Option<Instant>,
    _subscriptions: [Subscription; 2],
}

/// Shaped content from the last paint, in the coordinates of the text element.
struct TextLayout {
    lines: SmallVec<[WrappedLine; 1]>,
    line_starts: Vec<usize>,
    line_tops: Vec<Pixels>,
    line_height: Pixels,
    content_height: Pixels,
    content_width: Pixels,
    bounds: Bounds<Pixels>,
    display_len: usize,
}

impl TextLayout {
    fn position(&self, display: usize) -> Option<Point<Pixels>> {
        let line_ix = match self.line_starts.binary_search(&display) {
            Ok(index) => index,
            Err(index) => index.saturating_sub(1),
        };
        let line = self.lines.get(line_ix)?;
        let position = line.position_for_index(
            display.checked_sub(self.line_starts[line_ix])?,
            self.line_height,
        )?;
        Some(point(position.x, position.y + self.line_tops[line_ix]))
    }

    fn index(&self, local: Point<Pixels>) -> usize {
        if local.y < px(0.) || self.lines.is_empty() {
            return 0;
        }
        let line_ix = self
            .line_tops
            .iter()
            .rposition(|top| *top <= local.y)
            .unwrap_or(0);
        let line = &self.lines[line_ix];
        let y = (local.y - self.line_tops[line_ix])
            .min(line.size(self.line_height).height - px(1.))
            .max(px(0.));
        let index = match line
            .closest_index_for_position(point(local.x.max(px(0.)), y), self.line_height)
        {
            Ok(index) | Err(index) => index,
        };
        (self.line_starts[line_ix] + index).min(self.display_len)
    }
}

impl TextField {
    pub fn new(multiline: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        let subscriptions = [
            cx.on_focus(&focus_handle, window, |this, _, cx| {
                this.restart_blink(cx);
                cx.notify();
            }),
            cx.on_blur(&focus_handle, window, |this, _, cx| {
                this.blink_task = None;
                this.selecting = false;
                cx.notify();
            }),
        ];
        Self {
            focus_handle,
            text: SharedString::default(),
            selection: 0..0,
            reversed: false,
            marked: None,
            composed_from: None,
            multiline,
            layout: None,
            scroll: Point::default(),
            selecting: false,
            preferred_x: None,
            follows_cursor: true,
            cursor_visible: true,
            blink_epoch: 0,
            blink_task: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            last_insert_at: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn text(&self) -> &SharedString {
        &self.text
    }

    pub fn selection(&self) -> Range<usize> {
        self.selection.clone()
    }

    /// Replaces the content without notifying listeners, keeping the cursor at the end.
    pub fn set_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let text = text.into();
        if text == self.text {
            return;
        }
        self.text = text;
        self.selection = self.text.len()..self.text.len();
        self.reversed = false;
        self.marked = None;
        self.composed_from = None;
        self.undo_stack.clear();
        self.redo_stack.clear();
        cx.notify();
    }

    pub fn select_range(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let end = self.text.len();
        self.selection = range.start.min(end)..range.end.min(end);
        self.reversed = false;
        cx.notify();
    }

    pub fn cursor(&self) -> usize {
        if self.reversed {
            self.selection.start
        } else {
            self.selection.end
        }
    }

    fn anchor(&self) -> usize {
        if self.reversed {
            self.selection.end
        } else {
            self.selection.start
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selection = offset..offset;
        self.reversed = false;
        self.after_cursor_moved(cx);
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let anchor = self.anchor();
        if offset < anchor {
            self.selection = offset..anchor;
            self.reversed = true;
        } else {
            self.selection = anchor..offset;
            self.reversed = false;
        }
        self.after_cursor_moved(cx);
    }

    fn after_cursor_moved(&mut self, cx: &mut Context<Self>) {
        self.restart_blink(cx);
        cx.notify();
    }

    fn restart_blink(&mut self, cx: &mut Context<Self>) {
        self.cursor_visible = true;
        self.follows_cursor = true;
        self.blink_epoch += 1;
        let epoch = self.blink_epoch;
        self.blink_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(BLINK_INTERVAL).await;
                let alive = this.update(cx, |this, cx| {
                    if this.blink_epoch != epoch {
                        return false;
                    }
                    this.cursor_visible = !this.cursor_visible;
                    cx.notify();
                    true
                });
                if !matches!(alive, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.text
            .grapheme_indices(true)
            .rev()
            .find_map(|(index, _)| (index < offset).then_some(index))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.text
            .grapheme_indices(true)
            .find_map(|(index, _)| (index > offset).then_some(index))
            .unwrap_or(self.text.len())
    }

    fn previous_word_start(&self, offset: usize) -> usize {
        let mut result = 0;
        for (index, word) in self.text.split_word_bound_indices() {
            if index >= offset {
                break;
            }
            if word.chars().any(char::is_alphanumeric) {
                result = index;
            }
        }
        result
    }

    fn next_word_end(&self, offset: usize) -> usize {
        for (index, word) in self.text.split_word_bound_indices() {
            let end = index + word.len();
            if end > offset && word.chars().any(char::is_alphanumeric) {
                return end;
            }
        }
        self.text.len()
    }

    fn word_range(&self, offset: usize) -> Range<usize> {
        for (index, word) in self.text.split_word_bound_indices() {
            if offset < index + word.len() {
                return index..index + word.len();
            }
        }
        self.text.len()..self.text.len()
    }

    fn line_range(&self, offset: usize) -> Range<usize> {
        let start = self.text[..offset].rfind('\n').map_or(0, |index| index + 1);
        let end = self.text[offset..]
            .find('\n')
            .map_or(self.text.len(), |index| offset + index);
        start..end
    }

    /// Applies a user edit, honouring the character filter, length limit and undo grouping.
    fn edit(
        &mut self,
        range: Range<usize>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let multiline = self.multiline;
        let inserted: String = new_text
            .chars()
            .map(|character| {
                if !multiline && (character == '\n' || character == '\r') {
                    ' '
                } else {
                    character
                }
            })
            .collect();
        if range.is_empty() && inserted.is_empty() {
            self.end_composition(window, cx);
            return;
        }

        let now = cx.background_executor().now();
        let typing = range.is_empty() && inserted.chars().count() == 1;
        let grouped = typing
            && self
                .last_insert_at
                .is_some_and(|last| now.duration_since(last) < TYPING_GROUP);
        let before = self.composed_from.take().unwrap_or_else(|| self.snapshot());
        if !grouped {
            self.undo_stack.push(before);
        }
        self.redo_stack.clear();
        self.last_insert_at = typing.then_some(now);

        let text = format!(
            "{}{}{}",
            &self.text[..range.start],
            inserted,
            &self.text[range.end..]
        );
        self.text = text.into();
        let cursor = range.start + inserted.len();
        self.selection = cursor..cursor;
        self.reversed = false;
        self.marked = None;
        self.preferred_x = None;
        self.changed(window, cx);
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.text.clone(),
            selection: self.selection.clone(),
        }
    }

    /// An input method is done without having inserted anything itself.
    fn end_composition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        if let Some(before) = self.composed_from.take()
            && before.text != self.text
        {
            self.undo_stack.push(before);
            self.redo_stack.clear();
            self.last_insert_at = None;
            self.changed(window, cx);
        }
    }

    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.notify_text_input_changed(&self.focus_handle);
        self.restart_blink(cx);
        cx.notify();
        cx.emit(Changed);
    }

    fn delete_to(&mut self, offset: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection.is_empty() {
            let cursor = self.cursor();
            let range = offset.min(cursor)..offset.max(cursor);
            self.edit(range, "", window, cx);
        } else {
            self.edit(self.selection.clone(), "", window, cx);
        }
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.previous_boundary(self.cursor());
        self.delete_to(target, window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.next_boundary(self.cursor());
        self.delete_to(target, window, cx);
    }

    fn delete_word_left(
        &mut self,
        _: &DeleteWordLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.previous_word_start(self.cursor());
        self.delete_to(target, window, cx);
    }

    fn delete_word_right(
        &mut self,
        _: &DeleteWordRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.next_word_end(self.cursor());
        self.delete_to(target, window, cx);
    }

    fn delete_to_line_start(
        &mut self,
        _: &DeleteToLineStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.row_start(self.cursor());
        self.delete_to(target, window, cx);
    }

    fn move_left(&mut self, _: &MoveLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        if self.selection.is_empty() {
            self.move_to(self.previous_boundary(self.cursor()), cx);
        } else {
            self.move_to(self.selection.start, cx);
        }
    }

    fn move_right(&mut self, _: &MoveRight, _: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        if self.selection.is_empty() {
            self.move_to(self.next_boundary(self.cursor()), cx);
        } else {
            self.move_to(self.selection.end, cx);
        }
    }

    fn move_up(&mut self, _: &MoveUp, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_target(self.cursor(), -1.);
        self.move_to(target, cx);
    }

    fn move_down(&mut self, _: &MoveDown, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_target(self.cursor(), 1.);
        self.move_to(target, cx);
    }

    fn move_word_left(&mut self, _: &MoveWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        self.move_to(self.previous_word_start(self.cursor()), cx);
    }

    fn move_word_right(&mut self, _: &MoveWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        self.move_to(self.next_word_end(self.cursor()), cx);
    }

    fn move_to_line_start(&mut self, _: &MoveToLineStart, _: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        self.move_to(self.row_start(self.cursor()), cx);
    }

    fn move_to_line_end(&mut self, _: &MoveToLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        self.move_to(self.row_end(self.cursor()), cx);
    }

    fn move_to_start(&mut self, _: &MoveToStart, _: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        self.move_to(0, cx);
    }

    fn move_to_end(&mut self, _: &MoveToEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        self.move_to(self.text.len(), cx);
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        self.select_to(self.previous_boundary(self.cursor()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        self.select_to(self.next_boundary(self.cursor()), cx);
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_target(self.cursor(), -1.);
        self.select_to(target, cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_target(self.cursor(), 1.);
        self.select_to(target, cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        self.select_to(self.previous_word_start(self.cursor()), cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        self.select_to(self.next_word_end(self.cursor()), cx);
    }

    fn select_to_line_start(
        &mut self,
        _: &SelectToLineStart,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preferred_x = None;
        self.select_to(self.row_start(self.cursor()), cx);
    }

    fn select_to_line_end(&mut self, _: &SelectToLineEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        self.select_to(self.row_end(self.cursor()), cx);
    }

    fn select_to_start(&mut self, _: &SelectToStart, _: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        self.select_to(0, cx);
    }

    fn select_to_end(&mut self, _: &SelectToEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.preferred_x = None;
        self.select_to(self.text.len(), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.selection = 0..self.text.len();
        self.reversed = false;
        self.after_cursor_moved(cx);
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selection.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.text[self.selection.clone()].to_string(),
            ));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selection.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.text[self.selection.clone()].to_string(),
            ));
            self.edit(self.selection.clone(), "", window, cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.last_insert_at = None;
            self.edit(self.selection.clone(), &text, window, cx);
            self.last_insert_at = None;
        }
    }

    fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked.is_none()
            && let Some(snapshot) = self.undo_stack.pop()
        {
            self.redo_stack.push(self.snapshot());
            self.restore(snapshot, window, cx);
        }
    }

    fn redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked.is_none()
            && let Some(snapshot) = self.redo_stack.pop()
        {
            self.undo_stack.push(self.snapshot());
            self.restore(snapshot, window, cx);
        }
    }

    fn restore(&mut self, snapshot: Snapshot, window: &mut Window, cx: &mut Context<Self>) {
        self.text = snapshot.text;
        self.selection = snapshot.selection;
        self.reversed = false;
        self.marked = None;
        self.last_insert_at = None;
        self.changed(window, cx);
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            self.last_insert_at = None;
            self.edit(self.selection.clone(), "\n", window, cx);
        }
    }

    fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.show_character_palette();
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let offset = self.offset_for_point(event.position);
        self.preferred_x = None;
        match event.click_count {
            2 => {
                self.selection = self.word_range(offset);
                self.reversed = false;
                self.after_cursor_moved(cx);
            }
            count if count >= 3 => {
                self.selection = if self.multiline {
                    self.line_range(offset)
                } else {
                    0..self.text.len()
                };
                self.reversed = false;
                self.after_cursor_moved(cx);
            }
            _ => {
                self.selecting = true;
                if event.modifiers.shift {
                    self.select_to(offset, cx);
                } else {
                    self.move_to(offset, cx);
                }
            }
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting && event.pressed_button == Some(MouseButton::Left) {
            let offset = self.offset_for_point(event.position);
            self.select_to(offset, cx);
        }
    }

    fn on_scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(layout) = self.layout.as_ref() else {
            return;
        };
        if !self.multiline {
            return;
        }
        let max = (layout.content_height - layout.bounds.size.height).max(px(0.));
        if max > px(0.) {
            let delta = event.delta.pixel_delta(window.line_height());
            self.scroll.y = (self.scroll.y - delta.y).clamp(px(0.), max);
            self.follows_cursor = false;
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// Position of a content offset relative to the unscrolled text origin.
    fn position_for_offset(&self, offset: usize) -> Option<Point<Pixels>> {
        self.layout.as_ref()?.position(offset)
    }

    /// Content offset closest to a point in window coordinates.
    fn offset_for_point(&self, position: Point<Pixels>) -> usize {
        let Some(layout) = self.layout.as_ref() else {
            return self.text.len();
        };
        layout.index(position - layout.bounds.origin + self.scroll)
    }

    fn offset_for_local_point(&self, local: Point<Pixels>) -> usize {
        match self.layout.as_ref() {
            Some(layout) => layout.index(local),
            None => self.text.len(),
        }
    }

    fn row_start(&self, offset: usize) -> usize {
        match self.position_for_offset(offset) {
            Some(position) => self.offset_for_local_point(point(px(0.), position.y)),
            None => self.line_range(offset).start,
        }
    }

    fn row_end(&self, offset: usize) -> usize {
        match self.position_for_offset(offset) {
            Some(position) => self.offset_for_local_point(point(px(f32::MAX / 2.), position.y)),
            None => self.line_range(offset).end,
        }
    }

    fn vertical_target(&mut self, offset: usize, direction: f32) -> usize {
        let Some(position) = self.position_for_offset(offset) else {
            return offset;
        };
        let Some((line_height, content_height)) = self
            .layout
            .as_ref()
            .map(|layout| (layout.line_height, layout.content_height))
        else {
            return offset;
        };
        let x = *self.preferred_x.get_or_insert(position.x);
        let y = position.y + line_height * direction + line_height / 2.;
        if y < px(0.) {
            0
        } else if y >= content_height {
            self.text.len()
        } else {
            self.offset_for_local_point(point(x, y))
        }
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        offset_to_utf16(&self.text, range.start)..offset_to_utf16(&self.text, range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        offset_from_utf16(&self.text, range.start)..offset_from_utf16(&self.text, range.end)
    }
}

fn offset_to_utf16(text: &str, offset: usize) -> usize {
    text[..offset].encode_utf16().count()
}

fn offset_from_utf16(text: &str, offset: usize) -> usize {
    let mut utf16 = 0;
    for (index, character) in text.char_indices() {
        if utf16 >= offset {
            return index;
        }
        utf16 += character.len_utf16();
    }
    text.len()
}

impl EventEmitter<Changed> for TextField {}

impl Focusable for TextField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range);
        adjusted_range.replace(self.range_to_utf16(&range));
        Some(self.text[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selection),
            reversed: self.reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selection = self.range_from_utf16(&range);
        self.reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.text.encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_composition(window, cx);
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .map(|range| self.range_from_utf16(&range))
            .or(self.marked.clone())
            .unwrap_or(self.selection.clone());
        self.edit(range, new_text, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .map(|range| self.range_from_utf16(&range))
            .or(self.marked.clone())
            .unwrap_or(self.selection.clone());
        if self.composed_from.is_none() {
            self.composed_from = Some(self.snapshot());
        }
        let text = format!(
            "{}{}{}",
            &self.text[..range.start],
            new_text,
            &self.text[range.end..]
        );
        self.text = text.into();
        self.marked = (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());
        let inserted_start = offset_to_utf16(&self.text, range.start);
        let inserted_len = new_text.encode_utf16().count();
        self.selection = new_selected_range
            .map(|selected| {
                self.range_from_utf16(
                    &(inserted_start + selected.start.min(inserted_len)
                        ..inserted_start + selected.end.min(inserted_len)),
                )
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.reversed = false;
        if self.marked.is_none() {
            self.end_composition(window, cx);
        }
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range);
        let layout = self.layout.as_ref()?;
        let origin = layout.bounds.origin - self.scroll;
        let start = self.position_for_offset(range.start)?;
        let end = self.position_for_offset(range.end)?;
        Some(Bounds::from_corners(
            origin + start,
            origin + point(end.x, end.y + layout.line_height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let offset = self.offset_for_point(position);
        Some(offset_to_utf16(&self.text, offset))
    }
}

/// The field without any frame around it, as wide as its parent.
pub fn text_field(
    field: &Entity<TextField>,
    placeholder: impl Into<SharedString>,
    rows: Option<usize>,
    window: &mut Window,
    cx: &App,
) -> Div {
    let context = if field.read(cx).multiline {
        "TextField multiline"
    } else {
        "TextField"
    };
    let element = TextElement {
        placeholder: placeholder.into(),
        max_lines: rows,
        ..TextElement::new(field.clone(), cx)
    };
    div()
        .key_context(context)
        .track_focus(&field.focus_handle(cx))
        .w_full()
        .min_w_0()
        .cursor(CursorStyle::IBeam)
        .on_action(window.listener_for(field, TextField::backspace))
        .on_action(window.listener_for(field, TextField::delete))
        .on_action(window.listener_for(field, TextField::delete_word_left))
        .on_action(window.listener_for(field, TextField::delete_word_right))
        .on_action(window.listener_for(field, TextField::delete_to_line_start))
        .on_action(window.listener_for(field, TextField::move_left))
        .on_action(window.listener_for(field, TextField::move_right))
        .on_action(window.listener_for(field, TextField::move_up))
        .on_action(window.listener_for(field, TextField::move_down))
        .on_action(window.listener_for(field, TextField::move_word_left))
        .on_action(window.listener_for(field, TextField::move_word_right))
        .on_action(window.listener_for(field, TextField::move_to_line_start))
        .on_action(window.listener_for(field, TextField::move_to_line_end))
        .on_action(window.listener_for(field, TextField::move_to_start))
        .on_action(window.listener_for(field, TextField::move_to_end))
        .on_action(window.listener_for(field, TextField::select_left))
        .on_action(window.listener_for(field, TextField::select_right))
        .on_action(window.listener_for(field, TextField::select_up))
        .on_action(window.listener_for(field, TextField::select_down))
        .on_action(window.listener_for(field, TextField::select_word_left))
        .on_action(window.listener_for(field, TextField::select_word_right))
        .on_action(window.listener_for(field, TextField::select_to_line_start))
        .on_action(window.listener_for(field, TextField::select_to_line_end))
        .on_action(window.listener_for(field, TextField::select_to_start))
        .on_action(window.listener_for(field, TextField::select_to_end))
        .on_action(window.listener_for(field, TextField::select_all))
        .on_action(window.listener_for(field, TextField::copy))
        .on_action(window.listener_for(field, TextField::cut))
        .on_action(window.listener_for(field, TextField::paste))
        .on_action(window.listener_for(field, TextField::undo))
        .on_action(window.listener_for(field, TextField::redo))
        .on_action(window.listener_for(field, TextField::newline))
        .on_action(window.listener_for(field, TextField::show_character_palette))
        .on_mouse_down(
            MouseButton::Left,
            window.listener_for(field, TextField::on_mouse_down),
        )
        .on_mouse_up(
            MouseButton::Left,
            window.listener_for(field, TextField::on_mouse_up),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            window.listener_for(field, TextField::on_mouse_up),
        )
        .on_mouse_move(window.listener_for(field, TextField::on_mouse_move))
        .on_scroll(window.listener_for(field, TextField::on_scroll))
        // A finger on the text does not drag what is behind it.
        .child(on_gesture(|_: &TouchDragEvent, _, _| {}))
        .child(element)
}

/// Paints the text, selection and caret of a [`TextField`].
struct TextElement {
    state: Entity<TextField>,
    placeholder: SharedString,
    placeholder_color: Hsla,
    selection_color: Hsla,
    cursor_color: Hsla,
    max_lines: Option<usize>,
}

impl TextElement {
    fn new(state: Entity<TextField>, cx: &App) -> Self {
        let theme = theme(cx);
        Self {
            state,
            placeholder: SharedString::default(),
            placeholder_color: theme.tertiary,
            selection_color: theme.selection,
            cursor_color: theme.accent,
            max_lines: None,
        }
    }
}

struct TextPrepaint {
    layout: Option<TextLayout>,
    placeholder: Option<SmallVec<[WrappedLine; 1]>>,
    selections: Vec<PaintQuad>,
    cursor: Option<PaintQuad>,
}

struct Shaped {
    lines: SmallVec<[WrappedLine; 1]>,
    starts: Vec<usize>,
    tops: Vec<Pixels>,
    height: Pixels,
    width: Pixels,
}

/// Splits `text` into runs so the marked range is underlined.
fn runs_for(
    text: &str,
    font: gpui::Font,
    color: Hsla,
    marked: Option<Range<usize>>,
) -> Vec<TextRun> {
    let mut boundaries = vec![0, text.len()];
    if let Some(marked) = &marked {
        boundaries.extend([marked.start, marked.end]);
    }
    boundaries.retain(|boundary| *boundary <= text.len());
    boundaries.sort_unstable();
    boundaries.dedup();
    boundaries
        .windows(2)
        .map(|pair| {
            let (start, end) = (pair[0], pair[1]);
            let in_marked = marked
                .as_ref()
                .is_some_and(|marked| start >= marked.start && end <= marked.end);
            TextRun {
                len: end - start,
                font: font.clone(),
                color,
                background_color: None,
                underline: in_marked.then_some(UnderlineStyle {
                    color: Some(color),
                    thickness: px(1.),
                    wavy: false,
                }),
                strikethrough: None,
            }
        })
        .filter(|run| run.len > 0)
        .collect()
}

fn shape(
    text: &SharedString,
    color: Hsla,
    marked: Option<Range<usize>>,
    wrap_width: Option<Pixels>,
    window: &mut Window,
) -> Shaped {
    let style = window.text_style();
    let font_size = style.font_size.to_pixels(window.rem_size());
    let line_height = window.line_height();
    let runs = runs_for(text, style.font(), color, marked);
    let lines = window
        .text_system()
        .shape_text(text.clone(), font_size, &runs, wrap_width, None)
        .expect("shaping text with a loaded font succeeds");

    let mut starts = Vec::with_capacity(lines.len());
    let mut tops = Vec::with_capacity(lines.len());
    let mut start = 0;
    let mut top = px(0.);
    let mut width = px(0.);
    for line in &lines {
        starts.push(start);
        tops.push(top);
        start += line.len() + 1;
        let line_size = line.size(line_height);
        top += line_size.height;
        width = width.max(line_size.width);
    }
    Shaped {
        lines,
        starts,
        tops,
        height: top.max(line_height),
        width,
    }
}

fn row_count(lines: &[WrappedLine]) -> usize {
    lines
        .iter()
        .map(|line| line.wrap_boundaries().len() + 1)
        .sum::<usize>()
        .max(1)
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = TextPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let state = self.state.read(cx);
        if !state.multiline {
            style.size.height = window.line_height().into();
            return (window.request_layout(style, [], cx), ());
        }

        let text = if state.text.is_empty() {
            self.placeholder.clone()
        } else {
            state.text.clone()
        };
        let max_lines = self.max_lines;
        let layout_id =
            window.request_measured_layout(style, move |known, available, window, _| {
                let width = known.width.or(match available.width {
                    AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                });
                let shaped = shape(&text, gpui::black(), None, width, window);
                let rows = row_count(&shaped.lines);
                let rows = max_lines.map_or(rows, |max_lines| rows.min(max_lines));
                size(
                    width.unwrap_or_default(),
                    window.line_height() * rows as f32,
                )
            });
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> TextPrepaint {
        let text_color = window.text_style().color;
        let line_height = window.line_height();
        let state = self.state.read(cx);
        let wrap_width = state.multiline.then_some(bounds.size.width);
        let marked = state.marked.clone();
        let display_text = state.text.clone();
        let shaped = shape(&display_text, text_color, marked, wrap_width, window);
        let placeholder = (state.text.is_empty() && !self.placeholder.is_empty()).then(|| {
            shape(
                &self.placeholder,
                self.placeholder_color,
                None,
                wrap_width,
                window,
            )
            .lines
        });

        let state = self.state.read(cx);
        let layout = TextLayout {
            lines: shaped.lines,
            line_starts: shaped.starts,
            line_tops: shaped.tops,
            line_height,
            content_height: shaped.height,
            content_width: shaped.width,
            bounds,
            display_len: display_text.len(),
        };

        let focused = state.focus_handle.is_focused(window);
        let selection = state.selection.clone();
        let mut scroll = state.scroll;
        let cursor_position = layout.position(state.cursor());

        if let Some(position) = cursor_position.filter(|_| focused && state.follows_cursor) {
            if state.multiline {
                if position.y < scroll.y {
                    scroll.y = position.y;
                } else if position.y + line_height > scroll.y + bounds.size.height {
                    scroll.y = position.y + line_height - bounds.size.height;
                }
            } else if position.x < scroll.x {
                scroll.x = position.x;
            } else if position.x + CURSOR_WIDTH > scroll.x + bounds.size.width {
                scroll.x = position.x + CURSOR_WIDTH - bounds.size.width;
            }
        }
        if state.multiline {
            scroll.x = px(0.);
            let max = (layout.content_height - bounds.size.height).max(px(0.));
            scroll.y = scroll.y.clamp(px(0.), max);
        } else {
            scroll.y = px(0.);
            let max = (layout.content_width + CURSOR_WIDTH - bounds.size.width).max(px(0.));
            scroll.x = scroll.x.clamp(px(0.), max);
        }

        let origin = bounds.origin - scroll;
        let mut selections = Vec::new();
        if !selection.is_empty() {
            let start = selection.start;
            let end = selection.end;
            for (line_ix, line) in layout.lines.iter().enumerate() {
                let line_start = layout.line_starts[line_ix];
                let line_end = line_start + line.len();
                if end < line_start || start > line_end {
                    continue;
                }
                let top = layout.line_tops[line_ix];
                let rows = line.wrap_boundaries().len() + 1;
                for row in 0..rows {
                    let row_y = row as f32 * line_height;
                    let row_start =
                        match line.closest_index_for_position(point(px(0.), row_y), line_height) {
                            Ok(index) | Err(index) => index,
                        };
                    let row_end = match line
                        .closest_index_for_position(point(px(f32::MAX / 2.), row_y), line_height)
                    {
                        Ok(index) | Err(index) => index,
                    };
                    let from = start.saturating_sub(line_start).max(row_start);
                    let to = (end - line_start.min(end)).min(row_end);
                    let continues = end > line_end && row + 1 == rows;
                    if from > to || (from == to && !continues) {
                        continue;
                    }
                    let (Some(left), Some(right)) = (
                        line.position_for_index(from, line_height),
                        line.position_for_index(to, line_height),
                    ) else {
                        continue;
                    };
                    let width = right.x - left.x + if continues { px(6.) } else { px(0.) };
                    selections.push(fill(
                        Bounds::new(
                            origin + point(left.x, top + row_y),
                            size(width, line_height),
                        ),
                        self.selection_color,
                    ));
                }
            }
        }

        let show_cursor = focused && state.cursor_visible && selection.is_empty();
        let cursor = cursor_position.filter(|_| show_cursor).map(|position| {
            let height = line_height * 0.8;
            fill(
                Bounds::new(
                    origin + point(position.x, position.y + (line_height - height) / 2.),
                    size(CURSOR_WIDTH, height),
                ),
                self.cursor_color,
            )
        });

        self.state.update(cx, |state, _| state.scroll = scroll);

        TextPrepaint {
            layout: Some(layout),
            placeholder,
            selections,
            cursor,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepaint: &mut TextPrepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (focus_handle, scroll) = {
            let state = self.state.read(cx);
            (state.focus_handle.clone(), state.scroll)
        };
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.state.clone()),
            cx,
        );
        let layout = prepaint
            .layout
            .take()
            .expect("text element is painted once");
        let origin = bounds.origin - scroll;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for selection in prepaint.selections.drain(..) {
                window.paint_quad(selection);
            }
            match prepaint.placeholder.take() {
                Some(placeholder) => {
                    let mut top = px(0.);
                    for line in &placeholder {
                        line.paint(
                            bounds.origin + point(px(0.), top),
                            layout.line_height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        )
                        .expect("painting shaped text succeeds");
                        top += line.size(layout.line_height).height;
                    }
                }
                None => {
                    for (line, top) in layout.lines.iter().zip(&layout.line_tops) {
                        line.paint(
                            origin + point(px(0.), *top),
                            layout.line_height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        )
                        .expect("painting shaped text succeeds");
                    }
                }
            }
            if let Some(cursor) = prepaint.cursor.take() {
                window.paint_quad(cursor);
            }
        });
        self.state
            .update(cx, |state, _| state.layout = Some(layout));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_between_utf8_and_utf16_offsets() {
        let text = "e🙂漢";
        assert_eq!(offset_to_utf16(text, 0), 0);
        assert_eq!(offset_to_utf16(text, 1), 1);
        assert_eq!(offset_to_utf16(text, 5), 3);
        assert_eq!(offset_to_utf16(text, 8), 4);
        assert_eq!(offset_from_utf16(text, 3), 5);
        assert_eq!(offset_from_utf16(text, 99), 8);
    }

    #[gpui::test]
    fn undo_goes_back_to_before_an_input_method(cx: &mut gpui::TestAppContext) {
        let cx = cx.add_empty_window();
        for commits in [true, false] {
            let field = cx.update(|window, cx| {
                cx.new(|cx| {
                    let mut field = TextField::new(true, window, cx);
                    field.set_text("a paragraph", cx);
                    field.select_range(0..11, cx);
                    field
                })
            });
            field.update_in(cx, |field, window, cx| {
                field.replace_and_mark_text_in_range(None, "n", Some(1..1), window, cx);
                field.replace_and_mark_text_in_range(None, "ni hao", Some(6..6), window, cx);
                if commits {
                    field.replace_text_in_range(None, "你好", window, cx);
                    assert_eq!(field.text(), "你好");
                } else {
                    field.replace_and_mark_text_in_range(None, "", Some(0..0), window, cx);
                    assert_eq!(field.text(), "");
                }
                field.undo(&Undo, window, cx);
                assert_eq!(field.text(), "a paragraph");
                field.undo(&Undo, window, cx);
                assert_eq!(field.text(), "a paragraph");
            });
        }
    }
}
