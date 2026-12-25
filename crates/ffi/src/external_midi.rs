// SPDX-License-Identifier: AGPL-3.0-only
// Wire conventions follow Nota ExternalMidi at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering::*},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crossbeam_queue::ArrayQueue;
use ndms_engine::{ExternalMidiOutput, Renderer};
use ndms_midi::{MidiEvent, MidiEventKind, PedalRoutes};
use serde_json::Value;

const CAPACITY: usize = 4096;
const MAX_ROUTES: usize = 32;
const IDLE: Duration = Duration::from_millis(1);
const RETRY: Duration = Duration::from_secs(1);

#[derive(Clone, Copy)]
struct TimedMessage {
    payload: Payload,
    due: Instant,
    epoch: u64,
}

#[derive(Clone, Copy)]
enum Payload {
    Wire(u32),
    Flush,
}

struct Route {
    uid: String,
    name: String,
    role: String,
    channel: u8,
    queue: ArrayQueue<TimedMessage>,
    epoch: AtomicU64,
    dropped: AtomicU32,
    emergency_release: AtomicBool,
    status: AtomicI32,
}

impl Route {
    fn new(uid: &str, name: &str, role: &str, channel: u8) -> Self {
        Self {
            uid: uid.into(),
            name: name.into(),
            role: role.into(),
            channel,
            queue: ArrayQueue::new(CAPACITY),
            epoch: AtomicU64::new(0),
            dropped: AtomicU32::new(0),
            emergency_release: AtomicBool::new(false),
            status: AtomicI32::new(2),
        }
    }

    fn matches_settings(&self, settings: &Value) -> bool {
        settings["outputUid"].as_str() == Some(self.uid.as_str())
            && settings["outputName"].as_str().unwrap_or("") == self.name
            && settings["roleId"].as_str().unwrap_or("") == self.role
            && settings["channel"].as_u64().unwrap_or(1) == u64::from(self.channel) + 1
    }

    fn submit(&self, events: &[MidiEvent], sample_rate: u32, pedals: &mut [PedalRoutes; 2]) {
        if events.is_empty() || sample_rate == 0 || self.status.load(Relaxed) != 1 {
            return;
        }
        let start = Instant::now();
        for event in events {
            let pedal = match event.kind {
                MidiEventKind::ControlChange {
                    controller: controller @ (64 | 66),
                    value,
                } => Some((controller, value, false)),
                MidiEventKind::AddressedPedal {
                    controller: controller @ (64 | 66),
                    value,
                } => Some((controller, value, true)),
                _ => None,
            };
            if let Some((controller, value, addressed)) = pedal
                && !pedals[usize::from(controller == 66)]
                    .apply(event.channel, addressed, value >= 64)
                    .0
            {
                continue;
            }
            let payload = if event.kind == MidiEventKind::AllNotesOff {
                pedals.fill(PedalRoutes::default());
                Payload::Flush
            } else if let Some(word) = wire_word(self.channel, event.kind) {
                Payload::Wire(word)
            } else {
                continue;
            };
            let release = matches!(payload, Payload::Flush)
                || matches!(payload, Payload::Wire(word) if is_release(word));
            if self.emergency_release.load(Acquire) && !release {
                self.dropped.fetch_add(1, Relaxed);
                continue;
            }
            let epoch = self.epoch.load(Acquire);
            let due = start
                + Duration::from_nanos(
                    u64::from(event.frame_offset) * 1_000_000_000 / u64::from(sample_rate),
                );
            if self
                .queue
                .push(TimedMessage {
                    payload,
                    due,
                    epoch,
                })
                .is_err()
            {
                self.dropped.fetch_add(1, Relaxed);
                if release {
                    self.emergency_release.store(true, Release);
                }
            }
        }
    }

    fn flush(&self) {
        self.epoch.fetch_add(1, Release);
        self.emergency_release.store(false, Release);
    }
}

struct Producer {
    route: Arc<Route>,
    pedals: [PedalRoutes; 2],
    last_epoch: u64,
}

impl ExternalMidiOutput for Producer {
    fn submit(&mut self, events: &[MidiEvent], rate: u32) {
        let epoch = self.route.epoch.load(Acquire);
        if epoch != self.last_epoch {
            self.pedals.fill(PedalRoutes::default());
            self.last_epoch = epoch;
        }
        self.route.submit(events, rate, &mut self.pedals);
    }

    fn flush(&mut self) {
        self.pedals.fill(PedalRoutes::default());
        self.route.flush();
    }
}

fn wire_word(channel: u8, kind: MidiEventKind) -> Option<u32> {
    let (status, first, second) = match kind {
        MidiEventKind::ArticulationAction(action) => return wire_word(channel, action.as_midi()),
        MidiEventKind::NoteOn {
            pitch, velocity, ..
        } => (0x90, pitch, velocity),
        MidiEventKind::NoteOff {
            pitch, velocity, ..
        } => (0x80, pitch, velocity),
        MidiEventKind::ControlChange { controller, value }
        | MidiEventKind::AddressedPedal { controller, value } => (0xb0, controller, value),
        MidiEventKind::PolyPressure { pitch, value } => (0xa0, pitch, value),
        MidiEventKind::ChannelPressure { value } => (0xd0, value, 0),
        MidiEventKind::PitchBend { value } => (0xe0, value as u8 & 127, (value >> 7) as u8 & 127),
        MidiEventKind::ProgramChange { program } => (0xc0, program, 0),
        MidiEventKind::Articulation { .. }
        | MidiEventKind::Expression { .. }
        | MidiEventKind::AllNotesOff => return None,
    };
    Some(word(status | (channel & 15), first, second))
}

fn word(status: u8, first: u8, second: u8) -> u32 {
    0x2000_0000 | u32::from(status) << 16 | u32::from(first & 127) << 8 | u32::from(second & 127)
}

fn is_release(word: u32) -> bool {
    let [_, status, first, second] = word.to_be_bytes();
    match status & 0xf0 {
        0x80 => true,
        0x90 => second == 0,
        0xb0 => (matches!(first, 64 | 66 | 67) && second < 64) || matches!(first, 120 | 123),
        _ => false,
    }
}

struct Binding {
    route: Arc<Route>,
    audible: bool,
}

pub(crate) struct Prepared(BTreeMap<i32, Binding>);

#[derive(Default)]
pub(crate) struct Routes {
    bindings: BTreeMap<i32, Binding>,
    worker: Option<Worker>,
}

impl Routes {
    pub(crate) fn prepare(
        &self,
        manifest: &Value,
        ids: &[i32],
        renderer: &mut Renderer,
    ) -> Prepared {
        let mut bindings = BTreeMap::new();
        let Some(tracks) = manifest["tracks"].as_array() else {
            return Prepared(bindings);
        };
        for (index, (&id, track)) in ids.iter().zip(tracks).enumerate() {
            let instrument = &track["instrument"];
            let settings = &instrument["externalMidi"];
            let Some(uid) = settings["outputUid"].as_str().filter(|uid| !uid.is_empty()) else {
                continue;
            };
            let channel = settings["channel"].as_u64().unwrap_or(1);
            if instrument["kind"].as_i64() != Some(19) || !(1..=16).contains(&channel) {
                continue;
            }
            if bindings.len() == MAX_ROUTES {
                break;
            }
            let channel = channel as u8 - 1;
            let route = self
                .bindings
                .get(&id)
                .filter(|binding| binding.route.matches_settings(settings))
                .map_or_else(
                    || {
                        Arc::new(Route::new(
                            uid,
                            settings["outputName"].as_str().unwrap_or(""),
                            settings["roleId"].as_str().unwrap_or(""),
                            channel,
                        ))
                    },
                    |binding| Arc::clone(&binding.route),
                );
            let audible = !instrument["bypassed"].as_bool().unwrap_or(false)
                && renderer.connect_external_midi(
                    index,
                    Box::new(Producer {
                        route: route.clone(),
                        pedals: Default::default(),
                        last_epoch: route.epoch.load(Acquire),
                    }),
                );
            bindings.insert(id, Binding { route, audible });
        }
        Prepared(bindings)
    }

    pub(crate) fn commit(&mut self, prepared: Prepared) {
        let next = prepared.0;
        for (&id, old) in &self.bindings {
            if old.audible
                && next
                    .get(&id)
                    .is_some_and(|new| Arc::ptr_eq(&old.route, &new.route) && !new.audible)
            {
                old.route.flush();
            }
        }
        if next.is_empty() {
            self.worker = None;
        } else {
            if self.worker.is_none() {
                self.worker = Worker::start();
            }
            if let Some(worker) = &self.worker {
                worker.publish(
                    next.values()
                        .map(|binding| Arc::clone(&binding.route))
                        .collect(),
                );
            }
        }
        self.bindings = next;
    }

    pub(crate) fn flush(&self) {
        for binding in self.bindings.values() {
            binding.route.flush();
        }
    }

    pub(crate) fn stop(&mut self) {
        self.flush();
        self.worker = None;
    }

    pub(crate) fn clear(&mut self) {
        self.stop();
        self.bindings.clear();
    }

    pub(crate) fn status(&self, track: i32, settings: &Value) -> Option<i32> {
        let route = &self.bindings.get(&track)?.route;
        route
            .matches_settings(settings)
            .then(|| route.status.load(Relaxed))
    }

    pub(crate) fn dropped(&self, track: i32, settings: &Value) -> u32 {
        self.bindings
            .get(&track)
            .filter(|binding| binding.route.matches_settings(settings))
            .map_or(0, |binding| binding.route.dropped.load(Relaxed))
    }
}

struct Worker {
    routes: Arc<Mutex<Arc<[Arc<Route>]>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    fn start() -> Option<Self> {
        let routes = Arc::new(Mutex::new(Arc::from([])));
        let stop = Arc::new(AtomicBool::new(false));
        let sources = Arc::clone(&routes);
        let running = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("ndms-midi-output".into())
            .spawn(move || dispatch(&sources, &running))
            .ok()?;
        Some(Self {
            routes,
            stop,
            thread: Some(thread),
        })
    }

    fn publish(&self, sources: Vec<Arc<Route>>) {
        if let Ok(mut routes) = self.routes.lock() {
            *routes = sources.into();
        }
        if let Some(thread) = &self.thread {
            thread.thread().unpark();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Release);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
type Port = ndms_io::MidiOutput;
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
struct Port;

struct Endpoint {
    route: Arc<Route>,
    port: Option<Port>,
    retry_at: Instant,
    epoch: u64,
    pending: Option<TimedMessage>,
    held: [u16; 128],
    pedals: u8,
    disconnected_with_notes: bool,
}

impl Endpoint {
    fn new(route: Arc<Route>) -> Self {
        let epoch = route.epoch.load(Acquire);
        Self {
            route,
            port: None,
            retry_at: Instant::now(),
            epoch,
            pending: None,
            held: [0; 128],
            pedals: 0,
            disconnected_with_notes: false,
        }
    }

    fn step(&mut self, now: Instant) {
        let epoch = self.route.epoch.load(Acquire);
        if epoch != self.epoch {
            self.release();
            self.epoch = epoch;
            self.pending = None;
        }
        if self.port.is_none() && now >= self.retry_at {
            self.retry_at = now + RETRY;
            self.port = open(&self.route.uid);
            self.route
                .status
                .store(if self.port.is_some() { 1 } else { 2 }, Relaxed);
        }
        for _ in 0..256 {
            let Some(message) = self.pending.take().or_else(|| self.route.queue.pop()) else {
                break;
            };
            if message.epoch != self.epoch {
                continue;
            }
            let Some(port) = &mut self.port else { continue };
            if message.due > now {
                self.pending = Some(message);
                break;
            }
            match message.payload {
                Payload::Flush => self.release(),
                Payload::Wire(word) => {
                    if !send(port, word) {
                        self.route.status.store(2, Relaxed);
                        self.port = None;
                        self.retry_at = now + RETRY;
                        self.disconnected_with_notes = true;
                        break;
                    }
                    self.track_delivery(word);
                }
            }
        }
        if self.pending.is_none()
            && self.route.queue.is_empty()
            && self.route.emergency_release.swap(false, AcqRel)
        {
            self.release();
        }
    }

    fn track_delivery(&mut self, word: u32) {
        let [_, status, first, second] = word.to_be_bytes();
        let pitch = usize::from(first);
        match status & 0xf0 {
            0x90 if second > 0 => self.held[pitch] = self.held[pitch].saturating_add(1),
            0x80 | 0x90 => self.held[pitch] = self.held[pitch].saturating_sub(1),
            0xb0 if matches!(first, 120 | 123) => self.held.fill(0),
            0xb0 => {
                for (mask, controller) in [(1, 64), (2, 66), (4, 67)] {
                    if first == controller {
                        if second >= 64 {
                            self.pedals |= mask;
                        } else {
                            self.pedals &= !mask;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn release(&mut self) {
        let Some(port) = &mut self.port else { return };
        for (mask, controller) in [(1, 64), (2, 66), (4, 67)] {
            if self.pedals & mask != 0 {
                let _ = send(port, word(0xb0 | self.route.channel, controller, 0));
            }
        }
        for (pitch, count) in self.held.iter().enumerate() {
            if *count != 0 {
                let _ = send(port, word(0x80 | self.route.channel, pitch as u8, 0));
            }
        }
        self.held.fill(0);
        self.pedals = 0;
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.release();
        self.route.status.store(2, Relaxed);
    }
}

fn dispatch(routes: &Mutex<Arc<[Arc<Route>]>>, stop: &AtomicBool) {
    let mut endpoints = Vec::<Endpoint>::new();
    while !stop.load(Acquire) {
        if let Ok(routes) = routes.lock().map(|routes| routes.clone()) {
            endpoints.retain(|endpoint| {
                routes
                    .iter()
                    .any(|route| Arc::ptr_eq(route, &endpoint.route))
            });
            for route in routes.iter() {
                if !endpoints
                    .iter()
                    .any(|endpoint| Arc::ptr_eq(route, &endpoint.route))
                {
                    endpoints.push(Endpoint::new(Arc::clone(route)));
                }
            }
        }
        let now = Instant::now();
        for endpoint in &mut endpoints {
            endpoint.step(now);
        }
        thread::park_timeout(IDLE);
    }
}

#[cfg(target_os = "macos")]
fn open(uid: &str) -> Option<Port> {
    Port::open(uid.parse().ok()?).ok()
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn open(uid: &str) -> Option<Port> {
    let inventory = ndms_io::inventory().ok()?;
    let mut matches = inventory.outputs.iter().filter(|port| port.name == uid);
    let port = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Port::open(port.id).ok()
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn open(_: &str) -> Option<Port> {
    None
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn send(port: &mut Port, word: u32) -> bool {
    ndms_io::MidiEvent::new(0, &[word]).is_ok_and(|event| port.send(event).is_ok())
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn send(_: &mut Port, _: u32) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NotaEngine, access, nota_engine_create, nota_engine_destroy};
    use ndms_engine::LiveMidiEvent;
    use serde_json::json;

    unsafe extern "C" {
        fn nota_external_midi_dropped(handle: *const NotaEngine, track: i32) -> u32;
    }

    fn note(kind: MidiEventKind) -> MidiEvent {
        MidiEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 0,
            kind,
        }
    }

    #[test]
    fn external_midi_abi_reports_full_renderer_ring_without_a_device() {
        let engine = nota_engine_create();
        let track = access(engine, 0, 0, |engine| {
            let track = engine
                .add_track_row(json!({
                    "type": 1, "name":"fixture",
                    "instrument":{"kind":19,"externalMidi":{"outputUid":"fixture","channel":3}},
                    "midiClips":[]
                }))
                .unwrap();
            let document = engine.document().clone();
            let mut renderer = Renderer::prepare(&document, 48_000).unwrap();
            let prepared =
                engine
                    .runtime
                    .external_midi
                    .prepare(document.manifest(), &[track], &mut renderer);
            let route = Arc::clone(&prepared.0[&track].route);
            route.status.store(1, Relaxed);
            // Keep the real queue undrained to reproduce independent MIDI consumer backpressure.
            engine.runtime.external_midi.bindings = prepared.0;
            let key = note(MidiEventKind::NoteOn {
                note_id: 1,
                pitch: 60,
                velocity: 91,
            });
            renderer
                .queue_live_midi(&[LiveMidiEvent::new(key)])
                .unwrap();
            renderer.process(&mut [[0.0; 2]; 128]);
            let first = route
                .queue
                .pop()
                .expect("the renderer emitted external MIDI");
            assert!(matches!(first.payload, Payload::Wire(0x2092_3c5b)));
            route.submit(&[key; CAPACITY], 48_000, &mut Default::default());
            assert_eq!(route.queue.len(), CAPACITY);
            route.submit(&[key; 5], 48_000, &mut Default::default());
            track
        });
        assert!(track > 0);
        assert_eq!(unsafe { nota_external_midi_dropped(engine, track) }, 5);
        assert_eq!(unsafe { nota_external_midi_dropped(engine, track + 1) }, 0);
        nota_engine_destroy(engine);
    }

    #[test]
    fn dropped_release_closes_the_gate_until_queued_notes_can_be_released() {
        let route = Route::new("synthetic", "", "", 3);
        route.status.store(1, Relaxed);
        let on = note(MidiEventKind::NoteOn {
            note_id: 1,
            pitch: 61,
            velocity: 90,
        });
        let off = note(MidiEventKind::NoteOff {
            note_id: 1,
            pitch: 61,
            velocity: 0,
        });
        route.submit(&[on; CAPACITY], 48_000, &mut Default::default());
        route.submit(&[off], 48_000, &mut Default::default());
        assert_eq!(route.dropped.load(Relaxed), 1);
        assert!(route.emergency_release.load(Acquire));
        route.submit(&[on], 48_000, &mut Default::default());
        assert_eq!(route.dropped.load(Relaxed), 2);
        assert_eq!(route.queue.pop().unwrap().epoch, 0);
    }
}

#[cfg(test)]
#[test]
fn external_producer_only_releases_shared_physical_pedal_after_both_sources() {
    let route = Arc::new(Route::new("fixture", "fixture", "", 0));
    route.status.store(1, Relaxed);
    let mut sender = Producer {
        route: route.clone(),
        pedals: Default::default(),
        last_epoch: 0,
    };
    for (addressed, value) in [(false, 127), (true, 127), (false, 0), (true, 0)] {
        let kind = if addressed {
            MidiEventKind::AddressedPedal {
                controller: 64,
                value,
            }
        } else {
            MidiEventKind::ControlChange {
                controller: 64,
                value,
            }
        };
        sender.submit(
            &[MidiEvent {
                track: 0,
                role: 0,
                frame_offset: 0,
                channel: 0,
                kind,
            }],
            48_000,
        );
    }
    assert!(
        matches!(route.queue.pop().unwrap().payload, Payload::Wire(value) if value == word(0xb0,64,127))
    );
    assert!(
        matches!(route.queue.pop().unwrap().payload, Payload::Wire(value) if value == word(0xb0,64,0))
    );
    assert!(route.queue.is_empty());
}
