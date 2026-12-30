// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Slot capture follows the lane and launch timing rules in Nota ea4778c2.

use ndms_media::Audio;
use ndms_session::session_scenes::fixed_take_beats;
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
    midi: bool,
    cancelled: bool,
    pub(crate) awaiting_count_in: bool,
    skipped_audio_frames: usize,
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

pub(crate) fn provisional_length(engine: &Engine, track: i32, scene: i32) -> Option<f64> {
    let slot = slot_recording(engine, track)?;
    (slot.scene == scene && slot.fresh && slot.midi && !slot.cancelled && !slot.awaiting_count_in)
        .then(|| slot.growing_length())
}

impl SlotTake {
    /// How long a fresh slot is while the take runs (kGrowingTakeBeats, RecordingTypes.h:30).
    fn growing_length(&self) -> f64 {
        if self.limit > 0.0 { self.limit } else { 4096.0 }
    }
}

pub(crate) fn playing_scene(engine: &Engine, track: i32) -> Option<i32> {
    let slot = slot_recording(engine, track)?;
    (slot.midi && !slot.cancelled && !slot.awaiting_count_in && engine.frame() > slot.start_frame)
        .then_some(slot.scene)
}

pub(crate) fn cancel_launch(engine: &mut Engine, track: i32, scene: i32) -> bool {
    let Some(slot) = slot_recording(engine, track) else {
        return false;
    };
    if slot.scene != scene || !slot.midi || slot.cancelled || engine.frame() > slot.start_frame {
        return false;
    }
    cancel_pending(engine, slot);
    if let Some(take) = &mut engine.recording.take
        && let Some(target) = take.slots.iter_mut().find(|target| target.track == track)
    {
        target.cancelled = true;
    }
    true
}

fn cancel_pending(engine: &mut Engine, slot: SlotTake) {
    if slot.midi
        && !slot.cancelled
        && !slot.awaiting_count_in
        && engine.frame() <= slot.start_frame
        && let Some(index) = engine.track_index(slot.track)
        && let Ok(renderer) = engine.session_renderer()
        && renderer.pending_slot(index) == Some(slot.scene as usize)
    {
        renderer.cancel_slot(index);
    }
}

pub(super) fn retry(engine: &mut Engine, old: &Take) -> Result<bool, NotaResult> {
    crate::transport::cancel_count_in(engine);
    for &slot in &old.slots {
        cancel_pending(engine, slot);
    }
    for &slot in &old.slots {
        if !start_request(engine, slot.track, slot.scene, true)? {
            engine.recording.take = None;
            return Ok(false);
        }
    }
    Ok(true)
}

pub(crate) fn target(engine: &Engine) -> Option<(SlotTake, f64)> {
    let take = engine.recording.take.as_ref()?;
    let target = *take.slots.first()?;
    Some((target, elapsed(engine, target)))
}

fn elapsed(engine: &Engine, target: SlotTake) -> f64 {
    if target.cancelled || target.awaiting_count_in {
        return 0.0;
    }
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
            take.beat_after_frames(
                target.start_beat,
                lane.captured
                    .len()
                    .saturating_sub(target.skipped_audio_frames),
            ) - target.start_beat
        });
    if target.limit > 0.0 {
        received.min(target.limit)
    } else {
        received
    }
}

pub(crate) fn start(engine: &mut Engine, track: i32, scene: i32) -> Result<bool, NotaResult> {
    start_request(engine, track, scene, false)
}

fn start_request(
    engine: &mut Engine,
    track: i32,
    scene: i32,
    retry: bool,
) -> Result<bool, NotaResult> {
    let index = session::locate(engine, track, scene)?;
    if engine.automation_write.tempo_written() {
        return Err(NotaResult::AlreadyRunning);
    }
    let track_kind = engine.document().manifest()["tracks"][index]["type"]
        .as_u64()
        .unwrap_or(0);
    if !matches!(track_kind, 0 | 1) {
        return Ok(false);
    }
    if let Some(take) = &engine.recording.take {
        if take.slots.is_empty()
            || take.slots.len() == MAX_LANES
            || take.slots.iter().any(|slot| slot.awaiting_count_in)
        {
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
    next.awaiting_count_in =
        engine.recording.take.is_none() && crate::transport::start_count_in(engine)?;
    if !next.awaiting_count_in {
        activate(engine, &mut next, false, retry)?;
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
        let held = engine
            .recording
            .presses
            .iter()
            .filter_map(|press| {
                let source =
                    super::recording_source(engine, press.track, track, press.note.source)?;
                Some(super::HeldNote {
                    on: super::NotaRecordHeldNote {
                        source,
                        start_beat: next.start_beat,
                        ..press.note
                    },
                    token: None,
                    down: true,
                    expression: Default::default(),
                })
            })
            .collect();
        let mut lane = MidiLane {
            track,
            capturing: true,
            held,
            taps: Vec::new(),
            notes: Vec::new(),
            controllers: Vec::new(),
        };
        if !next.awaiting_count_in {
            super::controller::seed_held_pedals(engine, &mut lane, take.pass, next.start_beat);
        }
        super::routed::seed(engine, &mut lane, next.start_beat, true)?;
        take.midi.push(lane);
    }
    engine.recording.take = Some(take);
    engine.recording.start_status = 0;
    engine.recording.skipped.clear();
    if !next.awaiting_count_in {
        engine.set_playing(true);
    }
    Ok(true)
}

fn activate(
    engine: &mut Engine,
    next: &mut SlotTake,
    immediate: bool,
    retry: bool,
) -> Result<(), NotaResult> {
    let index = session::locate(engine, next.track, next.scene)?;
    let scene = next.scene;
    let arrangement = crate::session::playback::arrangement_active(engine);
    if next.midi {
        if immediate
            || retry
            || engine
                .cached_renderer()
                .and_then(|renderer| renderer.active_slot(index))
                != Some(scene as usize)
        {
            let renderer = engine.session_renderer()?;
            let frame = if next.fresh {
                renderer.queue_empty_recording(
                    index,
                    scene as usize,
                    immediate,
                    immediate || retry || arrangement,
                )
            } else if immediate {
                renderer.queue_slot_immediate(index, scene as usize)
            } else if retry {
                renderer.queue_slot_relaunch(index, scene as usize)
            } else {
                renderer.queue_slot_with_arrangement(index, scene as usize, arrangement)
            }
            .map_err(|_| NotaResult::InvalidArg)?;
            if !immediate {
                next.start_frame = frame;
                let beat = engine.beat_at_seconds(frame as f64 / engine.sample_rate());
                next.start_beat = super::launch_beat(engine, index, beat);
            }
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

    if retry && !next.midi {
        let project = engine.document().manifest();
        let quantum = project["session"]["launchQuant"].as_f64().unwrap_or(4.0);
        if quantum > 0.0 {
            let boundary = (next.start_beat / quantum).ceil() * quantum;
            let frame = engine.session_renderer()?.arrangement_frame_at(boundary);
            next.skipped_audio_frames = frame.saturating_sub(next.start_frame) as usize;
            next.start_frame = frame;
            next.start_beat = boundary;
        }
    }
    Ok(())
}

pub(crate) fn finish_count_in(engine: &mut Engine) -> Result<(), NotaResult> {
    let Some(mut next) = engine.recording.take.as_ref().and_then(|take| {
        take.slots
            .iter()
            .find(|slot| slot.awaiting_count_in)
            .copied()
    }) else {
        return Ok(());
    };
    next.awaiting_count_in = false;
    next.start_frame = engine.frame();
    next.start_beat = engine.position();
    activate(engine, &mut next, true, false)?;
    if let Some(mut take) = engine.recording.take.take() {
        if let Some(target) = take.slots.iter_mut().find(|slot| slot.track == next.track) {
            *target = next;
            if let Some(lane) = take.midi.iter_mut().find(|lane| lane.track == next.track) {
                super::controller::seed_held_pedals(engine, lane, take.pass, next.start_beat);
            }
        }
        engine.recording.take = Some(take);
    }
    Ok(())
}

pub(crate) fn cancel_count_in(engine: &mut Engine) {
    if engine
        .recording
        .take
        .as_ref()
        .is_some_and(|take| take.slots.iter().any(|slot| slot.awaiting_count_in))
    {
        engine.recording.take = None;
        crate::transport::cancel_count_in(engine);
    }
}

fn slot_plan(engine: &Engine, track: i32, scene: i32, audio: bool) -> Result<SlotTake, NotaResult> {
    let project = engine.document().manifest();
    let slot = session::slot(engine, track, scene);
    let fresh = slot.is_none_or(|slot| slot["audio"].is_null() && slot["notes"].is_null());
    let configured = project["session"]["recordLength"].as_f64().unwrap_or(0.0);
    let global_quant = project["session"]["launchQuant"].as_f64().unwrap_or(4.0);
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
            fixed_take_beats(
                project,
                settings["bars"].as_f64().unwrap_or(0.0),
                settings["beats"].as_f64().unwrap_or(0.0),
            )
        }
        _ => configured,
    };
    if !limit.is_finite() || limit < 0.0 {
        return Err(NotaResult::InvalidArg);
    }
    let quantum = if global_quant >= 1.0 {
        global_quant
    } else {
        4.0 // EngineSessionSlots.cpp roundedTakeBeats
    };
    let (start_frame, start_beat) = (engine.frame(), engine.position());
    Ok(SlotTake {
        track,
        scene,
        start_frame,
        start_beat,
        limit,
        quantum,
        fresh,
        own_length: mode == 2,
        midi: !audio,
        cancelled: false,
        awaiting_count_in: false,
        skipped_audio_frames: 0,
    })
}

#[derive(Clone, Copy)]
pub(super) struct LandingWait {
    track: i32,
    source: i32,
    destination: i32,
    quantum: Option<f64>,
}

pub(crate) fn clear_waiting_landing(engine: &mut Engine) {
    engine.recording.landing_wait = None;
}

pub(crate) fn clear_landing(engine: &mut Engine) {
    engine.recording.landed_slots.clear();
    engine.recording.landing_wait = None;
}

pub(crate) fn has_waiting_landing(engine: &Engine) -> bool {
    engine.recording.landing_wait.is_some_and(|wait| {
        engine
            .cached_renderer()
            .is_some_and(|renderer| renderer.pending_scene() == Some(wait.destination as usize))
    })
}

pub(crate) fn remap_scenes(
    engine: &mut Engine,
    map: impl Fn(i32) -> Option<i32>,
    was_waiting: bool,
) -> Result<(), NotaResult> {
    let old_wait = engine.recording.landing_wait.take();
    if let Some(take) = &mut engine.recording.take
        && !take.slots.is_empty()
    {
        take.slots.retain_mut(|slot| {
            let Some(scene) = map(slot.scene) else {
                return false;
            };
            slot.scene = scene;
            true
        });
        take.audio
            .retain(|lane| take.slots.iter().any(|slot| slot.track == lane.track));
        take.midi
            .retain(|lane| take.slots.iter().any(|slot| slot.track == lane.track));
        if take.slots.is_empty() {
            engine.recording.take = None;
        }
    }
    engine.recording.landed_slots.retain_mut(|(_, scene)| {
        let Some(mapped) = map(*scene) else {
            return false;
        };
        *scene = mapped;
        true
    });
    if was_waiting
        && let Some(wait) = old_wait
        && let (Some(source), Some(destination)) = (map(wait.source), map(wait.destination))
    {
        engine
            .session_renderer()?
            .queue_landing_scene(destination as usize, wait.quantum)
            .map_err(|_| NotaResult::InvalidArg)?;
        engine.recording.landing_wait = Some(LandingWait {
            source,
            destination,
            ..wait
        });
    }
    Ok(())
}

fn service_landing(engine: &mut Engine) -> Result<(), NotaResult> {
    if !engine.playing() {
        clear_landing(engine);
        return Ok(());
    }
    if let Some(wait) = engine.recording.landing_wait {
        let pending = engine.session_renderer()?.pending_scene();
        if pending != Some(wait.destination as usize) {
            engine.recording.landing_wait = None;
        } else if session::slot(engine, wait.track, wait.source).is_none() {
            engine.session_renderer()?.cancel_scene();
            engine.recording.landing_wait = None;
        }
    }
    let landed = std::mem::take(&mut engine.recording.landed_slots);
    if engine.document().manifest()["session"]["follow"].as_bool() == Some(false) {
        return Ok(());
    }
    for (track, scene) in landed {
        let Some(slot) = session::slot(engine, track, scene) else {
            continue;
        };
        if slot["audio"].is_null() && slot["notes"].as_array().is_none_or(Vec::is_empty) {
            continue;
        }
        let Ok(index) = session::locate(engine, track, scene) else {
            continue;
        };
        let project = engine.document().manifest();
        let Some(rule) = project["tracks"][index]["sessionLandingRules"]
            .as_array()
            .and_then(|rules| {
                rules
                    .iter()
                    .find(|rule| rule["scene"].as_i64() == Some(i64::from(scene)))
            })
        else {
            continue;
        };
        let scenes = session::scene_count(project);
        let target = match rule["action"].as_i64() {
            Some(1) => (scene + 1).rem_euclid(scenes),
            Some(2) => rule["targetScene"]
                .as_i64()
                .and_then(|scene| i32::try_from(scene).ok())
                .unwrap_or(-1),
            _ => continue,
        };
        if !(0..scenes).contains(&target) {
            continue;
        }
        let quantum = rule["quantBeats"]
            .as_f64()
            .filter(|quantum| *quantum >= 0.0);
        engine
            .session_renderer()?
            .queue_landing_scene(target as usize, quantum)
            .map_err(|_| NotaResult::InvalidArg)?;
        engine.recording.landing_wait = Some(LandingWait {
            track,
            source: scene,
            destination: target,
            quantum,
        });
    }
    Ok(())
}

pub(crate) fn poll(engine: &mut Engine) -> Result<(), NotaResult> {
    service_landing(engine)?;
    let Some(take) = &engine.recording.take else {
        return Ok(());
    };
    let due: Vec<_> = take
        .slots
        .iter()
        .copied()
        .filter_map(|target| {
            (!target.cancelled
                && !target.awaiting_count_in
                && target.limit > 0.0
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
    if engine.recording.take.as_ref().is_some_and(|take| {
        take.slots.iter().any(|slot| {
            slot.awaiting_count_in && only_track.is_none_or(|track| slot.track == track)
        })
    }) {
        cancel_count_in(engine);
        return Ok(());
    }
    drain_queued(engine)?;
    let Some(mut take) = engine.recording.take.take() else {
        return Ok(());
    };
    if take.slots.is_empty() {
        engine.recording.take = Some(take);
        return Ok(());
    }
    let targets: Vec<_> = take
        .slots
        .iter()
        .copied()
        .filter(|slot| only_track.is_none_or(|track| slot.track == track))
        .collect();
    let mut landed = Vec::new();
    // One Stop ends one edit. A lane stopped earlier keeps its own history.
    let grouped = targets.len() > 1;
    if grouped {
        engine.history.begin_group();
    }
    let result: Result<(), NotaResult> = targets.into_iter().try_for_each(|slot| {
        cancel_pending(engine, slot);
        if land(engine, &mut take, slot)? {
            landed.push(slot);
        }
        take.slots.retain(|target| target.track != slot.track);
        take.audio.retain(|lane| lane.track != slot.track);
        take.midi.retain(|lane| lane.track != slot.track);
        Ok(())
    });
    if grouped {
        engine.history.end_group();
    }
    if !take.slots.is_empty() {
        engine.recording.take = Some(take);
    }
    result?;
    if relaunch {
        for slot in landed {
            let index = session::locate(engine, slot.track, slot.scene)?;
            engine
                .session_renderer()?
                .queue_slot_immediate(index, slot.scene as usize)
                .map_err(|_| NotaResult::InvalidArg)?;
            if slot.fresh {
                engine.recording.landed_slots.push((slot.track, slot.scene));
            }
        }
    }
    Ok(())
}

fn land(engine: &mut Engine, take: &mut Take, slot: SlotTake) -> Result<bool, NotaResult> {
    if slot.cancelled || slot.awaiting_count_in || (slot.midi && engine.frame() <= slot.start_frame)
    {
        return Ok(false);
    }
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
        let captured = audio
            .captured
            .get(slot.skipped_audio_frames..)
            .unwrap_or_default();
        let count = if slot.limit > 0.0 {
            captured.len().min(maximum)
        } else {
            captured.len()
        };
        if count == 0 {
            return Ok(false);
        }
        let sample = Audio {
            sample_rate: take.rate,
            frames: captured[..count].to_vec(),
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
    // The slot is rounded after the take. What was played keeps the beats of the running slot.
    let turn = if slot.fresh {
        slot.growing_length()
    } else {
        length
    };
    let notes = midi_notes(midi, slot, turn, live_length, |held, note| {
        held.clone()
            .finish(&mut engine.note_expressions)
            .attach(note);
    });
    if !slot.fresh && notes.is_empty() && midi.controllers.is_empty() {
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
        let passes = (live_length / turn).floor() as usize;
        super::controller::fold(
            entry,
            midi.controllers.iter().copied().map(|mut control| {
                let elapsed = (control.beat - slot.start_beat).max(0.0);
                control.pass = (elapsed / turn).floor() as usize;
                control.beat = elapsed.rem_euclid(turn);
                control
            }),
            |pass| {
                if pass < passes {
                    turn
                } else {
                    live_length.rem_euclid(turn)
                }
            },
        )?;
        Ok(())
    })?;
    Ok(true)
}

pub(crate) fn live_notes(engine: &Engine, track: i32, scene: i32) -> Vec<Value> {
    let Some(slot) = slot_recording(engine, track).filter(|slot| {
        slot.midi
            && slot.scene == scene
            && !slot.cancelled
            && !slot.awaiting_count_in
            && engine.frame() > slot.start_frame
    }) else {
        return Vec::new();
    };
    let Some(midi) = engine
        .recording
        .take
        .as_ref()
        .and_then(|take| take.midi.iter().find(|lane| lane.track == track))
    else {
        return Vec::new();
    };
    let length = session::slot(engine, track, scene)
        .and_then(|slot| slot["lengthBeats"].as_f64())
        .or_else(|| provisional_length(engine, track, scene));
    length.map_or_else(Vec::new, |length| {
        midi_notes(midi, slot, length, elapsed(engine, slot), |_, _| {})
    })
}

fn midi_notes(
    midi: &MidiLane,
    slot: SlotTake,
    turn: f64,
    live_length: f64,
    mut attach_held: impl FnMut(&super::expression::Captured, &mut Value),
) -> Vec<Value> {
    let last = slot.start_beat + live_length;
    let note_value =
        |note: super::NotaRecordHeldNote, end: f64| {
            let start = (note.start_beat - slot.start_beat)
                .max(0.0)
                .rem_euclid(turn);
            let mut duration = end - note.start_beat;
            if slot.fresh {
                duration = duration.min(turn - start);
            } else if duration >= turn {
                // RenderMidiAndSynth.cpp:961 measures over a clip on the clip's own clock, and
                // RecordingMidiFold.cpp:228 gives a note of no length a tenth of a beat.
                duration = duration.rem_euclid(turn);
                if duration <= 0.0 {
                    duration = 0.1;
                }
            }
            (duration > 0.0).then(|| json!({
            "pitch": note.pitch, "start": start, "length": duration, "velocity": note.velocity
        }))
        };
    midi.notes
        .iter()
        .filter_map(|note| {
            let mut value = note_value(note.on, note.end)?;
            note.expression.attach(&mut value);
            Some(value)
        })
        .chain(midi.held.iter().filter_map(|held| {
            let mut value = note_value(held.on, last)?;
            attach_held(&held.expression, &mut value);
            Some(value)
        }))
        .collect()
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
    engine.set_mode(true, Some(44_100.0))?;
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
    engine.render_arrangement(&mut output, None, false, None)?;
    let power = output.iter().map(|frame| frame[0] * frame[0]).sum::<f32>() / output.len() as f32;
    Ok(materialized && power.sqrt() > 0.01)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn instrument(engine: &mut Engine) -> i32 {
        engine
            .add_track_row(json!({"type":1,"armed":true,"instrument":{"kind":0}}))
            .unwrap()
    }

    #[test]
    fn a_started_midi_take_without_notes_lands_and_undoes_once() {
        let mut engine = Engine::new();
        engine.set_mode(true, Some(48_000.0)).unwrap();
        let track = instrument(&mut engine);
        engine
            .edit_manifest(|project| {
                project["session"]["recordLength"] = json!(4.0);
                project["session"]["launchQuant"] = json!(0.0);
                Ok(())
            })
            .unwrap();
        assert!(start(&mut engine, track, 0).unwrap());
        assert_eq!(provisional_length(&engine, track, 0), Some(4.0));
        assert!(session::slot(&engine, track, 0).is_none());
        engine
            .render_arrangement(&mut [[0.0; 2]; 128], None, false, None)
            .unwrap();
        stop(&mut engine, None, true).unwrap();
        let clip = session::slot(&engine, track, 0).unwrap();
        assert_eq!(clip["lengthBeats"], 4.0);
        assert_eq!(clip["notes"], json!([]));
        engine.undo().unwrap();
        assert!(session::slot(&engine, track, 0).is_none());
    }

    // EngineSessionSlots.cpp 537-542 counts bars with the base numerator, and 144-148
    // rounds an unquantized take to 4 beats.
    #[test]
    fn a_fixed_take_length_ignores_the_meter_marker_at_the_playhead() {
        let mut engine = Engine::new();
        engine.set_mode(true, Some(48_000.0)).unwrap();
        let track = instrument(&mut engine);
        engine
            .edit_manifest(|project| {
                project["transport"]["timeSigNumerator"] = json!(5);
                project["transport"]["meterMarkers"] = json!([
                    {"bar":0,"numerator":3,"denominator":4},
                    {"bar":2,"numerator":7,"denominator":8}
                ]);
                project["session"]["launchQuant"] = json!(0.0);
                project["tracks"][0]["sessionTakeLengths"] =
                    json!([{"scene":0,"mode":2,"bars":2,"beats":1}]);
                Ok(())
            })
            .unwrap();
        for beat in [0.0, 8.0] {
            engine.seek(beat).unwrap();
            let plan = slot_plan(&engine, track, 0, false).unwrap();
            assert_eq!((plan.limit, plan.quantum), (11.0, 4.0), "at beat {beat}");
            assert_eq!(
                session::take_beats(&engine, track, 0),
                11.0,
                "at beat {beat}"
            );
        }
    }

    #[test]
    fn stopping_a_waiting_take_keeps_the_outgoing_slot_playing() {
        let mut engine = Engine::new();
        engine.set_mode(true, Some(48_000.0)).unwrap();
        let track = instrument(&mut engine);
        let index = engine.track_index(track).unwrap();
        engine
            .edit_manifest(|project| {
                project["session"]["launchQuant"] = json!(1.0);
                project["tracks"][index]["sessionSlots"] =
                    json!([{"scene": 1, "lengthBeats": 4, "loop": true, "notes": []}]);
                Ok(())
            })
            .unwrap();
        engine.set_playing(true);
        engine
            .session_renderer()
            .unwrap()
            .queue_slot_immediate(index, 1)
            .unwrap();
        let mut block = [[0.0; 2]; 128];
        engine
            .render_arrangement(&mut block, None, false, None)
            .unwrap();
        let mut render_through = |engine: &mut Engine, boundary| {
            let blocks = (boundary - engine.frame()) / block.len() as u64 + 1;
            for _ in 0..blocks {
                engine
                    .render_arrangement(&mut block, None, false, None)
                    .unwrap();
            }
            assert!(engine.frame() > boundary);
        };
        assert_eq!(
            engine.cached_session_renderer().unwrap().active_slot(index),
            Some(1)
        );

        assert!(start(&mut engine, track, 0).unwrap());
        let boundary = slot_recording(&engine, track).unwrap().start_frame;
        assert!(engine.frame() < boundary);
        stop(&mut engine, None, true).unwrap();
        render_through(&mut engine, boundary);
        assert!(slot_recording(&engine, track).is_none());
        assert!(session::slot(&engine, track, 0).is_none());
        assert_eq!(
            engine.cached_session_renderer().unwrap().active_slot(index),
            Some(1)
        );

        assert!(start(&mut engine, track, 0).unwrap());
        let boundary = slot_recording(&engine, track).unwrap().start_frame;
        render_through(&mut engine, boundary);
        assert_eq!(
            engine.cached_session_renderer().unwrap().active_slot(index),
            None
        );
        assert_eq!(playing_scene(&engine, track), Some(0));
    }

    #[test]
    fn f0152_audio_retry_trims_both_lanes_at_the_same_quantum_and_undo_keeps_the_media() {
        use crate::recording::queue_input;
        use std::path::Path;
        let mut engine = Engine::new();
        engine.set_mode(true, Some(48_000.0)).unwrap();
        engine.track_io.test_input_channels = 2;
        let tracks = [engine.add_track().unwrap(), engine.add_track().unwrap()];
        engine
            .edit_manifest(|project| {
                project["session"]["launchQuant"] = json!(1.0);
                for (i, track) in project["tracks"]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .enumerate()
                {
                    track["inputFirst"] = json!(i + 1);
                    track["inputWidth"] = json!(1);
                }
                Ok(())
            })
            .unwrap();
        for &track in &tracks {
            assert!(start(&mut engine, track, 0).unwrap());
        }
        let mut block = [[0.0; 2]; 128];
        engine
            .render_arrangement(&mut block, None, false, None)
            .unwrap();
        queue_input(&mut engine, &[0.75; 256], 2).unwrap();
        drain_queued(&mut engine).unwrap();
        let old = engine.recording.take.take().unwrap();
        assert!(retry(&mut engine, &old).unwrap());
        let boundary = engine.session_renderer().unwrap().arrangement_frame_at(1.0);
        let skip = (boundary - engine.frame()) as usize;
        let mut input = vec![0.875; skip * 2];
        input.extend([0.25, -0.5].repeat(512));
        queue_input(&mut engine, &input, 2).unwrap();
        for _ in 0..(skip + 512).div_ceil(block.len()) {
            engine
                .render_arrangement(&mut block, None, false, None)
                .unwrap();
        }
        stop(&mut engine, None, false).unwrap();
        let verify = |engine: &Engine| {
            for (&track, value) in tracks.iter().zip([0.25, -0.5]) {
                let slot = session::slot(engine, track, 0).unwrap();
                let sample = engine
                    .sample_by_path(Path::new(slot["audio"]["sample"].as_str().unwrap()))
                    .unwrap();
                assert_eq!(sample.frame_count(), 512);
                assert!(
                    sample
                        .pcm(0..512)
                        .unwrap()
                        .iter()
                        .all(|&pair| pair == [value; 2])
                );
            }
        };
        verify(&engine);
        engine.undo().unwrap();
        assert!(
            tracks
                .iter()
                .all(|&track| session::slot(&engine, track, 0).is_none())
        );
        engine.redo().unwrap();
        verify(&engine);
    }

    #[test]
    fn f0152_retry_keeps_landed_slots_and_restarts_all_remaining_midi_at_the_boundary() {
        use crate::recording::{controller::record_control, record_expression, record_midi};
        use ndms_midi::{ExpressionDimension, MidiEventKind};
        let mut engine = Engine::new();
        engine.set_mode(true, Some(48_000.0)).unwrap();
        let tracks = [
            instrument(&mut engine),
            instrument(&mut engine),
            instrument(&mut engine),
        ];
        engine
            .edit_manifest(|project| {
                project["sceneCount"] = json!(3);
                project["session"]["launchQuant"] = json!(1.0);
                Ok(())
            })
            .unwrap();
        let block = |engine: &mut Engine| {
            engine
                .render_arrangement(&mut [[0.0; 2]; 128], None, false, None)
                .unwrap();
        };
        let capture = |engine: &mut Engine, tracks: &[i32], pitch: u8, value: u8| {
            for &track in tracks {
                record_midi(engine, track, pitch, 0.75, true, -1);
                record_control(
                    engine,
                    track,
                    0,
                    MidiEventKind::ControlChange {
                        controller: 11,
                        value,
                    },
                )
                .unwrap();
            }
            block(engine);
            for &track in tracks {
                record_expression(engine, track, -1, pitch, ExpressionDimension::Pressure, 0.5)
                    .unwrap();
            }
            block(engine);
            for &track in tracks {
                record_midi(engine, track, pitch, 0., false, -1);
            }
        };
        for (scene, &track) in tracks.iter().enumerate() {
            assert!(start(&mut engine, track, scene as i32).unwrap());
        }
        block(&mut engine);
        capture(&mut engine, &tracks, 54, 32);
        stop(&mut engine, Some(tracks[0]), false).unwrap();
        let saved = session::slot(&engine, tracks[0], 0).unwrap().clone();
        assert_eq!(saved["notes"][0]["pitch"], 54);
        let old = engine.recording.take.take().unwrap();
        assert!(retry(&mut engine, &old).unwrap());
        let boundary = engine.session_renderer().unwrap().arrangement_frame_at(1.0);
        assert!(slot_recording(&engine, tracks[0]).is_none());
        for &track in &tracks[1..] {
            assert_eq!(
                slot_recording(&engine, track).unwrap().start_frame,
                boundary
            );
        }
        capture(&mut engine, &tracks[1..], 60, 64);
        let blocks = (boundary - engine.frame()) / 128 + 1;
        for _ in 0..blocks {
            block(&mut engine);
        }
        capture(&mut engine, &tracks[1..], 72, 127);
        stop(&mut engine, None, false).unwrap();
        for scene in [1, 2] {
            let slot = session::slot(&engine, tracks[scene], scene as i32).unwrap();
            let notes = slot["notes"].as_array().unwrap();
            assert_eq!(notes.len(), 1, "{notes:?}");
            assert_eq!(notes[0]["pitch"], 72);
            assert_eq!(notes[0]["mpe"]["pressure"][1], 0.5);
            assert_eq!(slot["controllers"][0]["values"], json!([1.0]));
        }
        assert_eq!(session::slot(&engine, tracks[0], 0), Some(&saved));
        let landed = engine.document().manifest().clone();
        engine.undo().unwrap();
        assert_eq!(session::slot(&engine, tracks[0], 0), Some(&saved));
        assert!(session::slot(&engine, tracks[1], 1).is_none());
        assert!(session::slot(&engine, tracks[2], 2).is_none());
        engine.redo().unwrap();
        assert_eq!(engine.document().manifest(), &landed);
    }

    /// RecordingMidiFold.cpp:226-228 writes a note as long as it was played, and
    /// EngineRecordingMidi.cpp:245-265 then rounds only the slot. Measured with the pinned engine.
    #[test]
    fn a_note_held_past_the_rounded_slot_keeps_its_played_length() {
        use crate::recording::{controller::record_control, record_midi};
        use ndms_midi::MidiEventKind;
        const BLOCK: usize = 64;
        let mut engine = Engine::new();
        engine.set_mode(true, Some(48_000.0)).unwrap();
        let track = instrument(&mut engine);
        engine
            .edit_manifest(|project| {
                project["sceneCount"] = json!(2);
                project["session"]["launchQuant"] = json!(1.0);
                Ok(())
            })
            .unwrap();
        let roll = |engine: &mut Engine, beat: f64| {
            while (engine.frame() as f64) < beat * 24_000.0 {
                engine
                    .render_arrangement(&mut [[0.0; 2]; BLOCK], None, false, None)
                    .unwrap();
            }
        };
        let key = |engine: &mut Engine, pitch, on| {
            record_midi(engine, track, pitch, if on { 0.75 } else { 0.0 }, on, -1);
        };
        let control = |engine: &mut Engine, value| {
            let kind = MidiEventKind::ControlChange {
                controller: 11,
                value,
            };
            record_control(engine, track, 0, kind).unwrap();
        };
        let near = |value: &Value, want: f64| {
            let got = value.as_f64().unwrap();
            assert!((got - want).abs() < 0.006, "{got} is not {want}");
        };
        let before = engine.document().manifest().clone();
        assert!(start(&mut engine, track, 0).unwrap());
        let from = slot_recording(&engine, track).unwrap().start_beat;
        for (beat, pitch, on, value) in [
            (0.2, 61, true, 20),
            (1.2, 62, true, 90),
            (1.35, 61, false, 40),
            (1.4, 62, false, 110),
        ] {
            roll(&mut engine, from + beat);
            key(&mut engine, pitch, on);
            control(&mut engine, value);
        }
        roll(&mut engine, from + 1.45);
        stop(&mut engine, None, false).unwrap();
        let slot = session::slot(&engine, track, 0).unwrap().clone();
        assert_eq!(slot["lengthBeats"], 1.0);
        let notes = slot["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 2);
        for (note, [start, length]) in notes.iter().zip([[0.2, 1.15], [1.2, 0.2]]) {
            near(&note["start"], start);
            near(&note["length"], length);
        }
        let beats = slot["controllers"][0]["beats"].as_array().unwrap();
        assert_eq!(beats.len(), 4, "{beats:?}");
        for (beat, want) in beats.iter().zip([0.2, 1.2, 1.35, 1.4]) {
            near(beat, want);
        }

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("long.nota");
        ndms_storage::save_as(engine.document(), &path).unwrap();
        let saved = ndms_project::ProjectDocument::open(&path).unwrap();
        let index = engine.track_index(track).unwrap();
        assert_eq!(saved.manifest()["tracks"][index]["sessionSlots"][0], slot);
        engine.undo().unwrap();
        assert_eq!(engine.document().manifest(), &before);
        engine.redo().unwrap();
        assert_eq!(session::slot(&engine, track, 0), Some(&slot));

        // Over a clip the clock wraps (RenderMidiAndSynth.cpp:961), so a note keeps what is
        // left of its length after whole turns of the clip.
        assert!(start(&mut engine, track, 0).unwrap());
        let from = slot_recording(&engine, track).unwrap().start_beat;
        for (beat, pitch, on) in [
            (0.7, 64, true),
            (1.2, 64, false),
            (1.6, 65, true),
            (2.8, 65, false),
        ] {
            roll(&mut engine, from + beat);
            key(&mut engine, pitch, on);
        }
        stop(&mut engine, None, false).unwrap();
        let notes = &session::slot(&engine, track, 0).unwrap()["notes"];
        assert_eq!(notes.as_array().unwrap().len(), 4);
        for (note, [start, length]) in [(2, [0.7, 0.5]), (3, [0.6, 0.2])] {
            near(&notes[note]["start"], start);
            near(&notes[note]["length"], length);
        }
    }

    #[test]
    fn deleting_a_scene_discards_only_its_recording_lane() {
        let mut engine = Engine::new();
        engine.set_mode(true, Some(48_000.0)).unwrap();
        let first = instrument(&mut engine);
        let other = instrument(&mut engine);
        engine
            .edit_manifest(|project| {
                project["sceneCount"] = json!(3);
                Ok(())
            })
            .unwrap();
        assert!(start(&mut engine, first, 0).unwrap());
        assert!(start(&mut engine, other, 1).unwrap());
        remap_scenes(
            &mut engine,
            |scene| (scene != 0).then_some(scene - 1),
            false,
        )
        .unwrap();
        assert!(slot_recording(&engine, first).is_none());
        assert_eq!(slot_recording(&engine, other).unwrap().scene, 0);
    }
}
