// SPDX-License-Identifier: AGPL-3.0-only

use std::{ffi::c_void, ptr};

use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{
    NSApplication, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSTextView, NSView,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use vst::{
    api::{AEffect, HostCallbackProc},
    host::OpCode as HostOp,
    plugin::OpCode,
};

#[repr(C)]
struct Rect {
    top: i16,
    left: i16,
    bottom: i16,
    right: i16,
}

const SIZE: Rect = Rect {
    top: 0,
    left: 0,
    bottom: 150,
    right: 320,
};
const INVALID: Rect = Rect {
    top: 0,
    left: 0,
    bottom: 150,
    right: -1,
};

#[derive(Default)]
pub(super) struct FixtureEditor {
    child: Option<Retained<NSTextView>>,
    resize_pending: bool,
    key_probe_pending: bool,
    pub(super) status: f32,
}

impl FixtureEditor {
    pub(super) fn dispatch(
        &mut self,
        host: HostCallbackProc,
        effect: *mut AEffect,
        op: OpCode,
        data: *mut c_void,
        _: &mut [u8; 4],
    ) -> isize {
        match op {
            OpCode::EditorGetRect if !data.is_null() => {
                let rect = if cfg!(feature = "invalid-editor") && self.child.is_some() {
                    &INVALID
                } else {
                    &SIZE
                };
                unsafe { data.cast::<*const Rect>().write(rect) };
                1
            }
            OpCode::EditorOpen if !data.is_null() => {
                let Some(main) = MainThreadMarker::new() else {
                    return -1;
                };
                let parent = unsafe { &*data.cast::<NSView>() };
                let Some(window) = parent.window() else {
                    return -1;
                };
                let text = NSTextView::initWithFrame(main.alloc(), text_frame(320.0, 150.0));
                text.setString(&NSString::from_str("NDMS VST2 editor fixture"));
                parent.addSubview(&text);
                window.makeFirstResponder(Some(&text));
                self.child = Some(text);
                if host(
                    effect,
                    HostOp::CanDo as i32,
                    0,
                    0,
                    c"sizeWindow".as_ptr().cast_mut().cast(),
                    0.0,
                ) != 1
                {
                    return -1;
                }
                // The hosted window must also accept editors returning zero after attaching.
                0
            }
            OpCode::EditorIdle if self.resize_pending => {
                self.resize_pending = false;
                if resize(host, effect, 436, 218) == 1
                    && let Some(child) = &self.child
                {
                    child.setFrame(text_frame(436.0, 218.0));
                    self.status = 0.75;
                }
                1
            }
            OpCode::EditorIdle if self.key_probe_pending => {
                if let Some(main) = MainThreadMarker::new() {
                    let app = NSApplication::sharedApplication(main);
                    if app
                        .nextEventMatchingMask_untilDate_inMode_dequeue(
                            NSEventMask::KeyDown | NSEventMask::KeyUp,
                            None,
                            &NSString::from_str("kCFRunLoopDefaultMode"),
                            false,
                        )
                        .is_none()
                    {
                        self.key_probe_pending = false;
                        self.status = 0.875;
                    }
                }
                1
            }
            OpCode::EditorClose => {
                if let Some(child) = self.child.take() {
                    child.removeFromSuperview();
                    self.status = 0.5;
                }
                self.resize_pending = false;
                self.key_probe_pending = false;
                1
            }
            _ => 0,
        }
    }

    pub(super) fn command(&mut self, host: HostCallbackProc, effect: *mut AEffect, value: f32) {
        match (value * 10.0).round() as u8 {
            2 => self.post_key(true, true),
            4 => self.post_key(false, true),
            5 => self.post_key(false, false),
            6 => {
                if resize(host, effect, i32::MAX, 0) == 0
                    && resize(host, ptr::null_mut(), 390, 220) == 0
                {
                    self.status = 0.25;
                }
            }
            7 => {
                let address = effect as usize;
                let reply =
                    std::thread::spawn(move || resize(host, address as *mut AEffect, 480, 260));
                if reply.join().is_ok_and(|value| value == 0) {
                    self.status = 0.125;
                }
            }
            8 => self.resize_pending = true,
            10 if self.child.is_some() => std::process::exit(86),
            _ => {}
        }
    }

    fn post_key(&mut self, typing: bool, release: bool) {
        let Some(main) = MainThreadMarker::new() else {
            return;
        };
        let Some(text) = &self.child else { return };
        let Some(window) = text.window() else { return };
        if !window.makeFirstResponder(typing.then_some(&**text)) {
            return;
        }
        let app = NSApplication::sharedApplication(main);
        let character = NSString::from_str("a");
        self.status = 0.0;
        // More events than one worker pump can consume. Completion comes from EditorIdle.
        for _ in 0..32 {
            let event = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                NSEventType::ApplicationDefined, NSPoint::ZERO, NSEventModifierFlags::empty(),
                0.0, window.windowNumber(), None, 0, 0, 0,
            ).unwrap();
            app.postEvent_atStart(&event, false);
        }
        let batch = [
            (NSEventType::KeyDown, false),
            (NSEventType::KeyDown, true),
            (NSEventType::KeyUp, false),
        ];
        let count = if release { batch.len() } else { 1 };
        for (op, repeat) in batch.into_iter().take(count) {
            let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                op, NSPoint::ZERO, NSEventModifierFlags::empty(), 0.0, window.windowNumber(),
                None, &character, &character, repeat, 0,
            );
            if let Some(event) = event {
                app.postEvent_atStart(&event, false);
            }
        }
        self.key_probe_pending = true;
    }
}

fn resize(host: HostCallbackProc, effect: *mut AEffect, width: i32, height: isize) -> isize {
    host(
        effect,
        HostOp::SizeWindow as i32,
        width,
        height,
        ptr::null_mut(),
        0.0,
    )
}

fn text_frame(width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::ZERO, NSSize::new(width, height))
}
