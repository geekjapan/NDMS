// SPDX-License-Identifier: AGPL-3.0-only

use ndms_session::{
    MosaicGroupEdit, MosaicLoop, MosaicRoundRobin, MosaicZoneEdit, ProjectSession, Stamp,
};
use serde_json::{Value, json};

use super::{integer, optional_integer, session_error, track_id};

pub(crate) fn midi_note(value: &str) -> Result<u8, String> {
    let value = value.trim();
    let midi = value.parse::<i16>().ok().or_else(|| {
        let mut characters = value.char_indices();
        let pitch = match characters.next()?.1.to_ascii_uppercase() {
            'C' => 0,
            'D' => 2,
            'E' => 4,
            'F' => 5,
            'G' => 7,
            'A' => 9,
            'B' => 11,
            _ => return None,
        };
        let (offset, next) = characters.next()?;
        let (accident, octave) = match next {
            '#' | '♯' => (1, &value[offset + next.len_utf8()..]),
            'b' | '♭' => (-1, &value[offset + next.len_utf8()..]),
            _ => (0, &value[offset..]),
        };
        let octave: i16 = octave.parse().ok()?;
        let note = (i32::from(octave) + 1) * 12 + pitch + accident;
        i16::try_from(note).ok()
    });
    midi.filter(|note| (0..=127).contains(note))
        .map(|note| note as u8)
        .ok_or_else(|| "Specify a MIDI note 0–127 or a note name such as C4".into())
}

pub(crate) fn mosaic_zone(args: &Value) -> Result<MosaicZoneEdit, String> {
    let note = |field| args[field].as_str().map(midi_note).transpose();
    let velocity =
        |field| optional_integer(args, field).map(|value| value.map(|v| v.clamp(0, 127) as u8));
    let loop_mode = args["loop"]
        .as_str()
        .map(|value| match value.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(MosaicLoop::Off),
            "fwd" => Ok(MosaicLoop::Forward),
            "ping" => Ok(MosaicLoop::PingPong),
            _ => Err("Use Off, Fwd or Ping for loop"),
        })
        .transpose()?;
    let group = optional_integer(args, "group")?
        .map(usize::try_from)
        .transpose()
        .map_err(|_| "Invalid Mosaic group index")?;
    let step = optional_integer(args, "step")?.map(|step| step.max(1) as u32);
    Ok(MosaicZoneEdit {
        root: note("root")?,
        key_lo: note("keyLo")?,
        key_hi: note("keyHi")?,
        velocity_lo: velocity("velLo")?,
        velocity_hi: velocity("velHi")?,
        tune_cents: args["tuneCents"].as_f64(),
        gain_db: args["gainDb"].as_f64(),
        pan: args["pan"].as_f64(),
        loop_mode,
        crossfade: args["crossfadeMs"].as_f64().map(|ms| ms / 1000.0),
        group,
        step,
        release: args["release"].as_bool(),
    })
}

pub(super) fn edit(
    name: &str,
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
) -> Result<Value, String> {
    let track = track_id(args)?;
    let summary = if name == "set_mosaic_group" {
        let group = ordinal(args, "group")?;
        let mode = args["roundRobinMode"]
            .as_str()
            .map(|value| match value.trim().to_ascii_lowercase().as_str() {
                "sequential" => Ok(MosaicRoundRobin::Sequential),
                "random" => Ok(MosaicRoundRobin::Random),
                "no repeat" => Ok(MosaicRoundRobin::NoRepeat),
                _ => Err("Use Sequential, Random or No repeat for roundRobinMode"),
            })
            .transpose()?;
        session.edit_mosaic_group(
            stamp,
            track,
            group,
            &MosaicGroupEdit {
                name: args["name"].as_str().map(str::to_owned),
                gain_db: args["gainDb"].as_f64(),
                tune_cents: args["tuneCents"].as_f64(),
                round_robin: optional_integer(args, "roundRobin")?
                    .map(|value| value.clamp(1, 16) as u8),
                mode,
            },
        )
    } else {
        let zone = ordinal(args, "zone")?
            .ok_or("Adding a Mosaic zone requires an approved sampleFile reference")?;
        let changes = mosaic_zone(args)?;
        let changes = if args["remove"] == true {
            if changes != MosaicZoneEdit::default() {
                return Err("Remove a Mosaic zone separately from editing it".into());
            }
            None
        } else {
            Some(changes)
        };
        session.edit_mosaic_zone(stamp, track, zone, changes.as_ref())
    }
    .map_err(session_error)?;
    Ok(json!(summary))
}

fn ordinal(args: &Value, name: &str) -> Result<Option<usize>, String> {
    let value = integer(args, name)?;
    Ok(usize::try_from(value).ok())
}
