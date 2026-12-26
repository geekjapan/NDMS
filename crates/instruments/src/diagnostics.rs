// SPDX-License-Identifier: AGPL-3.0-only

//! A device-free terminal sink for inspecting the production segmented instrument driver.

use std::sync::{Arc, Mutex};

use ndms_midi::MidiEvent;

use crate::{Instrument, VoiceEngine};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Delivery {
    Event(MidiEvent),
    Render(usize),
}

#[derive(Clone, Default)]
pub struct Trace(Arc<Mutex<Vec<Delivery>>>);

impl Trace {
    pub fn results(&self) -> Option<Vec<Delivery>> {
        Some(self.0.lock().ok()?.clone())
    }
}

struct TraceVoice(Trace);

impl VoiceEngine for TraceVoice {
    fn event(&mut self, event: &MidiEvent) {
        if let Ok(mut trace) = self.0.0.lock() {
            trace.push(Delivery::Event(*event));
        }
    }

    fn render(&mut self, output: &mut [[f32; 2]]) {
        if let Ok(mut trace) = self.0.0.lock() {
            trace.push(Delivery::Render(output.len()));
        }
        output.fill([0.0; 2]);
    }

    fn reset(&mut self) {}

    fn tail_frames(&self) -> u64 {
        0
    }
}

pub fn instrument() -> (Instrument, Trace) {
    let output = Trace::default();
    let instrument = Instrument {
        device: Some(Box::new(TraceVoice(output.clone()))),
        actions: None,
        scope: None,
        pedals: Default::default(),
    };
    (instrument, output)
}
