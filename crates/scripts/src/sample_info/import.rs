// SPDX-License-Identifier: AGPL-3.0-only
// Sampler/Grain script contracts adapted from Nota DAW Team and contributors (2026).

use ndms_project::PreparedAudio;
use ndms_session::{DeviceKind, PreparedSampleInfo, SampleInstrumentKind, TrackKind};
use serde::{Deserialize, Serialize};

use super::{SampleInfo, SampleSnapshot};
use crate::{
    ScriptError, ScriptRun,
    arrangement::Arrangement,
    project_view::ProjectView,
    wire::{DeviceAddress, Edit, RunMode},
};

pub(crate) const OPERATIONS: &[(&str, &[&str])] = &[
    ("load_device_file", &["trackId", "deviceIndex", "path"]),
    ("add_session_audio_file", &["trackId", "scene", "path"]),
    (
        "load_chain_sample",
        &["trackId", "chain", "path", "rootNote"],
    ),
    ("load_rhythm_voice_sample", &["trackId", "voice", "path"]),
    ("add_sampler_track", &["path", "rootNote", "detectRoot"]),
    ("add_grain_track", &["path", "rootNote", "detectRoot"]),
    (
        "load_sampler_sample",
        &["trackId", "path", "rootNote", "detectRoot"],
    ),
    (
        "load_grain_sample",
        &["trackId", "path", "rootNote", "detectRoot"],
    ),
];

pub(crate) struct Grant {
    reference: String,
    name: String,
    detected: Option<u8>,
    prepare: Box<dyn FnOnce() -> Result<PreparedAudio, ScriptError> + Send>,
}

impl ScriptRun {
    /// Grant one shared reference for this local invocation only. Audio stays in the owner process.
    pub fn with_sample_import(
        mut self,
        reference: String,
        detected: Option<u8>,
        prepare: impl FnOnce() -> Result<PreparedAudio, ScriptError> + Send + 'static,
    ) -> Result<Self, ScriptError> {
        if !matches!(self.request.mode, RunMode::Run)
            || self.sample_publication.is_none()
            || self.sample_import.is_some()
            || !reference.strip_prefix("ndms-sample:").is_some_and(|id| {
                (1..=64).contains(&id.len())
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            })
            || detected.is_some_and(|n| n > 127)
        {
            return Err(ScriptError::Input(
                "expected one shared sample for a local run",
            ));
        }
        #[derive(Deserialize)]
        struct Label<'a> {
            id: &'a str,
            name: &'a str,
        }
        let invalid = ScriptError::Input("sample is not in the shared catalog");
        let Some(snapshot) = &self.request.project.shared_samples else {
            return Err(invalid);
        };
        let (rows, _): (Vec<Label<'_>>, usize) = serde_json::from_str(snapshot)?;
        let mut matched = rows
            .iter()
            .filter(|row| Some(row.id) == reference.strip_prefix("ndms-sample:"));
        let Some(Label { name, .. }) = matched.next() else {
            return Err(invalid);
        };
        if matched.next().is_some()
            || !name
                .strip_prefix("Sample ")
                .is_some_and(|s| s.parse::<u32>().is_ok_and(|n| n > 0 && n.to_string() == s))
        {
            return Err(invalid);
        }
        let name = (*name).to_owned();
        self.sample_import = Some(Grant {
            reference,
            name,
            detected,
            prepare: Box::new(prepare),
        });
        Ok(self)
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Descriptor {
    reference: String,
    name: String,
    detected: Option<u8>,
    sample_id: u64,
    channels: u16,
    frames: usize,
    sample_rate: u32,
    slot_bpm: f64,
}

impl Descriptor {
    pub(crate) fn sample_id(&self) -> u64 {
        self.sample_id
    }

    #[cfg(feature = "worker")]
    pub(crate) fn preview_id(&self, path: &str) -> Option<u64> {
        (self.reference == path).then_some(self.sample_id)
    }
}

impl Grant {
    pub(crate) fn prepare(
        self,
        project: &mut ProjectView,
        snapshot: &ndms_session::CommandSnapshot,
        ids: &[(u32, ndms_session::TrackId)],
        check: impl Fn() -> Result<(), ScriptError>,
    ) -> Result<PreparedAudio, ScriptError> {
        // Old samples may lack receipts. Preserve their loop settings without sharing their names or contents.
        for &(id, track) in ids {
            if project.native_instrument_kind(id) != Some(1)
                || matches!(
                    project.sample_infos.get(&id),
                    Some(SampleSnapshot::Loaded { .. })
                )
            {
                continue;
            }
            check()?;
            let occupied = project.sample_infos.contains_key(&id);
            let target = match snapshot.sampler_replacement_loop(track) {
                Ok((loop_enabled, loop_from_params)) => SampleSnapshot::ImportTarget {
                    occupied,
                    loop_enabled,
                    loop_from_params,
                },
                Err(_) => SampleSnapshot::Unavailable,
            };
            project.sample_infos.insert(id, target);
        }
        let audio = (self.prepare)()?;
        if audio.audio().frames.len() > 16_000_000 {
            return Err(ScriptError::Input("sample exceeds the frame limit"));
        }
        let info = audio.info();
        project.sample_import = Some(Descriptor {
            reference: self.reference,
            name: self.name,
            detected: self.detected,
            sample_id: PreparedSampleInfo::id_for(info),
            channels: audio.source_channels(),
            frames: info.frames,
            sample_rate: info.sample_rate,
            slot_bpm: project.transport.bpm,
        });
        Ok(audio)
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Args {
    path: String,
    #[serde(default)]
    track_id: Option<u32>,
    #[serde(default = "middle_c")]
    root_note: u8,
    #[serde(default)]
    detect_root: bool,
}
pub(crate) fn middle_c() -> u8 {
    60
}

pub(crate) enum SampleDestination {
    Chamber {
        index: usize,
        name: String,
    },
    Slot {
        scene: usize,
        length: f64,
    },
    Chain {
        chain: usize,
        root: u8,
        name: String,
    },
    Voice {
        voice: u8,
        name: String,
    },
    MosaicZone {
        changes: ndms_session::MosaicZoneEdit,
        root: u8,
        name: String,
    },
}

impl SampleDestination {
    pub(crate) fn command(
        self,
        track: ndms_session::TrackId,
        asset: PreparedAudio,
    ) -> ndms_session::Command {
        use ndms_session::Command;
        match self {
            Self::Chamber { index, name } => {
                Command::load_chamber_sample(track, index, asset, name)
            }
            Self::Slot { scene, length } => {
                Command::add_prepared_session_audio(track, scene, asset, length)
            }
            Self::Chain { chain, root, name } => {
                Command::load_chain_sample(track, chain, asset, root, name)
            }
            Self::Voice { voice, name } => {
                Command::load_rhythm_voice_sample(track, voice, asset, name)
            }
            Self::MosaicZone {
                changes,
                root,
                name,
            } => Command::add_mosaic_zone(track, changes, asset, root, name),
        }
    }
}

pub(crate) fn stage_destination(
    project: &mut ProjectView,
    arrangement: &mut Arrangement,
    edit: &Edit,
    used: &mut usize,
) -> Result<Option<(u32, SampleDestination)>, &'static str> {
    let (track, destination) = match *edit {
        Edit::LoadDeviceFile {
            track_id,
            device_index,
            ref path,
        } => {
            const CHAMBER: i32 = 20;
            const USER_IR_MODE: usize = 6;
            let name = approved_source(project, path, used, true)?.name.clone();
            let device = if track_id == 0 {
                project
                    .master_devices
                    .0
                    .as_mut()
                    .and_then(|chain| chain.get_mut(device_index))
            } else {
                let address = DeviceAddress::flat(track_id, DeviceKind::Audio, device_index);
                project.parameter_device_mut(address).ok()
            }
            .ok_or("unknown Chamber device")?;
            if device.hosted || device.kind != CHAMBER {
                return Err("target is not a built-in Chamber effect");
            }
            if let Some(mode) = device
                .parameters
                .as_mut()
                .and_then(|p| p.get_mut(USER_IR_MODE))
            {
                *mode = 1.0;
            }
            (
                track_id,
                SampleDestination::Chamber {
                    index: device_index,
                    name,
                },
            )
        }
        Edit::AddSessionAudioFile {
            track_id,
            scene,
            ref path,
        } => {
            let source = approved_source(project, path, used, false)?;
            let length =
                source.frames as f64 / f64::from(source.sample_rate) * source.slot_bpm / 60.0;
            arrangement.stage_sample_slot(track_id, scene, length)?;
            (track_id, SampleDestination::Slot { scene, length })
        }
        Edit::LoadChainSample {
            track_id,
            chain,
            ref path,
            root_note,
        } => {
            let name = approved_source(project, path, used, false)?.name.clone();
            if root_note > 127
                || !project.racks.contains_key(&track_id)
                || project
                    .rack_layouts
                    .get(&track_id)
                    .and_then(|layout| layout.chains.get(chain))
                    .is_none_or(|row| row.instrument_kind != 1)
            {
                return Err("expected a rack Sampler chain and a MIDI root note");
            }
            project.replace_rack_sample(track_id);
            (
                track_id,
                SampleDestination::Chain {
                    chain,
                    root: root_note,
                    name,
                },
            )
        }
        Edit::LoadRhythmVoiceSample {
            track_id,
            voice,
            ref path,
        } => {
            let name = approved_source(project, path, used, false)?.name.clone();
            let voice = voice.clamp(0, 7) as u8;
            project
                .rhythm_controls_for_edit(track_id)?
                .stage_voice_sample(voice)
                .map_err(|_| "invalid Rhythm sample destination")?;
            (track_id, SampleDestination::Voice { voice, name })
        }
        Edit::AddMosaicZone {
            track_id,
            ref path,
            changes,
        } => {
            let source = approved_source(project, path, used, false)?;
            let root = source.detected.unwrap_or(60);
            let name = source.name.clone();
            project
                .stage_mosaic_add_zone(track_id, root, &changes)
                .map_err(|_| "invalid Mosaic zone destination")?;
            (
                track_id,
                SampleDestination::MosaicZone {
                    changes,
                    root,
                    name,
                },
            )
        }
        _ => return Ok(None),
    };
    Ok(Some((track, destination)))
}

#[cfg(feature = "worker")]
pub(crate) fn stage_mosaic_zone(
    project: &mut ProjectView,
    track_id: u32,
    path: &str,
    changes: &ndms_session::MosaicZoneEdit,
    used: &mut usize,
) -> Result<String, &'static str> {
    let root = approved_source(project, path, used, false)?
        .detected
        .unwrap_or(60);
    project
        .stage_mosaic_add_zone(track_id, root, changes)
        .map_err(|_| "invalid Mosaic zone destination")
}

fn approved_source<'a>(
    project: &'a ProjectView,
    path: &str,
    used: &mut usize,
    chamber: bool,
) -> Result<&'a Descriptor, &'static str> {
    let source = project
        .sample_import
        .as_ref()
        .filter(|source| source.reference == path)
        .ok_or("sample is not approved for this local run")?;
    if source.channels > 2 && !chamber {
        return Err("audio with more than two channels requires a Chamber device");
    }
    let frames = if source.channels >= 4 {
        source.frames * 2
    } else {
        source.frames
    };
    *used = used.saturating_add(frames);
    if *used > 16_000_000 {
        return Err("sample assignments exceed the frame limit");
    }
    Ok(source)
}

pub(crate) struct Assignment<'a> {
    args: &'a Args,
    pub(crate) kind: SampleInstrumentKind,
    pub(crate) track: Option<u32>,
}
impl<'a> Assignment<'a> {
    pub(crate) fn parse(edit: &'a Edit) -> Result<Option<Self>, &'static str> {
        use SampleInstrumentKind::{Grain, Sampler};
        let (args, kind, new) = match edit {
            Edit::AddSamplerTrack(args) => (args, Sampler, true),
            Edit::AddGrainTrack(args) => (args, Grain, true),
            Edit::LoadSamplerSample(args) => (args, Sampler, false),
            Edit::LoadGrainSample(args) => (args, Grain, false),
            _ => return Ok(None),
        };
        if new != args.track_id.is_none() || args.root_note > 127 {
            return Err("invalid sample destination or root note");
        }
        Ok(Some(Self {
            args,
            kind,
            track: args.track_id,
        }))
    }

    pub(crate) fn stage(
        &self,
        project: &mut ProjectView,
        arrangement: &mut Arrangement,
        track: u32,
        used: &mut usize,
    ) -> Result<(u8, String), &'static str> {
        let source = approved_source(project, &self.args.path, used, false)?;
        let root = source
            .detected
            .filter(|_| self.args.detect_root)
            .unwrap_or(self.args.root_note);
        let sampler = self.kind == SampleInstrumentKind::Sampler;
        let code = if sampler { 1 } else { 10 };
        let name = source.name.clone();
        let mut info = SampleInfo {
            has_sample: true,
            sample_id: source.sample_id,
            root_note: root,
            loop_enabled: false,
            channels: source.channels,
            frames: source.frames,
            sample_rate: source.sample_rate,
            name: name.clone(),
        };
        if self.track.is_none() {
            project.add_track(track, TrackKind::Instrument, "", Some(code));
            arrangement.add_track(track, TrackKind::Instrument);
        } else if project.native_instrument_kind(track) != Some(code as i32) {
            return Err("sample needs a matching native instrument");
        }
        let mut loop_from_params = sampler;
        if sampler {
            match project.sample_infos.get(&track) {
                Some(SampleSnapshot::Unavailable) => {
                    return Err("the previous Sampler loop state is unavailable");
                }
                Some(SampleSnapshot::ImportTarget {
                    loop_enabled,
                    loop_from_params: previous,
                    ..
                }) => {
                    info.loop_enabled = *loop_enabled;
                    loop_from_params = *previous;
                }
                Some(SampleSnapshot::Loaded {
                    info: old,
                    loop_from_params: previous,
                }) => {
                    info.loop_enabled = old.loop_enabled;
                    loop_from_params = *previous;
                }
                None => {
                    info.loop_enabled = project
                        .tracks
                        .iter()
                        .find(|row| row.id == track)
                        .and_then(|row| row.parameter_instrument.as_ref())
                        .and_then(|device| device.parameters.as_ref())
                        .and_then(|values| values.get(7))
                        .is_some_and(|v| *v as f32 >= 0.25);
                }
            }
        }
        project.sample_infos.insert(
            track,
            SampleSnapshot::Loaded {
                info,
                loop_from_params,
            },
        );
        Ok((root, name))
    }
}
