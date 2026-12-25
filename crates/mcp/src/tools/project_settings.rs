// SPDX-License-Identifier: AGPL-3.0-only
// Wire shapes adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{Command, ProjectSession, Section, Stamp};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{arrangement, index, number, session_error, track_id};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireSection {
    start_beat: f64,
    length_beats: f64,
    name: String,
    #[serde(default)]
    automatic: bool,
}

pub(super) fn edit(
    name: &str,
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
) -> Result<Value, String> {
    let small_integer = |key: &str| {
        args[key]
            .as_u64()
            .and_then(|value| u8::try_from(value).ok())
            .ok_or_else(|| format!("Invalid {key}"))
    };
    let command = match name {
        "move_section" => Command::MoveSectionWithContent {
            index: index(args, "index")?,
            to_boundary: index(args, "toBoundary")?,
        },
        "duplicate_section_with_content" => Command::DuplicateSectionWithContent {
            index: index(args, "index")?,
        },
        "delete_section_with_content" => Command::DeleteSectionWithContent {
            index: index(args, "index")?,
        },
        "set_sections" => {
            let sections: Vec<WireSection> = serde_json::from_value(args["sections"].clone())
                .map_err(|_| "Each section needs startBeat, lengthBeats and name")?;
            let sections = sections
                .into_iter()
                .map(|entry| Section {
                    start_beat: entry.start_beat,
                    length_beats: entry.length_beats,
                    name: entry.name,
                    automatic: entry.automatic,
                })
                .collect();
            Command::SetSections { sections }
        }
        "set_time_signature" => Command::SetTimeSignature {
            numerator: small_integer("numerator")?,
            denominator: small_integer("denominator")?,
        },
        "set_loop" => Command::SetLoop {
            enabled: args["enabled"] == true,
            start_beat: number(&args["startBeat"], f64::NAN),
            end_beat: number(&args["endBeat"], f64::NAN),
        },
        "set_metronome" => Command::SetMetronome {
            enabled: args["enabled"] == true,
        },
        "set_master_volume" => {
            let volume = number(&args["volume"], f64::NAN);
            if !(0.0..=1.0).contains(&volume) {
                return Err("volume must be between 0 and 1".into());
            }
            Command::SetMasterVolume { volume }
        }
        "set_master_pan" => Command::SetMasterPan {
            pan: number(&args["pan"], f64::NAN),
        },
        "set_track_color" => Command::SetTrackColor {
            track: track_id(args)?,
            color_index: args["colorIndex"]
                .as_i64()
                .filter(|value| (-1..=7).contains(value))
                .and_then(|value| i32::try_from(value).ok())
                .ok_or("colorIndex must be -1 or a palette index from 0 to 7")?,
        },
        "set_piano_fold" => Command::SetPianoFold {
            track: track_id(args)?,
            on: args["on"] == true,
        },
        "set_group_link" => Command::SetGroupLink {
            track: track_id(args)?,
            on: args["on"] == true,
        },
        _ => return Err("Unsupported project setting".into()),
    };
    session.apply(stamp, &[command]).map_err(session_error)?;
    match name {
        "set_sections"
        | "move_section"
        | "duplicate_section_with_content"
        | "delete_section_with_content" => arrangement::query("list_sections", &json!({}), session),
        "set_group_link" => Ok(json!(true)),
        _ => Ok(Value::Null),
    }
}
