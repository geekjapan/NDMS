// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    cell::{Cell, RefCell},
    ffi::{CStr, c_void},
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use vst3::{
    Class, ComPtr, ComRef, ComWrapper,
    Steinberg::{Vst::*, *},
};

#[cfg(target_os = "linux")]
#[path = "portable_editor/x11.rs"]
mod native;
#[cfg(target_os = "windows")]
#[path = "portable_editor/win32.rs"]
mod native;

const INITIAL: ViewRect = ViewRect {
    left: 0,
    top: 0,
    right: 320,
    bottom: 140,
};
const RESIZED: ViewRect = ViewRect {
    right: 420,
    bottom: 210,
    ..INITIAL
};
const LABEL: &CStr = c"NDMS editor fixture - Toggle gain";

#[derive(Default)]
pub(super) struct Controller(Arc<Mutex<Option<ComPtr<IComponentHandler>>>>);

impl Controller {
    pub(super) unsafe fn set_handler(&self, handler: *mut IComponentHandler) {
        let handler = unsafe { ComRef::from_raw(handler) }.map(|handler| handler.to_com_ptr());
        let previous = std::mem::replace(&mut *self.0.lock().unwrap(), handler);
        drop(previous);
    }

    pub(super) fn create(&self, gain: Arc<AtomicU64>) -> *mut IPlugView {
        let wrapper = ComWrapper::new(View {
            attachment: RefCell::new(None),
            frame: Cell::new(ptr::null_mut()),
            self_view: Cell::new(ptr::null_mut()),
            rect: Cell::new(INITIAL),
            controls: Arc::new(Controls {
                gain,
                handler: self.0.clone(),
            }),
        });
        let view = wrapper.to_com_ptr::<IPlugView>().unwrap();
        wrapper.self_view.set(view.as_ptr());
        view.into_raw()
    }
}

struct Controls {
    gain: Arc<AtomicU64>,
    handler: Arc<Mutex<Option<ComPtr<IComponentHandler>>>>,
}

impl Controls {
    fn toggle_gain(&self) {
        let value: f64 = if f64::from_bits(self.gain.load(Ordering::Relaxed)) < 0.5 {
            0.75
        } else {
            0.25
        };
        self.gain.store(value.to_bits(), Ordering::Relaxed);
        let handler = self.handler.lock().unwrap().clone();
        if let Some(handler) = handler {
            unsafe {
                if handler.beginEdit(0) == kResultOk {
                    handler.performEdit(0, value);
                    handler.endEdit(0);
                }
            }
        }
    }
}

struct View {
    attachment: RefCell<Option<native::Attachment>>,
    frame: Cell<*mut IPlugFrame>,
    self_view: Cell<*mut IPlugView>,
    rect: Cell<ViewRect>,
    controls: Arc<Controls>,
}

impl Class for View {
    type Interfaces = (IPlugView,);
}

impl IPlugViewTrait for View {
    unsafe fn isPlatformTypeSupported(&self, platform: FIDString) -> tresult {
        if !platform.is_null() && unsafe { CStr::from_ptr(platform) } == native::PLATFORM {
            kResultOk
        } else {
            kResultFalse
        }
    }

    unsafe fn attached(&self, parent: *mut c_void, platform: FIDString) -> tresult {
        if parent.is_null() || unsafe { self.isPlatformTypeSupported(platform) } != kResultOk {
            return kInvalidArgument;
        }
        if self.attachment.borrow().is_some() {
            return kResultFalse;
        }
        let host = unsafe { ComRef::from_raw(self.frame.get()) };
        let size = dimensions(self.rect.get()).unwrap();
        let Some(attachment) = native::Attachment::new(parent, size, self.controls.clone(), host)
        else {
            return kResultFalse;
        };
        self.attachment.replace(Some(attachment));

        if let Some(host) = host {
            let mut size = RESIZED;
            unsafe { host.resizeView(self.self_view.get(), &mut size) };
        }
        kResultOk
    }

    unsafe fn removed(&self) -> tresult {
        self.rect.set(INITIAL);
        self.attachment.take();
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

    unsafe fn onSize(&self, rect: *mut ViewRect) -> tresult {
        let Some(&rect) = (unsafe { rect.as_ref() }) else {
            return kInvalidArgument;
        };
        let Some(size) = dimensions(rect) else {
            return kInvalidArgument;
        };
        if let Some(attachment) = self.attachment.borrow().as_ref() {
            attachment.resize(size);
        }
        self.rect.set(rect);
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

    unsafe fn checkSizeConstraint(&self, rect: *mut ViewRect) -> tresult {
        match unsafe { rect.as_ref() } {
            Some(&rect) if dimensions(rect).is_some() => kResultOk,
            _ => kInvalidArgument,
        }
    }
}

fn dimensions(rect: ViewRect) -> Option<(u16, u16)> {
    let width = u16::try_from(rect.right.checked_sub(rect.left)?).ok()?;
    let height = u16::try_from(rect.bottom.checked_sub(rect.top)?).ok()?;
    (width > 0 && height > 0).then_some((width, height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Gain;

    #[derive(Debug, PartialEq)]
    enum Edit {
        Begin(ParamID),
        Value(ParamID, f64),
        End(ParamID),
    }

    #[derive(Default)]
    struct Host(Mutex<Vec<Edit>>);

    impl Class for Host {
        type Interfaces = (IComponentHandler,);
    }

    impl IComponentHandlerTrait for Host {
        unsafe fn beginEdit(&self, id: ParamID) -> tresult {
            self.0.lock().unwrap().push(Edit::Begin(id));
            kResultOk
        }

        unsafe fn performEdit(&self, id: ParamID, value: ParamValue) -> tresult {
            self.0.lock().unwrap().push(Edit::Value(id, value));
            kResultOk
        }

        unsafe fn endEdit(&self, id: ParamID) -> tresult {
            self.0.lock().unwrap().push(Edit::End(id));
            kResultOk
        }

        unsafe fn restartComponent(&self, _: i32) -> tresult {
            kNotImplemented
        }
    }

    #[test]
    fn control_updates_parameter_and_reports_edit_to_host() {
        let fixture = Gain::new();
        let host = ComWrapper::new(Host::default());
        let handler = host.to_com_ptr::<IComponentHandler>().unwrap();
        assert_eq!(
            unsafe { fixture.setComponentHandler(handler.as_ptr()) },
            kResultOk
        );
        let controls = Controls {
            gain: fixture.controller_gain.clone(),
            handler: fixture.editor.0.clone(),
        };

        controls.toggle_gain();
        assert_eq!(unsafe { fixture.getParamNormalized(0) }, 0.25);
        controls.toggle_gain();
        assert_eq!(unsafe { fixture.getParamNormalized(0) }, 0.75);
        assert_eq!(
            *host.0.lock().unwrap(),
            [
                Edit::Begin(0),
                Edit::Value(0, 0.25),
                Edit::End(0),
                Edit::Begin(0),
                Edit::Value(0, 0.75),
                Edit::End(0),
            ],
        );
    }

    #[test]
    fn view_rejects_wrong_platform_parent_and_size_without_attaching() {
        let fixture = Gain::new();
        let view = unsafe { ComPtr::from_raw(fixture.createView(c"editor".as_ptr())) }.unwrap();
        let mut rect = ViewRect {
            left: i32::MIN,
            right: i32::MAX,
            ..INITIAL
        };
        let foreign_platform = c"NSView";
        unsafe {
            assert_eq!(
                view.isPlatformTypeSupported(native::PLATFORM.as_ptr()),
                kResultOk
            );
            assert_eq!(
                view.isPlatformTypeSupported(foreign_platform.as_ptr()),
                kResultFalse
            );
            assert_eq!(
                view.attached(ptr::dangling_mut(), foreign_platform.as_ptr()),
                kInvalidArgument,
            );
            assert_eq!(
                view.attached(ptr::null_mut(), native::PLATFORM.as_ptr()),
                kInvalidArgument,
            );
            assert_eq!(view.onSize(&mut rect), kInvalidArgument);
            assert_eq!(view.getSize(&mut rect), kResultOk);
            assert_eq!(
                (rect.left, rect.top, rect.right, rect.bottom),
                (0, 0, 320, 140)
            );
            assert_eq!(view.removed(), kResultOk);
            assert_eq!(view.removed(), kResultOk);
        }
    }
}
