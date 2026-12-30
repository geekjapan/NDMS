// SPDX-License-Identifier: AGPL-3.0-only
// RhythmMachine state and actions follow Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_racks::{Payload, RackKind, RackState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::edit::{Candidate, object};
use crate::rack_edit::children;
use crate::{SessionError, TrackId};

mod factory_kit;
pub(crate) use factory_kit::{factory_kit_controls, install_factory_kit};
pub(crate) mod script_controls;
pub use script_controls::ScriptRhythmControls;
mod tail;
use tail::{FX_LIMIT, Tail};
pub use tail::{RhythmFx, RhythmMacro, RhythmMacroTarget};

pub fn can_audition_rhythm(track: &Value) -> bool {
    let instrument = &track["instrument"];
    track["type"] == 1
        && instrument["kind"] == 12
        && instrument["bypassed"] != true
        && (instrument["pluginId"].is_null() || instrument["pluginId"].as_str() == Some(""))
}

const VOICES: usize = 8;
const BANKS: usize = 4;
const STEPS: usize = 16;
const BANK_BYTES: usize = VOICES * STEPS * 3;
pub(super) const MACRO_START: usize = 85;
pub(super) const BANK_PARAM: usize = 93;
const PARAM_COUNT: usize = 95;
const MASK_TAGS: [&[u8]; 2] = [b"RFX1", b"RMC1"];

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RhythmStep {
    pub on: bool,
    pub velocity: f32,
    pub accent: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RhythmRow {
    pub voice: u8,
    pub steps: [RhythmStep; STEPS],
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum RhythmEdit {
    SelectBank {
        bank: u8,
    },
    SelectVoice {
        voice: u8,
    },
    ClearBank {
        bank: u8,
    },
    ClearVoice {
        voice: u8,
    },
    CopyBank {
        from: u8,
        to: u8,
    },
    SetStep {
        voice: u8,
        index: u8,
        step: RhythmStep,
    },
    ReplacePattern {
        rows: Vec<RhythmRow>,
    },
    SetParameters {
        values: Vec<(usize, f32)>,
    },
    SetVoiceSource {
        voice: u8,
        sample: bool,
    },
    AddVoiceFx {
        voice: u8,
        kind: u32,
    },
    RemoveVoiceFx {
        voice: u8,
        index: u8,
    },
    SetVoiceFx {
        voice: u8,
        index: u8,
        values: Vec<(usize, f32)>,
        bypassed: Option<bool>,
    },
    SetMacro {
        index: u8,
        value: Option<f32>,
        name: Option<String>,
    },
    MapMacro {
        index: u8,
        target: RhythmMacroDestination,
        minimum: f32,
        maximum: f32,
    },
    SetMacroRange {
        mapping: usize,
        minimum: f32,
        maximum: f32,
    },
    UnmapMacro {
        mapping: usize,
    },
    ClearMacroMappings {
        index: u8,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RhythmMacroDestination {
    Parameter {
        index: usize,
    },
    VoiceEffect {
        voice: u8,
        device: u8,
        parameter: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RhythmState {
    pub current_bank: u8,
    pub selected_voice: u8,
    pub parameters: Vec<f32>,
    pub banks: [[[RhythmStep; STEPS]; VOICES]; BANKS],
    pub sample_sources: [bool; VOICES],
    #[serde(skip)]
    pub factory_kit_id: Option<String>,
}

#[derive(Clone, Copy)]
struct Layout {
    param_count: usize,
    selection: usize,
    pattern: usize,
    sources: usize,
    source_len: usize,
}

impl Layout {
    fn parse(bytes: &[u8]) -> Result<Self, SessionError> {
        let param_count = match bytes.get(..4) {
            Some(b"RTH1") => 60,
            Some(b"RTH2") => MACRO_START,
            Some(b"RTH3") => BANK_PARAM,
            Some(b"RTH4") => PARAM_COUNT,
            _ => return Err(invalid_state()),
        };
        let selection = 4 + param_count * 4;
        let pattern = selection + 4;
        let sources = pattern + BANKS * BANK_BYTES;
        let mut suffix = bytes.get(sources..).ok_or_else(invalid_state)?;
        let mut source_len = 0;
        while source_len < VOICES
            && !suffix.is_empty()
            && !MASK_TAGS.iter().any(|tag| suffix.starts_with(tag))
        {
            suffix = &suffix[1..];
            source_len += 1;
        }
        Tail::read(suffix)?;
        Ok(Self {
            param_count,
            selection,
            pattern,
            sources,
            source_len,
        })
    }

    fn bank(&self, bank: usize) -> Range<usize> {
        let start = self.pattern + bank * BANK_BYTES;
        start..start + BANK_BYTES
    }

    fn row(&self, bank: usize, voice: usize) -> Range<usize> {
        let start = self.bank(bank).start + voice * STEPS * 3;
        start..start + STEPS * 3
    }
}

fn defaults() -> impl Iterator<Item = f32> {
    ndms_instruments::REGISTRATIONS
        .iter()
        .find(|device| device.kind == 12)
        .expect("Rhythm registration")
        .parameters
        .iter()
        .map(|parameter| parameter.default)
}

fn initial_bytes() -> Vec<u8> {
    let mut bytes = b"RTH4".to_vec();
    bytes.extend(defaults().flat_map(f32::to_le_bytes));
    let pattern = bytes.len() + 4;
    bytes.resize(pattern + BANKS * BANK_BYTES + VOICES, 0);
    for step in (0..16).step_by(4) {
        let kick = pattern + step * 3;
        let hat = pattern + (4 * STEPS + step + 2) * 3;
        bytes[kick..][..3].copy_from_slice(&[1, 200, 0]);
        bytes[hat..][..3].copy_from_slice(&[1, 150, 0]);
    }
    bytes
}

fn invalid_state() -> SessionError {
    SessionError::InvalidEdit("unsupported or invalid Rhythm state")
}

fn read_bytes(document: &ProjectDocument, instrument: &Value) -> Result<Vec<u8>, SessionError> {
    check_state_reference(instrument)?;
    Ok(super::read_native_state_from(document, instrument)?.unwrap_or_else(initial_bytes))
}

fn check_state_reference(instrument: &Value) -> Result<(), SessionError> {
    if let Some(reference) = instrument["state"]
        .as_str()
        .filter(|value| !value.is_empty())
        && !reference.replace('\\', "/").starts_with("plugin-states/")
    {
        return Err(invalid_state());
    }
    Ok(())
}

fn check_instrument(instrument: &Value) -> Result<(), SessionError> {
    if instrument["kind"].as_i64() == Some(12)
        && instrument["pluginId"].as_str().is_none_or(str::is_empty)
    {
        return Ok(());
    }
    Err(SessionError::InvalidEdit(
        "expected a native Rhythm instrument",
    ))
}

fn params(bytes: &[u8], layout: Layout) -> Vec<f32> {
    let mut values: Vec<_> = defaults().collect();
    for (value, stored) in values
        .iter_mut()
        .zip(bytes[4..layout.selection].chunks_exact(4))
    {
        let stored = f32::from_le_bytes(stored.try_into().expect("fixed length"));
        if stored.is_finite() {
            *value = stored.clamp(0., 1.);
        }
    }
    if layout.param_count < PARAM_COUNT {
        values[BANK_PARAM] = f32::from(bytes[layout.selection].min(3)) / 3.;
    }
    values
}

fn bank(parameter: f32) -> usize {
    (parameter * 3.).round() as usize
}

#[derive(Clone, Copy)]
struct VoiceSample<'a> {
    row: usize,
    reference: &'a str,
    synth: bool,
}

fn voice_samples(instrument: &Value) -> Result<[Option<VoiceSample<'_>>; VOICES], SessionError> {
    let Some(value) = instrument
        .get("voiceSamples")
        .filter(|value| !value.is_null())
    else {
        return Ok([None; VOICES]);
    };
    let mut result = [None; VOICES];
    for (index, row) in value
        .as_array()
        .ok_or(SessionError::MalformedField("voiceSamples"))?
        .iter()
        .enumerate()
    {
        let reference = match &row["sample"] {
            Value::Null => continue,
            Value::String(path) if path.is_empty() => continue,
            Value::String(path) => path.as_str(),
            _ => return Err(SessionError::MalformedField("voiceSamples.sample")),
        };
        // Nota skips a pad outside the machine and lets the last row for a pad win.
        let voice = match &row["voice"] {
            Value::Null => 0,
            voice => voice
                .as_i64()
                .ok_or(SessionError::MalformedField("voiceSamples.voice"))?,
        };
        let Some(voice) = usize::try_from(voice)
            .ok()
            .and_then(|voice| result.get_mut(voice))
        else {
            continue;
        };
        let synth = row["synth"]
            .is_null()
            .then_some(false)
            .or_else(|| row["synth"].as_bool())
            .ok_or(SessionError::MalformedField("voiceSamples.synth"))?;
        *voice = Some(VoiceSample {
            row: index,
            reference,
            synth,
        });
    }
    Ok(result)
}

fn source_at(bytes: &[u8], layout: Layout, voice: usize, sample: Option<VoiceSample<'_>>) -> bool {
    sample.map_or_else(
        || voice < layout.source_len && bytes[layout.sources + voice] == 1,
        |sample| !sample.synth,
    )
}

pub(crate) fn read_fx(
    document: &ProjectDocument,
    instrument: &Value,
    voice: u8,
) -> Result<Vec<RhythmFx>, SessionError> {
    check_instrument(instrument)?;
    decode_fx(&read_bytes(document, instrument)?, voice)
}

fn decode_fx(bytes: &[u8], voice: u8) -> Result<Vec<RhythmFx>, SessionError> {
    let voice = checked(voice, VOICES)?;
    let layout = Layout::parse(bytes)?;
    Ok(Tail::read(&bytes[layout.sources + layout.source_len..])?.voice(voice))
}

pub struct RhythmMacroEditor {
    pub macros: Vec<RhythmMacro>,
    /// Opaque inserts keep their slot but cannot receive parameter edits.
    pub effects: [Vec<Option<RhythmFx>>; VOICES],
}

impl crate::ProjectSession {
    pub fn rhythm_macro_editor(&self, track: TrackId) -> Result<RhythmMacroEditor, SessionError> {
        let index = self
            .track_index(track)
            .ok_or(SessionError::UnknownTrack(track))?;
        let instrument = crate::rhythm_instrument(self.document(), index)?;
        check_instrument(instrument)?;
        macro_editor(&read_bytes(self.document(), instrument)?)
    }
}

fn macro_editor(bytes: &[u8]) -> Result<RhythmMacroEditor, SessionError> {
    let layout = Layout::parse(bytes)?;
    let tail = Tail::read(&bytes[layout.sources + layout.source_len..])?;
    Ok(RhythmMacroEditor {
        macros: tail.macros(&params(bytes, layout))?,
        effects: tail.macro_effects(),
    })
}

/// The Rhythm of a rack chain. The rack keeps its state, and its voices have no sample files.
pub struct RackRhythm(Vec<u8>);

impl RackRhythm {
    pub fn read(instrument: &ndms_racks::Child) -> Result<Self, SessionError> {
        if instrument.kind != 12 || !instrument.plugin_id.is_empty() {
            return Err(SessionError::InvalidEdit(
                "expected a native Rhythm instrument",
            ));
        }
        let state = instrument.payload.bytes().ok_or_else(invalid_state)?;
        Ok(Self(if state.is_empty() {
            initial_bytes()
        } else {
            state.to_vec()
        }))
    }

    pub fn state(&self) -> Result<RhythmState, SessionError> {
        decode_state(&self.0, [None; VOICES])
    }

    pub fn voice_fx(&self, voice: u8) -> Result<Vec<RhythmFx>, SessionError> {
        decode_fx(&self.0, voice)
    }

    pub fn macro_editor(&self) -> Result<RhythmMacroEditor, SessionError> {
        macro_editor(&self.0)
    }
}

pub(crate) fn read_macros(
    document: &ProjectDocument,
    instrument: &Value,
) -> Result<Vec<RhythmMacro>, SessionError> {
    check_instrument(instrument)?;
    let bytes = read_bytes(document, instrument)?;
    let layout = Layout::parse(&bytes)?;
    Tail::read(&bytes[layout.sources + layout.source_len..])?.macros(&params(&bytes, layout))
}

pub(crate) fn read(
    document: &ProjectDocument,
    instrument: &Value,
) -> Result<RhythmState, SessionError> {
    check_instrument(instrument)?;
    decode_state(
        &read_bytes(document, instrument)?,
        voice_samples(instrument)?,
    )
}

fn decode_state(
    bytes: &[u8],
    samples: [Option<VoiceSample<'_>>; VOICES],
) -> Result<RhythmState, SessionError> {
    let layout = Layout::parse(bytes)?;
    let parameters = params(bytes, layout);
    let tail = Tail::read(&bytes[layout.sources + layout.source_len..])?;
    Ok(RhythmState {
        factory_kit_id: tail.kit_id().map(str::to_owned),
        current_bank: bank(parameters[BANK_PARAM]) as u8,
        selected_voice: bytes[layout.selection + 1].min(7),
        parameters,
        banks: read_banks(bytes, layout),
        sample_sources: std::array::from_fn(|voice| {
            source_at(bytes, layout, voice, samples[voice])
        }),
    })
}

fn read_banks(bytes: &[u8], layout: Layout) -> [[[RhythmStep; STEPS]; VOICES]; BANKS] {
    std::array::from_fn(|bank| {
        std::array::from_fn(|voice| {
            let row = &bytes[layout.row(bank, voice)];
            std::array::from_fn(|index| {
                let start = index * 3;
                RhythmStep {
                    on: row[start] != 0,
                    velocity: f32::from(row[start + 1]) / 255.,
                    accent: row[start + 2] != 0,
                }
            })
        })
    })
}

/// Saved pattern controls and steps only, with no audio, parameters or sample references.
pub struct ScriptRhythmPattern {
    pub current_bank: u8,
    pub selected_voice: u8,
    pub banks: [[[RhythmStep; STEPS]; VOICES]; BANKS],
}

impl ScriptRhythmPattern {
    pub fn for_new_instrument() -> Self {
        let bytes = initial_bytes();
        let layout = Layout::parse(&bytes).expect("valid built-in Rhythm defaults");
        Self::decode(&bytes, layout)
    }

    fn decode(bytes: &[u8], layout: Layout) -> Self {
        Self {
            current_bank: bank(params(bytes, layout)[BANK_PARAM]) as u8,
            selected_voice: bytes[layout.selection + 1].min(7),
            banks: read_banks(bytes, layout),
        }
    }
}

pub(crate) fn script_pattern(
    document: &ProjectDocument,
    instrument: &Value,
) -> Result<ScriptRhythmPattern, SessionError> {
    check_instrument(instrument)?;
    check_state_reference(instrument)?;
    // shortcut: larger native states have no script snapshot until bounded prefix decoding is available.
    let bytes = super::read_native_state_with_limit(document, instrument, 256 * 1024)?
        .unwrap_or_else(initial_bytes);
    let layout = Layout::parse(&bytes)?;
    Ok(ScriptRhythmPattern::decode(&bytes, layout))
}

pub(crate) fn assign_sample(
    edit: &mut Candidate<'_>,
    track: TrackId,
    voice: u8,
    asset: PreparedAudio,
    name: &str,
) -> Result<(), SessionError> {
    let index = edit.track_index(track)?;
    edit.clip_track(index, crate::ClipKind::Midi)?;
    let instrument = &edit.manifest["tracks"][index]["instrument"];
    check_instrument(instrument)?;
    let voice_index = checked(voice, VOICES)?;
    let previous = voice_samples(instrument)?[voice_index];
    if let Some(sample) = previous
        && edit
            .document
            .prepared_audio(std::path::Path::new(sample.reference))
            .is_some()
    {
        edit.sample_prune_candidates
            .insert(sample.reference.to_owned());
    }
    let row = previous.map(|sample| sample.row);
    let path = asset.path().to_str().ok_or(SessionError::InvalidEdit(
        "prepared sample has non-UTF-8 reference",
    ))?;
    let field = &mut edit.manifest["tracks"][index]["instrument"]["voiceSamples"];
    if field.is_null() {
        *field = json!([]);
    }
    let rows = field
        .as_array_mut()
        .ok_or(SessionError::MalformedField("voiceSamples"))?;
    let row = row.unwrap_or_else(|| {
        rows.push(json!({"voice": voice}));
        rows.len() - 1
    });
    let sample = object(&mut rows[row], "voiceSamples")?;
    sample.remove("source");
    sample.insert("sample".into(), json!(path));
    sample.insert("synth".into(), json!(false));
    sample.insert("name".into(), json!(name));
    edit.document = Cow::Owned(edit.document.with_prepared_audio_asset(asset)?);
    apply(
        edit,
        track,
        &RhythmEdit::SetParameters {
            values: sample_parameter_resets(voice_index).to_vec(),
        },
    )
}

fn sample_parameter_resets(voice: usize) -> [(usize, f32); 4] {
    let base = voice * 7;
    let region = 60 + voice * 3;
    [
        (base, 0.5),
        (base + 3, 1.0),
        (region, 0.0),
        (region + 1, 1.0),
    ]
}

pub(crate) fn automation_value(edit: &RhythmEdit) -> Option<(usize, f64)> {
    match edit {
        RhythmEdit::SelectBank { bank } if usize::from(*bank) < BANKS => {
            Some((BANK_PARAM, f64::from(f32::from(*bank) / (BANKS - 1) as f32)))
        }
        RhythmEdit::SetMacro {
            index,
            value: Some(value),
            name: None,
        } if usize::from(*index) < BANK_PARAM - MACRO_START && (0. ..=1.).contains(value) => {
            Some((MACRO_START + usize::from(*index), f64::from(*value)))
        }
        RhythmEdit::SetParameters { values } => match values.as_slice() {
            [(index, value)]
                if *index < PARAM_COUNT
                    && !(MACRO_START..BANK_PARAM).contains(index)
                    && (0. ..=1.).contains(value) =>
            {
                Some((*index, f64::from(*value)))
            }
            _ => None,
        },
        _ => None,
    }
}

pub(super) fn macro_edit(index: usize, value: f32) -> Option<RhythmEdit> {
    (MACRO_START..BANK_PARAM)
        .contains(&index)
        .then(|| RhythmEdit::SetMacro {
            index: (index - MACRO_START) as u8,
            value: Some(value),
            name: None,
        })
}

pub(crate) fn automation_edit(index: usize, value: f32) -> RhythmEdit {
    macro_edit(index, value).unwrap_or_else(|| RhythmEdit::SetParameters {
        values: vec![(index, value)],
    })
}

pub(super) fn apply(
    edit: &mut Candidate<'_>,
    track: TrackId,
    request: &RhythmEdit,
) -> Result<(), SessionError> {
    let track = edit.track_index(track)?;
    edit.clip_track(track, crate::ClipKind::Midi)?;
    let instrument = &edit.manifest["tracks"][track]["instrument"];
    check_instrument(instrument)?;
    let original = read_bytes(&edit.document, instrument)?;
    let mut next = original.clone();
    let mut source_row = None;
    if let RhythmEdit::SetVoiceSource { voice, sample } = request {
        let voice = checked(*voice, VOICES)?;
        let recorded = voice_samples(instrument)?[voice];
        if source_at(&next, Layout::parse(&next)?, voice, recorded) == *sample {
            return Ok(());
        }
        if *sample {
            let reference = recorded
                .ok_or(SessionError::InvalidEdit("Rhythm voice has no sample"))?
                .reference;
            if edit
                .document
                .resident_sample(std::path::Path::new(reference))
                .is_none()
            {
                edit.document.resolve_sample(reference)?;
            }
        }
        source_row = recorded.map(|recorded| (recorded.row, *sample));
    }
    let change = change_state(&mut next, request)?;
    if let Some(change) = change.ids {
        if let FxIdentityEdit::Remove(voice, index, _) = change
            && !edit.document.midi_map_rows().is_empty()
        {
            edit.sync_track_sidecars()?;
            crate::song_midi::remove_voice_effect(edit.document.to_mut(), track, voice, index)?;
        }
        update_fx_ids(&mut edit.manifest, track, change)?;
    }
    if let Some((before, removed, after)) = change.devices
        && let Some(rhythm) = edit.ids.0[track].instrument
    {
        children::follow_voices(edit, rhythm, &before, removed, &after);
    }
    if next != original {
        let reference = edit.stage_tracked_state(&next)?;
        edit.manifest["tracks"][track]["instrument"]["state"] = json!(reference);
    }
    if let Some((row, sample)) = source_row {
        object(
            &mut edit.manifest["tracks"][track]["instrument"]["voiceSamples"][row],
            "voiceSamples",
        )?
        .insert("synth".into(), json!(!sample));
    }
    Ok(())
}

/// Edit the Rhythm of a rack chain. Returns the parameters that changed with the state.
pub(crate) fn apply_rack(
    rack: &mut RackState,
    chain: usize,
    request: &RhythmEdit,
) -> Result<Option<Vec<(usize, f32)>>, SessionError> {
    let child = rack
        .chains
        .get_mut(chain)
        .map(|chain| &mut chain.instrument)
        .filter(|_| matches!(rack.kind, RackKind::Instrument | RackKind::Drum))
        .ok_or(SessionError::InvalidEdit("chain needs a native Rhythm"))?;
    let original = RackRhythm::read(child)?.0;
    if let RhythmEdit::SetVoiceSource { sample: true, .. } = request {
        return Err(SessionError::InvalidEdit("Rhythm voice has no sample"));
    }
    let mut next = original.clone();
    change_state(&mut next, request)?;
    if next == original {
        return Ok(None);
    }
    let before = params(&original, Layout::parse(&original)?);
    let after = params(&next, Layout::parse(&next)?);
    let changed = after.into_iter().enumerate();
    let changed = changed.filter(|(index, value)| before[*index] != *value);
    child.payload = Payload::Bytes(next);
    Ok(Some(changed.collect()))
}

/// The effects of every voice before and after an edit, and the one that it removes.
type VoiceDevices = (
    Vec<children::Shape>,
    Option<(usize, usize)>,
    Vec<children::Shape>,
);

/// What a new state asks of the project around it.
#[derive(Default)]
struct Change {
    ids: Option<FxIdentityEdit>,
    devices: Option<VoiceDevices>,
}

fn change_state(next: &mut Vec<u8>, request: &RhythmEdit) -> Result<Change, SessionError> {
    let layout = Layout::parse(next)?;
    let values = params(next, layout);
    let current = bank(values[BANK_PARAM]);
    let mut change = Change::default();
    match request {
        RhythmEdit::SelectBank { bank } => {
            let selection = checked(*bank, BANKS)?;
            if layout.param_count < PARAM_COUNT {
                if current != selection {
                    next[layout.selection] = *bank;
                }
            } else {
                set_params(
                    next,
                    layout,
                    &values,
                    &[(BANK_PARAM, f32::from(*bank) / 3.)],
                )?;
            }
        }
        RhythmEdit::SelectVoice { voice } => {
            checked(*voice, VOICES)?;
            if next[layout.selection + 1].min(7) != *voice {
                next[layout.selection + 1] = *voice;
            }
        }
        RhythmEdit::ClearBank { bank } => clear(&mut next[layout.bank(checked(*bank, BANKS)?)]),
        RhythmEdit::ClearVoice { voice } => {
            clear(&mut next[layout.row(current, checked(*voice, VOICES)?)])
        }
        RhythmEdit::CopyBank { from, to } => {
            let from = checked(*from, BANKS)?;
            let to = checked(*to, BANKS)?;
            if from == to {
                return Err(SessionError::InvalidEdit("choose different Rhythm banks"));
            }
            next.copy_within(layout.bank(from), layout.bank(to).start);
        }
        RhythmEdit::SetStep { voice, index, step } => {
            let row = &mut next[layout.row(current, checked(*voice, VOICES)?)];
            write_step(&mut row[checked(*index, STEPS)? * 3..][..3], *step)?;
        }
        RhythmEdit::ReplacePattern { rows } => {
            let mut seen = [false; VOICES];
            for row in rows {
                let voice = checked(row.voice, VOICES)?;
                if std::mem::replace(&mut seen[voice], true) {
                    return Err(SessionError::InvalidEdit("duplicate Rhythm voice row"));
                }
                for (old, next) in next[layout.row(current, voice)]
                    .chunks_exact_mut(3)
                    .zip(row.steps)
                {
                    write_step(old, next)?;
                }
            }
        }
        RhythmEdit::SetParameters { values: requested } => {
            set_params(next, layout, &values, requested)?
        }
        RhythmEdit::SetVoiceSource { voice, sample } => {
            let voice = checked(*voice, VOICES)?;
            if voice >= layout.source_len {
                next.splice(
                    layout.sources + layout.source_len..layout.sources + layout.source_len,
                    std::iter::repeat_n(0, voice + 1 - layout.source_len),
                );
            }
            next[layout.sources + voice] = u8::from(*sample);
        }
        RhythmEdit::AddVoiceFx { voice, kind } => {
            let voice = checked(*voice, VOICES)?;
            edit_tail(next, layout, |tail| {
                change.ids = Some(FxIdentityEdit::Append(voice, tail.slot_count(voice)));
                let before = voice_shapes(tail);
                tail.add(voice, *kind)?;
                change.devices = Some((before, None, voice_shapes(tail)));
                Ok(())
            })?;
        }
        RhythmEdit::RemoveVoiceFx { voice, index } => {
            let voice = checked(*voice, VOICES)?;
            edit_tail(next, layout, |tail| {
                change.ids = Some(FxIdentityEdit::Remove(
                    voice,
                    usize::from(*index),
                    tail.slot_count(voice),
                ));
                let before = voice_shapes(tail);
                tail.remove(voice, usize::from(*index))?;
                let removed = Some((voice, usize::from(*index)));
                change.devices = Some((before, removed, voice_shapes(tail)));
                Ok(())
            })?;
        }
        RhythmEdit::SetVoiceFx {
            voice,
            index,
            values,
            bypassed,
        } => {
            edit_tail(next, layout, |tail| {
                tail.set(
                    checked(*voice, VOICES)?,
                    usize::from(*index),
                    values,
                    *bypassed,
                )
            })?;
        }
        RhythmEdit::SetMacro { index, value, name } => {
            let index = checked(*index, VOICES)?;
            if let Some(value) = value
                && !(0. ..=1.).contains(value)
            {
                return Err(SessionError::InvalidEdit(
                    "Rhythm macro value must be between zero and one",
                ));
            }
            edit_macro(next, layout, &values, |tail, parameters| {
                if let Some(name) = name {
                    tail.rename_macro(index, name)?;
                }
                if let Some(value) = value {
                    parameters.insert(MACRO_START + index, *value);
                    tail.apply_macro(index, *value, parameters)?;
                }
                Ok(())
            })?;
        }
        RhythmEdit::MapMacro {
            index,
            target,
            minimum,
            maximum,
        } => {
            let index = checked(*index, VOICES)?;
            edit_macro(next, layout, &values, |tail, parameters| {
                tail.map_macro(index, *target, *minimum, *maximum)?;
                tail.apply_macro(index, values[MACRO_START + index], parameters)
            })?;
        }
        RhythmEdit::SetMacroRange {
            mapping,
            minimum,
            maximum,
        } => {
            edit_macro(next, layout, &values, |tail, parameters| {
                let index = tail.set_macro_range(*mapping, *minimum, *maximum)?;
                tail.apply_macro(index, values[MACRO_START + index], parameters)
            })?;
        }
        RhythmEdit::UnmapMacro { mapping } => {
            edit_tail(next, layout, |tail| tail.unmap_macro(*mapping))?;
        }
        RhythmEdit::ClearMacroMappings { index } => {
            let index = checked(*index, VOICES)?;
            edit_tail(next, layout, |tail| {
                tail.clear_mappings(index);
                Ok(())
            })?;
        }
    }
    Ok(change)
}

fn voice_shapes(tail: &Tail<'_>) -> Vec<children::Shape> {
    (0..VOICES)
        .map(|voice| children::Shape {
            effects: tail.slot_count(voice),
            ..Default::default()
        })
        .collect()
}

enum FxIdentityEdit {
    Append(usize, usize),
    Remove(usize, usize, usize),
}

fn update_fx_ids(
    manifest: &mut Value,
    track: usize,
    edit: FxIdentityEdit,
) -> Result<(), SessionError> {
    let (voice, count) = match edit {
        FxIdentityEdit::Append(voice, count) | FxIdentityEdit::Remove(voice, _, count) => {
            (voice, count)
        }
    };
    let field = &manifest["tracks"][track]["instrument"]["rhythmDeviceIds"];
    if field.is_null() {
        return Ok(());
    }
    let rows = field
        .as_array()
        .ok_or(SessionError::MalformedField("rhythmDeviceIds"))?;
    let Some(row) = rows.get(voice).filter(|row| !row.is_null()) else {
        return Ok(());
    };
    let ids = row
        .as_array()
        .ok_or(SessionError::MalformedField("rhythmDeviceIds"))?;
    if ids.len() > count
        || ids
            .iter()
            .any(|id| !id.is_null() && id.as_u64().filter(|id| *id > 0).is_none())
    {
        return Err(SessionError::MalformedField("rhythmDeviceIds"));
    }
    let unused_id = if matches!(edit, FxIdentityEdit::Append(..)) && ids.len() == count {
        let existing = crate::identity::items(&manifest["tracks"])
            .iter()
            .flat_map(|track| crate::identity::items(&track["instrument"]["rhythmDeviceIds"]))
            .flat_map(crate::identity::items)
            .filter_map(Value::as_u64)
            .collect::<BTreeSet<_>>();
        Some(
            std::iter::repeat_with(crate::identity::next_id)
                .find(|id| !existing.contains(id))
                .expect("available effect ID"),
        )
    } else {
        None
    };
    let ids = manifest["tracks"][track]["instrument"]["rhythmDeviceIds"][voice]
        .as_array_mut()
        .expect("identity array was validated");
    match edit {
        FxIdentityEdit::Remove(_, index, _) if index < ids.len() => {
            ids.remove(index);
        }
        FxIdentityEdit::Append(..) if unused_id.is_some() => ids.push(json!(unused_id)),
        _ => {}
    }
    Ok(())
}

fn edit_macro(
    bytes: &mut Vec<u8>,
    layout: Layout,
    values: &[f32],
    edit: impl FnOnce(&mut Tail<'_>, &mut BTreeMap<usize, f32>) -> Result<(), SessionError>,
) -> Result<(), SessionError> {
    let mut parameters = BTreeMap::new();
    edit_tail(bytes, layout, |tail| edit(tail, &mut parameters))?;
    write_parameters(
        bytes,
        layout,
        values,
        parameters
            .into_iter()
            .filter(|&(index, value)| values[index] != value)
            .collect(),
    );
    Ok(())
}

fn edit_tail(
    bytes: &mut Vec<u8>,
    layout: Layout,
    edit: impl FnOnce(&mut Tail<'_>) -> Result<(), SessionError>,
) -> Result<(), SessionError> {
    let offset = layout.sources + layout.source_len;
    let mut tail = Tail::read(&bytes[offset..])?;
    edit(&mut tail)?;
    let tail = tail.encode();
    bytes.truncate(offset);
    bytes.extend(tail);
    Ok(())
}

fn checked(value: u8, limit: usize) -> Result<usize, SessionError> {
    let value = usize::from(value);
    if value < limit {
        Ok(value)
    } else {
        Err(SessionError::InvalidEdit("Rhythm address out of bounds"))
    }
}

fn clear(bytes: &mut [u8]) {
    for step in bytes.chunks_exact_mut(3) {
        step[0] = 0;
        step[2] = 0;
    }
}

fn write_step(bytes: &mut [u8], step: RhythmStep) -> Result<(), SessionError> {
    if !(0. ..=1.).contains(&step.velocity) {
        return Err(SessionError::InvalidEdit(
            "Rhythm step velocity must be between zero and one",
        ));
    }
    if step.on {
        if bytes[0] == 0 {
            bytes[0] = 1;
        }
        bytes[1] = (step.velocity * 255.).round() as u8;
        if (bytes[2] != 0) != step.accent {
            bytes[2] = u8::from(step.accent);
        }
    } else {
        bytes[0] = 0;
        bytes[2] = 0;
    }
    Ok(())
}

fn set_params(
    bytes: &mut Vec<u8>,
    layout: Layout,
    values: &[f32],
    requested: &[(usize, f32)],
) -> Result<(), SessionError> {
    let mut seen = BTreeSet::new();
    let mut next = Vec::new();
    for &(index, value) in requested {
        if !seen.insert(index) || !(0. ..=1.).contains(&value) || index >= PARAM_COUNT {
            return Err(SessionError::InvalidEdit("invalid Rhythm parameter edit"));
        }
        if (MACRO_START..BANK_PARAM).contains(&index) {
            return Err(SessionError::InvalidEdit(
                "Rhythm macros require a mapping-aware edit",
            ));
        }
        if values[index] != value {
            next.push((index, value));
        }
    }
    write_parameters(bytes, layout, values, next);
    Ok(())
}

fn write_parameters(bytes: &mut Vec<u8>, layout: Layout, values: &[f32], next: Vec<(usize, f32)>) {
    if next.iter().any(|(index, _)| *index >= layout.param_count) {
        bytes[..4].copy_from_slice(b"RTH4");
        bytes.splice(
            layout.selection..layout.selection,
            values[layout.param_count..]
                .iter()
                .flat_map(|value| value.to_le_bytes()),
        );
    }
    for (index, value) in next {
        let offset = 4 + index * 4;
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        if index == BANK_PARAM {
            bytes[4 + PARAM_COUNT * 4] = bank(value) as u8;
        }
    }
}
