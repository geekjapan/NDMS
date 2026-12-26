// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

#[cfg(target_os = "macos")]
use objc2::{MainThreadMarker, rc::Retained};
#[cfg(target_os = "macos")]
use objc2_app_kit::NSView;
#[cfg(target_os = "macos")]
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
    resize: Box<dyn Fn(u32, u32) -> bool>,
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
    fn acquire(
        effect: NonNull<AEffect>,
        resize: impl Fn(u32, u32) -> bool + 'static,
    ) -> Result<Self, PluginError> {
        ACTIVE.with_borrow_mut(|active| {
            if active.is_some() {
                return Err(PluginError::Protocol("VST2 editor already attached"));
            }
            let owned = Rc::new(OwnedEditor {
                effect,
                resize: Box::new(resize),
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
    #[cfg(target_os = "macos")]
    pub(super) fn open_cocoa_editor(
        &mut self,
        view: &Retained<NSView>,
    ) -> Result<(u32, u32), PluginError> {
        if MainThreadMarker::new().is_none() {
            return Err(PluginError::Protocol(
                "VST2 Cocoa editor requires the main thread",
            ));
        }
        let window = view
            .window()
            .ok_or(PluginError::Protocol("VST2 parent has no owned window"))?;
        self.open_editor(
            Retained::as_ptr(view).cast_mut().cast(),
            0,
            {
                let view = view.clone();
                move |width, height| {
                    let Some(current) = view.window() else {
                        return false;
                    };
                    if Retained::as_ptr(&current) != Retained::as_ptr(&window) {
                        return false;
                    }
                    let size = NSSize::new(f64::from(width), f64::from(height));
                    window.setContentSize(size);
                    view.frame().size == size
                }
            },
            // Some Cocoa editors attach a child successfully and return zero.
            |opened| opened > 0 || (opened == 0 && !view.subviews().is_empty()),
        )
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn open_portable_editor(
        &mut self,
        parent: &crate::editor::Parent,
    ) -> Result<(), PluginError> {
        #[cfg(target_os = "linux")]
        let value = parent.x11_display()?;
        #[cfg(windows)]
        let value = 0;
        let retained = parent.clone();
        let (width, height) = self.open_editor(
            parent.handle(),
            value,
            move |width, height| retained.resize(width, height),
            |opened| opened > 0,
        )?;
        if !parent.resize(width, height) {
            self.close_editor();
            return Err(PluginError::Rejected(
                "VST2 editor supplied invalid dimensions".into(),
            ));
        }
        Ok(())
    }

    fn open_editor(
        &mut self,
        handle: *mut c_void,
        value: isize,
        resize: impl Fn(u32, u32) -> bool + 'static,
        did_attach: impl FnOnce(isize) -> bool,
    ) -> Result<(u32, u32), PluginError> {
        let raw = self.effect.as_ptr();
        let flags = PluginFlags::from_bits_truncate(unsafe { addr_of!((*raw).flags).read() });
        if !flags.contains(PluginFlags::HAS_EDITOR) {
            return Err(PluginError::Rejected(
                "VST2 plugin has no native editor".into(),
            ));
        }
        let before = self.editor_size()?;
        self.editor = Some(Attachment::acquire(self.effect, resize)?);
        let opened = self.dispatch(OpCode::EditorOpen, 0, value, handle, 0.0);
        let result = self.editor_size().and_then(|after| {
            if !did_attach(opened) {
                return Err(PluginError::Rejected(
                    "VST2 native editor did not attach".into(),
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
            // Revoke callbacks before close while retaining the native parent for the dispatcher.
            let parent = editor.owned.clone();
            drop(editor);
            self.dispatch(OpCode::EditorClose, 0, 0, ptr::null_mut(), 0.0);
            drop(parent);
        }
    }
}

pub(super) fn resize(effect: *mut AEffect, width: i32, height: isize) -> bool {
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
    let applied = (owned.resize)(width, height);
    owned.resizing.set(false);
    if applied {
        owned.requested.set(Some((width, height)));
    }
    applied
}

fn bounded_size(width: i32, height: isize) -> Option<(u32, u32)> {
    let width = u32::try_from(width).ok()?;
    let height = u32::try_from(height).ok()?;
    ((1..=4096).contains(&width) && (1..=4096).contains(&height)).then_some((width, height))
}

pub(super) fn can_resize(data: *const c_void) -> bool {
    #[cfg(target_os = "macos")]
    let worker = MainThreadMarker::new().is_some();
    #[cfg(not(target_os = "macos"))]
    let worker = HOST.with(|host| !host.get().is_null()) || ACTIVE.with_borrow(Option::is_some);
    if !worker || data.is_null() {
        return false;
    }
    b"sizeWindow\0".iter().enumerate().all(|(index, expected)| {
        // The VST2 CanDo request points to a NUL-terminated feature name.
        unsafe { data.cast::<u8>().add(index).read() == *expected }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(effect: *mut AEffect, width: i32, height: isize) -> isize {
        host_callback(
            effect,
            HostOp::SizeWindow as i32,
            width,
            height,
            ptr::null_mut(),
            0.0,
        )
    }

    #[test]
    fn size_window_only_resizes_the_current_control_thread_attachment() {
        let effect = NonNull::<AEffect>::dangling();
        let first_size = Rc::new(Cell::new(None));
        let first = Attachment::acquire(effect, {
            let size = first_size.clone();
            move |width, height| {
                assert_eq!(request(effect.as_ptr(), 10, 10), 0);
                size.set(Some((width, height)));
                true
            }
        })
        .unwrap();

        let active = effect.as_ptr();
        for (width, height) in [(0, 20), (20, -1), (4097, 20), (20, isize::MAX)] {
            assert_eq!(request(active, width, height), 0);
        }
        assert_eq!(request(ptr::null_mut(), 320, 180), 0);
        let address = active as usize;
        assert_eq!(
            std::thread::spawn(move || request(address as *mut AEffect, 320, 180))
                .join()
                .unwrap(),
            0
        );
        let host = HostContext::new(None, 48_000);
        for level in [ProcessLevel::Realtime, ProcessLevel::Offline] {
            host.level.set(level as i32);
            assert_eq!(host.invoke(|| request(active, 320, 180)), 0);
        }
        assert_eq!(first_size.get(), None);

        assert_eq!(request(active, 4096, 1), 1);
        assert_eq!(first_size.get(), Some((4096, 1)));
        drop(first);
        assert_eq!(request(active, 320, 180), 0);

        let second_size = Rc::new(Cell::new(None));
        let _second = Attachment::acquire(effect, {
            let size = second_size.clone();
            move |width, height| {
                size.set(Some((width, height)));
                true
            }
        })
        .unwrap();
        assert_eq!(request(active, 320, 180), 1);
        assert_eq!(second_size.get(), Some((320, 180)));
        assert_eq!(first_size.get(), Some((4096, 1)));
    }
}
