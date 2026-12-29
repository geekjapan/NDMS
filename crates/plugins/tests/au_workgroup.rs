// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(target_os = "linux")]

use ndms_plugins::{
    AudioUnitWorkgroups, BLOCK_FRAMES, PlaybackConfig, PluginCommand, PluginControl, PluginEffect,
    PluginEvent, PluginHost, PluginId, start_playback_for_callback,
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    fs,
    os::unix::fs::PermissionsExt,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

thread_local! {
    static HEAP_OPERATIONS: Cell<usize> = const { Cell::new(0) };
}

#[global_allocator]
static ALLOCATOR: Meter = Meter;

struct Meter;

// SAFETY: Pass each allocation and its original layout unchanged to System.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = HEAP_OPERATIONS.try_with(|count| count.set(count.get() + 1));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let _ = HEAP_OPERATIONS.try_with(|count| count.set(count.get() + 1));
        unsafe { System.dealloc(ptr, layout) }
    }
}

const WAIT: Duration = Duration::from_secs(5);

// A concurrent fork can inherit the writer until exec, causing ETXTBSY.
static INSTALL_OR_SPAWN: Mutex<()> = Mutex::new(());

struct Fixture(tempfile::TempDir);

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let worker = temp.path().join("worker");
        let _guard = INSTALL_OR_SPAWN.lock().unwrap();
        fs::write(&worker, include_bytes!("fixtures/au_workgroup.py")).unwrap();
        fs::set_permissions(worker, fs::Permissions::from_mode(0o700)).unwrap();
        Self(temp)
    }

    fn config(&self) -> PlaybackConfig {
        PlaybackConfig {
            worker: self.0.path().join("worker"),
            id: PluginId::AppleLowPass,
            sample_rate: 48_000,
            initial_state: None,
            timeout: WAIT,
        }
    }

    fn ready(&self) -> (PluginControl, PluginEffect) {
        let _guard = INSTALL_OR_SPAWN.lock().unwrap();
        let (mut control, effect) = start_playback_for_callback(self.config(), 128).unwrap();
        let until = Instant::now() + WAIT;
        let event = loop {
            if let Some(event) = control.poll_event() {
                break event;
            }
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(1));
        };
        assert!(matches!(event, PluginEvent::Ready(_)), "{event:?}");
        assert!(effect.is_ready());
        // Except for a stalled worker, the shutdown answers may come later than the live grace.
        if !self.0.path().join("stall").exists() {
            fs::write(self.0.path().join("slow"), []).unwrap();
            control.wait_for_shutdown();
        }
        (control, effect)
    }

    fn events(&self) -> String {
        fs::read_to_string(self.0.path().join("events")).unwrap_or_default()
    }

    fn wait(&self, expected: &str) {
        let until = Instant::now() + WAIT;
        while self.events() != expected {
            assert!(Instant::now() < until, "{:?}", self.events());
            thread::sleep(Duration::from_millis(1));
        }
    }
}

#[test]
fn legacy_v3_keeps_rendering_without_workgroup_requests() {
    let fixture = Fixture::new();
    fs::write(fixture.0.path().join("legacy"), []).unwrap();
    fs::write(fixture.0.path().join("trace"), []).unwrap();
    let (control, mut effect) = fixture.ready();
    let mut hosts = AudioUnitWorkgroups::default();
    hosts.replace(effect.take_audio_unit().into_iter().collect());
    let mut observe = hosts.observer();
    observe(Some("device-a"));
    let input = [[0.25, -0.5]; BLOCK_FRAMES];
    effect.submit_block(&input);
    observe(Some("device-b"));
    effect.submit_block(&input);
    effect.wait_for_pending_wet(Instant::now() + WAIT).unwrap();
    assert_eq!(effect.take_previous_wet(), Some(input));
    observe(None);
    drop(control);
    assert_eq!(fixture.events(), "render\nrender\nclose\n");
}

#[test]
fn output_scopes_uid_to_its_own_live_workers_and_waits_for_removal() {
    let first = Fixture::new();
    let next = Fixture::new();
    let other = Fixture::new();
    let (a, mut one) = first.ready();
    let (b, mut two) = next.ready();
    let (c, mut three) = other.ready();
    let mut hosts = AudioUnitWorkgroups::default();
    hosts.replace(one.take_audio_unit().into_iter().collect());
    let mut observe = hosts.observer();
    observe(Some("device-a"));
    first.wait("device-a\n");
    assert_eq!(next.events(), "");
    let mut separate = AudioUnitWorkgroups::default();
    separate.replace(three.take_audio_unit().into_iter().collect());
    separate.observer()(Some("device-b"));
    other.wait("device-b\n");
    hosts.stage(two.take_audio_unit().into_iter().collect());
    hosts.finish_attach(true);
    next.wait("device-a\n");
    observe(None);
    assert_eq!(first.events(), "device-a\ndetach\n");
    assert_eq!(next.events(), "device-a\ndetach\n");
    observe(Some("device-b"));
    drop(hosts);
    drop(separate);
    drop((a, b, c));
    assert_eq!(first.events(), "device-a\ndetach\nclose\n");
    assert_eq!(next.events(), "device-a\ndetach\nclose\n");
    assert_eq!(other.events(), "device-b\ndetach\nclose\n");
}

#[test]
fn closing_before_the_install_receipt_is_polled_detaches_the_rendering_au() {
    let fixture = Fixture::new();
    let (_control, mut effect) = fixture.ready();
    let mut hosts = AudioUnitWorkgroups::default();
    hosts.observer()(Some("live"));
    hosts.stage(effect.take_audio_unit().into_iter().collect());
    for _ in 0..2 {
        effect.submit_block(&[[0.0; 2]; BLOCK_FRAMES]);
    }
    effect.wait_for_pending_wet(Instant::now() + WAIT).unwrap();
    drop(hosts);
    assert_eq!(fixture.events(), "live\ndetach\n");
}

#[test]
fn changing_device_before_the_install_receipt_still_detaches_the_active_worker() {
    let fixture = Fixture::new();
    let (_control, mut effect) = fixture.ready();
    let mut hosts = AudioUnitWorkgroups::default();
    let mut observe = hosts.observer();
    observe(Some("device-a"));
    hosts.stage(effect.take_audio_unit().into_iter().collect());
    effect.submit_block(&[[0.125; 2]; BLOCK_FRAMES]);
    effect.wait_for_pending_wet(Instant::now() + WAIT).unwrap();
    assert_eq!(fixture.events(), "device-a\n");
    observe(Some("device-b"));
    observe(Some("device-b"));
    observe(None);
    observe(None);
    assert_eq!(fixture.events(), "device-a\ndevice-b\ndetach\n");
    assert!(effect.is_ready());
}

#[test]
fn a_delayed_join_keeps_the_callback_allocation_free_and_detaches_with_full_events() {
    let fixture = Fixture::new();
    let hold = fixture.0.path().join("hold");
    fs::write(&hold, []).unwrap();
    let (mut control, mut effect) = fixture.ready();
    let mut hosts = AudioUnitWorkgroups::default();
    hosts.replace(effect.take_audio_unit().into_iter().collect());
    hosts.observer()(Some("live"));
    fixture.wait("live\n");
    let mut impulse = [[0.0; 2]; BLOCK_FRAMES];
    impulse[0] = [0.25, -0.5];
    let before = HEAP_OPERATIONS.get();
    assert_eq!(effect.max_callback_frames(), 128);
    assert_eq!(effect.latency_frames(), 64 + 17);
    let silence = [[0.0; 2]; BLOCK_FRAMES];
    assert_eq!(effect.process(&impulse), silence);
    assert_eq!(effect.process(&silence), impulse);
    assert_eq!(effect.underruns(), 1);
    assert_eq!(effect.process(&impulse), silence);
    assert_eq!(effect.underruns(), 2);
    assert_eq!(HEAP_OPERATIONS.get(), before);
    fs::remove_file(hold).unwrap();
    effect.wait_for_pending_wet(Instant::now() + WAIT).unwrap();
    assert_eq!(effect.take_previous_wet(), Some(impulse));
    for _ in 0..16 {
        control.try_command(PluginCommand::Reset).unwrap();
    }
    let full = format!("live\n{}", "reset\n".repeat(15));
    fixture.wait(&full);
    drop(hosts);
    assert_eq!(fixture.events(), format!("{full}detach\n"));
    assert!(matches!(control.poll_event(), Some(PluginEvent::Reset)));
}

#[test]
fn unapproved_instruments_and_separate_editor_or_offline_hosts_never_subscribe() {
    let fixture = Fixture::new();
    let mut config = fixture.config();
    config.id = PluginId::AuInstrument {
        subtype: *b"TEST",
        manufacturer: *b"Ndms",
    };
    assert!(start_playback_for_callback(config, 128).is_err());
    assert!(!fixture.0.path().join("events").exists());
    let live = Fixture::new();
    let (_control, mut effect) = live.ready();
    let mut hosts = AudioUnitWorkgroups::default();
    hosts.replace(effect.take_audio_unit().into_iter().collect());
    hosts.observer()(Some("only-live"));
    live.wait("only-live\n");
    let open = || {
        let _guard = INSTALL_OR_SPAWN.lock().unwrap();
        PluginHost::open(
            &fixture.config().worker,
            PluginId::AppleLowPass,
            48_000,
            WAIT,
        )
        .unwrap()
    };
    let mut editor = open();
    let mut export = open();
    assert_eq!(editor.open_editor().unwrap().window_number, 42);
    export.set_offline(true).unwrap();
    export.process(&[[0.0; 2]; BLOCK_FRAMES], &[]).unwrap();
    drop(hosts);
    editor.close().unwrap();
    export.close().unwrap();
    assert_eq!(fixture.events(), "open_editor\nset_offline\nclose\nclose\n");
    assert_eq!(live.events(), "only-live\ndetach\n");
}

#[test]
fn a_stalled_detach_reaps_only_its_worker_before_releasing_the_device() {
    let fixture = Fixture::new();
    fs::write(fixture.0.path().join("stall"), []).unwrap();
    let (mut control, mut effect) = fixture.ready();
    let mut hosts = AudioUnitWorkgroups::default();
    hosts.replace(effect.take_audio_unit().into_iter().collect());
    hosts.observer()(Some("live"));
    fixture.wait("live\n");
    let child = fs::read_to_string(fixture.0.path().join("pid")).unwrap();
    let process = std::path::Path::new("/proc").join(child);
    assert!(process.exists());
    drop(hosts);
    assert!(
        !process.exists(),
        "stalled AU still exists after device release"
    );
    let until = Instant::now() + WAIT;
    while !matches!(control.poll_event(), Some(PluginEvent::Failed(_))) {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(1));
    }
    assert!(!effect.is_ready());
    assert_eq!(fixture.events(), "live\ndetach\n");
}
