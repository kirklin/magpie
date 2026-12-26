//! Fingers on the screen of a Mac. GPUI knows what to make of touches, but on
//! macOS it never hears of them: the system gives them to gesture recognizers
//! only. Without one it turns them into clicks, and scrolling does nothing.

use std::cell::{Cell, RefCell};

use gpui::{App, Pixels, PlatformInput, Point, TouchDragEvent, TouchEvent, TouchId, TouchPhase};
use gpui::{AppContext, Window, point, px};
use objc2::rc::{Allocated, Retained};
use objc2::runtime::AnyObject;
use objc2::{
    ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSEvent, NSGestureRecognizer, NSGestureRecognizerState, NSScreen, NSTouch, NSTouchPhase,
    NSTouchTypeMask, NSView,
};
use objc2_foundation::NSPoint;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// The finger that is being followed. Magpie has no use for a second one.
struct Finger {
    identity: Retained<AnyObject>,
    id: TouchId,
    position: Point<Pixels>,
}

struct Ivars {
    finger: RefCell<Option<Finger>>,
    count: Cell<u64>,
    deliver: Box<dyn Fn(TouchEvent)>,
}

define_class!(
    // SAFETY: a gesture recognizer is made to be subclassed, and this does not
    // implement `Drop`.
    #[unsafe(super(NSGestureRecognizer))]
    #[thread_kind = MainThreadOnly]
    #[name = "MagpieTouches"]
    #[ivars = Ivars]
    struct Touches;

    impl Touches {
        #[unsafe(method(touchesBeganWithEvent:))]
        fn touches_began(&self, event: &NSEvent) {
            let _: () = unsafe { msg_send![super(self), touchesBeganWithEvent: event] };
            if self.ivars().finger.borrow().is_some() {
                return;
            }
            let began = event.touchesMatchingPhase_inView(NSTouchPhase::Began, None);
            let touch = began.iter().find(|touch| self.is_on_view(touch));
            let Some((touch, position)) =
                touch.and_then(|touch| Some((touch.clone(), self.position(&touch)?)))
            else {
                self.setState(NSGestureRecognizerState::Failed);
                return;
            };
            let id = TouchId(self.ivars().count.replace(self.ivars().count.get() + 1));
            self.ivars().finger.replace(Some(Finger {
                identity: touch.identity(),
                id,
                position,
            }));
            // From the start, or else the system clicks on its own as well.
            self.setState(NSGestureRecognizerState::Began);
            self.tell(TouchPhase::Started);
        }

        #[unsafe(method(touchesMovedWithEvent:))]
        fn touches_moved(&self, event: &NSEvent) {
            let _: () = unsafe { msg_send![super(self), touchesMovedWithEvent: event] };
            if self.follow(event, NSTouchPhase::Moved) {
                self.setState(NSGestureRecognizerState::Changed);
                self.tell(TouchPhase::Moved);
            }
        }

        #[unsafe(method(touchesEndedWithEvent:))]
        fn touches_ended(&self, event: &NSEvent) {
            let _: () = unsafe { msg_send![super(self), touchesEndedWithEvent: event] };
            if self.follow(event, NSTouchPhase::Ended) {
                self.setState(NSGestureRecognizerState::Ended);
                self.tell(TouchPhase::Ended);
            }
        }

        #[unsafe(method(touchesCancelledWithEvent:))]
        fn touches_cancelled(&self, event: &NSEvent) {
            let _: () = unsafe { msg_send![super(self), touchesCancelledWithEvent: event] };
            if self.follow(event, NSTouchPhase::Cancelled) {
                self.setState(NSGestureRecognizerState::Cancelled);
                self.tell(TouchPhase::Cancelled);
            }
        }

        #[unsafe(method(reset))]
        fn reset(&self) {
            let _: () = unsafe { msg_send![super(self), reset] };
            // The system gave up on a finger that was still there.
            self.tell(TouchPhase::Cancelled);
        }

        #[unsafe(method(locationInView:))]
        fn location_in_view(&self, view: Option<&NSView>) -> NSPoint {
            let finger = self.ivars().finger.borrow();
            let (Some(finger), Some(own)) = (finger.as_ref(), self.view()) else {
                return NSPoint::ZERO;
            };
            own.convertPoint_toView(flipped(finger.position, &own), view)
        }

        /// The edges that resize the window, and the preview of the system,
        /// have recognizers of their own.
        #[unsafe(method(canPreventGestureRecognizer:))]
        fn can_prevent(&self, other: &NSGestureRecognizer) -> bool {
            other.view() == self.view()
        }
    }
);

/// Between the coordinates of the system, which start at the bottom, and those
/// of GPUI.
fn flipped(position: Point<Pixels>, view: &NSView) -> NSPoint {
    let y = f64::from(position.y);
    let y = if view.isFlipped() {
        y
    } else {
        view.bounds().size.height - y
    };
    NSPoint::new(f64::from(position.x), y)
}

impl Touches {
    fn new(marker: MainThreadMarker, deliver: Box<dyn Fn(TouchEvent)>) -> Retained<Self> {
        let this: Allocated<Self> = Self::alloc(marker);
        let this = this.set_ivars(Ivars {
            finger: RefCell::new(None),
            count: Cell::new(0),
            deliver,
        });
        let nobody: Option<&AnyObject> = None;
        let nothing: Option<objc2::runtime::Sel> = None;
        // SAFETY: this is the initializer of the superclass.
        unsafe { msg_send![super(this), initWithTarget: nobody, action: nothing] }
    }

    /// Whether the touch is on GPUI's own view, rather than on a preview that
    /// the system shows inside of it.
    fn is_on_view(&self, touch: &NSTouch) -> bool {
        let Some(view) = self.view() else {
            return false;
        };
        let parent = unsafe { view.superview() };
        parent.is_some_and(|parent| {
            view.hitTest(touch.locationInView(Some(&parent))) == Some(view.clone())
        })
    }

    fn position(&self, touch: &NSTouch) -> Option<Point<Pixels>> {
        let view = self.view()?;
        let location = touch.locationInView(Some(&view));
        let location = flipped(point(px(location.x as f32), px(location.y as f32)), &view);
        Some(point(px(location.x as f32), px(location.y as f32)))
    }

    /// Notes where the finger is now if it is in this `phase`.
    fn follow(&self, event: &NSEvent, phase: NSTouchPhase) -> bool {
        let mut finger = self.ivars().finger.borrow_mut();
        let Some(finger) = finger.as_mut() else {
            return false;
        };
        let touches = event.touchesMatchingPhase_inView(phase, None);
        let touch = touches.iter().find(|touch| {
            let identity = touch.identity();
            unsafe { msg_send![&*finger.identity, isEqual: &*identity] }
        });
        let Some(position) = touch.and_then(|touch| self.position(&touch)) else {
            return false;
        };
        finger.position = position;
        true
    }

    /// Tells GPUI about the finger, which is forgotten when it is gone.
    fn tell(&self, phase: TouchPhase) {
        let is_gone = matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled);
        let event = self
            .ivars()
            .finger
            .borrow()
            .as_ref()
            .map(|finger| TouchEvent {
                id: finger.id,
                phase,
                position: finger.position,
                predicted_position: None,
                force: None,
            });
        let Some(event) = event else {
            return;
        };
        if is_gone {
            self.ivars().finger.take();
        }
        // A tap may close the window, and this goes with it.
        let _this = self.retain();
        (self.ivars().deliver)(event);
    }
}

fn native_view(window: &Window) -> Option<Retained<NSView>> {
    let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw()
    else {
        return None;
    };
    // SAFETY: the view lives at least as long as the window that was just asked.
    unsafe { Retained::retain(handle.ns_view.as_ptr().cast()) }
}

/// Lets `window` be used with a finger. Only macOS 27 and later have screens
/// for that.
pub fn listen(window: &Window, cx: &App) {
    let Some(marker) = MainThreadMarker::new() else {
        return;
    };
    let knows_touch: bool = unsafe {
        msg_send![NSScreen::class(), instancesRespondToSelector: sel!(touchCapabilities)]
    };
    let Some(view) = native_view(window).filter(|_| knows_touch) else {
        return;
    };
    let handle = window.window_handle();
    let app = cx.to_async();
    let deliver = move |event| {
        let updated = app.clone().update_window(handle, |_, window, cx| {
            window.dispatch_event(PlatformInput::Touch(event), cx);
        });
        if let Err(error) = updated {
            log::debug!("a touch came too late: {error:#}");
        }
    };
    let touches = Touches::new(marker, Box::new(deliver));
    touches.setAllowedTouchTypes(NSTouchTypeMask::Direct);
    view.addGestureRecognizer(&touches);
}

thread_local! {
    /// Where on the screen the window and the finger were when the finger
    /// began to move the window.
    static GRIP: Cell<Option<(NSPoint, NSPoint)>> = const { Cell::new(None) };
}

/// Moves the window along with a finger. The system only does it for a mouse.
pub fn drag_window(event: &TouchDragEvent, window: &Window, cx: &App) {
    let Some(view) = native_view(window) else {
        return;
    };
    let Some(native) = view.window() else {
        return;
    };
    let finger =
        native.convertPointToScreen(view.convertPoint_toView(flipped(event.position, &view), None));
    if event.phase == TouchPhase::Started {
        GRIP.set(Some((native.frame().origin, finger)));
    }
    let Some((origin, start)) = GRIP.get() else {
        return;
    };
    if matches!(event.phase, TouchPhase::Ended | TouchPhase::Cancelled) {
        GRIP.set(None);
    }
    let mut origin = NSPoint::new(origin.x + finger.x - start.x, origin.y + finger.y - start.y);
    // The bar to move it by must stay in reach, below the menu bar.
    if let Some(screen) = native.screen() {
        let free = screen.visibleFrame();
        origin.y = origin
            .y
            .min(free.origin.y + free.size.height - native.frame().size.height);
    }
    // Moving it right now would tell GPUI in the middle of something else.
    cx.spawn(async move |_| native.setFrameOrigin(origin))
        .detach();
}
