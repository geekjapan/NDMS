// SPDX-License-Identifier: AGPL-3.0-only

use std::process;

use ndms_plugins::{EditorInfo, PluginError};
use objc2::{
    MainThreadMarker, msg_send,
    rc::{Allocated, Retained, autoreleasepool},
    runtime::AnyClass,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSApplicationActivationPolicy,
    NSBackingStoreType, NSEventMask, NSRunningApplication, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_audio_toolbox::AudioUnit;
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSString};

#[link(name = "CoreAudioKit", kind = "framework")]
unsafe extern "C" {
    #[link_name = "OBJC_CLASS_$_AUGenericView"]
    static AU_GENERIC_VIEW: AnyClass;
}

#[derive(Default)]
pub struct Editor {
    window: Option<Retained<NSWindow>>,
    app: Option<Retained<NSApplication>>,
}

impl Editor {
    pub fn open(&mut self, unit: AudioUnit, title: &str) -> Result<EditorInfo, PluginError> {
        let mtm = MainThreadMarker::new().ok_or(PluginError::Protocol(
            "Audio Unit editor requires the macOS main thread",
        ))?;
        if self.status().is_none() {
            self.close();
            let app = self.app.get_or_insert_with(|| {
                let app = NSApplication::sharedApplication(mtm);
                app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
                app.finishLaunching();
                app
            });

            // CoreAudioKit owns the generic controls, and they edit this exact hosted AU.
            let view: Option<Retained<NSView>> = unsafe {
                let allocation: Allocated<NSView> = msg_send![&AU_GENERIC_VIEW, alloc];
                msg_send![allocation, initWithAudioUnit: unit]
            };
            let view = view.ok_or(PluginError::Protocol(
                "Audio Unit editor could not be created",
            ))?;
            let frame = view.frame();
            if frame.size.width <= 0.0 || frame.size.height <= 0.0 {
                return Err(PluginError::Protocol("Audio Unit editor has no size"));
            }
            let window = unsafe {
                NSWindow::initWithContentRect_styleMask_backing_defer(
                    mtm.alloc(),
                    NSRect::new(NSPoint::ZERO, frame.size),
                    NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
                    NSBackingStoreType::Buffered,
                    false,
                )
            };
            unsafe { window.setReleasedWhenClosed(false) };
            window.setTitle(&NSString::from_str(title));
            window.setContentView(Some(&view));
            window.center();
            window.makeKeyAndOrderFront(None);
            app.activate();
            self.window = Some(window);
        } else if let Some(window) = &self.window {
            window.makeKeyAndOrderFront(None);
        }
        self.status().ok_or(PluginError::Protocol(
            "Audio Unit editor did not become visible",
        ))
    }

    pub fn status(&self) -> Option<EditorInfo> {
        let window = self.window.as_ref()?;
        (window.isVisible() && window.windowNumber() > 0).then(|| EditorInfo {
            worker_pid: process::id(),
            window_number: window.windowNumber() as i64,
        })
    }

    pub fn has_window(&self) -> bool {
        self.window.is_some()
    }

    pub fn pump(&mut self) {
        let Some(app) = &self.app else { return };
        if self.window.is_none() {
            return;
        }
        autoreleasepool(|_| {
            let past = NSDate::distantPast();
            // Keep the main thread responsive to the next bounded IPC request.
            for _ in 0..8 {
                let event = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                    NSEventMask::Any,
                    Some(&past),
                    unsafe { NSDefaultRunLoopMode },
                    true,
                );
                let Some(event) = event else { break };
                app.sendEvent(&event);
            }
            app.updateWindows();
        });
        if self.status().is_none() {
            self.close();
        }
    }

    pub fn close(&mut self) {
        if let Some(window) = self.window.take() {
            let was_active = self.app.as_ref().is_some_and(|app| app.isActive());
            if window.isVisible() {
                window.close();
            }
            // Release the view and its AU listeners before the hosting worker disposes the AU.
            window.setContentView(None);
            if was_active
                && let Some(parent) =
                    NSRunningApplication::runningApplicationWithProcessIdentifier(unsafe {
                        libc::getppid()
                    })
            {
                parent.activateWithOptions(NSApplicationActivationOptions::empty());
            }
        }
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        self.close();
    }
}
