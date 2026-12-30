// SPDX-License-Identifier: AGPL-3.0-only

use std::{ffi::c_void, ptr};

use vst::{
    api::{AEffect, HostCallbackProc},
    host::OpCode as HostOp,
    plugin::OpCode,
};

#[cfg(target_os = "windows")]
#[path = "portable_editor/win32.rs"]
mod native;
#[cfg(target_os = "linux")]
#[path = "portable_editor/x11.rs"]
mod native;

const LABEL: &std::ffi::CStr = c"NDMS editor fixture - Toggle gain";

#[repr(C)]
struct Rect {
    top: i16,
    left: i16,
    bottom: i16,
    right: i16,
}

const INITIAL: Rect = Rect {
    top: 0,
    left: 0,
    bottom: 150,
    right: 320,
};
const RESIZED: Rect = Rect {
    bottom: 210,
    right: 420,
    ..INITIAL
};
const INVALID: Rect = Rect {
    right: -1,
    ..INITIAL
};

struct OpenEditor {
    child: native::Attachment,
    rect: &'static Rect,
}

#[derive(Default)]
pub(super) struct FixtureEditor(Option<OpenEditor>);

impl FixtureEditor {
    pub(super) fn dispatch(
        &mut self,
        host: HostCallbackProc,
        effect: *mut AEffect,
        op: OpCode,
        data: *mut c_void,
        bytes: &mut [u8; 4],
    ) -> isize {
        match op {
            OpCode::EditorGetRect if !data.is_null() => {
                let rect = match &self.0 {
                    Some(_) if cfg!(feature = "invalid-editor") => &INVALID,
                    Some(editor) => editor.rect,
                    None => &INITIAL,
                };
                unsafe { data.cast::<*const Rect>().write(rect) };
                1
            }
            OpCode::EditorOpen if !data.is_null() && self.0.is_none() => {
                if host(
                    effect,
                    HostOp::CanDo as i32,
                    0,
                    0,
                    c"sizeWindow".as_ptr().cast_mut().cast(),
                    0.0,
                ) != 1
                {
                    return 0;
                }
                let Some(child) =
                    native::Attachment::new(data, INITIAL.right as u16, INITIAL.bottom as u16)
                else {
                    return 0;
                };
                self.0 = Some(OpenEditor {
                    child,
                    rect: &INITIAL,
                });
                1
            }
            OpCode::EditorIdle => {
                if let Some(editor) = &mut self.0
                    && editor.child.take_click()
                {
                    let gain: f32 = if f32::from_le_bytes(*bytes) < 0.5 {
                        0.75
                    } else {
                        0.25
                    };
                    let report = |opcode, value| {
                        host(effect, opcode as i32, 0, 0, ptr::null_mut(), value);
                    };
                    report(HostOp::BeginEdit, 0.0);
                    *bytes = gain.to_le_bytes();
                    // An editor may report its edits from a thread of its own.
                    let address = effect as usize;
                    std::thread::spawn(move || {
                        let effect = address as *mut AEffect;
                        host(effect, HostOp::Automate as i32, 0, 0, ptr::null_mut(), gain)
                    })
                    .join()
                    .unwrap();
                    report(HostOp::EndEdit, 0.0);
                    if host(
                        effect,
                        HostOp::SizeWindow as i32,
                        i32::from(RESIZED.right),
                        isize::from(RESIZED.bottom),
                        ptr::null_mut(),
                        0.0,
                    ) == 1
                    {
                        editor
                            .child
                            .resize(RESIZED.right as u16, RESIZED.bottom as u16);
                        editor.rect = &RESIZED;
                    }
                }
                1
            }
            OpCode::EditorClose => {
                self.0 = None;
                1
            }
            _ => 0,
        }
    }
}
