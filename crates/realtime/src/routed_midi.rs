// SPDX-License-Identifier: AGPL-3.0-only
//! What tracks send to the tracks that listen to them, for a take that records it.

use std::sync::{
    Arc,
    atomic::{
        AtomicU64,
        Ordering::{Acquire, Relaxed, Release},
    },
};

use ndms_engine::{MidiWireEvent, Renderer};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::GraphStamp;

const QUEUE_CAPACITY: usize = 8_192;
/// More than one render of at most `MIX_FRAMES` frames sends in practice.
const RENDER_CAPACITY: usize = 4_096;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoutedMidi {
    /// Frames that the endpoint rendered before this, count-ins included. It never goes back.
    pub clock: u64,
    pub kind: RoutedMidiKind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RoutedMidiKind {
    /// The tracks of the following events are indices in this graph.
    Graph(GraphStamp),
    /// The transport starts, jumped or wrapped, and rolls on from this song frame.
    Rolling {
        frame: u64,
        /// What song loop wraps have taken off the transport so far, as in `Snapshot`.
        looped: u64,
    },
    Stopped,
    /// Clips lose their notes and controllers here, except for what follows on this clock.
    Restarted,
    /// The armed rolling take begins at this song frame.
    Take {
        frame: u64,
    },
    /// What a source track sends after its MIDI effects, at a song frame while rolling.
    Event {
        frame: Option<u64>,
        event: MidiWireEvent,
    },
}

#[derive(Default)]
struct Progress {
    through: AtomicU64,
    lost: AtomicU64,
}

/// The control thread's end. Read it often, even while nothing is recorded.
pub struct RoutedMidiInput {
    queue: Consumer<RoutedMidi>,
    progress: Arc<Progress>,
}

impl RoutedMidiInput {
    /// Hand over everything that arrived. The result is the clock up to which nothing is missing.
    pub fn read(&mut self, mut receive: impl FnMut(RoutedMidi)) -> u64 {
        let through = self.progress.through.load(Acquire);
        while let Ok(item) = self.queue.pop() {
            receive(item);
        }
        through
    }

    /// Items dropped because they were not read in time.
    pub fn lost(&self) -> u64 {
        self.progress.lost.load(Relaxed)
    }
}

pub(crate) struct Audio {
    queue: Producer<RoutedMidi>,
    progress: Arc<Progress>,
    clock: u64,
    stamp: Option<GraphStamp>,
    playing: bool,
    next_frame: u64,
}

pub(crate) fn connect() -> (RoutedMidiInput, Audio) {
    let (queue, receive) = RingBuffer::new(QUEUE_CAPACITY);
    let progress = Arc::new(Progress::default());
    (
        RoutedMidiInput {
            queue: receive,
            progress: Arc::clone(&progress),
        },
        Audio {
            queue,
            progress,
            clock: 0,
            stamp: None,
            playing: false,
            next_frame: 0,
        },
    )
}

/// Prepare a graph on the control thread. One without connections sends nothing.
pub(crate) fn prepare(renderer: &mut Renderer) -> bool {
    renderer.reserve_routed_sources(RENDER_CAPACITY).is_ok()
}

impl Audio {
    fn push(&mut self, clock: u64, kind: RoutedMidiKind) {
        if self.queue.push(RoutedMidi { clock, kind }).is_err() {
            self.lose();
        }
    }

    pub(crate) fn lose(&self) {
        self.progress.lost.fetch_add(1, Relaxed);
    }

    /// Report the graph and the transport as the next frame finds them.
    pub(crate) fn begin(
        &mut self,
        renderer: &mut Renderer,
        stamp: GraphStamp,
        playing: bool,
        looped: u64,
    ) {
        if self.stamp != Some(stamp) {
            self.stamp = Some(stamp);
            self.push(self.clock, RoutedMidiKind::Graph(stamp));
        }
        let frame = renderer.position();
        if playing && (!self.playing || frame != self.next_frame) {
            self.push(self.clock, RoutedMidiKind::Rolling { frame, looped });
        } else if !playing && self.playing {
            self.push(self.clock, RoutedMidiKind::Stopped);
        }
        self.playing = playing;
        self.next_frame = frame;
        if renderer.take_routed_restart() {
            self.push(self.clock, RoutedMidiKind::Restarted);
        }
    }

    pub(crate) fn take_started(&mut self, frame: u64) {
        self.push(self.clock, RoutedMidiKind::Take { frame });
    }

    /// Pass on what the renderer sent in the frames that it just rendered.
    pub(crate) fn rendered(&mut self, renderer: &mut Renderer, frames: usize) {
        if self.playing {
            self.next_frame += frames as u64;
        }
        let mut capture = renderer.take_routed_capture();
        if capture.enabled() {
            for captured in &capture.events {
                let kind = RoutedMidiKind::Event {
                    frame: self.playing.then_some(captured.frame),
                    event: MidiWireEvent {
                        frame_offset: 0,
                        ..captured.event
                    },
                };
                self.push(self.clock + u64::from(captured.event.frame_offset), kind);
            }
            if capture.lost {
                self.lose();
            }
            capture.clear();
        }
        renderer.recycle_routed_capture(capture);
        self.clock += frames as u64;
    }

    /// Every item before the clock is in the queue now.
    pub(crate) fn publish(&self) {
        self.progress.through.store(self.clock, Release);
    }
}
