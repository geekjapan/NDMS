// SPDX-License-Identifier: AGPL-3.0-only
// MIDI wire behavior follows Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

mod voices;

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::*},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use ndms_engine::{
    ExternalMidiClock, ExternalMidiEvent, ExternalMidiLive, ExternalMidiOutput, MidiEventKind,
    Renderer,
};
use rtrb::{Consumer, Producer, RingBuffer};

use super::{MidiEvent, MidiOutput};
use voices::{Voices, Zone};

const IDLE: Duration = Duration::from_millis(1);
const PROBE: Duration = Duration::from_millis(250);

#[derive(Clone, Copy)]
struct Timed {
    epoch: u64,
    due: Instant,
    event: ExternalMidiEvent,
}

#[derive(Default)]
struct Gate {
    enabled: AtomicBool,
    stop: AtomicBool,
    failed: AtomicBool,
    replacements: Mutex<VecDeque<Vec<Route>>>,
}

#[derive(Default)]
struct Status {
    channel: u8,
    epoch: AtomicU64,
    dropped: AtomicU64,
}

struct Source {
    queue: Producer<Timed>,
    status: Arc<Status>,
    gate: Arc<Gate>,
    clock: Arc<ExternalMidiClock>,
}

impl Source {
    fn enqueue(&mut self, events: &[ExternalMidiEvent], due: impl Fn(u32) -> Instant) {
        if events.is_empty() || !self.gate.enabled.load(Acquire) || self.gate.stop.load(Relaxed) {
            return;
        }
        let epoch = self.status.epoch.load(Acquire);
        if self.gate.failed.load(Acquire) {
            self.status.dropped.fetch_add(events.len() as u64, Relaxed);
            return;
        }
        for (i, &event) in events.iter().enumerate() {
            let due = due(event.frame_offset);
            if self.queue.push(Timed { epoch, due, event }).is_err() {
                self.status
                    .dropped
                    .fetch_add((events.len() - i) as u64, Relaxed);
                self.flush();
                break;
            }
        }
    }
}

impl ExternalMidiOutput for Source {
    fn submit(&mut self, events: &[ExternalMidiEvent], sample_rate: f64) {
        if !(sample_rate > 0.0 && sample_rate <= f64::from(u32::MAX)) {
            return;
        }
        let start = Instant::now();
        self.enqueue(events, |offset| {
            start + ExternalMidiClock::event_delay(offset, sample_rate)
        });
    }

    fn submit_at(
        &mut self,
        events: &[ExternalMidiEvent],
        rate: f64,
        start: u64,
        _: ExternalMidiLive<'_>,
    ) {
        if !events.is_empty() {
            let clock = self.clock.clone();
            self.enqueue(events, |offset| {
                clock.wall_due(start.saturating_add(u64::from(offset)), rate)
            });
        }
    }

    fn route_identity(&self) -> Option<*const ()> {
        Some(Arc::as_ptr(&self.status).cast())
    }

    fn flush_at_loop_boundary(&mut self) {
        let due = self.clock.wall_boundary();
        self.enqueue(
            &[ExternalMidiEvent {
                frame_offset: 0,
                track: 0,
                role: 0,
                channel: 0,
                kind: MidiEventKind::AllNotesOff,
            }],
            |_| due,
        );
    }

    fn flush(&mut self) {
        self.status.epoch.fetch_add(1, Release);
    }
}

struct Route {
    // Each graph owns a separate SPSC producer. Finish the preceding callback's
    // queue before reading events published by the new graph on the same route.
    queues: Vec<Consumer<Timed>>,
    status: Arc<Status>,
    seen: u64,
    pending: Option<Timed>,
    voices: Voices,
    clock: Arc<ExternalMidiClock>,
}

impl Route {
    fn pop(&mut self) -> Option<Timed> {
        self.queues.iter_mut().find_map(|q| q.pop().ok())
    }

    fn next(&mut self, now: Instant) -> Option<(Instant, u8)> {
        for _ in 0..256 {
            let message = self.pending.take().or_else(|| self.pop())?;
            if self.seen != message.epoch {
                if self.status.epoch.load(Acquire) == message.epoch {
                    self.pending = Some(message);
                    return None;
                }
                continue;
            }
            self.pending = Some(message);
            return (message.due <= now)
                .then_some((message.due, message.event.kind.order_priority()));
        }
        None
    }
}

/// A single destination owned and probed by the MIDI output thread.
pub trait ExternalMidiPort {
    fn present(&self) -> bool;
    fn send(&mut self, word: u32) -> bool;
}

impl ExternalMidiPort for MidiOutput {
    fn present(&self) -> bool {
        self.is_present()
    }

    fn send(&mut self, word: u32) -> bool {
        MidiEvent::new(0, &[word]).is_ok_and(|event| self.send(event).is_ok())
    }
}

pub struct ExternalMidiSink {
    worker: Option<JoinHandle<()>>,
    gate: Arc<Gate>,
    tracks: BTreeMap<usize, Arc<Status>>,
}

impl ExternalMidiSink {
    pub fn open(id: i32) -> std::io::Result<Self> {
        Self::with_port(move || MidiOutput::open(id).ok())
    }

    pub fn with_port<P: ExternalMidiPort>(
        open: impl FnMut() -> Option<P> + Send + 'static,
    ) -> std::io::Result<Self> {
        let gate = Arc::new(Gate::default());
        let worker_gate = gate.clone();
        let worker = thread::Builder::new()
            .name("ndms-midi-output".into())
            .spawn(move || dispatch(&worker_gate, open))?;
        Ok(Self {
            worker: Some(worker),
            gate,
            tracks: BTreeMap::new(),
        })
    }

    pub fn start(
        id: i32,
        renderer: &mut Renderer,
        routes: impl IntoIterator<Item = (usize, u8)>,
    ) -> std::io::Result<Option<Self>> {
        let mut sink = Self::open(id)?;
        sink.attach(renderer, Arc::default(), routes);
        Ok((!sink.tracks.is_empty()).then_some(sink))
    }

    pub fn attach(
        &mut self,
        renderer: &mut Renderer,
        clock: Arc<ExternalMidiClock>,
        routes: impl IntoIterator<Item = (usize, u8)>,
    ) {
        self.tracks.clear();
        self.continue_routes(renderer, clock, routes);
    }

    /// Keep the notes of tracks that an edit moved. Call it before `continue_routes`.
    pub fn move_tracks(&mut self, next: impl Fn(usize) -> Option<usize>) {
        self.tracks = std::mem::take(&mut self.tracks)
            .into_iter()
            .filter_map(|(track, status)| Some((next(track)?, status)))
            .collect();
    }

    /// For an edit on the same render clock. The tracks keep their numbers.
    pub fn continue_routes(
        &mut self,
        renderer: &mut Renderer,
        clock: Arc<ExternalMidiClock>,
        routes: impl IntoIterator<Item = (usize, u8)>,
    ) {
        let mut previous = std::mem::take(&mut self.tracks);
        let mut ready = Vec::new();
        for (track, channel) in routes
            .into_iter()
            .filter(|(_, channel)| *channel <= 16)
            .take(32)
        {
            let status = previous
                .remove(&track)
                .filter(|s| s.channel == channel)
                .unwrap_or_else(|| {
                    Arc::new(Status {
                        channel,
                        ..Default::default()
                    })
                });
            let (queue, consumer) = RingBuffer::new(4096);
            let source = Source {
                queue,
                status: status.clone(),
                gate: self.gate.clone(),
                clock: clock.clone(),
            };
            if renderer.connect_external_midi(track, Box::new(source)) {
                self.tracks.insert(track, status.clone());
                ready.push(Route {
                    queues: vec![consumer],
                    status,
                    seen: 0,
                    pending: None,
                    voices: Voices::new(channel),
                    clock: clock.clone(),
                });
            }
        }
        if !ready.is_empty() {
            renderer.bind_external_midi_clock(clock, true);
        }
        self.gate.replacements.lock().unwrap().push_back(ready);
        self.worker.as_ref().unwrap().thread().unpark();
    }

    pub fn set_playing(&self, playing: bool) {
        if self.gate.enabled.swap(playing, AcqRel) && !playing {
            for status in self.tracks.values() {
                status.epoch.fetch_add(1, Release);
            }
        }
    }

    pub fn failed(&self) -> bool {
        self.gate.failed.load(Acquire)
    }

    pub fn dropped(&self, track: usize) -> u64 {
        self.tracks
            .get(&track)
            .map_or(0, |s| s.dropped.load(Relaxed))
    }

    pub fn attached(&self, track: usize) -> bool {
        self.tracks.contains_key(&track)
    }
}

impl Drop for ExternalMidiSink {
    fn drop(&mut self) {
        self.gate.stop.store(true, Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

#[derive(Default)]
struct Recovery {
    releases: Vec<Voices>,
    sustain: u16,
    all_off: u16,
}

impl Recovery {
    fn finish(&mut self, port: &mut impl ExternalMidiPort) -> bool {
        for voices in &mut self.releases {
            if !voices.release(&mut |word| port.send(word)) {
                return false;
            }
        }
        self.releases.clear();
        for channel in 0..16 {
            for (mask, cc) in [(&mut self.sustain, 64), (&mut self.all_off, 123)] {
                let bit = 1 << channel;
                if *mask & bit != 0 {
                    if !port.send(voices::word(0xb0 | channel, cc, 0)) {
                        return false;
                    }
                    *mask &= !bit;
                }
            }
        }
        true
    }
}

struct Device<P> {
    output: Option<P>,
    zone: Zone,
    used: u16,
    probe: Instant,
    recovery: Recovery,
}

impl<P: ExternalMidiPort> Device<P> {
    fn disconnect(&mut self, gate: &Gate, routes: &mut [Route]) {
        self.output = None;
        self.zone = Zone::default();
        self.probe = Instant::now() + PROBE;
        if gate.failed.swap(true, AcqRel) {
            return;
        }
        for route in routes {
            let channel = route.voices.fixed.map_or(0, |fixed| fixed + 1);
            self.recovery
                .releases
                .push(std::mem::replace(&mut route.voices, Voices::new(channel)));
            route.pending = None;
            route.status.epoch.fetch_add(1, Release);
        }
        self.recovery.sustain = self.used;
        self.recovery.all_off = self.used;
        self.used = 0;
    }

    fn maintain(
        &mut self,
        gate: &Gate,
        routes: &mut [Route],
        open: &mut impl FnMut() -> Option<P>,
    ) {
        if Instant::now() < self.probe {
            return;
        }
        self.probe = Instant::now() + PROBE;
        if gate.failed.load(Acquire) {
            if let Some(mut port) = open()
                && self.recovery.finish(&mut port)
            {
                self.output = Some(port);
                gate.failed.store(false, Release);
            }
        } else if self.output.as_ref().is_some_and(|output| !output.present()) {
            self.disconnect(gate, routes);
        }
    }

    fn flush(&mut self, gate: &Gate, routes: &mut [Route], retire: impl Fn(&Route) -> bool) {
        for route in &mut *routes {
            let epoch = route.status.epoch.load(Acquire);
            if retire(route) || epoch != route.seen {
                route.pending = route.pending.filter(|message| message.epoch == epoch);
                route.seen = epoch;
                if let Some(port) = &mut self.output
                    && !route.voices.release(&mut |word| port.send(word))
                {
                    self.disconnect(gate, routes);
                    return;
                }
            }
        }
    }

    fn drain(
        &mut self,
        gate: &Gate,
        routes: &mut [Route],
        fixed: u16,
        open: &mut impl FnMut() -> Option<P>,
    ) {
        let Some(first) = routes.first() else { return };
        let now = Instant::now().min(first.clock.wall_ready_through());
        for _ in 0..256 {
            if !gate.enabled.load(Acquire) || gate.stop.load(Acquire) || gate.failed.load(Acquire) {
                return;
            }
            let Some((_, index)) = routes
                .iter_mut()
                .enumerate()
                .filter_map(|(i, r)| r.next(now).map(|due| (due, i)))
                .min()
            else {
                return;
            };
            let (before, group) = routes.split_at_mut(index);
            let (route, after) = group.split_first_mut().unwrap();
            let message = route.pending.take().unwrap();
            if route.status.epoch.load(Acquire) != message.epoch {
                return;
            }
            if self.output.is_none() {
                self.output = open();
            }
            let occupied = before
                .iter()
                .chain(after.iter())
                .fold(fixed, |mask, other| mask | other.voices.members());
            let mut emitted = false;
            let sent = self.output.as_mut().is_some_and(|port| {
                route
                    .voices
                    .deliver(message.event, occupied, &mut self.zone, &mut |word| {
                        if !port.send(word) {
                            return false;
                        }
                        emitted = true;
                        self.used |= 1 << ((word >> 16) & 15);
                        true
                    })
            });
            if !sent
                || (!emitted
                    && matches!(message.event.kind, MidiEventKind::NoteOn {velocity, ..} if velocity > 0.0))
            {
                route.status.dropped.fetch_add(1, Relaxed);
            }
            if !sent {
                self.disconnect(gate, routes);
                return;
            }
        }
    }
}

fn dispatch<P: ExternalMidiPort>(gate: &Gate, mut open: impl FnMut() -> Option<P>) {
    let mut device = Device {
        output: None,
        zone: Zone::default(),
        used: 0,
        probe: Instant::now(),
        recovery: Recovery::default(),
    };
    let mut routes = Vec::new();
    let mut fixed = 1;
    while !gate.stop.load(Acquire) {
        let next = gate.replacements.lock().unwrap().pop_front();
        device.flush(gate, &mut routes, |old| {
            next.as_ref()
                .is_some_and(|new| !new.iter().any(|r| Arc::ptr_eq(&old.status, &r.status)))
        });
        if let Some(mut next) = next {
            for new in &mut next {
                if let Some(i) = routes
                    .iter()
                    .position(|r| Arc::ptr_eq(&r.status, &new.status))
                {
                    let mut old = routes.swap_remove(i);
                    old.queues.retain(|q| !q.is_abandoned() || !q.is_empty());
                    old.queues.append(&mut new.queues);
                    *new = old;
                }
            }
            routes = next;
            fixed = routes
                .iter()
                .filter_map(|route| route.voices.fixed)
                .fold(1, |mask, channel| mask | (1 << channel));
        }
        device.maintain(gate, &mut routes, &mut open);
        device.drain(gate, &mut routes, fixed, &mut open);
        thread::park_timeout(IDLE);
    }
    device.flush(gate, &mut routes, |_| true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_engine::{ExpressionDimension, MidiEventKind};
    use std::sync::Mutex;

    fn event(kind: MidiEventKind) -> ExternalMidiEvent {
        ExternalMidiEvent {
            frame_offset: 0,
            track: 0,
            role: 0,
            channel: 7,
            kind,
        }
    }

    #[test]
    fn source_queues_fractional_delays_at_sub_hertz_output_rate() {
        let gate = Arc::new(Gate::default());
        gate.enabled.store(true, Relaxed);
        let (queue, mut pending) = RingBuffer::new(4);
        let mut source = Source {
            queue,
            status: Arc::default(),
            clock: Arc::default(),
            gate,
        };
        let note = event(MidiEventKind::NoteOn {
            note_id: 1,
            pitch: 60,
            velocity: 1.0,
        });
        source.submit(&[note], -1.0);
        assert!(pending.pop().is_err());
        source.submit(
            &[
                note,
                ExternalMidiEvent {
                    frame_offset: 1,
                    ..note
                },
            ],
            0.5,
        );
        let first = pending.pop().unwrap();
        let second = pending.pop().unwrap();
        assert_eq!(second.due - first.due, Duration::from_secs(2));
    }

    #[test]
    fn mcp_external_midi_worker_only_opens_for_enabled_events_and_flushes_on_revoke() {
        struct Capture(Arc<Mutex<Vec<u32>>>);
        impl ExternalMidiPort for Capture {
            fn present(&self) -> bool {
                true
            }
            fn send(&mut self, word: u32) -> bool {
                self.0.lock().unwrap().push(word);
                true
            }
        }
        let captured = Arc::new(Mutex::new(Vec::new()));
        let opens = Arc::new(AtomicU64::new(0));
        let count = opens.clone();
        let log = captured.clone();
        let mut sink = ExternalMidiSink::with_port(move || {
            count.fetch_add(1, Relaxed);
            Some(Capture(log.clone()))
        })
        .unwrap();
        let doc = ndms_project::ProjectDocument::new().with_manifest(serde_json::json!({
            "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":19},
            "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[{"pitch":60,"velocity":100.0/127.0,"start":0,"length":1}]}]}]
        })).unwrap();
        let mut graph = Renderer::prepare(&doc, 48000).unwrap();
        sink.attach(&mut graph, Arc::default(), [(0, 3)]);
        graph.process(&mut [[0.; 2]; 128]);
        assert_eq!(opens.load(Relaxed), 0);
        graph.seek(0);
        sink.set_playing(true);
        graph.process(&mut [[0.; 2]; 128]);
        let deadline = Instant::now() + Duration::from_secs(2);
        while captured.lock().unwrap().is_empty() && Instant::now() < deadline {
            thread::park_timeout(IDLE);
        }
        drop(sink);
        assert_eq!(opens.load(Relaxed), 1);
        assert_eq!(*captured.lock().unwrap(), [0x2092_3c64, 0x2082_3c00]);
    }

    #[test]
    fn mcp_external_midi_keep_preserves_mpe_member_for_note_expression_and_release() {
        let mut voices = Voices::new(0);
        let mut zone = Zone::default();
        let mut captured = Vec::new();
        let mut send = |word| {
            captured.push(word);
            true
        };
        for (note_id, pitch) in [(4, 60), (5, 62)] {
            assert!(voices.deliver(
                event(MidiEventKind::NoteOn {
                    note_id,
                    pitch,
                    velocity: 100.0 / 127.0,
                }),
                1,
                &mut zone,
                &mut send
            ));
        }
        assert!(voices.deliver(
            event(MidiEventKind::Expression {
                note_id: 5,
                pitch: 62,
                dimension: ExpressionDimension::Timbre,
                value: 1.0,
            }),
            1,
            &mut zone,
            &mut send
        ));
        assert!(voices.release(&mut send));
        assert_eq!(
            &captured[..5],
            [
                0x20b0_6500,
                0x20b0_6406,
                0x20b0_060f,
                0x20b0_657f,
                0x20b0_647f
            ]
        );
        assert!(captured.contains(&0x2091_3c64));
        assert!(captured.contains(&0x2092_3e64));
        assert_eq!(
            &captured[captured.len() - 3..],
            [0x20b2_4a7f, 0x2081_3c00, 0x2082_3e00]
        );
    }
}
