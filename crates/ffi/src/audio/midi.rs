// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Port, claim, and control surface behavior follows Nota ea4778c2.

#[cfg(test)]
mod driver;
#[cfg(not(test))]
use ndms_io as driver;

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::ffi::{CString, c_char};
use std::mem::{align_of, offset_of, size_of};
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::external_midi::synthetic::OutputLog;
use crate::{NotaEngine, NotaResult, access, change, guarded, state::Engine};

use super::parser::{ChannelMessage, Message, Parser, output_messages};
use super::utf8;
use ndms_midi::mpe::{self, Mpe, Performance};

const FILE: &str = "midi.json";
const SOURCES: usize = 16;
const EVENT_CAP: usize = 1024;
const SYSEX_CAP: usize = 16;
const WIRE_CAP: usize = 1024 * 1024;

#[derive(Clone, Copy)]
#[repr(C)]
pub struct NotaMidiClaim {
    source: i32,
    whole_port: i32,
    status: i32,
    channel: i32,
    data1: i32,
}

const _: () = {
    assert!(size_of::<NotaMidiClaim>() == 20 && align_of::<NotaMidiClaim>() == 4);
    assert!(offset_of!(NotaMidiClaim, source) == 0);
    assert!(offset_of!(NotaMidiClaim, whole_port) == 4);
    assert!(offset_of!(NotaMidiClaim, status) == 8);
    assert!(offset_of!(NotaMidiClaim, channel) == 12);
    assert!(offset_of!(NotaMidiClaim, data1) == 16);
};

#[derive(Clone, Debug, Eq, PartialEq)]
struct Device {
    id: i32,
    uid: CString,
    name: CString,
}

impl Device {
    fn from_native(info: ndms_io::MidiPortInfo) -> Option<Self> {
        let name = CString::new(info.name).ok()?;
        let uid = if cfg!(target_os = "macos") {
            CString::new(info.id.to_string()).ok()?
        } else {
            name.clone()
        };
        Some(Self {
            id: info.id,
            uid,
            name,
        })
    }
}

#[derive(Clone, Default)]
struct Inventory {
    inputs: Vec<Device>,
    outputs: Vec<Device>,
    last_scan: Option<Instant>,
}

impl Inventory {
    fn refresh(&mut self) -> Result<(), NotaResult> {
        self.last_scan = Some(Instant::now());
        let devices = driver::inventory().map_err(|_| NotaResult::Unknown)?;
        let inputs = devices
            .inputs
            .into_iter()
            .filter_map(Device::from_native)
            .collect();
        let outputs = devices
            .outputs
            .into_iter()
            .filter_map(Device::from_native)
            .collect();
        if self.inputs != inputs || self.outputs != outputs {
            self.inputs = inputs;
            self.outputs = outputs;
            GENERATION.fetch_add(1, Relaxed);
        }
        Ok(())
    }
}

static INVENTORY: Mutex<Inventory> = Mutex::new(Inventory {
    inputs: Vec::new(),
    outputs: Vec::new(),
    last_scan: None,
});
// The C ABI keeps input name pointers valid across hot-plug polls until explicit refresh.
static INPUT_LIST: Mutex<Vec<Device>> = Mutex::new(Vec::new());
static GENERATION: AtomicU32 = AtomicU32::new(0);

struct TestPort {
    source: i32,
    name: CString,
    uid: CString,
    removed: bool,
    parser: Parser,
    output: Arc<Mutex<OutputLog>>,
}

#[derive(Clone)]
struct PortRow {
    source: i32,
    uid: CString,
    name: CString,
    output_uid: CString,
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
struct Input {
    source: i32,
    device: driver::MidiInput,
    parser: Parser,
}

#[derive(Clone, Default)]
struct Claims {
    native_uid: Option<CString>,
    whole: bool,
    keys: HashSet<(u8, u8, u8)>,
}

fn claim_status(status: u8) -> Option<u8> {
    match status {
        0x80 | 0x90 => Some(0x80),
        0xb0 | 0xd0 | 0xe0 => Some(status),
        _ => None,
    }
}

impl Claims {
    fn contains(&self, message: ChannelMessage) -> bool {
        let Some(status) = claim_status(message.status) else {
            return false;
        };
        self.whole
            || self.keys.contains(&(
                status,
                message.channel,
                if status >= 0xd0 { 0 } else { message.first },
            ))
    }
}

pub(super) struct MidiState {
    disabled: BTreeSet<String>,
    mpe: bool,
    bend_range: u8,
    decoder: [Mpe; SOURCES],
    claims: [Claims; SOURCES],
    learn_listening: bool,
    surface: VecDeque<[i32; 5]>,
    controls: VecDeque<(i32, [i32; 4])>,
    instrument: VecDeque<(i32, u8, Performance)>,
    input_releases: [bool; SOURCES],
    sysex: VecDeque<(i32, Vec<u8>)>,
    identity: [Option<Instant>; SOURCES],
    surface_dropped: u32,
    ports: Vec<TestPort>,
    live_rows: Vec<PortRow>,
    port_cache: Vec<PortRow>,
    output_cache: Vec<(CString, CString)>,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    live: Vec<Input>,
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    outputs: HashMap<i32, ndms_io::MidiOutput>,
}

impl Default for MidiState {
    fn default() -> Self {
        Self {
            disabled: BTreeSet::new(),
            mpe: true,
            bend_range: 48,
            decoder: std::array::from_fn(|_| Mpe::new(true, 48)),
            claims: Default::default(),
            learn_listening: false,
            surface: VecDeque::with_capacity(EVENT_CAP),
            controls: VecDeque::with_capacity(EVENT_CAP),
            instrument: VecDeque::with_capacity(EVENT_CAP),
            input_releases: [false; SOURCES],
            sysex: VecDeque::with_capacity(SYSEX_CAP),
            identity: Default::default(),
            surface_dropped: 0,
            ports: Vec::new(),
            live_rows: Vec::new(),
            port_cache: Vec::new(),
            output_cache: Vec::new(),
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            live: Vec::new(),
            #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
            outputs: HashMap::new(),
        }
    }
}

impl MidiState {
    pub(super) fn load_preferences(&mut self, directory: &std::path::Path) {
        let Ok(data) = super::config::read(directory, FILE) else {
            return;
        };
        if let Some(disabled) = data["disabledInputUids"].as_array() {
            self.disabled = disabled
                .iter()
                .filter_map(|uid| uid.as_str().map(str::to_owned))
                .collect();
        }
        self.mpe = data["mpe"]
            .as_bool()
            .or_else(|| data["mpe"].as_f64().map(|n| n != 0.0))
            .unwrap_or(self.mpe);
        if let Some(range) = data["mpeBendRange"].as_f64() {
            self.bend_range = range.clamp(1.0, 96.0) as u8;
        }
        self.reset_decoders();
    }

    fn write_preferences(&self, directory: &std::path::Path) -> std::io::Result<()> {
        let mut data = super::config::read(directory, FILE)?;
        data["disabledInputUids"] = serde_json::json!(self.disabled);
        data["mpe"] = self.mpe.into();
        data["mpeBendRange"] = self.bend_range.into();
        let text = serde_json::to_string_pretty(&data)? + "\n";
        crate::settings::atomic_text(directory, FILE, &text)
    }

    fn reset_decoders(&mut self) {
        self.decoder = std::array::from_fn(|_| Mpe::new(self.mpe, self.bend_range));
    }

    fn set_claims(&mut self, entries: &[NotaMidiClaim]) -> Result<(), NotaResult> {
        let mut claims: [Claims; SOURCES] = Default::default();
        for &entry in entries {
            let source = usize::try_from(entry.source).map_err(|_| NotaResult::InvalidArg)?;
            let claim = claims.get_mut(source).ok_or(NotaResult::InvalidArg)?;
            if entry.whole_port != 0 {
                claim.whole = true;
                continue;
            }
            if !matches!(entry.status, 0x80 | 0xb0 | 0xd0 | 0xe0)
                || !(0..16).contains(&entry.channel)
                || !(0..128).contains(&entry.data1)
            {
                return Err(NotaResult::InvalidArg);
            }
            claim.keys.insert((
                entry.status as u8,
                entry.channel as u8,
                if entry.status >= 0xd0 {
                    0
                } else {
                    entry.data1 as u8
                },
            ));
        }
        for row in &self.live_rows {
            if row.source >= 0 {
                claims[row.source as usize].native_uid = Some(row.uid.clone());
            }
        }
        self.claims = claims;
        Ok(())
    }

    fn route(&mut self, source: i32, message: Message) {
        let index = source as usize;
        match message {
            Message::Channel(channel) => {
                let ChannelMessage {
                    status,
                    channel: ch,
                    first,
                    second,
                } = channel;
                let claimed = self.claims[index].contains(channel);
                if claimed {
                    let status = if status == 0x90 && second == 0 {
                        0x80
                    } else {
                        status
                    };
                    if self.surface.len() < EVENT_CAP {
                        self.surface.push_back([
                            source,
                            status.into(),
                            ch.into(),
                            first.into(),
                            second.into(),
                        ]);
                    } else {
                        self.surface_dropped = self.surface_dropped.wrapping_add(1);
                    }
                } else if !self.input_releases[index] {
                    let mut overflowed = false;
                    self.decoder[index].message(channel, |event| {
                        if self.instrument.len() < EVENT_CAP {
                            self.instrument.push_back((source, ch, event));
                        } else {
                            overflowed = true;
                        }
                    });
                    if overflowed {
                        self.invalidate_input(source);
                    }
                }
                if (!claimed || self.learn_listening)
                    && self.controls.len() < EVENT_CAP
                    && let Some((kind, value)) = match status {
                        0x80 => Some((1, 0)),
                        0x90 => Some((1, second)),
                        0xb0 => Some((0, second)),
                        _ => None,
                    }
                {
                    self.controls
                        .push_back((source, [kind, ch.into(), first.into(), value.into()]));
                }
            }
            Message::SysEx(bytes) => {
                let claim = &self.claims[index];
                if self.sysex.len() < SYSEX_CAP
                    && (claim.whole
                        || !claim.keys.is_empty()
                        || self.identity[index].is_some_and(|until| until > Instant::now()))
                {
                    self.sysex.push_back((source, bytes));
                }
            }
        }
    }

    fn input_feed(&mut self, source: i32, bytes: &[u8]) -> bool {
        let Some(index) = self
            .ports
            .iter()
            .position(|port| port.source == source && !port.removed)
        else {
            return false;
        };
        for &byte in bytes {
            if let Some(message) = self.ports[index].parser.push(byte) {
                self.route(source, message);
            }
        }
        true
    }

    pub(super) fn push_message_for_test(
        &mut self,
        source: i32,
        message: ChannelMessage,
    ) -> (Option<String>, VecDeque<(i32, u8, Performance)>) {
        if !(0..SOURCES as i32).contains(&source) {
            return (None, VecDeque::new());
        }
        let uid = self
            .port_rows()
            .into_iter()
            .find(|row| row.source == source)
            .and_then(|row| row.uid.into_string().ok());
        if uid.as_ref().is_some_and(|uid| self.disabled.contains(uid)) {
            return (uid, VecDeque::new());
        }
        // Run the same claims, learn and MPE decoder without consuming any
        // other pending hardware or synthetic port messages.
        let pending = std::mem::take(&mut self.instrument);
        self.route(source, Message::Channel(message));
        (uid, std::mem::replace(&mut self.instrument, pending))
    }

    fn add_test_port(&mut self, name: &str, notify: bool) -> i32 {
        if name.is_empty() {
            return -1;
        }
        if let Some(port) = self
            .ports
            .iter_mut()
            .find(|port| port.name.as_bytes() == name.as_bytes())
        {
            if std::mem::replace(&mut port.removed, false) && notify {
                GENERATION.fetch_add(1, Relaxed);
            }
            return port.source;
        }
        let Some(source) = (0..SOURCES as i32).rev().find(|source| {
            !self.ports.iter().any(|port| port.source == *source)
                && !self.live_rows.iter().any(|port| port.source == *source)
        }) else {
            return -1;
        };
        let Ok(uid) = CString::new(format!("test:{name}")) else {
            return -1;
        };
        let Ok(name) = CString::new(name) else {
            return -1;
        };
        self.claims[source as usize] = Claims::default();
        self.ports.push(TestPort {
            source,
            name,
            uid,
            removed: false,
            parser: Default::default(),
            output: Arc::default(),
        });
        if notify {
            GENERATION.fetch_add(1, Relaxed);
        }
        source
    }

    fn remove_test_port(&mut self, name: &str) -> bool {
        let Some(port) = self
            .ports
            .iter_mut()
            .find(|port| port.name.as_bytes() == name.as_bytes() && !port.removed)
        else {
            return false;
        };
        port.removed = true;
        port.parser = Parser::default();
        self.decoder[port.source as usize] = Mpe::new(self.mpe, self.bend_range);
        self.identity[port.source as usize] = None;
        self.instrument
            .retain(|(origin, _, _)| *origin != port.source);
        GENERATION.fetch_add(1, Relaxed);
        true
    }

    fn port_rows(&self) -> Vec<PortRow> {
        self.live_rows
            .iter()
            .cloned()
            .chain(
                self.ports
                    .iter()
                    .filter(|port| !port.removed)
                    .map(|port| PortRow {
                        source: port.source,
                        uid: port.uid.clone(),
                        name: port.name.clone(),
                        output_uid: port.uid.clone(),
                    }),
            )
            .collect()
    }

    fn send(&mut self, uid: &str, bytes: &[u8], due: u64) -> Result<(), NotaResult> {
        let mut messages = Vec::new();
        output_messages(bytes, |message| messages.push(message)).ok_or(NotaResult::InvalidArg)?;
        if uid.starts_with("test:") {
            let port = self
                .ports
                .iter_mut()
                .find(|port| port.uid.as_bytes() == uid.as_bytes() && !port.removed)
                .ok_or(NotaResult::Unknown)?;
            if messages.iter().any(|message| identity_request(message)) {
                self.identity[port.source as usize] = Some(Instant::now() + Duration::from_secs(2));
            }
            port.output
                .lock()
                .map_err(|_| NotaResult::Unknown)?
                .send(due, bytes);
            return Ok(());
        }
        self.send_native(uid, &messages)
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    fn send_native(&mut self, uid: &str, messages: &[&[u8]]) -> Result<(), NotaResult> {
        let inventory = INVENTORY.lock().map_err(|_| NotaResult::Unknown)?;
        let mut hits = inventory
            .outputs
            .iter()
            .filter(|port| port.uid.as_bytes() == uid.as_bytes());
        let id = hits
            .next()
            .filter(|_| hits.next().is_none())
            .ok_or(NotaResult::Unknown)?
            .id;
        drop(inventory);
        if messages.iter().any(|message| identity_request(message)) {
            for port in &self.live_rows {
                if port.source >= 0 && port.output_uid.as_bytes() == uid.as_bytes() {
                    self.identity[port.source as usize] =
                        Some(Instant::now() + Duration::from_secs(2));
                }
            }
        }
        let output = match self.outputs.entry(id) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(ndms_io::MidiOutput::open(id).map_err(|_| NotaResult::Unknown)?)
            }
        };
        for &message in messages {
            if let Err(error) = send_wire(output, message) {
                self.outputs.remove(&id);
                return Err(error);
            }
        }
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    fn send_native(&mut self, _: &str, _: &[&[u8]]) -> Result<(), NotaResult> {
        Err(NotaResult::Unknown)
    }

    fn invalidate_input(&mut self, source: i32) {
        let index = source as usize;
        self.input_releases[index] = true;
        self.decoder[index] = Mpe::new(self.mpe, self.bend_range);
        self.instrument.retain(|(origin, _, _)| *origin != source);
        self.controls.retain(|(origin, _)| *origin != source);
        self.surface.retain(|event| event[0] != source);
        self.sysex.retain(|(origin, _)| *origin != source);
        self.identity[index] = None;
    }

    fn close(&mut self) {
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        self.live.clear();
        for port in std::mem::take(&mut self.live_rows) {
            if port.source >= 0 {
                self.invalidate_input(port.source);
            }
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    fn open(&mut self) -> Result<(), NotaResult> {
        let inventory = {
            let mut devices = INVENTORY.lock().map_err(|_| NotaResult::Unknown)?;
            devices.refresh()?;
            devices.clone()
        };
        let mut slots = (0..SOURCES as i32)
            .filter(|source| !self.ports.iter().any(|port| port.source == *source));
        let mut rows = Vec::new();
        let mut live = Vec::new();
        for port in inventory.inputs.iter().filter(|port| {
            port.uid
                .to_str()
                .is_ok_and(|uid| !self.disabled.contains(uid))
        }) {
            let source = source_for_index(slots.next().unwrap_or(-1));
            if source >= 0 {
                live.push(Input {
                    source,
                    device: driver::MidiInput::open(port.id).map_err(|_| NotaResult::Unknown)?,
                    parser: Parser::default(),
                });
            }
            let mut paired = inventory
                .outputs
                .iter()
                .filter(|output| output.name == port.name);
            let output_uid = paired
                .next()
                .filter(|_| paired.next().is_none())
                .map(|port| port.uid.clone())
                .unwrap_or_default();
            rows.push(PortRow {
                source,
                uid: port.uid.clone(),
                name: port.name.clone(),
                output_uid,
            });
        }
        for row in &rows {
            if row.source >= 0 {
                self.decoder[row.source as usize] = Mpe::new(self.mpe, self.bend_range);
                let claim = &mut self.claims[row.source as usize];
                if claim.native_uid.as_ref() != Some(&row.uid) {
                    *claim = Claims::default();
                }
            }
        }
        self.live_rows = rows;
        self.live = live;
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    fn open(&mut self) -> Result<(), NotaResult> {
        Ok(())
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    fn pump(&mut self) {
        use ndms_io::MidiInputPoll;

        let mut disconnected = [false; SOURCES];
        let packet_limit = EVENT_CAP / self.live.len().max(1);
        for index in 0..self.live.len() {
            let source = self.live[index].source;
            for _ in 0..packet_limit {
                match self.live[index].device.poll() {
                    MidiInputPoll::Event(event) => {
                        let (bytes, len) = wire_from_ump(event.words());
                        for byte in bytes.into_iter().take(len) {
                            if let Some(message) = self.live[index].parser.push(byte) {
                                self.route(source, message);
                            }
                        }
                    }
                    MidiInputPoll::Empty => break,
                    loss @ (MidiInputPoll::Overrun | MidiInputPoll::Disconnected) => {
                        self.live[index].parser = Parser::default();
                        disconnected[source as usize] = loss == MidiInputPoll::Disconnected;
                        self.invalidate_input(source);
                        break;
                    }
                }
            }
        }
        if disconnected.into_iter().any(|lost| lost) {
            self.live
                .retain(|input| !disconnected[input.source as usize]);
            self.live_rows
                .retain(|port| port.source < 0 || !disconnected[port.source as usize]);
            GENERATION.fetch_add(1, Relaxed);
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    fn pump(&mut self) {}
}

impl Engine {
    pub(crate) fn close_midi_inputs(&mut self) -> Result<(), NotaResult> {
        self.audio.midi.close();
        drain_input_releases(self)
    }

    pub(crate) fn open_midi_inputs(&mut self) -> Result<(), NotaResult> {
        self.audio.midi.open()
    }
}

pub(crate) fn poll_input(engine: &mut Engine) -> Result<(), NotaResult> {
    engine.audio.midi.pump();
    drain_input_releases(engine)?;
    // A controller can target every instrument, so cap fan-out per submission.
    let batch_limit =
        (ndms_engine::LIVE_MIDI_CAPACITY / (engine.track_count() as usize).max(1)).max(1);
    while let Some((source, _, _)) = engine.audio.midi.instrument.front().copied() {
        let midi = &mut engine.audio.midi;
        let uid = midi
            .live_rows
            .iter()
            .find(|port| port.source == source)
            .map(|port| port.uid.clone());
        let count = midi
            .instrument
            .iter()
            .take(batch_limit)
            .take_while(|(port, _, _)| *port == source)
            .count();
        let messages = midi.instrument.drain(..count).collect();
        if let Err(error) = super::input_midi::dispatch(
            engine,
            source,
            uid.as_ref().and_then(|uid| uid.to_str().ok()),
            messages,
        ) {
            engine.audio.midi.invalidate_input(source);
            return Err(error);
        }
    }
    Ok(())
}

fn drain_input_releases(engine: &mut Engine) -> Result<(), NotaResult> {
    for (source, release) in engine.audio.midi.input_releases.into_iter().enumerate() {
        if release {
            release_input(engine, source as i32)?;
            engine.audio.midi.input_releases[source] = false;
        }
    }
    Ok(())
}

fn identity_request(message: &[u8]) -> bool {
    matches!(message, [0xf0, 0x7e, _, 0x06, 0x01, 0xf7])
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn send_wire(output: &mut ndms_io::MidiOutput, message: &[u8]) -> Result<(), NotaResult> {
    let send = |output: &mut ndms_io::MidiOutput, words: &[u32]| {
        let event = ndms_io::MidiEvent::new(0, words).map_err(|_| NotaResult::InvalidArg)?;
        output.send(event).map_err(|_| NotaResult::Unknown)
    };
    if message[0] != 0xf0 {
        let ty = if message[0] < 0xf0 { 2 } else { 1 };
        let first = u32::from(message.get(1).copied().unwrap_or(0));
        let second = u32::from(message.get(2).copied().unwrap_or(0));
        return send(
            output,
            &[(ty << 28) | u32::from(message[0]) << 16 | first << 8 | second],
        );
    }
    let data = &message[1..message.len() - 1];
    let count = data.len().div_ceil(6).max(1);
    for index in 0..count {
        let start = index * 6;
        let chunk = &data[start..data.len().min(start + 6)];
        let status = match (index == 0, index + 1 == count) {
            (true, true) => 0,
            (true, false) => 1,
            (false, false) => 2,
            (false, true) => 3,
        };
        let mut bytes = [0; 8];
        bytes[0] = 0x30;
        bytes[1] = status << 4 | chunk.len() as u8;
        bytes[2..2 + chunk.len()].copy_from_slice(chunk);
        send(
            output,
            &[
                u32::from_be_bytes(bytes[..4].try_into().expect("first word")),
                u32::from_be_bytes(bytes[4..].try_into().expect("second word")),
            ],
        )?;
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn wire_from_ump(words: &[u32]) -> ([u8; 8], usize) {
    let mut bytes = [0; 8];
    let first = words[0].to_be_bytes();
    match first[0] >> 4 {
        1 | 2 => {
            bytes[..3].copy_from_slice(&first[1..]);
            (
                bytes,
                if matches!(bytes[0] & 0xf0, 0xc0 | 0xd0) {
                    2
                } else {
                    3
                },
            )
        }
        3 => {
            let status = first[1] >> 4;
            let count = usize::from(first[1] & 15).min(6);
            let start = usize::from(matches!(status, 0 | 1));
            bytes[start..start + 2].copy_from_slice(&first[2..]);
            bytes[start + 2..start + 6].copy_from_slice(&words[1].to_be_bytes());
            if start == 1 {
                bytes[0] = 0xf0;
            }
            let end = start + count;
            if matches!(status, 0 | 3) {
                bytes[end] = 0xf7;
            }
            (bytes, end + usize::from(matches!(status, 0 | 3)))
        }
        _ => (bytes, 0),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_refresh_devices() {
    guarded((), || {
        if let Ok(mut devices) = INVENTORY.lock()
            && devices.refresh().is_ok()
            && let Ok(mut inputs) = INPUT_LIST.lock()
        {
            inputs.clone_from(&devices.inputs);
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_input_device_count() -> i32 {
    INPUT_LIST.lock().map_or(0, |inputs| inputs.len() as i32)
}

fn input_field(index: i32, uid: bool) -> *const c_char {
    INPUT_LIST
        .lock()
        .ok()
        .and_then(|inputs| {
            let device = inputs.get(index as usize)?;
            Some(if uid {
                device.uid.as_ptr()
            } else {
                device.name.as_ptr()
            })
        })
        .unwrap_or(ptr::null())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_input_device_uid(index: i32) -> *const c_char {
    input_field(index, true)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_input_device_name(index: i32) -> *const c_char {
    input_field(index, false)
}

/// # Safety
/// A non-null UID must point to a NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_set_input_enabled(
    handle: *mut NotaEngine,
    uid: *const c_char,
    enabled: i32,
) -> NotaResult {
    change(handle, |engine| {
        let uid = unsafe { utf8(uid)? };
        if enabled != 0 {
            engine.audio.midi.disabled.remove(uid);
        } else {
            engine.audio.midi.disabled.insert(uid.to_owned());
            if let Some(source) = engine
                .audio
                .midi
                .ports
                .iter()
                .find(|port| port.uid.as_bytes() == uid.as_bytes() && !port.removed)
                .map(|port| port.source)
            {
                release_input(engine, source)?;
            }
        }
        Ok(())
    })
}

/// # Safety
/// A non-null UID must point to a NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_input_enabled(
    handle: *const NotaEngine,
    uid: *const c_char,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let Ok(uid) = (unsafe { utf8(uid) }) else {
            return 0;
        };
        i32::from(!engine.audio.midi.disabled.contains(uid))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_set_mpe(handle: *mut NotaEngine, on: i32, range: i32) -> NotaResult {
    change(handle, |engine| {
        if !(1..=96).contains(&range) {
            return Err(NotaResult::InvalidArg);
        }
        engine.audio.midi.mpe = on != 0;
        engine.audio.midi.bend_range = range as u8;
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_mpe_enabled(handle: *const NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| i32::from(engine.audio.midi.mpe))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_mpe_bend_range(handle: *const NotaEngine) -> i32 {
    access(handle, 48, 48, |engine| {
        i32::from(engine.audio.midi.bend_range)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_mpe_selftest() -> i32 {
    guarded(1, mpe::self_test)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_apply(handle: *mut NotaEngine) -> NotaResult {
    change(handle, |engine| {
        engine.close_midi_inputs()?;
        let midi = &mut engine.audio.midi;
        if let Some(directory) = crate::settings::data_directory() {
            midi.write_preferences(&directory)
                .map_err(|_| NotaResult::Unknown)?;
        }
        midi.reset_decoders();
        engine.open_midi_inputs()
    })
}

fn write_events<T, const WIDTH: usize>(
    queue: &mut VecDeque<T>,
    data: impl Fn(T) -> [i32; WIDTH],
    out: *mut i32,
    max: i32,
) -> i32 {
    if out.is_null()
        || !out.is_aligned()
        || max <= 0
        || max as usize > isize::MAX as usize / (WIDTH * 4)
    {
        return 0;
    }
    let count = (max as usize).min(queue.len());
    for (index, event) in queue.drain(..count).map(data).enumerate() {
        unsafe { ptr::copy_nonoverlapping(event.as_ptr(), out.add(index * WIDTH), WIDTH) };
    }
    count as i32
}

/// # Safety
/// When non-null, the output must be writable for `max * 4` integers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_poll_control_events(
    handle: *mut NotaEngine,
    out: *mut i32,
    max: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let midi = &mut engine.audio.midi;
        midi.pump();
        write_events(&mut midi.controls, |(_, event)| event, out, max)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_ports_generation() -> u32 {
    guarded((), || {
        if let Ok(mut inventory) = INVENTORY.lock()
            && inventory
                .last_scan
                .is_none_or(|time| time.elapsed() >= Duration::from_secs(1))
        {
            let _ = inventory.refresh();
        }
    });
    GENERATION.load(Relaxed)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_port_count(handle: *mut NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        let midi = &mut engine.audio.midi;
        midi.port_cache = midi.port_rows();
        midi.port_cache.len() as i32
    })
}

fn port_field<T: Copy>(
    handle: *const NotaEngine,
    index: i32,
    default: T,
    field: impl FnOnce(&PortRow) -> T,
) -> T {
    access(handle, default, default, |engine| {
        let midi = &mut engine.audio.midi;
        if midi.port_cache.is_empty() {
            midi.port_cache = midi.port_rows();
        }
        midi.port_cache.get(index as usize).map_or(default, field)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_port_source(handle: *const NotaEngine, index: i32) -> i32 {
    port_field(handle, index, -1, |row| row.source)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_port_uid(handle: *const NotaEngine, index: i32) -> *const c_char {
    port_field(handle, index, ptr::null(), |row| row.uid.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_port_name(handle: *const NotaEngine, index: i32) -> *const c_char {
    port_field(handle, index, ptr::null(), |row| row.name.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_port_output_uid(
    handle: *const NotaEngine,
    index: i32,
) -> *const c_char {
    port_field(handle, index, ptr::null(), |row| row.output_uid.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_port_over_limit(handle: *const NotaEngine, index: i32) -> i32 {
    port_field(handle, index, 0, |row| i32::from(row.source < 0))
}

fn source_for_index(index: i32) -> i32 {
    if (0..SOURCES as i32).contains(&index) {
        index
    } else {
        -1
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_midi_index_selftest(simulated_ports: i32) -> i32 {
    if simulated_ports < 0 {
        return 1;
    }
    let mut seen = 0u32;
    let first = simulated_ports.min(SOURCES as i32 + 1);
    for index in (0..first).chain((simulated_ports - 1).max(first)..simulated_ports) {
        let source = source_for_index(index);
        if index < SOURCES as i32 {
            if source != index {
                return 2;
            }
            if seen & (1 << source) != 0 {
                return 3;
            }
            seen |= 1 << source;
        } else if source != -1 {
            return 4;
        }
    }
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_output_count(handle: *mut NotaEngine) -> i32 {
    access(handle, 0, 0, |engine| {
        let midi = &mut engine.audio.midi;
        let Ok(inventory) = INVENTORY.lock() else {
            return 0;
        };
        midi.output_cache = inventory
            .outputs
            .iter()
            .map(|port| (port.uid.clone(), port.name.clone()))
            .chain(
                midi.ports
                    .iter()
                    .filter(|port| !port.removed)
                    .map(|port| (port.uid.clone(), port.name.clone())),
            )
            .collect();
        midi.output_cache.len() as i32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_output_uid(handle: *const NotaEngine, index: i32) -> *const c_char {
    access(handle, ptr::null(), ptr::null(), |engine| {
        engine
            .audio
            .midi
            .output_cache
            .get(index as usize)
            .map_or(ptr::null(), |row| row.0.as_ptr())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_output_name(handle: *const NotaEngine, index: i32) -> *const c_char {
    access(handle, ptr::null(), ptr::null(), |engine| {
        engine
            .audio
            .midi
            .output_cache
            .get(index as usize)
            .map_or(ptr::null(), |row| row.1.as_ptr())
    })
}

/// # Safety
/// A non-zero claim count requires an aligned array of `count` readable records.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_set_claims(
    handle: *mut NotaEngine,
    claims: *const NotaMidiClaim,
    count: i32,
) -> NotaResult {
    change(handle, |engine| {
        if count < 0
            || count as usize > SOURCES * 4 * 16 * 128
            || count > 0 && (claims.is_null() || !claims.is_aligned())
        {
            return Err(NotaResult::InvalidArg);
        }
        let claims = if count == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(claims, count as usize) }
        };
        engine.audio.midi.set_claims(claims)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_set_learn_listening(handle: *mut NotaEngine, on: i32) {
    access(handle, (), (), |engine| {
        engine.audio.midi.learn_listening = on != 0
    });
}

/// # Safety
/// When non-null, the output must be writable for `max * 5` integers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_poll_surface_events(
    handle: *mut NotaEngine,
    out: *mut i32,
    max: i32,
) -> i32 {
    access(handle, 0, 0, |engine| {
        let midi = &mut engine.audio.midi;
        midi.pump();
        write_events(&mut midi.surface, |event| event, out, max)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_surface_dropped(handle: *const NotaEngine) -> u32 {
    access(handle, 0, 0, |engine| engine.audio.midi.surface_dropped)
}

/// # Safety
/// A non-null source is an aligned writable integer. A non-null output is writable for
/// `cap` bytes when `cap` is positive. The two outputs must be disjoint.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_poll_sysex(
    handle: *mut NotaEngine,
    source: *mut i32,
    out: *mut u8,
    cap: i32,
) -> i32 {
    if !source.is_aligned() {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let midi = &mut engine.audio.midi;
        midi.pump();
        let Some((origin, bytes)) = midi.sysex.pop_front() else {
            return 0;
        };
        if !source.is_null() {
            unsafe { source.write(origin) };
        }
        let len = bytes.len() as i32;
        if cap < len || out.is_null() {
            return -len;
        }
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len()) };
        len
    })
}

unsafe fn wire<'a>(bytes: *const u8, len: i32) -> Result<&'a [u8], NotaResult> {
    if bytes.is_null() || len <= 0 || len as usize > WIRE_CAP {
        return Err(NotaResult::InvalidArg);
    }
    Ok(unsafe { std::slice::from_raw_parts(bytes, len as usize) })
}

/// # Safety
/// The UID is a NUL-terminated UTF-8 string. The byte pointer is readable for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_send(
    handle: *mut NotaEngine,
    uid: *const c_char,
    bytes: *const u8,
    len: i32,
) -> NotaResult {
    change(handle, |engine| {
        let uid = unsafe { utf8(uid)? };
        let bytes = unsafe { wire(bytes, len)? };
        let outputs = &mut engine.runtime.external_midi.synthetic;
        outputs.pump();
        engine.audio.midi.send(uid, bytes, outputs.now())
    })
}

/// # Safety
/// A non-null name must point to a NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_test_port_add(
    handle: *mut NotaEngine,
    name: *const c_char,
) -> i32 {
    access(handle, -1, -1, |engine| {
        let Ok(name) = (unsafe { utf8(name) }) else {
            return -1;
        };
        let midi = &mut engine.audio.midi;
        let source = midi.add_test_port(name, true);
        if let Some(port) = midi.ports.iter().find(|port| port.source == source)
            && let Ok(uid) = port.uid.to_str()
        {
            engine
                .runtime
                .external_midi
                .synthetic
                .add(uid, Arc::clone(&port.output));
        }
        source
    })
}

/// # Safety
/// A non-null byte pointer is readable for `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_test_inject(
    handle: *mut NotaEngine,
    source: i32,
    bytes: *const u8,
    len: i32,
) -> NotaResult {
    change(handle, |engine| {
        let bytes = unsafe { wire(bytes, len)? };
        let midi = &mut engine.audio.midi;
        let uid = midi
            .ports
            .iter()
            .find(|port| port.source == source && !port.removed)
            .ok_or(NotaResult::InvalidArg)?
            .uid
            .clone();
        if midi.disabled.contains(uid.to_str().unwrap_or_default()) {
            return Ok(());
        }
        let pending = std::mem::take(&mut midi.instrument);
        let fed = midi.input_feed(source, bytes);
        let messages = std::mem::replace(&mut midi.instrument, pending);
        if !fed {
            return Err(NotaResult::InvalidArg);
        }
        super::input_midi::dispatch(engine, source, uid.to_str().ok(), messages)
    })
}

/// # Safety
/// A non-null output must be writable for `cap` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_test_take_sent(
    handle: *mut NotaEngine,
    source: i32,
    out: *mut u8,
    cap: i32,
) -> i32 {
    if out.is_null() || cap <= 0 {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Some(port) = engine
            .audio
            .midi
            .ports
            .iter_mut()
            .find(|port| port.source == source)
        else {
            return 0;
        };
        engine.runtime.external_midi.synthetic.pump();
        let Ok(mut output) = port.output.lock() else {
            return 0;
        };
        let count = (cap as usize).min(output.sent.len());
        for (index, byte) in output.sent.drain(..count).enumerate() {
            unsafe { out.add(index).write(byte) };
        }
        count as i32
    })
}

fn release_input(engine: &mut crate::state::Engine, source: i32) -> Result<(), NotaResult> {
    for index in 0..engine.track_count() as usize {
        if let Some(track) = engine.track_info(index).filter(|info| info.r#type == 1) {
            crate::live_midi::release_filtered_input(engine, track.id, Some(source))?;
        }
    }
    Ok(())
}

/// # Safety
/// A non-null name must point to a NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_test_port_remove(
    handle: *mut NotaEngine,
    name: *const c_char,
) -> NotaResult {
    change(handle, |engine| {
        let name = unsafe { utf8(name)? };
        let source = engine
            .audio
            .midi
            .ports
            .iter()
            .find(|port| port.name.as_bytes() == name.as_bytes() && !port.removed)
            .map(|port| port.source)
            .ok_or(NotaResult::InvalidArg)?;
        release_input(engine, source)?;
        if !engine.audio.midi.remove_test_port(name) {
            return Err(NotaResult::InvalidArg);
        }
        engine
            .runtime
            .external_midi
            .synthetic
            .remove(&format!("test:{name}"));
        Ok(())
    })
}

/// # Safety
/// A non-null name must point to a NUL-terminated UTF-8 string.
/// Each output must be valid and disjoint for its declared byte or message capacity.
/// The optional timestamp output and required length output must be aligned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_midi_test_output_read(
    handle: *mut NotaEngine,
    name: *const c_char,
    bytes: *mut u8,
    capacity: i32,
    due: *mut u64,
    lengths: *mut i32,
    max_messages: i32,
) -> i32 {
    if capacity <= 0
        || max_messages <= 0
        || bytes.is_null()
        || lengths.is_null()
        || !due.is_aligned()
        || !lengths.is_aligned()
        || max_messages as usize > isize::MAX as usize / 8
    {
        return 0;
    }
    access(handle, 0, 0, |engine| {
        let Ok(name) = (unsafe { utf8(name) }) else {
            return 0;
        };
        let Some(port) = engine
            .audio
            .midi
            .ports
            .iter_mut()
            .find(|port| port.name.as_bytes() == name.as_bytes())
        else {
            return 0;
        };
        engine.runtime.external_midi.synthetic.pump();
        let Ok(mut output) = port.output.lock() else {
            return 0;
        };
        let mut used = 0;
        let mut copied = 0;
        while copied < max_messages as usize {
            let Some((timestamp, message)) = output.messages.front() else {
                break;
            };
            if used + message.len() > capacity as usize {
                break;
            }
            unsafe {
                ptr::copy_nonoverlapping(message.as_ptr(), bytes.add(used), message.len());
                lengths.add(copied).write(message.len() as i32);
                if !due.is_null() {
                    due.add(copied).write(*timestamp);
                }
            }
            let len = message.len();
            used += len;
            output.bytes -= len;
            copied += 1;
            output.messages.pop_front();
        }
        copied as i32
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_midi_surface_selftest() -> i32 {
    guarded(1, || {
        let mut midi = MidiState::default();
        let source = midi.add_test_port("synthetic", false);
        midi.decoder[source as usize] = Mpe::new(false, midi.bend_range);
        let cc = NotaMidiClaim {
            source,
            whole_port: 0,
            status: 0xb0,
            channel: 2,
            data1: 20,
        };
        if midi.set_claims(&[cc]).is_err() || !midi.input_feed(source, &[0xb2, 20, 30, 21, 40]) {
            return 1;
        }
        if midi.surface.pop_front() != Some([source, 0xb0, 2, 20, 30])
            || midi.controls.pop_front() != Some((source, [0, 2, 21, 40]))
            || !matches!(
                midi.instrument.pop_front(),
                Some((_, 2, Performance::Controller { controller: 21, .. }))
            )
        {
            return 2;
        }
        midi.learn_listening = true;
        let whole = NotaMidiClaim {
            whole_port: 1,
            ..cc
        };
        if midi.set_claims(&[whole]).is_err()
            || midi
                .set_claims(&[NotaMidiClaim { source: 20, ..cc }])
                .is_ok()
            || !midi.input_feed(source, &[0x93, 60, 0])
            || midi.surface.pop_front() != Some([source, 0x80, 3, 60, 0])
            || midi.controls.pop_front() != Some((source, [1, 3, 60, 0]))
        {
            return 3;
        }
        midi.input_feed(source, &[0xf0, 1, 0xf8]);
        midi.input_feed(source, &[2, 0xf7]);
        if midi.sysex.pop_front() != Some((source, vec![0xf0, 1, 2, 0xf7])) {
            return 4;
        }
        let mut too_long = vec![1; 512];
        too_long.insert(0, 0xf0);
        too_long.push(0xf7);
        midi.input_feed(source, &too_long);
        if !midi.sysex.is_empty() || midi.set_claims(&[]).is_err() {
            return 5;
        }
        midi.input_feed(source, &[0xf0, 1, 0xf7]);
        if !midi.sysex.is_empty() {
            return 6;
        }
        let request = [0xf0, 0x7e, 0x7f, 0x06, 0x01, 0xf7];
        if midi.send("test:synthetic", &request, 0).is_err()
            || !midi.input_feed(source, &[0xf0, 0x7e, 0xf7])
            || midi.sysex.pop_front() != Some((source, vec![0xf0, 0x7e, 0xf7]))
            || midi.ports[0]
                .output
                .lock()
                .unwrap()
                .sent
                .iter()
                .copied()
                .ne(request)
        {
            return 7;
        }
        0
    })
}

#[test]
fn midi_mpe_decoder_and_surface_selftests() {
    assert_eq!(nota_mpe_selftest(), 0);
    assert_eq!(nota_midi_surface_selftest(), 0);
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
#[test]
fn midi_native_poll_routes_performance_and_releases_only_the_lost_port() {
    use crate::{nota_engine_create, nota_engine_destroy, nota_engine_poll};
    use serde_json::json;

    let handle = nota_engine_create();
    let tracks = access(handle, None, None, |engine| {
        let mut tracks = [0; 2];
        for (index, (uid, name)) in [(c"mpe-1", c"First"), (c"mpe-2", c"Second")]
            .into_iter()
            .enumerate()
        {
            engine.audio.midi.live_rows.push(PortRow {
                source: index as i32,
                uid: uid.to_owned(),
                name: name.to_owned(),
                output_uid: CString::default(),
            });
            tracks[index] = engine
                .add_track_row(json!({
                    "type": 1, "armed": true, "instrument": {"kind": 0},
                    "midiInputUid": uid.to_str().unwrap(),
                }))
                .unwrap();
        }
        Some(tracks)
    })
    .unwrap();
    let feed = |port, packet| {
        access(handle, (), (), |engine| {
            let mut parser = Parser::default();
            let (bytes, len) = wire_from_ump(&[packet]);
            for byte in bytes.into_iter().take(len) {
                if let Some(message) = parser.push(byte) {
                    engine.audio.midi.route(port, message);
                }
            }
        });
    };
    let held = || {
        access(handle, [false; 2], [false; 2], |engine| {
            [
                engine.live_midi.holds_key((tracks[0], 1, 60, -3)),
                engine.live_midi.holds_key((tracks[1], 1, 62, -19)),
            ]
        })
    };

    assert_eq!(nota_midi_mpe_enabled(handle), 1);
    assert_eq!(nota_midi_mpe_bend_range(handle), 48);
    feed(0, 0x2091_3c7f);
    feed(1, 0x2091_3e7f);
    assert_eq!(held(), [false, false]);
    assert_eq!(nota_engine_poll(handle), NotaResult::Ok);
    assert_eq!(held(), [true, true]);

    let sounding = access(handle, None, None, |engine| {
        engine.render(&mut [[0.0; 2]; 256], None, None).unwrap();
        let instruments = engine.instrument_readback()?;
        Some([
            instruments.sounding_notes(0)?[0],
            instruments.sounding_notes(1)?[0],
        ])
    })
    .unwrap();
    assert_eq!(sounding, [1 << 60, 1 << 62]);

    // Exhaust the performance queue for port 0 without allowing a lost off to hang its note.
    for _ in 0..=EVENT_CAP {
        feed(0, 0x20e1_7f7f);
    }
    assert_eq!(nota_engine_poll(handle), NotaResult::Ok);
    assert_eq!(held(), [false, true]);
    assert_eq!(nota_engine_poll(handle), NotaResult::Ok);
    assert_eq!(held(), [false, true]);

    feed(0, 0x2091_3c7f);
    feed(1, 0x2081_3e00);
    assert_eq!(nota_engine_poll(handle), NotaResult::Ok);
    assert_eq!(held(), [true, false]);
    nota_engine_destroy(handle);
}
