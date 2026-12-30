// SPDX-License-Identifier: AGPL-3.0-only
// Wire shapes adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{Command, ProjectSession, Section, SessionError, Stamp};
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

/// Say which section cannot take its content along, and why (ProjectTools.cs:93-110). None when
/// the reason lies in the content.
fn section_refusal(name: &str, args: &Value, session: &ProjectSession) -> Option<String> {
    let what = match name {
        "move_section" => "move with its content",
        "duplicate_section_with_content" => "be duplicated with its content",
        "delete_section_with_content" => "be deleted with its content",
        _ => return None,
    };
    let index = super::index(args, "index").ok()?;
    let boundary = (name == "move_section")
        .then(|| super::index(args, "toBoundary").ok())
        .flatten();
    if let Some(boundary) = boundary.filter(|&at| at == index || at == index + 1) {
        return Some(format!(
            "Section {index} is already at boundary {boundary}."
        ));
    }
    let listed = arrangement::query("list_sections", &json!({}), session).ok()?;
    let sections: Vec<Section> = listed
        .as_array()?
        .iter()
        .map(|row| Section {
            start_beat: row["startBeat"].as_f64().unwrap_or(0.0),
            length_beats: row["lengthBeats"].as_f64().unwrap_or(0.0),
            name: String::new(),
            automatic: true,
        })
        .collect();
    let count = sections.len();
    let Some(section) = sections.get(index) else {
        return Some(format!(
            "There is no section {index} (list_sections has {count})."
        ));
    };
    let mut others = sections.iter().enumerate().filter(|(at, _)| *at != index);
    if others.any(|(_, other)| section.overlaps(other)) {
        return Some(format!(
            "Section {index} overlaps another section, so it can't {what}; separate them first with set_sections."
        ));
    }
    let cut = |boundary: usize| {
        boundary > count
            || sections.get(boundary).is_some_and(|at| {
                let start = at.start_beat;
                sections
                    .iter()
                    .any(|s| start > s.start_beat + 1e-6 && start < s.end_beat() - 1e-6)
            })
    };
    boundary
        .is_some_and(cut)
        .then(|| format!("Section {index} can't {what} there."))
}

pub(super) fn command(name: &str, args: &Value) -> Result<Command, String> {
    let meter = |key: &str| {
        args[key]
            .as_i64()
            .and_then(|value| u8::try_from(value.clamp(1, 32)).ok())
            .ok_or_else(|| format!("Invalid {key}"))
    };
    Ok(match name {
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
            numerator: meter("numerator")?,
            denominator: meter("denominator")?,
        },
        "set_loop" => {
            let beat = |key: &str| {
                args[key]
                    .as_f64()
                    .ok_or_else(|| format!("{key} must be a number"))
            };
            let (from, to) = (beat("startBeat")?, beat("endBeat")?);
            let (start_beat, end_beat) = (from.max(0.0), from.max(to).max(0.0));
            Command::SetLoop {
                // A loop with no length is off.
                enabled: args["enabled"] == true && end_beat > start_beat,
                start_beat,
                end_beat,
            }
        }
        "set_metronome" => Command::SetMetronome {
            enabled: args["enabled"] == true,
        },
        "set_master_volume" => Command::SetMasterVolume {
            volume: number(&args["volume"], f64::NAN).clamp(0.0, 1.0),
        },
        "set_master_pan" => Command::SetMasterPan {
            pan: number(&args["pan"], f64::NAN).clamp(-1.0, 1.0),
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
    })
}

pub(super) fn edit(
    name: &str,
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
) -> Result<Value, String> {
    if matches!(name, "set_track_color" | "set_piano_fold")
        && session.track_index(track_id(args)?).is_none()
    {
        return Ok(Value::Null);
    }
    if name == "set_group_link" {
        let track = track_id(args)?;
        let tracks = &session.document().manifest()["tracks"];
        if session
            .track_index(track)
            .is_none_or(|index| tracks[index]["type"] != 3)
        {
            return Ok(json!(false));
        }
    }
    let command = command(name, args)?;
    session
        .apply_outside_history(stamp, command)
        .map_err(|error| match error {
            SessionError::InvalidEdit(_) => {
                section_refusal(name, args, session).unwrap_or_else(|| session_error(error))
            }
            error => session_error(error),
        })?;
    match name {
        "set_sections"
        | "move_section"
        | "duplicate_section_with_content"
        | "delete_section_with_content" => arrangement::query("list_sections", &json!({}), session),
        "set_group_link" => Ok(json!(true)),
        _ => Ok(Value::Null),
    }
}
