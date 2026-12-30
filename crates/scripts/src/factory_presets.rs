// SPDX-License-Identifier: AGPL-3.0-only
// Preset tool contracts adapted from Nota DAW Team and contributors (2026).

use ndms_session::preset::{
    FactoryPreset, PresetPatch, PresetTag, PresetTarget, browser_factory_catalog, read_address,
};
use ndms_session::{
    BuiltinDeviceEdit, Command, DeviceKind, FactoryMosaicPreset, PreparedFactoryMosaicPreset,
    TrackId, TrackKind, TrackReservation,
};
use serde_json::json;

use crate::{
    ScriptError,
    arrangement::Arrangement,
    project_view::ProjectView,
    track_order,
    wire::{DeviceAddress, Edit},
};

const UNKNOWN: &str = "Unknown factory preset.";
const UNKNOWN_USER: &str = "Unknown approved preset reference.";
pub(crate) const APPLY_USER: (&str, &[&str]) = ("apply_user_preset", &["path", "targetTrackId"]);
const MATCHING: &str = "Preset needs a matching built-in device.";

pub(crate) enum PresetRequest<'a> {
    Append { id: &'a str, track: i64 },
    InPlace { id: &'a str, track: u32, index: i32 },
    User { path: &'a str, track: i64 },
}

impl<'a> PresetRequest<'a> {
    pub(crate) fn from_edit(edit: &'a Edit) -> Option<Self> {
        Some(match edit {
            Edit::ApplyFactoryPreset {
                id,
                target_track_id,
            } => Self::Append {
                id,
                track: *target_track_id,
            },
            Edit::ApplyFactoryPresetInPlace {
                id,
                track_id,
                device_index,
            } => Self::InPlace {
                id,
                track: *track_id,
                index: *device_index,
            },
            Edit::ApplyUserPreset {
                path,
                target_track_id,
            } => Self::User {
                path,
                track: *target_track_id,
            },
            _ => return None,
        })
    }

    /// The Mosaic sound that this request applies, if its samples have to be rendered.
    pub(crate) fn mosaic_sound(&self) -> Option<&'static FactoryMosaicPreset> {
        let (Self::Append { id, .. } | Self::InPlace { id, .. }) = self else {
            return None;
        };
        let name = id.strip_prefix("mosaic/")?;
        ndms_session::factory_mosaic_presets()
            .iter()
            .find(|preset| preset.name == name && preset.program().is_some())
    }

    pub(crate) fn stage(
        self,
        project: &mut ProjectView,
        arrangement: &mut Arrangement,
        staged_programs: &mut usize,
        reserve: impl FnOnce() -> Option<u32>,
        user_patch: impl FnOnce(&str) -> Option<PresetPatch>,
    ) -> Result<StagedPreset, &'static str> {
        let in_place = matches!(self, Self::InPlace { .. });
        let sound = self.mosaic_sound();
        let (preset, patch) = match self {
            Self::Append { id, .. } | Self::InPlace { id, .. } => {
                let Some(preset) = (id.len() <= 128)
                    .then(|| browser_factory_catalog().find(|preset| preset.id == id))
                    .flatten()
                else {
                    return Ok(StagedPreset::Warning(UNKNOWN));
                };
                (Some(preset), preset.patch(in_place).ok_or(UNKNOWN)?)
            }
            Self::User { path, .. } => {
                let Some(patch) = user_patch(path) else {
                    return Ok(StagedPreset::Warning(UNKNOWN_USER));
                };
                (None, patch)
            }
        };
        let (track, index, target) = match self {
            Self::Append { .. } | Self::User { .. } if patch.kind == DeviceKind::Instrument => {
                let Some(track) = reserve() else {
                    return Err("preset track creation exceeds its limit");
                };
                let name = match preset {
                    Some(preset) => preset.id.split_once('/').expect("factory preset group").0,
                    None => patch.instrument_track_name().ok_or(UNKNOWN_USER)?,
                };
                project.add_track(
                    track,
                    TrackKind::Instrument,
                    name,
                    Some(patch.builtin_kind as u32),
                );
                arrangement.add_track(track, TrackKind::Instrument);
                (track, 0, StagedTarget::New { track, name })
            }
            Self::Append { track, .. } | Self::User { track, .. } => {
                let Some(track) = u32::try_from(track).ok().filter(|&track| track != 0) else {
                    return Ok(StagedPreset::Warning("Select a track first."));
                };
                let Some(row) = project.tracks.iter().find(|row| row.id == track) else {
                    return Ok(StagedPreset::Warning("Select a track first."));
                };
                if patch.kind == DeviceKind::Midi && row.kind != "instrument" {
                    return Ok(StagedPreset::Warning(
                        "MIDI effects and instruments require an instrument track",
                    ));
                }
                let action = BuiltinDeviceEdit::Append {
                    chain: patch.kind,
                    kind: patch.builtin_kind,
                };
                let index = project
                    .stage_device_edit(track, action)?
                    .as_u64()
                    .expect("append reply is a device index") as usize;
                project.sidechains.device_edit(track, action);
                (track, index, StagedTarget::Append(track))
            }
            Self::InPlace { track, index, .. } => {
                if !project.tracks.iter().any(|row| row.id == track) {
                    return Ok(StagedPreset::Warning("Track not found."));
                }
                let (chain, index) = read_address(index, patch.kind == DeviceKind::Midi);
                if chain != patch.kind {
                    return Ok(StagedPreset::Warning(MATCHING));
                }
                let Ok(device) =
                    project.parameter_device_mut(DeviceAddress::flat(track, chain, index))
                else {
                    return Ok(StagedPreset::Warning("Device not found."));
                };
                if device.hosted || device.kind != patch.builtin_kind {
                    return Ok(StagedPreset::Warning(MATCHING));
                }
                (
                    track,
                    index,
                    StagedTarget::InPlace {
                        track,
                        index,
                        preset: preset.expect("in-place factory preset"),
                    },
                )
            }
        };
        if let Some(program) = sound.and_then(FactoryMosaicPreset::program) {
            crate::mosaic::count_program(staged_programs)?;
            crate::mosaic::keep_program(project, track, program.text);
        }
        let address = DeviceAddress::flat(track, patch.kind, index);
        if patch.kind == DeviceKind::Audio && patch.builtin_kind == 19 {
            // Validate Shutter's MIDI sidechain mode at each setter, as the session does.
            for index in [16, 24] {
                if let Some(value) = patch.values.get(index).copied().flatten() {
                    project
                        .sidechains
                        .device_parameters(address, &json!([[index, value]]))?;
                }
            }
        }
        let device = project
            .parameter_device_mut(address)
            .map_err(|_| MATCHING)?;
        let values = device
            .parameters
            .as_mut()
            .ok_or("built-in preset parameters are unavailable")?;
        if values.len() != patch.values.len() {
            return Err("built-in preset parameters are unavailable");
        }
        for (slot, &value) in values.iter_mut().zip(&patch.values) {
            if let Some(value) = value {
                *slot = f64::from(value);
            }
        }
        if let StagedTarget::InPlace { preset, .. } = &target {
            device.preset_tag = Some(PresetTag::new(
                preset.id.clone(),
                preset.name().into(),
                values.iter().map(|&value| value as f32).collect(),
            ));
        }
        #[cfg(feature = "worker")]
        if patch.kind == DeviceKind::Instrument
            && patch.builtin_kind == 1
            && let Some(value) = patch.values[7]
            && let Some(sample) = project.sample_infos.get_mut(&track)
        {
            sample.stage_loop(f64::from(value));
        }
        Ok(StagedPreset::Applied {
            target,
            patch,
            sound,
        })
    }
}

pub(crate) enum StagedPreset {
    Warning(&'static str),
    Applied {
        target: StagedTarget,
        patch: PresetPatch,
        sound: Option<&'static FactoryMosaicPreset>,
    },
}

pub(crate) enum StagedTarget {
    New {
        track: u32,
        name: &'static str,
    },
    Append(u32),
    InPlace {
        track: u32,
        index: usize,
        preset: &'static FactoryPreset,
    },
}

impl StagedPreset {
    pub(crate) fn append_commands(
        self,
        ids: &mut Vec<(u32, TrackId)>,
        reservation: Option<TrackReservation>,
        commands: &mut Vec<Command>,
        prepare: impl FnOnce(
            &'static FactoryMosaicPreset,
        ) -> Result<PreparedFactoryMosaicPreset, ScriptError>,
    ) -> Result<(), ScriptError> {
        let (target, patch, sound) = match self {
            Self::Applied {
                target,
                patch,
                sound,
            } => (target, patch, sound),
            Self::Warning(warning) => return Err(ScriptError::Input(warning)),
        };
        let (target, tag) = match target {
            StagedTarget::New { track, name } => {
                let reservation = reservation.ok_or(ScriptError::Input(
                    "preset track creation exceeds its limit",
                ))?;
                let id = reservation.id();
                commands.push(Command::CreateReservedTrack {
                    reservation,
                    kind: TrackKind::Instrument,
                    name: name.into(),
                });
                commands.push(Command::InsertDevice {
                    track: id,
                    kind: DeviceKind::Instrument,
                    builtin_kind: patch.builtin_kind,
                    index: 0,
                });
                ids.push((track, id));
                (
                    PresetTarget::InPlace {
                        track: id,
                        index: 0,
                    },
                    None,
                )
            }
            StagedTarget::Append(track) => (
                PresetTarget::Append(track_order::resolve_track(ids, track)?),
                None,
            ),
            StagedTarget::InPlace {
                track,
                index,
                preset,
            } => (
                PresetTarget::InPlace {
                    track: track_order::resolve_track(ids, track)?,
                    index,
                },
                Some((preset.id.clone(), preset.name().into())),
            ),
        };
        if let Some(sound) = sound {
            let PresetTarget::InPlace { track, .. } = target else {
                return Err(ScriptError::Input("expected a Mosaic instrument"));
            };
            commands.push(Command::LoadFactoryMosaicPreset {
                track,
                chain: None,
                preset: prepare(sound)?,
            });
        }
        commands.push(Command::ApplyDevicePreset { target, patch, tag });
        Ok(())
    }
}

#[cfg(feature = "worker")]
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PresetQuery {
    track_id: u32,
    device_index: i32,
    #[serde(default)]
    midi_effect: bool,
}

#[cfg(feature = "worker")]
impl PresetQuery {
    pub(crate) fn read(self, project: &mut ProjectView) -> ndms_session::preset::PresetState {
        let (chain, index) = read_address(self.device_index, self.midi_effect);
        let tagged = (|| {
            let device = project
                .parameter_device_mut(DeviceAddress::flat(self.track_id, chain, index))
                .ok()?;
            let parameters = device.parameters.as_ref()?;
            let tag = device.preset_tag.as_ref()?;
            Some(
                tag.state(
                    chain,
                    device.kind,
                    parameters.iter().map(|&value| value as f32),
                )
                .sanitized(),
            )
        })();
        tagged.unwrap_or_default()
    }
}
