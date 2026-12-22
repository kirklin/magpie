//! The system's own preview of a file, inside Magpie's window: PDFs, videos,
//! Office documents, fonts, and whatever else has a Quick Look extension.

use std::cell::Cell;
use std::path::Path;
use std::ptr::NonNull;

use block2::RcBlock;
use gpui::{Bounds, Pixels, Window};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSEvent, NSEventMask, NSView};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quick_look_ui::{QLPreviewView, QLPreviewViewStyle};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::platform::macos::file_url;

pub struct QuickLook {
    view: Retained<QLPreviewView>,
    parent: Retained<NSView>,
    frame: Cell<Option<Bounds<Pixels>>>,
    keys: Option<Retained<AnyObject>>,
}

impl QuickLook {
    pub fn new(path: &Path, window: &Window) -> Option<Self> {
        let marker = MainThreadMarker::new()?;
        let RawWindowHandle::AppKit(handle) = HasWindowHandle::window_handle(window).ok()?.as_raw()
        else {
            return None;
        };
        let parent = unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }?;
        let view = unsafe {
            QLPreviewView::initWithFrame_style(
                QLPreviewView::alloc(marker),
                NSRect::ZERO,
                QLPreviewViewStyle::Normal,
            )
        }?;
        unsafe {
            view.setAutostarts(false);
            // Closing it a second time, when this is dropped, would abort.
            view.setShouldCloseWithWindow(false);
            view.setPreviewItem(Some(ProtocolObject::from_ref(&*file_url(path))));
        }
        view.setHidden(true);
        view.setWantsLayer(true);
        if let Some(layer) = view.layer() {
            layer.setCornerRadius(8.);
            layer.setMasksToBounds(true);
        }
        parent.addSubview(&view);
        let keys = watch_keys(&view, &parent);
        Some(Self {
            view,
            parent,
            frame: Cell::new(None),
            keys,
        })
    }

    /// Moves the view to where the preview is, or hides it while something of
    /// Magpie's own has to be in front.
    pub fn place(&self, bounds: Option<Bounds<Pixels>>) {
        if self.frame.replace(bounds) == bounds {
            return;
        }
        let Some(bounds) = bounds else {
            self.view.setHidden(true);
            return;
        };
        let height = f64::from(bounds.size.height);
        let top = f64::from(bounds.top());
        let y = if self.parent.isFlipped() {
            top
        } else {
            self.parent.bounds().size.height - top - height
        };
        self.view.setFrame(NSRect::new(
            NSPoint::new(f64::from(bounds.left()), y),
            NSSize::new(f64::from(bounds.size.width), height),
        ));
        self.view.setHidden(false);
    }
}

/// A click into a document gives it the keyboard. This hands every key back to
/// Magpie, so that typing always searches.
fn watch_keys(
    view: &Retained<QLPreviewView>,
    parent: &Retained<NSView>,
) -> Option<Retained<AnyObject>> {
    let (view, parent) = (view.clone(), parent.clone());
    let handler = RcBlock::new(move |event: NonNull<NSEvent>| {
        if let Some(window) = view.window()
            && window
                .firstResponder()
                .and_then(|responder| responder.downcast::<NSView>().ok())
                .is_some_and(|responder| responder.isDescendantOf(&view))
        {
            window.makeFirstResponder(Some(&parent));
        }
        event.as_ptr()
    });
    unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &handler) }
}

impl Drop for QuickLook {
    fn drop(&mut self) {
        if let Some(keys) = self.keys.take() {
            unsafe { NSEvent::removeMonitor(&keys) };
        }
        unsafe { self.view.close() };
        self.view.removeFromSuperview();
    }
}
