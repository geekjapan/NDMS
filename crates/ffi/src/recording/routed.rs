// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Post-FX fan-in capture follows Nota ea4778c2.

use ndms_engine::{RoutedMidiCapture, RoutedMidiEvent};
use ndms_midi::{ExpressionDimension, MidiEventKind};
use serde_json::Value;

use super::{ArrangementAdvance, HeldNote, MidiLane, NotaRecordHeldNote, TimedNote, expression};
use crate::{NotaResult, state::Engine, track_io::midi_source_indices};

pub(super) struct Press {
    source: i32,
    token: u64,
    pitch: u8,
    velocity: f32,
    start: Option<f64>,
    expression: [Option<f32>; 3],
}

const DIMENSIONS: [ExpressionDimension; 3] = [
    ExpressionDimension::Pitch,
    ExpressionDimension::Pressure,
    ExpressionDimension::Timbre,
];

pub(super) fn seed(
    engine: &Engine,
    lane: &mut MidiLane,
    now: f64,
    from_now: bool,
) -> Result<(), NotaResult> {
    for press in &engine.recording.routed_presses {
        if !receives(engine, lane.track, press.source) {
            continue;
        }
        let start = if from_now {
            now
        } else {
            press.start.unwrap_or(now).min(now)
        };
        let mut note = held(press, start);
        for (dimension, value) in DIMENSIONS.into_iter().zip(press.expression) {
            if let Some(value) = value {
                note.expression
                    .push(dimension, (now - start) as f32, value)?;
            }
        }
        lane.held.push(note);
    }
    Ok(())
}

fn held(press: &Press, beat: f64) -> HeldNote {
    HeldNote {
        on: NotaRecordHeldNote {
            pitch: i32::from(press.pitch),
            source: press.source,
            start_beat: beat,
            velocity: press.velocity,
        },
        token: Some(press.token),
        down: true,
        expression: expression::Captured::default(),
    }
}

fn receives(engine: &Engine, destination: i32, source: i32) -> bool {
    let Some((destination, source)) = engine
        .track_index(destination)
        .zip(engine.track_index(source))
    else {
        return false;
    };
    midi_source_indices(&engine.document().manifest()["tracks"][destination])
        .any(|from| from == source)
}

pub(crate) fn capture(
    engine: &mut Engine,
    capture: &mut RoutedMidiCapture,
    playing: bool,
    replace: Option<bool>,
) -> Result<(), NotaResult> {
    // The same song frame can occur on both sides of a wrap in a single callback.
    let order = |event: &RoutedMidiEvent| (event.wrap, event.frame);
    capture.events.sort_by_key(order);
    capture
        .slot_resets
        .sort_by_key(|&(wrap, frame, track)| (wrap, frame, track));
    capture.slot_resets.dedup();
    let result = (|| {
        let mut wraps = 0;
        let mut reset = 0;
        for frame in capture
            .events
            .chunk_by(|left, right| order(left) == order(right))
        {
            let target = order(&frame[0]);
            while let Some(&(wrap, at, track)) = capture.slot_resets.get(reset)
                && (wrap, at) <= target
            {
                if let Some(replace) = replace
                    && wrap > wraps
                {
                    super::advance_arrangement(
                        engine,
                        ArrangementAdvance::Wraps(wrap - wraps),
                        replace,
                    );
                }
                wraps = wrap;
                slot_changed(engine, track, at, playing);
                reset += 1;
            }
            if let Some(replace) = replace
                && frame[0].wrap > wraps
            {
                super::advance_arrangement(
                    engine,
                    ArrangementAdvance::Wraps(frame[0].wrap - wraps),
                    replace,
                );
            }
            wraps = frame[0].wrap;
            capture_frame(engine, frame, playing)?;
        }
        for &(wrap, at, track) in &capture.slot_resets[reset..] {
            if let Some(replace) = replace
                && wrap > wraps
            {
                super::advance_arrangement(
                    engine,
                    ArrangementAdvance::Wraps(wrap - wraps),
                    replace,
                );
            }
            wraps = wrap;
            slot_changed(engine, track, at, playing);
        }
        if let Some(replace) = replace
            && capture.wraps > wraps
        {
            super::advance_arrangement(
                engine,
                ArrangementAdvance::Wraps(capture.wraps - wraps),
                replace,
            );
        }
        Ok(())
    })();
    capture.clear();
    result
}

fn capture_frame(
    engine: &mut Engine,
    frame: &[RoutedMidiEvent],
    playing: bool,
) -> Result<(), NotaResult> {
    for captured in frame {
        let Some(source) = engine.track_id(captured.event.track) else {
            continue;
        };
        let beat = if playing {
            engine.beat_at_seconds(captured.frame as f64 / engine.sample_rate())
        } else {
            crate::transport::record_position(engine)
        };
        if let Some(destination) = captured.destination() {
            if let Some(track) = engine.track_id(destination) {
                super::controller::record_routed_control(
                    engine,
                    track,
                    captured.event.channel,
                    captured.event.kind,
                    beat,
                )?;
            }
            continue;
        }
        let mut lanes = [false; super::MAX_LANES];
        if let Some(take) = &engine.recording.take {
            for (index, lane) in take.midi.iter().enumerate() {
                lanes[index] = lane.capturing && receives(engine, lane.track, source);
            }
        }
        apply(
            engine,
            &lanes,
            source,
            beat,
            playing,
            captured.event.kind,
            |token, pitch| {
                frame.iter().any(|next| {
                    next.destination().is_none()
                        && next.event.track == captured.event.track
                        && matches!(next.event.kind, MidiEventKind::NoteOn {
                            note_id, pitch: next_pitch, velocity,
                        } if note_id == token && next_pitch == pitch && velocity > 0.0)
                })
            },
        )?;
    }
    Ok(())
}

fn apply(
    engine: &mut Engine,
    lanes: &[bool],
    source: i32,
    beat: f64,
    playing: bool,
    event: MidiEventKind,
    chased: impl Fn(u64, u8) -> bool,
) -> Result<(), NotaResult> {
    let presses = &mut engine.recording.routed_presses;
    let take = &mut engine.recording.take;
    let expressions = &mut engine.note_expressions;
    match event {
        MidiEventKind::NoteOn {
            note_id,
            pitch,
            velocity,
        } if velocity > 0.0 => {
            if presses.iter().any(|press| {
                press.source == source && press.token == note_id && press.pitch == pitch
            }) {
                return Ok(());
            }
            let press = Press {
                source,
                token: note_id,
                pitch,
                velocity,
                start: playing.then_some(beat),
                expression: [None; 3],
            };
            if let Some(take) = take
                && lanes.contains(&true)
            {
                take.replace_earlier_passes();
                for lane in take
                    .midi
                    .iter_mut()
                    .zip(lanes)
                    .filter_map(|(lane, connected)| connected.then_some(lane))
                {
                    let slot = take.slots.iter().find(|slot| slot.track == lane.track);
                    lane.held.push(held(
                        &press,
                        slot.map_or(beat, |slot| beat.max(slot.start_beat)),
                    ));
                }
            }
            presses.push(press);
            return Ok(());
        }
        MidiEventKind::NoteOff { note_id, pitch, .. }
        | MidiEventKind::NoteOn { note_id, pitch, .. } => {
            presses.retain(|press| {
                press.source != source || press.token != note_id || press.pitch != pitch
            });
            if let Some(take) = take {
                for (index, lane) in take.midi.iter_mut().enumerate() {
                    if !lanes[index] {
                        continue;
                    }
                    if let Some(note) = lane.held.iter_mut().find(|held| {
                        held.on.source == source
                            && held.token == Some(note_id)
                            && held.on.pitch == i32::from(pitch)
                    }) {
                        note.down = false;
                    }
                    take.midi_dirty |= release(lane, take.pass, pitch, beat, expressions);
                }
            }
        }
        MidiEventKind::Expression {
            note_id,
            pitch,
            dimension,
            value,
        } => {
            let owns = |press: &Press| press.source == source && press.pitch == pitch;
            let matching = presses
                .iter()
                .rposition(|press| owns(press) && press.token == note_id)
                .or_else(|| {
                    (note_id >> 63 != 0)
                        .then(|| presses.iter().rposition(owns))
                        .flatten()
                });
            let Some(index) = matching else {
                return Ok(());
            };
            let press = &mut presses[index];
            press.expression[dimension as usize] = Some(value);
            if let Some(take) = take {
                for (index, lane) in take.midi.iter_mut().enumerate() {
                    if lanes[index]
                        && let Some(note) = lane.held.iter_mut().rfind(|note| {
                            note.on.source == source
                                && note.token == Some(press.token)
                                && note.on.pitch == i32::from(pitch)
                        })
                    {
                        let offset = (beat - note.on.start_beat).max(0.0) as f32;
                        note.expression.push(dimension, offset, value)?;
                    }
                }
            }
            return Ok(());
        }
        MidiEventKind::AllNotesOff => {
            // Timeline resets can chase the same occurrence on the same sample.
            // Its recorded attack and live input ownership survive the renderer reset.
            let retain = |token: u64, pitch| token >> 63 != 0 || chased(token, pitch);
            presses.retain(|press| press.source != source || retain(press.token, press.pitch));
            if let Some(take) = take {
                for lane in &mut take.midi {
                    take.midi_dirty |= close(lane, take.pass, beat, expressions, |note| {
                        note.on.source == source
                            && note
                                .token
                                .is_some_and(|token| !retain(token, note.on.pitch as u8))
                    });
                }
            }
            return Ok(());
        }
        _ => return Ok(()),
    }
    Ok(())
}

fn release(
    lane: &mut MidiLane,
    pass: usize,
    pitch: u8,
    beat: f64,
    expressions: &mut Vec<Vec<crate::track_clip::NotaExprPoint>>,
) -> bool {
    let pitch = i32::from(pitch);
    if !lane
        .held
        .iter()
        .any(|note| note.on.pitch == pitch && note.down)
    {
        close(lane, pass, beat, expressions, |note| note.on.pitch == pitch)
    } else {
        false
    }
}

fn close(
    lane: &mut MidiLane,
    pass: usize,
    beat: f64,
    expressions: &mut Vec<Vec<crate::track_clip::NotaExprPoint>>,
    mut removed: impl FnMut(&HeldNote) -> bool,
) -> bool {
    let before = lane.notes.len();
    for held in lane
        .held
        .extract_if(.., |note| note.token.is_some() && removed(note))
    {
        if beat > held.on.start_beat {
            lane.notes.push(TimedNote {
                on: held.on,
                end: beat,
                pass,
                expression: held.expression.finish(expressions),
            });
        }
    }
    lane.notes.len() != before
}

/// Starting, switching or stopping a source track's Session slot resets its routed output,
/// including any live keys held on it (RenderMidiAndSynth.cpp:595-617).
pub(crate) fn slot_changed(engine: &mut Engine, track: usize, frame: u64, playing: bool) {
    let Some(source) = engine.track_id(track) else {
        return;
    };
    let beat = if playing {
        engine.beat_at_seconds(frame as f64 / engine.sample_rate())
    } else {
        crate::transport::record_position(engine)
    };
    engine
        .recording
        .routed_presses
        .retain(|press| press.source != source);
    if let Some(take) = &mut engine.recording.take {
        for lane in &mut take.midi {
            take.midi_dirty |= close(
                lane,
                take.pass,
                beat,
                &mut engine.note_expressions,
                |note| note.on.source == source,
            );
        }
    }
}

/// A jump of the rolling song ends the keys that somebody holds on an arrangement source,
/// leaving sources whose Session slot is playing alone (RenderBlockLoop.cpp:429-445).
pub(crate) fn jump(engine: &mut Engine, beat: f64) {
    let played = crate::transport::record_position(engine);
    let rolling = engine.playing();
    let active_sources: std::collections::BTreeSet<i32> = if rolling {
        engine
            .cached_session_renderer()
            .map(|renderer| {
                (0..engine.track_count().max(0) as usize)
                    .filter(|&index| renderer.active_slot(index).is_some())
                    .filter_map(|index| engine.track_id(index))
                    .collect()
            })
            .unwrap_or_default()
    } else {
        std::collections::BTreeSet::new()
    };
    engine.recording.routed_presses.retain(|press| {
        if rolling {
            active_sources.contains(&press.source)
        } else {
            press.token >> 63 != 0
        }
    });
    if rolling && let Some(take) = &mut engine.recording.take {
        // A slot runs on through the jump.
        let beat = if take.slots.is_empty() { beat } else { played };
        for lane in &mut take.midi {
            take.midi_dirty |= close(
                lane,
                take.pass,
                beat,
                &mut engine.note_expressions,
                |note| {
                    !active_sources.contains(&note.on.source)
                        && note.token.is_some_and(|token| token >> 63 != 0)
                },
            );
        }
    }
}

pub(crate) fn clear_presses(state: &mut super::RecordingState, keep_live: bool) {
    state
        .routed_presses
        .retain(|press| keep_live && press.token >> 63 != 0);
}

pub(crate) fn reconcile(engine: &mut Engine, next: &Value, ids: &[i32]) {
    let prior = engine.document().manifest()["tracks"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let rows = next["tracks"].as_array().map_or(&[][..], Vec::as_slice);
    let index = |id| ids.iter().position(|candidate| *candidate == id);
    let invalidated = |source| {
        !engine
            .track_index(source)
            .zip(index(source))
            .is_some_and(|(old, new)| prior[old]["midiEffects"] == rows[new]["midiEffects"])
    };
    let invalid_sources: std::collections::BTreeSet<_> = engine
        .recording
        .routed_presses
        .iter()
        .map(|press| press.source)
        .chain(
            engine
                .recording
                .take
                .iter()
                .flat_map(|take| take.midi.iter())
                .flat_map(|lane| lane.held.iter())
                .filter(|note| note.token.is_some())
                .map(|note| note.on.source),
        )
        .filter(|source| invalidated(*source))
        .collect();
    let incoming = rows
        .iter()
        .flat_map(midi_source_indices)
        .filter_map(|index| ids.get(index).copied())
        .collect::<std::collections::BTreeSet<_>>();
    let beat = crate::transport::record_position(engine);
    let state = &mut engine.recording;
    state.routed_presses.retain(|press| {
        incoming.contains(&press.source) && !invalid_sources.contains(&press.source)
    });
    if let Some(take) = &mut state.take {
        for lane in &mut take.midi {
            let receiver = index(lane.track);
            take.midi_dirty |= close(
                lane,
                take.pass,
                beat,
                &mut engine.note_expressions,
                |note| {
                    invalid_sources.contains(&note.on.source)
                        || !receiver.zip(index(note.on.source)).is_some_and(
                            |(destination, source)| {
                                midi_source_indices(&rows[destination]).any(|from| from == source)
                            },
                        )
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::{
        NotaResult, access, change,
        live_midi::{nota_track_note_off, nota_track_note_on},
        nota_engine_create, nota_engine_destroy, nota_engine_render_offline_at,
        nota_transport_seek, nota_transport_stop,
        recording::nota_engine_set_recording,
        session::{
            nota_session_set_launch_quant,
            playback::{nota_session_launch_slot, nota_session_track_back_to_arrangement},
        },
        transport::{nota_transport_set_loop, nota_transport_set_loop_record_mode},
    };

    #[test]
    fn f0694_a_jump_of_the_rolling_song_ends_a_live_key_of_the_source() {
        // RenderBlockLoop.cpp:429-445 resets the source's output, and RenderMidiAndSynth.cpp:948-965
        // ends the recorded note at the new position.
        let handle = nota_engine_create();
        let (source, destination) = access(handle, (0, 0), (0, 0), |engine| {
            engine.set_bpm(120.0).unwrap();
            let track = json!({"type": 1, "instrument": {"kind": 0}});
            let source = engine.add_track_row(track).unwrap();
            let destination = engine
                .add_track_row(json!({
                    "type": 1, "instrument": {"kind": 0}, "armed": true,
                    "midiFromTracks": [engine.track_index(source).unwrap()]
                }))
                .unwrap();
            (source, destination)
        });
        let render = |frames| {
            let mut output = vec![0.0; frames as usize * 2];
            assert_eq!(
                unsafe {
                    nota_engine_render_offline_at(handle, output.as_mut_ptr(), frames, 48_000.0)
                },
                NotaResult::Ok
            );
        };
        let held = || access(handle, 0, 0, |engine| engine.recording.routed_presses.len());
        render(256);
        assert_eq!(nota_engine_set_recording(handle, 1), NotaResult::Ok);
        render(24_000);
        assert_eq!(nota_track_note_on(handle, source, 64, 0.8), NotaResult::Ok);
        render(12_000);
        assert_eq!(held(), 1);
        assert_eq!(nota_transport_seek(handle, 4.0), NotaResult::Ok);
        assert_eq!(held(), 0);
        render(12_000);
        assert_eq!(nota_track_note_off(handle, source, 64), NotaResult::Ok);
        render(256);
        assert_eq!(nota_engine_set_recording(handle, 0), NotaResult::Ok);
        let recorded = access(handle, None, None, |engine| {
            let index = engine.track_index(destination).unwrap();
            let clip = &engine.document().manifest()["tracks"][index]["midiClips"][0];
            let start = clip["startBeat"].as_f64().unwrap_or(0.0);
            let [note] = &clip["notes"].as_array().unwrap()[..] else {
                panic!("{clip}");
            };
            Some((
                note["pitch"].as_i64().unwrap(),
                start + note["start"].as_f64().unwrap(),
                note["length"].as_f64().unwrap(),
            ))
        });
        // Without a jump a held key stays, also through a seek of the stopped song.
        assert_eq!(nota_transport_stop(handle), NotaResult::Ok);
        render(256);
        assert_eq!(nota_track_note_on(handle, source, 67, 0.8), NotaResult::Ok);
        render(256);
        assert_eq!(held(), 1);
        assert_eq!(nota_transport_seek(handle, 2.0), NotaResult::Ok);
        assert_eq!(held(), 1);
        nota_engine_destroy(handle);
        assert_eq!(recorded, Some((64, 1.0, 3.0)));
    }

    #[test]
    fn f0694_a_slot_change_of_the_source_ends_its_live_key() {
        // RenderMidiAndSynth.cpp:595-617 resets a source's output when its slot starts or stops,
        // and RenderBlockLoop.cpp:429-437 leaves a source alone during a rolling seek while its
        // slot plays.
        let handle = nota_engine_create();
        let (source, destination) = access(handle, (0, 0), (0, 0), |engine| {
            engine.set_bpm(120.0).unwrap();
            let source = engine
                .add_track_row(json!({
                    "type": 1, "instrument": {"kind": 0},
                    "sessionSlots": [
                        {"scene": 0, "lengthBeats": 4.0, "notes": []},
                        {"scene": 1, "lengthBeats": 4.0, "notes": []}
                    ]
                }))
                .unwrap();
            let destination = engine
                .add_track_row(json!({
                    "type": 1, "instrument": {"kind": 0}, "armed": true,
                    "midiFromTracks": [engine.track_index(source).unwrap()]
                }))
                .unwrap();
            (source, destination)
        });
        assert_eq!(nota_session_set_launch_quant(handle, 1.0), NotaResult::Ok);
        let render = |frames| {
            let mut output = vec![0.0; frames as usize * 2];
            assert_eq!(
                unsafe {
                    nota_engine_render_offline_at(handle, output.as_mut_ptr(), frames, 48_000.0)
                },
                NotaResult::Ok
            );
        };
        let held = || access(handle, 0, 0, |engine| engine.recording.routed_presses.len());
        render(256);
        assert_eq!(nota_engine_set_recording(handle, 1), NotaResult::Ok);
        render(24_000);
        // Key 64 starts at beat 1.0; slot 0 launches at beat 2.0 (inside the next 36_000-frame block).
        assert_eq!(nota_track_note_on(handle, source, 64, 0.8), NotaResult::Ok);
        render(12_000);
        assert_eq!(held(), 1);
        assert_eq!(nota_session_launch_slot(handle, source, 0), NotaResult::Ok);
        render(24_000);
        assert_eq!(held(), 0);
        assert_eq!(nota_track_note_off(handle, source, 64), NotaResult::Ok);
        // While slot 0 plays, a rolling seek keeps a live key held on the source.
        assert_eq!(nota_track_note_on(handle, source, 67, 0.8), NotaResult::Ok);
        render(12_000);
        assert_eq!(held(), 1);
        assert_eq!(nota_transport_seek(handle, 8.0), NotaResult::Ok);
        assert_eq!(held(), 1);
        // Returning the source track to the arrangement ends that live key.
        assert_eq!(
            nota_session_track_back_to_arrangement(handle, source),
            NotaResult::Ok
        );
        assert_eq!(held(), 0);
        assert_eq!(nota_track_note_off(handle, source, 67), NotaResult::Ok);
        render(256);
        assert_eq!(nota_engine_set_recording(handle, 0), NotaResult::Ok);
        let mut recorded = Vec::new();
        assert_eq!(
            change(handle, |engine| {
                let index = engine.track_index(destination).unwrap();
                let clip = &engine.document().manifest()["tracks"][index]["midiClips"][0];
                let start = clip["startBeat"].as_f64().unwrap_or(0.0);
                recorded.extend(clip["notes"].as_array().unwrap().iter().map(|note| {
                    (
                        note["pitch"].as_i64().unwrap(),
                        start + note["start"].as_f64().unwrap(),
                        note["length"].as_f64().unwrap(),
                    )
                }));
                Ok(())
            }),
            NotaResult::Ok
        );
        nota_engine_destroy(handle);
        assert_eq!(recorded, [(64, 1.0, 1.0), (67, 2.5, 5.5)]);
    }

    #[test]
    fn routed_replace_applies_after_a_wrap_inside_the_render_block() {
        let handle = nota_engine_create();
        let (source, destination) = access(handle, (0, 0), (0, 0), |engine| {
            engine.set_bpm(120.0).unwrap();
            let source = engine
                .add_track_row(json!({
                    "type": 1, "instrument": {"kind": 0},
                    "midiClips": [{
                        "active": true, "startBeat": 0.0, "lengthBeats": 1.0,
                        "notes": [{"pitch": 60, "start": 0.002, "length": 0.0625, "velocity": 0.8}]
                    }]
                }))
                .unwrap();
            let destination = engine
                .add_track_row(json!({
                    "type": 1, "instrument": {"kind": 0}, "armed": true,
                    "midiFromTracks": [engine.track_index(source).unwrap()]
                }))
                .unwrap();
            (source, destination)
        });
        assert_eq!(nota_transport_set_loop(handle, 1, 0.0, 1.0), NotaResult::Ok);
        assert_eq!(
            nota_transport_set_loop_record_mode(handle, 1),
            NotaResult::Ok
        );
        let render = |frames| {
            let mut output = vec![0.0; frames as usize * 2];
            assert_eq!(
                unsafe {
                    nota_engine_render_offline_at(handle, output.as_mut_ptr(), frames, 48_000.0)
                },
                NotaResult::Ok
            );
        };
        render(256);
        assert_eq!(nota_engine_set_recording(handle, 1), NotaResult::Ok);
        render(23_600);
        assert_eq!(nota_track_note_on(handle, source, 64, 0.8), NotaResult::Ok);
        render(6_400);
        assert_eq!(nota_track_note_off(handle, source, 64), NotaResult::Ok);
        render(256);
        assert_eq!(nota_engine_set_recording(handle, 0), NotaResult::Ok);

        let mut notes = Vec::new();
        let mut velocities = Vec::new();
        assert_eq!(
            change(handle, |engine| {
                let index = engine.track_index(destination).unwrap();
                velocities.extend(
                    engine.document().manifest()["tracks"][index]["midiClips"][0]["notes"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|note| note["velocity"].as_f64().unwrap() as f32),
                );
                notes.extend(
                    engine.document().manifest()["tracks"][index]["midiClips"][0]["notes"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|note| {
                            (
                                note["pitch"].as_i64().unwrap(),
                                note["start"].as_f64().unwrap(),
                                note["length"].as_f64().unwrap(),
                            )
                        }),
                );
                Ok(())
            }),
            NotaResult::Ok
        );
        nota_engine_destroy(handle);
        notes.sort_by_key(|note| note.0);
        assert_eq!(notes, [(60, 0.002, 0.0625), (64, 0.0, 0.25)]);
        // Routed notes record the float velocity after the source's MIDI effects.
        assert_eq!(velocities, [0.8, 0.8]);
    }
}
