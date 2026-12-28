// SPDX-License-Identifier: AGPL-3.0-only

use std::cell::Cell;
use std::io;

use eframe::egui::{Context, ViewportId};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSApplication, NSMenu, NSMenuItem};
use objc2_foundation::ns_string;

struct QuitState {
    ctx: Context,
    requested: Cell<bool>,
    update_requested: Cell<bool>,
    update_enabled: Cell<bool>,
}

define_class!(
    // SAFETY: NSObject permits subclassing and AppKit dispatches the action on the main thread.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = QuitState]
    struct NdmsQuitTarget;

    impl NdmsQuitTarget {
        #[unsafe(method(validateMenuItem:))]
        fn validate_item(&self, item: &NSMenuItem) -> bool {
            item.action() != Some(sel!(ndmsCheckForUpdates:)) || self.ivars().update_enabled.get()
        }

        #[unsafe(method(ndmsCheckForUpdates:))]
        fn request_update(&self, _sender: Option<&AnyObject>) {
            self.ivars().update_requested.set(true);
            self.ivars().ctx.request_repaint_of(ViewportId::ROOT);
        }

        #[unsafe(method(ndmsRequestQuit:))]
        fn request_quit(&self, _sender: Option<&AnyObject>) {
            self.ivars().requested.set(true);
            self.ivars().ctx.request_repaint_of(ViewportId::ROOT);
        }
    }
);

pub struct QuitMenu {
    item: Retained<NSMenuItem>,
    updates: Retained<NSMenuItem>,
    menu: Retained<NSMenu>,
    target: Retained<NdmsQuitTarget>,
    previous_target: Option<Retained<AnyObject>>,
}

impl QuitMenu {
    pub fn install(ctx: &Context) -> io::Result<Self> {
        let mtm = MainThreadMarker::new()
            .ok_or_else(|| io::Error::other("Install the Quit menu on the main thread"))?;
        let application = NSApplication::sharedApplication(mtm);
        let menu = application
            .mainMenu()
            .and_then(|menu| menu.itemAtIndex(0))
            .and_then(|item| item.submenu())
            .ok_or_else(|| io::Error::other("macOS application menu is unavailable"))?;
        let item = (0..menu.numberOfItems())
            .filter_map(|index| menu.itemAtIndex(index))
            .find(|item| item.action() == Some(sel!(terminate:)))
            .ok_or_else(|| io::Error::other("macOS Quit menu item is unavailable"))?;
        let previous_target = item.target();
        let allocated = NdmsQuitTarget::alloc(mtm).set_ivars(QuitState {
            ctx: ctx.clone(),
            requested: Cell::new(false),
            update_requested: Cell::new(false),
            update_enabled: Cell::new(false),
        });
        // SAFETY: The NSObject initializer leaves the initialized action target on the main thread.
        let target: Retained<NdmsQuitTarget> = unsafe { msg_send![super(allocated), init] };
        // SAFETY: Both selectors take one sender and the retained target implements both.
        let updates = unsafe {
            let updates = menu.insertItemWithTitle_action_keyEquivalent_atIndex(
                ns_string!("Check for updates…"),
                Some(sel!(ndmsCheckForUpdates:)),
                ns_string!(""),
                menu.indexOfItem(&item).min(1),
            );
            updates.setTarget(Some(&target));
            item.setTarget(Some(&target));
            item.setAction(Some(sel!(ndmsRequestQuit:)));
            updates
        };
        Ok(Self {
            item,
            updates,
            menu,
            target,
            previous_target,
        })
    }

    pub fn take_update_request(&self, enabled: bool) -> bool {
        let state = self.target.ivars();
        state.update_enabled.set(enabled);
        enabled && state.update_requested.replace(false)
    }

    pub fn take_request(&self) -> bool {
        self.target.ivars().requested.replace(false)
    }
}

impl Drop for QuitMenu {
    fn drop(&mut self) {
        self.menu.removeItem(&self.updates);
        // SAFETY: Restore the original AppKit action and target before releasing our action target.
        unsafe {
            self.item.setTarget(self.previous_target.as_deref());
            self.item.setAction(Some(sel!(terminate:)));
        }
    }
}
