// SPDX-License-Identifier: AGPL-3.0-only
// Mosaic tool contracts adapted from Nota DAW Team and contributors (2026).

use ndms_session::{MosaicEdit, ProjectSession, TrackId};

use crate::project_view::ProjectView;

pub(crate) mod import;

pub(crate) const MAX_SNAPSHOT_BYTES: usize = 128 * 1024;
pub(crate) const MAX_TRACKS: usize = 8;

pub(crate) fn capture(
    session: &ProjectSession,
    id: TrackId,
    track: &serde_json::Value,
    attempts: &mut usize,
    bytes: &mut usize,
) -> Option<String> {
    if *attempts == 0
        || *bytes == 0
        || track["type"] != 1
        || track["instrument"]["kind"] != 17
        || (!track["instrument"]["pluginId"].is_null()
            && track["instrument"]["pluginId"].as_str() != Some(""))
    {
        return None;
    }
    *attempts -= 1;
    let snapshot = session
        .script_mosaic_snapshot(id, MAX_SNAPSHOT_BYTES as u64)
        .ok()?;
    *bytes = bytes.checked_sub(snapshot.len())?;
    Some(snapshot)
}

pub(crate) fn is_edit(operation: &str) -> bool {
    matches!(operation, "set_mosaic_group" | "set_mosaic_zone")
}

impl ProjectView {
    pub(crate) fn stage_mosaic(
        &mut self,
        track_id: u32,
        edit: &MosaicEdit,
    ) -> Result<String, ndms_session::SessionError> {
        if self.native_instrument_kind(track_id) != Some(17) {
            return Err(ndms_session::SessionError::InvalidEdit(
                "Mosaic edits require a top-level native Mosaic program",
            ));
        }
        let snapshot =
            self.mosaics
                .get_mut(&track_id)
                .ok_or(ndms_session::SessionError::InvalidEdit(
                    "Mosaic edits require an available top-level native Mosaic program",
                ))?;
        edit.stage_script(snapshot)
    }

    pub(crate) fn stage_mosaic_add_zone(
        &mut self,
        track_id: u32,
        detected_root: u8,
        changes: &ndms_session::MosaicZoneEdit,
    ) -> Result<String, ndms_session::SessionError> {
        if self.native_instrument_kind(track_id) != Some(17) {
            return Err(ndms_session::SessionError::InvalidEdit(
                "Mosaic edits require a top-level native Mosaic program",
            ));
        }
        let snapshot =
            self.mosaics
                .get_mut(&track_id)
                .ok_or(ndms_session::SessionError::InvalidEdit(
                    "Mosaic edits require an available top-level native Mosaic program",
                ))?;
        MosaicEdit::stage_script_add_zone(snapshot, detected_root, changes)
    }
}

#[cfg(feature = "worker")]
pub(crate) enum ParsedEdit {
    Edit(MosaicEdit),
    AddZone {
        path: String,
        changes: ndms_session::MosaicZoneEdit,
    },
}

#[cfg(feature = "worker")]
pub(crate) fn parse(
    operation: &str,
    mut args: serde_json::Map<String, serde_json::Value>,
) -> Result<(u32, ParsedEdit), &'static str> {
    use ndms_session::{MosaicGroupEdit, MosaicLoop, MosaicRoundRobin, MosaicZoneEdit};
    use serde::Deserialize;

    const INVALID: &str = "invalid Mosaic edit arguments";

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Group {
        track_id: u32,
        group: i32,
        name: Option<String>,
        gain_db: Option<f64>,
        tune_cents: Option<f64>,
        round_robin: Option<i32>,
        round_robin_mode: Option<String>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Zone {
        track_id: u32,
        zone: i32,
        root: Option<String>,
        key_lo: Option<String>,
        key_hi: Option<String>,
        vel_lo: Option<i32>,
        vel_hi: Option<i32>,
        gain_db: Option<f64>,
        tune_cents: Option<f64>,
        pan: Option<f64>,
        #[serde(rename = "loop")]
        loop_mode: Option<String>,
        crossfade_ms: Option<f64>,
        group: Option<i32>,
        step: Option<i32>,
        release: Option<bool>,
        remove: Option<bool>,
    }

    if operation == "set_mosaic_group" {
        let args: Group =
            serde_json::from_value(serde_json::Value::Object(args)).map_err(|_| INVALID)?;
        let mode = args
            .round_robin_mode
            .as_deref()
            .map(|value| match value.trim().to_ascii_lowercase().as_str() {
                "sequential" => Ok(MosaicRoundRobin::Sequential),
                "random" => Ok(MosaicRoundRobin::Random),
                "no repeat" => Ok(MosaicRoundRobin::NoRepeat),
                _ => Err("use Sequential, Random or No repeat for roundRobinMode"),
            })
            .transpose()?;
        return Ok((
            args.track_id,
            ParsedEdit::Edit(MosaicEdit::Group {
                index: usize::try_from(args.group).ok(),
                changes: MosaicGroupEdit {
                    name: args.name,
                    gain_db: args.gain_db,
                    tune_cents: args.tune_cents,
                    round_robin: args.round_robin.map(|count| count.clamp(1, 16) as u8),
                    mode,
                },
            }),
        ));
    }

    let sample_file = args.remove("sampleFile").filter(|value| !value.is_null());
    let args: Zone =
        serde_json::from_value(serde_json::Value::Object(args)).map_err(|_| INVALID)?;
    let note = |value: Option<String>| {
        value
            .map(|note| {
                ndms_session::parse_rack_midi_note(&note.replace('♯', "#").replace('♭', "b"))
                    .ok_or("specify a MIDI note string or note name such as C4")
            })
            .transpose()
    };
    let velocity = |value: Option<i32>| value.map(|value| value.clamp(0, 127) as u8);
    let loop_mode = args
        .loop_mode
        .as_deref()
        .map(|value| match value.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(MosaicLoop::Off),
            "fwd" => Ok(MosaicLoop::Forward),
            "ping" => Ok(MosaicLoop::PingPong),
            _ => Err("use Off, Fwd or Ping for loop"),
        })
        .transpose()?;
    let changes = MosaicZoneEdit {
        root: note(args.root)?,
        key_lo: note(args.key_lo)?,
        key_hi: note(args.key_hi)?,
        velocity_lo: velocity(args.vel_lo),
        velocity_hi: velocity(args.vel_hi),
        tune_cents: args.tune_cents,
        gain_db: args.gain_db,
        pan: args.pan,
        loop_mode,
        crossfade: args.crossfade_ms.map(|ms| ms / 1000.0),
        group: args
            .group
            .map(usize::try_from)
            .transpose()
            .map_err(|_| "invalid Mosaic group index")?,
        step: args.step.map(|value| value.max(1) as u32),
        release: args.release,
    };
    if args.zone < 0 {
        let Some(serde_json::Value::String(path)) = sample_file else {
            return Err("adding a Mosaic zone needs a shared sampleFile");
        };
        return Ok((args.track_id, ParsedEdit::AddZone { path, changes }));
    }
    if sample_file.is_some() {
        return Err("sampleFile is unavailable in scripts");
    }
    let index = usize::try_from(args.zone).expect("checked non-negative");
    Ok((
        args.track_id,
        ParsedEdit::Edit(MosaicEdit::Zone {
            index,
            changes: (!args.remove.unwrap_or(false)).then_some(changes),
        }),
    ))
}

pub(crate) const LOAD_OPERATION: (&str, &[&str]) = (
    "load_mosaic_preset",
    &["name", "trackId", "folder", "chain"],
);

// Match the bounded off-thread factory kit preparation: at most two multisample renders.
const MAX_FACTORY_PROGRAMS: usize = 2;

pub(crate) fn count_program(staged_programs: &mut usize) -> Result<(), &'static str> {
    *staged_programs += 1;
    if *staged_programs > MAX_FACTORY_PROGRAMS {
        return Err("Mosaic sample preparation exceeds its limit");
    }
    Ok(())
}

/// Show a loaded program to later calls of the same run, within the snapshot limit.
pub(crate) fn keep_program(project: &mut ProjectView, track: u32, text: String) -> bool {
    project.mosaics.remove(&track);
    let used_bytes: usize = project.mosaics.values().map(String::len).sum();
    let fits = project.mosaics.len() < MAX_TRACKS && used_bytes + text.len() <= MAX_SNAPSHOT_BYTES;
    if fits {
        project.mosaics.insert(track, text);
    }
    fits
}

pub(crate) enum Source {
    Factory(&'static ndms_session::FactoryMosaicPreset),
    Selected(serde_json::Value),
}

pub(crate) struct Load {
    pub source: Source,
    pub track: u32,
    pub chain: Option<usize>,
    pub zones: Option<u64>,
}

impl Load {
    pub(crate) fn stage(
        project: &mut ProjectView,
        arrangement: &mut crate::arrangement::Arrangement,
        edit: &crate::wire::Edit,
        next_track: impl FnOnce() -> Option<u32>,
        staged_programs: &mut usize,
    ) -> Result<Option<Self>, &'static str> {
        use crate::{rack::RackKind, wire::Edit};
        use ndms_session::TrackKind;

        let multisample = matches!(edit, Edit::CreateMultisample { .. });
        let (track_id, chain, preset, selected) =
            if let Some((op, path, track, _)) = edit.mosaic_import() {
                let selected = project
                    .mosaic_import
                    .take()
                    .filter(|input| {
                        let expected = if multisample {
                            "published-samples"
                        } else {
                            "ndms-mosaic:selection"
                        };
                        input.operation == op && path == expected
                    })
                    .ok_or("expected the one selected Mosaic instrument")?;
                (track, None, None, Some(selected))
            } else if let crate::wire::Edit::LoadMosaicPreset {
                name,
                track_id,
                chain,
                ..
            } = edit
            {
                let Some(preset) = ndms_session::factory_mosaic_presets()
                    .iter()
                    .find(|preset| preset.name.eq_ignore_ascii_case(name))
                else {
                    return Ok(None);
                };
                (*track_id, usize::try_from(*chain).ok(), Some(preset), None)
            } else {
                unreachable!("expected a Mosaic load");
            };
        let track = u32::try_from(track_id).ok().filter(|&id| id > 0);
        let existing = if let Some(chain) = chain {
            let Some(track) =
                track.filter(|id| project.racks.get(id) == Some(&RackKind::Instrument))
            else {
                return Ok(None);
            };
            let layout = project
                .rack_layouts
                .get(&track)
                .ok_or("Mosaic rack layout is unavailable")?;
            if layout
                .chains
                .get(chain)
                .is_none_or(|row| row.instrument_kind != 17)
            {
                return Ok(None);
            }
            Some(track)
        } else {
            track.filter(|&id| project.native_instrument_kind(id) == Some(17))
        };
        if track_id > 0 && existing.is_none() && matches!(edit, Edit::ImportSf2 { .. }) {
            return Err("a positive SoundFont destination must be a native Mosaic track");
        }
        let program = preset.and_then(|preset| preset.program()).map(|p| p.text);
        if program.is_some() || selected.is_some() {
            count_program(staged_programs)?;
        }

        let track = if let Some(track) = existing {
            track
        } else {
            let track = next_track().ok_or("track creation exceeds its limit")?;
            project.add_track(track, TrackKind::Instrument, "", Some(17));
            arrangement.add_track(track, TrackKind::Instrument);
            track
        };
        if chain.is_none() {
            let row = project
                .tracks
                .iter_mut()
                .find(|row| row.id == track)
                .expect("Mosaic target");
            if let Some(values) = row
                .parameter_instrument
                .as_mut()
                .and_then(|device| device.parameters.as_mut())
            {
                if let Some(preset) = preset {
                    for ((id, value), slot) in
                        preset.parameters().into_iter().zip(values.iter_mut())
                    {
                        if id != "view" {
                            *slot = f64::from(value);
                        }
                    }
                }
                if let Some(input) = &selected {
                    for &(index, value) in &input.overrides {
                        *values.get_mut(index).ok_or("invalid Mosaic parameter")? =
                            f64::from(value);
                    }
                }
            }
            if let Some(text) =
                program.or_else(|| selected.as_ref().map(|input| input.program.clone()))
                && !keep_program(project, track, text)
                && selected.is_some()
            {
                return Err("the selected instrument exceeds the Mosaic script snapshot limit");
            }
        }
        let zones = selected.as_ref().map(|input| {
            input.report["imported"].as_u64().unwrap_or_else(|| {
                input
                    .program
                    .lines()
                    .filter(|line| line.starts_with("zone "))
                    .count() as u64
            })
        });
        let source = match (preset, selected) {
            (Some(preset), None) => Source::Factory(preset),
            (None, Some(mut input)) => {
                input.report["trackId"] = track.into();
                Source::Selected(input.report)
            }
            _ => unreachable!(),
        };
        Ok(Some(Self {
            source,
            track,
            chain,
            zones,
        }))
    }
}
