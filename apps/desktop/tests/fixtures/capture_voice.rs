// SPDX-License-Identifier: AGPL-3.0-only
// Offline VST2 probe for the desktop's isolated capture path.

use std::sync::Arc;
use vst::{
    api::{Events, Supported},
    buffer::AudioBuffer,
    event::Event,
    host::OpCode,
    plugin::{CanDo, Category, HostCallback, Info, Plugin, PluginParameters},
    util::AtomicFloat,
};

struct Gain(AtomicFloat);

impl PluginParameters for Gain {
    fn set_parameter(&self, _: i32, value: f32) {
        self.0.set(value);
    }

    fn get_parameter(&self, _: i32) -> f32 {
        self.0.get()
    }
}

struct Capture {
    host: HostCallback,
    gain: Arc<Gain>,
    active: bool,
    notes: [Option<bool>; 64],
}

impl Plugin for Capture {
    fn new(host: HostCallback) -> Self {
        Self {
            host,
            gain: Arc::new(Gain(AtomicFloat::new(0.5))),
            active: false,
            notes: [None; 64],
        }
    }

    fn get_info(&self) -> Info {
        Info {
            name: "Capture".into(),
            unique_id: i32::from_be_bytes(*b"NCAP"),
            category: Category::Synth,
            inputs: 0,
            outputs: 2,
            parameters: 1,
            ..Default::default()
        }
    }

    fn can_do(&self, request: CanDo) -> Supported {
        match request {
            CanDo::ReceiveEvents | CanDo::ReceiveMidiEvent => Supported::Yes,
            _ => Supported::Maybe,
        }
    }

    fn get_parameter_object(&mut self) -> Arc<dyn PluginParameters> {
        self.gain.clone()
    }

    fn process_events(&mut self, events: &Events) {
        for event in events.events() {
            if let Event::Midi(note) = event {
                if matches!(note.data[0] & 0xf0, 0x80 | 0x90) {
                    self.notes[note.delta_frames as usize] =
                        Some(note.data[0] & 0xf0 == 0x90 && note.data[2] > 0);
                }
            }
        }
    }

    fn process(&mut self, buffer: &mut AudioBuffer<f32>) {
        let level = self.host.raw_callback().unwrap()(
            self.host.raw_effect(),
            OpCode::GetCurrentProcessLevel as i32,
            0,
            0,
            std::ptr::null_mut(),
            0.,
        );
        let amplitude = self.gain.0.get();
        // Deliberately exceed the host deadline only on the saved fault preset.
        if amplitude == 0.875 && level == 4 {
            std::thread::sleep(std::time::Duration::from_secs(10));
        }
        let value = if level == 4 { -amplitude } else { amplitude };
        let frames = buffer.samples();
        let (_, mut output) = buffer.split();
        for i in 0..frames {
            if let Some(on) = self.notes[i].take() {
                self.active = on;
            }
            output[0][i] = if self.active { value } else { 0. };
            output[1][i] = output[0][i];
        }
    }
}

vst::plugin_main!(Capture);
