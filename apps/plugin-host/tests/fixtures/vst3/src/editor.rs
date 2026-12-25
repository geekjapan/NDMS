// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    cell::{Cell, RefCell},
    ffi::{CStr, c_void},
    ptr,
    sync::{
        Arc,
        atomic::{AtomicPtr, Ordering},
    },
};

use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{
    NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSTextView, NSView,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use vst3::{Class, ComRef, ComWrapper, Steinberg::*};

const INITIAL: ViewRect = ViewRect {
    left: 0,
    top: 0,
    right: 320,
    bottom: 140,
};
const RESIZED: ViewRect = ViewRect {
    left: 0,
    top: 0,
    right: 420,
    bottom: 210,
};

struct View {
    child: RefCell<Option<Retained<NSTextView>>>,
    frame: Cell<*mut IPlugFrame>,
    self_view: Cell<*mut IPlugView>,
    rect: Cell<ViewRect>,
    controller: Controller,
}

#[derive(Clone, Default)]
pub(super) struct Controller(Arc<AtomicPtr<NSTextView>>);

impl Controller {
    pub(super) fn create(&self) -> *mut IPlugView {
        let wrapper = ComWrapper::new(View {
            child: RefCell::new(None),
            frame: Cell::new(ptr::null_mut()),
            self_view: Cell::new(ptr::null_mut()),
            rect: Cell::new(INITIAL),
            controller: self.clone(),
        });
        let view = wrapper.to_com_ptr::<IPlugView>().unwrap();
        wrapper.self_view.set(view.as_ptr());
        view.into_raw()
    }

    /// Test fixture only: enqueue native events on this worker's own AppKit queue.
    pub(super) fn post_probe_key(&self, editing: bool) -> tresult {
        let Some(main) = MainThreadMarker::new() else {
            return kInvalidArgument;
        };
        // Attachment and removal also run on this thread. Removal clears the pointer first.
        let Some(text) = (unsafe { self.0.load(Ordering::Relaxed).as_ref() }) else {
            return kInvalidArgument;
        };
        let Some(window) = text.window() else {
            return kInvalidArgument;
        };
        if !window.makeFirstResponder(editing.then_some(text)) {
            return kResultFalse;
        }
        let app = NSApplication::sharedApplication(main);
        let character = NSString::from_str("a");
        for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
            let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                kind, NSPoint::ZERO, NSEventModifierFlags::empty(), 0.0,
                window.windowNumber(), None, &character, &character, false, 0,
            );
            let Some(event) = event else {
                return kResultFalse;
            };
            app.postEvent_atStart(&event, false);
        }
        kResultOk
    }
}

impl Class for View {
    type Interfaces = (IPlugView,);
}

impl IPlugViewTrait for View {
    unsafe fn isPlatformTypeSupported(&self, platform: FIDString) -> tresult {
        if !platform.is_null() && unsafe { CStr::from_ptr(platform) } == c"NSView" {
            kResultOk
        } else {
            kResultFalse
        }
    }

    unsafe fn attached(&self, parent: *mut c_void, platform: FIDString) -> tresult {
        let Some(main) = MainThreadMarker::new() else {
            return kInvalidArgument;
        };
        if parent.is_null() || unsafe { self.isPlatformTypeSupported(platform) } != kResultOk {
            return kInvalidArgument;
        }
        let parent = unsafe { &*parent.cast::<NSView>() };
        let Some(window) = parent.window() else {
            return kInvalidArgument;
        };
        let text = NSTextView::initWithFrame(main.alloc(), frame(INITIAL));
        text.setString(&NSString::from_str("NDMS editor fixture"));
        parent.addSubview(&text);
        window.makeFirstResponder(Some(&text));
        self.controller
            .0
            .store(Retained::as_ptr(&text).cast_mut(), Ordering::Relaxed);
        self.child.replace(Some(text));
        if let Some(host) = unsafe { ComRef::from_raw(self.frame.get()) } {
            let mut rect = RESIZED;
            if unsafe { host.resizeView(self.self_view.get(), &mut rect) } != kResultOk {
                self.rect.set(INITIAL);
            }
        }
        kResultOk
    }

    unsafe fn removed(&self) -> tresult {
        if let Some(text) = self.child.take() {
            self.controller.0.store(ptr::null_mut(), Ordering::Relaxed);
            text.removeFromSuperview();
        }
        kResultOk
    }

    unsafe fn onWheel(&self, _: f32) -> tresult {
        kResultFalse
    }
    unsafe fn onKeyDown(&self, _: char16, _: i16, _: i16) -> tresult {
        kResultFalse
    }
    unsafe fn onKeyUp(&self, _: char16, _: i16, _: i16) -> tresult {
        kResultFalse
    }

    unsafe fn getSize(&self, output: *mut ViewRect) -> tresult {
        let Some(output) = (unsafe { output.as_mut() }) else {
            return kInvalidArgument;
        };
        *output = self.rect.get();
        kResultOk
    }

    unsafe fn onSize(&self, input: *mut ViewRect) -> tresult {
        let Some(&size) = (unsafe { input.as_ref() }) else {
            return kInvalidArgument;
        };
        self.rect.set(size);
        if let Some(child) = self.child.borrow().as_ref() {
            child.setFrame(frame(size));
        }
        kResultOk
    }

    unsafe fn onFocus(&self, _: TBool) -> tresult {
        kResultOk
    }

    unsafe fn setFrame(&self, frame: *mut IPlugFrame) -> tresult {
        self.frame.set(frame);
        kResultOk
    }

    unsafe fn canResize(&self) -> tresult {
        kResultOk
    }

    unsafe fn checkSizeConstraint(&self, _: *mut ViewRect) -> tresult {
        kResultOk
    }
}

fn frame(rect: ViewRect) -> NSRect {
    NSRect::new(
        NSPoint::ZERO,
        NSSize::new(
            f64::from(rect.right - rect.left),
            f64::from(rect.bottom - rect.top),
        ),
    )
}
