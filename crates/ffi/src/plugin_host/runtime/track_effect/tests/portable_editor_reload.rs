// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeSet;

use ndms_plugins::EditorInfo;

use crate::{nota_engine_add_audio_track, nota_engine_track_count};

use super::*;

const BUTTON: &str = "NDMS editor fixture - Toggle gain";
const WAIT: Duration = Duration::from_secs(5);
const RESIZED: (u32, u32) = (420, 210);

#[test]
#[ignore = "opens the self-built VST2/VST3 editors on an isolated Windows or Xvfb display"]
fn portable_track_effect_editors_restore_after_project_reload() {
    #[cfg(target_os = "linux")]
    assert_eq!(
        std::env::var("NDMS_TEST_XVFB").as_deref(),
        Ok("1"),
        "native editor input requires a private Xvfb display"
    );
    let path = |key| CString::new(std::env::var(key).expect(key)).unwrap();
    let worker = path("NDMS_TEST_PLUGIN_HOST");
    let fixtures = [
        (c"vst2:4e444732", path("NDMS_TEST_VST2_EDITOR"), (320, 150)),
        (
            c"vst3:4e444d53544553544741494e56335431",
            path("NDMS_TEST_VST3_EDITOR"),
            RESIZED,
        ),
    ];
    for (id, artifact, initial_size) in fixtures {
        eprintln!("Testing native project reload for {id:?}");
        assert_no_workers();
        let handle = Handle(nota_engine_create());
        let engine = handle.0;
        let track_id = track(engine);
        assert!(track_id > 0);
        let dry = peak(engine);
        assert!(dry > 1e-5);
        assert_eq!(nota_transport_stop(engine), NotaResult::Ok);

        let receipt = stage(engine, &worker, &artifact, id);
        assert_eq!(approve(engine, id, &receipt), NotaResult::Ok);
        let entry = unsafe { nota_pluginhost_index_of_id(id.as_ptr()) };
        assert!(entry >= 0);
        assert_eq!(nota_track_add_effect_plugin(engine, track_id, entry), 0);
        assert_eq!(nota_engine_plugin_loads_wait(engine, 5_000), 0);
        assert_eq!(nota_plugin_param_get(engine, track_id, 0, 0), 0.5);
        let original = state(engine, track_id);
        edit_gain(engine, track_id, initial_size, 0.25);
        let saved = state(engine, track_id);
        assert_ne!(saved, original);
        assert_gain_pcm(engine, dry, 0.25);

        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("editor-reload.nota");
        let mut save = None;
        access(engine, (), (), |engine| {
            save = Some(ndms_storage::save_as(engine.document(), &bundle));
        });
        save.expect("engine available").unwrap();
        assert!(
            !children().is_empty(),
            "the attached effect must own a worker"
        );
        nota_engine_reset(engine);
        assert_no_workers();
        assert_eq!(nota_engine_track_count(engine), 0);
        let reopened = ProjectDocument::open(&bundle).unwrap();
        // The FFI document edit requires a track slot for each incoming track.
        let track_id = nota_engine_add_audio_track(engine);
        assert!(track_id > 0);
        assert_eq!(
            change(engine, |engine| engine
                .edit_document(false, |_| Ok((reopened, ())))),
            NotaResult::Ok
        );
        assert_eq!(state(engine, track_id), saved);
        assert_eq!(nota_plugin_editor_is_open(engine, track_id, 0), 0);
        assert_eq!(nota_device_plugin_load_state(engine, track_id, 0), 4);
        assert_eq!(
            ndms_pluginhost_attach_track_effect(engine, track_id, 0),
            NotaResult::InvalidArg
        );
        assert_no_workers();

        let receipt = stage(engine, &worker, &artifact, id);
        assert_eq!(approve(engine, id, &receipt), NotaResult::Ok);
        assert_no_workers();
        assert_eq!(
            ndms_pluginhost_attach_track_effect(engine, track_id, 0),
            NotaResult::Ok
        );
        assert_eq!(nota_engine_plugin_loads_wait(engine, 5_000), 0);
        assert_eq!(nota_plugin_editor_is_open(engine, track_id, 0), 0);
        assert_eq!(native_editor(engine, track_id), None);
        assert_eq!(nota_plugin_param_get(engine, track_id, 0, 0), 0.25);
        assert_gain_pcm(engine, dry, 0.25);
        assert_eq!(native_editor(engine, track_id), None);

        edit_gain(engine, track_id, initial_size, 0.75);
        assert_gain_pcm(engine, dry, 0.75);
        assert_eq!(ndms_pluginhost_revoke_track_effect(engine), NotaResult::Ok);
        assert_no_workers();
        drop(handle);
        assert_no_workers();
    }
}

fn assert_gain_pcm(engine: *mut NotaEngine, dry: f32, gain: f32) {
    let measured = peak(engine) / dry;
    assert!(
        (measured - gain).abs() < 0.01,
        "expected gain {gain}, measured {measured}"
    );
    assert_eq!(nota_transport_stop(engine), NotaResult::Ok);
}

fn native_editor(engine: *mut NotaEngine, track: i32) -> Option<EditorInfo> {
    let mut status = None;
    access(engine, (), (), |engine| {
        if let Some(id) = device_id(engine, track, 0)
            && let Some(host) = engine.hosted.node(id)
        {
            status = Some(host.editor_status());
        }
    });
    status
        .expect("attached plugin")
        .expect("native editor status")
}

fn edit_gain(engine: *mut NotaEngine, track: i32, initial_size: (u32, u32), expected: f32) {
    assert_eq!(nota_plugin_open_editor(engine, track, 0), NotaResult::Ok);
    let deadline = Instant::now() + WAIT;
    let view = loop {
        assert_eq!(nota_plugin_editor_is_open(engine, track, 0), 1);
        let current = native_editor(engine, track).unwrap();
        if (current.width, current.height) == initial_size {
            break current;
        }
        assert!(
            Instant::now() < deadline,
            "initial editor size: {current:?}"
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert!(children().contains(&view.worker_pid));
    click_child(view.window_number);
    let deadline = Instant::now() + WAIT;
    loop {
        assert_eq!(nota_plugin_editor_is_open(engine, track, 0), 1);
        let current = native_editor(engine, track).unwrap();
        assert_eq!(current.window_number, view.window_number);
        let gain = nota_plugin_param_get(engine, track, 0, 0);
        if gain == expected && (current.width, current.height) == RESIZED {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "expected gain {expected}, got {gain}, editor {current:?}"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(nota_plugin_close_editor(engine, track, 0), NotaResult::Ok);
    assert_eq!(nota_plugin_editor_is_open(engine, track, 0), 0);
    assert_eq!(native_editor(engine, track), None);
    assert!(!children().contains(&view.worker_pid));
    assert_eq!(nota_plugin_param_get(engine, track, 0, 0), expected);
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
        .expect("embedded X11 button")
        .split_whitespace()
        .next()
        .unwrap();
    assert!(
        Command::new("xdotool")
            .args(["mousemove", "--window", child, "70", "45", "click", "1"])
            .status()
            .unwrap()
            .success()
    );
}

#[cfg(windows)]
fn click_child(number: i64) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{BM_CLICK, FindWindowExA, PostMessageA};

    let label = CString::new(BUTTON).unwrap();
    // SAFETY: Limit window lookups to the fixture parent HWND and its child controls.
    unsafe {
        let container = FindWindowExA(
            number as _,
            ptr::null_mut(),
            c"STATIC".as_ptr().cast(),
            ptr::null(),
        );
        assert!(!container.is_null());
        let button = FindWindowExA(
            container,
            ptr::null_mut(),
            c"BUTTON".as_ptr().cast(),
            label.as_ptr().cast(),
        );
        assert!(!button.is_null());
        assert_ne!(PostMessageA(button, BM_CLICK, 0, 0), 0);
    }
}

fn assert_no_workers() {
    let pids = children();
    assert!(pids.is_empty(), "surviving child processes: {pids:?}");
}

#[cfg(target_os = "linux")]
fn children() -> BTreeSet<u32> {
    let mut children = BTreeSet::new();
    for task in std::fs::read_dir("/proc/self/task").unwrap() {
        let path = task.unwrap().path().join("children");
        match std::fs::read_to_string(path) {
            Ok(pids) => children.extend(
                pids.split_whitespace()
                    .map(|pid| pid.parse::<u32>().unwrap()),
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => panic!("cannot read child processes: {error}"),
        }
    }
    children
}

#[cfg(windows)]
fn children() -> BTreeSet<u32> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_NO_MORE_FILES, GetLastError, INVALID_HANDLE_VALUE},
        System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
    };

    let mut children = BTreeSet::new();
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: The entry is size-tagged and the snapshot stays valid until enumeration finishes.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        assert_ne!(snapshot, INVALID_HANDLE_VALUE);
        let mut available = Process32FirstW(snapshot, &mut entry);
        while available != 0 {
            if entry.th32ParentProcessID == std::process::id() {
                children.insert(entry.th32ProcessID);
            }
            available = Process32NextW(snapshot, &mut entry);
        }
        let end = GetLastError();
        assert_ne!(CloseHandle(snapshot), 0);
        assert_eq!(end, ERROR_NO_MORE_FILES);
    }
    children
}
