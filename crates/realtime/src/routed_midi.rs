// SPDX-License-Identifier: AGPL-3.0-only

//! Lock-free, zero-allocation audio-thread tap for post-FX MIDI routed between tracks
//! (Nota ea4778c2 render/RenderMidiAndSynth.cpp 845, render/RenderBlockLoop.cpp 310).

use std::sync::{
    Arc,
    atomic::{
        AtomicBool, AtomicU64,
        Ordering::{Acquire, Relaxed, Release},
    },
};

use ndms_engine::{Renderer, RoutedMidiEvent};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::GraphStamp;

pub(crate) const ROUTED_MIDI_BUFFER_CAPACITY: usize = 4_096;
const QUEUE_CAPACITY: usize = 16_384;

#[derive(Clone, Copy)]
pub enum RoutedMidiItem {
    Event {
        stamp: GraphStamp,
        routed: RoutedMidiEvent,
    },
    Block {
        stamp: GraphStamp,
        playing: bool,
        start_frame: u64,
        end_frame: u64,
        frames: u32,
        wraps: usize,
    },
}

pub(crate) struct Control {
    items: Consumer<RoutedMidiItem>,
    active: Arc<AtomicBool>,
    dropped: Arc<AtomicU64>,
}

pub(crate) struct Audio {
    items: Producer<RoutedMidiItem>,
    active: Arc<AtomicBool>,
    dropped: Arc<AtomicU64>,
}

pub(crate) fn connect() -> (Control, Audio) {
    let (items_in, items_out) = RingBuffer::new(QUEUE_CAPACITY);
    let active = Arc::new(AtomicBool::new(false));
    let dropped = Arc::new(AtomicU64::new(0));
    (
        Control {
            items: items_out,
            active: Arc::clone(&active),
            dropped: Arc::clone(&dropped),
        },
        Audio {
            items: items_in,
            active,
            dropped,
        },
    )
}

impl Control {
    pub(crate) fn set_active(&mut self, active: bool) {
        if active {
            while self.items.pop().is_ok() {}
            self.dropped.store(0, Relaxed);
            self.active.store(true, Release);
        } else {
            self.active.store(false, Release);
            while self.items.pop().is_ok() {}
        }
    }

    pub(crate) fn poll(&mut self) -> Option<RoutedMidiItem> {
        self.items.pop().ok()
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.dropped.load(Relaxed)
    }
}

impl Audio {
    /// Drain any post-FX routed MIDI events captured during the just-rendered block and recycle
    /// the renderer's pre-allocated buffer (zero allocations and zero locks).
    pub(crate) fn drain(
        &mut self,
        renderer: &mut Renderer,
        stamp: GraphStamp,
        playing: bool,
        start_frame: u64,
        frames: usize,
    ) {
        let mut captured = renderer.take_routed_capture();
        if !captured.enabled() {
            return;
        }
        if self.active.load(Acquire) {
            for &routed in &captured.events {
                let item = RoutedMidiItem::Event { stamp, routed };
                if self.items.push(item).is_err() {
                    self.dropped.fetch_add(1, Relaxed);
                }
            }
            let block = RoutedMidiItem::Block {
                stamp,
                playing,
                start_frame,
                end_frame: renderer.position(),
                frames: frames as u32,
                wraps: captured.wraps,
            };
            if self.items.push(block).is_err() {
                self.dropped.fetch_add(1, Relaxed);
            }
        }
        captured.events.clear();
        captured.wraps = 0;
        renderer.recycle_routed_capture(captured);
    }
}
