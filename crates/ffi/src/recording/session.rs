// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Slot capture follows the lane and launch timing rules in Nota ea4778c2.

use ndms_media::Audio;
use ndms_transport::MeterMap;
use serde_json::{Value, json};

use super::{MAX_LANES, MidiLane, NotaResult, Take, drain_queued, lane, record_bus, setup_take};
use crate::{session, state::Engine, track_io};

#[derive(Clone, Copy)]
pub(crate) struct SlotTake {
    pub(crate) track: i32,
    pub(crate) scene: i32,
    pub(crate) start_frame: u64,
    pub(crate) start_beat: f64,
    pub(crate) limit: f64,
    quantum: f64,
    fresh: bool,
    own_length: bool,
}

pub(crate) fn slot_recording(engine: &Engine, track: i32) -> Option<SlotTake> {
    engine
        .recording
        .take
        .as_ref()?
        .slots
        .iter()
        .copied()
        .find(|slot| slot.track == track)
}

pub(crate) fn target(engine: &Engine) -> Option<(SlotTake, f64)> {
    let take = engine.recording.take.as_ref()?;
    let target = *take.slots.first()?;
    Some((target, elapsed(engine, target)))
}

fn elapsed(engine: &Engine, target: SlotTake) -> f64 {
    let clock = (engine.position() - target.start_beat).max(0.0);
    if target.limit > 0.0 {
        clock.min(target.limit)
    } else {
        clock
    }
}

fn captured_elapsed(take: &Take, target: SlotTake) -> f64 {
    let received = take
        .audio
        .iter()
        .find(|lane| lane.track == target.track)
        .map_or(0.0, |lane| {
            take.beat_after_frames(target.start_beat, lane.captured.len()) - target.start_beat
        });
    if target.limit > 0.0 {
        received.min(target.limit)
    } else {
        received
    }
}

pub(crate) fn start(engine: &mut Engine, track: i32, scene: i32) -> Result<bool, NotaResult> {
    let index = session::locate(engine, track, scene)?;
    let track_kind = engine.document().manifest()["tracks"][index]["type"]
        .as_u64()
        .unwrap_or(0);
    if !matches!(track_kind, 0 | 1) {
        return Ok(false);
    }
    if let Some(take) = &engine.recording.take {
        if take.slots.is_empty() || take.slots.len() == MAX_LANES {
            return Ok(false);
        }
        if take.slots.iter().any(|slot| slot.track == track) {
            return Ok(false);
        }
        if (track_kind == 0) == take.audio.is_empty() {
            return Ok(false);
        }
    }

    let audio = if track_kind == 0 {
        let source = engine.document().manifest()["tracks"][index]["recordInput"]
            .as_i64()
            .unwrap_or(0);
        if source != 0 {
            let Some(bus) =
                record_bus(engine, track, source).filter(|_| engine.recording.take.is_none())
            else {
                engine.recording.start_status = 2;
                return Ok(false);
            };
            let mut audio = lane(track, 0, 2);
            audio.bus = Some(bus);
            Some(audio)
        } else {
            let channels = track_io::test_input_channels(engine);
            let Some((first, width)) = track_io::input_pick(engine, track) else {
                engine.recording.start_status = 2;
                return Ok(false);
            };
            if first + width > channels
                || engine
                    .recording
                    .take
                    .as_ref()
                    .is_some_and(|take| take.audio.iter().any(|lane| lane.bus.is_some()))
                || (first..first + width).any(|channel| track_io::input_disabled(engine, channel))
            {
                engine.recording.start_status = 2;
                return Ok(false);
            }
            Some(lane(track, first, width))
        }
    } else {
        None
    };
    let mut next = slot_plan(engine, track, scene, track_kind == 0)?;
    let arrangement = engine.playing() && crate::session::playback::arrangement_active(engine);
    if track_kind == 1 {
        if engine
            .cached_renderer()
            .and_then(|renderer| renderer.active_slot(index))
            != Some(scene as usize)
        {
            let frame = engine
                .session_renderer()?
                .queue_slot_with_arrangement(index, scene as usize, arrangement)
                .map_err(|_| NotaResult::InvalidArg)?;
            next.start_frame = frame;
            next.start_beat =
                engine.beat_at_seconds(frame as f64 / f64::from(engine.sample_rate()));
        }
    } else if !engine.playing() {
        engine.session_renderer()?.return_to_arrangement();
    } else if engine.cached_renderer().is_some_and(|renderer| {
        renderer.active_slot(index).is_some() || renderer.pending_slot(index).is_some()
    }) {
        engine
            .session_renderer()?
            .return_track_to_arrangement(index)
            .map_err(|_| NotaResult::InvalidArg)?;
    }

    let mut take = match engine.recording.take.take() {
        Some(take) => take,
        None => setup_take(engine, engine.position())?,
    };
    take.loop_window = None;
    take.slots.push(next);
    if let Some(audio) = audio {
        take.audio.push(audio);
        engine.recording.last_audio_start = next.start_beat;
    } else {
        take.midi.push(MidiLane {
            track,
            held: Vec::new(),
            notes: Vec::new(),
            controllers: Vec::new(),
        });
    }
    engine.recording.take = Some(take);
    engine.recording.start_status = 0;
    engine.recording.skipped.clear();
    engine.set_playing(true);
    Ok(true)
}

fn slot_plan(engine: &Engine, track: i32, scene: i32, audio: bool) -> Result<SlotTake, NotaResult> {
    let project = engine.document().manifest();
    let slot = session::slot(engine, track, scene);
    let fresh = slot.is_none_or(|slot| slot["audio"].is_null() && slot["notes"].is_null());
    let configured = project["session"]["recordLength"].as_f64().unwrap_or(0.0);
    let global_quant = project["session"]["launchQuant"].as_f64().unwrap_or(4.0);
    let tempo_meter = MeterMap::from_manifest(project).map_err(|_| NotaResult::InvalidArg)?;
    let geometry = tempo_meter.at_beat(engine.position()).marker;
    let bar = geometry.beats_per_bar();
    let index = session::locate(engine, track, scene)?;
    let settings = project["tracks"][index]["sessionTakeLengths"]
        .as_array()
        .and_then(|settings| {
            settings
                .iter()
                .find(|setting| setting["scene"].as_i64() == Some(i64::from(scene)))
        });
    let mode = if fresh {
        settings
            .and_then(|settings| settings["mode"].as_u64())
            .unwrap_or(0)
    } else {
        0
    };
    let limit = match mode {
        1 => 0.0,
        2 => {
            let settings = settings.expect("explicit take mode");
            settings["bars"].as_f64().unwrap_or(0.0) * bar
                + settings["beats"].as_f64().unwrap_or(0.0)
        }
        _ => configured,
    };
    if !limit.is_finite() || limit < 0.0 {
        return Err(NotaResult::InvalidArg);
    }
    let quantum = if global_quant >= 1.0 {
        global_quant
    } else {
        bar
    };
    let (start_frame, start_beat) = (engine.frame(), engine.position());
    Ok(SlotTake {
        track,
        scene,
        start_frame,
        start_beat,
        limit,
        quantum,
        fresh: audio || fresh,
        own_length: mode == 2,
    })
}

pub(crate) fn poll(engine: &mut Engine) -> Result<(), NotaResult> {
    let Some(take) = &engine.recording.take else {
        return Ok(());
    };
    let due: Vec<_> = take
        .slots
        .iter()
        .copied()
        .filter_map(|target| {
            (target.limit > 0.0
                && elapsed(engine, target).max(captured_elapsed(take, target)) + 1e-9
                    >= target.limit)
                .then_some(target.track)
        })
        .collect();
    for track in due {
        stop(engine, Some(track), true)?;
    }
    Ok(())
}

pub(crate) fn stop(
    engine: &mut Engine,
    only_track: Option<i32>,
    relaunch: bool,
) -> Result<(), NotaResult> {
    drain_queued(engine)?;
    let Some(mut take) = engine.recording.take.take() else {
        return Ok(());
    };
    if take.slots.is_empty() {
        engine.recording.take = Some(take);
        return Ok(());
    }
    let arrangement = crate::session::playback::arrangement_active(engine);
    let targets: Vec<_> = take
        .slots
        .iter()
        .copied()
        .filter(|slot| only_track.is_none_or(|track| slot.track == track))
        .collect();
    let mut landed = Vec::new();
    for slot in &targets {
        match land(engine, &mut take, *slot) {
            Ok(true) => landed.push(*slot),
            Ok(false) => {}
            Err(error) => {
                engine.recording.take = Some(take);
                return Err(error);
            }
        }
        take.slots.retain(|target| target.track != slot.track);
        take.audio.retain(|lane| lane.track != slot.track);
        take.midi.retain(|lane| lane.track != slot.track);
    }
    if !take.slots.is_empty() {
        engine.recording.take = Some(take);
    }
    if relaunch {
        for slot in landed {
            let index = session::locate(engine, slot.track, slot.scene)?;
            engine
                .session_renderer()?
                .queue_slot_with_arrangement(index, slot.scene as usize, arrangement)
                .map_err(|_| NotaResult::InvalidArg)?;
        }
    }
    Ok(())
}

fn land(engine: &mut Engine, take: &mut Take, slot: SlotTake) -> Result<bool, NotaResult> {
    let target = session::locate(engine, slot.track, slot.scene)?;
    let live_length = elapsed(engine, slot).max(captured_elapsed(take, slot));
    let existing =
        session::slot(engine, slot.track, slot.scene).and_then(|slot| slot["lengthBeats"].as_f64());
    let length = if let Some(length) = existing.filter(|_| !slot.fresh) {
        length
    } else if slot.limit > 0.0 && (!slot.own_length || live_length >= slot.limit) {
        slot.limit
    } else {
        let rounded = (live_length / slot.quantum).round().max(1.0) * slot.quantum;
        if slot.limit > 0.0 {
            rounded.min(slot.limit)
        } else {
            rounded
        }
    };
    if !length.is_finite() || length <= 0.0 {
        return Ok(false);
    }
    if let Some(audio) = take.audio.iter().find(|lane| lane.track == slot.track) {
        let maximum = ((take.tempo.seconds_at(slot.start_beat + length)
            - take.tempo.seconds_at(slot.start_beat))
            * f64::from(take.rate))
        .round() as usize;
        let count = if slot.limit > 0.0 {
            audio.captured.len().min(maximum)
        } else {
            audio.captured.len()
        };
        if count == 0 {
            return Ok(false);
        }
        let sample = Audio {
            sample_rate: take.rate,
            frames: audio.captured[..count].to_vec(),
        };
        engine.edit_with_generated_audios(
            &[(sample, audio.width as u16)],
            |manifest, assets| {
                let path = assets[0].path.to_str().ok_or(NotaResult::InvalidArg)?;
                let entry = entry(manifest, target, slot.scene)?;
                entry["lengthBeats"] = json!(length);
                entry["loop"] = json!(true);
                entry["audio"] = json!({
                    "sample": path, "startBeat": 0.0, "sourceOffsetFrames": 0,
                    "active": true, "gain": 1.0
                });
                Ok(())
            },
        )?;
        return Ok(true);
    }
    let Some(midi) = take.midi.iter().find(|lane| lane.track == slot.track) else {
        return Ok(false);
    };
    if engine.frame() < slot.start_frame
        || (midi.held.is_empty() && midi.notes.is_empty() && midi.controllers.is_empty())
    {
        return Ok(false);
    }
    let last = slot.start_beat + live_length;
    let notes: Vec<_> = midi
        .notes
        .iter()
        .map(|note| (note.on, note.end))
        .chain(midi.held.iter().map(|note| (*note, last)))
        .filter_map(|(note, end)| {
            let start = (note.start_beat - slot.start_beat)
                .max(0.0)
                .rem_euclid(length);
            let duration = (end - note.start_beat).min(length - start);
            (duration > 0.0).then(|| json!({
                "pitch": note.pitch, "start": start, "length": duration, "velocity": note.velocity
            }))
        })
        .collect();
    if notes.is_empty() && midi.controllers.is_empty() {
        return Ok(false);
    }
    engine.edit_manifest(|manifest| {
        let entry = entry(manifest, target, slot.scene)?;
        entry["lengthBeats"] = json!(length);
        entry["loop"] = json!(true);
        if entry["notes"].is_null() {
            entry["notes"] = json!([]);
        }
        entry["notes"]
            .as_array_mut()
            .ok_or(NotaResult::InvalidArg)?
            .extend(notes);
        let passes = (live_length / length).floor() as usize;
        super::controller::fold(
            entry,
            midi.controllers.iter().copied().map(|mut control| {
                let elapsed = (control.beat - slot.start_beat).max(0.0);
                control.pass = (elapsed / length).floor() as usize;
                control.beat = elapsed.rem_euclid(length);
                control
            }),
            |pass| {
                if pass < passes {
                    length
                } else {
                    live_length.rem_euclid(length)
                }
            },
        )?;
        Ok(())
    })?;
    Ok(true)
}

fn entry(manifest: &mut Value, track: usize, scene: i32) -> Result<&mut Value, NotaResult> {
    let slots = &mut manifest["tracks"][track]["sessionSlots"];
    if slots.is_null() {
        *slots = json!([]);
    }
    let list = slots.as_array_mut().ok_or(NotaResult::InvalidArg)?;
    let index = list
        .iter()
        .position(|value| value["scene"].as_i64() == Some(i64::from(scene)))
        .unwrap_or(list.len());
    if index == list.len() {
        list.push(json!({"scene": scene, "notes": []}));
    }
    Ok(&mut list[index])
}

pub(crate) fn self_test() -> Result<bool, NotaResult> {
    let mut engine = Engine::new();
    engine.set_mode(true, Some(44_100))?;
    let track = engine.add_track().ok_or(NotaResult::Unknown)?;
    engine.track_io.test_input_channels = 2;
    engine.edit_manifest(|manifest| {
        manifest["session"]["recordLength"] = json!(0.2);
        manifest["session"]["launchQuant"] = json!(0.0);
        Ok(())
    })?;
    if !start(&mut engine, track, 0)? {
        return Ok(false);
    }
    let input: Vec<_> = (0..4_410)
        .flat_map(|frame| {
            let sample = (std::f32::consts::TAU * 440.0 * frame as f32 / 44_100.0).sin() * 0.5;
            [sample; 2]
        })
        .collect();
    super::queue_input(&mut engine, &input, 2)?;
    stop(&mut engine, None, true)?;
    let materialized = session::slot(&engine, track, 0).is_some_and(|slot| {
        slot["lengthBeats"]
            .as_f64()
            .is_some_and(|length| length > 0.0)
            && slot["audio"]["sample"]
                .as_str()
                .and_then(|path| engine.sample_by_path(std::path::Path::new(path)))
                .is_some_and(|asset| asset.frame_count() == 4_410)
    });
    let mut output = [[0.0; 2]; 2_048];
    engine.render_arrangement(&mut output, None)?;
    let power = output.iter().map(|frame| frame[0] * frame[0]).sum::<f32>() / output.len() as f32;
    Ok(materialized && power.sqrt() > 0.01)
}
