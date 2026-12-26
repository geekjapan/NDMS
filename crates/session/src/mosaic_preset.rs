// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Adapted from MosaicTools.cs and PresetService.cs at ea4778c2.

use std::fmt::Write;

use ndms_racks::{Payload, RackKind, RackState};

use super::*;

#[derive(Debug)]
pub struct PreparedMosaicPresetProgram {
    expected: Stamp,
    snapshot: crate::Snapshot,
    track: Option<TrackId>,
    chain: Option<usize>,
    name: String,
}

impl ProjectSession {
    pub fn prepare_mosaic_preset(
        &self,
        expected: Stamp,
        track: Option<TrackId>,
        chain: Option<usize>,
        name: &str,
    ) -> Result<Option<PreparedMosaicPresetProgram>, SessionError> {
        self.check_stamp(expected)?;
        let track = if let Some(chain) = chain {
            if !track.is_some_and(|track| self.has_mosaic_preset_chain(track, chain)) {
                return Ok(None);
            }
            track
        } else {
            track.filter(|&track| {
                self.track_index(track).is_some_and(|index| {
                    let node = &self.document().manifest()["tracks"][index];
                    node["type"].as_u64() == Some(u64::from(TrackKind::Instrument.code()))
                        && node["instrument"]["kind"].as_i64() == Some(i64::from(MOSAIC))
                        && node["instrument"]["pluginId"]
                            .as_str()
                            .is_none_or(str::is_empty)
                })
            })
        };
        Ok(Some(PreparedMosaicPresetProgram {
            expected,
            snapshot: self.current.clone(),
            track,
            chain,
            name: name.into(),
        }))
    }

    fn has_mosaic_preset_chain(&self, track: TrackId, chain: usize) -> bool {
        let Some(index) = self.track_index(track) else {
            return false;
        };
        let instrument = &self.document().manifest()["tracks"][index]["instrument"];
        rack(self.document(), instrument)
            .and_then(|rack| rack.chains.into_iter().nth(chain))
            .is_some_and(|chain| {
                chain.instrument.kind == MOSAIC && chain.instrument.plugin_id.is_empty()
            })
    }
}

impl PreparedMosaicPresetProgram {
    pub fn prepare(
        self,
        program: Option<&str>,
        samples: Vec<PreparedAudio>,
        overrides: &[(&str, f32)],
    ) -> Result<(EditPreview, TrackId), SessionError> {
        if let Some(program) = program {
            if self.chain.is_none() {
                return PreparedMosaicProgram {
                    expected: self.expected,
                    snapshot: self.snapshot,
                    track: self.track,
                }
                .prepare(&self.name, program, samples, overrides);
            }
            validate_install(program, &samples)?;
        } else if !samples.is_empty() {
            return Err(SessionError::InvalidEdit("Unexpected Mosaic samples"));
        }
        let mut affected = None;
        let prepared = samples.clone();
        let mut preview = self.snapshot.build_preview(
            self.expected,
            |candidate| {
                let track = if let Some(track) = self.track {
                    track
                } else {
                    candidate.create_track(TrackKind::Instrument, &self.name)?;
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
                let index = candidate.track_index(track)?;
                let mut document = candidate.document.as_ref().clone();
                let instrument = &mut candidate.manifest["tracks"][index]["instrument"];
                let Some(chain) = self.chain else {
                    let old = crate::device::read_native_state_from(&document, instrument)?;
                    let state = preset_state(old.as_deref(), None, overrides)?;
                    store_program(candidate, index, &document, &state)?;
                    affected = Some(track);
                    return Ok(());
                };
                let mut rack = rack(&document, instrument)
                    .ok_or(SessionError::InvalidEdit("Unknown Mosaic rack"))?;
                let child = &mut rack.chains[chain].instrument;
                let program = program
                    .map(|source| {
                        let offset = attach(instrument, &mut document, samples)?;
                        shift_slots(source, offset)
                    })
                    .transpose()?;
                let state = preset_state(child.payload.bytes(), program.as_deref(), overrides)?;
                if program.is_some() {
                    Instrument::prepare_with_state(
                        &document,
                        &json!({"kind": MOSAIC, "mosaicSamples": instrument["mosaicSamples"]}),
                        Some(&state),
                        48_000,
                    )?;
                }
                child.payload = Payload::Bytes(state);
                let (document, reference) = document.with_plugin_state(&rack.encode()?)?;
                instrument["state"] = json!(reference);
                candidate.document = Cow::Owned(document);
                affected = Some(track);
                Ok(())
            },
            false,
        )?;
        preview.prepared_samples = prepared;
        Ok((preview, affected.expect("preset preview selected a track")))
    }
}

fn rack(document: &ndms_project::ProjectDocument, instrument: &Value) -> Option<RackState> {
    if instrument["kind"].as_i64() != Some(3)
        || instrument["pluginId"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    {
        return None;
    }
    ndms_racks::read_state(document, RackKind::Instrument, instrument["state"].as_str()).ok()
}

fn attach(
    instrument: &mut Value,
    document: &mut ndms_project::ProjectDocument,
    samples: Vec<PreparedAudio>,
) -> Result<usize, SessionError> {
    let table = &mut instrument["mosaicSamples"];
    if table.is_null() {
        *table = json!([]);
    }
    let references = table
        .as_array_mut()
        .ok_or(SessionError::MalformedField("mosaicSamples"))?;
    let offset = references.len();
    if offset.saturating_add(samples.len()) > MAX_PROGRAM_FILES {
        return Err(SessionError::InvalidEdit("Mosaic sample table is full"));
    }
    for asset in samples {
        let path = asset
            .path()
            .to_str()
            .ok_or(SessionError::InvalidEdit("Invalid Mosaic sample reference"))?;
        references.push(json!({"sample": path}));
        *document = document.with_prepared_audio_asset(asset)?;
    }
    Ok(offset)
}

fn shift_slots(program: &str, offset: usize) -> Result<String, SessionError> {
    let mut adjusted = String::with_capacity(program.len());
    for line in program.lines() {
        let mut fields = line.split_ascii_whitespace();
        if fields.next() == Some("file") {
            let slot = fields
                .next()
                .and_then(|value| value.strip_prefix(MOSAIC_SAMPLE_PREFIX))
                .and_then(|value| value.parse::<usize>().ok())
                .ok_or(SessionError::InvalidEdit("Invalid Mosaic sample slot"))?;
            writeln!(adjusted, "file {MOSAIC_SAMPLE_PREFIX}{}", offset + slot).unwrap();
        } else {
            writeln!(adjusted, "{line}").unwrap();
        }
    }
    Ok(adjusted)
}

fn preset_state(
    old: Option<&[u8]>,
    program: Option<&str>,
    overrides: &[(&str, f32)],
) -> Result<Vec<u8>, SessionError> {
    let old = old.filter(|state| !state.is_empty());
    let text = match program {
        Some(text) => text,
        None => ndms_instruments::mosaic_program_text(old)?,
    };
    program_state(old, text, overrides)
}
