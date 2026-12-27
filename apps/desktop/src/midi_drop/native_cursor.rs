// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Context, Id, Pos2, RawInput, Rect, pos2};

use super::is_midi_file;

fn position_id() -> Id {
    Id::new("native-file-drop-position")
}

pub(super) fn position(ctx: &Context) -> Option<Pos2> {
    native_drop_position(ctx).flatten()
}

pub(crate) fn native_drop_position(ctx: &Context) -> Option<Option<Pos2>> {
    ctx.data(|data| data.get_temp(position_id()))
}

/// Winit's Finder and Explorer drops carry paths without a pointer position.
pub(crate) fn locate_external_drop(ctx: &Context, input: &mut RawInput) -> bool {
    if !input.dropped_files.iter().any(|file| file.path.is_some()) {
        return false;
    }
    let point = input.viewport().inner_rect.and_then(|client| {
        let (desktop, native_scale) = desktop_cursor(input)?;
        client_point(desktop, client, native_scale * ctx.zoom_factor())
    });
    record_position(ctx, input, point)
}

pub(super) fn record_position(ctx: &Context, input: &mut RawInput, point: Option<Pos2>) -> bool {
    ctx.data_mut(|data| data.insert_temp(position_id(), point));
    let lost_midi = point.is_none() && input.dropped_files.iter().any(is_midi_file);
    if lost_midi {
        input.dropped_files.retain(|file| !is_midi_file(file));
    }
    lost_midi
}

fn client_point(desktop: Pos2, client: Rect, scale: f32) -> Option<Pos2> {
    if !scale.is_finite() || scale <= 0.0 || !client.is_finite() {
        return None;
    }
    let screen_point = desktop / scale;
    let inside = (client.left()..client.right()).contains(&screen_point.x)
        && (client.top()..client.bottom()).contains(&screen_point.y);
    inside.then(|| {
        let local = screen_point - client.min;
        pos2(local.x, local.y)
    })
}

#[cfg(target_os = "macos")]
fn desktop_cursor(_: &RawInput) -> Option<(Pos2, f32)> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSEvent, NSScreen};

    let primary = NSScreen::screens(MainThreadMarker::new()?).firstObject()?;
    let frame = primary.frame();
    let cursor = NSEvent::mouseLocation();
    // AppKit points already exclude backing scale. Winit flips around the primary display.
    let top = frame.origin.y + frame.size.height;
    Some((pos2(cursor.x as f32, (top - cursor.y) as f32), 1.0))
}

#[cfg(windows)]
fn desktop_cursor(input: &RawInput) -> Option<(Pos2, f32)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

    let scale = input.viewport().native_pixels_per_point?;
    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: point is writable for the duration of the call.
    (unsafe { GetCursorPos(&mut point) } != 0)
        .then_some((pos2(point.x as f32, point.y as f32), scale))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use eframe::egui;

    use super::*;

    #[test]
    fn locates_the_same_client_point_across_scales_and_monitor_origins() {
        let client = Rect::from_min_max(pos2(-800.0, -200.0), pos2(-200.0, 200.0));
        for scale in [1.0, 1.25, 2.0, 2.5] {
            assert_eq!(
                client_point(pos2(-650.0, -150.0) * scale, client, scale),
                Some(pos2(150.0, 50.0))
            );
            assert_eq!(
                client_point(pos2(-800.0, -201.0) * scale, client, scale),
                None
            );
            assert_eq!(client_point(pos2(-200.0, 0.0) * scale, client, scale), None);
        }
        assert_eq!(client_point(pos2(0.0, 0.0), client, 0.0), None);
        assert_eq!(client_point(pos2(f32::NAN, 0.0), client, 1.0), None);
    }

    #[test]
    fn native_map_drop_retains_the_file_with_or_without_a_cursor() {
        let ctx = Context::default();
        let mut input = RawInput {
            dropped_files: vec![egui::DroppedFile {
                path: Some(PathBuf::from("explicit-unknown-extension.file")),
                ..Default::default()
            }],
            ..Default::default()
        };
        let point = pos2(30., 45.);
        assert!(!record_position(&ctx, &mut input, Some(point)));
        assert_eq!(native_drop_position(&ctx), Some(Some(point)));
        assert!(!record_position(&ctx, &mut input, None));
        assert_eq!(native_drop_position(&ctx), Some(None));
        assert_eq!(input.dropped_files.len(), 1);
    }

    #[test]
    fn missing_cursor_refuses_only_the_midi_files_and_clears_previous_position() {
        let ctx = Context::default();
        let mut input = RawInput {
            dropped_files: ["Drop.MID", "sample.wav"]
                .map(|name| egui::DroppedFile {
                    path: Some(PathBuf::from(name)),
                    ..Default::default()
                })
                .into(),
            events: vec![egui::Event::PointerMoved(pos2(30.0, 80.0))],
            ..Default::default()
        };
        assert!(!record_position(&ctx, &mut input, Some(pos2(46.0, 93.0))));
        assert_eq!(input.dropped_files.len(), 2);
        assert_eq!(position(&ctx), Some(pos2(46.0, 93.0)));
        assert!(record_position(&ctx, &mut input, None));
        assert_eq!(position(&ctx), None);
        assert_eq!(input.events, [egui::Event::PointerMoved(pos2(30.0, 80.0))]);
        assert_eq!(
            input.dropped_files[0].path,
            Some(PathBuf::from("sample.wav"))
        );
        assert_eq!(input.dropped_files.len(), 1);
    }
}
