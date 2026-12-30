// SPDX-License-Identifier: AGPL-3.0-only
// Rhythm voice targets adapted from Nota MidiLearn and ControlApplier.
// Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{
    ChildMidiTarget, Command, DeviceKind, ProjectSession, RhythmEdit, RhythmFx, TrackId,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{ChildPath, DeviceId, Parameter, Target, name, parameters};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Path {
    voice: u8,
    slot: u8,
    kind: u32,
    identity: Option<u64>,
    count: u8,
}

fn identity(session: &ProjectSession, track: TrackId, voice: u8, slot: u8) -> Option<u64> {
    session.document().manifest()["tracks"][session.track_index(track)?]["instrument"]
        ["rhythmDeviceIds"][usize::from(voice)][usize::from(slot)].as_u64()
}

fn controls(id: DeviceId, fx: &RhythmFx) -> Vec<Parameter> {
    let node = json!({"builtinKind":fx.kind, "params":fx.parameters});
    parameters(id, DeviceKind::Audio, &node).collect()
}

impl Path {
    pub(super) fn label(self) -> String {
        let effect = name(DeviceKind::Audio, self.kind as i32).unwrap_or_else(|| "Effect".into());
        format!(
            "Rhythm · Voice {} · {} {effect}",
            usize::from(self.voice) + 1,
            usize::from(self.slot) + 1
        )
    }

    pub(super) fn song(self, parameter: usize) -> ChildMidiTarget {
        ChildMidiTarget::VoiceEffect {
            voice: usize::from(self.voice),
            slot: usize::from(self.slot),
            parameter,
        }
    }

    pub(super) fn at(
        session: &ProjectSession,
        track: TrackId,
        voice: usize,
        slot: usize,
    ) -> Option<Self> {
        let (voice, slot) = (u8::try_from(voice).ok()?, u8::try_from(slot).ok()?);
        let effects = session.rhythm_voice_fx(track, voice).ok()?;
        Some(Self {
            voice,
            slot,
            kind: effects.get(usize::from(slot))?.kind,
            count: u8::try_from(effects.len()).ok()?,
            identity: identity(session, track, voice, slot),
        })
    }

    pub(super) fn read(
        self,
        session: &ProjectSession,
        track: TrackId,
        id: DeviceId,
    ) -> Option<Vec<Parameter>> {
        let effects = session.rhythm_voice_fx(track, self.voice).ok()?;
        let effect = effects.get(usize::from(self.slot))?;
        if self.kind != effect.kind
            || effects.len() != usize::from(self.count)
            || identity(session, track, self.voice, self.slot) != self.identity
        {
            return None;
        }
        Some(controls(id, effect))
    }

    pub(super) fn command(self, track: TrackId, index: usize, value: f64) -> Command {
        Command::EditRhythm {
            track,
            edit: RhythmEdit::SetVoiceFx {
                voice: self.voice,
                index: self.slot,
                values: vec![(index, value as f32)],
                bypassed: None,
            },
        }
    }
}

pub(super) fn choices(session: &ProjectSession, host: Target, choices: &mut Vec<(Target, String)>) {
    let Ok(state) = session.rhythm_state(host.track) else {
        return;
    };
    for voice in 0..state.sample_sources.len() as u8 {
        let Ok(effects) = session.rhythm_voice_fx(host.track, voice) else {
            continue;
        };
        for (slot, effect) in effects.iter().enumerate() {
            let slot = slot as u8;
            let path = Path {
                voice,
                slot,
                kind: effect.kind,
                count: effects.len() as u8,
                identity: identity(session, host.track, voice, slot),
            };
            for parameter in controls(host.id, effect) {
                let target = Target {
                    child: Some(ChildPath::Rhythm(path)),
                    index: parameter.index,
                    ..host
                };
                choices.push((target, format!("{} · {}", path.label(), parameter.name)));
            }
        }
    }
}
