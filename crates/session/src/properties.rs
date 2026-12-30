// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    borrow::Cow,
    collections::{BTreeMap, VecDeque},
};

use ndms_transport::MeterMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Command, SessionError, TrackId,
    edit::{
        Candidate, object, set_bool, set_number, validate_number, validate_position, validate_span,
    },
    identity::items,
};

mod meter_track;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Section {
    pub start_beat: f64,
    pub length_beats: f64,
    pub name: String,
    #[serde(default)]
    pub automatic: bool,
}

pub(crate) fn apply(edit: &mut Candidate<'_>, command: &Command) -> Result<(), SessionError> {
    use Command::*;
    let manifest = &mut edit.manifest;
    match command {
        SetTimeSignature {
            numerator,
            denominator,
        } => set_meter(manifest, *numerator, *denominator)?,
        SetMeterMarker {
            from_bar,
            bar,
            numerator,
            denominator,
        } => meter_track::set(manifest, *from_bar, *bar, *numerator, *denominator)?,
        DeleteMeterMarker { bar } => {
            let deleted = meter_track::delete(manifest, *bar)?;
            edit.document = Cow::Owned(edit.document.with_meter_marker_removal(deleted));
        }
        SetLoop {
            enabled,
            start_beat,
            end_beat,
        } => set_loop(manifest, *enabled, *start_beat, *end_beat)?,
        SetAutomationLock { enabled } => {
            set_bool(&mut manifest["transport"], "automationLock", *enabled)?
        }
        SetMetronome { enabled } => set_bool(&mut manifest["transport"], "metronomeOn", *enabled)?,
        SetClickPattern {
            bar,
            count,
            accents,
        } => set_click_pattern(manifest, *bar, *count, *accents)?,
        SetMasterVolume { volume } => {
            validate_number(
                *volume,
                0.0,
                ndms_engine::MAX_MASTER_VOLUME,
                "master volume must be between 0 and 4",
            )?;
            set_number(&mut manifest["transport"], "masterVolume", *volume, 1.0)?;
        }
        SetMasterPan { pan } => {
            validate_number(*pan, -1.0, 1.0, "master pan must be between -1 and 1")?;
            let master = object(manifest, "project")?
                .entry("master")
                .or_insert_with(|| json!({}));
            if master.is_null() {
                *master = json!({});
            }
            set_number(master, "pan", *pan, 0.0)?;
        }
        SetPanLaw { stereo } => {
            if (manifest["mixer"]["panLaw"].as_str() == Some("stereo")) != *stereo {
                let mixer = object(manifest, "project")?
                    .entry("mixer")
                    .or_insert_with(|| json!({}));
                if mixer.is_null() {
                    *mixer = json!({});
                }
                let law = if *stereo { "stereo" } else { "balance" };
                object(mixer, "mixer")?.insert("panLaw".into(), json!(law));
            }
        }
        SetSections { sections } => set_sections(manifest, sections)?,
        SetGridAccents {
            bar,
            count,
            accents,
        } => {
            if !(1..=32).contains(count) || *accents & !(u32::MAX >> (32 - count)) != 0 {
                return Err(SessionError::InvalidEdit("invalid grid accents"));
            }
            let marker = meter_marker_mut(manifest, *bar)?;
            marker.insert("gridCount".into(), json!(count));
            marker.insert("gridAccents".into(), json!(accents));
            MeterMap::stored(manifest)?;
        }
        SetTrackColor { track, color_index } => {
            if *color_index < -1 {
                return Err(SessionError::InvalidEdit(
                    "track color must be -1 or a palette index",
                ));
            }
            let node = if *track == TrackId::MASTER {
                if *color_index == -1 && manifest["master"].is_null() {
                    return Ok(());
                }
                let master = object(manifest, "project")?
                    .entry("master")
                    .or_insert_with(|| json!({}));
                if master.is_null() {
                    *master = json!({});
                }
                master
            } else {
                edit.track_mut(*track)?
            };
            set_integer(node, "colorIndex", i64::from(*color_index), -1)?;
        }
        SetPianoFold { track, on } => set_piano_fold(edit.track_mut(*track)?, *on)?,
        SetGroupLink { track, on } => {
            let node = edit.track_mut(*track)?;
            if node["type"].as_i64() != Some(3) {
                return Err(SessionError::InvalidEdit(
                    "only group tracks have an edit link",
                ));
            }
            optional_flag(node, "editLink", *on)?;
        }
        _ => unreachable!("property command"),
    }
    Ok(())
}

pub(crate) fn set_piano_fold(track: &mut Value, enabled: bool) -> Result<(), SessionError> {
    optional_flag(track, "pianoFold", enabled)
}

/// Meter markers keep their own signatures (EngineTransport.cpp setTimeSignature).
pub(crate) fn set_meter(
    manifest: &mut Value,
    numerator: u8,
    denominator: u8,
) -> Result<(), SessionError> {
    if !(1..=32).contains(&numerator) || !(1..=32).contains(&denominator) {
        return Err(SessionError::InvalidEdit(
            "meter numerator and denominator must be between 1 and 32",
        ));
    }
    let transport = &mut manifest["transport"];
    set_integer(transport, "timeSigNumerator", i64::from(numerator), 4)?;
    set_integer(transport, "timeSigDenominator", i64::from(denominator), 4)
}

/// The current map for a marker edit. An unreadable list stays as it was saved, so
/// nothing may be written into it.
fn editable_meter(manifest: &Value) -> Result<MeterMap, SessionError> {
    if MeterMap::stored(manifest).is_err() {
        return Err(SessionError::InvalidEdit(
            "the project's time-signature markers could not be loaded and stay as saved",
        ));
    }
    Ok(MeterMap::from_manifest(manifest)?)
}

fn set_click_pattern(
    manifest: &mut Value,
    bar: u32,
    count: u8,
    accents: u64,
) -> Result<(), SessionError> {
    let current = editable_meter(manifest)?.at_bar(bar).marker;
    let accents = if count == 0 { 0 } else { accents };
    if current.bar == bar && (current.click_count, current.click_accents) == (count, accents) {
        return Ok(());
    }
    let marker = meter_marker_mut(manifest, bar)?;
    marker.insert("clickCount".into(), json!(count));
    marker.insert("clickAccents".into(), json!(accents));
    MeterMap::stored(manifest)?;
    Ok(())
}

pub(super) fn meter_marker_mut(
    manifest: &mut Value,
    bar: u32,
) -> Result<&mut serde_json::Map<String, Value>, SessionError> {
    let current = editable_meter(manifest)?.at_bar(bar).marker;
    let missing = || SessionError::InvalidEdit("The meter region no longer exists");
    if current.bar != bar {
        return Err(missing());
    }
    let transport = &mut manifest["transport"];
    let markers = object(transport, "transport")?
        .entry("meterMarkers")
        .or_insert(Value::Null);
    if markers.is_null() || markers.as_array().is_some_and(Vec::is_empty) {
        *markers = json!([{
            "bar": 0,
            "numerator": current.numerator,
            "denominator": current.denominator,
        }]);
    }
    let marker = markers
        .as_array_mut()
        .and_then(|markers| {
            markers
                .iter_mut()
                .find(|marker| marker["bar"].as_u64().unwrap_or(0) == u64::from(bar))
        })
        .ok_or_else(missing)?;
    object(marker, "meter marker")
}

fn set_loop(manifest: &mut Value, enabled: bool, start: f64, end: f64) -> Result<(), SessionError> {
    validate_position(start)?;
    validate_position(end)?;
    if end < start || (enabled && end == start) {
        return Err(SessionError::InvalidEdit(
            "loop end must follow its start when enabled",
        ));
    }
    let transport = &mut manifest["transport"];
    set_bool(transport, "loopOn", enabled)?;
    if enabled
        || start != 0.0
        || end != 0.0
        || !transport["loopStart"].is_null()
        || !transport["loopEnd"].is_null()
    {
        let transport = object(transport, "transport")?;
        for (field, beat) in [("loopStart", start), ("loopEnd", end)] {
            if transport.get(field).and_then(Value::as_f64) != Some(beat) {
                transport.insert(field.into(), json!(beat));
            }
        }
    }
    Ok(())
}

fn set_sections(manifest: &mut Value, sections: &[Section]) -> Result<(), SessionError> {
    let mut ordered = Vec::with_capacity(sections.len());
    for section in sections {
        // EngineHistory.cpp setSections drops an empty section and moves an early one to zero.
        if section.length_beats.is_nan() || section.length_beats <= 0.0 {
            continue;
        }
        let start_beat = section.start_beat.max(0.0);
        validate_span(start_beat, section.length_beats)?;
        if start_beat + section.length_beats <= start_beat {
            return Err(SessionError::InvalidEdit(
                "section end must follow its start",
            ));
        }
        let name = if section.automatic || section.name.trim().is_empty() {
            ""
        } else {
            if section.name.contains('\0') {
                return Err(SessionError::InvalidEdit(
                    "section name must not contain NUL",
                ));
            }
            &section.name
        };
        ordered.push((start_beat + 0.0, section.length_beats, name));
    }
    ordered.sort_by(|left, right| left.0.total_cmp(&right.0));

    let mut existing: BTreeMap<_, VecDeque<&Value>> = BTreeMap::new();
    for row in items(&manifest["sections"]) {
        if let (Some(start), Some(length)) = (row["start"].as_f64(), row["length"].as_f64()) {
            let name = row["name"]
                .as_str()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or("");
            existing
                .entry(((start + 0.0).to_bits(), length.to_bits(), name))
                .or_default()
                .push_back(row);
        }
    }
    let replacement = ordered
        .into_iter()
        .map(|(start, length, name)| {
            if let Some(row) = existing
                .get_mut(&(start.to_bits(), length.to_bits(), name))
                .and_then(VecDeque::pop_front)
            {
                let mut row = row.clone();
                if row["name"].as_str().is_some_and(|old| old != name) {
                    row["name"] = json!(name);
                }
                row
            } else {
                json!({"start":start,"length":length,"name":name})
            }
        })
        .collect::<Vec<_>>();
    if !replacement.is_empty() || !manifest["sections"].is_null() {
        manifest["sections"] = json!(replacement);
    }
    Ok(())
}

fn set_integer(
    node: &mut Value,
    key: &'static str,
    value: i64,
    default: i64,
) -> Result<(), SessionError> {
    let fields = object(node, "project settings")?;
    if fields.get(key).map_or(Some(default), Value::as_i64) != Some(value) {
        fields.insert(key.into(), json!(value));
    }
    Ok(())
}

fn optional_flag(node: &mut Value, key: &'static str, enabled: bool) -> Result<(), SessionError> {
    let fields = object(node, "track")?;
    let current = fields.get(key).and_then(Value::as_bool).unwrap_or(false);
    if current != enabled {
        if enabled {
            fields.insert(key.into(), json!(true));
        } else {
            fields.remove(key);
        }
    }
    Ok(())
}
