// SPDX-License-Identifier: AGPL-3.0-only

use egui_winit::winit::{
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};
use std::io;
use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, ReleaseDC, SetDIBitsToDevice,
    },
};

pub(super) fn hwnd(window: &Window) -> io::Result<HWND> {
    match window.window_handle().map_err(io::Error::other)?.as_raw() {
        RawWindowHandle::Win32(handle) => Ok(handle.hwnd.get() as HWND),
        _ => Err(io::Error::other("No Win32 window")),
    }
}

pub(super) fn present(
    window: &Window,
    pixels: &mut [u32],
    [width, height]: [u32; 2],
) -> io::Result<()> {
    let hwnd = hwnd(window)?;
    let bitmap = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    // GDI reads top-down BGRX pixels synchronously on the window thread.
    unsafe {
        let dc = GetDC(hwnd);
        if dc.is_null() {
            return Err(io::Error::last_os_error());
        }
        // Clipping can return zero rows for an occluded or hidden window.
        SetDIBitsToDevice(
            dc,
            0,
            0,
            width,
            height,
            0,
            0,
            0,
            height,
            pixels.as_ptr().cast(),
            &bitmap,
            DIB_RGB_COLORS,
        );
        ReleaseDC(hwnd, dc);
    }
    Ok(())
}
