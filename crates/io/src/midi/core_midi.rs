// SPDX-License-Identifier: AGPL-3.0-only

use super::{MidiEvent, MidiInputPoll, MidiInventory, MidiPortInfo, word_count};
use crate::IoError;
use block2::RcBlock;
use crossbeam_queue::ArrayQueue;
use objc2_core_foundation::{CFRetained, CFString};
use objc2_core_midi::{
    MIDIClientCreateWithBlock, MIDIClientDispose, MIDIClientRef, MIDIEndpointGetEntity,
    MIDIEndpointRef, MIDIEntityGetDevice, MIDIEventList, MIDIEventPacket, MIDIGetDestination,
    MIDIGetNumberOfDestinations, MIDIGetNumberOfSources, MIDIGetSource,
    MIDIInputPortCreateWithProtocol, MIDIObjectGetIntegerProperty, MIDIObjectGetStringProperty,
    MIDIObjectRef, MIDIOutputPortCreate, MIDIPortConnectSource, MIDIPortDispose, MIDIPortRef,
    MIDIProtocolID, MIDISendEventList, kMIDIPropertyDisplayName, kMIDIPropertyOffline,
    kMIDIPropertyUniqueID,
};
use std::{
    ffi::c_void,
    ptr::{NonNull, addr_of, null, null_mut},
    slice,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};

const EVENT_CAPACITY: usize = 1024;

/// Monotonic host timestamp with the CoreMIDI and CoreAudio timebase.
pub fn midi_host_time() -> u64 {
    unsafe { mach2::mach_time::mach_absolute_time() }
}

/// Translate a host-clock interval to signed frames, rounded to the nearest frame.
pub fn midi_host_delta_frames(origin: u64, event: u64, sample_rate: u32) -> Result<i64, IoError> {
    use mach2::mach_time::{mach_timebase_info, mach_timebase_info_data_t};
    static TIMEBASE: OnceLock<Option<(u32, u32)>> = OnceLock::new();
    if sample_rate == 0 {
        return Err(IoError::ZeroSetting {
            setting: "sample rate",
        });
    }
    let (numerator, denominator) = TIMEBASE
        .get_or_init(|| {
            let mut info = mach_timebase_info_data_t { numer: 0, denom: 0 };
            let status = unsafe { mach_timebase_info(&mut info) };
            (status == 0 && info.numer != 0 && info.denom != 0).then_some((info.numer, info.denom))
        })
        .ok_or(IoError::HostTimebaseUnavailable)?;
    let numerator =
        u128::from(origin.abs_diff(event)) * u128::from(numerator) * u128::from(sample_rate);
    let denominator = u128::from(denominator) * 1_000_000_000;
    let frames = ((numerator + denominator / 2) / denominator).min(i64::MAX as u128) as i64;
    Ok(if event < origin { -frames } else { frames })
}

fn check(operation: &'static str, status: i32) -> Result<(), IoError> {
    if status == 0 {
        Ok(())
    } else {
        Err(IoError::MidiBackend { operation, status })
    }
}

#[derive(Clone, Copy)]
enum Direction {
    Input,
    Output,
}

impl Direction {
    fn endpoints(self) -> impl Iterator<Item = MIDIEndpointRef> {
        let count = unsafe {
            match self {
                Self::Input => MIDIGetNumberOfSources(),
                Self::Output => MIDIGetNumberOfDestinations(),
            }
        };
        (0..count)
            .map(move |index| unsafe {
                match self {
                    Self::Input => MIDIGetSource(index),
                    Self::Output => MIDIGetDestination(index),
                }
            })
            .filter(|endpoint| *endpoint != 0)
    }

    fn ports(self) -> Vec<MidiPortInfo> {
        let mut ports = self
            .endpoints()
            .filter_map(|endpoint| {
                let id = endpoint_id(endpoint)?;
                let mut name = null();
                let status = unsafe {
                    MIDIObjectGetStringProperty(
                        endpoint,
                        kMIDIPropertyDisplayName,
                        NonNull::from(&mut name),
                    )
                };
                if status != 0 {
                    return None;
                }
                // CoreMIDI hands ownership of returned strings to the caller.
                let name =
                    unsafe { CFRetained::from_raw(NonNull::new(name.cast_mut())?) }.to_string();
                Some(MidiPortInfo { id, name })
            })
            .collect::<Vec<_>>();
        ports.sort_unstable_by_key(|port| port.id);
        ports
    }

    fn endpoint(self, id: i32) -> Result<MIDIEndpointRef, IoError> {
        self.endpoints()
            .find(|endpoint| endpoint_matches(*endpoint, id))
            .ok_or(IoError::MidiPortUnavailable(id))
    }
}

fn endpoint_id(endpoint: MIDIEndpointRef) -> Option<i32> {
    let mut id = 0;
    let status = unsafe {
        MIDIObjectGetIntegerProperty(endpoint, kMIDIPropertyUniqueID, NonNull::from(&mut id))
    };
    (status == 0).then_some(id)
}

fn endpoint_matches(endpoint: MIDIEndpointRef, id: i32) -> bool {
    endpoint_id(endpoint) == Some(id) && is_online(endpoint)
}

fn is_online(endpoint: MIDIEndpointRef) -> bool {
    fn offline(object: MIDIObjectRef) -> bool {
        let mut value = 0;
        let status = unsafe {
            MIDIObjectGetIntegerProperty(object, kMIDIPropertyOffline, NonNull::from(&mut value))
        };
        status == 0 && value != 0
    }

    if offline(endpoint) {
        return false;
    }
    let (mut entity, mut device) = (0, 0);
    unsafe {
        MIDIEndpointGetEntity(endpoint, &mut entity) != 0
            || entity == 0
            || MIDIEntityGetDevice(entity, &mut device) != 0
            || device == 0
            || !offline(device)
    }
}

pub(crate) fn enumerate() -> Result<MidiInventory, IoError> {
    let _client = Client::new()?;
    Ok(MidiInventory {
        backend: Some("CoreMIDI"),
        inputs: Direction::Input.ports(),
        outputs: Direction::Output.ports(),
        error: None,
    })
}

struct Client(MIDIClientRef);

impl Client {
    fn new() -> Result<Self, IoError> {
        let name = CFString::from_str("NDMS");
        let mut client = 0;
        let status =
            unsafe { MIDIClientCreateWithBlock(&name, NonNull::from(&mut client), null_mut()) };
        check("create client", status)?;
        Ok(Self(client))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        unsafe { MIDIClientDispose(self.0) };
    }
}

struct Port(MIDIPortRef);

impl Drop for Port {
    fn drop(&mut self) {
        unsafe { MIDIPortDispose(self.0) };
    }
}

struct Events {
    queue: ArrayQueue<MidiEvent>,
    discontinuities: AtomicU64,
}

impl Events {
    fn new() -> Self {
        Self {
            queue: ArrayQueue::new(EVENT_CAPACITY),
            discontinuities: AtomicU64::new(0),
        }
    }

    fn push_packet(&self, timestamp: u64, mut words: &[u32]) -> bool {
        while let Some(first) = words.first() {
            let count = word_count(*first);
            let Some((message, rest)) = words.split_at_checked(count) else {
                self.discontinuities.fetch_add(1, Relaxed);
                return false;
            };
            let Ok(event) = MidiEvent::new(timestamp, message) else {
                self.discontinuities.fetch_add(1, Relaxed);
                return false;
            };
            if self.queue.push(event).is_err() {
                self.discontinuities.fetch_add(1, Relaxed);
                return false;
            }
            words = rest;
        }
        true
    }

    fn clear(&self) {
        for _ in 0..EVENT_CAPACITY {
            if self.queue.pop().is_none() {
                break;
            }
        }
    }
}

/// Source opened as MIDI 1.0 Universal MIDI Packets. CoreMIDI translates newer protocols.
pub struct MidiInput {
    port: Option<Port>,
    _client: Client,
    events: Arc<Events>,
    id: i32,
    endpoint: MIDIEndpointRef,
    seen_discontinuities: u64,
}

impl MidiInput {
    pub fn open(id: i32) -> Result<Self, IoError> {
        Self::connect(id, Direction::Input.endpoint(id)?)
    }

    fn connect(id: i32, endpoint: MIDIEndpointRef) -> Result<Self, IoError> {
        let client = Client::new()?;
        let events = Arc::new(Events::new());
        let receiver = Arc::clone(&events);
        let block = RcBlock::new(move |list: NonNull<MIDIEventList>, _: *mut c_void| {
            // CoreMIDI owns the variable-length list throughout the call.
            unsafe { receive_list(list, &receiver) };
        });
        let name = CFString::from_str("NDMS Input");
        let mut port = 0;
        let status = unsafe {
            MIDIInputPortCreateWithProtocol(
                client.0,
                &name,
                MIDIProtocolID::Protocol_1_0,
                NonNull::from(&mut port),
                RcBlock::as_ptr(&block),
            )
        };
        check("create input port", status)?;
        let port = Port(port);
        let status = unsafe { MIDIPortConnectSource(port.0, endpoint, null_mut()) };
        check("connect input source", status)?;
        Ok(Self {
            port: Some(port),
            _client: client,
            events,
            id,
            endpoint,
            seen_discontinuities: 0,
        })
    }

    pub fn poll(&mut self) -> MidiInputPoll {
        if self.port.is_none() || !endpoint_matches(self.endpoint, self.id) {
            drop(self.port.take());
            self.events.clear();
            return MidiInputPoll::Disconnected;
        }
        let discontinuities = self.events.discontinuities.load(Relaxed);
        if self.seen_discontinuities != discontinuities {
            self.seen_discontinuities = discontinuities;
            self.events.clear();
            return MidiInputPoll::Overrun;
        }
        self.events
            .queue
            .pop()
            .map_or(MidiInputPoll::Empty, MidiInputPoll::Event)
    }
}

unsafe fn receive_list(list: NonNull<MIDIEventList>, receiver: &Events) {
    let list = list.as_ptr();
    let count = unsafe { (*list).numPackets };
    let mut packet = unsafe { addr_of!((*list).packet).cast::<MIDIEventPacket>() };
    for index in 0..count {
        // The packed header can be aligned to four bytes even though timestamps are u64.
        let timestamp = unsafe { addr_of!((*packet).timeStamp).read_unaligned() };
        let timestamp = if timestamp == 0 {
            midi_host_time()
        } else {
            timestamp
        };
        let width = unsafe { addr_of!((*packet).wordCount).read_unaligned() } as usize;
        let words = unsafe { addr_of!((*packet).words).cast::<u32>() };
        if !receiver.push_packet(timestamp, unsafe { slice::from_raw_parts(words, width) }) {
            break;
        }
        if index + 1 < count {
            packet = unsafe { words.add(width).cast::<MIDIEventPacket>() };
        }
    }
}

/// Destination for explicitly supplied MIDI 1.0 Universal MIDI Packets.
pub struct MidiOutput {
    port: Port,
    _client: Client,
    id: i32,
    endpoint: MIDIEndpointRef,
}

impl MidiOutput {
    pub fn open(id: i32) -> Result<Self, IoError> {
        let mut matches = Direction::Output
            .endpoints()
            .filter(|endpoint| endpoint_matches(*endpoint, id));
        let endpoint = matches.next().ok_or(IoError::MidiPortUnavailable(id))?;
        if matches.next().is_some() {
            return Err(IoError::MidiPortUnavailable(id));
        }
        Self::connect(id, endpoint)
    }

    fn connect(id: i32, endpoint: MIDIEndpointRef) -> Result<Self, IoError> {
        let client = Client::new()?;
        let name = CFString::from_str("NDMS Output");
        let mut port = 0;
        let status = unsafe { MIDIOutputPortCreate(client.0, &name, NonNull::from(&mut port)) };
        check("create output port", status)?;
        Ok(Self {
            port: Port(port),
            _client: client,
            id,
            endpoint,
        })
    }

    /// Probe the connected destination without opening another MIDI port.
    pub fn is_present(&self) -> bool {
        endpoint_matches(self.endpoint, self.id)
    }

    /// Immediately send one short, complete MIDI 1.0 SysEx message.
    pub fn send_sysex(&mut self, message: &[u8]) -> Result<(), IoError> {
        let (words, count) = sysex_words(message)?;
        self.send_words(0, &words[..count])
    }

    pub fn send(&mut self, event: MidiEvent) -> Result<(), IoError> {
        self.send_words(event.host_time, event.words())
    }

    fn send_words(&mut self, host_time: u64, words: &[u32]) -> Result<(), IoError> {
        if !self.is_present() {
            return Err(IoError::MidiPortUnavailable(self.id));
        }
        let mut list = MIDIEventList {
            protocol: MIDIProtocolID::Protocol_1_0,
            numPackets: 1,
            packet: [MIDIEventPacket {
                timeStamp: host_time,
                wordCount: words.len() as u32,
                words: [0; 64],
            }],
        };
        list.packet[0].words[..words.len()].copy_from_slice(words);
        let status =
            unsafe { MIDISendEventList(self.port.0, self.endpoint, NonNull::from(&mut list)) };
        check("send output event", status)
    }
}

fn sysex_words(message: &[u8]) -> Result<([u32; 22], usize), IoError> {
    let payload = super::sysex_payload(message)?;
    let mut words = [0; 22];
    let count = payload.len().max(1).div_ceil(6);
    for index in 0..count {
        let start = index * 6;
        let bytes = &payload[start..(start + 6).min(payload.len())];
        let status = match (index == 0, index + 1 == count) {
            (true, true) => 0,   // complete
            (true, false) => 1,  // start
            (false, false) => 2, // continue
            (false, true) => 3,  // end
        };
        let mut packet = [0; 8];
        packet[0] = 0x30;
        packet[1] = status << 4 | bytes.len() as u8;
        packet[2..2 + bytes.len()].copy_from_slice(bytes);
        words[index * 2] = u32::from_be_bytes(packet[..4].try_into().unwrap());
        words[index * 2 + 1] = u32::from_be_bytes(packet[4..].try_into().unwrap());
    }
    Ok((words, count * 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f1055_sysex_encodes_complete_and_segmented_messages() {
        let (words, count) = sysex_words(&[0xf0, 0, 0, 0x66, 0x14, 0, 0xf7]).unwrap();
        assert_eq!(&words[..count], &[0x3005_0000, 0x6614_0000]);
        let (words, count) = sysex_words(&[0xf0, 1, 2, 3, 4, 5, 6, 7, 0xf7]).unwrap();
        assert_eq!(&words[..count], &[0x3016_0102, 0x0304_0506, 0x3031_0700, 0]);
        assert!(sysex_words(&[0xf0, 0xff, 0xf7]).is_err());
        assert!(sysex_words(&[0xf0, 1]).is_err());
    }

    #[test]
    fn coremidi_variable_packet_layout_preserves_events() {
        let mut list = std::mem::MaybeUninit::<MIDIEventList>::uninit();
        let list_ptr = NonNull::from(&mut list).cast::<MIDIEventList>();
        let mut message1 = 0x2397_4050;
        let mut message2 = 0x2387_4000;
        unsafe {
            let first = MIDIEventList::init(list_ptr, MIDIProtocolID::Protocol_1_0);
            let first = MIDIEventList::add(
                list_ptr,
                size_of::<MIDIEventList>() as std::ffi::c_ulong,
                first,
                10,
                1,
                NonNull::from(&mut message1),
            );
            MIDIEventList::add(
                list_ptr,
                size_of::<MIDIEventList>() as std::ffi::c_ulong,
                first,
                20,
                1,
                NonNull::from(&mut message2),
            );
        }
        let events = Events::new();
        unsafe { receive_list(list_ptr, &events) };
        assert_eq!(events.queue.pop(), MidiEvent::new(10, &[message1]).ok());
        assert_eq!(events.queue.pop(), MidiEvent::new(20, &[message2]).ok());
        assert!(events.queue.is_empty());
    }

    #[test]
    fn untimed_input_is_stamped_at_receipt() {
        let mut list = MIDIEventList {
            protocol: MIDIProtocolID::Protocol_1_0,
            numPackets: 1,
            packet: [MIDIEventPacket {
                timeStamp: 0,
                wordCount: 1,
                words: [0; 64],
            }],
        };
        list.packet[0].words[0] = 0x2094_407f;
        let events = Events::new();
        let before = midi_host_time();
        unsafe { receive_list(NonNull::from(&mut list), &events) };
        let event = events.queue.pop().unwrap();
        assert!((before..=midi_host_time()).contains(&event.host_time));
        assert_eq!(event.words(), &[0x2094_407f]);
    }

    #[test]
    fn host_clock_conversion_is_signed_and_accepts_real_timebase() {
        let origin = midi_host_time();
        assert_ne!(origin, 0);
        assert_eq!(midi_host_delta_frames(origin, origin, 48_000).unwrap(), 0);
        let later = origin + 100_000_000;
        let frames = midi_host_delta_frames(origin, later, 48_000).unwrap();
        assert!(frames > 0);
        assert_eq!(
            midi_host_delta_frames(later, origin, 48_000).unwrap(),
            -frames
        );
        assert!(midi_host_delta_frames(origin, later, 0).is_err());
    }

    #[test]
    fn bounded_midi_handoff_preserves_order_then_reports_loss() {
        let events = Events::new();
        let first = 0x2090_4060;
        let second = 0x2080_4000;
        assert!(events.push_packet(100, &[first, second]));
        assert_eq!(events.queue.pop().unwrap().words(), &[first]);
        assert_eq!(events.queue.pop().unwrap().words(), &[second]);
        for _ in 0..EVENT_CAPACITY {
            assert!(events.push_packet(200, &[first]));
        }
        assert!(!events.push_packet(201, &[second]));
        assert_eq!(events.discontinuities.load(Relaxed), 1);
        assert_eq!(events.queue.pop().unwrap().host_time, 200);
        events.clear();
        assert!(events.queue.is_empty());
    }
}

#[cfg(test)]
mod virtual_loopback;
