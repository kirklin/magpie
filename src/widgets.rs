//! Small pieces the windows are put together from.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, App, Bounds, BoxShadow, ClickEvent, DispatchPhase, Div,
    ElementId, FontWeight, HitboxBehavior, Hsla, IntoElement, MouseButton, MouseEvent,
    ScrollHandle, SharedString, Stateful, Window, canvas, div, ease_out_quint, fill, hsla, point,
    prelude::*, px, size,
};
use lucide_icons::Icon;

use crate::theme::{Theme, theme};

pub fn icon(icon: Icon, size: f32, color: Hsla) -> Div {
    div()
        .flex_none()
        .font_family("lucide")
        .text_size(px(size))
        .line_height(px(size))
        .text_color(color)
        .child(SharedString::from(icon.unicode().to_string()))
}

/// How the keys of a binding are labelled, like ⌘ and K for `secondary-k`.
fn cap_labels(keys: &str) -> Vec<SharedString> {
    let mac = cfg!(target_os = "macos");
    // Modifiers come in the order the system menus use.
    let mut parts: Vec<&str> = keys.split('-').collect();
    let key = parts.pop().unwrap_or_default();
    let order = |modifier: &&str| {
        ["ctrl", "alt", "shift", "secondary"]
            .iter()
            .position(|other| other == modifier)
    };
    parts.sort_by_key(order);
    parts
        .into_iter()
        .chain([key])
        .map(|part| match (part, mac) {
            ("secondary", true) => "⌘".into(),
            ("secondary" | "ctrl", _) => "Ctrl".into(),
            ("alt", true) => "⌥".into(),
            ("alt", false) => "Alt".into(),
            ("shift", true) => "⇧".into(),
            ("shift", false) => "Shift".into(),
            ("enter", _) => "↵".into(),
            ("escape", _) => "Esc".into(),
            ("backspace", true) => "⌫".into(),
            ("backspace", false) => "Backspace".into(),
            (key, _) => key.to_uppercase().into(),
        })
        .collect()
}

pub fn cap(label: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .min_w(px(20.))
        .h(px(20.))
        .px(px(5.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .bg(theme.key)
        .text_size(px(11.))
        .line_height(px(11.))
        .text_color(theme.secondary)
        .child(label.into())
}

pub fn key_caps(keys: &str, theme: &Theme) -> Div {
    div()
        .flex()
        .flex_none()
        .gap(px(3.))
        .children(cap_labels(keys).into_iter().map(|label| cap(label, theme)))
}

/// The surface of menus and dialogs, above everything else.
pub fn floating(theme: &Theme) -> Div {
    div()
        .rounded(px(12.))
        .bg(theme.menu)
        .border_1()
        .border_color(theme.border)
        .shadow(vec![
            BoxShadow {
                color: hsla(0., 0., 0., if theme.dark { 0.45 } else { 0.16 }),
                offset: point(px(0.), px(12.)),
                blur_radius: px(32.),
                spread_radius: px(-4.),
                inset: false,
            },
            BoxShadow {
                color: hsla(0., 0., 0., if theme.dark { 0.3 } else { 0.08 }),
                offset: point(px(0.), px(2.)),
                blur_radius: px(6.),
                spread_radius: px(0.),
                inset: false,
            },
        ])
        .occlude()
}

/// Lets something appear by fading in while it moves into place from `below`
/// pixels further down.
pub fn appear(element: Div, id: impl Into<ElementId>, below: f32) -> AnyElement {
    let animation = Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint());
    element
        .relative()
        .with_animation(id, animation, move |element, progress| {
            element.opacity(progress).top(px(below * (1. - progress)))
        })
        .into_any_element()
}

/// Without this, clicking takes the focus away from the search field. What is
/// behind the element can still be scrolled, such as the list a row is in.
pub fn keeps_focus<E: InteractiveElement>(element: E) -> E {
    element
        .block_mouse_except_scroll()
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
}

/// Covers the element it is a child of, and hears of the gestures of a finger
/// that begin there, unless something in front takes them.
pub fn on_gesture<E: MouseEvent>(
    listener: impl Fn(&E, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            window.on_mouse_event(move |event: &E, phase, window, cx| {
                if phase == DispatchPhase::Bubble && hitbox.is_hovered(window) {
                    cx.stop_propagation();
                    listener(event, window, cx);
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

/// Like [`keeps_focus`], but nothing behind the element notices the mouse at
/// all. Menus need this, and so does everything in the bars that move the
/// window: Windows would move it instead of sending the click.
pub fn stands_alone<E: InteractiveElement>(element: E) -> E {
    keeps_focus(element).occlude()
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    Plain,
    Accent,
    Danger,
    /// Opens a dialog that asks before anything is lost.
    Careful,
}

pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tone: Tone,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let theme = theme(cx);
    let (background, color) = match tone {
        Tone::Plain => (theme.key, theme.text),
        Tone::Accent => (theme.accent, theme.on_accent),
        Tone::Danger => (theme.danger, theme.on_accent),
        Tone::Careful => (theme.key, theme.danger),
    };
    keeps_focus(div().id(id))
        .h(px(28.))
        .px(px(12.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .bg(background)
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .hover(|this| this.opacity(0.85))
        .active(|this| this.opacity(0.7))
        .child(label.into())
        .on_click(on_click)
}

pub fn switch(
    id: impl Into<ElementId>,
    on: bool,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let theme = theme(cx);
    keeps_focus(div().id(id))
        .w(px(36.))
        .h(px(21.))
        .p(px(2.))
        .flex()
        .flex_none()
        .rounded_full()
        .bg(if on { theme.accent } else { theme.key })
        .when(on, |this| this.justify_end())
        .child(
            div()
                .size(px(17.))
                .rounded_full()
                .bg(gpui::white())
                .shadow_sm(),
        )
        .on_click(on_click)
}

/// A row of choices of which one is picked.
pub fn segments<T: Copy + PartialEq + 'static>(
    id: &'static str,
    options: impl IntoIterator<Item = (T, SharedString)>,
    picked: T,
    cx: &App,
    on_pick: impl Fn(T, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    let theme = theme(cx);
    div()
        .p(px(2.))
        .flex()
        .flex_none()
        .gap(px(2.))
        .rounded(px(8.))
        .bg(theme.raised)
        .children(
            options
                .into_iter()
                .enumerate()
                .map(|(index, (value, label))| {
                    let on_pick = on_pick.clone();
                    let picked = value == picked;
                    keeps_focus(div().id((id, index)))
                        .h(px(24.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .rounded(px(6.))
                        .text_size(px(12.))
                        .text_color(if picked { theme.text } else { theme.secondary })
                        .when(picked, |this| {
                            this.bg(theme.active).font_weight(FontWeight::MEDIUM)
                        })
                        .when(!picked, |this| {
                            this.hover(|this| this.text_color(theme.text))
                        })
                        .child(label)
                        .on_click(move |_, window, cx| on_pick(value, window, cx))
                }),
        )
}

/// Shown in place of content: what is missing, and what to do about it.
pub fn empty(
    mark: Icon,
    title: impl Into<SharedString>,
    hint: impl Into<SharedString>,
    theme: &Theme,
) -> Div {
    div()
        .size_full()
        .p(px(24.))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .text_center()
        .child(icon(mark, 28., theme.tertiary).pb(px(6.)))
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.secondary)
                .child(title.into()),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(theme.tertiary)
                .child(hint.into()),
        )
}

/// The thumb of a scroll bar over the right edge of a list, or nothing when
/// everything is in view. It comes after the list, whose size and position are
/// only known once it is laid out.
pub fn scroll_thumb(handle: &ScrollHandle, theme: &Theme) -> impl IntoElement + use<> {
    let (handle, color) = (handle.clone(), theme.active);
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let height = bounds.size.height;
            let hidden = handle.max_offset().y;
            if hidden <= px(0.5) || height <= px(0.) {
                return;
            }
            let length = (height * (height / (height + hidden))).max(px(28.));
            let scrolled = (-handle.offset().y / hidden).clamp(0., 1.);
            let place = point(
                bounds.right() - px(7.),
                bounds.top() + (height - length) * scrolled,
            );
            let thumb = Bounds::new(place, size(px(5.), length));
            window.paint_quad(fill(thumb, color).corner_radii(px(2.5)));
        },
    )
    .absolute()
    .inset_0()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::Pixels;

    #[test]
    fn caps_follow_the_order_of_the_menus() {
        let expected: &[&str] = if cfg!(target_os = "macos") {
            &["⌥", "⌘", "C"]
        } else {
            &["Alt", "Ctrl", "C"]
        };
        assert_eq!(cap_labels("alt-secondary-c"), expected);
        assert_eq!(cap_labels("enter"), ["↵"]);
    }

    struct Rows {
        scroll: ScrollHandle,
        row: fn(Stateful<Div>) -> Stateful<Div>,
    }

    impl Render for Rows {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("rows")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .children((0..100).map(|row| (self.row)(div().id(row)).h(px(40.)).w_full()))
        }
    }

    /// How far two fingers move a list while the pointer is over a row.
    fn scrolled(row: fn(Stateful<Div>) -> Stateful<Div>, cx: &mut gpui::TestAppContext) -> Pixels {
        let scroll = ScrollHandle::new();
        let rows = Rows {
            scroll: scroll.clone(),
            row,
        };
        let (_, cx) = cx.add_window_view(|_, _| rows);
        cx.simulate_event(gpui::ScrollEvent {
            position: point(px(50.), px(50.)),
            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-30.))),
            ..Default::default()
        });
        scroll.offset().y
    }

    /// Puts a finger on the first row, and returns what the row heard of it.
    fn touch(
        steps: &[(gpui::TouchPhase, f32)],
        wait: Duration,
        cx: &mut gpui::TestAppContext,
    ) -> (Vec<&'static str>, Pixels) {
        struct Touched(ScrollHandle, Rc<RefCell<Vec<&'static str>>>);

        impl Render for Touched {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let (clicks, holds) = (self.1.clone(), self.1.clone());
                let row = keeps_focus(div().id("row"))
                    .relative()
                    .h(px(4000.))
                    .w_full()
                    .on_click(move |_, _, _| clicks.borrow_mut().push("click"))
                    .child(on_gesture(
                        move |event: &gpui::LongPressEvent, window, _| {
                            if event.phase == gpui::TouchPhase::Started {
                                window.prevent_default();
                                holds.borrow_mut().push("hold");
                            }
                        },
                    ));
                div()
                    .id("rows")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.0)
                    .child(row)
            }
        }

        let (scroll, heard) = (ScrollHandle::new(), Rc::default());
        let view = Touched(scroll.clone(), Rc::clone(&heard));
        let (_, cx) = cx.add_window_view(|_, _| view);
        for (phase, y) in steps {
            cx.simulate_event(gpui::TouchEvent {
                id: gpui::TouchId(1),
                phase: *phase,
                position: point(px(50.), px(*y)),
                predicted_position: None,
                force: None,
            });
            cx.executor().advance_clock(wait);
            cx.run_until_parked();
        }
        let heard = heard.borrow().clone();
        (heard, scroll.offset().y)
    }

    #[gpui::test]
    fn a_finger_clicks_scrolls_and_holds(cx: &mut gpui::TestAppContext) {
        use gpui::TouchPhase::{Ended, Moved, Started};

        let (brief, long) = (Duration::from_millis(8), Duration::from_secs(1));
        let tap = [(Started, 200.), (Ended, 200.)];
        assert_eq!(touch(&tap, brief, cx), (vec!["click"], px(0.)));
        assert_eq!(touch(&tap, long, cx), (vec!["hold"], px(0.)));
        let swipe = [(Started, 200.), (Moved, 150.), (Moved, 100.), (Ended, 100.)];
        let (heard, offset) = touch(&swipe, brief, cx);
        assert!(heard.is_empty(), "{heard:?}");
        assert!(offset < px(-50.), "{offset}");
    }

    #[gpui::test]
    fn only_what_stands_alone_keeps_a_list_from_scrolling(cx: &mut gpui::TestAppContext) {
        assert_eq!(scrolled(keeps_focus, cx), px(-30.));
        assert_eq!(scrolled(stands_alone, cx), px(0.));
    }
}
