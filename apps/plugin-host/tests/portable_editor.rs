// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(all(
    any(windows, target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]

use ndms_plugins::{BLOCK_FRAMES, BinaryFormat, PluginHost, PluginId, StagedBinary};
use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

const WAIT: Duration = Duration::from_secs(5);
const RESIZED: (u32, u32) = (420, 210);
const BUTTON: &str = "NDMS editor fixture - Toggle gain";

#[test]
#[ignore = "opens a native child window for the self-built VST3 editor fixture"]
fn portable_vst3_click_resize_and_reopen() {
    click_resize_and_reopen(
        "NDMS_TEST_VST3_EDITOR",
        BinaryFormat::Vst3,
        "vst3:4e444d53544553544741494e56335431".parse().unwrap(),
        RESIZED,
    );
}

#[test]
#[ignore = "opens a native child window for the self-built VST2 editor fixture"]
fn portable_vst2_click_resize_and_reopen() {
    click_resize_and_reopen(
        "NDMS_TEST_VST2_EDITOR",
        BinaryFormat::Vst2,
        PluginId::Vst2(u32::from_be_bytes(*b"NDG2")),
        (320, 150),
    );
}

fn click_resize_and_reopen(
    fixture_variable: &str,
    format: BinaryFormat,
    id: PluginId,
    size_before_click: (u32, u32),
) {
    let fixture = std::env::var_os(fixture_variable)
        .unwrap_or_else(|| panic!("set {fixture_variable} to the self-built fixture"));
    let approval = StagedBinary::stage(format, Path::new(&fixture))
        .unwrap()
        .approve();
    #[cfg(target_os = "linux")]
    assert_eq!(
        std::env::var("NDMS_TEST_XVFB").as_deref(),
        Ok("1"),
        "keyboard and mouse integration tests require a private Xvfb display"
    );
    let worker = std::env::var_os("NDMS_TEST_PLUGIN_HOST")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_ndms-plugin-host").into());
    let start = Instant::now();
    let mut host =
        PluginHost::open_binary_for_editor(Path::new(&worker), id, &approval, 48_000, WAIT)
            .unwrap();
    let loaded = start.elapsed();
    let input = [[1.0, -0.5]; BLOCK_FRAMES];
    assert!(host.editor_status().unwrap().is_none());
    assert_eq!(host.parameter(0).unwrap(), 0.5);
    assert_eq!(
        host.process(&input, &[]).unwrap(),
        [[0.5, -0.25]; BLOCK_FRAMES]
    );
    let mut previous = None;
    for gain in [0.25, 0.75] {
        let opening = Instant::now();
        let view = host.open_editor().unwrap();
        assert_ne!(view.worker_pid, std::process::id());
        if let Some((pid, number)) = previous {
            assert_eq!(view.worker_pid, pid);
            assert_ne!(view.window_number, number);
        }
        previous = Some((view.worker_pid, view.window_number));
        assert_eq!(
            host.open_editor().unwrap().window_number,
            view.window_number
        );
        loop {
            let (current, keys) = host.service_editor(&[]).unwrap();
            let current = current.unwrap();
            assert_eq!(current.window_number, view.window_number);
            assert!(keys.is_empty());
            if (current.width, current.height) == size_before_click {
                break;
            }
            assert!(
                opening.elapsed() < WAIT,
                "resize never settled: {current:?}"
            );
            thread::sleep(Duration::from_millis(10));
        }
        let ready = opening.elapsed();
        assert!(ready < WAIT, "native editor exceeded its opening deadline");
        // The host's own changes are not moves of the window.
        let current = host.parameter(0).unwrap();
        for value in [0.1, current] {
            host.set_parameter(0, value).unwrap();
            assert_eq!(host.take_editor_moves().unwrap(), Default::default());
        }
        assert!(host.service_editor(&[65]).unwrap().1.is_empty());
        play_key(view.window_number);
        let until = Instant::now() + WAIT;
        let mut notes = Vec::new();
        while notes.len() < 2 {
            notes.extend(host.service_editor(&[65]).unwrap().1);
            assert!(Instant::now() < until, "key not returned: {notes:?}");
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            notes.iter().map(|e| (e.token, e.down)).collect::<Vec<_>>(),
            [(65, true), (65, false)]
        );
        assert_eq!(host.take_last_touched().unwrap(), None);
        click_child(view.window_number);
        let until = Instant::now() + WAIT;
        loop {
            let (current, keys) = host.service_editor(&[]).unwrap();
            let current = current.unwrap();
            assert_eq!(current.window_number, view.window_number);
            assert!(keys.is_empty());
            let size = (current.width, current.height);
            let audio = host.process(&input, &[]).unwrap();
            let parameter = host.parameter(0).unwrap();
            if size == RESIZED && parameter == gain && audio == [[gain, -gain * 0.5]; BLOCK_FRAMES]
            {
                break;
            }
            assert!(
                Instant::now() < until,
                "size {size:?}, gain {gain}, parameter {parameter}, sample {:?}",
                audio[0]
            );
            thread::sleep(Duration::from_millis(10));
        }
        let moves = host.take_editor_moves().unwrap();
        assert_eq!(moves.values, [(0, gain)]);
        assert_eq!(moves.gestures, [(0, true), (0, false)]);
        assert_eq!(host.take_editor_moves().unwrap(), Default::default());
        assert_eq!(host.take_last_touched().unwrap(), Some(0));
        assert_eq!(host.take_last_touched().unwrap(), None);
        // Only the editor touches a parameter. The host's own change is no touch.
        host.set_parameter(0, gain).unwrap();
        assert_eq!(host.take_last_touched().unwrap(), None);
        eprintln!(
            "loaded={loaded:?} ready={ready:?} gain={gain} changed={:?}",
            opening.elapsed()
        );
        if gain == 0.25 {
            close_parent(view.window_number);
            let until = Instant::now() + WAIT;
            while host.editor_status().unwrap().is_some() {
                assert!(Instant::now() < until, "native close was not observed");
                thread::sleep(Duration::from_millis(10));
            }
        } else {
            host.close_editor().unwrap();
            // Restored settings are the host's own change as well.
            let state = host.save_state().unwrap();
            host.restore_state(&state).unwrap();
            assert_eq!(host.take_editor_moves().unwrap(), Default::default());
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::IsWindow;
            // SAFETY: IsWindow only queries the fixture's previous HWND.
            assert_eq!(unsafe { IsWindow(view.window_number as _) }, 0);
        }
        assert!(host.editor_status().unwrap().is_none());
        assert_eq!(
            host.process(&input, &[]).unwrap(),
            [[gain, -gain * 0.5]; BLOCK_FRAMES]
        );
    }
    let saved = host.save_state().unwrap();
    host.close().unwrap();

    let start = Instant::now();
    let mut restored =
        PluginHost::open_binary(Path::new(&worker), id, &approval, 48_000, WAIT).unwrap();
    assert_eq!(restored.parameter(0).unwrap(), 0.5);
    restored.restore_state(&saved).unwrap();
    let elapsed = start.elapsed();
    eprintln!("fresh worker and preset restoration took {elapsed:?}");
    assert!(elapsed < Duration::from_secs(2));
    assert_eq!(restored.parameter(0).unwrap(), 0.75);
    assert_eq!(
        restored.process(&input, &[]).unwrap(),
        [[0.75, -0.375]; BLOCK_FRAMES]
    );
    restored.close().unwrap();
}

#[cfg(target_os = "linux")]
fn click_child(number: i64) {
    use std::process::Command;
    let tree = Command::new("xwininfo")
        .args(["-id", &number.to_string(), "-tree"])
        .output()
        .unwrap();
    assert!(tree.status.success());
    let lines = String::from_utf8(tree.stdout).unwrap();
    let child = lines
        .lines()
        .find(|line| line.contains(BUTTON))
        .expect("embedded X11 child")
        .split_whitespace()
        .next()
        .unwrap();
    let clicked = Command::new("xdotool")
        .args(["mousemove", "--window", child, "70", "45", "click", "1"])
        .status()
        .unwrap();
    assert!(clicked.success());
}

#[cfg(windows)]
fn click_child(number: i64) {
    use std::ptr::null_mut;
    use windows_sys::Win32::UI::WindowsAndMessaging::{BM_CLICK, FindWindowExA, PostMessageA};
    let label = std::ffi::CString::new(BUTTON).unwrap();
    // Limit the search to the fixture's parent HWND and its two documented child levels.
    unsafe {
        let container = FindWindowExA(
            number as _,
            null_mut(),
            c"STATIC".as_ptr().cast(),
            std::ptr::null(),
        );
        assert!(!container.is_null());
        let button = FindWindowExA(
            container,
            null_mut(),
            c"BUTTON".as_ptr().cast(),
            label.as_ptr().cast(),
        );
        assert!(!button.is_null());
        assert_ne!(PostMessageA(button, BM_CLICK, 0, 0), 0);
    }
}

#[cfg(target_os = "linux")]
fn play_key(number: i64) {
    use x11rb::{NONE, connection::Connection, protocol::xproto::ConnectionExt};

    let window = u32::try_from(number).unwrap();
    let (connection, screen) = x11rb::connect(None).unwrap();
    let screen = &connection.setup().roots[screen];
    let right = i16::try_from(screen.width_in_pixels - 1).unwrap();
    let bottom = i16::try_from(screen.height_in_pixels - 1).unwrap();
    // X11 sends keys to a descendant under the pointer before the focused parent.
    let (x, y) = [(0, 0), (right, 0), (0, bottom), (right, bottom)]
        .into_iter()
        .find(|&(x, y)| {
            connection
                .translate_coordinates(screen.root, window, x, y)
                .unwrap()
                .reply()
                .unwrap()
                .child
                == NONE
        })
        .expect("root corner outside the embedded X11 child");
    connection
        .warp_pointer(NONE, screen.root, 0, 0, 0, 0, x, y)
        .unwrap()
        .check()
        .unwrap();
    let pointer = connection.query_pointer(window).unwrap().reply().unwrap();
    assert_eq!(pointer.child, NONE, "pointer is over an embedded X11 child");
    assert!(
        std::process::Command::new("xdotool")
            .args(["windowfocus", "--sync", &number.to_string(), "key", "a"])
            .status()
            .unwrap()
            .success()
    );
}

#[cfg(target_os = "linux")]
fn close_parent(number: i64) {
    use x11rb::protocol::xproto::{ClientMessageEvent, ConnectionExt, EventMask};
    let (connection, _) = x11rb::connect(None).unwrap();
    let atom = |name| {
        connection
            .intern_atom(false, name)
            .unwrap()
            .reply()
            .unwrap()
            .atom
    };
    let window = u32::try_from(number).unwrap();
    let close = ClientMessageEvent::new(
        32,
        window,
        atom(b"WM_PROTOCOLS"),
        [atom(b"WM_DELETE_WINDOW"), 0, 0, 0, 0],
    );
    connection
        .send_event(false, window, EventMask::NO_EVENT, close)
        .unwrap()
        .check()
        .unwrap();
}

#[cfg(windows)]
fn play_key(number: i64) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageA, WM_KEYDOWN, WM_KEYUP};
    // The fixture has focus on its parent. Send A down and up directly to its HWND.
    unsafe {
        assert_ne!(PostMessageA(number as _, WM_KEYDOWN, 65, 0x001e0001), 0);
        // TranslateMessage queues WM_CHAR after the posted keydown.
        thread::sleep(Duration::from_millis(100));
        assert_ne!(PostMessageA(number as _, WM_KEYUP, 65, 0xc01e0001), 0);
    }
}

#[cfg(windows)]
fn close_parent(number: i64) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageA, WM_CLOSE};
    // SAFETY: WM_CLOSE carries no pointers, and targets only the fixture's parent.
    assert_ne!(unsafe { PostMessageA(number as _, WM_CLOSE, 0, 0) }, 0);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires private Xvfb and the self-built VST3 editor fixture"]
fn portable_vst3_preview_captures_only_the_occluded_editor() {
    use x11rb::{
        connection::Connection,
        protocol::xproto::{ConnectionExt, CreateWindowAux, Rectangle, WindowClass},
    };

    assert_eq!(std::env::var("NDMS_TEST_XVFB").as_deref(), Ok("1"));
    let fixture =
        std::env::var_os("NDMS_TEST_VST3_EDITOR").expect("self-built VST3 editor fixture");
    let worker = std::env::var_os("NDMS_TEST_PLUGIN_HOST")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_ndms-plugin-host").into());
    let approval = StagedBinary::stage(BinaryFormat::Vst3, Path::new(&fixture))
        .unwrap()
        .approve();
    let id = "vst3:4e444d53544553544741494e56335431".parse().unwrap();
    let mut host =
        PluginHost::open_binary_for_editor(Path::new(&worker), id, &approval, 48_000, WAIT)
            .unwrap();

    host.open_editor().unwrap();
    host.close_editor().unwrap();
    assert!(host.take_editor_preview().unwrap().is_none());

    host.open_editor().unwrap();
    host.set_editor_preview_capture(true).unwrap();
    host.close_editor().unwrap();
    assert!(host.take_editor_preview().unwrap().is_none());

    host.set_editor_preview_capture(true).unwrap();
    host.open_editor().unwrap();
    let (connection, screen) = x11rb::connect(None).unwrap();
    let screen = &connection.setup().roots[screen];
    let until = Instant::now() + WAIT;
    loop {
        let (view, _) = host.service_editor(&[]).unwrap();
        let view = view.unwrap();
        if (view.width, view.height) == RESIZED {
            break;
        }
        assert!(Instant::now() < until, "fixture did not resize");
        thread::sleep(Duration::from_millis(10));
    }
    // Allow the fixture's native Expose handler to draw its white label.
    thread::sleep(Duration::from_millis(80));
    host.service_editor(&[]).unwrap();
    let cover = connection.generate_id().unwrap();
    connection
        .create_window(
            screen.root_depth,
            cover,
            screen.root,
            0,
            0,
            screen.width_in_pixels,
            screen.height_in_pixels,
            0,
            WindowClass::INPUT_OUTPUT,
            screen.root_visual,
            &CreateWindowAux::new()
                .override_redirect(1)
                .background_pixel(0xff0000),
        )
        .unwrap()
        .check()
        .unwrap();
    connection.map_window(cover).unwrap().check().unwrap();
    assert_eq!(
        connection
            .translate_coordinates(screen.root, screen.root, 1, 1)
            .unwrap()
            .reply()
            .unwrap()
            .child,
        cover
    );
    let gc = connection.generate_id().unwrap();
    connection
        .create_gc(
            gc,
            cover,
            &x11rb::protocol::xproto::CreateGCAux::new().foreground(0x00ff00),
        )
        .unwrap()
        .check()
        .unwrap();
    connection
        .poly_fill_rectangle(
            cover,
            gc,
            &[Rectangle {
                x: 0,
                y: 0,
                width: screen.width_in_pixels / 2,
                height: screen.height_in_pixels,
            }],
        )
        .unwrap()
        .check()
        .unwrap();

    host.close_editor().unwrap();
    let jpeg = host.take_editor_preview().unwrap().expect("opt-in preview");
    assert!(jpeg.len() <= ndms_plugins::wire::MAX_EDITOR_PREVIEW_BYTES);
    assert!(host.take_editor_preview().unwrap().is_none());
    let pixels = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg)
        .unwrap()
        .into_rgb8();
    assert_eq!(pixels.dimensions(), RESIZED);
    assert!(
        pixels
            .pixels()
            .any(|pixel| pixel.0.iter().all(|&channel| channel > 190)),
        "missing white child label"
    );
    assert!(
        pixels
            .pixels()
            .filter(|pixel| {
                let [red, green, blue] = pixel.0;
                red.abs_diff(0x22) <= 12 && green.abs_diff(0x33) <= 12 && blue.abs_diff(0x49) <= 12
            })
            .count()
            > (RESIZED.0 * RESIZED.1 / 2) as usize,
        "missing navy child background"
    );
    assert!(
        pixels.pixels().all(|pixel| {
            let [red, green, blue] = pixel.0;
            red.max(green) <= 200 || red.min(green).min(blue) >= 100
        }),
        "synthetic occluder pixels escaped into the editor preview"
    );
    host.close().unwrap();
}
