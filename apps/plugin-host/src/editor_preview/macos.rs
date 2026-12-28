// SPDX-License-Identifier: AGPL-3.0-only

use std::{ptr, slice};

use image::RgbImage;
use objc2_app_kit::{NSGraphicsContext, NSView};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextGetData, CGColorSpace, CGContext, CGImageAlphaInfo,
    CGImageByteOrderInfo,
};

use super::{encode, preview_size};

pub(crate) fn capture(view: &NSView) -> Option<Vec<u8>> {
    let bounds = view.bounds();
    if !crate::editor::valid_size(bounds.size)
        || !bounds.origin.x.is_finite()
        || !bounds.origin.y.is_finite()
    {
        return None;
    }
    let (width, height) = preview_size(
        bounds.size.width.ceil() as u32,
        bounds.size.height.ceil() as u32,
    );
    let color_space = CGColorSpace::new_device_rgb()?;
    let (width_px, height_px) = (width as usize, height as usize);
    let stride = width_px * 4;
    // CoreGraphics owns this initialized, worker-local 32-bit RGBX bitmap.
    let cg = unsafe {
        CGBitmapContextCreate(
            ptr::null_mut(),
            width_px,
            height_px,
            8,
            stride,
            Some(&color_space),
            CGImageAlphaInfo::NoneSkipLast.0 | CGImageByteOrderInfo::Order32Big.0,
        )
    }?;
    let data = CGBitmapContextGetData(Some(&cg)).cast::<u8>();
    if data.is_null() {
        return None;
    }
    let byte_len = stride * height_px;
    // The context owns byte_len writable bytes with the requested stride.
    unsafe { data.write_bytes(0, byte_len) };
    CGContext::scale_ctm(
        Some(&cg),
        f64::from(width) / bounds.size.width,
        f64::from(height) / bounds.size.height,
    );
    CGContext::translate_ctm(Some(&cg), -bounds.origin.x, -bounds.origin.y);
    let context = NSGraphicsContext::graphicsContextWithCGContext_flipped(&cg, false);
    view.displayRectIgnoringOpacity_inContext(bounds, &context);
    CGContext::flush(Some(&cg));
    // Drawing has completed synchronously and the context still retains the bitmap.
    let pixels = unsafe { slice::from_raw_parts(data, byte_len) };
    let rgb = pixels
        .chunks_exact(4)
        .flat_map(|pixel| [pixel[0], pixel[1], pixel[2]])
        .collect();
    encode(RgbImage::from_raw(width, height, rgb)?)
}
