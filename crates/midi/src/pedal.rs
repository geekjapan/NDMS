// SPDX-License-Identifier: AGPL-3.0-only

/// The default route and explicit channel 1 are distinct sources for one physical MIDI channel.
#[derive(Clone, Copy, Default)]
pub struct PedalRoutes(u32);

impl PedalRoutes {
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
        let physical_channel = channel_bit | if channel == 0 { alias_bit } else { 0 };
        (
            before != (self.0 != 0),
            down || self.0 & physical_channel == 0,
        )
    }
}
