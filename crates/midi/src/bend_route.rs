// SPDX-License-Identifier: AGPL-3.0-only
// NoteBendRoute, MidiTypes.h and MidiClip.h at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use std::num::NonZeroU32;

/// Playback routing stored in the first value of a note's bendRoute curve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BendRoute(NonZeroU32);

impl BendRoute {
    pub fn new(channel: u8, range: u8, controller: Option<u8>) -> Option<Self> {
        if channel > 16 || !(1..=96).contains(&range) || controller.is_some_and(|cc| cc > 119) {
            return None;
        }
        let cc = controller.map_or(0, |cc| u32::from(cc) + 1);
        NonZeroU32::new(u32::from(channel) | (u32::from(range) << 5) | (cc << 12)).map(Self)
    }

    pub fn from_packed(value: u32) -> Option<Self> {
        let cc = u8::try_from(value >> 12).ok()?.checked_sub(1);
        Self::new((value & 31) as u8, ((value >> 5) & 127) as u8, cc)
    }

    /// The output picker excludes bank selection, switches and parameter selection.
    pub fn selectable(self) -> bool {
        !matches!(
            self.controller(),
            Some(0 | 6 | 32 | 38 | 64..=69 | 96..=101)
        )
    }

    /// Change range and controller without moving an already sounding key.
    pub fn with_bend_target(self, target: Self) -> Self {
        Self::new(self.channel(), target.range(), target.controller()).unwrap()
    }

    pub fn packed(self) -> u32 {
        self.0.get()
    }

    /// Zero allocates an MPE member. Fixed channels are numbered 1 through 16.
    pub fn channel(self) -> u8 {
        (self.packed() & 31) as u8
    }

    pub fn range(self) -> u8 {
        ((self.packed() >> 5) & 127) as u8
    }

    /// None selects the pitch wheel.
    pub fn controller(self) -> Option<u8> {
        ((self.packed() >> 12) as u8).checked_sub(1)
    }
}
