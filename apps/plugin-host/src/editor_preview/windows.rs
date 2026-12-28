// SPDX-License-Identifier: AGPL-3.0-only

use std::{ptr, slice};

use image::{Rgb, RgbImage};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT},
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, ClientToScreen, CreateCompatibleDC, CreateDIBSection,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, HBITMAP, HDC, SelectObject,
    },
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::{
        GA_PARENT, GW_CHILD, GW_HWNDLAST, GW_HWNDPREV, GetAncestor, GetClientRect, GetWindow,
        GetWindowThreadProcessId, IsWindowVisible, PRF_CLIENT, PRF_ERASEBKGND, SendMessageW,
        WM_PRINT,
    },
};

use super::{
    encode,
    windows_bounds::{ClientRect, SourceBudget},
};

const MAX_WINDOWS: usize = 129; // The editor host plus up to 128 native children.

pub(crate) fn capture(window: HWND) -> Option<Vec<u8>> {
    let thread = unsafe { GetCurrentThreadId() };
    if !belongs_to_thread(window, thread) {
        return None;
    }
    let origin = client_origin(window)?;
    let (width, height) = client_size(window)?;
    let root = ClientRect::new(0, 0, width, height)?;
    let mut windows = Vec::new();
    collect_windows(window, thread, &mut windows)?;

    let mut budget = SourceBudget::default();
    let root_bytes = budget.reserve(root)?;
    let mut canvas = RgbImage::new(width as u32, height as u32);
    paint(window, root, root, root_bytes, &mut canvas, || {
        belongs_to_thread(window, thread) && client_rect(window, origin) == Some(root)
    })?;

    for child in windows.into_iter().skip(1) {
        let (client, visible) = clipped_client(child, window, thread, origin, root)?;
        if let Some(visible) = visible {
            let bytes = budget.reserve(client)?;
            paint(child, client, visible, bytes, &mut canvas, || {
                clipped_client(child, window, thread, origin, root) == Some((client, Some(visible)))
            })?;
        }
    }
    encode(canvas)
}

fn collect_windows(window: HWND, thread: u32, windows: &mut Vec<HWND>) -> Option<()> {
    if windows.len() >= MAX_WINDOWS || !belongs_to_thread(window, thread) {
        return None;
    }
    windows.push(window);
    let first = unsafe { GetWindow(window, GW_CHILD) };
    if !first.is_null() {
        // Visit siblings from bottom to top so overlapping controls paint in stacking order.
        let mut child = unsafe { GetWindow(first, GW_HWNDLAST) };
        while !child.is_null() {
            if unsafe { GetAncestor(child, GA_PARENT) } != window {
                return None;
            }
            collect_windows(child, thread, windows)?;
            child = unsafe { GetWindow(child, GW_HWNDPREV) };
        }
    }
    Some(())
}

fn clipped_client(
    child: HWND,
    window: HWND,
    thread: u32,
    origin: POINT,
    root: ClientRect,
) -> Option<(ClientRect, Option<ClientRect>)> {
    if !belongs_to_thread(child, thread) {
        return None;
    }
    let client = client_rect(child, origin)?;
    let mut visible = client.intersect(root);
    let mut current = child;
    // A previous paint can destroy or move later windows. Recheck the chain on each paint.
    for _ in 0..MAX_WINDOWS {
        if !belongs_to_thread(current, thread) {
            return None;
        }
        if current == window {
            return (client_rect(window, origin)? == root).then_some((client, visible));
        }
        if unsafe { IsWindowVisible(current) } == 0 {
            visible = None;
        } else if let Some(clip) = visible {
            visible = clip.intersect(client_rect(current, origin)?);
        }
        current = unsafe { GetAncestor(current, GA_PARENT) };
    }
    None
}

fn client_origin(window: HWND) -> Option<POINT> {
    let mut origin = POINT::default();
    (unsafe { ClientToScreen(window, &mut origin) } != 0).then_some(origin)
}

fn client_size(window: HWND) -> Option<(i32, i32)> {
    let mut bounds = RECT::default();
    (unsafe { GetClientRect(window, &mut bounds) } != 0).then_some((bounds.right, bounds.bottom))
}

fn client_rect(window: HWND, root_origin: POINT) -> Option<ClientRect> {
    let (width, height) = client_size(window)?;
    let origin = client_origin(window)?;
    ClientRect::new(
        origin.x.checked_sub(root_origin.x)?,
        origin.y.checked_sub(root_origin.y)?,
        width,
        height,
    )
}

fn paint(
    window: HWND,
    client: ClientRect,
    visible: ClientRect,
    byte_len: usize,
    canvas: &mut RgbImage,
    still_current: impl FnOnce() -> bool,
) -> Option<()> {
    let (width, height) = client.size();
    let (dib, bits) = Dib::new(width, height)?;
    // Seed the visible area so controls that leave part of their client unpainted remain transparent.
    let pixels = unsafe { slice::from_raw_parts_mut(bits, byte_len) };
    pixels.fill(0);
    for (x, y, offset) in client.pixels(visible) {
        let Rgb([r, g, b]) = *canvas.get_pixel(x, y);
        pixels[offset..offset + 3].copy_from_slice(&[b, g, r]);
    }
    if !still_current() {
        return None;
    }
    // Each HWND receives its own bounded DIB and only paints its own client area.
    unsafe {
        SendMessageW(
            window,
            WM_PRINT,
            dib.dc as usize,
            (PRF_CLIENT | PRF_ERASEBKGND) as LPARAM,
        );
        if GdiFlush() == 0 {
            return None;
        }
    }
    let pixels = unsafe { slice::from_raw_parts(bits, byte_len) };
    for (x, y, offset) in client.pixels(visible) {
        canvas.put_pixel(
            x,
            y,
            Rgb([pixels[offset + 2], pixels[offset + 1], pixels[offset]]),
        );
    }
    Some(())
}

fn belongs_to_thread(window: HWND, thread: u32) -> bool {
    let mut owner = 0;
    let owner_thread = unsafe { GetWindowThreadProcessId(window, &mut owner) };
    owner_thread == thread && owner == std::process::id()
}

struct Dib {
    dc: HDC,
    bitmap: HBITMAP,
}

impl Dib {
    fn new(width: i32, height: i32) -> Option<(Self, *mut u8)> {
        let mut dib = Self {
            dc: unsafe { CreateCompatibleDC(ptr::null_mut()) },
            bitmap: ptr::null_mut(),
        };
        if dib.dc.is_null() {
            return None;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // Top-down BGRX rows.
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = ptr::null_mut();
        dib.bitmap = unsafe {
            CreateDIBSection(dib.dc, &info, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0)
        };
        if dib.bitmap.is_null()
            || bits.is_null()
            || unsafe { SelectObject(dib.dc, dib.bitmap) }.is_null()
        {
            return None;
        }
        Some((dib, bits.cast()))
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        // Delete the private DC to deselect the bitmap before destroying it.
        unsafe {
            if !self.dc.is_null() {
                DeleteDC(self.dc);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
        }
    }
}
