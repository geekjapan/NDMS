// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;

use ndms_engine::{
    ControllerReceipts, LIVE_MIDI_CAPACITY, LiveMidiError, LiveMidiEvent, LiveMidiKind,
    MidiWireEvent, Renderer, TrackMap,
};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::GraphStamp;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LiveMidiSubmitError {
    #[error("the live MIDI destination is stale")]
    Stale,
    #[error("the live MIDI queue is full")]
    Full,
    #[error("the audio endpoint is closed")]
    Closed,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LiveMidiStats {
    pub rejected: u64,
    pub stale_batches: u64,
    pub rejected_batches: u64,
}

#[derive(Default)]
struct Loss {
    stale: AtomicU64,
    rejected: AtomicU64,
}

#[derive(Clone, Copy)]
struct Queued {
    stamp: GraphStamp,
    seek: u64,
    size: usize,
    was_current: bool,
    event: LiveMidiEvent,
}

pub(crate) struct LiveControl {
    pending: Producer<Queued>,
    loss: Arc<Loss>,
    rejected: u64,
    pub receipts: Option<Arc<ControllerReceipts>>,
}

impl LiveControl {
    pub fn enqueue(
        &mut self,
        stamp: GraphStamp,
        seek: u64,
        was_current: bool,
        events: &[LiveMidiEvent],
    ) -> Result<(), LiveMidiSubmitError> {
        if events.is_empty() {
            return Ok(());
        }
        let slot = self
            .pending
            .write_chunk_uninit(events.len())
            .map_err(|_| LiveMidiSubmitError::Full)?;
        slot.fill_from_iter(events.iter().copied().map(|event| Queued {
            stamp,
            seek,
            size: events.len(),
            was_current,
            event,
        }));
        Ok(())
    }

    pub fn reject(&mut self) {
        self.rejected = self.rejected.saturating_add(1);
    }

    pub fn stats(&self) -> LiveMidiStats {
        LiveMidiStats {
            rejected: self.rejected,
            stale_batches: self.loss.stale.load(Relaxed),
            rejected_batches: self.loss.rejected.load(Relaxed),
        }
    }
}

/// Where the tracks of an earlier graph sit now.
#[derive(Clone)]
pub(crate) struct Layout {
    /// The last revision with this track order.
    pub until: u64,
    pub tracks: TrackMap,
}

pub(crate) struct LiveAudio {
    pending: Consumer<Queued>,
    loss: Arc<Loss>,
    // The seek that last ended the live voices. Input sent since then still belongs to them.
    reset_seek: u64,
    // Allocate the full batch at connection time. Moving the endpoint to a
    // device thread must not copy a large inline MIDI array onto its stack.
    batch: Box<[LiveMidiEvent]>,
}

impl LiveAudio {
    pub(super) fn take_batch(&mut self) -> Box<[LiveMidiEvent]> {
        std::mem::take(&mut self.batch)
    }

    pub fn count(&self) -> usize {
        self.pending.slots()
    }

    pub fn reset_at(&mut self, seek_version: u64) {
        self.reset_seek = seek_version;
    }

    pub fn drain(
        &mut self,
        active: GraphStamp,
        intent: super::Intent,
        (continued_from, layouts): (Option<GraphStamp>, &[Layout]),
        mut count: usize,
        renderer: &mut Renderer,
    ) {
        let desired = intent.stamp;
        let reset_seek = self.reset_seek;
        let since_reset = |seek: u64| {
            seek.wrapping_sub(reset_seek) <= intent.seek_version.wrapping_sub(reset_seek)
        };
        while count != 0 {
            let Ok(message) = self.pending.peek().copied() else {
                break;
            };
            // A queued graph can wait for retirement space. Decide compatibility only
            // after its incoming MIDI state has either moved to the active graph or reset.
            let awaiting_graph = active < desired
                && since_reset(message.seek)
                && message.stamp.generation == desired.generation
                && message.stamp <= desired;
            if message.size > count
                || awaiting_graph
                || message.size > renderer.live_midi_available()
            {
                break;
            }
            let received = self
                .pending
                .read_chunk(message.size)
                .expect("atomic MIDI batch");
            count -= message.size;
            // An edit keeps the live instruments and inputs, as Nota does.
            // Late releases submitted against an old stamp still need their owner check.
            let continued = active.generation == desired.generation
                && continued_from.is_some_and(|first| {
                    message.stamp.generation == first.generation
                        && (first..=active).contains(&message.stamp)
                });
            let current = active == desired
                && (intent.renders(message.stamp) || message.was_current && continued);
            // Edits may have moved the track since the event was sent.
            let layout = (layouts.iter())
                .find(|layout| continued && message.stamp.revision <= layout.until)
                .map(|layout| &layout.tracks);
            let same_generation = active == desired
                && message.stamp.generation == active.generation
                && message.stamp <= active;
            if !since_reset(message.seek) || !(current || continued || same_generation) {
                received.into_iter().for_each(drop);
                self.loss.stale.fetch_add(1, Relaxed);
                continue;
            }
            let mut accepted = 0;
            for mut entry in received {
                let revision = entry.stamp.revision;
                if let Some(tracks) = layout {
                    let Some(track) = tracks.next(entry.event.track()) else {
                        continue;
                    };
                    entry.event = entry.event.on_track(track);
                }
                let preserve_release =
                    if same_generation && !current && entry.event.is_key_release() {
                        renderer
                            .continued_live_release(entry.event, revision)
                            .unwrap_or(continued)
                    } else {
                        continued && entry.event.releases_hold()
                    };
                if current || preserve_release {
                    self.batch[accepted] = entry.event.at_graph_revision(revision);
                    accepted += 1;
                }
            }
            if accepted < message.size {
                self.loss.stale.fetch_add(1, Relaxed);
            }
            if let Err(LiveMidiError::Destination | LiveMidiError::Full) =
                renderer.queue_live_midi(&self.batch[..accepted])
            {
                self.loss.rejected.fetch_add(1, Relaxed);
            }
        }
    }
}

pub(crate) fn connect(renderer: &Renderer) -> (LiveControl, LiveAudio) {
    let (out, input) = RingBuffer::new(LIVE_MIDI_CAPACITY);
    let loss = Arc::new(Loss::default());
    let empty = LiveMidiEvent::new(MidiWireEvent {
        frame_offset: 0,
        track: 0,
        role: 0,
        channel: 0,
        kind: LiveMidiKind::AllNotesOff,
    });
    (
        LiveControl {
            pending: out,
            loss: Arc::clone(&loss),
            rejected: 0,
            receipts: renderer.controller_receipts(),
        },
        LiveAudio {
            pending: input,
            loss,
            reset_seek: 0,
            batch: vec![empty; LIVE_MIDI_CAPACITY].into_boxed_slice(),
        },
    )
}
