// SPDX-License-Identifier: AGPL-3.0-only
// MIDI wire behavior follows Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

mod voices;

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::*},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use ndms_engine::{ExternalMidiClock, ExternalMidiEvent, ExternalMidiOutput};
use rtrb::{Consumer, Producer, RingBuffer};

use super::{MidiEvent, MidiOutput};
use voices::Voices;

const IDLE: Duration = Duration::from_millis(1);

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
}

struct Source {
    queue: Producer<Timed>,
    epoch: Arc<AtomicU64>,
    gate: Arc<Gate>,
}

impl ExternalMidiOutput for Source {
    fn submit(&mut self, events: &[ExternalMidiEvent], sample_rate: f64) {
        if events.is_empty()
            || !(sample_rate > 0.0 && sample_rate <= f64::from(u32::MAX))
            || !self.gate.enabled.load(Acquire)
            || self.gate.stop.load(Relaxed)
            || self.gate.failed.load(Relaxed)
        {
            return;
        }
        let start = Instant::now();
        let epoch = self.epoch.load(Acquire);
        for &event in events {
            let due = start + ExternalMidiClock::event_delay(event.frame_offset, sample_rate);
            if self.queue.push(Timed { epoch, due, event }).is_err() {
                // Missing a release must not leave an already sounding note running.
                self.flush();
                break;
            }
        }
    }

    fn flush(&mut self) {
        self.epoch.fetch_add(1, Release);
    }
}

struct Route {
    queue: Consumer<Timed>,
    epoch: Arc<AtomicU64>,
    seen: u64,
    pending: Option<Timed>,
    voices: Voices,
}

impl Route {
    fn next(&mut self, now: Instant) -> Option<Timed> {
        for _ in 0..256 {
            let message = self.pending.take().or_else(|| self.queue.pop().ok())?;
            if self.seen != message.epoch {
                continue;
            }
            if message.due > now {
                self.pending = Some(message);
                return None;
            }
            return Some(message);
        }
        None
    }

    fn release(&mut self, send: &mut impl FnMut(u32) -> bool) -> bool {
        self.pending = None;
        self.voices.release(send)
    }
}

/// Owns a worker for the exact output approved by the desktop owner.
pub struct ExternalMidiSink {
    worker: Option<JoinHandle<()>>,
    gate: Arc<Gate>,
    epochs: Vec<Arc<AtomicU64>>,
}

impl ExternalMidiSink {
    pub fn start(
        id: i32,
        renderer: &mut ndms_engine::Renderer,
        routes: impl IntoIterator<Item = (usize, u8)>,
    ) -> std::io::Result<Option<Self>> {
        let gate = Arc::new(Gate::default());
        let mut epochs = Vec::new();
        let mut ready = Vec::new();
        for (track, channel) in routes
            .into_iter()
            .filter(|(_, channel)| *channel <= 16)
            .take(32)
        {
            let epoch = Arc::new(AtomicU64::new(0));
            let (queue, consumer) = RingBuffer::new(4096);
            let source = Source {
                queue,
                epoch: epoch.clone(),
                gate: gate.clone(),
            };
            if renderer.connect_external_midi(track, Box::new(source)) {
                epochs.push(epoch.clone());
                ready.push(Route {
                    queue: consumer,
                    epoch,
                    seen: 0,
                    pending: None,
                    voices: Voices::new(channel),
                });
            }
        }
        if ready.is_empty() {
            return Ok(None);
        }
        let worker_gate = gate.clone();
        let worker = thread::Builder::new()
            .name("ndms-midi-output".into())
            .spawn(move || {
                dispatch(ready, &worker_gate, || {
                    let mut port = MidiOutput::open(id).ok()?;
                    Some(move |word| {
                        MidiEvent::new(0, &[word]).is_ok_and(|event| port.send(event).is_ok())
                    })
                });
            })?;
        Ok(Some(Self {
            worker: Some(worker),
            gate,
            epochs,
        }))
    }

    pub fn set_playing(&self, playing: bool) {
        if self.gate.enabled.swap(playing, AcqRel) && !playing {
            for epoch in &self.epochs {
                epoch.fetch_add(1, Release);
            }
        }
    }

    pub fn failed(&self) -> bool {
        self.gate.failed.load(Acquire)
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

fn dispatch<SendWord: FnMut(u32) -> bool>(
    mut routes: Vec<Route>,
    gate: &Gate,
    open: impl FnOnce() -> Option<SendWord>,
) {
    let mut open = Some(open);
    let mut output = None;
    let mut configured = false;
    // Member channels belong to the shared physical port. Fixed routes reserve their channel.
    let fixed = routes
        .iter()
        .filter_map(|route| route.voices.fixed)
        .fold(1_u16, |mask, channel| mask | (1 << channel));
    let mut healthy = true;
    while !gate.stop.load(Acquire) && healthy {
        let now = Instant::now();
        for index in 0..routes.len() {
            let (before, group) = routes.split_at_mut(index);
            let (route, after) = group.split_first_mut().unwrap();
            let epoch = route.epoch.load(Acquire);
            if epoch != route.seen || !gate.enabled.load(Acquire) {
                if let Some(send) = &mut output {
                    healthy &= route.release(send);
                }
                route.seen = epoch;
            }
            for _ in 0..256 {
                if !healthy || !gate.enabled.load(Acquire) || gate.stop.load(Acquire) {
                    break;
                }
                let Some(message) = route.next(now) else {
                    break;
                };
                if route.epoch.load(Acquire) != message.epoch {
                    break;
                }
                if let Some(connect) = open.take() {
                    output = connect();
                }
                let Some(send) = &mut output else {
                    healthy = false;
                    break;
                };
                let occupied = before
                    .iter()
                    .chain(after.iter())
                    .fold(fixed, |mask, other| mask | other.voices.members());
                healthy &= route
                    .voices
                    .deliver(message.event, occupied, &mut configured, send);
            }
        }
        thread::park_timeout(IDLE);
    }
    if let Some(send) = &mut output {
        for route in &mut routes {
            route.release(send);
        }
    }
    gate.failed.store(!healthy, Release);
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
            epoch: Arc::new(AtomicU64::new(0)),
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
        let gate = Arc::new(Gate::default());
        let captured = Mutex::new(Vec::new());
        let opens = AtomicU64::new(0);
        let (queue, consumer) = RingBuffer::new(4);
        let epoch = Arc::new(AtomicU64::new(0));
        let mut source = Source {
            queue,
            epoch: epoch.clone(),
            gate: gate.clone(),
        };
        let note = event(MidiEventKind::NoteOn {
            note_id: 3,
            pitch: 60,
            velocity: 100.0 / 127.0,
        });
        source.submit(&[note], 48_000.0);
        let route = Route {
            queue: consumer,
            epoch,
            seen: 0,
            pending: None,
            voices: Voices::new(3),
        };
        thread::scope(|scope| {
            let handle = scope.spawn(|| {
                dispatch(vec![route], &gate, || {
                    opens.fetch_add(1, Relaxed);
                    Some(|word| {
                        captured.lock().unwrap().push(word);
                        true
                    })
                });
            });
            assert_eq!(opens.load(Relaxed), 0);
            gate.enabled.store(true, Release);
            source.submit(&[note], 48_000.0);
            let deadline = Instant::now() + Duration::from_secs(2);
            while captured.lock().unwrap().is_empty() && Instant::now() < deadline {
                thread::park_timeout(IDLE);
            }
            gate.stop.store(true, Release);
            handle.thread().unpark();
            handle.join().unwrap();
        });
        assert_eq!(opens.load(Relaxed), 1);
        assert_eq!(captured.into_inner().unwrap(), [0x2092_3c64, 0x2082_3c00]);
    }

    #[test]
    fn mcp_external_midi_keep_preserves_mpe_member_for_note_expression_and_release() {
        let mut voices = Voices::new(0);
        let mut configured = false;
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
                &mut configured,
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
            &mut configured,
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
