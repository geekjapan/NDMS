// SPDX-License-Identifier: AGPL-3.0-only
// The instrument source is Nota ea4778c2 CustomDeviceService.InstrumentStarterScript.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

//! A Custom instrument that the user adds in the app starts with this program and plays at
//! once, as in Nota (CustomDeviceCard.cs:52). The approval covers only the device that was
//! added here, and only while its source and its compiled program are the bundled ones.

use std::borrow::Cow;

use ndms_custom::ProgramDigest;
use ndms_session::Command;

use super::DeviceKind;
use super::added::{Known, Place};

/// Two detuned saws through a low-pass filter, with an envelope.
pub(crate) const INSTRUMENT: &str = r#"// A custom instrument: write one voice, Nota plays as many as you ask for.
// Change it and press Apply (Ctrl+S).
export default device({
  kind: "instrument",
  name: "Custom",
  voices: 8,
  params: {
    cutoff: hz(2400, 40, 18000).describe("Filter cutoff"),
    detune: cents(7, 0, 50).describe("How far apart the two saws are"),
    release: ms(300, 5, 4000).describe("How long a note fades after it is let go"),
  },
  voice: {
    process() {
      const env = adsr(note.gate, 5, 200, 0.7, release);
      const spread = cents2ratio(detune);
      const osc = (saw(note.hz * spread) + saw(note.hz / spread)) * 0.25;
      const out = lowpass(osc, smooth(cutoff), 0.7) * env * note.velocity;
      return [out, out];
    },
  },
});"#;
/// The digest of the program that `INSTRUMENT` compiles to.
const PROGRAM: ProgramDigest = ProgramDigest::from_bytes([
    0x5f, 0x48, 0xa3, 0x1a, 0xe2, 0xb7, 0xd0, 0x5b, 0x9e, 0x0e, 0x88, 0xc1, 0x5f, 0x5e, 0xe8, 0xf4,
    0xad, 0x2d, 0xda, 0x4c, 0xc1, 0x8b, 0x72, 0x55, 0xa5, 0x93, 0xf2, 0xf5, 0x27, 0x33, 0x25, 0x1e,
]);
const KIND: i32 = 20;

/// Give each Custom instrument that `commands` add the bundled program.
/// The second value is for [`Approvals::expect_added`](super::Approvals::expect_added).
pub(crate) fn fill(commands: &[Command]) -> (Cow<'_, [Command]>, Vec<(Place, Known)>) {
    let mut added = Vec::new();
    let mut filled = Cow::Borrowed(commands);
    for (position, command) in commands.iter().enumerate() {
        if let Command::InsertDevice {
            track,
            kind: DeviceKind::Instrument,
            builtin_kind: KIND,
            index: 0,
        } = *command
        {
            let place = Place::New {
                track,
                stage: DeviceKind::Instrument,
                index: 0,
            };
            let known = Known {
                source: ProgramDigest::of(INSTRUMENT.as_bytes()),
                program: PROGRAM,
                samples: Vec::new(),
            };
            added.push((place, known));
            filled.to_mut()[position] = Command::InsertCustomDevice {
                track: Some(track),
                kind: DeviceKind::Instrument,
                index: 0,
                source: INSTRUMENT.into(),
                samples: Vec::new(),
            };
        }
    }
    (filled, added)
}
