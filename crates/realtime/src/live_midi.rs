// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;

use ndms_engine::{
    ControllerReceipts, LIVE_MIDI_CAPACITY, LiveMidiError, LiveMidiEvent, LiveMidiKind,
    MidiWireEvent, Renderer,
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

pub(crate) struct LiveAudio {
    pending: Consumer<Queued>,
    loss: Arc<Loss>,
    batch: [LiveMidiEvent; LIVE_MIDI_CAPACITY],
}

impl LiveAudio {
    pub fn count(&self) -> usize {
        self.pending.slots()
    }

    pub fn drain(
        &mut self,
        active: GraphStamp,
        desired: GraphStamp,
        seek: u64,
        mut count: usize,
        renderer: &mut Renderer,
    ) {
        while count != 0 {
            let Ok(message) = self.pending.peek().copied() else {
                break;
            };
            if message.size > count || (message.stamp == desired && active < desired) {
                break;
            }
            let received = self
                .pending
                .read_chunk(message.size)
                .expect("atomic MIDI batch");
            count -= message.size;
            if message.stamp != desired || message.stamp != active || message.seek != seek {
                received.into_iter().for_each(drop);
                self.loss.stale.fetch_add(1, Relaxed);
                continue;
            }
            let batch = &mut self.batch[..message.size];
            for (event, entry) in batch.iter_mut().zip(received) {
                *event = entry.event;
            }
            if let Err(LiveMidiError::Destination | LiveMidiError::Full) =
                renderer.queue_live_midi(batch)
            {
                self.loss.rejected.fetch_add(1, Relaxed);
            }
        }
    }
}

pub(crate) fn connect(renderer: &Renderer) -> (LiveControl, LiveAudio) {
    let (out, input) = RingBuffer::new(LIVE_MIDI_CAPACITY);
    let loss = Arc::new(Loss::default());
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
            batch: [LiveMidiEvent::new(MidiWireEvent {
                frame_offset: 0,
                track: 0,
                role: 0,
                channel: 0,
                kind: LiveMidiKind::AllNotesOff,
            }); LIVE_MIDI_CAPACITY],
        },
    )
}
