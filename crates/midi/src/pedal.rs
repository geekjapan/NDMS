// SPDX-License-Identifier: AGPL-3.0-only

/// The default route and explicit channel 1 are distinct sources for one physical MIDI channel.
#[derive(Clone, Copy, Default)]
pub struct PedalRoutes(u32);

impl PedalRoutes {
    /// Includes both the default route and explicitly addressed channel 1.
    pub fn held(self, channel: u8) -> bool {
        channel < 16 && self.0 & ((1 << channel) | (u32::from(channel == 0) << 16)) != 0
    }

    /// Return whether the combined pedal changed, and whether the physical wire should send.
    pub fn apply(&mut self, channel: u8, addressed: bool, down: bool) -> (bool, bool) {
        if channel >= 16 {
            return (false, false);
        }
        let before = self.0 != 0;
        let channel_bit = 1 << channel;
        let alias_bit = 1 << 16;
        let bit = if channel == 0 && addressed {
            alias_bit
        } else {
            channel_bit
        };
        if down {
            self.0 |= bit;
        } else {
            self.0 &= !bit;
        }
        (before != (self.0 != 0), down || !self.held(channel))
    }
}
