// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use objc2_core_midi::{
    MIDIDestinationCreateWithProtocol, MIDIEndpointDispose, MIDIObjectSetIntegerProperty,
    MIDIReceivedEventList, MIDISourceCreateWithProtocol, kMIDIPropertyPrivate,
};
use std::{
    collections::BTreeSet,
    error::Error,
    sync::atomic::AtomicI32,
    thread,
    time::{Duration, Instant},
};

struct VirtualEndpoint(MIDIEndpointRef);

impl VirtualEndpoint {
    fn make_private(reference: MIDIEndpointRef) -> Result<Self, IoError> {
        let endpoint = Self(reference);
        let status = unsafe { MIDIObjectSetIntegerProperty(reference, kMIDIPropertyPrivate, 1) };
        check("make test endpoint private", status)?;
        let mut value = 0;
        let status = unsafe {
            MIDIObjectGetIntegerProperty(reference, kMIDIPropertyPrivate, NonNull::from(&mut value))
        };
        check("read test endpoint privacy", status)?;
        assert_eq!(value, 1);
        Ok(endpoint)
    }
}

impl Drop for VirtualEndpoint {
    fn drop(&mut self) {
        unsafe { MIDIEndpointDispose(self.0) };
    }
}

fn wait_for<T>(mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(result) = probe() {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "timed out on private CoreMIDI loopback"
        );
        thread::sleep(Duration::from_millis(2));
    }
}

fn next(input: &mut MidiInput) -> MidiInputPoll {
    wait_for(|| match input.poll() {
        MidiInputPoll::Empty => None,
        event => Some(event),
    })
}

fn drain_or_reset(held: &mut BTreeSet<u32>, event: MidiInputPoll) {
    match event {
        MidiInputPoll::Event(packet) => {
            let word = packet.words()[0];
            match (word >> 20) & 0xf {
                9 => {
                    held.insert(word & 0x000f_7f00);
                }
                8 => {
                    held.remove(&(word & 0x000f_7f00));
                }
                _ => {}
            }
        }
        MidiInputPoll::Disconnected | MidiInputPoll::Overrun => held.clear(),
        MidiInputPoll::Empty => {}
    }
}

#[test]
#[ignore = "requires local macOS CoreMIDI; creates and removes process-private virtual MIDI ports"]
fn private_coremidi_loopback_preserves_events_and_reports_loss() -> Result<(), Box<dyn Error>> {
    let client = Client::new()?;
    let run = std::process::id();
    let source_name = CFString::from_str(&format!("NDMS private test source {run}"));
    let mut source_ref = 0;
    let status = unsafe {
        MIDISourceCreateWithProtocol(
            client.0,
            &source_name,
            MIDIProtocolID::Protocol_1_0,
            NonNull::from(&mut source_ref),
        )
    };
    check("create test source", status)?;
    let source = VirtualEndpoint::make_private(source_ref)?;

    let forward_status = Arc::new(AtomicI32::new(0));
    let callback_status = Arc::clone(&forward_status);
    let block = RcBlock::new(move |list: NonNull<MIDIEventList>, _: *mut c_void| {
        let status = unsafe { MIDIReceivedEventList(source_ref, list) };
        if status != 0 {
            callback_status.store(status, Relaxed);
        }
    });
    let dest_name = CFString::from_str(&format!("NDMS private test destination {run}"));
    let mut dest_ref = 0;
    let status = unsafe {
        MIDIDestinationCreateWithProtocol(
            client.0,
            &dest_name,
            MIDIProtocolID::Protocol_1_0,
            NonNull::from(&mut dest_ref),
            RcBlock::as_ptr(&block),
        )
    };
    check("create test destination", status)?;
    let destination = VirtualEndpoint::make_private(dest_ref)?;

    let source_id = endpoint_id(source.0).expect("test source unique ID");
    let dest_id = endpoint_id(destination.0).expect("test destination unique ID");
    assert!(Direction::Input.endpoint(source_id).is_err());
    assert!(Direction::Output.endpoint(dest_id).is_err());
    let mut input = MidiInput::connect(source_id, source.0)?;
    let mut output = MidiOutput::connect(dest_id, destination.0)?;
    assert_eq!(input.endpoint, source.0);
    assert_eq!(output.endpoint, destination.0);

    let words: Vec<u32> = (0..16)
        .flat_map(|channel| {
            [0x2090_3c40, 0x20b0_010c, 0x2080_3c00].map(|word| word | (channel << 16))
        })
        .collect();
    for word in &words {
        output.send(MidiEvent::new(0, &[*word])?)?;
    }
    for expected in words {
        let MidiInputPoll::Event(event) = next(&mut input) else {
            panic!("private loopback interrupted");
        };
        assert_ne!(event.host_time, 0);
        assert_eq!(event.words(), &[expected]);
    }
    assert_eq!(input.poll(), MidiInputPoll::Empty);

    let mut held = BTreeSet::new();
    let mut sent = Vec::new();
    for word in [0x2093_4050, 0x2098_4160, 0x2083_4000] {
        let event = MidiEvent::new(midi_host_time(), &[word])?;
        output.send(event)?;
        sent.push(event);
    }
    for event in sent {
        let received = next(&mut input);
        assert_eq!(received, MidiInputPoll::Event(event));
        drain_or_reset(&mut held, received);
    }
    assert_eq!(held.iter().copied().collect::<Vec<_>>(), [0x0008_4100]);

    let controller = MidiEvent::new(0, &[0x20b8_0101])?;
    for _ in 0..=EVENT_CAPACITY {
        output.send(controller)?;
    }
    wait_for(|| (input.events.discontinuities.load(Relaxed) != 0).then_some(()));
    let overrun = input.poll();
    assert_eq!(overrun, MidiInputPoll::Overrun);
    drain_or_reset(&mut held, overrun);
    assert!(held.is_empty());
    assert_eq!(input.poll(), MidiInputPoll::Empty);

    let event = MidiEvent::new(midi_host_time(), &[0x2094_407f])?;
    output.send(event)?;
    let received = next(&mut input);
    assert_eq!(received, MidiInputPoll::Event(event));
    drain_or_reset(&mut held, received);
    assert_eq!(held.len(), 1);

    drop(destination);
    drop(source);
    let disconnected = next(&mut input);
    assert_eq!(disconnected, MidiInputPoll::Disconnected);
    drain_or_reset(&mut held, disconnected);
    assert!(held.is_empty());
    assert!(input.port.is_none());
    assert_eq!(input.poll(), MidiInputPoll::Disconnected);
    assert!(
        matches!(output.send(controller), Err(IoError::MidiPortUnavailable(id)) if id == dest_id)
    );
    assert_eq!(forward_status.load(Relaxed), 0);
    assert!(!endpoint_matches(source_ref, source_id));
    assert!(!endpoint_matches(dest_ref, dest_id));
    Ok(())
}
