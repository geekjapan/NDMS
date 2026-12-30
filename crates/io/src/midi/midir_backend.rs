// SPDX-License-Identifier: AGPL-3.0-only

use super::{MidiEvent, MidiInputPoll, MidiInventory, MidiPortInfo, sysex};
use crate::IoError;
use midir::{
    MidiInput as NativeInput, MidiInputConnection, MidiInputPort, MidiOutput as NativeOutput,
    MidiOutputConnection, MidiOutputPort,
};
use rtrb::{Consumer, Producer, RingBuffer};
use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

const CAPACITY: usize = 1024;
const PROBE_INTERVAL: Duration = Duration::from_millis(250);
#[cfg(target_os = "linux")]
const BACKEND: &str = "ALSA MIDI";
#[cfg(target_os = "windows")]
const BACKEND: &str = "WinMM";

/// Process-monotonic timestamp in nanoseconds, shared by CPAL and MIDI input.
pub fn midi_host_time() -> u64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    let elapsed = ORIGIN.get_or_init(Instant::now).elapsed();
    const PREROLL_NS: u64 = 3_600_000_000_000;
    (elapsed.as_nanos().min(u128::from(u64::MAX - PREROLL_NS)) as u64) + PREROLL_NS
}

pub fn midi_host_delta_frames(origin: u64, event: u64, sample_rate: u32) -> Result<i64, IoError> {
    if sample_rate == 0 {
        return Err(IoError::ZeroSetting {
            setting: "sample rate",
        });
    }
    let frames = (u128::from(origin.abs_diff(event)) * u128::from(sample_rate) + 500_000_000)
        / 1_000_000_000;
    let frames = frames.min(i64::MAX as u128) as i64;
    Ok(if event < origin { -frames } else { frames })
}

fn backend_error(operation: &'static str, error: impl std::fmt::Display) -> IoError {
    IoError::PortableMidiBackend {
        operation,
        detail: error.to_string(),
    }
}

fn port_id(native_id: &str) -> i32 {
    native_id.bytes().fold(0x811c9dc5u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x01000193)
    }) as i32
}

/// ALSA lists the ports that this app opens too. An output that came back as an input would play
/// what the app sends. RtMidiDriver.cpp:28-34 leaves out Nota's own clients.
fn is_own_client(name: &str) -> bool {
    cfg!(target_os = "linux")
        && name.split_once(':').is_some_and(|(client, _)| {
            matches!(
                client,
                "NDMS Input" | "NDMS Output" | "NDMS Discovery" | "NDMS Inventory"
            )
        })
}

fn port_list<P>(
    ports: Vec<P>,
    id: impl Fn(&P) -> String,
    name: impl Fn(&P) -> Option<String>,
) -> Vec<MidiPortInfo> {
    let mut result: Vec<_> = ports
        .iter()
        .filter_map(|port| {
            Some(MidiPortInfo {
                id: port_id(&id(port)),
                name: name(port)?,
            })
        })
        .filter(|port| !is_own_client(&port.name))
        .collect();
    result.sort_unstable_by_key(|port| port.id);
    let duplicates: Vec<_> = result
        .windows(2)
        .filter(|pair| pair[0].id == pair[1].id)
        .map(|pair| pair[0].id)
        .collect();
    result.retain(|port| duplicates.binary_search(&port.id).is_err());
    result
}

pub(crate) fn enumerate() -> Result<MidiInventory, IoError> {
    let (input, output) = (
        NativeInput::new("NDMS Inventory"),
        NativeOutput::new("NDMS Inventory"),
    );
    let error = input
        .as_ref()
        .err()
        .map(ToString::to_string)
        .or_else(|| output.as_ref().err().map(ToString::to_string));
    let inputs = input
        .map(|input| {
            port_list(input.ports(), MidiInputPort::id, |port| {
                input.port_name(port).ok()
            })
        })
        .unwrap_or_default();
    let outputs = output
        .map(|output| {
            port_list(output.ports(), MidiOutputPort::id, |port| {
                output.port_name(port).ok()
            })
        })
        .unwrap_or_default();
    Ok(MidiInventory {
        backend: Some(BACKEND),
        inputs,
        outputs,
        error,
    })
}

fn select_port<P>(ports: Vec<P>, requested: i32, id: impl Fn(&P) -> String) -> Result<P, IoError> {
    let mut matches = ports
        .into_iter()
        .filter(|port| port_id(&id(port)) == requested);
    let port = matches
        .next()
        .filter(|_| matches.next().is_none())
        .ok_or(IoError::MidiPortUnavailable(requested))?;
    Ok(port)
}

#[derive(Default)]
struct MidiClock {
    anchor: Option<(u64, u64)>,
    last: u64,
}

impl MidiClock {
    fn observe(&mut self, backend_us: u64, receipt_ns: u64) -> u64 {
        if backend_us == 0 {
            self.last = self.last.max(receipt_ns);
            return self.last;
        }
        let (device_start, host_start) = *self.anchor.get_or_insert((backend_us, receipt_ns));
        let Some(delta) = backend_us.checked_sub(device_start) else {
            self.anchor = Some((backend_us, receipt_ns));
            self.last = receipt_ns.max(self.last);
            return self.last;
        };
        self.last = host_start
            .saturating_add(delta.saturating_mul(1000))
            .min(receipt_ns)
            .max(self.last);
        self.last
    }
}

fn data_count(status: u8) -> Option<usize> {
    match status {
        0x80..=0xbf | 0xe0..=0xef | 0xf2 => Some(2),
        0xc0..=0xdf | 0xf1 | 0xf3 => Some(1),
        0xf6 | 0xf8 | 0xfa..=0xfc | 0xfe..=0xff => Some(0),
        _ => None,
    }
}

fn encode(timestamp: u64, message: &[u8]) -> Option<MidiEvent> {
    let (&status, data) = message.split_first()?;
    if data_count(status)? != data.len() || data.iter().any(|value| *value >= 0x80) {
        return None;
    }
    let header = if status < 0xf0 { 0x20 } else { 0x10 };
    let word = u32::from_be_bytes([
        header,
        status,
        data.first().copied().unwrap_or(0),
        data.get(1).copied().unwrap_or(0),
    ]);
    MidiEvent::new(timestamp, &[word]).ok()
}

fn enqueue(sender: &mut Producer<MidiEvent>, stamp: u64, message: &[u8]) -> bool {
    // Complete SysEx replies are outside the short-message stream. They do not indicate lost notes.
    if let [0xf0, payload @ .., 0xf7] = message
        && payload.iter().all(|&byte| byte < 0x80)
    {
        if super::MidiIdentity::parse(message).is_some()
            && let Ok((words, count)) = sysex::packets(message)
        {
            for packet in words[..count].chunks_exact(2) {
                let event = MidiEvent::new(stamp, packet).expect("two-word SysEx packet");
                let _ = sender.push(event);
            }
        }
        return true;
    }
    encode(stamp, message).is_some_and(|event| sender.push(event).is_ok())
}

fn decode(event: MidiEvent) -> Result<([u8; 3], usize), IoError> {
    let [word] = event.words() else {
        return Err(IoError::MidiUnsupportedMessage);
    };
    let [header, status, first, second] = word.to_be_bytes();
    let expected = if status < 0xf0 { 0x20 } else { 0x10 };
    let Some(count) = data_count(status).filter(|_| header == expected) else {
        return Err(IoError::MidiUnsupportedMessage);
    };
    let data = [status, first, second];
    if data[1..=count].iter().any(|byte| *byte >= 0x80) {
        return Err(IoError::InvalidMidiEvent);
    }
    Ok((data, count + 1))
}

pub struct MidiInput {
    connection: Option<MidiInputConnection<Producer<MidiEvent>>>,
    receiver: Consumer<MidiEvent>,
    loss: Arc<AtomicBool>,
    probe: NativeInput,
    native_id: String,
    name: String,
    last_probe: Instant,
}

impl MidiInput {
    pub fn open(id: i32) -> Result<Self, IoError> {
        let mut input = NativeInput::new("NDMS Input")
            .map_err(|error| backend_error("initialize input", error))?;
        input.ignore(midir::Ignore::None);
        let port = select_port(input.ports(), id, MidiInputPort::id)?;
        let name = input
            .port_name(&port)
            .map_err(|error| backend_error("read input name", error))?;
        let native_id = port.id();
        let probe = NativeInput::new("NDMS Discovery")
            .map_err(|error| backend_error("initialize input probe", error))?;
        let (sender, receiver) = RingBuffer::new(CAPACITY);
        let loss = Arc::new(AtomicBool::new(false));
        let drop_notice = Arc::clone(&loss);
        let _ = midi_host_time();
        let mut clock = MidiClock::default();
        let connection = input
            .connect(
                &port,
                "NDMS",
                move |timestamp, message, sender| {
                    let stamp = clock.observe(timestamp, midi_host_time());
                    if !enqueue(sender, stamp, message) {
                        drop_notice.store(true, Relaxed);
                    }
                },
                sender,
            )
            .map_err(|error| backend_error("connect input", error.kind()))?;
        Ok(Self {
            connection: Some(connection),
            receiver,
            loss,
            probe,
            native_id,
            name,
            last_probe: Instant::now(),
        })
    }

    pub fn poll(&mut self) -> MidiInputPoll {
        if self.connection.is_none() {
            return MidiInputPoll::Disconnected;
        }
        if self.last_probe.elapsed() >= PROBE_INTERVAL {
            self.last_probe = Instant::now();
            let present = self.probe.ports().iter().any(|port| {
                port.id() == self.native_id
                    && self.probe.port_name(port).ok().as_ref() == Some(&self.name)
            });
            if !present {
                drop(self.connection.take());
                self.clear();
                return MidiInputPoll::Disconnected;
            }
        }
        if self.loss.swap(false, Relaxed) {
            self.clear();
            return MidiInputPoll::Overrun;
        }
        self.receiver
            .pop()
            .map_or(MidiInputPoll::Empty, MidiInputPoll::Event)
    }

    fn clear(&mut self) {
        for _ in 0..CAPACITY {
            if self.receiver.pop().is_err() {
                break;
            }
        }
    }
}

pub struct MidiOutput {
    connection: MidiOutputConnection,
    probe: NativeOutput,
    native_id: String,
    name: String,
    id: i32,
}

impl MidiOutput {
    pub fn open(id: i32) -> Result<Self, IoError> {
        let output = NativeOutput::new("NDMS Output")
            .map_err(|error| backend_error("initialize output", error))?;
        let port = select_port(output.ports(), id, MidiOutputPort::id)?;
        let name = output
            .port_name(&port)
            .map_err(|error| backend_error("read output name", error))?;
        let native_id = port.id();
        let probe = NativeOutput::new("NDMS Discovery")
            .map_err(|error| backend_error("initialize output probe", error))?;
        let connection = output
            .connect(&port, "NDMS")
            .map_err(|error| backend_error("connect output", error.kind()))?;
        Ok(Self {
            connection,
            probe,
            native_id,
            name,
            id,
        })
    }

    /// Probe the connected destination using the existing discovery handle.
    pub fn is_present(&self) -> bool {
        self.probe.ports().iter().any(|port| {
            port.id() == self.native_id
                && self.probe.port_name(port).ok().as_ref() == Some(&self.name)
        })
    }

    pub fn send(&mut self, event: MidiEvent) -> Result<(), IoError> {
        if event.host_time > midi_host_time() {
            return Err(IoError::MidiScheduledOutputUnsupported);
        }
        let (bytes, count) = decode(event)?;
        self.send_bytes(&bytes[..count])
    }

    /// Immediately send one short, complete MIDI 1.0 SysEx message.
    pub fn send_sysex(&mut self, message: &[u8]) -> Result<(), IoError> {
        sysex::payload(message)?;
        self.send_bytes(message)
    }

    fn send_bytes(&mut self, bytes: &[u8]) -> Result<(), IoError> {
        if !self.is_present() {
            return Err(IoError::MidiPortUnavailable(self.id));
        }
        self.connection
            .send(bytes)
            .map_err(|error| backend_error("send output event", error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midi1_short_messages_round_trip_and_keep_channels() {
        for bytes in [
            &[0x93, 0x40, 0x7f][..],
            &[0xb8, 0x01, 0x01],
            &[0xc7, 0x04],
            &[0xf8],
        ] {
            let event = encode(123, bytes).unwrap();
            let (data, len) = decode(event).unwrap();
            assert_eq!(&data[..len], bytes);
            assert_eq!(event.host_time, 123);
        }
        assert!(encode(0, &[0x90, 0x80, 0x7f]).is_none());
        assert!(encode(0, &[0xf0, 0xf7]).is_none());
    }

    /// RtMidiDriver.cpp:28-34 and :186-193.
    #[test]
    #[cfg(target_os = "linux")]
    fn f0691_the_ports_that_the_app_opens_are_not_listed() {
        let names = [
            "NDMS Output:NDMS 130:0",
            "NDMS Input:NDMS 129:0",
            "NDMS Keys:NDMS Keys MIDI 1 24:0",
            "Keyboard:NDMS Output: 28:0",
        ];
        let listed = port_list(
            names.to_vec(),
            |name| (*name).to_owned(),
            |name| Some((*name).to_owned()),
        );
        let listed: std::collections::BTreeSet<_> =
            listed.iter().map(|port| port.name.as_str()).collect();
        assert_eq!(
            listed,
            std::collections::BTreeSet::from([names[2], names[3]])
        );
    }

    #[test]
    fn f1055_mcu_reply_does_not_discard_play_or_mask_real_input_loss() {
        let (mut sender, mut receiver) = RingBuffer::new(1);
        let play = [0x90, 0x5e, 0x7f];
        let response = [0xf0, 0, 0, 0x66, 0x14, 0x01, 0x42, 0xf7];
        assert!(enqueue(&mut sender, 1, &response));
        assert!(enqueue(&mut sender, 2, &play));
        assert!(enqueue(&mut sender, 3, &response));
        assert!(!enqueue(&mut sender, 4, &play));
        let event = receiver.pop().unwrap();
        assert_eq!(event.host_time, 2);
        assert_eq!(decode(event).unwrap(), (play, 3));
        assert!(receiver.pop().is_err());
        assert!(!enqueue(&mut sender, 5, &[0xf0, 0, 1]));
        assert!(!enqueue(&mut sender, 6, &[0xf0, 0x90, 0xf7]));
        assert!(!enqueue(&mut sender, 7, &[0x90, 0x80, 0]));
    }

    #[test]
    fn f1055_identity_reply_reaches_the_reader_between_the_notes() {
        let (mut sender, mut receiver) = RingBuffer::new(8);
        let reply = [
            0xf0, 0x7e, 0x7f, 6, 2, 0, 0x20, 0x6b, 2, 0, 4, 0, 1, 2, 3, 4, 0xf7,
        ];
        let play = [0x90, 0x5e, 0x7f];
        assert!(enqueue(&mut sender, 1, &play));
        assert!(enqueue(&mut sender, 2, &reply));
        assert!(enqueue(&mut sender, 3, &play));
        let mut reader = crate::MidiIdentityReader::default();
        let mut replies = Vec::new();
        let mut notes = Vec::new();
        while let Ok(event) = receiver.pop() {
            replies.extend(reader.read(&event).map(|reply| (event.host_time, reply)));
            notes.extend(decode(event).ok().map(|_| event.host_time));
        }
        assert_eq!(notes, [1, 3]);
        let [(2, identity)] = replies.as_slice() else {
            panic!("one reply expected: {replies:?}");
        };
        assert_eq!(identity.manufacturer(), [0, 0x20, 0x6b]);
        assert_eq!((identity.family, identity.model), ([2, 0], [4, 0]));
    }

    #[test]
    fn midi_intervals_keep_native_order_with_receipt_clock_alignment() {
        let mut clock = MidiClock::default();
        assert_eq!(clock.observe(0, 9_000_000), 9_000_000);
        assert_eq!(clock.observe(10, 10_000_000), 10_000_000);
        assert_eq!(clock.observe(1010, 11_500_000), 11_000_000);
        assert_eq!(clock.observe(2010, 12_200_000), 12_000_000);
        assert_eq!(clock.observe(5, 13_000_000), 13_000_000);
        assert_eq!(
            midi_host_delta_frames(0, 1_000_000_000, 48_000).unwrap(),
            48_000
        );
    }
}
