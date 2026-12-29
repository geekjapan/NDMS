// SPDX-License-Identifier: AGPL-3.0-only

use std::process;

use ndms_plugins::{EditorInfo, EditorKeyEvent, EditorKeyRouter, PluginError};
use objc2::{
    MainThreadMarker, msg_send,
    rc::{Allocated, Retained, autoreleasepool},
    runtime::{AnyClass, AnyObject, AnyProtocol, NSObjectProtocol},
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent, NSEventMask,
    NSEventModifierFlags, NSEventType, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSPoint, NSRange, NSRect, NSSize, NSString};

use crate::backend::PluginBackend;

mod au;

#[link(name = "CoreAudioKit", kind = "framework")]
unsafe extern "C" {
    #[link_name = "OBJC_CLASS_$_AUGenericView"]
    static AU_GENERIC_VIEW: AnyClass;
}

#[derive(Default)]
pub struct Editor {
    window: Option<Retained<NSWindow>>,
    au_factory: Option<Retained<AnyObject>>,
    pub(crate) preview: crate::editor_preview::EditorPreview,
    keys: EditorKeyRouter,
    focus: WindowFocus,
    embedded: bool,
    app: Option<Retained<NSApplication>>,
}

impl Editor {
    pub fn open(&mut self, backend: &mut dyn PluginBackend) -> Result<EditorInfo, PluginError> {
        let mtm = MainThreadMarker::new().ok_or(PluginError::Protocol(
            "plugin editor requires the macOS main thread",
        ))?;
        if self.status().is_none() {
            self.close(backend);
            self.preview.begin();
            self.app.get_or_insert_with(|| {
                let app = NSApplication::sharedApplication(mtm);
                app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
                app.finishLaunching();
                app
            });

            let au = backend.editor_target();
            let view: Retained<NSView> = match au {
                Some((unit, root)) => {
                    if let Some((view, factory)) = au::native_view(unit, root, mtm) {
                        self.au_factory = Some(factory);
                        view
                    } else {
                        let view: Option<Retained<NSView>> = unsafe {
                            let allocation: Allocated<NSView> = msg_send![&AU_GENERIC_VIEW, alloc];
                            msg_send![allocation, initWithAudioUnit: unit]
                        };
                        view.ok_or(PluginError::Protocol(
                            "Audio Unit editor could not be created",
                        ))?
                    }
                }
                None => NSView::initWithFrame(
                    mtm.alloc(),
                    NSRect::new(NSPoint::ZERO, NSSize::new(320.0, 180.0)),
                ),
            };
            let frame = view.frame();
            if !valid_size(frame.size) {
                return Err(PluginError::Protocol(
                    "plugin editor has invalid dimensions",
                ));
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
            window.setTitle(&NSString::from_str(&backend.info().descriptor.name));
            window.setContentView(Some(&view));
            if au.is_none() {
                let (width, height) = backend.attach_editor(&view)?;
                let size = NSSize::new(f64::from(width), f64::from(height));
                if !valid_size(size) {
                    backend.detach_editor();
                    return Err(PluginError::Protocol(
                        "plugin editor has invalid dimensions",
                    ));
                }
                window.setContentSize(size);
                self.embedded = true;
            }
            window.center();
            self.window = Some(window);
        }
        if let Some(window) = &self.window {
            if ndms_plugins::transparent_editor_probe() {
                window.setHasShadow(false);
                window.setIgnoresMouseEvents(true);
                window.setAlphaValue(0.0);
                if window.alphaValue() != 0.0 || !window.ignoresMouseEvents() {
                    self.close(backend);
                    return Err(PluginError::Protocol("cannot isolate the editor probe"));
                }
                window.orderBack(None);
            } else {
                window.orderFrontRegardless();
            }
        }
        if let Some(info) = self.status() {
            Ok(info)
        } else {
            self.close(backend);
            Err(PluginError::Protocol(
                "plugin editor did not become visible",
            ))
        }
    }

    pub fn status(&self) -> Option<EditorInfo> {
        let window = self.window.as_ref()?;
        let size = window.contentView()?.frame().size;
        (window.isVisible() && window.windowNumber() > 0 && valid_size(size)).then(|| EditorInfo {
            worker_pid: process::id(),
            window_number: window.windowNumber() as i64,
            width: size.width.round() as u32,
            height: size.height.round() as u32,
            text_input: takes_typing(window),
        })
    }

    pub fn has_window(&self) -> bool {
        self.window.is_some()
    }

    pub fn pump(&mut self, backend: &mut dyn PluginBackend) {
        let (Some(app), Some(window)) = (&self.app, &self.window) else {
            return;
        };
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
                self.focus
                    .observe(app.isActive() && window.isKeyWindow(), &mut self.keys);
                let Some(event) = event else { break };
                if !self.focus.can_capture()
                    || !route_key(&mut self.keys, window.windowNumber(), &event, || {
                        takes_typing(window)
                    })
                {
                    app.sendEvent(&event);
                }
            }
            app.updateWindows();
        });
        self.focus
            .observe(app.isActive() && window.isKeyWindow(), &mut self.keys);
        if self.status().is_none() {
            self.close(backend);
        } else {
            autoreleasepool(|_| backend.idle_editor());
        }
    }

    pub fn service(
        &mut self,
        backend: &mut dyn PluginBackend,
        claims: &[i32],
    ) -> (Option<EditorInfo>, Vec<EditorKeyEvent>) {
        self.keys.set_claimed(claims);
        self.pump(backend);
        (self.status(), self.keys.drain())
    }

    pub fn close(&mut self, backend: &mut dyn PluginBackend) {
        if let Some(window) = &self.window {
            self.preview.capture(|| {
                autoreleasepool(|_| {
                    let view = window.contentView()?;
                    crate::editor_preview::capture(&view)
                })
            });
        }
        if std::mem::take(&mut self.embedded) {
            backend.detach_editor();
        }
        self.release_window();
    }

    fn release_window(&mut self) {
        self.keys.release_all();
        self.focus = WindowFocus::default();
        if let Some(window) = self.window.take() {
            if window.isVisible() {
                window.close();
            }
            // Release the view and its AU listeners before the hosting worker disposes the AU.
            window.setContentView(None);
        }
        self.au_factory = None;
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        self.release_window();
    }
}

pub(crate) fn valid_size(size: NSSize) -> bool {
    (1.0..=4096.0).contains(&size.width) && (1.0..=4096.0).contains(&size.height)
}

fn takes_typing(window: &NSWindow) -> bool {
    let Some(responder) = window.firstResponder() else {
        return false;
    };
    if responder.isKindOfClass(objc2::class!(NSText)) {
        return true;
    }
    AnyProtocol::get(c"NSTextInputClient").is_some_and(|protocol| {
        if !responder.conformsToProtocol(protocol) {
            return false;
        }
        // NSTextInputClient requires selectedRange and uses NSNotFound when inactive.
        let selection: NSRange = unsafe { msg_send![&*responder, selectedRange] };
        selection.location != isize::MAX as usize
    })
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum WindowFocus {
    #[default]
    Unfocused,
    Active,
    Deactivated,
}

impl WindowFocus {
    fn observe(&mut self, active: bool, keys: &mut EditorKeyRouter) {
        if active {
            *self = Self::Active;
        } else if *self == Self::Active {
            keys.release_all();
            *self = Self::Deactivated;
        }
    }

    fn can_capture(self) -> bool {
        // A background viewer can receive locally posted events before its first focus.
        // Events queued before losing focus must not establish new app-owned presses.
        self != Self::Deactivated
    }
}

fn route_key(
    keys: &mut EditorKeyRouter,
    window_number: isize,
    event: &NSEvent,
    takes_typing: impl FnOnce() -> bool,
) -> bool {
    let down = match event.r#type() {
        NSEventType::KeyDown => true,
        NSEventType::KeyUp => false,
        _ => return false,
    };
    if event.windowNumber() != window_number {
        return false;
    }
    if down && event.isARepeat() {
        return keys.owns_press(event.keyCode());
    }
    let modifiers = event.modifierFlags().intersects(
        NSEventModifierFlags::Command
            | NSEventModifierFlags::Control
            | NSEventModifierFlags::Option
            | NSEventModifierFlags::Shift,
    );
    let typing = down && takes_typing();
    let token = event
        .charactersIgnoringModifiers()
        .filter(|characters| characters.length() > 0)
        .map_or(0, |characters| i32::from(characters.characterAtIndex(0)));
    keys.route(event.keyCode(), token, down, modifiers, typing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_event_routing_is_local_and_respects_text_entry() {
        autoreleasepool(|_| {
            let key = NSString::from_str("a");
            let event = |kind, modifiers, window| {
                NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                    kind, NSPoint::ZERO, modifiers, 0.0, window, None, &key, &key, false, 0,
                )
                .unwrap()
            };
            let mut keys = EditorKeyRouter::default();
            keys.set_claimed(&[65]);
            let down = event(NSEventType::KeyDown, NSEventModifierFlags::empty(), 17);
            let modified = event(NSEventType::KeyDown, NSEventModifierFlags::Command, 17);
            let up = event(NSEventType::KeyUp, NSEventModifierFlags::Shift, 17);
            assert!(!route_key(&mut keys, 42, &down, || false));
            assert!(!route_key(&mut keys, 17, &down, || true));
            assert!(!route_key(&mut keys, 17, &modified, || false));
            assert!(route_key(&mut keys, 17, &down, || false));
            keys.set_claimed(&[]);
            assert!(route_key(&mut keys, 17, &up, || true));
            assert_eq!(
                keys.drain(),
                [
                    EditorKeyEvent {
                        token: 65,
                        down: true
                    },
                    EditorKeyEvent {
                        token: 65,
                        down: false
                    },
                ],
            );
        });
    }

    #[test]
    fn repeats_cannot_start_a_press_after_typing_or_deactivation() {
        autoreleasepool(|_| {
            let text = NSString::from_str("a");
            let event = |kind, repeat| {
                NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                    kind, NSPoint::ZERO, NSEventModifierFlags::empty(), 0.0, 17, None,
                    &text, &text, repeat, 0,
                ).unwrap()
            };
            let down = event(NSEventType::KeyDown, false);
            let repeat = event(NSEventType::KeyDown, true);
            let up = event(NSEventType::KeyUp, false);
            let mut keys = EditorKeyRouter::default();
            let mut focus = WindowFocus::default();
            keys.set_claimed(&[65]);
            assert!(!route_key(&mut keys, 17, &down, || true));
            assert!(!route_key(&mut keys, 17, &repeat, || false));
            assert!(!route_key(&mut keys, 17, &up, || false));
            focus.observe(true, &mut keys);
            assert!(route_key(&mut keys, 17, &down, || false));
            assert!(route_key(&mut keys, 17, &repeat, || true));
            focus.observe(false, &mut keys);
            assert!(!focus.can_capture());
            focus.observe(true, &mut keys);
            assert!(focus.can_capture());
            assert!(!route_key(&mut keys, 17, &repeat, || false));
            assert!(!route_key(&mut keys, 17, &up, || false));
            assert_eq!(
                keys.drain(),
                [
                    EditorKeyEvent {
                        token: 65,
                        down: true
                    },
                    EditorKeyEvent {
                        token: 65,
                        down: false
                    },
                ],
            );
        });
    }
}
