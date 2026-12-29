// SPDX-License-Identifier: AGPL-3.0-only

use ndms_midi::{MidiEvent, MidiEventKind, PedalRoutes};

#[derive(Default)]
pub(crate) struct Pedals {
    down: [PedalRoutes; 2],
}

impl Pedals {
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// A built-in voice engine has one switch for each pedal, shared across channels.
    pub(crate) fn message(&mut self, event: MidiEvent) -> Option<MidiEvent> {
        let (controller, value, addressed) = match event.kind.with_normalized_controller() {
            MidiEventKind::Controller {
                controller, value, ..
            } => (controller, value, false),
            MidiEventKind::AddressedPedal { controller, value } => {
                (controller, ndms_midi::normalized_velocity(value), true)
            }
            _ => return Some(event),
        };
        let slot = match controller {
            64 => 0,
            66 => 1,
            _ => return Some(event),
        };
        self.down[slot]
            .apply(event.channel, addressed, value >= 0.5)
            .0
            .then_some(MidiEvent {
                kind: MidiEventKind::controller(controller, value),
                ..event
            })
    }
}
