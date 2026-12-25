// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::{NSView, NSWindow};
use objc2_foundation::NSSize;

use super::*;

const IDLE_INTERVAL: Duration = Duration::from_millis(33);

#[repr(C)]
#[derive(Clone, Copy)]
struct Rect {
    top: i16,
    left: i16,
    bottom: i16,
    right: i16,
}

struct OwnedEditor {
    effect: NonNull<AEffect>,
    view: Retained<NSView>,
    window: Retained<NSWindow>,
    requested: Cell<Option<(u32, u32)>>,
    resizing: Cell<bool>,
}

thread_local! {
    static ACTIVE: RefCell<Option<Rc<OwnedEditor>>> = const { RefCell::new(None) };
}

pub(super) struct Attachment {
    owned: Rc<OwnedEditor>,
    idle_after: Instant,
}

impl Attachment {
    fn acquire(effect: NonNull<AEffect>, view: &Retained<NSView>) -> Result<Self, PluginError> {
        let window = view
            .window()
            .ok_or(PluginError::Protocol("VST2 parent has no owned window"))?;
        ACTIVE.with_borrow_mut(|active| {
            if active.is_some() {
                return Err(PluginError::Protocol("VST2 editor already attached"));
            }
            let owned = Rc::new(OwnedEditor {
                effect,
                view: view.clone(),
                window,
                requested: Cell::new(None),
                resizing: Cell::new(false),
            });
            *active = Some(owned.clone());
            Ok(Self {
                owned,
                idle_after: Instant::now(),
            })
        })
    }
}

impl Drop for Attachment {
    fn drop(&mut self) {
        ACTIVE.with_borrow_mut(|active| {
            if active
                .as_ref()
                .is_some_and(|current| Rc::ptr_eq(current, &self.owned))
            {
                *active = None;
            }
        });
    }
}

impl Effect {
    pub(super) fn open_editor(
        &mut self,
        view: &Retained<NSView>,
    ) -> Result<(u32, u32), PluginError> {
        if MainThreadMarker::new().is_none() {
            return Err(PluginError::Protocol(
                "VST2 Cocoa editor requires the main thread",
            ));
        }
        let raw = self.effect.as_ptr();
        let flags = PluginFlags::from_bits_truncate(unsafe { addr_of!((*raw).flags).read() });
        if !flags.contains(PluginFlags::HAS_EDITOR) {
            return Err(PluginError::Rejected(
                "VST2 plugin has no native editor".into(),
            ));
        }
        let before = self.editor_size()?;
        self.editor = Some(Attachment::acquire(self.effect, view)?);
        let opened = self.dispatch(
            OpCode::EditorOpen,
            0,
            0,
            Retained::as_ptr(view).cast_mut().cast(),
            0.0,
        );
        let result = self.editor_size().and_then(|after| {
            // Some Cocoa VST2 editors attach a child successfully and return zero.
            if opened <= 0 && (opened < 0 || view.subviews().is_empty()) {
                return Err(PluginError::Rejected(
                    "VST2 Cocoa editor did not attach".into(),
                ));
            }
            self.dispatch(OpCode::GetCurrentPresetNum, 0, 0, ptr::null_mut(), 0.0);
            let requested = self
                .editor
                .as_ref()
                .and_then(|editor| editor.owned.requested.get());
            requested.or(after).or(before).ok_or_else(|| {
                PluginError::Rejected("VST2 editor did not supply dimensions".into())
            })
        });
        if result.is_err() {
            self.close_editor();
        }
        result
    }

    fn editor_size(&self) -> Result<Option<(u32, u32)>, PluginError> {
        let mut rect = ptr::null::<Rect>();
        self.dispatch(
            OpCode::EditorGetRect,
            0,
            0,
            ptr::addr_of_mut!(rect).cast(),
            0.0,
        );
        if rect.is_null() {
            return Ok(None);
        }
        // A 2.4 dispatcher supplies a borrowed ERect valid for this call.
        let rect = unsafe { rect.read_unaligned() };
        let width = i32::from(rect.right) - i32::from(rect.left);
        let height = i32::from(rect.bottom) - i32::from(rect.top);
        bounded_size(width, height as isize)
            .map(Some)
            .ok_or_else(|| PluginError::Rejected("VST2 editor supplied invalid dimensions".into()))
    }

    pub(super) fn idle_editor(&mut self) {
        if let Some(editor) = &mut self.editor {
            let now = Instant::now();
            if now >= editor.idle_after {
                editor.idle_after = now + IDLE_INTERVAL;
                self.dispatch(OpCode::EditorIdle, 0, 0, ptr::null_mut(), 0.0);
            }
        }
    }

    pub(super) fn close_editor(&mut self) {
        if let Some(editor) = self.editor.take() {
            self.dispatch(OpCode::EditorClose, 0, 0, ptr::null_mut(), 0.0);
            drop(editor);
        }
    }
}

pub(super) fn resize(effect: *mut AEffect, width: i32, height: isize) -> bool {
    if MainThreadMarker::new().is_none() {
        return false;
    }
    let Some((width, height)) = bounded_size(width, height) else {
        return false;
    };
    let owned = ACTIVE.with_borrow(|active| {
        active
            .as_ref()
            .filter(|owned| owned.effect.as_ptr() == effect)
            .cloned()
    });
    let Some(owned) = owned else { return false };
    if owned.resizing.replace(true) {
        return false;
    }
    let applied = owned.view.window().is_some_and(|current| {
        if Retained::as_ptr(&current) != Retained::as_ptr(&owned.window) {
            return false;
        }
        let size = NSSize::new(f64::from(width), f64::from(height));
        owned.window.setContentSize(size);
        owned.view.frame().size == size
    });
    owned.resizing.set(false);
    if applied {
        owned.requested.set(Some((width, height)));
    }
    applied
}

fn bounded_size(width: i32, height: isize) -> Option<(u32, u32)> {
    let width = u32::try_from(width).ok()?;
    let height = u32::try_from(height).ok()?;
    let size = NSSize::new(f64::from(width), f64::from(height));
    crate::editor::valid_size(size).then_some((width, height))
}

pub(super) fn can_resize(data: *const c_void) -> bool {
    if MainThreadMarker::new().is_none() || data.is_null() {
        return false;
    }
    b"sizeWindow\0".iter().enumerate().all(|(index, expected)| {
        // The VST2 CanDo request points to a NUL-terminated feature name.
        unsafe { data.cast::<u8>().add(index).read() == *expected }
    })
}
