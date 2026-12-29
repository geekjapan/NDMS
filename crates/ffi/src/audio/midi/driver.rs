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
