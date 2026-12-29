// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{borrow::Cow, path::Path};

use ndms_effects::{ParameterInfo, builtin_parameters};
use ndms_instruments::factory_kits::Kit;
use ndms_project::PreparedAudio;
use serde_json::json;

use crate::SessionError;
use crate::edit::{Candidate, object};
use crate::factory_kit::{KitSound, Surface};

use super::{
    Layout, MACRO_START, RhythmMacroDestination, ScriptRhythmControls, Tail, VOICES,
    check_instrument, initial_bytes, params, read_bytes, script_controls,
};

pub(crate) fn install_factory_kit(
    candidate: &mut Candidate<'_>,
    track: usize,
    kit: &Kit,
    pads: &[Option<usize>; VOICES],
    samples: &[PreparedAudio],
) -> Result<(), SessionError> {
    let instrument = &candidate.manifest["tracks"][track]["instrument"];
    check_instrument(instrument)?;
    let old = read_bytes(&candidate.document, instrument)?;
    let layout = Layout::parse(&old)?;
    let state = kit_state(
        kit,
        pads,
        &old[layout.selection..layout.sources],
        params(&old, layout),
    )?;
    if let Some(previous) = instrument["state"].as_str() {
        candidate.state_prune_candidates.insert(previous.to_owned());
    }
    candidate.sample_prune_candidates.extend(
        crate::identity::items(&instrument["voiceSamples"])
            .iter()
            .filter_map(|voice| voice["sample"].as_str())
            .filter(|path| candidate.document.prepared_audio(Path::new(path)).is_some())
            .map(str::to_owned),
    );
    let mut backing = Vec::new();
    let mut document = candidate.document.as_ref().clone();
    for (voice, pad) in pads.iter().enumerate() {
        let Some(index) = *pad else {
            continue;
        };
        let pad = &kit.pads[index];
        let asset = &samples[index];
        let path = asset.path().to_str().ok_or(SessionError::InvalidEdit(
            "factory sample reference is not UTF-8",
        ))?;
        backing.push(json!({"voice":voice,"sample":path,"name":pad.name,"synth":false}));
        if !document
            .sample_files()
            .any(|(_, file)| file == asset.path())
        {
            candidate.sample_prune_candidates.insert(path.to_owned());
        }
        document = document.with_prepared_audio_asset(asset.clone())?;
    }
    candidate.document = Cow::Owned(document);
    let reference = candidate.stage_tracked_state(&state)?;
    if let Some(rhythm) = candidate.ids.0[track].instrument {
        // The effects of the voices are new ones (DrumKitService.cs:210-228).
        crate::rack_edit::children::replace(candidate, rhythm);
    }
    let instrument = object(
        &mut candidate.manifest["tracks"][track]["instrument"],
        "Rhythm instrument",
    )?;
    instrument.insert("state".into(), json!(reference));
    instrument.insert("voiceSamples".into(), json!(backing));
    instrument.remove("rhythmDeviceIds");
    Ok(())
}

pub(crate) fn factory_kit_controls(
    kit: &Kit,
    pads: &[Option<usize>; VOICES],
    previous: Option<&ScriptRhythmControls>,
) -> Result<ScriptRhythmControls, SessionError> {
    let old = initial_bytes();
    let layout = Layout::parse(&old)?;
    let values = previous.map_or_else(
        || params(&old, layout),
        |controls| controls.parameters().to_vec(),
    );
    let state = kit_state(kit, pads, &old[layout.selection..layout.sources], values)?;
    script_controls::capture_bytes(&state, [None; VOICES])
}

fn kit_state(
    kit: &Kit,
    pads: &[Option<usize>; VOICES],
    pattern: &[u8],
    mut values: Vec<f32>,
) -> Result<Vec<u8>, SessionError> {
    if values.len() != super::PARAM_COUNT {
        return Err(super::invalid_state());
    }
    let sound = KitSound::new(kit, pads)?;
    let mut kit_tail = b"RFX1".to_vec();
    kit_tail.extend([0; VOICES]);
    kit_tail.extend((kit.id.len() as u32).to_le_bytes());
    kit_tail.extend(kit.id.as_bytes());
    let mut tail = Tail::read(&kit_tail)?;
    for (voice, pad) in pads.iter().enumerate() {
        let Some(index) = *pad else {
            continue;
        };
        let pad = &kit.pads[index];
        let base = voice * 7;
        let region = 60 + voice * 3;
        values[base] = 0.5;
        values[base + 1] = 1.0;
        values[base + 3] = 1.0;
        values[base + 4] = 0.0;
        values[base + 5] = (0.8 * pad.gain).clamp(0.0, 1.0);
        values[base + 6] = (0.5 + 0.5 * pad.pan).clamp(0.0, 1.0);
        values[region..region + 3].copy_from_slice(&[0.0, 1.0, 0.0]);
        if let Some(effect) = &sound.effects[voice] {
            tail.add(voice, effect.kind)?;
            let metadata = builtin_parameters(effect.kind).expect("stock kit effect");
            let params = effect
                .values
                .iter()
                .copied()
                .zip(metadata)
                .enumerate()
                .filter(|(_, (value, parameter))| {
                    *value != parameter.default
                        && parameter.flags
                            & (ParameterInfo::EDITOR_VIEW | ParameterInfo::DISPLAY_STATE)
                            == 0
                })
                .map(|(index, (value, _))| (index, value))
                .collect::<Vec<_>>();
            tail.set(voice, 0, &params, None)?;
        }
    }
    values[56] = kit.swing;
    values[57] = kit.humanize;
    values[MACRO_START..MACRO_START + VOICES].copy_from_slice(&sound.values);
    for (knob, name) in sound
        .names
        .iter()
        .enumerate()
        .filter(|(_, name)| !name.is_empty())
    {
        tail.rename_macro(knob, name)?;
    }
    for map in &sound.mappings {
        let (destination, min, max) = match map.surface {
            Surface::Tune => (
                RhythmMacroDestination::Parameter {
                    index: map.slot * 7,
                },
                0.5 + map.min / 24.0,
                0.5 + map.max / 24.0,
            ),
            Surface::Decay => (
                RhythmMacroDestination::Parameter {
                    index: map.slot * 7 + 1,
                },
                map.min,
                map.max,
            ),
            Surface::Effect(parameter) => (
                RhythmMacroDestination::VoiceEffect {
                    voice: map.slot as u8,
                    device: 0,
                    parameter,
                },
                map.min,
                map.max,
            ),
        };
        tail.map_macro(map.knob, destination, min, max)?;
    }
    let mut state = b"RTH4".to_vec();
    state.extend(values.into_iter().flat_map(f32::to_le_bytes));
    state.extend_from_slice(pattern);
    state.extend(pads.iter().map(|pad| u8::from(pad.is_some())));
    state.extend(tail.encode());
    Ok(state)
}
