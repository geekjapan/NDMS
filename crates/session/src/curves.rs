// SPDX-License-Identifier: AGPL-3.0-only

use serde_json::{Value, json};

use crate::edit::{Candidate, list, object, set_number, validate_number, validate_position};
use crate::identity::items;
use crate::{
    AutomationPoint, AutomationTarget, ClipId, ClipKind, DeviceKind, SessionError, device,
};

pub(crate) fn automation(
    edit: &mut Candidate<'_>,
    target: AutomationTarget,
    beat: f64,
    value: Option<AutomationPoint>,
) -> Result<(), SessionError> {
    use AutomationTarget::*;
    validate_position(beat)?;
    let (track, kind, address, param, min, max) = match target {
        MasterVolume => {
            let (min, max) = (0., 2.);
            validate_point(value, min, max)?;
            return update_points(&mut edit.manifest, "masterVolumeAutomation", beat, value);
        }
        Tempo => (None, 6, -1, -1, 20., 300.),
        Volume { track } => (Some(edit.track_index(track)?), 0, -1, -1, 0., 2.),
        Pan { track } => (Some(edit.track_index(track)?), 1, -1, -1, -1., 1.),
        Send { track, bus } => {
            crate::routing::check_bus(edit, bus)?;
            edit.validate_audio_routes = true;
            (
                Some(edit.track_index(track)?),
                5,
                i64::from(bus),
                -1,
                0.,
                2.,
            )
        }
        Device { device, param } => {
            let pos = device::position(edit, device)?;
            let (min, max) = device::parameter_range(device::get(edit, pos), pos.kind, param)?;
            let (kind, address) = match pos.kind {
                DeviceKind::Instrument => (2, -1),
                DeviceKind::Audio => (2, pos.index as i64),
                DeviceKind::Midi => (4, pos.index as i64),
            };
            (Some(pos.track), kind, address, param as i64, min, max)
        }
    };
    validate_point(value, min, max)?;
    let owner = if let Some(track) = track {
        &mut edit.manifest["tracks"][track]
    } else {
        let master = object(&mut edit.manifest, "project")?
            .entry("master")
            .or_insert_with(|| json!({}));
        if master.is_null() {
            *master = json!({});
        }
        master
    };
    let mut matching = items(&owner["automation"])
        .iter()
        .enumerate()
        .filter(|(_, lane)| {
            lane["chain"].is_null()
                && lane["slot"].is_null()
                && lane["target"].as_i64().unwrap_or(0) == kind
                && lane["deviceIndex"].as_i64().unwrap_or(-1) == address
                && lane["paramIndex"].as_i64().unwrap_or(-1) == param
        });
    let index = matching.next().map(|(index, _)| index);
    if matching.next().is_some() {
        return Err(SessionError::InvalidEdit(
            "automation target resolves to more than one lane",
        ));
    }
    let lane = match (index, value) {
        (Some(index), _) => &mut list(owner, "automation")?[index],
        (None, Some(_)) => {
            let lanes = list(owner, "automation")?;
            lanes.push(json!({"target":kind,"deviceIndex":address,"paramIndex":param,"points":[]}));
            lanes.last_mut().expect("automation lane was inserted")
        }
        (None, None) => return Ok(()),
    };
    update_points(lane, "points", beat, value)
}

fn validate_point(point: Option<AutomationPoint>, min: f64, max: f64) -> Result<(), SessionError> {
    if let Some(point) = point {
        validate_number(
            point.value,
            min,
            max,
            "automation value is outside its target range",
        )?;
        validate_number(
            point.curve,
            -1.,
            1.,
            "automation curve must be between -1 and 1",
        )?;
    }
    Ok(())
}

fn update_points(
    lane: &mut Value,
    key: &'static str,
    beat: f64,
    point: Option<AutomationPoint>,
) -> Result<(), SessionError> {
    if point.is_none() && lane[key].is_null() {
        return Ok(());
    }
    let points = list(lane, key)?;
    let (index, present) = locate(points.iter().map(|point| &point["beat"]), beat)?;
    match (present, point) {
        (true, Some(point)) => {
            set_number(&mut points[index], "value", point.value, 0.)?;
            set_number(&mut points[index], "curve", point.curve, 0.)?;
        }
        (false, Some(point)) => points.insert(
            index,
            json!({"beat":beat,"value":point.value,"curve":point.curve}),
        ),
        (true, None) => {
            points.remove(index);
        }
        (false, None) => {}
    }
    Ok(())
}

fn locate<'a>(
    beats: impl Iterator<Item = &'a Value>,
    requested: f64,
) -> Result<(usize, bool), SessionError> {
    let mut position = (0, false);
    let mut previous = None;
    for beat in beats {
        let beat = beat
            .as_f64()
            .filter(|beat| beat.is_finite())
            .ok_or(SessionError::MalformedField("point beat"))?;
        if previous.is_some_and(|previous| previous >= beat) {
            return Err(SessionError::InvalidEdit(
                "point beats must strictly increase",
            ));
        }
        previous = Some(beat);
        if beat < requested {
            position.0 += 1;
        }
        position.1 |= beat == requested;
    }
    Ok(position)
}

pub(crate) fn controller(
    edit: &mut Candidate<'_>,
    clip: ClipId,
    number: u16,
    beat: f64,
    value: Option<f64>,
) -> Result<(), SessionError> {
    let pos = edit.clip_position(clip)?;
    if pos.kind != ClipKind::Midi || number > 129 {
        return Err(SessionError::InvalidEdit(
            "controller automation needs a MIDI clip and CC 0–129",
        ));
    }
    let source = &edit.clip(pos)["clipSourceId"];
    if !source.is_null() && source.as_u64() != Some(0) {
        return Err(SessionError::InvalidEdit(
            "make this clip unique before editing its controller curves",
        ));
    }
    let original = edit.clip(pos);
    let length = original["loop"]["end"]
        .as_f64()
        .or_else(|| original["lengthBeats"].as_f64())
        .ok_or(SessionError::MalformedField("clip length"))?;
    validate_number(beat, 0., length, "controller beat must be inside the clip")?;
    if let Some(value) = value {
        validate_number(
            value,
            if number == 128 { -1. } else { 0. },
            1.,
            "controller value is outside its range",
        )?;
    }
    let index = items(&original["controllers"]).iter().position(|curve| {
        curve["ctl"].as_u64() == Some(u64::from(number))
            && curve["channel"].as_u64().unwrap_or(1) == 1
    });
    let clip = edit.clip_mut(pos)?;
    if index.is_none() && value.is_none() {
        return Ok(());
    }
    let curves = list(clip, "controllers")?;
    let index = index.unwrap_or_else(|| {
        curves.push(json!({"ctl":number,"beats":[],"values":[]}));
        curves.len() - 1
    });
    let curve = &mut curves[index];
    let beats = curve["beats"]
        .as_array()
        .ok_or(SessionError::MalformedField("controller beats"))?;
    let values = curve["values"]
        .as_array()
        .ok_or(SessionError::MalformedField("controller values"))?;
    let shapes = (!curve["curves"].is_null())
        .then(|| {
            curve["curves"]
                .as_array()
                .ok_or(SessionError::MalformedField("controller curves"))
        })
        .transpose()?;
    if beats.len() != values.len() || shapes.is_some_and(|shapes| shapes.len() != values.len()) {
        return Err(SessionError::InvalidEdit(
            "controller arrays have different lengths",
        ));
    }
    let (index, present) = locate(beats.iter(), beat)?;
    let has_shapes = shapes.is_some();
    if let Some(value) = value {
        if present {
            if values[index].as_f64() != Some(value) {
                list(curve, "values")?[index] = json!(value);
            }
        } else {
            list(curve, "beats")?.insert(index, json!(beat));
            list(curve, "values")?.insert(index, json!(value));
            if has_shapes {
                list(curve, "curves")?.insert(index, json!(0));
            }
        }
    } else if present {
        list(curve, "beats")?.remove(index);
        list(curve, "values")?.remove(index);
        if has_shapes {
            list(curve, "curves")?.remove(index);
        }
    }
    Ok(())
}
