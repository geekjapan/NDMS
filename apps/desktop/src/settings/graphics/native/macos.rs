// SPDX-License-Identifier: AGPL-3.0-only

use egui_winit::winit::{
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::Window,
};
use objc2::{AnyThread, msg_send, runtime::AnyObject};
use objc2_app_kit::{NSBitmapFormat, NSBitmapImageRep, NSDeviceRGBColorSpace};
use std::{io, ptr};

pub(super) fn present(
    window: &Window,
    pixels: &mut [u32],
    [width, height]: [u32; 2],
) -> io::Result<()> {
    let RawWindowHandle::AppKit(handle) =
        window.window_handle().map_err(io::Error::other)?.as_raw()
    else {
        return Err(io::Error::other("No AppKit view"));
    };
    // winit owns this NSView on the main thread. A null plane asks AppKit to
    // own the storage so the layer can retain the image after the next frame.
    unsafe {
        let bitmap = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(), ptr::null_mut(), width as isize, height as isize,
            8, 4, true, false, NSDeviceRGBColorSpace,
            NSBitmapFormat::AlphaFirst | NSBitmapFormat::ThirtyTwoBitLittleEndian,
            width as isize * 4, 32,
        ).ok_or_else(|| io::Error::other("Could not allocate the CPU bitmap"))?;
        let data = bitmap.bitmapData();
        if data.is_null() {
            return Err(io::Error::other("No CPU bitmap data"));
        }
        ptr::copy_nonoverlapping(pixels.as_ptr().cast::<u8>(), data, size_of_val(pixels));
        let image = bitmap
            .CGImage()
            .ok_or_else(|| io::Error::other("Cannot create a display image"))?;
        let view = handle.ns_view.cast::<AnyObject>().as_ref();
        let _: () = msg_send![view, setWantsLayer: true];
        let layer: *mut AnyObject = msg_send![view, layer];
        let layer = layer
            .as_ref()
            .ok_or_else(|| io::Error::other("No view layer"))?;
        let contents = ptr::from_ref(&*image).cast::<AnyObject>();
        let _: () = msg_send![layer, setContentsScale: window.scale_factor()];
        let _: () = msg_send![layer, setContents: contents];
    }
    Ok(())
}
