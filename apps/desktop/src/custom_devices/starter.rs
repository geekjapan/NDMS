// SPDX-License-Identifier: AGPL-3.0-only
// The instrument source is Nota ea4778c2 CustomDeviceService.InstrumentStarterScript.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

//! A Custom instrument that the user adds in the app starts with this program and plays at
//! once, as in Nota (CustomDeviceCard.cs:52). The approval covers only the device that was
//! added here, and only while its source and its compiled program are the bundled ones.

use std::borrow::Cow;

use ndms_session::{Command, TrackId};

use super::{
    Approvals, Device, DeviceKind, GrantKey, ProjectSession, Review, Target, bundle, resolve,
};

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
const PROGRAM: &str = "5f48a31ae2b7d05b9e0e88c15f5ee8f4ad2dda4cc18b7255a593f2f52733251e";
const KIND: i32 = 20;

/// Give each Custom instrument that `commands` add the bundled program.
/// The second value names the added devices for [`Approvals::expect_starters`].
pub(crate) fn fill(commands: &[Command]) -> (Cow<'_, [Command]>, Vec<TrackId>) {
    let mut tracks = Vec::new();
    let mut filled = Cow::Borrowed(commands);
    for (position, command) in commands.iter().enumerate() {
        if let Command::InsertDevice {
            track,
            kind: DeviceKind::Instrument,
            builtin_kind: KIND,
            index: 0,
        } = *command
        {
            tracks.push(track);
            filled.to_mut()[position] = Command::InsertCustomDevice {
                track: Some(track),
                kind: DeviceKind::Instrument,
                index: 0,
                source: INSTRUMENT.into(),
                samples: Vec::new(),
            };
        }
    }
    (filled, tracks)
}

impl Approvals {
    /// The next revision of the project adds the bundled instrument to `tracks`.
    /// An edit that fails must withdraw this with [`Self::forget_expected_starters`].
    pub(crate) fn expect_starters(&mut self, session: &ProjectSession, tracks: Vec<TrackId>) {
        self.expected_starters = Some((session.stamp(), tracks));
    }

    pub(crate) fn forget_expected_starters(&mut self) {
        self.expected_starters = None;
    }

    /// Approve the instruments that the user added here, also after an undo and a redo.
    pub(super) fn approve_starters(&mut self, session: &ProjectSession) {
        let now = session.stamp();
        if let Some((before, tracks)) = self.expected_starters.take()
            && before.generation == now.generation
            && before.revision + 1 == now.revision
        {
            let added = tracks
                .into_iter()
                .filter_map(|track| session.device_id(track, DeviceKind::Instrument, 0));
            self.starters
                .extend(added.map(|device| (now.generation, device)));
        }
        let waiting: Vec<_> = self
            .starters
            .iter()
            .filter(|(generation, id)| {
                *generation == now.generation && !self.active.contains_key(&GrantKey::Track(*id))
            })
            .map(|(_, id)| *id)
            .collect();
        for id in waiting {
            let holds = |track| session.device_id(track, DeviceKind::Instrument, 0) == Some(id);
            let mut tracks = (0..).map_while(|index| session.track_id(index));
            let Some(track) = tracks.find(|track| holds(*track)) else {
                continue;
            };
            let device = Device {
                track,
                id,
                stage: DeviceKind::Instrument,
            };
            let target = Target::Track(device);
            let Some((_, row)) = resolve(session, target) else {
                continue;
            };
            // Read the text first. An edited device does not need a compilation here.
            if bundle::read(session.document(), row)
                .is_ok_and(|saved| bundle::unpack(saved.source).0 == INSTRUMENT)
                && let Ok(review) = Review::read(session, target)
                && review.source == INSTRUMENT
                && review.samples == [[0; 32]; 8]
                && let Ok(program) = &review.validation
                && program.digest.to_string() == PROGRAM
                && let Ok(key) = review.key()
            {
                let _ = self.activate(session, review, key, &[]);
            }
        }
    }
}
