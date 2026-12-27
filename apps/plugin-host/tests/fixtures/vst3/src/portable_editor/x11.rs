// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    ffi::{c_char, c_int, c_void},
    ptr::{self, NonNull},
    rc::Rc,
    sync::Arc,
};

use vst3::{
    Class, ComPtr, ComRef, ComWrapper,
    Steinberg::{Linux::*, *},
};

use super::{Controls, LABEL};

pub(super) const PLATFORM: &std::ffi::CStr = c"X11EmbedWindowID";

const KEY_PRESS: u8 = 2;
const BUTTON_PRESS: u8 = 4;
const EXPOSE: u8 = 12;
const WHITE: u32 = 0xffffff;
const NAVY: u32 = 0x223349;

pub(super) struct Attachment {
    run_loop: ComPtr<IRunLoop>,
    events: ComPtr<IEventHandler>,
    window: Rc<Window>,
}

impl Attachment {
    pub(super) fn new(
        parent: *mut c_void,
        size: (u16, u16),
        controls: Arc<Controls>,
        frame: Option<ComRef<'_, IPlugFrame>>,
    ) -> Option<Self> {
        let parent = u32::try_from(parent as usize).ok()?;
        let run_loop = frame?.cast::<IRunLoop>()?;
        let window = Rc::new(Window::new(parent, size)?);
        let fd = unsafe { xcb_get_file_descriptor(window.connection.0.as_ptr()) };
        let events = ComWrapper::new(Events {
            window: window.clone(),
            controls,
        })
        .to_com_ptr::<IEventHandler>()?;
        if unsafe { run_loop.registerEventHandler(events.as_ptr(), fd) } != kResultOk {
            return None;
        }
        let attachment = Self {
            run_loop,
            events,
            window,
        };
        let window = &attachment.window;
        let connection = window.connection.0.as_ptr();
        unsafe {
            xcb_map_window(connection, window.id);
            if xcb_flush(connection) <= 0 {
                return None;
            }
        }
        Some(attachment)
    }

    pub(super) fn resize(&self, (width, height): (u16, u16)) {
        let size = [u32::from(width), u32::from(height)];
        let connection = self.window.connection.0.as_ptr();
        unsafe {
            xcb_configure_window(
                connection,
                self.window.id,
                XCB_CONFIG_WINDOW_SIZE,
                size.as_ptr(),
            );
            xcb_flush(connection);
        }
    }
}

impl Drop for Attachment {
    fn drop(&mut self) {
        unsafe { self.run_loop.unregisterEventHandler(self.events.as_ptr()) };
    }
}

struct Connection(NonNull<XcbConnection>);

impl Drop for Connection {
    fn drop(&mut self) {
        // Closing our connection also destroys its child window and graphics context.
        unsafe { xcb_disconnect(self.0.as_ptr()) };
    }
}

struct Window {
    connection: Connection,
    id: u32,
    gc: u32,
}

impl Window {
    fn new(parent: u32, (width, height): (u16, u16)) -> Option<Self> {
        let connection = Connection(NonNull::new(unsafe {
            xcb_connect(ptr::null(), ptr::null_mut())
        })?);
        let c = connection.0.as_ptr();
        unsafe {
            if xcb_connection_has_error(c) != 0 {
                return None;
            }
            let id = xcb_generate_id(c);
            let attributes = [
                NAVY,
                XCB_EVENT_MASK_KEY_PRESS | XCB_EVENT_MASK_BUTTON_PRESS | XCB_EVENT_MASK_EXPOSURE,
            ];
            let create = xcb_create_window_checked(
                c,
                0,
                id,
                parent,
                0,
                0,
                width,
                height,
                0,
                XCB_WINDOW_CLASS_INPUT_OUTPUT,
                0,
                XCB_CW_BACK_PIXEL | XCB_CW_EVENT_MASK,
                attributes.as_ptr(),
            );
            let error = xcb_request_check(c, create);
            if !error.is_null() {
                free(error.cast());
                return None;
            }
            let gc = xcb_generate_id(c);
            xcb_create_gc(
                c,
                gc,
                id,
                XCB_GC_FOREGROUND | XCB_GC_BACKGROUND,
                [WHITE, NAVY].as_ptr(),
            );
            let window = Self { connection, id, gc };
            window.set_title(LABEL);
            Some(window)
        }
    }

    fn set_title(&self, title: &std::ffi::CStr) {
        unsafe {
            xcb_change_property(
                self.connection.0.as_ptr(),
                XCB_PROP_MODE_REPLACE,
                self.id,
                XCB_ATOM_WM_NAME,
                XCB_ATOM_STRING,
                8,
                title.to_bytes().len() as u32,
                title.as_ptr(),
            );
        }
    }

    fn draw(&self) {
        unsafe {
            xcb_image_text_8(
                self.connection.0.as_ptr(),
                LABEL.to_bytes().len() as u8,
                self.id,
                self.gc,
                20,
                30,
                LABEL.as_ptr(),
            );
        }
    }
}

struct Events {
    window: Rc<Window>,
    controls: Arc<Controls>,
}

impl Class for Events {
    type Interfaces = (IEventHandler,);
}

impl IEventHandlerTrait for Events {
    unsafe fn onFDIsSet(&self, _: FileDescriptor) {
        let c = self.window.connection.0.as_ptr();
        loop {
            let Some(event) = NonNull::new(unsafe { xcb_poll_for_event(c) }) else {
                break;
            };
            let kind = unsafe { *event.as_ptr() } & 0x7f;
            let detail = unsafe { *event.as_ptr().add(1) };
            unsafe { free(event.as_ptr().cast()) };
            match kind {
                EXPOSE => self.window.draw(),
                KEY_PRESS => self.window.set_title(c"NDMS editor fixture - Key received"),
                BUTTON_PRESS if detail == 1 => self.controls.toggle_gain(),
                _ => {}
            }
        }
        unsafe { xcb_flush(c) };
    }
}

const XCB_WINDOW_CLASS_INPUT_OUTPUT: u16 = 1;
const XCB_CW_BACK_PIXEL: u32 = 1 << 1;
const XCB_CW_EVENT_MASK: u32 = 1 << 11;
const XCB_EVENT_MASK_KEY_PRESS: u32 = 1;
const XCB_EVENT_MASK_BUTTON_PRESS: u32 = 1 << 2;
const XCB_EVENT_MASK_EXPOSURE: u32 = 1 << 15;
const XCB_GC_FOREGROUND: u32 = 1 << 2;
const XCB_GC_BACKGROUND: u32 = 1 << 3;
const XCB_CONFIG_WINDOW_SIZE: u16 = (1 << 2) | (1 << 3);
const XCB_PROP_MODE_REPLACE: u8 = 0;
const XCB_ATOM_STRING: u32 = 31;
const XCB_ATOM_WM_NAME: u32 = 39;

#[repr(C)]
struct XcbConnection {
    _opaque: [u8; 0],
}

#[repr(C)]
struct XcbCookie {
    sequence: u32,
}

#[link(name = "xcb")]
unsafe extern "C" {
    fn xcb_connect(display: *const c_char, screen: *mut c_int) -> *mut XcbConnection;
    fn xcb_disconnect(c: *mut XcbConnection);
    fn xcb_connection_has_error(c: *mut XcbConnection) -> c_int;
    fn xcb_get_file_descriptor(c: *mut XcbConnection) -> c_int;
    fn xcb_generate_id(c: *mut XcbConnection) -> u32;
    fn xcb_create_window_checked(
        c: *mut XcbConnection,
        depth: u8,
        id: u32,
        parent: u32,
        x: i16,
        y: i16,
        width: u16,
        height: u16,
        border: u16,
        class: u16,
        visual: u32,
        mask: u32,
        values: *const u32,
    ) -> XcbCookie;
    fn xcb_request_check(c: *mut XcbConnection, cookie: XcbCookie) -> *mut c_void;
    fn xcb_create_gc(
        c: *mut XcbConnection,
        gc: u32,
        drawable: u32,
        mask: u32,
        values: *const u32,
    ) -> XcbCookie;
    fn xcb_change_property(
        c: *mut XcbConnection,
        mode: u8,
        window: u32,
        property: u32,
        type_: u32,
        format: u8,
        len: u32,
        data: *const c_char,
    ) -> XcbCookie;
    fn xcb_map_window(c: *mut XcbConnection, window: u32) -> XcbCookie;
    fn xcb_configure_window(
        c: *mut XcbConnection,
        window: u32,
        mask: u16,
        values: *const u32,
    ) -> XcbCookie;
    fn xcb_poll_for_event(c: *mut XcbConnection) -> *mut u8;
    fn xcb_image_text_8(
        c: *mut XcbConnection,
        len: u8,
        drawable: u32,
        gc: u32,
        x: i16,
        y: i16,
        text: *const c_char,
    ) -> XcbCookie;
    fn xcb_flush(c: *mut XcbConnection) -> c_int;
}

unsafe extern "C" {
    fn free(ptr: *mut c_void);
}
