// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    cell::Cell,
    ffi::{c_char, c_void},
    ptr,
    rc::Rc,
    sync::Arc,
};

use vst3::{ComRef, Steinberg::IPlugFrame};

use super::{Controls, LABEL};

pub(super) const PLATFORM: &std::ffi::CStr = c"HWND";

pub(super) struct Attachment {
    container: Rc<Cell<Hwnd>>,
    button: Hwnd,
}

struct Callback {
    container: Rc<Cell<Hwnd>>,
    controls: Arc<Controls>,
}

impl Attachment {
    pub(super) fn new(
        parent: *mut c_void,
        (width, height): (u16, u16),
        controls: Arc<Controls>,
        _: Option<ComRef<'_, IPlugFrame>>,
    ) -> Option<Self> {
        unsafe {
            if GetWindowThreadProcessId(parent, ptr::null_mut()) != GetCurrentThreadId() {
                return None;
            }
            let hwnd = CreateWindowExA(
                0,
                c"STATIC".as_ptr(),
                ptr::null(),
                WS_CHILD,
                0,
                0,
                i32::from(width),
                i32::from(height),
                parent,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            );
            if hwnd.is_null() {
                return None;
            }
            let container = Rc::new(Cell::new(hwnd));
            let button = CreateWindowExA(
                0,
                c"BUTTON".as_ptr(),
                LABEL.as_ptr(),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                0,
                0,
                i32::from(width),
                i32::from(height),
                hwnd,
                BUTTON_ID as *mut c_void,
                ptr::null_mut(),
                ptr::null_mut(),
            );
            let attachment = Self { container, button };
            if button.is_null() {
                return None;
            }
            let callback = Box::into_raw(Box::new(Callback {
                container: attachment.container.clone(),
                controls,
            }));
            if SetWindowSubclass(hwnd, Some(window_proc), 0, callback as usize) == 0 {
                drop(Box::from_raw(callback));
                return None;
            }
            ShowWindow(hwnd, SW_SHOWNA);
            Some(attachment)
        }
    }

    pub(super) fn resize(&self, (width, height): (u16, u16)) {
        let hwnd = self.container.get();
        if !hwnd.is_null() {
            unsafe {
                MoveWindow(hwnd, 0, 0, i32::from(width), i32::from(height), 1);
                MoveWindow(self.button, 0, 0, i32::from(width), i32::from(height), 1);
            }
        }
    }
}

impl Drop for Attachment {
    fn drop(&mut self) {
        let hwnd = self.container.get();
        if !hwnd.is_null() {
            unsafe { DestroyWindow(hwnd) };
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: Hwnd,
    message: u32,
    wparam: usize,
    lparam: isize,
    subclass: usize,
    data: usize,
) -> isize {
    let callback = data as *mut Callback;
    if message == WM_COMMAND && wparam == BUTTON_ID && lparam != 0 {
        // Hosting callbacks can close the editor synchronously.
        let controls = unsafe { (*callback).controls.clone() };
        controls.toggle_gain();
        return 0;
    }
    if message == WM_NCDESTROY {
        unsafe {
            RemoveWindowSubclass(hwnd, Some(window_proc), subclass);
            let callback = Box::from_raw(callback);
            callback.container.set(ptr::null_mut());
        }
    }
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

type Hwnd = *mut c_void;
type SubclassProc =
    Option<unsafe extern "system" fn(Hwnd, u32, usize, isize, usize, usize) -> isize>;

const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const SW_SHOWNA: i32 = 8;
const WM_NCDESTROY: u32 = 0x0082;
const WM_COMMAND: u32 = 0x0111;
const BUTTON_ID: usize = 1;

#[link(name = "comctl32")]
unsafe extern "system" {
    fn SetWindowSubclass(hwnd: Hwnd, callback: SubclassProc, id: usize, data: usize) -> i32;
    fn RemoveWindowSubclass(hwnd: Hwnd, callback: SubclassProc, id: usize) -> i32;
    fn DefSubclassProc(hwnd: Hwnd, message: u32, wparam: usize, lparam: isize) -> isize;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateWindowExA(
        extended_style: u32,
        class: *const c_char,
        name: *const c_char,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: Hwnd,
        menu: *mut c_void,
        instance: *mut c_void,
        param: *mut c_void,
    ) -> Hwnd;
    fn DestroyWindow(hwnd: Hwnd) -> i32;
    fn GetWindowThreadProcessId(hwnd: Hwnd, process: *mut u32) -> u32;
    fn MoveWindow(hwnd: Hwnd, x: i32, y: i32, width: i32, height: i32, repaint: i32) -> i32;
    fn ShowWindow(hwnd: Hwnd, command: i32) -> i32;
}
