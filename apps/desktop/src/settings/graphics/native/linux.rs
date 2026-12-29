// SPDX-License-Identifier: AGPL-3.0-only

use egui_winit::winit::{
    raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle},
    window::Window,
};
use std::{io, ptr};
use x11_dl::xlib::{Xlib, ZPixmap};

pub(super) fn present(
    window: &Window,
    pixels: &mut [u32],
    [width, height]: [u32; 2],
) -> io::Result<()> {
    let x = Xlib::open().map_err(io::Error::other)?;
    let (Ok(display), Ok(handle)) = (window.display_handle(), window.window_handle()) else {
        return Err(io::Error::other("No display for CPU rendering"));
    };
    let (RawDisplayHandle::Xlib(display), RawWindowHandle::Xlib(handle)) =
        (display.as_raw(), handle.as_raw())
    else {
        return Err(io::Error::other("CPU rendering requires X11 or XWayland"));
    };
    let display = display
        .display
        .ok_or_else(|| io::Error::other("No X display"))?
        .as_ptr()
        .cast();
    // The winit window owns both handles on this thread. XPutImage copies the data
    // before returning. Clear data before XDestroyImage to retain Rust ownership.
    unsafe {
        let mut attrs = std::mem::zeroed();
        if (x.XGetWindowAttributes)(display, handle.window, &mut attrs) == 0 {
            return Err(io::Error::other("Cannot read X11 window attributes"));
        }
        let image = (x.XCreateImage)(
            display,
            attrs.visual,
            attrs.depth as u32,
            ZPixmap,
            0,
            ptr::null_mut(),
            width,
            height,
            32,
            0,
        );
        if image.is_null() {
            return Err(io::Error::other("Cannot create an X11 image"));
        }
        let gc = (x.XCreateGC)(display, handle.window, 0, ptr::null_mut());
        if gc.is_null() {
            (x.XDestroyImage)(image);
            return Err(io::Error::other("Cannot create an X11 graphics context"));
        }
        let result = if (*image).bits_per_pixel == 32
            && (*image).bytes_per_line as usize == width as usize * 4
            && (*image).red_mask == 0xff0000
            && (*image).green_mask == 0xff00
            && (*image).blue_mask == 0xff
        {
            (*image).data = pixels.as_mut_ptr().cast();
            (x.XPutImage)(display, handle.window, gc, image, 0, 0, 0, 0, width, height);
            (*image).data = ptr::null_mut();
            (x.XFlush)(display);
            Ok(())
        } else {
            Err(io::Error::other(
                "CPU rendering requires a true-color X11 display",
            ))
        };
        (x.XFreeGC)(display, gc);
        (x.XDestroyImage)(image);
        result
    }
}
