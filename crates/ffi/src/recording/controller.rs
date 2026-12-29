// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use ndms_midi::MidiEventKind;
use serde_json::{Value, json};

use crate::{NotaResult, live_midi::HeldPedals, state::Engine};

#[derive(Clone, Copy)]
pub(super) struct Captured {
    pub(super) pass: usize,
    pub(super) beat: f64,
    channel: u8,
    controller: u8,
    value: f64,
}

pub(crate) fn record_control(
    engine: &mut Engine,
    track: i32,
    channel: u8,
    event: MidiEventKind,
) -> Result<(), NotaResult> {
    let Some((controller, value)) = normalized(event) else {
        return Ok(());
    };
    if crate::automation::write::has_controller_lane(engine, track, controller) {
        return crate::automation::write::move_controller(engine, track, controller, value as f32);
    }
    if uses_routed_capture(engine, track) {
        return Ok(());
    }
    let beat = crate::transport::record_position(engine).max(0.0);
    let channel = if HeldPedals::includes(event) {
        0
    } else {
        channel
    };
    capture(engine, track, channel, controller, value, beat)
}

fn uses_routed_capture(engine: &Engine, track: i32) -> bool {
    !engine.runtime.has_output()
        && engine.track_index(track).is_some_and(|index| {
            crate::track_io::midi_source_indices(&engine.document().manifest()["tracks"][index])
                .next()
                .is_some()
        })
}

fn normalized(event: MidiEventKind) -> Option<(u8, f64)> {
    Some(match event {
        MidiEventKind::ControlChange { controller, value }
        | MidiEventKind::AddressedPedal { controller, value }
            if controller < 120 && !matches!(controller, 6 | 38 | 96..=101) =>
        {
            (controller, f64::from(value) / 127.0)
        }
        MidiEventKind::Controller {
            controller, value, ..
        } if !matches!(controller, 6 | 38 | 96..=101 | 120..=127) => (controller, f64::from(value)),
        MidiEventKind::PitchBend { value } => (128, f64::from(ndms_midi::normalized_wheel(value))),
        MidiEventKind::ChannelPressure { value } => (129, f64::from(value) / 127.0),
        _ => return None,
    })
}

pub(crate) fn record_routed_control(
    engine: &mut Engine,
    track: i32,
    channel: u8,
    event: MidiEventKind,
    beat: f64,
) -> Result<(), NotaResult> {
    let Some((controller, value)) = normalized(event) else {
        return Ok(());
    };
    if crate::automation::write::has_controller_lane(engine, track, controller) {
        return Ok(());
    }
    capture(engine, track, channel, controller, value, beat)
}

pub(super) fn seed_held_pedals(
    engine: &Engine,
    lane: &mut super::MidiLane,
    pass: usize,
    beat: f64,
) {
    if uses_routed_capture(engine, lane.track) {
        return;
    }
    lane.controllers.extend(
        engine
            .live_midi
            .held_pedals
            .for_track(lane.track)
            .filter(|controller| {
                !crate::automation::write::has_controller_lane(engine, lane.track, *controller)
            })
            .map(|controller| Captured {
                pass,
                beat: beat.max(0.0),
                channel: 0,
                controller,
                value: 1.0,
            }),
    );
}

fn capture(
    engine: &mut Engine,
    track: i32,
    channel: u8,
    controller: u8,
    value: f64,
    beat: f64,
) -> Result<(), NotaResult> {
    let frame = engine.frame();
    let Some(take) = &mut engine.recording.take else {
        return Ok(());
    };
    if take
        .slots
        .iter()
        .any(|slot| slot.track == track && (slot.awaiting_count_in || frame < slot.start_frame))
    {
        return Ok(());
    }
    let Some(lane) = take
        .midi
        .iter_mut()
        .find(|lane| lane.capturing && lane.track == track)
    else {
        return Ok(());
    };
    lane.controllers
        .try_reserve(1)
        .map_err(|_| NotaResult::Unknown)?;
    lane.controllers.push(Captured {
        pass: take.pass,
        beat,
        channel,
        controller,
        value,
    });
    Ok(())
}

pub(super) fn fold(
    clip: &mut Value,
    points: impl IntoIterator<Item = Captured>,
    end_of_pass: impl Fn(usize) -> f64,
) -> Result<(), NotaResult> {
    let mut passes: BTreeMap<_, Vec<(f64, f64)>> = BTreeMap::new();
    for point in points {
        if point.beat >= 0.0 && point.beat < end_of_pass(point.pass) {
            passes
                .entry((point.pass, point.channel, point.controller))
                .or_default()
                .push((point.beat, point.value));
        }
    }
    if passes.is_empty() {
        return Ok(());
    }
    if clip["controllers"].is_null() {
        clip["controllers"] = json!([]);
    }
    let runs = clip["controllers"]
        .as_array_mut()
        .ok_or(NotaResult::InvalidArg)?;
    for ((pass, channel, controller), mut points) in passes {
        points.sort_by(|left, right| left.0.total_cmp(&right.0));
        points.dedup_by(|next, current| {
            if next.0 == current.0 {
                *current = *next;
                true
            } else {
                false
            }
        });
        let channel = u64::from(channel) + 1;
        let index = runs
            .iter()
            .position(|run| {
                run["ctl"].as_u64() == Some(u64::from(controller))
                    && run["channel"].as_u64().unwrap_or(1).max(1) == channel
            })
            .unwrap_or(runs.len());
        if index == runs.len() {
            runs.push(json!({"ctl":controller,"channel":channel,"beats":[],"values":[]}));
        }
        ndms_recording::replace_controller(
            &mut runs[index],
            controller,
            points.into_iter(),
            end_of_pass(pass),
        )
        .map_err(|_| NotaResult::InvalidArg)?;
    }
    Ok(())
}

/// Native diagnostic checks 3 and 7–10, using the splice used to finalize a take.
pub(crate) fn controller_fold_selftest() -> i32 {
    let close = |a: f64, b: f64| (a - b).abs() < 1e-3;
    let pedal = json!({"ctl":64,"beats":[1.0,3.0],"values":[1.0,0.0]});
    let ramp = json!({"ctl":1,"beats":[0.0,2.0],"values":[0.0,1.0]});
    if !ndms_recording::slice_controller(&pedal, 2.0, 4.0).is_ok_and(|cut| {
        cut.is_some_and(|cut| {
            cut["beats"] == json!([0.0, 1.0]) && cut["values"] == json!([1.0, 0.0])
        })
    }) || !ndms_recording::slice_controller(&pedal, 0.0, 0.5).is_ok_and(|cut| cut.is_none())
        || !ndms_recording::slice_controller(&ramp, 0.0, 1.0).is_ok_and(|cut| {
            cut.is_some_and(|cut| {
                ndms_recording::controller_value_at(&cut, 0.5).is_ok_and(|value| close(value, 0.25))
            })
        })
    {
        return 3;
    }
    let value = |clip: &Value, beat| {
        ndms_recording::controller_value_at(&clip["controllers"][0], beat).unwrap_or(f64::NAN)
    };
    let points = |pass, start, value| {
        [start, start + 1.0].map(|beat| Captured {
            pass,
            beat,
            channel: 0,
            controller: 1,
            value,
        })
    };
    let mut first = json!({"controllers":[{"ctl":1,"beats":[0.2,2.5,3.5],"values":[0.3,0.3,0.1]}]});
    if fold(&mut first, points(1, 2.0, 0.9), |_| 4.0).is_err()
        || [(1.0, 0.3), (3.0, 0.9), (3.8, 0.9)]
            .into_iter()
            .any(|(beat, expected)| !close(value(&first, beat), expected))
    {
        return 7;
    }
    let mut hand_back = json!({"controllers":[{"ctl":1,"beats":[0.0,6.0],"values":[0.2,0.2]}]});
    if fold(&mut hand_back, points(0, 2.0, 0.8), |_| 4.0).is_err()
        || [(1.0, 0.2), (2.5, 0.8), (4.0, 0.2), (7.0, 0.2)]
            .into_iter()
            .any(|(beat, expected)| !close(value(&hand_back, beat), expected))
    {
        return 8;
    }
    let before =
        json!({"controllers":[{"ctl":1,"beats":[0.0,8.0],"values":[0.0,1.0],"curves":[-0.8,0.0]}]});
    let mut after = before.clone();
    if fold(&mut after, points(0, 2.0, 0.8), |_| 4.0).is_err()
        || [0.5, 1.0, 1.9, 4.5, 5.0, 6.0, 7.0, 7.9]
            .into_iter()
            .any(|beat| !close(value(&before, beat), value(&after, beat)))
    {
        return 9;
    }
    let curve =
        json!({"ctl":1,"beats":[0.0,4.0,8.0],"values":[0.0,1.0,0.2],"curves":[0.7,-0.5,0.0]});
    let Ok(Some(sliced)) = ndms_recording::slice_controller(&curve, 1.0, 6.0) else {
        return 10;
    };
    for step in 0..=20 {
        let offset = f64::from(step) * 0.25;
        let a = ndms_recording::controller_value_at(&curve, 1.0 + offset).unwrap_or(f64::NAN);
        let b = ndms_recording::controller_value_at(&sliced, offset).unwrap_or(f64::NAN);
        if !close(a, b) {
            return 10;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    #[test]
    fn recording_diagnostic_preserves_authored_controller_shapes() {
        assert_eq!(crate::recording::controller_fold_selftest(), 0);
    }
}
