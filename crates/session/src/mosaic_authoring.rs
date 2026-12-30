// SPDX-License-Identifier: AGPL-3.0-only

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::ops::Range;

use ndms_instruments::{
    Instrument, MOSAIC_SAMPLE_PREFIX, MosaicLayout, MosaicZoneLayout, MosaicZoneSample,
    REGISTRATIONS, mosaic_program_lines, mosaic_zone_layout, read_mosaic_zone_sample,
    with_mosaic_program, with_parameter_value,
};
use ndms_project::{PreparedAudio, ProjectDocument, ProjectError, StagedWav};
use ndms_racks::{Payload, RackKind, RackState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::edit::Candidate;
use crate::{
    ClipKind, Command, CommandSnapshot, DeviceId, DeviceKind, EditPreview, ProjectSession,
    SessionError, Snapshot, Stamp, TrackId, TrackKind,
};

#[path = "mosaic_preset.rs"]
mod preset_load;
pub use ndms_instruments::factory_mosaic::{FactoryMosaicPreset, factory_mosaic_presets};
pub use preset_load::{PreparedFactoryMosaicPreset, PreparedMosaicPresetProgram};

pub(crate) const MOSAIC: i32 = 17;
const MAX_PROGRAM_BYTES: usize = 8 * 1024 * 1024;
const MAX_PROGRAM_FILES: usize = 4096;

/// One sample of a Mosaic import, decoded in memory or kept only as a private WAV file.
#[derive(Clone, Debug)]
pub enum MosaicSample {
    Resident(PreparedAudio),
    File(StagedWav),
}

impl From<PreparedAudio> for MosaicSample {
    fn from(asset: PreparedAudio) -> Self {
        Self::Resident(asset)
    }
}

impl From<StagedWav> for MosaicSample {
    fn from(asset: StagedWav) -> Self {
        Self::File(asset)
    }
}

impl MosaicSample {
    fn reference(&self) -> Result<&str, SessionError> {
        match self {
            Self::Resident(asset) => asset.path(),
            Self::File(asset) => asset.path(),
        }
        .to_str()
        .ok_or(SessionError::InvalidEdit(
            "prepared sample has non-UTF-8 reference",
        ))
    }

    fn frames(&self) -> usize {
        match self {
            Self::Resident(asset) => asset.audio().frames.len(),
            Self::File(asset) => asset.frames(),
        }
    }

    fn resident(&self) -> Option<&PreparedAudio> {
        match self {
            Self::Resident(asset) => Some(asset),
            Self::File(_) => None,
        }
    }
}

fn grant_samples(
    document: &ProjectDocument,
    samples: &[MosaicSample],
) -> Result<ProjectDocument, ProjectError> {
    let files: Vec<_> = samples
        .iter()
        .filter_map(|sample| match sample {
            MosaicSample::File(asset) => Some(asset),
            MosaicSample::Resident(_) => None,
        })
        .collect();
    for asset in &files {
        asset.check_backing()?;
    }
    let mut document = document.with_staged_wavs(files);
    for asset in samples.iter().filter_map(MosaicSample::resident) {
        document = document.with_prepared_audio_asset(asset.clone())?;
    }
    Ok(document)
}

/// Prove that the player accepts the program. Samples kept as files would all have to be decoded
/// for that on the editing thread, so the playback worker loads those.
fn check_playable(
    document: &ProjectDocument,
    instrument: &Value,
    state: &[u8],
    samples: &[MosaicSample],
) -> Result<(), SessionError> {
    if samples.iter().all(|sample| sample.resident().is_some()) {
        Instrument::prepare_with_state(document, instrument, Some(state), 48_000)?;
    } else {
        ndms_instruments::mosaic_program_summary(authoring_program(Some(state))?)?;
    }
    Ok(())
}

fn authoring_program(state: Option<&[u8]>) -> Result<&str, SessionError> {
    let text = ndms_instruments::mosaic_program_text(state)?;
    if text.len() > MAX_PROGRAM_BYTES {
        return Err(SessionError::InvalidEdit(
            "Mosaic program exceeds its size limit",
        ));
    }
    Ok(text)
}

fn checked_track(candidate: &Candidate<'_>, track: TrackId) -> Result<usize, SessionError> {
    let index = candidate.track_index(track)?;
    candidate.clip_track(index, ClipKind::Midi)?;
    if !is_mosaic(&candidate.manifest["tracks"][index]) {
        return Err(SessionError::InvalidEdit(
            "track needs a native Mosaic instrument",
        ));
    }
    Ok(index)
}

fn is_mosaic(track: &Value) -> bool {
    let instrument = &track["instrument"];
    track["type"].as_u64() == Some(u64::from(TrackKind::Instrument.code()))
        && instrument["kind"].as_i64() == Some(i64::from(MOSAIC))
        && instrument["pluginId"].as_str().is_none_or(str::is_empty)
}

/// A `partial` program may name samples outside the bundle, and may lack the header or zones.
/// Nota reads any text and skips what it does not know (MosaicProgram.cpp:27-116).
fn validate_install(
    program: &str,
    samples: &[MosaicSample],
    partial: bool,
) -> Result<(), SessionError> {
    const INVALID: SessionError =
        SessionError::InvalidEdit("Mosaic requires prepared bundle samples and at least one zone");
    if program.len() > MAX_PROGRAM_BYTES || samples.len() > MAX_PROGRAM_FILES {
        return Err(SessionError::InvalidEdit(
            "Mosaic program exceeds its size limits",
        ));
    }
    let mut seen = vec![false; samples.len()];
    let mut zones = 0;
    let mut version = false;
    for line in mosaic_program_lines(program) {
        let mut fields = line.split_ascii_whitespace();
        match fields.next() {
            Some("mosaic") if !version && fields.next() == Some("1") => version = true,
            Some("file") => {
                let reference = fields.next().ok_or(INVALID)?;
                if partial
                    && !reference.starts_with(MOSAIC_SAMPLE_PREFIX)
                    && !fields.any(|field| field.starts_with("copy="))
                {
                    continue;
                }
                let index = reference
                    .strip_prefix(MOSAIC_SAMPLE_PREFIX)
                    .and_then(|index| index.parse::<usize>().ok())
                    .and_then(|index| seen.get_mut(index))
                    .ok_or(INVALID)?;
                if fields.next().is_some() {
                    return Err(INVALID);
                }
                *index = true;
            }
            Some("zone") => zones += 1,
            _ => (),
        }
    }
    let incomplete = !version || zones == 0 || seen.is_empty();
    if (incomplete && !partial) || seen.into_iter().any(|used| !used) {
        return Err(INVALID);
    }
    let frames = samples
        .iter()
        .fold(0usize, |total, asset| total.saturating_add(asset.frames()));
    if frames > ndms_instruments::MAX_MOSAIC_PCM_FRAMES {
        return Err(SessionError::InvalidEdit(
            "Mosaic program exceeds its PCM frame limit",
        ));
    }
    Ok(())
}

fn track_mosaic_state(
    document: &ProjectDocument,
    track: usize,
) -> Result<Option<Vec<u8>>, SessionError> {
    let node = &document.manifest()["tracks"][track];
    if !is_mosaic(node) {
        return Err(SessionError::InvalidEdit(
            "track needs a native Mosaic instrument",
        ));
    }
    crate::device::read_native_state_with_limit(
        document,
        &node["instrument"],
        (MAX_PROGRAM_BYTES + 4096) as u64,
    )
}

impl CommandSnapshot {
    /// Read a track zone's sample and markers using the captured document.
    pub fn mosaic_zone_sample(
        &self,
        track: TrackId,
        zone: usize,
    ) -> Result<Option<MosaicZoneSample>, SessionError> {
        let index = self
            .current
            .ids
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        let document = &self.current.document;
        let state = track_mosaic_state(document, index)?;
        let samples = &document.manifest()["tracks"][index]["instrument"]["mosaicSamples"];
        Ok(read_mosaic_zone_sample(
            document,
            authoring_program(state.as_deref())?,
            samples,
            zone,
        )?)
    }

    /// Read a direct rack child's zone using the parent rack's sample table.
    pub fn rack_mosaic_zone_sample(
        &self,
        rack: DeviceId,
        chain: usize,
        zone: usize,
    ) -> Result<Option<MosaicZoneSample>, SessionError> {
        self.rack_mosaic_zone_sample_at(rack, None, chain, zone)
    }

    /// Read a direct rack or nested Drum Rack child's zone from the root sample table.
    pub fn rack_mosaic_zone_sample_at(
        &self,
        rack: DeviceId,
        outer_chain: Option<usize>,
        chain: usize,
        zone: usize,
    ) -> Result<Option<MosaicZoneSample>, SessionError> {
        let position = self
            .current
            .ids
            .device_position(rack)
            .ok_or(SessionError::UnknownDevice(rack))?;
        let document = &self.current.document;
        let node = crate::device::node(document.manifest(), position);
        let state = crate::rack_edit::read_at(document, node, position)?;
        let rack = mosaic_rack_at(&state, outer_chain)?;
        let text = authoring_program(Some(rack_mosaic_state(rack, chain)?))?;
        Ok(read_mosaic_zone_sample(
            document,
            text,
            &node["mosaicSamples"],
            zone,
        )?)
    }
}

impl EditPreview {
    pub fn mosaic_program_summary(&self, track: TrackId) -> Result<String, SessionError> {
        let index = self
            .snapshot
            .ids
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        let document = self.document();
        let instrument = &document.manifest()["tracks"][index]["instrument"];
        let state = crate::device::read_native_state_from(document, instrument)?;
        let text = authoring_program(state.as_deref())?;
        Ok(ndms_instruments::mosaic_program_summary(text)?)
    }
}

impl ProjectSession {
    /// Preview a top-level Mosaic replacement or new track. Every `file` record
    /// must name `bundleSample:N`, where N indexes the approved prepared samples.
    /// Relative project references are assigned when the project is saved.
    pub fn preview_mosaic_program(
        &self,
        expected: Stamp,
        track: Option<TrackId>,
        name: &str,
        program: &str,
        samples: Vec<impl Into<MosaicSample>>,
        parameter_overrides: &[(&str, f32)],
    ) -> Result<(EditPreview, TrackId), SessionError> {
        self.prepare_mosaic_program(expected, track)?.prepare(
            name,
            program,
            samples,
            parameter_overrides,
        )
    }

    /// Capture a stamp-bound candidate for preparation on an import worker.
    pub fn prepare_mosaic_program(
        &self,
        expected: Stamp,
        track: Option<TrackId>,
    ) -> Result<PreparedMosaicProgram, SessionError> {
        self.check_stamp(expected)?;
        Ok(PreparedMosaicProgram {
            expected,
            snapshot: self.current.clone(),
            track,
        })
    }

    pub fn mosaic_layout(&self, track: TrackId) -> Result<MosaicLayout, SessionError> {
        let index = self
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        let state = track_mosaic_state(self.document(), index)?;
        Ok(MosaicLayout::read(authoring_program(state.as_deref())?)?)
    }

    pub fn mosaic_zone_layout(
        &self,
        track: TrackId,
    ) -> Result<Vec<MosaicZoneLayout>, SessionError> {
        Ok(self.mosaic_layout(track)?.zones)
    }

    pub fn rack_mosaic_zone_layout(
        &self,
        rack: DeviceId,
        chain: usize,
    ) -> Result<Vec<MosaicZoneLayout>, SessionError> {
        self.rack_mosaic_zone_layout_at(rack, None, chain)
    }

    /// Read Mosaic zone bounds for a child of a direct rack or nested Drum Rack.
    pub fn rack_mosaic_zone_layout_at(
        &self,
        rack: DeviceId,
        outer_chain: Option<usize>,
        chain: usize,
    ) -> Result<Vec<MosaicZoneLayout>, SessionError> {
        Ok(self.rack_mosaic_layout_at(rack, outer_chain, chain)?.zones)
    }

    pub fn rack_mosaic_layout_at(
        &self,
        rack: DeviceId,
        outer_chain: Option<usize>,
        chain: usize,
    ) -> Result<MosaicLayout, SessionError> {
        let rack = self.rack_state(rack)?;
        let state = rack_mosaic_state(mosaic_rack_at(&rack, outer_chain)?, chain)?;
        Ok(MosaicLayout::read(authoring_program(Some(state))?)?)
    }

    pub fn is_mosaic_track(&self, track: TrackId) -> bool {
        self.track_index(track)
            .is_some_and(|index| is_mosaic(&self.document().manifest()["tracks"][index]))
    }
}

#[derive(Debug)]
pub struct PreparedMosaicProgram {
    expected: Stamp,
    snapshot: Snapshot,
    track: Option<TrackId>,
}

impl PreparedMosaicProgram {
    pub fn prepare(
        self,
        name: &str,
        program: &str,
        samples: Vec<impl Into<MosaicSample>>,
        parameter_overrides: &[(&str, f32)],
    ) -> Result<(EditPreview, TrackId), SessionError> {
        let samples: Vec<_> = samples.into_iter().map(Into::into).collect();
        validate_install(program, &samples, false)?;
        let mut affected = None;
        let mut preview = self.snapshot.build_preview(
            self.expected,
            |candidate| {
                let track = if let Some(track) = self.track {
                    track
                } else {
                    candidate.create_track(TrackKind::Instrument, name)?;
                    let track = candidate.ids.0.last().expect("new track identity").id;
                    crate::device::apply(
                        candidate,
                        &Command::InsertDevice {
                            track,
                            kind: DeviceKind::Instrument,
                            builtin_kind: MOSAIC,
                            index: 0,
                        },
                    )?;
                    track
                };
                install_program(candidate, track, program, &samples, parameter_overrides)?;
                affected = Some(track);
                Ok(())
            },
            false,
        )?;
        preview.prepared_samples = samples
            .iter()
            .filter_map(MosaicSample::resident)
            .cloned()
            .collect();
        Ok((preview, affected.expect("preview selected a track")))
    }
}

fn install_program(
    candidate: &mut Candidate<'_>,
    track: TrackId,
    program: &str,
    samples: &[MosaicSample],
    overrides: &[(&str, f32)],
) -> Result<(), SessionError> {
    let index = checked_track(candidate, track)?;
    let instrument = &candidate.manifest["tracks"][index]["instrument"];
    let state = crate::device::read_native_state_from(&candidate.document, instrument)?;
    let state = program_state(state.as_deref(), program, overrides)?;
    let document = grant_samples(&candidate.document, samples)?;
    let references = samples
        .iter()
        .map(|asset| Ok(json!({"sample": asset.reference()?})))
        .collect::<Result<_, SessionError>>()?;
    let instrument = &mut candidate.manifest["tracks"][index]["instrument"];
    instrument["mosaicSamples"] = Value::Array(references);
    let mut checked = instrument.clone();
    checked["bypassed"] = json!(false);
    check_playable(&document, &checked, &state, samples)?;
    store_program(candidate, index, document, &state)
}

fn program_state(
    old: Option<&[u8]>,
    program: &str,
    overrides: &[(&str, f32)],
) -> Result<Vec<u8>, SessionError> {
    let mut state = with_mosaic_program(old, program)?;
    let params = REGISTRATIONS
        .iter()
        .find(|item| item.kind == MOSAIC)
        .expect("Mosaic registration")
        .parameters;
    let mut seen = BTreeSet::new();
    for &(id, value) in overrides {
        let index = params
            .iter()
            .position(|param| param.id == id)
            .filter(|index| seen.insert(*index))
            .ok_or(SessionError::InvalidEdit(
                "unknown or duplicate Mosaic parameter override",
            ))?;
        state = with_parameter_value(MOSAIC, Some(&state), index, value)?;
    }
    Ok(state)
}

fn store_program(
    candidate: &mut Candidate<'_>,
    index: usize,
    document: ndms_project::ProjectDocument,
    state: &[u8],
) -> Result<(), SessionError> {
    candidate.document = Cow::Owned(document);
    let reference = candidate.stage_tracked_state(state)?;
    set_program_reference(candidate, index, reference)
}

fn set_program_reference(
    candidate: &mut Candidate<'_>,
    index: usize,
    reference: String,
) -> Result<(), SessionError> {
    let instrument = crate::edit::object(
        &mut candidate.manifest["tracks"][index]["instrument"],
        "instrument",
    )?;
    instrument.insert("state".into(), json!(reference));
    instrument.remove("mosaicProgramText");
    Ok(())
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MosaicGroupEdit {
    pub name: Option<String>,
    pub gain_db: Option<f64>,
    pub tune_cents: Option<f64>,
    pub round_robin: Option<u8>,
    pub mode: Option<MosaicRoundRobin>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum MosaicRoundRobin {
    Sequential = 0,
    Random = 1,
    NoRepeat = 2,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MosaicZoneEdit {
    pub root: Option<u8>,
    pub key_lo: Option<u8>,
    pub key_hi: Option<u8>,
    pub velocity_lo: Option<u8>,
    pub velocity_hi: Option<u8>,
    pub tune_cents: Option<f64>,
    pub gain_db: Option<f64>,
    pub pan: Option<f64>,
    pub loop_mode: Option<MosaicLoop>,
    /// Loop crossfade in seconds.
    pub crossfade: Option<f64>,
    pub group: Option<usize>,
    pub step: Option<u32>,
    pub release: Option<bool>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum MosaicLoop {
    Off = 0,
    Forward = 1,
    PingPong = 2,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MosaicSampleMarker {
    Start,
    End,
    LoopStart,
    LoopEnd,
}

const INVALID_GROUP: SessionError = SessionError::InvalidEdit("unknown Mosaic group");
const INVALID_ZONE: SessionError = SessionError::InvalidEdit("unknown Mosaic zone");

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MosaicEdit {
    #[serde(skip)]
    ResetCard,
    Group {
        index: Option<usize>,
        changes: MosaicGroupEdit,
    },
    Zone {
        index: usize,
        changes: Option<MosaicZoneEdit>,
    },
    ZoneSampleMarker {
        index: usize,
        marker: MosaicSampleMarker,
        frame: Option<u32>,
    },
    /// Start, end, loop start and loop end in one step. A marker without a frame stays.
    ZoneSampleMarkers {
        index: usize,
        frames: [Option<u32>; 4],
    },
    GroupExclusive {
        index: usize,
        exclusive: Option<u8>,
        off_by: Option<u8>,
    },
    ZoneStackBounds {
        index: usize,
        keys: [u8; 2],
        velocities: [u8; 2],
    },
}

impl MosaicEdit {
    fn apply(&self, records: &mut ProgramLines) -> Result<(), SessionError> {
        match self {
            Self::ResetCard => Err(SessionError::InvalidEdit(
                "Mosaic card reset needs a device",
            ))?,
            Self::Group { index, changes } => {
                let count = records.count("group");
                let group = index.unwrap_or(count);
                if (index.is_none() && count >= MAX_PROGRAM_FILES)
                    || (index.is_some() && group >= count)
                {
                    return Err(INVALID_GROUP);
                }
                let mut fields = records.fields("group", group).unwrap_or_default();
                if let Some(name) = &changes.name {
                    if name.len() > 256 || name.chars().any(char::is_control) {
                        return Err(SessionError::InvalidEdit("invalid Mosaic group name"));
                    }
                    fields.set("name", escape_name(name));
                } else if group == count {
                    fields.set("name", format!("Group%20{}", group + 1));
                }
                fields.number("gain", changes.gain_db, -60.0, 24.0)?;
                fields.number("tune", changes.tune_cents, -1200.0, 1200.0)?;
                fields.option("seq", changes.round_robin.map(|count| count.clamp(1, 16)));
                fields.option("rr", changes.mode.map(|mode| mode as u8));
                records.replace_or_add("group", group, fields);
            }
            Self::Zone { index, changes } => {
                let mut fields = records.fields("zone", *index).ok_or(INVALID_ZONE)?;
                if let Some(changes) = changes {
                    fields.zone(changes, records.count("group"))?;
                    records.replace_or_add("zone", *index, fields);
                } else {
                    records.remove("zone", *index);
                }
            }
            Self::ZoneSampleMarker {
                index,
                marker,
                frame,
            } => {
                let mut fields = records.fields("zone", *index).ok_or(INVALID_ZONE)?;
                fields.marker(*marker, *frame)?;
                records.replace_or_add("zone", *index, fields);
            }
            Self::ZoneSampleMarkers { index, frames } => {
                let mut fields = records.fields("zone", *index).ok_or(INVALID_ZONE)?;
                for (marker, frame) in [
                    MosaicSampleMarker::Start,
                    MosaicSampleMarker::End,
                    MosaicSampleMarker::LoopStart,
                    MosaicSampleMarker::LoopEnd,
                ]
                .into_iter()
                .zip(frames)
                {
                    if frame.is_some() {
                        fields.marker(marker, *frame)?;
                    }
                }
                records.replace_or_add("zone", *index, fields);
            }
            Self::GroupExclusive {
                index,
                exclusive,
                off_by,
            } => {
                if *index >= records.count("group") {
                    return Err(INVALID_GROUP);
                }
                if exclusive.is_some_and(|v| v > 64)
                    || off_by.is_some_and(|v| v > 64)
                    || (exclusive.is_none() && off_by.is_none())
                {
                    return Err(SessionError::InvalidEdit("invalid Mosaic exclusive group"));
                }
                let zones = mosaic_zone_layout(&records.lines.join("\n"))?;
                let mut found = false;
                for (line, zone) in records.zone_lines().zip(zones) {
                    if zone.group == *index {
                        let mut fields = RecordFields::read(line);
                        fields.option("excl", *exclusive);
                        fields.option("off", *off_by);
                        *line = format!("zone {}", fields.0.join(" "));
                        found = true;
                    }
                }
                if !found {
                    return Err(INVALID_ZONE);
                }
            }
            Self::ZoneStackBounds {
                index,
                keys,
                velocities,
            } => {
                let zones = mosaic_zone_layout(&records.lines.join("\n"))?;
                let selected = *zones.get(*index).ok_or(INVALID_ZONE)?;
                let changes = MosaicZoneEdit {
                    key_lo: Some(keys[0]),
                    key_hi: Some(keys[1]),
                    velocity_lo: Some(velocities[0]),
                    velocity_hi: Some(velocities[1]),
                    ..Default::default()
                };
                let group_count = records.count("group");
                for (line, zone) in records.zone_lines().zip(zones) {
                    if selected.stacked_with(zone) {
                        let mut fields = RecordFields::read(line);
                        fields.zone(&changes, group_count)?;
                        *line = format!("zone {}", fields.0.join(" "));
                    }
                }
            }
        }
        Ok(())
    }

    /// Stage a parameter edit against a path-free script snapshot.
    #[doc(hidden)]
    pub fn stage_script(&self, snapshot: &mut String) -> Result<String, SessionError> {
        let mut records = ProgramLines::read(snapshot);
        self.apply(&mut records)?;
        let next = records.lines.join("\n") + "\n";
        let summary = ndms_instruments::mosaic_program_summary(&next)?;
        *snapshot = next;
        Ok(summary)
    }

    /// Stage adding a new zone against a path-free script snapshot (Nota MosaicTools.cs 148-174).
    #[doc(hidden)]
    pub fn stage_script_add_zone(
        snapshot: &mut String,
        detected_root: u8,
        changes: &MosaicZoneEdit,
    ) -> Result<String, SessionError> {
        let mut records = ProgramLines::read(snapshot);
        let files = records.count("file");
        if files >= MAX_PROGRAM_FILES || records.count("zone") >= MAX_PROGRAM_FILES {
            return Err(SessionError::InvalidEdit(
                "Mosaic program exceeds its record limit",
            ));
        }
        if records.count("group") == 0 {
            records.lines.push("group name=Group%201".into());
        }
        let mut fields = RecordFields::default();
        fields.set("f", files);
        fields.set("root", detected_root.min(127));
        fields.set("klo", detected_root.min(127));
        fields.set("khi", detected_root.min(127));
        fields.zone(changes, records.count("group"))?;
        records.lines.push("file x".into());
        records.replace_or_add("zone", records.count("zone"), fields);
        let next = records.lines.join("\n") + "\n";
        let summary = ndms_instruments::mosaic_program_summary(&next)?;
        *snapshot = next;
        Ok(summary)
    }
}

pub(crate) fn apply(
    candidate: &mut Candidate<'_>,
    track: TrackId,
    edit: &MosaicEdit,
) -> Result<String, SessionError> {
    if matches!(edit, MosaicEdit::ResetCard) {
        reset_card(candidate, track)?;
        return Ok(String::new());
    }
    edit_program(candidate, track, |_, _, records| edit.apply(records))
}

fn reset_card(candidate: &mut Candidate<'_>, track: TrackId) -> Result<(), SessionError> {
    let index = checked_track(candidate, track)?;
    let instrument = &candidate.manifest["tracks"][index]["instrument"];
    let old = crate::device::read_native_state_from(&candidate.document, instrument)?;
    let reset = reset_card_state(old.as_deref())?;
    let changed = if reset.is_empty() {
        !instrument["state"].is_null()
    } else {
        old.as_deref() != Some(reset.as_slice())
    };
    let reference = if changed {
        candidate
            .state_prune_candidates
            .extend(instrument["state"].as_str().map(str::to_owned));
        (!reset.is_empty())
            .then(|| candidate.stage_tracked_state(&reset))
            .transpose()?
    } else {
        None
    };
    let instrument = crate::edit::object(
        &mut candidate.manifest["tracks"][index]["instrument"],
        "instrument",
    )?;
    if let Some(reference) = reference {
        instrument.insert("state".into(), json!(reference));
    } else if changed {
        instrument.remove("state");
    }
    if instrument
        .get("mosaicProgramText")
        .is_some_and(Value::is_string)
    {
        instrument.remove("mosaicProgramText");
    }
    if let Some(Value::Object(tag)) = instrument.get_mut("preset") {
        tag.remove("id");
        tag.remove("name");
        tag.remove("loaded");
        if tag.is_empty() {
            instrument.remove("preset");
        }
    }
    // Existing sample grants can also be used by direct paths inside opaque device state.
    if instrument
        .get("mosaicSamples")
        .and_then(Value::as_array)
        .is_some_and(|table| plain_sample_table(table))
    {
        instrument.remove("mosaicSamples");
    }
    Ok(())
}

fn reset_card_state(old: Option<&[u8]>) -> Result<Vec<u8>, SessionError> {
    let params = REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == MOSAIC)
        .unwrap()
        .parameters;
    let view = params.iter().position(|param| param.id == "view").unwrap();
    let Ok(values) = ndms_instruments::parameter_values(MOSAIC, old) else {
        return Ok(Vec::new());
    };
    if values[view] == params[view].default {
        return Ok(Vec::new());
    }
    Ok(with_parameter_value(MOSAIC, None, view, values[view])?)
}

fn mosaic_rack_at(
    root: &RackState,
    outer_chain: Option<usize>,
) -> Result<&RackState, SessionError> {
    let Some(outer_chain) = outer_chain else {
        return Ok(root);
    };
    (root.kind == RackKind::Instrument)
        .then(|| root.chains.get(outer_chain))
        .flatten()
        .map(|chain| &chain.instrument)
        .filter(|child| child.kind == 4 && child.plugin_id.is_empty())
        .and_then(|child| child.payload.rack())
        .filter(|rack| rack.kind == RackKind::Drum)
        .ok_or(SessionError::InvalidEdit("unknown nested drum rack"))
}

fn rack_mosaic_state(rack: &RackState, chain: usize) -> Result<&[u8], SessionError> {
    rack.chains
        .get(chain)
        .map(|chain| &chain.instrument)
        .filter(|child| {
            matches!(rack.kind, RackKind::Instrument | RackKind::Drum)
                && child.kind == MOSAIC
                && child.plugin_id.is_empty()
        })
        .and_then(|child| child.payload.bytes())
        .ok_or(SessionError::InvalidEdit(
            "chain needs a native Mosaic instrument",
        ))
}

pub(crate) fn rack_reset_slots(
    rack: &RackState,
    chain: usize,
) -> Result<BTreeSet<usize>, SessionError> {
    Ok(program_slots(rack_mosaic_state(rack, chain)?))
}

fn program_slots(old: &[u8]) -> BTreeSet<usize> {
    authoring_program(Some(old))
        .ok()
        .and_then(bundle_slot_tokens)
        .map(|files| files.slots)
        .into_iter()
        .flatten()
        .map(|(_, slot)| slot)
        .collect()
}

pub(crate) fn prune_reset_slots(
    candidate: &mut Candidate<'_>,
    position: crate::identity::DevicePosition,
    rack: &mut RackState,
    removed: BTreeSet<usize>,
) -> Result<(), SessionError> {
    let mut programs = Vec::new();
    rack_programs(rack, &mut programs);
    prune_program_slots(candidate, position, programs, removed)
}

fn prune_program_slots(
    candidate: &mut Candidate<'_>,
    position: crate::identity::DevicePosition,
    programs: Vec<&mut Vec<u8>>,
    mut removed: BTreeSet<usize>,
) -> Result<(), SessionError> {
    let node = crate::device::get(candidate, position);
    let Some(table) = node["mosaicSamples"]
        .as_array()
        .filter(|table| !removed.is_empty() && plain_sample_table(table))
    else {
        return Ok(());
    };
    let Some(tokens) = programs
        .iter()
        .map(|state| bundle_slot_tokens(authoring_program(Some(state)).ok()?))
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(());
    };
    for (_, slot) in tokens.iter().flat_map(|files| &files.slots) {
        if *slot >= table.len() {
            return Ok(());
        }
        removed.remove(slot);
    }
    if removed.is_empty() {
        return Ok(());
    }

    let mut kept = Vec::with_capacity(table.len());
    let mut remap = Vec::with_capacity(table.len());
    for (slot, row) in table.iter().enumerate() {
        remap.push(kept.len());
        if !removed.contains(&slot) {
            kept.push(row.clone());
        }
    }
    if kept.len() == table.len() {
        return Ok(());
    }
    // A sibling may name a staged file directly, including via a percent-encoded
    // path in its binary program. A manifest-only reference check cannot see it.
    let mut unused = Vec::new();
    if tokens.iter().all(|files| !files.has_direct_files) {
        for slot in removed {
            if let Some(path) = table.get(slot).and_then(|row| row["sample"].as_str()) {
                unused.push(path.to_owned());
            }
        }
    }
    candidate.sample_prune_candidates.extend(unused);
    for (state, tokens) in programs.into_iter().zip(tokens) {
        let mut rewritten = None;
        for (range, slot) in tokens.slots.into_iter().rev() {
            if remap[slot] != slot {
                let program = rewritten.get_or_insert_with(|| {
                    authoring_program(Some(state))
                        .expect("validated program")
                        .to_owned()
                });
                program.replace_range(range, &format!("{MOSAIC_SAMPLE_PREFIX}{}", remap[slot]));
            }
        }
        if let Some(program) = rewritten {
            *state = with_mosaic_program(Some(state), &program)?;
        }
    }
    let node = crate::edit::object(crate::device::get_mut(candidate, position)?, "instrument")?;
    if kept.is_empty() {
        node.remove("mosaicSamples");
    } else {
        node.insert("mosaicSamples".into(), Value::Array(kept));
    }
    Ok(())
}

fn plain_sample_table(table: &[Value]) -> bool {
    // Opaque per-slot metadata can depend on the original table indices.
    table.iter().all(|row| {
        row.as_object()
            .is_some_and(|fields| fields.len() == 1 && row["sample"].is_string())
    })
}

fn rack_programs<'a>(rack: &'a mut RackState, programs: &mut Vec<&'a mut Vec<u8>>) {
    for chain in &mut rack.chains {
        let child = &mut chain.instrument;
        match &mut child.payload {
            Payload::Rack(nested) => rack_programs(nested, programs),
            Payload::Bytes(state) if child.kind == MOSAIC && child.plugin_id.is_empty() => {
                programs.push(state);
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct ProgramFiles {
    slots: Vec<(Range<usize>, usize)>,
    has_direct_files: bool,
}

fn bundle_slot_tokens(text: &str) -> Option<ProgramFiles> {
    ndms_instruments::mosaic_program_summary(text).ok()?;
    let mut tokens = ProgramFiles::default();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let mut fields = line.split_ascii_whitespace();
        if fields.next() != Some("file") {
            continue;
        }
        let Some(source) = fields.next() else {
            continue;
        };
        let source = fields
            .find_map(|field| field.strip_prefix("copy="))
            .unwrap_or(source);
        if let Some(slot) = ndms_instruments::mosaic_bundle_sample_index(source).ok()? {
            let at = start + (source.as_ptr() as usize - line.as_ptr() as usize);
            tokens.slots.push((at..at + source.len(), slot));
        } else {
            tokens.has_direct_files = true;
        }
    }
    Some(tokens)
}

pub(crate) fn apply_rack(
    rack: &mut RackState,
    chain: usize,
    edit: &MosaicEdit,
) -> Result<bool, SessionError> {
    let old = rack_mosaic_state(rack, chain)?;
    let state = if matches!(edit, MosaicEdit::ResetCard) {
        reset_card_state(Some(old))?
    } else {
        let text = authoring_program(Some(old))?;
        let mut records = ProgramLines::read(text);
        edit.apply(&mut records)?;
        let text = records.lines.join("\n") + "\n";
        ndms_instruments::mosaic_program_summary(&text)?;
        with_mosaic_program(Some(old), &text)?
    };
    if old == state {
        return Ok(false);
    }
    rack.chains[chain].instrument.payload = Payload::Bytes(state);
    Ok(true)
}

fn script_mosaic_snapshot(text: &str) -> Result<String, SessionError> {
    let mut zones = mosaic_zone_layout(text)?.into_iter();
    if text.is_empty() {
        return Ok(String::new());
    }

    let mut snapshot = String::from("mosaic 1\n");
    for line in mosaic_program_lines(text) {
        let mut fields = line.split_ascii_whitespace();
        let Some(record) = fields.next() else {
            continue;
        };
        match record {
            "file" => snapshot.push_str("file x\n"),
            "group" | "zone" => {
                snapshot.push_str(record);
                if record == "zone"
                    && let Some(zone) = zones.next()
                {
                    snapshot.push_str(&format!(" f={}", zone.file));
                }
                // Keep only fields used to compute summaries or validate edits.
                for field in fields {
                    if let Some((key, value)) = field.split_once('=')
                        && matches!(
                            key,
                            "g" | "klo"
                                | "khi"
                                | "vlo"
                                | "vhi"
                                | "root"
                                | "gain"
                                | "tune"
                                | "xf"
                                | "seq"
                                | "trig"
                        )
                        && value.parse::<f64>().is_ok_and(f64::is_finite)
                    {
                        snapshot.push(' ');
                        snapshot.push_str(field);
                    }
                }
                snapshot.push('\n');
            }
            _ => {}
        }
    }
    Ok(snapshot)
}

impl ProjectSession {
    /// Capture Mosaic ordinals and numeric fields for script staging without handing
    /// the worker any file reference, source metadata or saved name.
    #[doc(hidden)]
    pub fn script_mosaic_snapshot(
        &self,
        track: TrackId,
        max_state_bytes: u64,
    ) -> Result<String, SessionError> {
        let index = self
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        let track = &self.document().manifest()["tracks"][index];
        if !is_mosaic(track) {
            return Err(SessionError::InvalidEdit(
                "track needs a native Mosaic instrument",
            ));
        }
        let state = crate::device::read_native_state_with_limit(
            self.document(),
            &track["instrument"],
            max_state_bytes,
        )?;
        let text = authoring_program(state.as_deref())?;
        script_mosaic_snapshot(text)
    }

    pub fn edit_mosaic_group(
        &mut self,
        expected: Stamp,
        track: TrackId,
        group: Option<usize>,
        changes: &MosaicGroupEdit,
    ) -> Result<String, SessionError> {
        self.edit_mosaic(
            expected,
            track,
            MosaicEdit::Group {
                index: group,
                changes: changes.clone(),
            },
        )
    }

    pub fn edit_mosaic_zone(
        &mut self,
        expected: Stamp,
        track: TrackId,
        zone: usize,
        changes: Option<&MosaicZoneEdit>,
    ) -> Result<String, SessionError> {
        self.edit_mosaic(
            expected,
            track,
            MosaicEdit::Zone {
                index: zone,
                changes: changes.copied(),
            },
        )
    }

    fn edit_mosaic(
        &mut self,
        expected: Stamp,
        track: TrackId,
        edit: MosaicEdit,
    ) -> Result<String, SessionError> {
        self.check_stamp(expected)?;
        let mut summary = String::new();
        let preview = self.build_preview(
            expected,
            |candidate| {
                summary = apply(candidate, track, &edit)?;
                Ok(())
            },
            false,
        )?;
        self.commit_preview(preview)?;
        Ok(summary)
    }
}

pub(crate) fn assign_zone(
    candidate: &mut Candidate<'_>,
    track: TrackId,
    changes: &MosaicZoneEdit,
    asset: PreparedAudio,
    detected_root: u8,
    name: &str,
) -> Result<(), SessionError> {
    edit_program(candidate, track, |candidate, index, records| {
        let files = records.count("file");
        if files >= MAX_PROGRAM_FILES || records.count("zone") >= MAX_PROGRAM_FILES {
            return Err(SessionError::InvalidEdit(
                "Mosaic program exceeds its record limit",
            ));
        }
        if records.count("group") == 0 {
            records.lines.push("group name=Group%201".into());
        }
        let mut fields = RecordFields::default();
        fields.set("f", files);
        fields.set("root", detected_root);
        fields.set("klo", detected_root);
        fields.set("khi", detected_root);
        if let Some(named) = ndms_instruments::detect_root(name) {
            fields.set("named", named);
        }
        fields.zone(changes, records.count("group"))?;
        let path = asset.path().to_str().ok_or(SessionError::InvalidEdit(
            "prepared sample has non-UTF-8 reference",
        ))?;
        let sample = json!({"sample":path});
        candidate.document = Cow::Owned(candidate.document.with_prepared_audio_asset(asset)?);
        let table = &mut candidate.manifest["tracks"][index]["instrument"]["mosaicSamples"];
        if table.is_null() {
            *table = json!([]);
        }
        let table = table
            .as_array_mut()
            .ok_or(SessionError::MalformedField("mosaicSamples"))?;
        let slot = table.len();
        table.push(sample);
        records
            .lines
            .push(format!("file {MOSAIC_SAMPLE_PREFIX}{slot}"));
        records.replace_or_add("zone", records.count("zone"), fields);
        Ok(())
    })?;
    Ok(())
}

fn edit_program(
    candidate: &mut Candidate<'_>,
    track: TrackId,
    change: impl FnOnce(&mut Candidate<'_>, usize, &mut ProgramLines) -> Result<(), SessionError>,
) -> Result<String, SessionError> {
    let index = checked_track(candidate, track)?;
    let instrument = &candidate.manifest["tracks"][index]["instrument"];
    let old = crate::device::read_native_state_from(&candidate.document, instrument)?;
    let text = authoring_program(old.as_deref())?;
    let mut records = ProgramLines::read(text);
    change(candidate, index, &mut records)?;
    let text = records.lines.join("\n") + "\n";
    let summary = ndms_instruments::mosaic_program_summary(&text)?;
    let state = with_mosaic_program(old.as_deref(), &text)?;
    let reference = candidate.stage_tracked_state(&state)?;
    set_program_reference(candidate, index, reference)?;
    Ok(summary)
}

struct ProgramLines {
    lines: Vec<String>,
}

impl ProgramLines {
    fn read(text: &str) -> Self {
        if text.is_empty() {
            return Self {
                lines: vec!["mosaic 1".into()],
            };
        }
        let mut program = Self {
            lines: mosaic_program_lines(text).map(str::to_owned).collect(),
        };
        if program.count("group") == 0 {
            program.lines.push("group name=Group%201".into());
        }
        program
    }

    fn zone_lines(&mut self) -> impl Iterator<Item = &mut String> {
        self.lines
            .iter_mut()
            .filter(|line| line.split_ascii_whitespace().next() == Some("zone"))
    }

    fn records<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = usize> + 'a {
        self.lines
            .iter()
            .enumerate()
            .filter(move |(_, line)| line.split_ascii_whitespace().next() == Some(kind))
            .map(|(index, _)| index)
    }

    fn count(&self, kind: &str) -> usize {
        self.records(kind).count()
    }

    fn fields(&self, kind: &str, ordinal: usize) -> Option<RecordFields> {
        let index = self.records(kind).nth(ordinal)?;
        Some(RecordFields::read(&self.lines[index]))
    }

    fn replace_or_add(&mut self, kind: &str, ordinal: usize, fields: RecordFields) {
        let index = self.records(kind).nth(ordinal);
        let line = format!("{kind} {}", fields.0.join(" "));
        if let Some(index) = index {
            self.lines[index] = line;
        } else {
            self.lines.push(line);
        }
    }

    fn remove(&mut self, kind: &str, ordinal: usize) {
        let index = self.records(kind).nth(ordinal).expect("record exists");
        self.lines.remove(index);
    }
}

#[derive(Default)]
struct RecordFields(Vec<String>);

impl RecordFields {
    fn read(line: &str) -> Self {
        Self(
            line.split_ascii_whitespace()
                .skip(1)
                .map(str::to_owned)
                .collect(),
        )
    }

    fn set(&mut self, key: &str, value: impl std::fmt::Display) {
        let value = format!("{key}={value}");
        if let Some(field) = self
            .0
            .iter_mut()
            .find(|field| field.split_once('=').is_some_and(|(name, _)| name == key))
        {
            *field = value;
        } else {
            self.0.push(value);
        }
    }

    fn option(&mut self, key: &str, value: Option<impl std::fmt::Display>) {
        if let Some(value) = value {
            self.set(key, value);
        }
    }

    fn number(
        &mut self,
        key: &str,
        value: Option<f64>,
        min: f64,
        max: f64,
    ) -> Result<(), SessionError> {
        if let Some(value) = value {
            if !value.is_finite() {
                return Err(SessionError::InvalidEdit("non-finite Mosaic value"));
            }
            self.set(key, value.clamp(min, max));
        }
        Ok(())
    }

    fn range(&mut self, keys: [&str; 2], edits: [Option<u8>; 2]) {
        if edits == [None, None] {
            return;
        }
        let mut defaults = [0, 127];
        for ((key, edit), default) in keys.into_iter().zip(edits).zip(&mut defaults) {
            *default = edit
                .or_else(|| {
                    self.0
                        .iter()
                        .filter_map(|field| field.split_once('='))
                        .find(|(name, _)| *name == key)
                        .and_then(|(_, value)| value.parse::<f64>().ok())
                        .map(|value| value as u8)
                })
                .unwrap_or(*default)
                .min(127);
        }
        defaults.sort_unstable();
        for (key, value) in keys.into_iter().zip(defaults) {
            self.set(key, value);
        }
    }

    fn marker(
        &mut self,
        marker: MosaicSampleMarker,
        frame: Option<u32>,
    ) -> Result<(), SessionError> {
        use MosaicSampleMarker::*;
        if matches!(marker, End | LoopEnd) && frame == Some(0) {
            return Err(SessionError::InvalidEdit(
                "Mosaic end marker must be positive",
            ));
        }
        let (key, default) = match marker {
            Start => ("s", 0),
            End => ("e", -1),
            LoopStart => ("ls", -1),
            LoopEnd => ("le", -1),
        };
        self.set(key, frame.map_or(default, i64::from));
        Ok(())
    }

    fn zone(&mut self, edit: &MosaicZoneEdit, group_count: usize) -> Result<(), SessionError> {
        if edit.group.is_some_and(|group| group >= group_count) {
            return Err(INVALID_GROUP);
        }
        self.option("root", edit.root.map(|root| root.min(127)));
        self.range(["klo", "khi"], [edit.key_lo, edit.key_hi]);
        self.range(["vlo", "vhi"], [edit.velocity_lo, edit.velocity_hi]);
        self.number("tune", edit.tune_cents, -1200.0, 1200.0)?;
        self.number("gain", edit.gain_db, -60.0, 24.0)?;
        self.number("pan", edit.pan, -1.0, 1.0)?;
        self.option("lm", edit.loop_mode.map(|mode| mode as u8));
        self.number("xf", edit.crossfade, 0.0, 2.0)?;
        self.option("g", edit.group);
        self.option("seq", edit.step.map(|step| step.max(1)));
        self.option("trig", edit.release.map(u8::from));
        Ok(())
    }
}

fn escape_name(name: &str) -> String {
    let mut text = String::with_capacity(name.len());
    for character in name.chars() {
        if matches!(character, ' ' | '%' | '=') {
            text.push_str(&format!("%{:02X}", u32::from(character)));
        } else {
            text.push(character);
        }
    }
    text
}
