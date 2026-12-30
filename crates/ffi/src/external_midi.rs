// SPDX-License-Identifier: AGPL-3.0-only
// Wire conventions follow Nota ExternalMidi at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering::*},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crossbeam_queue::ArrayQueue;
use ndms_engine::{ExternalMidiClock, ExternalMidiLive, ExternalMidiOutput, Renderer};
use ndms_midi::{MidiEvent, MidiEventKind};
use serde_json::Value;

pub(crate) mod synthetic;
mod wire;
use wire::{ReleaseBook, WireState};

const CAPACITY: usize = 4096;
const IDLE: Duration = Duration::from_millis(1);
const RETRY: Duration = Duration::from_secs(1);
const PRESENCE_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Clone, Copy)]
struct TimedMessage {
    payload: Payload,
    due: Instant,
    epoch: u64,
}

#[derive(Clone, Copy)]
enum Payload {
    Event(RoutedEvent),
    Flush,
}

impl Payload {
    fn order_priority(self) -> u8 {
        match self {
            Self::Event(event) => event.event.kind.order_priority(),
            Self::Flush => MidiEventKind::AllNotesOff.order_priority(),
        }
    }
}

#[derive(Clone, Copy)]
struct RoutedEvent {
    event: MidiEvent,
    source: i32,
    replayed: bool,
    addressed: bool,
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
            && settings["channel"].as_u64().unwrap_or(1) == u64::from(self.channel)
    }

    fn enqueue(&self, payload: Payload, due: Instant, epoch: u64) -> bool {
        let release = match payload {
            Payload::Flush => true,
            Payload::Event(event) => wire_word(0, event.event.kind).is_some_and(is_release),
        };
        if self.emergency_release.load(Acquire) && !release {
            self.dropped.fetch_add(1, Relaxed);
            return false;
        }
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
            return false;
        }
        true
    }

    fn flush(&self) {
        self.epoch.fetch_add(1, Release);
        self.emergency_release.store(false, Release);
    }
}

#[derive(Clone)]
enum RenderTime {
    Wall(Arc<ExternalMidiClock>),
    Sample {
        clock: Arc<ExternalMidiClock>,
        origin: Instant,
    },
}

struct Producer {
    route: Arc<Route>,
    track_ids: Arc<[i32]>,
    render_time: Option<RenderTime>,
    suppress_replays: bool,
}

impl ExternalMidiOutput for Producer {
    fn submit(&mut self, events: &[MidiEvent], rate: f64) {
        self.submit_at(events, rate, 0, ExternalMidiLive::default());
    }

    fn submit_at(
        &mut self,
        events: &[MidiEvent],
        rate: f64,
        start: u64,
        live: ExternalMidiLive<'_>,
    ) {
        if events.is_empty()
            || !(rate > 0.0 && rate <= f64::from(u32::MAX))
            || self.route.status.load(Relaxed) != 1
        {
            return;
        }
        let epoch = self.route.epoch.load(Acquire);
        let now = self.render_time.is_none().then(Instant::now);
        for event in events {
            let offset = u64::from(event.frame_offset);
            let due = match &self.render_time {
                Some(RenderTime::Wall(clock)) => clock.wall_due(start.saturating_add(offset), rate),
                Some(RenderTime::Sample { clock, origin }) => {
                    *origin + Duration::from_nanos(clock.due(start.saturating_add(offset), rate))
                }
                None => now.unwrap() + ExternalMidiClock::event_delay(event.frame_offset, rate),
            };
            let payload = if event.kind == MidiEventKind::AllNotesOff {
                Payload::Flush
            } else {
                Payload::Event(RoutedEvent {
                    event: *event,
                    source: self.track_ids.get(event.track).copied().unwrap_or_default(),
                    replayed: live
                        .replayed_notes
                        .iter()
                        .chain(live.pending)
                        .any(|pending| pending.replays_note(*event)),
                    addressed: matches!(event.kind, MidiEventKind::ControlChange { .. })
                        && live.pending.iter().any(|pending| pending.addresses(*event)),
                })
            };
            self.route.enqueue(payload, due, epoch);
        }
    }

    fn route_identity(&self) -> Option<*const ()> {
        Some(Arc::as_ptr(&self.route).cast())
    }

    fn preserve_live_edges(&self) -> bool {
        true
    }

    fn manages_note_releases(&self) -> bool {
        true
    }

    fn suppress_note_replays(&self) -> bool {
        self.suppress_replays
    }

    fn flush_at_loop_boundary(&mut self) {
        if let Some(RenderTime::Wall(clock)) = &self.render_time {
            self.queue_boundary_release(clock.wall_boundary());
        } else {
            self.flush();
        }
    }

    fn flush(&mut self) {
        if let Some(RenderTime::Sample { clock, origin }) = &self.render_time {
            self.queue_boundary_release(*origin + Duration::from_nanos(clock.now()));
        } else {
            self.route.flush();
        }
    }
}

impl Producer {
    fn queue_boundary_release(&self, due: Instant) {
        self.route
            .enqueue(Payload::Flush, due, self.route.epoch.load(Acquire));
    }
}

fn wire_word(channel: u8, kind: MidiEventKind) -> Option<u32> {
    let (status, first, second) = match kind {
        MidiEventKind::Controller { .. } => return wire_word(channel, kind.with_wire_controller()),
        MidiEventKind::ArticulationAction { action, .. } => {
            return wire_word(channel, action.as_midi());
        }
        MidiEventKind::NoteOn {
            pitch, velocity, ..
        } => (
            0x90,
            pitch,
            if velocity > 0.0 {
                ndms_midi::velocity_byte(velocity).max(1)
            } else {
                0
            },
        ),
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
        0xb0 => ((64..=67).contains(&first) && second < 64) || matches!(first, 120 | 123),
        _ => false,
    }
}

#[derive(Clone)]
struct Binding {
    route: Arc<Route>,
    audible: bool,
    sources: Arc<[i32]>,
}

#[derive(Default)]
pub(crate) struct Prepared(BTreeMap<i32, Binding>);

#[derive(Default)]
pub(crate) struct Routes {
    bindings: BTreeMap<i32, Binding>,
    worker: Option<Worker>,
    recovery: Arc<Mutex<BTreeMap<String, Orphan>>>,
    pub(crate) synthetic: synthetic::Outputs,
}

impl Routes {
    pub(crate) fn set_output_latency(&self, latency: Duration) {
        self.synthetic.clock().set_output_latency(latency);
    }

    pub(crate) fn prepare(
        &self,
        manifest: &Value,
        ids: &[i32],
        renderer: &mut Renderer,
    ) -> Prepared {
        prepare_bindings(
            &self.bindings,
            manifest,
            ids.iter().copied(),
            renderer,
            RenderTime::Wall(self.synthetic.clock()),
        )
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
        if self.worker.is_none()
            && (!next.is_empty() || self.recovery.lock().is_ok_and(|books| !books.is_empty()))
        {
            self.worker = Worker::start(self.synthetic.clock(), Arc::clone(&self.recovery));
        }
        if let Some(worker) = &self.worker {
            worker.publish(next.values().cloned().collect());
        }
        self.bindings = next;
    }

    pub(crate) fn flush(&self) {
        self.synthetic.flush();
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
        self.synthetic.commit(Default::default());
    }

    pub(crate) fn status(&self, track: i32, settings: &Value) -> Option<i32> {
        if settings["outputUid"]
            .as_str()
            .is_some_and(|uid| uid.starts_with("test:"))
        {
            return self.synthetic.status(track, settings);
        }
        let route = &self.bindings.get(&track)?.route;
        route
            .matches_settings(settings)
            .then(|| route.status.load(Relaxed))
    }

    pub(crate) fn dropped(&self, track: i32, settings: &Value) -> u32 {
        if settings["outputUid"]
            .as_str()
            .is_some_and(|uid| uid.starts_with("test:"))
        {
            return self.synthetic.dropped(track, settings);
        }
        self.bindings
            .get(&track)
            .filter(|binding| binding.route.matches_settings(settings))
            .map_or(0, |binding| binding.route.dropped.load(Relaxed))
    }
}

fn prepare_bindings(
    previous: &BTreeMap<i32, Binding>,
    manifest: &Value,
    ids: impl Iterator<Item = i32>,
    renderer: &mut Renderer,
    render_time: RenderTime,
) -> Prepared {
    let mut bindings = BTreeMap::new();
    let Some(tracks) = manifest["tracks"].as_array() else {
        return Prepared(bindings);
    };
    let accepts = |uid: &str| {
        !uid.is_empty()
            && uid.starts_with("test:") == matches!(render_time, RenderTime::Sample { .. })
    };
    if !tracks.iter().any(|track| {
        track["instrument"]["externalMidi"]["outputUid"]
            .as_str()
            .is_some_and(accepts)
    }) {
        return Prepared(bindings);
    }
    let ids: Arc<[i32]> = ids.collect();
    for (index, (&id, track)) in ids.iter().zip(tracks).enumerate() {
        let instrument = &track["instrument"];
        let settings = &instrument["externalMidi"];
        let Some(uid) = settings["outputUid"].as_str().filter(|uid| accepts(uid)) else {
            continue;
        };
        let channel = settings["channel"].as_u64().unwrap_or(1);
        if instrument["kind"].as_i64() != Some(19) || channel > 16 {
            continue;
        }
        let previous = previous
            .get(&id)
            .filter(|binding| binding.route.matches_settings(settings));
        let route = previous.map_or_else(
            || {
                Arc::new(Route::new(
                    uid,
                    settings["outputName"].as_str().unwrap_or(""),
                    settings["roleId"].as_str().unwrap_or(""),
                    channel as u8,
                ))
            },
            |binding| Arc::clone(&binding.route),
        );
        let audible = track["mute"] != true
            && instrument["bypassed"] != true
            && renderer.connect_external_midi(
                index,
                Box::new(Producer {
                    route: Arc::clone(&route),
                    track_ids: Arc::clone(&ids),
                    render_time: Some(render_time.clone()),
                    suppress_replays: previous.is_none_or(|binding| !binding.audible),
                }),
            );
        let sources = std::iter::once(id)
            .chain(
                crate::track_io::midi_source_indices(track)
                    .filter_map(|source| ids.get(source).copied()),
            )
            .collect();
        bindings.insert(
            id,
            Binding {
                route,
                audible,
                sources,
            },
        );
    }
    if !bindings.is_empty() {
        let (clock, realtime) = match render_time {
            RenderTime::Wall(clock) => (clock, true),
            RenderTime::Sample { clock, .. } => (clock, false),
        };
        renderer.bind_external_midi_clock(clock, realtime);
    }
    Prepared(bindings)
}

struct Worker {
    routes: Arc<Mutex<Arc<[Binding]>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    fn start(
        clock: Arc<ExternalMidiClock>,
        recovery: Arc<Mutex<BTreeMap<String, Orphan>>>,
    ) -> Option<Self> {
        let routes = Arc::new(Mutex::new(Arc::from([])));
        let stop = Arc::new(AtomicBool::new(false));
        let sources = Arc::clone(&routes);
        let running = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("ndms-midi-output".into())
            .spawn(move || dispatch(&sources, &running, &clock, &recovery))
            .ok()?;
        Some(Self {
            routes,
            stop,
            thread: Some(thread),
        })
    }

    fn publish(&self, sources: Vec<Binding>) {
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

struct Endpoint<P> {
    route: Arc<Route>,
    sources: Arc<[i32]>,
    port: Option<P>,
    retry_at: Instant,
    epoch: u64,
    pending: Option<TimedMessage>,
    wire: WireState,
    disconnected: bool,
    sources_changed: bool,
}

impl<P> Endpoint<P> {
    fn new(binding: &Binding, now: Instant) -> Self {
        let route = &binding.route;
        Self {
            route: Arc::clone(route),
            sources: Arc::clone(&binding.sources),
            port: None,
            retry_at: now,
            epoch: route.epoch.load(Acquire),
            pending: None,
            wire: WireState::new(route.channel, binding.sources.len() > 1),
            disconnected: false,
            sources_changed: false,
        }
    }

    fn disconnect(&mut self, now: Instant) {
        self.route.status.store(2, Relaxed);
        self.route.flush();
        self.port = None;
        self.retry_at = now + RETRY;
        self.disconnected = true;
    }

    fn open_if_due(&mut self, now: Instant, open: &mut impl FnMut(&str) -> Option<P>) -> bool {
        if self.port.is_some() || now < self.retry_at {
            return false;
        }
        self.retry_at = now + RETRY;
        self.port = open(&self.route.uid);
        self.port.is_some()
    }

    fn discard_pending(&mut self) {
        self.pending = None;
        while self.route.queue.pop().is_some() {}
    }

    fn maintain(&mut self, now: Instant, mut send: impl FnMut(&mut P, u32) -> bool) {
        let epoch = self.route.epoch.load(Acquire);
        if epoch != self.epoch {
            if !self.disconnected && !self.release(&mut send) {
                self.disconnect(now);
            }
            self.epoch = epoch;
        }
        if self.disconnected {
            return;
        }
        if self.sources_changed
            && let Some(port) = &mut self.port
        {
            if self
                .wire
                .disconnect_sources(&self.sources, |value| send(port, value))
            {
                self.sources_changed = false;
            } else {
                self.disconnect(now);
            }
        }
    }

    fn fill_pending(&mut self) -> Option<(Instant, u8)> {
        if self
            .pending
            .is_some_and(|message| message.epoch < self.epoch)
        {
            self.pending = None;
        }
        for _ in 0..256 {
            if let Some(message) = self.pending {
                return (message.epoch == self.epoch)
                    .then_some((message.due, message.payload.order_priority()));
            }
            let message = self.route.queue.pop()?;
            if message.epoch >= self.epoch {
                self.pending = Some(message);
            }
        }
        self.pending
            .filter(|message| message.epoch == self.epoch)
            .map(|message| (message.due, message.payload.order_priority()))
    }

    fn deliver_pending(&mut self, now: Instant, mut send: impl FnMut(&mut P, u32) -> bool) {
        let (Some(message), Some(port)) = (self.pending.take(), &mut self.port) else {
            return;
        };
        if message.epoch != self.route.epoch.load(Acquire) {
            return;
        }
        let sent = match message.payload {
            Payload::Flush => self.wire.release(|value| send(port, value)),
            Payload::Event(event) => {
                !self.sources.contains(&event.source)
                    || self.wire.event(event, |value| send(port, value))
            }
        };
        if !sent {
            self.disconnect(now);
        }
    }

    fn finish(&mut self, now: Instant, mut send: impl FnMut(&mut P, u32) -> bool) {
        if self.pending.is_none()
            && self.route.queue.is_empty()
            && self.route.emergency_release.swap(false, AcqRel)
            && !self.release(&mut send)
        {
            self.disconnect(now);
        }
    }

    fn release(&mut self, send: &mut impl FnMut(&mut P, u32) -> bool) -> bool {
        self.port
            .as_mut()
            .is_none_or(|port| self.wire.release(|value| send(port, value)))
    }
}

struct Orphan {
    book: ReleaseBook,
    retry_at: Instant,
}

struct Dispatch<P> {
    endpoints: Vec<Endpoint<P>>,
    orphans: BTreeMap<String, Orphan>,
    next_probe: Instant,
}

impl<P> Dispatch<P> {
    fn new() -> Self {
        Self {
            endpoints: Vec::new(),
            orphans: BTreeMap::new(),
            next_probe: Instant::now(),
        }
    }

    fn tick(
        &mut self,
        bindings: &[Binding],
        now: Instant,
        completed: Option<Instant>,
        mut open: impl FnMut(&str) -> Option<P>,
        mut present: impl FnMut(&P) -> bool,
        mut send: impl FnMut(&mut P, u32) -> bool,
    ) {
        if now >= self.next_probe {
            self.next_probe = now + PRESENCE_INTERVAL;
            for endpoint in &mut self.endpoints {
                if endpoint.port.as_ref().is_some_and(|port| !present(port)) {
                    endpoint.disconnect(now);
                    endpoint.retry_at = self.next_probe;
                }
            }
        }
        self.endpoints.retain_mut(|endpoint| {
            if let Some(binding) = bindings
                .iter()
                .find(|binding| Arc::ptr_eq(&binding.route, &endpoint.route))
            {
                if endpoint.sources != binding.sources {
                    endpoint.sources = Arc::clone(&binding.sources);
                    endpoint.wire.fan_in = binding.sources.len() > 1;
                    endpoint.sources_changed = true;
                }
                return true;
            }
            Self::retire(&mut self.orphans, endpoint, now, &mut send);
            false
        });
        for binding in bindings {
            if !self
                .endpoints
                .iter()
                .any(|endpoint| Arc::ptr_eq(&binding.route, &endpoint.route))
            {
                self.endpoints.push(Endpoint::new(binding, now));
            }
        }
        for endpoint in &mut self.endpoints {
            if endpoint.open_if_due(now, &mut open)
                && let Some(orphan) = self.orphans.get_mut(&endpoint.route.uid)
            {
                // A fresh handle for this UID can pay the old debt now, before its first note.
                orphan.retry_at = now;
            }
        }
        let returning: BTreeSet<_> = self
            .endpoints
            .iter()
            .filter(|entry| entry.disconnected && entry.port.is_some())
            .map(|entry| entry.route.uid.clone())
            .chain(
                self.orphans
                    .iter()
                    .filter(|(_, orphan)| now >= orphan.retry_at)
                    .map(|(uid, _)| uid.clone()),
            )
            .collect();
        for uid in returning {
            self.reconnect(&uid, now, &mut open, &mut send);
        }
        for endpoint in &mut self.endpoints {
            if self.orphans.contains_key(&endpoint.route.uid) {
                endpoint.route.status.store(2, Relaxed);
                endpoint.discard_pending();
            } else if !endpoint.disconnected && endpoint.port.is_some() {
                endpoint.maintain(now, &mut send);
                if endpoint.port.is_some() {
                    endpoint.route.status.store(1, Relaxed);
                }
            }
        }
        // Merge the queue heads before sending. A track with an earlier write order may
        // have a later event on the shared physical wire.
        for _ in 0..256 * self.endpoints.len() {
            let next = self
                .endpoints
                .iter_mut()
                .filter(|entry| entry.port.is_some() && entry.route.status.load(Relaxed) == 1)
                .filter_map(|entry| entry.fill_pending().map(|due| (entry, due)))
                .min_by_key(|(_, due)| *due);
            let Some((entry, (due, _))) = next else { break };
            if due > now || completed.is_some_and(|through| due >= through) {
                break;
            }
            entry.deliver_pending(now, &mut send);
        }
        for endpoint in &mut self.endpoints {
            if endpoint.route.status.load(Relaxed) == 1 {
                endpoint.finish(now, &mut send);
            }
        }
    }

    fn retire(
        orphans: &mut BTreeMap<String, Orphan>,
        endpoint: &mut Endpoint<P>,
        now: Instant,
        send: &mut impl FnMut(&mut P, u32) -> bool,
    ) {
        endpoint.route.status.store(2, Relaxed);
        endpoint.route.flush();
        if (endpoint.disconnected || !endpoint.release(send))
            && endpoint.wire.book.has_pending_reset()
        {
            // Keep only one fixed-size ledger per destination, with no renderer or ring.
            orphans
                .entry(endpoint.route.uid.clone())
                .or_insert_with(|| Orphan {
                    book: ReleaseBook::default(),
                    retry_at: now,
                })
                .book
                .merge(std::mem::take(&mut endpoint.wire.book));
        }
    }

    fn shutdown(
        mut self,
        now: Instant,
        mut send: impl FnMut(&mut P, u32) -> bool,
    ) -> BTreeMap<String, Orphan> {
        for endpoint in &mut self.endpoints {
            Self::retire(&mut self.orphans, endpoint, now, &mut send);
        }
        self.orphans
    }

    fn reconnect(
        &mut self,
        uid: &str,
        now: Instant,
        open: &mut impl FnMut(&str) -> Option<P>,
        send: &mut impl FnMut(&mut P, u32) -> bool,
    ) {
        let candidates = self
            .endpoints
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.route.uid == uid && entry.port.is_some());
        let sender = candidates
            .min_by_key(|(_, entry)| !entry.disconnected)
            .map(|(index, _)| index);
        let mut port = if let Some(sender) = sender {
            self.endpoints[sender].port.take()
        } else {
            open(uid)
        };
        if let Some(orphan) = self.orphans.get_mut(uid) {
            orphan.retry_at = now + RETRY;
        }
        let Some(port_handle) = &mut port else { return };
        let mut books = Vec::new();
        let mut protected = 0;
        if let Some(orphan) = self.orphans.get_mut(uid) {
            books.push(&mut orphan.book);
        }
        for (index, entry) in self
            .endpoints
            .iter_mut()
            .enumerate()
            .filter(|(_, entry)| entry.route.uid == uid)
        {
            if entry.disconnected {
                entry.discard_pending();
                books.push(&mut entry.wire.book);
            } else if entry.port.is_some() || Some(index) == sender {
                protected |= entry.wire.book.held_channels();
            }
        }
        if !wire::reconnect(&mut books, protected, |value| send(port_handle, value)) {
            if let Some(sender) = sender {
                self.endpoints[sender].disconnect(now);
            }
            return;
        }
        self.orphans.remove(uid);
        if let Some(sender) = sender {
            self.endpoints[sender].port = port;
        }
        for entry in self
            .endpoints
            .iter_mut()
            .filter(|entry| entry.route.uid == uid && entry.disconnected)
        {
            entry.wire.finish_reconnect();
            entry.disconnected = false;
            entry.sources_changed = false;
            if entry.port.is_some() {
                entry.route.status.store(1, Relaxed);
            }
        }
    }
}

fn dispatch(
    routes: &Mutex<Arc<[Binding]>>,
    stop: &AtomicBool,
    clock: &ExternalMidiClock,
    recovery: &Mutex<BTreeMap<String, Orphan>>,
) {
    let mut dispatch = Dispatch::new();
    if let Ok(mut books) = recovery.lock() {
        dispatch.orphans = std::mem::take(&mut *books);
    }
    while !stop.load(Acquire) {
        if let Ok(routes) = routes.lock().map(|routes| routes.clone()) {
            let now = Instant::now();
            dispatch.tick(
                &routes,
                now,
                Some(clock.wall_ready_through()),
                open,
                present,
                send,
            );
            if dispatch.endpoints.is_empty() {
                if let Some(next_retry) = dispatch
                    .orphans
                    .values()
                    .map(|orphan| orphan.retry_at)
                    .min()
                {
                    thread::park_timeout(next_retry.saturating_duration_since(now));
                } else {
                    thread::park();
                }
                continue;
            }
        }
        let completed = clock.wall_ready_through();
        let remaining = dispatch
            .endpoints
            .iter()
            .filter_map(|entry| {
                entry
                    .pending
                    .filter(|message| message.due < completed)
                    .map(|message| message.due)
            })
            .min()
            .map_or(IDLE, |due| {
                due.saturating_duration_since(Instant::now()).min(IDLE)
            });
        thread::park_timeout(remaining);
    }
    let books = dispatch.shutdown(Instant::now(), send);
    if let Ok(mut recovery) = recovery.lock() {
        *recovery = books;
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
fn present(port: &Port) -> bool {
    port.is_present()
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn present(_: &Port) -> bool {
    false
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
    use ndms_midi::ArticulationAction;
    use serde_json::json;

    unsafe extern "C" {
        fn nota_external_midi_dropped(handle: *const NotaEngine, track: i32) -> u32;
    }

    fn producer(route: Arc<Route>) -> Producer {
        Producer {
            route,
            track_ids: Arc::from([1]),
            render_time: None,
            suppress_replays: false,
        }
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
    fn unbound_output_schedules_fractional_delays_from_one_origin() {
        let route = Arc::new(Route::new("synthetic", "", "", 4));
        route.status.store(1, Relaxed);
        let mut sender = producer(Arc::clone(&route));
        let event = note(MidiEventKind::NoteOn {
            note_id: 1,
            pitch: 60,
            velocity: 1.0,
        });
        sender.submit(&[event], f64::NAN);
        assert!(route.queue.pop().is_none());
        sender.submit(
            &[
                event,
                MidiEvent {
                    frame_offset: 48_000,
                    ..event
                },
            ],
            48_000.5,
        );
        let first = route.queue.pop().unwrap();
        let second = route.queue.pop().unwrap();
        assert_eq!(second.due - first.due, Duration::from_nanos(999_989_583));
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
                velocity: ndms_midi::normalized_velocity(91),
            });
            renderer
                .queue_live_midi(&[LiveMidiEvent::new(key)])
                .unwrap();
            renderer.process(&mut [[0.0; 2]; 128]);
            let first = route
                .queue
                .pop()
                .expect("the renderer emitted external MIDI");
            let Payload::Event(event) = first.payload else {
                panic!("expected note event")
            };
            let mut wire = WireState::new(route.channel, false);
            let mut sent = Vec::new();
            wire.event(event, |message| {
                sent.push(message);
                true
            });
            assert_eq!(sent, [0x2092_3c5b]);
            let mut sender = producer(Arc::clone(&route));
            sender.submit(&[key; CAPACITY], 48_000.0);
            assert_eq!(route.queue.len(), CAPACITY);
            sender.submit(&[key; 5], 48_000.0);
            track
        });
        assert!(track > 0);
        assert_eq!(unsafe { nota_external_midi_dropped(engine, track) }, 5);
        assert_eq!(unsafe { nota_external_midi_dropped(engine, track + 1) }, 0);
        nota_engine_destroy(engine);
    }

    #[test]
    fn dropped_release_closes_the_gate_until_queued_notes_can_be_released() {
        let route = Arc::new(Route::new("synthetic", "", "", 4));
        route.status.store(1, Relaxed);
        let mut sender = producer(Arc::clone(&route));
        let on = note(MidiEventKind::NoteOn {
            note_id: 1,
            pitch: 61,
            velocity: ndms_midi::normalized_velocity(90),
        });
        let off = note(MidiEventKind::NoteOff {
            note_id: 1,
            pitch: 61,
            velocity: 0,
        });
        sender.submit(&[on; CAPACITY], 48_000.0);
        sender.submit(&[off], 48_000.0);
        assert_eq!(route.dropped.load(Relaxed), 1);
        assert!(route.emergency_release.load(Acquire));
        sender.submit(&[on], 48_000.0);
        assert_eq!(route.dropped.load(Relaxed), 2);
        assert_eq!(route.queue.pop().unwrap().epoch, 0);
    }

    #[test]
    fn external_controllers_preserve_integer_input_and_use_nota_bend14_for_curves() {
        let mut wire = WireState::new(3, false);
        let mut sent = Vec::new();
        for kind in [
            MidiEventKind::controller(128, -1.0),
            MidiEventKind::controller(128, 0.0),
            MidiEventKind::controller(128, 0.5),
            MidiEventKind::controller(128, 1.0),
            MidiEventKind::PitchBend { value: 12288 },
            MidiEventKind::controller(129, 0.75),
            MidiEventKind::controller(74, 0.25),
        ] {
            let routed = RoutedEvent {
                event: note(kind),
                source: 1,
                replayed: false,
                addressed: false,
            };
            assert!(wire.event(routed, |word| {
                sent.push(word);
                true
            }));
        }
        assert_eq!(
            sent,
            [
                0x20e2_0000,
                0x20e2_0040,
                0x20e2_7f5f,
                0x20e2_7f7f,
                0x20e2_0060,
                0x20d2_5f00,
                0x20b2_4a20,
            ]
        );
    }

    /// ExternalMidi.cpp:220-243: an action without a channel of its own follows the device,
    /// in an MPE zone through a member like any note. A named channel bypasses both.
    #[test]
    fn articulation_actions_follow_the_device_unless_their_map_names_a_channel() {
        let play = |channel| {
            let mut wire = WireState::new(channel, false);
            let mut sent = Vec::new();
            let on = |pitch| ArticulationAction::KeyOn {
                note_id: u64::from(pitch),
                pitch,
                velocity: 100,
            };
            let off = |pitch| ArticulationAction::KeyOff {
                note_id: u64::from(pitch),
                pitch,
            };
            for (channel, addressed, action) in [
                (2, true, ArticulationAction::Program { program: 12 }),
                (0, false, ArticulationAction::Program { program: 13 }),
                (0, true, on(24)),
                (0, false, on(25)),
                (0, true, off(24)),
                (0, false, off(25)),
            ] {
                let mut event = note(MidiEventKind::ArticulationAction { action, addressed });
                event.channel = channel;
                let routed = RoutedEvent {
                    event,
                    source: 1,
                    replayed: false,
                    addressed: false,
                };
                assert!(wire.event(routed, |word| {
                    sent.push(word);
                    true
                }));
            }
            sent
        };
        assert_eq!(
            play(5),
            [
                0x20c2_0c00,
                0x20c4_0d00,
                0x2090_1864,
                0x2094_1964,
                0x2080_1800,
                0x2084_1900,
            ]
        );
        assert_eq!(
            play(0)[5..],
            [
                0x20c2_0c00,
                0x20c0_0d00,
                0x2090_1864,
                0x2091_1964,
                0x2080_1800,
                0x2081_1900,
            ]
        );
    }

    #[test]
    fn external_producer_only_releases_shared_physical_pedal_after_both_sources() {
        let route = Arc::new(Route::new("fixture", "fixture", "", 1));
        route.status.store(1, Relaxed);
        let mut sender = producer(Arc::clone(&route));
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
                48_000.0,
            );
        }
        let mut sent = Vec::new();
        let mut wire = WireState::new(route.channel, false);
        while let Some(message) = route.queue.pop() {
            let Payload::Event(event) = message.payload else {
                panic!("expected controller event")
            };
            wire.event(event, |word| {
                sent.push(word);
                true
            });
        }
        assert_eq!(sent, [word(0xb0, 64, 127), word(0xb0, 64, 0)]);
    }
    #[test]
    fn physical_worker_keeps_the_last_removed_routes_release_until_reconnect() {
        use std::cell::{Cell, RefCell};
        let uid = "fixture";
        let route = Arc::new(Route::new(uid, "", "", 5));
        let bindings = [Binding {
            route: Arc::clone(&route),
            audible: true,
            sources: Arc::from([1]),
        }];
        let mut worker = Dispatch::new();
        let present = Cell::new(true);
        let sent = RefCell::new(Vec::new());
        let mut tick = |bindings: &[Binding], now| {
            worker.tick(
                bindings,
                now,
                None,
                |id| (id == uid && present.get()).then_some(()),
                |()| present.get(),
                |(), word| {
                    if present.get() {
                        sent.borrow_mut().push(word);
                        true
                    } else {
                        false
                    }
                },
            );
        };
        let start = Instant::now();
        tick(&bindings, start);
        let mut producer = producer(Arc::clone(&route));
        for pitch in [60, 64] {
            producer.submit(
                &[note(MidiEventKind::NoteOn {
                    note_id: u64::from(pitch),
                    pitch,
                    velocity: ndms_midi::normalized_velocity(100),
                })],
                48_000.0,
            );
            if pitch == 64 {
                present.set(false);
            }
            tick(&bindings, Instant::now());
        }
        assert_eq!(*sent.borrow(), [word(0x94, 60, 100)]);
        assert_eq!(route.status.load(Relaxed), 2);
        tick(&[], Instant::now());
        present.set(true);
        let back = Instant::now() + RETRY;
        tick(&[], back);
        tick(&[], back + RETRY);
        assert_eq!(
            *sent.borrow(),
            [
                word(0x94, 60, 100),
                word(0x84, 60, 0),
                word(0xb4, 64, 0),
                word(0xb4, 123, 0),
            ]
        );
        assert!(worker.endpoints.is_empty());
        assert!(worker.orphans.is_empty());
    }
    fn mock_binding(uid: &str, channel: u8) -> Binding {
        Binding {
            route: Arc::new(Route::new(uid, "", "", channel)),
            audible: true,
            sources: Arc::from([1]),
        }
    }

    fn queue_mock_event(binding: &Binding, due: Instant, kind: MidiEventKind) {
        assert!(binding.route.enqueue(
            Payload::Event(RoutedEvent {
                event: note(kind),
                source: 1,
                replayed: false,
                addressed: false,
            }),
            due,
            binding.route.epoch.load(Relaxed),
        ));
    }

    fn queue_mock_note(binding: &Binding, due: Instant, pitch: u8) {
        queue_mock_event(
            binding,
            due,
            MidiEventKind::NoteOn {
                note_id: u64::from(pitch),
                pitch,
                velocity: ndms_midi::normalized_velocity(100),
            },
        );
    }

    #[test]
    fn physical_worker_observes_silent_hotplug_and_drops_stale_pending_notes() {
        let mut worker = Dispatch::new();
        let binding = mock_binding("fixture", 5);
        let start = Instant::now();
        let mut wire = Vec::new();
        let mut tick = |now, available: bool| {
            worker.tick(
                std::slice::from_ref(&binding),
                now,
                None,
                |_| available.then_some(()),
                |()| available,
                |(), message| {
                    wire.push(message);
                    true
                },
            )
        };
        queue_mock_note(&binding, start, 60);
        tick(start, true);
        // This note is not due while the device is going away. No send detects the loss.
        queue_mock_note(
            &binding,
            start + PRESENCE_INTERVAL + Duration::from_millis(1),
            64,
        );
        tick(start + PRESENCE_INTERVAL, false);
        assert_eq!(binding.route.status.load(Relaxed), 2);
        tick(start + 2 * PRESENCE_INTERVAL, true);
        assert_eq!(binding.route.status.load(Relaxed), 1);
        assert_eq!(
            wire,
            [
                word(0x94, 60, 100),
                word(0x84, 60, 0),
                word(0xb4, 64, 0),
                word(0xb4, 123, 0),
            ]
        );
    }

    #[test]
    fn physical_worker_releases_orphan_before_a_new_same_uid_note_during_backoff() {
        let mut worker = Dispatch::new();
        let old = mock_binding("fixture", 5);
        let new = mock_binding("fixture", 5);
        let start = Instant::now();
        let mut wire = Vec::new();
        let mut tick = |bindings: &[Binding], now, available: bool| {
            worker.tick(
                bindings,
                now,
                None,
                |_| available.then_some(()),
                |()| available,
                |(), message| {
                    wire.push(message);
                    true
                },
            )
        };
        queue_mock_note(&old, start, 60);
        tick(std::slice::from_ref(&old), start, true);
        tick(std::slice::from_ref(&old), start + PRESENCE_INTERVAL, false);
        tick(&[], start + 2 * PRESENCE_INTERVAL, false);
        let rebind = start + 3 * PRESENCE_INTERVAL;
        queue_mock_note(&new, rebind, 60);
        tick(std::slice::from_ref(&new), rebind, true);
        assert_eq!(
            wire,
            [
                word(0x94, 60, 100),
                word(0x84, 60, 0),
                word(0xb4, 64, 0),
                word(0xb4, 123, 0),
                word(0x94, 60, 100),
            ]
        );
    }

    #[test]
    fn physical_worker_merges_different_tracks_in_due_order_without_early_sends() {
        let mut worker = Dispatch::new();
        let first = mock_binding("fixture", 2);
        let second = mock_binding("fixture", 2);
        let start = Instant::now();
        let early = start + Duration::from_micros(100);
        let late = start + Duration::from_micros(200);
        queue_mock_note(&first, late, 60);
        queue_mock_note(&second, early, 64);
        let bindings = [first, second];
        let mut wire = Vec::new();
        let mut tick = |now, completed, wire: &mut Vec<u32>| {
            worker.tick(
                &bindings,
                now,
                completed,
                |_| Some(()),
                |()| true,
                |(), message| {
                    wire.push(message);
                    true
                },
            );
        };
        tick(start, None, &mut wire);
        assert!(wire.is_empty());
        tick(late, Some(early), &mut wire);
        assert!(wire.is_empty());
        tick(late, Some(late + Duration::from_nanos(1)), &mut wire);
        assert_eq!(wire, [word(0x91, 64, 100), word(0x91, 60, 100)]);
    }
    #[test]
    fn physical_worker_drops_future_notes_from_before_a_flush() {
        let mut worker = Dispatch::new();
        let binding = mock_binding("fixture", 5);
        let start = Instant::now();
        let late = start + Duration::from_millis(1);
        queue_mock_note(&binding, start, 60);
        queue_mock_note(&binding, late, 64);
        let mut sent = Vec::new();
        let mut tick = |now| {
            worker.tick(
                std::slice::from_ref(&binding),
                now,
                None,
                |_| Some(()),
                |()| true,
                |(), message| {
                    sent.push(message);
                    true
                },
            )
        };
        tick(start);
        binding.route.flush();
        tick(late);
        assert_eq!(sent, [word(0x94, 60, 100), word(0x84, 60, 0)]);
    }
    #[test]
    fn physical_dispatch_keeps_new_epoch_head_arriving_after_maintenance() {
        let binding = mock_binding("fixture", 2);
        let now = Instant::now();
        let mut endpoint = Endpoint::new(&binding, now);
        assert!(endpoint.open_if_due(now, &mut |_| Some(())));
        let mut sent = Vec::new();
        let mut send = |_: &mut (), value| {
            sent.push(value);
            true
        };
        endpoint.maintain(now, &mut send);

        // Interleave a control flush and fresh callback between maintenance and queue read.
        binding.route.flush();
        queue_mock_note(&binding, now, 64);
        assert!(endpoint.fill_pending().is_none());
        assert!(endpoint.pending.is_some());

        endpoint.maintain(now, &mut send);
        assert_eq!(endpoint.fill_pending().map(|(due, _)| due), Some(now));
        endpoint.deliver_pending(now, &mut send);
        assert_eq!(sent, [word(0x91, 64, 100)]);
    }

    #[test]
    fn physical_dispatch_recovers_owned_release_after_worker_restart() {
        let binding = mock_binding("fixture", 2);
        let bindings = std::slice::from_ref(&binding);
        let start = Instant::now();
        let missing = start + PRESENCE_INTERVAL;
        let resumed = missing + RETRY;
        let mut sent = Vec::new();
        let mut send = |_: &mut (), value| {
            sent.push(value);
            true
        };
        let mut old = Dispatch::new();
        queue_mock_note(&binding, start, 60);
        old.tick(bindings, start, None, |_| Some(()), |()| true, &mut send);
        old.tick(bindings, missing, None, |_| None, |()| false, &mut send);
        let mut next = Dispatch::new();
        next.orphans = old.shutdown(missing, &mut send);
        assert!(next.orphans.contains_key("fixture"));

        queue_mock_note(&binding, resumed, 60);
        next.tick(bindings, resumed, None, |_| Some(()), |()| true, &mut send);
        assert!(next.orphans.is_empty());
        assert_eq!(
            sent,
            [
                word(0x91, 60, 100),
                word(0x81, 60, 0),
                word(0xb1, 64, 0),
                word(0xb1, 123, 0),
                word(0x91, 60, 100),
            ]
        );
    }

    #[test]
    fn physical_dispatch_drains_the_last_loop_frame_before_boundary_release() {
        let binding = mock_binding("fixture", 2);
        let bindings = std::slice::from_ref(&binding);
        let mut worker = Dispatch::new();
        let start = Instant::now();
        let seam = start + Duration::from_millis(1);
        queue_mock_note(&binding, seam - Duration::from_micros(20), 60);
        producer(Arc::clone(&binding.route)).queue_boundary_release(seam);
        queue_mock_note(&binding, seam, 64);
        let mut sent = Vec::new();
        worker.tick(
            bindings,
            seam,
            Some(seam + Duration::from_nanos(1)),
            |_| Some(()),
            |()| true,
            |(), value| {
                sent.push(value);
                true
            },
        );
        assert_eq!(
            sent,
            [word(0x91, 60, 100), word(0x81, 60, 0), word(0x91, 64, 100)]
        );
    }

    #[test]
    fn equal_deadline_peer_releases_and_program_changes_precede_onsets_without_reordering_a_fifo() {
        let mut worker = Dispatch::new();
        let on = mock_binding("fixture", 2);
        let held = mock_binding("fixture", 2);
        let bank = mock_binding("fixture", 2);
        let start = Instant::now();
        let due = start + Duration::from_millis(1);
        let off = MidiEventKind::NoteOff {
            note_id: 60,
            pitch: 60,
            velocity: 0,
        };
        queue_mock_note(&on, due, 60);
        queue_mock_event(&on, due, off);
        queue_mock_note(&held, start, 60);
        queue_mock_event(&held, due, off);
        queue_mock_event(&bank, due, MidiEventKind::ProgramChange { program: 7 });
        let mut sent = Vec::new();
        worker.tick(
            &[on, held, bank],
            due,
            None,
            |_| Some(()),
            |()| true,
            |(), value| {
                sent.push(value);
                true
            },
        );
        assert_eq!(
            sent,
            [
                word(0x91, 60, 100),
                word(0x81, 60, 0),
                word(0xc1, 7, 0),
                word(0x91, 60, 100),
                word(0x81, 60, 0),
            ]
        );
    }
}
