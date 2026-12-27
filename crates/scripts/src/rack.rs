// SPDX-License-Identifier: AGPL-3.0-only
// Rack tool wire formats adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::RackEdit;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{project_view::ProjectView, wire::Edit};

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RackKind {
    Instrument,
    Drum,
}

impl RackKind {
    pub(crate) fn capture(track: &Value) -> Option<Self> {
        let instrument = &track["instrument"];
        let plugin = &instrument["pluginId"];
        if track["type"] != 1 || (!plugin.is_null() && plugin != "") {
            return None;
        }
        match instrument["kind"].as_i64()? {
            3 => Some(Self::Instrument),
            4 => Some(Self::Drum),
            _ => None,
        }
    }
}

impl Edit {
    pub(crate) fn rack_edit(
        &self,
        project: &ProjectView,
    ) -> Result<Option<(u32, RackEdit)>, &'static str> {
        let drum = self.drum_rack_edit();
        let track_id = match *self {
            Self::SetChainMix { track_id, .. }
            | Self::SetChainName { track_id, .. }
            | Self::SetChainTriggerNote { track_id, .. }
            | Self::SetChainZone { track_id, .. }
            | Self::SetRackGlide { track_id, .. }
            | Self::SetRackMono { track_id, .. }
            | Self::SetRackVolume { track_id, .. } => track_id,
            _ => match &drum {
                Some((track_id, _)) => *track_id,
                None => return Ok(None),
            },
        };
        if !project.tracks.iter().any(|track| track.id == track_id) {
            return Err("unknown trackId");
        }
        let kind = project
            .racks
            .get(&track_id)
            .ok_or("expected a built-in track rack")?;
        if let Some(drum) = drum {
            return if *kind == RackKind::Drum {
                Ok(Some(drum))
            } else {
                Err("expected a built-in Drum Rack")
            };
        }
        let midi = |note| {
            (0..=127)
                .contains(&note)
                .then_some(note)
                .ok_or("rack note or zone endpoint outside 0..127")
        };
        let finite = |value: f64| {
            value
                .is_finite()
                .then_some(value)
                .ok_or("invalid rack value")
        };
        let unit = |value| finite(value).map(|value| value.clamp(0., 1.));
        let edit = match *self {
            Self::SetChainMix {
                chain,
                ref field,
                value,
                ..
            } => {
                let value = finite(value)?;
                let (volume, pan, mute, solo) = match field.to_ascii_lowercase().as_str() {
                    "gain" if (0. ..=4.).contains(&value) => (Some(value), None, None, None),
                    "gain" => return Err("chain gain outside 0..4"),
                    "pan" => (None, Some(value.clamp(-1., 1.)), None, None),
                    "mute" => (None, None, Some(value != 0.), None),
                    "solo" => (None, None, None, Some(value != 0.)),
                    _ => return Err("unknown rack chain mix field"),
                };
                RackEdit::SetChainMix {
                    chain,
                    volume,
                    pan,
                    mute,
                    solo,
                    transpose: None,
                }
            }
            Self::SetChainName {
                chain, ref name, ..
            } => {
                if name.len() > 64 * 1024 || name.contains('\0') {
                    return Err("rack name is too large or contains NUL");
                }
                RackEdit::SetChainName {
                    chain,
                    name: name.clone(),
                }
            }
            Self::SetChainTriggerNote { chain, note, .. } if *kind == RackKind::Drum => {
                RackEdit::SetChainTrigger {
                    chain,
                    note: midi(note)?,
                }
            }
            Self::SetChainZone {
                chain,
                key_lo,
                key_hi,
                vel_lo,
                vel_hi,
                ..
            } => RackEdit::SetChainZone {
                chain,
                key: [Some(midi(key_lo)?), Some(midi(key_hi)?)],
                velocity: [Some(midi(vel_lo)?), Some(midi(vel_hi)?)],
                select: [None, None],
            },
            Self::SetRackGlide { value, .. } if *kind == RackKind::Instrument => {
                RackEdit::SetInstrumentBehavior {
                    mono: None,
                    glide: Some(unit(value)?),
                }
            }
            Self::SetRackMono { on, .. } if *kind == RackKind::Instrument => {
                RackEdit::SetInstrumentBehavior {
                    mono: Some(on),
                    glide: None,
                }
            }
            Self::SetRackVolume { value, .. } => RackEdit::SetRackGain {
                volume: unit(value)?,
            },
            _ => return Err("rack kind does not support this operation"),
        };
        Ok(Some((track_id, edit)))
    }

    fn drum_rack_edit(&self) -> Option<(u32, RackEdit)> {
        let pad = |chain, choke, tune, decay| RackEdit::SetChainPad {
            chain,
            choke,
            tune,
            decay,
        };
        Some(match *self {
            Self::SetPadChoke {
                track_id,
                chain,
                group,
            } => (
                track_id,
                pad(chain, Some(group.clamp(0, 8) as u8), None, None),
            ),
            Self::SetPadTune {
                track_id,
                chain,
                semitones,
            } => (
                track_id,
                pad(chain, None, Some(semitones.clamp(-48, 48) as i16), None),
            ),
            Self::SetPadDecay {
                track_id,
                chain,
                value,
            } => (track_id, pad(chain, None, None, Some(value.clamp(0., 1.)))),
            Self::SetKitSwing { track_id, value } => (
                track_id,
                RackEdit::SetKitTiming {
                    swing: Some(value.clamp(0., 1.)),
                    humanize: None,
                },
            ),
            Self::SetKitHumanize { track_id, value } => (
                track_id,
                RackEdit::SetKitTiming {
                    swing: None,
                    humanize: Some(value.clamp(0., 1.)),
                },
            ),
            _ => return None,
        })
    }
}
