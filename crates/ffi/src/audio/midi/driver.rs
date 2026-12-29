// SPDX-License-Identifier: AGPL-3.0-only

use std::{cell::RefCell, collections::BTreeMap, sync::Weak};

use ndms_io::{IoError, MidiEvent, MidiInputPoll};
use serde_json::json;

use super::*;
use crate::{
    nota_engine_create, nota_engine_destroy, nota_engine_poll, nota_transport_stop,
    runtime::{nota_engine_is_running, nota_engine_stop},
};

type Queue = Mutex<VecDeque<MidiInputPoll>>;

thread_local! {
    static PORTS: RefCell<BTreeMap<i32, Weak<Queue>>> = const { RefCell::new(BTreeMap::new()) };
}

pub(super) fn inventory() -> Result<ndms_io::MidiInventory, IoError> {
    let inputs = PORTS.with_borrow(|ports| {
        ports
            .keys()
            .map(|&id| ndms_io::MidiPortInfo {
                id,
                name: id.to_string(),
            })
            .collect()
    });
    Ok(ndms_io::MidiInventory {
        backend: Some("Virtual"),
        inputs,
        outputs: Vec::new(),
        error: None,
    })
}

pub(super) struct MidiInput(Arc<Queue>);

impl MidiInput {
    pub(super) fn open(id: i32) -> Result<Self, IoError> {
        PORTS.with_borrow_mut(|ports| {
            let Some(slot) = ports.get_mut(&id).filter(|slot| slot.strong_count() == 0) else {
                return Err(IoError::MidiPortUnavailable(id));
            };
            let input = Self(Arc::default());
            *slot = Arc::downgrade(&input.0);
            Ok(input)
        })
    }

    pub(super) fn poll(&mut self) -> MidiInputPoll {
        self.0
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(MidiInputPoll::Empty)
    }
}

fn attach(id: i32) {
    PORTS.with_borrow_mut(|ports| ports.insert(id, Weak::new()));
}

fn connected(id: i32) -> bool {
    PORTS.with_borrow(|ports| ports[&id].strong_count() != 0)
}

fn send(id: i32, word: u32) {
    let queue = PORTS.with_borrow(|ports| ports[&id].upgrade().unwrap());
    queue
        .lock()
        .unwrap()
        .push_back(MidiInputPoll::Event(MidiEvent::new(0, &[word]).unwrap()));
}

struct Session(*mut NotaEngine);

impl Session {
    fn new() -> Self {
        let session = Self(nota_engine_create());
        assert!(!session.0.is_null());
        assert_eq!(
            change(session.0, |engine| {
                engine.add_track_row(json!({
                    "type": 1, "armed": true, "instrument": {"kind": 0},
                }))?;
                Ok(())
            }),
            NotaResult::Ok
        );
        session
    }

    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        all(windows, target_pointer_width = "64")
    ))]
    fn start(&self) {
        assert_eq!(
            change(self.0, |engine| engine
                .start_negotiated(ndms_io::Output::negotiate_silent())),
            NotaResult::Ok
        );
        assert_eq!(nota_engine_is_running(self.0), 1);
    }

    fn controls(&self) -> Vec<[i32; 4]> {
        let mut events = [[0; 4]; 16];
        let n = unsafe { nota_midi_poll_control_events(self.0, events.as_mut_ptr().cast(), 16) };
        events[..n as usize].to_vec()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        nota_engine_destroy(self.0);
        PORTS.with_borrow_mut(BTreeMap::clear);
    }
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
fn transport_keeps_the_input_and_device_stop_closes_it() {
    let session = Session::new();
    attach(11);
    session.start();
    assert_eq!(nota_midi_port_count(session.0), 1);
    send(11, 0x20b1_0764);
    assert_eq!(nota_transport_stop(session.0), NotaResult::Ok);
    assert_eq!(session.controls(), [[0, 1, 7, 100]]);
    send(11, 0x2091_3c7f);
    assert_eq!(nota_engine_poll(session.0), NotaResult::Ok);
    assert_eq!(session.controls(), [[1, 1, 60, 127]]);

    send(11, 0x2091_3d7f);
    session.start();
    assert_eq!(nota_midi_port_count(session.0), 1);
    assert!(session.controls().is_empty());
    send(11, 0x20b1_077f);
    assert_eq!(nota_engine_poll(session.0), NotaResult::Ok);
    for _ in 0..2 {
        assert_eq!(nota_engine_stop(session.0), NotaResult::Ok);
        assert!(!connected(11));
        assert_eq!(nota_midi_port_count(session.0), 0);
        assert!(session.controls().is_empty());
    }
    session.start();
    send(11, 0x20b1_0702);
    assert_eq!(session.controls(), [[0, 1, 7, 2]]);
}

fn unplug(id: i32) {
    if let Some(queue) = PORTS.with_borrow_mut(|ports| ports.remove(&id).unwrap().upgrade()) {
        queue.lock().unwrap().push_back(MidiInputPoll::Disconnected);
    }
}

#[test]
fn unplug_discards_only_the_old_controller_and_learn_messages() {
    let session = Session::new();
    let handle = session.0;
    attach(11);
    attach(22);
    assert_eq!(nota_midi_apply(handle), NotaResult::Ok);
    let claim = NotaMidiClaim {
        source: 0,
        whole_port: 0,
        status: 0xb0,
        channel: 1,
        data1: 7,
    };
    let surface = || {
        let mut event = [0; 5];
        (unsafe { nota_midi_poll_surface_events(handle, event.as_mut_ptr(), 1) } == 1)
            .then_some(event)
    };
    assert_eq!(
        unsafe { nota_midi_set_claims(handle, &claim, 1) },
        NotaResult::Ok
    );
    nota_midi_set_learn_listening(handle, 1);
    assert_eq!(nota_midi_apply(handle), NotaResult::Ok);
    send(11, 0x20b1_0764);
    assert_eq!(surface(), Some([0, 0xb0, 1, 7, 100]));
    assert_eq!(session.controls(), [[0, 1, 7, 100]]);

    send(11, 0x20b1_0701);
    send(22, 0x20b1_0702);
    assert_eq!(nota_engine_poll(handle), NotaResult::Ok);
    unplug(11);
    assert_eq!(nota_engine_poll(handle), NotaResult::Ok);
    assert_eq!(nota_midi_port_count(handle), 1);
    assert_eq!(nota_midi_port_source(handle, 0), 1);
    assert_eq!(surface(), None);
    assert_eq!(session.controls(), [[0, 1, 7, 2]]);
    nota_midi_set_learn_listening(handle, 0);
    assert_eq!(nota_midi_apply(handle), NotaResult::Ok);
    assert_eq!(nota_midi_port_count(handle), 1);
    assert_eq!(nota_midi_port_source(handle, 0), 0);
    send(22, 0x20b1_0703);
    assert_eq!(surface(), None);
    assert_eq!(session.controls(), [[0, 1, 7, 3]]);
}

#[test]
fn failed_reopen_ends_the_held_take_and_allows_retry_and_undo() {
    use crate::{history::*, recording::*};
    let session = Session::new();
    let handle = session.0;
    attach(11);
    assert_eq!(nota_midi_apply(handle), NotaResult::Ok);
    nota_engine_clear_undo_history(handle);
    assert_eq!(nota_engine_set_recording(handle, 1), NotaResult::Ok);
    let held = || unsafe {
        nota_engine_record_held_notes(
            handle,
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    let render = || {
        let mut out = [0.0; 1024];
        assert_eq!(
            unsafe { crate::nota_engine_render_device_block(handle, out.as_mut_ptr(), 512) },
            NotaResult::Ok
        );
        out.iter().any(|sample| sample.abs() > 0.001)
    };
    send(11, 0x20b0_407f);
    send(11, 0x2090_3c7f);
    assert_eq!(nota_engine_poll(handle), NotaResult::Ok);
    assert!(render());
    let pedals = || {
        access(handle, None, None, |engine| {
            let track = engine.track_info(0)?.id;
            Some(engine.live_midi.held_pedals.for_track(track).count())
        })
    };
    assert_eq!(held(), 1);
    assert_eq!(pedals(), Some(1));

    attach(22);
    let busy = MidiInput::open(22).unwrap();
    assert_eq!(nota_midi_apply(handle), NotaResult::Unknown);
    assert_eq!(nota_midi_port_count(handle), 0);
    assert!(!connected(11));
    assert_eq!(held(), 0);
    assert_eq!(pedals(), Some(0));
    assert!(session.controls().is_empty());
    drop(busy);
    assert_eq!(nota_midi_apply(handle), NotaResult::Ok);
    assert_eq!(nota_midi_port_count(handle), 2);
    render();
    send(22, 0x2090_3e60);
    assert_eq!(nota_engine_poll(handle), NotaResult::Ok);
    assert_eq!(held(), 1);
    assert!(render());
    unplug(22);
    assert_eq!(nota_engine_poll(handle), NotaResult::Ok);
    assert_eq!(held(), 0);
    render();
    assert_eq!(nota_transport_stop(handle), NotaResult::Ok);
    assert!(connected(11));
    let notes = || {
        access(handle, None, None, |engine| {
            let clips = &engine.document().manifest()["tracks"][0]["midiClips"];
            let notes = &clips[0]["notes"];
            Some((
                clips.as_array().map_or(0, Vec::len),
                notes.as_array().map_or(0, Vec::len),
                notes[0]["pitch"].as_i64(),
                notes[1]["pitch"].as_i64(),
            ))
        })
    };
    assert_eq!(notes(), Some((1, 2, Some(60), Some(62))));
    assert_eq!(nota_engine_undo(handle), NotaResult::Ok);
    assert_eq!(notes(), Some((0, 0, None, None)));
    assert_eq!(nota_engine_redo(handle), NotaResult::Ok);
    assert_eq!(notes(), Some((1, 2, Some(60), Some(62))));
}

#[test]
fn applied_inputs_and_mpe_survive_a_new_engine() {
    use std::{fs, process::Command};
    const CHILD: &str = "NDMS_MIDI_PREFERENCES_TEST";
    if std::env::var_os(CHILD).is_none() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("midi.json");
        fs::write(
            &file,
            r#"{"disabledInputUids":["11"],"mpe":false,"mpeBendRange":24,"other":[7]}"#,
        )
        .unwrap();
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "audio::midi::driver::applied_inputs_and_mpe_survive_a_new_engine",
            ])
            .env(CHILD, "1")
            .env("NOTA_DATA_DIR", directory.path())
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stdout)
        );
        let data: serde_json::Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        assert_eq!(data["other"], json!([7]));
        assert_eq!(data["disabledInputUids"], json!(["22"]));
        return;
    }

    let session = Session::new();
    let handle = session.0;
    attach(11);
    attach(22);
    assert_eq!(
        unsafe { nota_midi_input_enabled(handle, c"11".as_ptr()) },
        0
    );
    assert_eq!(nota_midi_mpe_enabled(handle), 0);
    assert_eq!(nota_midi_mpe_bend_range(handle), 24);
    assert_eq!(nota_midi_apply(handle), NotaResult::Ok);
    assert!(!connected(11) && connected(22));
    assert_eq!(
        unsafe { nota_midi_set_input_enabled(handle, c"11".as_ptr(), 1) },
        NotaResult::Ok
    );
    assert_eq!(
        unsafe { nota_midi_set_input_enabled(handle, c"22".as_ptr(), 0) },
        NotaResult::Ok
    );
    assert_eq!(nota_midi_set_mpe(handle, 1, 36), NotaResult::Ok);
    assert!(!connected(11) && connected(22));
    assert_eq!(nota_midi_apply(handle), NotaResult::Ok);
    assert!(connected(11) && !connected(22));
    drop(session);

    let next = Session::new();
    attach(11);
    attach(22);
    assert_eq!(nota_midi_mpe_enabled(next.0), 1);
    assert_eq!(nota_midi_mpe_bend_range(next.0), 36);
    assert_eq!(nota_midi_apply(next.0), NotaResult::Ok);
    assert!(connected(11) && !connected(22));
}

#[test]
fn invalid_midi_preferences_are_not_overwritten() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("midi.json");
    for damaged in ["{", "null", "[]"] {
        std::fs::write(&path, damaged).unwrap();
        assert!(
            MidiState::default()
                .write_preferences(directory.path())
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), damaged);
    }
}

#[test]
fn generation_notices_an_input_returning_when_no_port_is_open() {
    let session = Session::new();
    attach(11);
    assert_eq!(nota_midi_apply(session.0), NotaResult::Ok);
    unplug(11);
    assert_eq!(nota_engine_poll(session.0), NotaResult::Ok);
    assert_eq!(nota_midi_apply(session.0), NotaResult::Ok);
    assert_eq!(nota_midi_port_count(session.0), 0);
    let missing = nota_midi_ports_generation();
    attach(11);
    std::thread::sleep(Duration::from_millis(1050));
    assert_ne!(nota_midi_ports_generation(), missing);
    assert_eq!(nota_midi_input_device_count(), 0);
    assert_eq!(nota_midi_apply(session.0), NotaResult::Ok);
    send(11, 0x2090_3c7f);
    assert_eq!(session.controls(), [[1, 0, 60, 127]]);
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
fn failed_audio_start_and_reconfiguration_leave_no_old_input() {
    use crate::audio::{nota_audio_apply, nota_audio_set_sample_rate};
    use crate::runtime::nota_engine_start;

    let session = Session::new();
    let handle = session.0;
    attach(11);
    assert_eq!(nota_midi_apply(handle), NotaResult::Ok);
    for restart in [false, true] {
        send(11, 0x2090_3c7f);
        assert_eq!(nota_engine_poll(handle), NotaResult::Ok);
        assert_eq!(nota_audio_set_sample_rate(handle, 48_000.5), NotaResult::Ok);
        let result = if restart {
            nota_audio_apply(handle)
        } else {
            nota_engine_start(handle)
        };
        assert_eq!(result, NotaResult::InvalidArg);
        assert!(!connected(11));
        assert_eq!(nota_midi_port_count(handle), 0);
        assert!(session.controls().is_empty());
        assert_eq!(nota_audio_set_sample_rate(handle, 48_000.0), NotaResult::Ok);
        session.start();
        send(11, 0x20b0_077f);
        assert_eq!(session.controls(), [[0, 0, 7, 127]]);
    }
}

#[test]
fn removing_a_test_input_drops_its_unread_learn_events_before_reuse() {
    let session = Session::new();
    let handle = session.0;
    let first = unsafe { nota_midi_test_port_add(handle, c"first".as_ptr()) };
    let second = unsafe { nota_midi_test_port_add(handle, c"second".as_ptr()) };
    let inject = |port, value| {
        let packet = [0xb0, 7, value];
        assert_eq!(
            unsafe { nota_midi_test_inject(handle, port, packet.as_ptr(), 3) },
            NotaResult::Ok
        );
    };
    inject(first, 1);
    inject(second, 2);
    assert_eq!(
        unsafe { nota_midi_test_port_remove(handle, c"first".as_ptr()) },
        NotaResult::Ok
    );
    assert_eq!(
        unsafe { nota_midi_test_port_add(handle, c"first".as_ptr()) },
        first
    );
    inject(first, 3);
    assert_eq!(session.controls(), [[0, 0, 7, 2], [0, 0, 7, 3]]);
}
