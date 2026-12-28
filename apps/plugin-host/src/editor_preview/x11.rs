// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::c_void;

use image::{Rgb, RgbImage};
use winit::{
    raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle},
    window::Window,
};
use x11rb::{
    connection::Connection,
    image::{Image, PixelLayout},
    protocol::{
        composite::{ConnectionExt as _, Redirect},
        xproto::{ConnectionExt as _, MapState, VisualClass, Window as Xid},
    },
    xcb_ffi::XCBConnection,
};

use super::encode;

const MAX_SOURCE_EDGE: u16 = 4096;
const MAX_SOURCE_PIXELS: usize = 4 * 1024 * 1024;

fn with_window<T>(
    window: &Window,
    use_window: impl FnOnce(&XCBConnection, Xid) -> Option<T>,
) -> Option<T> {
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::Xlib(handle) = handle.as_raw() else {
        return None;
    };
    let display = window.display_handle().ok()?;
    let RawDisplayHandle::Xlib(display) = display.as_raw() else {
        return None;
    };
    let xid = Xid::try_from(handle.window).ok()?;
    let display = display.display?;
    // SAFETY: Winit owns the live Xlib display on this thread. We use its XCB connection
    // for checked requests only, without taking ownership or polling its event queue.
    unsafe {
        let bridge = libloading::Library::new("libX11-xcb.so.1")
            .or_else(|_| libloading::Library::new("libX11-xcb.so"))
            .ok()?;
        let get_connection = bridge
            .get::<unsafe extern "C" fn(*mut c_void) -> *mut c_void>(b"XGetXCBConnection\0")
            .ok()?;
        let raw = get_connection(display.as_ptr());
        if raw.is_null() {
            return None;
        }
        let connection = XCBConnection::from_raw_xcb_connection(raw, false).ok()?;
        use_window(&connection, xid)
    }
}

pub(crate) fn redirect(window: &Window) -> Option<()> {
    with_window(window, |connection, xid| {
        let version = connection
            .composite_query_version(0, 4)
            .ok()?
            .reply()
            .ok()?;
        if (version.major_version, version.minor_version) < (0, 2) {
            return None;
        }
        let attributes = connection.get_window_attributes(xid).ok()?.reply().ok()?;
        if attributes.map_state != MapState::UNMAPPED {
            return None;
        }
        // Starting with an unmapped client avoids seeding the backing pixmap from the display.
        // Automatic redirection preserves display updates and ends when the window is destroyed.
        connection
            .composite_redirect_window(xid, Redirect::AUTOMATIC)
            .ok()?
            .check()
            .ok()
    })
}

pub(crate) fn capture(window: &Window) -> Option<Vec<u8>> {
    let image = with_window(window, |connection, xid| {
        let attributes = connection.get_window_attributes(xid).ok()?.reply().ok()?;
        let geometry = connection.get_geometry(xid).ok()?.reply().ok()?;
        if attributes.map_state != MapState::VIEWABLE || geometry.border_width != 0 {
            return None;
        }
        let (width, height) = (geometry.width, geometry.height);
        if !(1..=MAX_SOURCE_EDGE).contains(&width)
            || !(1..=MAX_SOURCE_EDGE).contains(&height)
            || usize::from(width) * usize::from(height) > MAX_SOURCE_PIXELS
        {
            return None;
        }
        let screen = connection
            .setup()
            .roots
            .iter()
            .find(|screen| screen.root == geometry.root)?;
        let depth = screen
            .allowed_depths
            .iter()
            .find(|depth| depth.depth == geometry.depth)?;
        let visual = *depth
            .visuals
            .iter()
            .find(|visual| visual.visual_id == attributes.visual)?;
        if visual.class != VisualClass::TRUE_COLOR {
            return None;
        }
        let layout = PixelLayout::from_visual_type(visual).ok()?;

        let pixmap = connection.generate_id().ok()?;
        connection
            .composite_name_window_pixmap(xid, pixmap)
            .ok()?
            .check()
            .ok()?;
        let source = read_pixmap(connection, pixmap, width, height, geometry.depth);
        connection.free_pixmap(pixmap).ok()?.check().ok()?;
        let source = source?;
        Some(RgbImage::from_fn(
            u32::from(width),
            u32::from(height),
            |x, y| {
                let (r, g, b) = layout.decode(source.get_pixel(x as u16, y as u16));
                Rgb([(r >> 8) as u8, (g >> 8) as u8, (b >> 8) as u8])
            },
        ))
    })?;
    encode(image)
}

fn read_pixmap(
    connection: &XCBConnection,
    pixmap: Xid,
    width: u16,
    height: u16,
    depth: u8,
) -> Option<Image<'static>> {
    let geometry = connection.get_geometry(pixmap).ok()?.reply().ok()?;
    if (geometry.width, geometry.height, geometry.depth) != (width, height, depth) {
        return None;
    }
    // GetImage is restricted to this server-named offscreen pixmap.
    let (image, visual) = Image::get(connection, pixmap, 0, 0, width, height).ok()?;
    (visual == x11rb::NONE && image.depth() == depth).then_some(image)
}
