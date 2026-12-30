// SPDX-License-Identifier: AGPL-3.0-only
// Starter sources follow Nota ea4778c2 CustomDeviceService.cs:55-112.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

//! A Custom device that the user adds in the app starts with its bundled starter program and
//! plays at once, as in Nota (CustomDeviceCard.cs:52, CustomDeviceService.cs:55-112). The
//! approval covers only the device that was added here, and only while its source and its
//! compiled program are the bundled ones.

use std::borrow::Cow;
use std::sync::OnceLock;

use ndms_custom::ProgramDigest;
use ndms_session::{Command, TrackId};

use super::DeviceKind;
use super::added::{Known, Place};

/// Output gain audio effect starter (CustomDeviceService.StarterScript).
pub(crate) const AUDIO: &str = r#"// A custom audio effect. Change it and press Apply (Ctrl+S).
export default device({
  kind: "audio",
  name: "Custom",
  params: {
    gain: db(0, -24, 24).describe("Output level"),
  },
  process(l, r) {
    const g = dbToGain(smooth(gain));
    return [l * g, r * g];
  },
});"#;

/// Echo MIDI effect starter (CustomDeviceService.MidiStarterScript).
pub(crate) const MIDI: &str = r#"// A custom MIDI effect. Change it and press Apply (Ctrl+S).
export default device({
  kind: "midi",
  name: "Custom",
  params: {
    interval: int(7, -24, 24).describe("How many semitones above the echo plays"),
    delay: noteValue("1/8").describe("How late the echo plays"),
  },
  onNote(n) {
    send(n);
    send({ ...n, pitch: n.pitch + interval, velocity: n.velocity * 0.5, at: n.at + beats(delay) });
  },
});"#;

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
const INSTRUMENT_PROGRAM: ProgramDigest = ProgramDigest::from_bytes([
    0x5f, 0x48, 0xa3, 0x1a, 0xe2, 0xb7, 0xd0, 0x5b, 0x9e, 0x0e, 0x88, 0xc1, 0x5f, 0x5e, 0xe8, 0xf4,
    0xad, 0x2d, 0xda, 0x4c, 0xc1, 0x8b, 0x72, 0x55, 0xa5, 0x93, 0xf2, 0xf5, 0x27, 0x33, 0x25, 0x1e,
]);

const AUDIO_KIND: i32 = 28;
const MIDI_KIND: i32 = 7;
const INSTRUMENT_KIND: i32 = 20;

fn compiled_digest(source: &str) -> ProgramDigest {
    let bytes = ndms_session::device_patch::compile(source, &[]).expect("bundled starter compiles");
    ndms_custom::inspect_bytes(&bytes)
        .expect("bundled starter metadata")
        .digest
}

fn starter_for(
    kind: DeviceKind,
    builtin_kind: i32,
    index: usize,
) -> Option<(&'static str, ProgramDigest)> {
    match (kind, builtin_kind) {
        (DeviceKind::Audio, AUDIO_KIND) => {
            static DIGEST: OnceLock<ProgramDigest> = OnceLock::new();
            Some((AUDIO, *DIGEST.get_or_init(|| compiled_digest(AUDIO))))
        }
        (DeviceKind::Midi, MIDI_KIND) => {
            static DIGEST: OnceLock<ProgramDigest> = OnceLock::new();
            Some((MIDI, *DIGEST.get_or_init(|| compiled_digest(MIDI))))
        }
        (DeviceKind::Instrument, INSTRUMENT_KIND) if index == 0 => {
            Some((INSTRUMENT, INSTRUMENT_PROGRAM))
        }
        _ => None,
    }
}

/// Give each Custom device that `commands` add its bundled starter program.
/// The second value is for [`Approvals::expect_added`](super::Approvals::expect_added).
pub(crate) fn fill(commands: &[Command]) -> (Cow<'_, [Command]>, Vec<(Place, Known)>) {
    let mut added = Vec::new();
    let mut filled = Cow::Borrowed(commands);
    for (position, command) in commands.iter().enumerate() {
        if let Command::InsertDevice {
            track,
            kind,
            builtin_kind,
            index,
        } = *command
            && let Some((source, program)) = starter_for(kind, builtin_kind, index)
        {
            let place = Place::New {
                track,
                stage: kind,
                index,
            };
            let known = Known {
                source: ProgramDigest::of(source.as_bytes()),
                program,
                samples: Vec::new(),
            };
            added.push((place, known));
            filled.to_mut()[position] = Command::InsertCustomDevice {
                track: (track != TrackId::MASTER).then_some(track),
                kind,
                index,
                source: source.into(),
                samples: Vec::new(),
            };
        }
    }
    (filled, added)
}
