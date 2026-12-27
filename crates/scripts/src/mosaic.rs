// SPDX-License-Identifier: AGPL-3.0-only
// Mosaic tool contracts adapted from Nota DAW Team and contributors (2026).

use ndms_session::{MosaicEdit, ProjectSession, TrackId};

use crate::project_view::ProjectView;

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
}

#[cfg(feature = "worker")]
pub(crate) fn parse(
    operation: &str,
    mut args: serde_json::Map<String, serde_json::Value>,
) -> Result<(u32, MosaicEdit), &'static str> {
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
            MosaicEdit::Group {
                index: usize::try_from(args.group).ok(),
                changes: MosaicGroupEdit {
                    name: args.name,
                    gain_db: args.gain_db,
                    tune_cents: args.tune_cents,
                    round_robin: args.round_robin.map(|count| count.clamp(1, 16) as u8),
                    mode,
                },
            },
        ));
    }

    if args
        .remove("sampleFile")
        .is_some_and(|value| !value.is_null())
    {
        return Err("sampleFile is unavailable in scripts");
    }
    let args: Zone =
        serde_json::from_value(serde_json::Value::Object(args)).map_err(|_| INVALID)?;
    let index = usize::try_from(args.zone)
        .map_err(|_| "adding a Mosaic zone needs a sampleFile, which is unavailable in scripts")?;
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
        group: args
            .group
            .map(usize::try_from)
            .transpose()
            .map_err(|_| "invalid Mosaic group index")?,
        step: args.step.map(|value| value.max(1) as u32),
        release: args.release,
    };
    Ok((
        args.track_id,
        MosaicEdit::Zone {
            index,
            changes: (!args.remove.unwrap_or(false)).then_some(changes),
        },
    ))
}
