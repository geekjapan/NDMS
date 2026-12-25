// SPDX-License-Identifier: AGPL-3.0-only

use ndms_midi::{MidiEvent, MidiEventKind};

#[derive(Default)]
pub(crate) struct Pedals {
    down: [u16; 2],
}

impl Pedals {
    pub(crate) fn clear(&mut self) {
        self.down = [0; 2];
    }

    /// A built-in voice engine has one switch for each pedal, shared across channels.
    pub(crate) fn deliver(&mut self, event: MidiEvent) -> bool {
        let MidiEventKind::ControlChange { controller, value } = event.kind else {
            return true;
        };
        let slot = match controller {
            64 => 0,
            66 => 1,
            _ => return true,
        };
        if event.channel >= 16 {
            return false;
        }
        let previous = self.down[slot];
        let channel = 1 << event.channel;
        if value >= 64 {
            self.down[slot] |= channel;
        } else {
            self.down[slot] &= !channel;
        }
        (previous != 0) != (self.down[slot] != 0)
    }
}
