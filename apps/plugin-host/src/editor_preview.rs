// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(any(target_os = "macos", windows))]
use image::{ExtendedColorType, RgbImage, codecs::jpeg::JpegEncoder, imageops::FilterType};
#[cfg(any(target_os = "macos", windows))]
use ndms_plugins::wire::MAX_EDITOR_PREVIEW_BYTES;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::capture;

#[cfg(windows)]
mod windows;
#[cfg(any(windows, test))]
mod windows_bounds;
#[cfg(windows)]
pub(crate) use windows::capture;

#[derive(Default)]
pub(crate) enum EditorPreview {
    #[default]
    Disabled,
    Armed,
    Ready(Vec<u8>),
}

impl EditorPreview {
    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        *self = if enabled { Self::Armed } else { Self::Disabled };
    }

    pub(crate) fn begin(&mut self) {
        if matches!(self, Self::Ready(_)) {
            *self = Self::Disabled;
        }
    }

    pub(crate) fn capture(&mut self, draw: impl FnOnce() -> Option<Vec<u8>>) {
        if matches!(self, Self::Armed) {
            *self = draw().map_or(Self::Disabled, Self::Ready);
        }
    }

    pub(crate) fn take(&mut self) -> Option<Vec<u8>> {
        let Self::Ready(bytes) = self else {
            return None;
        };
        let bytes = std::mem::take(bytes);
        *self = Self::Disabled;
        Some(bytes)
    }
}

#[cfg(any(target_os = "macos", windows))]
const MAX_EDGE: u32 = 512;

#[cfg(any(target_os = "macos", windows))]
fn preview_size(width: u32, height: u32) -> (u32, u32) {
    let edge = width.max(height).max(MAX_EDGE);
    (
        (width * MAX_EDGE / edge).max(1),
        (height * MAX_EDGE / edge).max(1),
    )
}

#[cfg(any(target_os = "macos", windows))]
fn encode(image: RgbImage) -> Option<Vec<u8>> {
    let (width, height) = preview_size(image.width(), image.height());
    let mut image = if image.dimensions() == (width, height) {
        image
    } else {
        image::imageops::resize(&image, width, height, FilterType::Triangle)
    };
    let first = image.get_pixel(0, 0);
    if image.pixels().all(|pixel| pixel == first) {
        return None;
    }
    for (divisor, quality) in [(1, 75), (1, 50), (2, 60)] {
        if divisor == 2 {
            image = image::imageops::resize(
                &image,
                width.div_ceil(2),
                height.div_ceil(2),
                FilterType::Triangle,
            );
        }
        let mut bytes = Vec::new();
        JpegEncoder::new_with_quality(&mut bytes, quality)
            .encode(
                image.as_raw(),
                image.width(),
                image.height(),
                ExtendedColorType::Rgb8,
            )
            .ok()?;
        if bytes.len() <= MAX_EDITOR_PREVIEW_BYTES {
            return Some(bytes);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_is_opt_in_consumed_and_bound_to_one_editor() {
        let mut preview = EditorPreview::default();
        preview.capture(|| panic!("capture without consent"));
        assert!(preview.take().is_none());

        preview.set_enabled(true);
        preview.begin();
        assert!(preview.take().is_none());
        preview.capture(|| Some(vec![1]));
        preview.capture(|| panic!("second capture for the same editor"));
        assert_eq!(preview.take(), Some(vec![1]));
        assert!(preview.take().is_none());
        preview.begin();
        preview.capture(|| panic!("previous consent carried across editors"));

        preview.set_enabled(true);
        preview.capture(|| Some(vec![2]));
        preview.begin();
        assert!(preview.take().is_none());

        preview.set_enabled(true);
        preview.capture(|| Some(vec![3]));
        preview.set_enabled(false);
        assert!(preview.take().is_none());

        preview.set_enabled(true);
        preview.set_enabled(false);
        preview.capture(|| panic!("capture after revocation"));

        preview.set_enabled(true);
        preview.capture(|| None);
        assert!(preview.take().is_none());
        preview.capture(|| panic!("previous consent carried after failed capture"));
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn preview_jpeg_is_bounded_and_preserves_view_aspect() {
        let mut random = 1u32;
        let source = RgbImage::from_fn(900, 600, |_, _| {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [_, r, g, b] = random.to_le_bytes();
            image::Rgb([r, g, b])
        });
        let bytes = encode(source).unwrap();
        assert!(bytes.len() <= 48 * 1024);
        let (width, height) = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)
            .unwrap()
            .into_rgb8()
            .dimensions();
        assert!((1..=512).contains(&height) && (1..=512).contains(&width));
        assert!((3 * height).abs_diff(2 * width) <= 2);
        assert!(encode(RgbImage::new(10, 10)).is_none());
    }
}
