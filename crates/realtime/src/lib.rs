// SPDX-License-Identifier: AGPL-3.0-only

#![forbid(unsafe_code)]

use std::any::Any;
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::Ordering::{Acquire, Release, SeqCst};
use std::sync::atomic::{AtomicBool, AtomicU64};

use ndms_engine::Renderer;
use rtrb::{Consumer, Producer, RingBuffer};

const GRAPH_QUEUE_CAPACITY: usize = 4;
const SCRATCH_FRAMES: usize = 128;

/// Project generation and revision, ordered by generation first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct GraphStamp {
    pub generation: u64,
    pub revision: u64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Snapshot {
    pub stamp: GraphStamp,
    pub position: u64,
    pub sample_rate: u32,
    pub playing: bool,
    pub peak: [f32; 2],
    pub rejected: u64,
    /// A panic stopped the endpoint. Rebuild the endpoint to resume.
    pub faulted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PublishError {
    #[error("graph stamp must be newer than the last published stamp")]
    Stale,
    #[error("the audio graph queue is full")]
    Full,
    #[error("graph sample rate does not match the audio endpoint")]
    SampleRateMismatch,
    #[error("the audio endpoint is closed")]
    Closed,
}

struct Graph {
    stamp: GraphStamp,
    renderer: Renderer,
}

enum Retired {
    Graph(Graph),
    Panic(Box<dyn Any + Send>),
}

/// Single writer. A read either observes one complete update or defers to the next block.
struct Mailbox<const N: usize> {
    sequence: AtomicU64,
    words: [AtomicU64; N],
}

impl<const N: usize> Mailbox<N> {
    fn new(words: [u64; N]) -> Self {
        Self {
            sequence: AtomicU64::new(0),
            words: words.map(AtomicU64::new),
        }
    }

    fn write(&self, words: [u64; N]) {
        let sequence = self.sequence.load(SeqCst);
        self.sequence.store(sequence.wrapping_add(1), SeqCst);
        for (word, value) in self.words.iter().zip(words) {
            word.store(value, SeqCst);
        }
        self.sequence.store(sequence.wrapping_add(2), SeqCst);
    }

    fn read(&self) -> Option<[u64; N]> {
        let sequence = self.sequence.load(SeqCst);
        if sequence & 1 != 0 {
            return None;
        }
        let words = std::array::from_fn(|index| self.words[index].load(SeqCst));
        (sequence == self.sequence.load(SeqCst)).then_some(words)
    }
}

#[derive(Clone, Copy)]
struct Intent {
    generation: u64,
    seek_version: u64,
    frame: u64,
    playing: bool,
}

impl Intent {
    fn words(self) -> [u64; 4] {
        [
            self.generation,
            self.seek_version,
            self.frame,
            self.playing.into(),
        ]
    }
}

struct Shared {
    intent: Mailbox<4>,
    snapshot: Mailbox<7>,
    control_alive: AtomicBool,
    accepting_graphs: AtomicBool,
}

/// Keep the control handle alive until the audio stream has been dropped, then reclaim on
/// the control thread. The audio endpoint and both queues are prepared by this call.
pub fn connect(renderer: Renderer, stamp: GraphStamp) -> (Control, AudioEndpoint) {
    let (pending_out, pending_in) = RingBuffer::new(GRAPH_QUEUE_CAPACITY);
    // One extra slot for a panic payload and one for the active graph at shutdown.
    let (retired_out, retired_in) = RingBuffer::new(GRAPH_QUEUE_CAPACITY + 2);
    let position = renderer.position();
    let sample_rate = renderer.sample_rate();
    let intent = Intent {
        generation: stamp.generation,
        seek_version: 0,
        frame: position,
        playing: false,
    };
    let shared = Arc::new(Shared {
        intent: Mailbox::new(intent.words()),
        snapshot: Mailbox::new([stamp.generation, stamp.revision, position, 0, 0, 0, 0]),
        control_alive: AtomicBool::new(true),
        accepting_graphs: AtomicBool::new(true),
    });
    (
        Control {
            pending: pending_out,
            retired: retired_in,
            shared: Arc::clone(&shared),
            last_published: stamp,
            intent,
            rejected: 0,
            sample_rate,
            cached: Cell::new(Snapshot {
                stamp,
                position,
                sample_rate,
                playing: false,
                peak: [0.0; 2],
                rejected: 0,
                faulted: false,
            }),
        },
        AudioEndpoint {
            pending: pending_in,
            retired: retired_out,
            active: Some(Graph { stamp, renderer }),
            shared,
            seek_version: 0,
            playing: false,
            faulted: false,
        },
    )
}

/// The single producer. Prepare renderers, publish edits and reclaim graphs on this thread.
pub struct Control {
    pending: Producer<Graph>,
    retired: Consumer<Retired>,
    shared: Arc<Shared>,
    last_published: GraphStamp,
    intent: Intent,
    rejected: u64,
    sample_rate: u32,
    cached: Cell<Snapshot>,
}

impl Control {
    /// Queue a prepared graph. A new generation resets the transport. Rejected graphs are
    /// dropped here, and the caller can retry the same stamp with a newly prepared renderer.
    pub fn publish(&mut self, stamp: GraphStamp, renderer: Renderer) -> Result<(), PublishError> {
        let result = if !self.shared.accepting_graphs.load(Acquire) {
            Err(PublishError::Closed)
        } else if stamp <= self.last_published {
            Err(PublishError::Stale)
        } else if renderer.sample_rate() != self.sample_rate {
            Err(PublishError::SampleRateMismatch)
        } else {
            self.pending
                .push(Graph { stamp, renderer })
                .map_err(|_| PublishError::Full)
        };

        match result {
            Ok(()) => {
                self.last_published = stamp;
                if stamp.generation != self.intent.generation {
                    self.intent.generation = stamp.generation;
                    self.stop();
                }
            }
            Err(_) => self.rejected = self.rejected.saturating_add(1),
        }
        result
    }

    pub fn play(&mut self) {
        self.intent.playing = true;
        self.shared.intent.write(self.intent.words());
    }

    /// Stop and rewind at the next block boundary, even when the graph queue is full.
    pub fn stop(&mut self) {
        self.intent.playing = false;
        self.seek(0);
    }

    pub fn seek(&mut self, frame: u64) {
        self.intent.frame = frame;
        self.intent.seek_version = self.intent.seek_version.wrapping_add(1);
        self.shared.intent.write(self.intent.words());
    }

    /// Return the latest complete audio block, or the previous one during an update.
    pub fn snapshot(&self) -> Snapshot {
        let mut snapshot = self.cached.get();
        if let Some(
            [
                generation,
                revision,
                position,
                left,
                right,
                playing,
                faulted,
            ],
        ) = self.shared.snapshot.read()
        {
            snapshot = Snapshot {
                stamp: GraphStamp {
                    generation,
                    revision,
                },
                position,
                sample_rate: self.sample_rate,
                playing: playing != 0,
                peak: [f32::from_bits(left as u32), f32::from_bits(right as u32)],
                rejected: self.rejected,
                faulted: faulted != 0,
            };
            self.cached.set(snapshot);
        }
        snapshot.rejected = self.rejected;
        snapshot
    }

    /// Destroy returned graphs on the control thread and report how many were dropped.
    pub fn reclaim(&mut self) -> usize {
        let mut count = 0;
        while let Ok(retired) = self.retired.pop() {
            match retired {
                Retired::Graph(graph) => {
                    drop(graph);
                    count += 1;
                }
                Retired::Panic(payload) => drop(payload),
            }
        }
        count
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        self.shared.control_alive.store(false, Release);
    }
}

/// Single consumer owned by the audio callback. Move it to the device before playback.
pub struct AudioEndpoint {
    pending: Consumer<Graph>,
    retired: Producer<Retired>,
    active: Option<Graph>,
    shared: Arc<Shared>,
    seek_version: u64,
    playing: bool,
    faulted: bool,
}

impl AudioEndpoint {
    pub fn process(&mut self, output: &mut [[f32; 2]]) {
        self.begin_block();
        let mut peak = [0.0; 2];
        self.render_frames(output, &mut peak);
        self.end_block(peak);
    }

    pub fn process_interleaved(&mut self, output: &mut [f32], channels: usize) {
        self.process_interleaved_with(output, channels, |sample| sample);
    }

    /// The converter runs in the audio callback and must be realtime-safe.
    /// Mono averages the stereo pair. Other layouts receive the pair in channels 0 and 1.
    pub fn process_interleaved_with<T: Copy>(
        &mut self,
        output: &mut [T],
        channels: usize,
        mut convert: impl FnMut(f32) -> T,
    ) {
        self.begin_block();
        let silence = convert(0.0);
        let mut peak = [0.0; 2];

        if self.playing && channels != 0 {
            let mut scratch = [[0.0; 2]; SCRATCH_FRAMES];
            for chunk in output.chunks_mut(channels.saturating_mul(SCRATCH_FRAMES)) {
                let frames = &mut scratch[..chunk.len() / channels];
                self.render_frames(frames, &mut peak);
                if self.faulted {
                    output.fill(silence);
                    peak = [0.0; 2];
                    break;
                }
                let mut interleaved = chunk.chunks_exact_mut(channels);
                for ([left, right], device_frame) in frames.iter().zip(&mut interleaved) {
                    if channels == 1 {
                        device_frame[0] = convert(0.5 * left + 0.5 * right);
                    } else {
                        device_frame[0] = convert(*left);
                        device_frame[1] = convert(*right);
                        device_frame[2..].fill(silence);
                    }
                }
                interleaved.into_remainder().fill(silence);
            }
        } else {
            output.fill(silence);
        }
        self.end_block(peak);
    }

    fn begin_block(&mut self) {
        if self.faulted || !self.shared.control_alive.load(Acquire) {
            self.playing = false;
            return;
        }
        for _ in 0..GRAPH_QUEUE_CAPACITY {
            if self.retired.slots() <= 2 {
                break;
            }
            let Ok(slot) = self.retired.write_chunk_uninit(1) else {
                break;
            };
            let Ok(graph) = self.pending.pop() else {
                break;
            };
            let current = self.active.as_ref().expect("active graph");
            let position = if current.stamp.generation == graph.stamp.generation {
                current.renderer.position()
            } else {
                self.playing = false;
                0
            };
            slot.fill_from_iter(self.active.replace(graph).map(Retired::Graph));
            if !self.run_renderer(|renderer| renderer.seek(position)) {
                return;
            }
        }

        let current_generation = self.active.as_ref().expect("active graph").stamp.generation;
        if let Some([generation, seek_version, frame, playing]) = self.shared.intent.read() {
            if generation == current_generation {
                if self.seek_version != seek_version {
                    if !self.run_renderer(|renderer| renderer.seek(frame)) {
                        return;
                    }
                    self.seek_version = seek_version;
                }
                self.playing = playing != 0;
            } else if generation > current_generation {
                // The previous project waits in silence while the new graph is queued.
                self.playing = false;
            }
        }
    }

    fn render_frames(&mut self, frames: &mut [[f32; 2]], peak: &mut [f32; 2]) {
        if !self.playing || !self.run_renderer(|renderer| renderer.process(frames)) {
            frames.fill([0.0; 2]);
            return;
        }

        sanitize_and_measure(frames, peak);
    }

    fn run_renderer(&mut self, run: impl FnOnce(&mut Renderer)) -> bool {
        let graph = self.active.as_mut().expect("active graph");
        let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run(&mut graph.renderer);
        })) else {
            return true;
        };

        self.faulted = true;
        self.playing = false;
        self.shared.accepting_graphs.store(false, Release);
        // The exchange loop leaves a slot for this payload and another for teardown.
        self.retired
            .write_chunk_uninit(1)
            .expect("reserved panic retirement slot")
            .fill_from_iter([Retired::Panic(payload)]);
        false
    }

    fn end_block(&self, peak: [f32; 2]) {
        let graph = self.active.as_ref().expect("active graph");
        self.shared.snapshot.write([
            graph.stamp.generation,
            graph.stamp.revision,
            graph.renderer.position(),
            peak[0].to_bits().into(),
            peak[1].to_bits().into(),
            self.playing.into(),
            self.faulted.into(),
        ]);
    }
}

fn sanitize_and_measure(frames: &mut [[f32; 2]], peak: &mut [f32; 2]) {
    for frame in frames {
        for (sample, peak) in frame.iter_mut().zip(peak.iter_mut()) {
            if !sample.is_finite() {
                *sample = 0.0;
            }
            *peak = peak.max(sample.abs());
        }
    }
}

impl Drop for AudioEndpoint {
    fn drop(&mut self) {
        self.retired
            .write_chunk_uninit(1)
            .expect("reserved graph teardown slot")
            .fill_from_iter(self.active.take().map(Retired::Graph));
        self.shared.accepting_graphs.store(false, Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_nonfinite_samples_before_metering_and_output() {
        let mut frames = [
            [f32::NAN, 0.75],
            [f32::INFINITY, f32::NEG_INFINITY],
            [-0.5, 0.25],
        ];
        let mut peak = [0.0; 2];
        sanitize_and_measure(&mut frames, &mut peak);
        assert_eq!(frames, [[0.0, 0.75], [0.0, 0.0], [-0.5, 0.25]]);
        assert_eq!(peak, [0.5, 0.75]);
    }

    #[test]
    fn a_renderer_panic_mutes_and_retires_its_payload() {
        struct PanicPayload(Arc<AtomicBool>);
        impl Drop for PanicPayload {
            fn drop(&mut self) {
                self.0.store(true, Release);
            }
        }

        let document = ndms_project::ProjectDocument::new();
        let stamp = GraphStamp {
            generation: 0,
            revision: 0,
        };
        let (mut control, mut audio) =
            connect(Renderer::prepare(&document, 48_000).unwrap(), stamp);
        let dropped = Arc::new(AtomicBool::new(false));
        let payload = PanicPayload(Arc::clone(&dropped));
        assert!(!audio.run_renderer(|_| std::panic::panic_any(payload)));
        assert!(!dropped.load(Acquire));
        control.play();
        let mut output = [[1.0; 2]; 128];
        audio.process(&mut output);
        assert_eq!(output, [[0.0; 2]; 128]);
        assert!(control.snapshot().faulted);
        assert!(!control.snapshot().playing);
        assert_eq!(
            control.publish(
                GraphStamp {
                    revision: 1,
                    ..stamp
                },
                Renderer::prepare(&document, 48_000).unwrap(),
            ),
            Err(PublishError::Closed)
        );
        control.reclaim();
        assert!(dropped.load(Acquire));
    }
}
