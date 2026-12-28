// SPDX-License-Identifier: AGPL-3.0-only

use std::cell::RefCell;

use objc2::{
    MainThreadMarker,
    rc::{Retained, autoreleasepool},
};
use objc2_app_kit::{NSApplication, NSBackingStoreType, NSTextField, NSWindow, NSWindowStyleMask};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

thread_local! {
    static WINDOW: RefCell<Option<Retained<NSWindow>>> = const { RefCell::new(None) };
}

pub(super) fn open() -> bool {
    let Some(main) = MainThreadMarker::new() else {
        return false;
    };
    autoreleasepool(|_| {
        WINDOW.with_borrow_mut(|slot| {
            let _app = NSApplication::sharedApplication(main);
            let window = slot.get_or_insert_with(|| {
                let window = unsafe {
                    NSWindow::initWithContentRect_styleMask_backing_defer(
                        main.alloc(),
                        NSRect::new(NSPoint::ZERO, NSSize::new(380.0, 140.0)),
                        NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
                        NSBackingStoreType::Buffered,
                        false,
                    )
                };
                unsafe { window.setReleasedWhenClosed(false) };
                window.setTitle(&NSString::from_str("NDMS Plugin Host Test"));
                let text = NSTextField::labelWithString(
                    &NSString::from_str("The native plugin window is running."),
                    main,
                );
                text.setFrameOrigin(NSPoint::new(24.0, 64.0));
                if let Some(content) = window.contentView() {
                    content.addSubview(&text);
                }
                window.center();
                window
            });
            if ndms_plugins::transparent_editor_probe() {
                window.setHasShadow(false);
                window.setIgnoresMouseEvents(true);
                window.setAlphaValue(0.0);
                if window.alphaValue() != 0.0 || !window.ignoresMouseEvents() {
                    return false;
                }
                window.orderBack(None);
            } else {
                window.orderFrontRegardless();
            }
            window.isVisible() && window.windowNumber() > 0
        })
    })
}
