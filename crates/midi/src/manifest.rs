// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// ProjectModel.cs and nota-articulation-map-file.md at Nota ea4778c2.

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use ndms_transport::TempoMap;
use serde_json::Value;

use crate::clip::{
    self, Action, ActionKind, Articulation, Clip, Controller, DiscreteEvent, LoopRegion, Note,
    Point,
};
use crate::player::{SessionMeter, SlotMode, SlotRules};
use crate::{
    AudioSlot, BendRoute, Destination, MAX_EVENTS, MidiError, MidiEventKind, MidiTimeline, Scene,
    Slot, SlotContent, Track, TrackKind,
};

static NEXT_TIMELINE: AtomicU64 = AtomicU64::new(1);

const MAX_BEAT: f64 = 100_000_000.0;

pub(crate) fn parse(
    value: &Value,
    tempo: &TempoMap,
    sample_rate: f64,
) -> Result<MidiTimeline, MidiError> {
    if !(0.5..=f64::from(u32::MAX)).contains(&sample_rate) {
        return Err(MidiError::Field("sample rate"));
    }
    let scene_count = integer(value, "sceneCount", 8, 65_536)? as usize;
    let mut scenes = vec![Scene::default(); scene_count];
    let session = &value["session"];
    let quant = number(session, "launchQuant", 4.0, 0.0, MAX_BEAT)?;
    let follow = boolean(session, "follow", true)?;
    for scene in array(session, "scenes")? {
        let index = integer(scene, "index", 0, u16::MAX.into())? as usize;
        let bpm = number(scene, "tempo", 0.0, 0.0, 999.0)?;
        let follow = boolean(scene, "follow", false)?;
        let beats = number(scene, "followBeats", 32.0, 0.0, MAX_BEAT)?;
        let numerator = integer(scene, "sigNum", 0, 32)? as u8;
        let denominator = integer(scene, "sigDen", 0, 32)? as u8;
        *scenes.get_mut(index).ok_or(MidiError::Scene(index))? = Scene {
            bpm: (bpm > 0.0).then_some(bpm.max(20.0)),
            has_audio: false,
            meter: (numerator > 0 && denominator > 0).then_some(SessionMeter {
                numerator,
                denominator,
            }),
            follow: (follow && beats > 0.0).then_some(beats),
        };
    }

    let roles = array(value, "midiOutputRoles")?;
    if roles.len() > usize::from(u16::MAX) {
        return Err(MidiError::Field("midiOutputRoles"));
    }
    let mut bend_routes = vec![None];
    let mut tracks = Vec::new();
    for (index, track) in array(value, "tracks")?.iter().enumerate() {
        let external = &track["instrument"]["externalMidi"];
        let role = external["roleId"].as_str().and_then(|id| {
            roles.iter().position(|role| {
                role["id"]
                    .as_str()
                    .is_some_and(|key| key.eq_ignore_ascii_case(id))
            })
        });
        let channel = if external.is_null() {
            None
        } else {
            (integer(external, "channel", 1, 16)? as u8).checked_sub(1)
        };
        let destination = Destination {
            track: index,
            role: role.map_or(0, |i| (i + 1) as u16),
            channel,
        };
        let shift = number(track, "midiOffsetMs", 0.0, -2_000.0, 2_000.0)?;
        let art_map = read_articulations(&track["articulationMap"])?;
        let controllers = read_track_controllers(track)?;
        let suppressed = array(track, "automation")?;
        let suppressed = suppressed.iter().filter(|lane| {
            lane["target"].as_u64() == Some(7) && lane["suppressRead"].as_bool() == Some(true)
        });
        let mut arrangements = Vec::new();
        for midi in array(track, "midiClips")? {
            arrangements.push(read_clip(midi, shift, &art_map, false, &mut bend_routes)?);
        }
        let kind = match track["type"].as_u64().unwrap_or(0) {
            0 => TrackKind::Audio,
            1 => TrackKind::Midi,
            _ => TrackKind::Other,
        };
        let mut slots = Vec::new();
        for (manifest_slot_index, slot) in array(track, "sessionSlots")?.iter().enumerate() {
            let scene = integer(slot, "scene", 0, u16::MAX.into())? as usize;
            let row = scenes.get_mut(scene).ok_or(MidiError::Scene(scene))?;
            let content = if !slot["audio"].is_null() {
                row.has_audio = true;
                if kind != TrackKind::Audio {
                    return Err(MidiError::Field("sessionSlots.audio"));
                }
                let length = number(slot, "lengthBeats", 4.0, 0.0, MAX_BEAT)?;
                SlotContent::Audio(AudioSlot {
                    track: index,
                    scene,
                    manifest_slot_index,
                    length_beats: if length > 0.0 { length } else { 4.0 },
                    looped: boolean(slot, "loop", true)?,
                })
            } else if kind == TrackKind::Midi {
                SlotContent::Midi(read_clip(slot, shift, &art_map, true, &mut bend_routes)?)
            } else {
                continue;
            };
            slots.push(Slot {
                scene,
                voices: match &content {
                    SlotContent::Midi(clip) => crate::Voices::new(destination, [clip]),
                    SlotContent::Audio(_) => crate::Voices::default(),
                },
                content,
                rules: SlotRules {
                    quant: number(slot, "quant", -1.0, -1.0, MAX_BEAT)?,
                    launch_mode: match integer(slot, "launchMode", 0, 3)? {
                        0 => SlotMode::Trigger,
                        1 => SlotMode::Gate,
                        2 => SlotMode::Toggle,
                        _ => SlotMode::Repeat,
                    },
                    legato: boolean(slot, "legato", false)?,
                    velocity_amount: number(slot, "velocityAmount", 0.0, 0.0, 1.0)? as f32,
                    follow_a: integer(slot, "followA", 0, 9)? as u8,
                    follow_b: integer(slot, "followB", 0, 9)? as u8,
                    weight_a: integer(slot, "chanceA", 100, 100)? as u32,
                    weight_b: integer(slot, "chanceB", 0, 100)? as u32,
                    follow_beats: number(slot, "followBeats", 0.0, 0.0, MAX_BEAT)?,
                    jump: integer(slot, "jumpScene", 0, u16::MAX.into())? as usize,
                    bypass: boolean(slot, "followBypass", false)?,
                },
            });
        }
        slots.sort_unstable_by_key(|slot| slot.scene);
        if slots.windows(2).any(|pair| pair[0].scene == pair[1].scene) {
            return Err(MidiError::Field("sessionSlots.scene"));
        }
        let no_stop = array(track, "sessionNoStop")?
            .iter()
            .map(|scene| {
                scene
                    .as_u64()
                    .and_then(|index| usize::try_from(index).ok())
                    .filter(|index| *index < scene_count)
                    .ok_or(MidiError::Field("sessionNoStop"))
            })
            .collect::<Result<_, _>>()?;
        for clip in arrangements
            .iter_mut()
            .chain(slots.iter_mut().filter_map(|slot| match &mut slot.content {
                SlotContent::Midi(clip) => Some(clip),
                SlotContent::Audio(_) => None,
            }))
        {
            clip.controllers.retain(|clip_controller| {
                !controllers
                    .iter()
                    .any(|lane| lane.number == clip_controller.number)
                    && !suppressed.clone().any(|lane| {
                        lane["paramIndex"].as_u64() == Some(u64::from(clip_controller.number))
                    })
            });
        }
        let channels = arrangements
            .iter()
            .chain(slots.iter().filter_map(Slot::midi))
            .fold(0, |mask, clip| mask | clip.channels())
            | controllers
                .iter()
                .fold(0, |mask, lane| mask | (1 << lane.channel));
        let channels = if channels != 0 {
            destination.channel.map_or(channels, |channel| 1 << channel)
        } else {
            0
        };
        // Nota's indexed scan resets controllers before expanding loop notes.
        // Its linear scan skips the entire controller pass for arrangement loops.
        let mut loop_resets = Vec::new();
        if arrangements.len() > 16
            || track["audioClips"]
                .as_array()
                .is_some_and(|clips| clips.len() > 16)
        {
            for clip in &arrangements {
                if clip.active && clip.length > 0.0 && clip.loop_region.is_some() {
                    loop_resets.extend(clip.end_resets(destination));
                }
            }
            loop_resets.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        tracks.push(Track {
            destination,
            kind,
            arrangement_voices: crate::Voices::new(destination, &arrangements),
            arrangements,
            loop_resets,
            slots,
            no_stop,
            channels,
            controllers,
        });
    }
    // The Tempo lane leads over a scene's tempo.
    let fixed_tempo = tempo.has_tempo_lane();
    let seed = integer(value, "midiSeed", 0x9e3779b9, u64::MAX)?;
    Ok(MidiTimeline {
        identity: NEXT_TIMELINE.fetch_add(1, Ordering::Relaxed),
        tempo: tempo.clone(),
        sample_rate,
        tracks,
        arrangement: Vec::new(),
        articulation_chase: Default::default(),
        has_articulations: false,
        arrangement_tracks: Vec::new(),
        arrangement_notes: vec![None; bend_routes.len()],
        moving: Vec::new(),
        session_lengths: vec![0.0; bend_routes.len()],
        bend_routes,
        edit: Default::default(),
        duration: 0,
        scenes,
        quant,
        follow,
        seed,
        fixed_tempo,
    })
}

#[derive(Default)]
struct ArtMap {
    entries: Vec<Arc<Articulation>>,
    default: u16,
}

impl ArtMap {
    fn for_note(&self, id: u16) -> Option<Arc<Articulation>> {
        self.entries
            .iter()
            .find(|entry| entry.index == id)
            .or_else(|| {
                self.entries
                    .iter()
                    .find(|entry| entry.index == self.default)
            })
            .cloned()
    }
}

fn read_articulations(map: &Value) -> Result<ArtMap, MidiError> {
    if map.is_null() {
        return Ok(ArtMap::default());
    }
    if map["format"].as_str() != Some("nota-articulation-map")
        || integer(map, "version", 1, 1)? != 1
    {
        return Err(MidiError::Field("articulationMap"));
    }
    let default = integer(map, "defaultArticulationId", 0, u16::MAX.into())? as u16;
    let mut entries = Vec::new();
    for entry in array(map, "articulations")? {
        if !boolean(entry, "enabled", true)? {
            continue;
        }
        let index = integer(entry, "id", 0, u16::MAX.into())? as u16;
        if index == 0
            || entries
                .iter()
                .any(|old: &Arc<Articulation>| old.index == index)
        {
            return Err(MidiError::Field("articulationMap.articulations.id"));
        }
        let trigger = match entry["trigger"].as_str().unwrap_or("latching") {
            "momentary" => true,
            "latching" => false,
            _ => return Err(MidiError::Field("articulationMap.articulations.trigger")),
        };
        let rows = array(entry, "actions")?;
        if rows.len() > 1024 {
            return Err(MidiError::Field("articulationMap.articulations.actions"));
        }
        let mut actions = Vec::new();
        for action in rows {
            let channel = (integer(action, "channel", 0, 16)? as u8).checked_sub(1);
            let mut data1 = integer(action, "data1", 0, 127)? as u8;
            let data2 = integer(action, "data2", 0, 127)? as u8;
            let kind = match action["kind"].as_str() {
                Some("keyswitch") => ActionKind::Keyswitch,
                Some("controlChange") => ActionKind::Control,
                Some("programChange") => ActionKind::Program,
                Some("bankSelectMsb") => {
                    data1 = 0;
                    ActionKind::Control
                }
                Some("bankSelectLsb") => {
                    data1 = 32;
                    ActionKind::Control
                }
                _ => return Err(MidiError::Field("articulationMap.action.kind")),
            };
            actions.push(Action {
                channel,
                kind,
                data1,
                data2,
            });
        }
        entries.push(Arc::new(Articulation {
            index,
            momentary: trigger,
            actions,
            shift: number(entry, "noteOffsetMs", 0.0, -2000.0, 2000.0)?,
            lead: number(entry, "triggerLeadMs", 0.0, 0.0, 2000.0)?,
        }));
    }
    Ok(ArtMap { entries, default })
}

fn read_clip(
    value: &Value,
    shift_ms: f64,
    art_map: &ArtMap,
    slot: bool,
    bend_routes: &mut Vec<Option<BendRoute>>,
) -> Result<Clip, MidiError> {
    let start = number(value, "startBeat", 0.0, 0.0, MAX_BEAT)?;
    let length = number(
        value,
        "lengthBeats",
        if slot { 4.0 } else { 0.0 },
        0.0,
        MAX_BEAT,
    )?;
    let length = if slot && length == 0.0 { 4.0 } else { length };
    let active = boolean(value, "active", true)?;
    let loop_region = if slot {
        boolean(value, "loop", true)?.then_some(LoopRegion {
            begin: 0.0,
            end: length,
            offset: 0.0,
        })
    } else if value["loop"].is_null() {
        None
    } else {
        let loop_data = &value["loop"];
        let begin = number(loop_data, "begin", 0.0, 0.0, MAX_BEAT)?;
        let end = number(loop_data, "end", 0.0, 0.0, MAX_BEAT)?;
        if end - begin < 0.000_001 {
            return Err(MidiError::Field("midiClips.loop"));
        }
        Some(LoopRegion {
            begin,
            end,
            offset: number(loop_data, "offset", 0.0, -MAX_BEAT, MAX_BEAT)?,
        })
    };

    let mut notes = Vec::new();
    let mut max_shift_ms = shift_ms.abs();
    let mut tail = 0.0_f64;
    let mut unrouted_channels = 0_u16;
    for note in array(value, "notes")? {
        let id = bend_routes.len();
        if id > MAX_EVENTS {
            return Err(MidiError::Density);
        }
        bend_routes.push(None);
        if boolean(note, "muted", false)? {
            continue;
        }
        let duration = number(note, "length", 0.0, 0.0, MAX_BEAT)?;
        if duration == 0.0 {
            continue;
        }
        let pitch = integer(note, "pitch", 0, 127)? as u8;
        let probability = number(note, "probability", 1.0, 0.0, 1.0)?;
        let mpe = &note["mpe"];
        let routes = flat_points(mpe, "bendRoute", 0.0, 2_f64.powi(19))?;
        let bend = flat_points(mpe, "bend", -128.0, 128.0)?;
        if !bend.is_empty()
            && let Some(point) = routes.first()
        {
            bend_routes[id] = BendRoute::from_packed(point.value as u32);
        }
        // Only a bend route selects a channel (MidiTypes.h:16). Older imports stored the file's
        // channel beside the note. Nota does not read it.
        let stored = integer(note, "channel", 0, 16)?;
        if stored > 0 && routes.is_empty() {
            unrouted_channels |= 1 << (stored - 1);
        }
        let channel = routes
            .first()
            .and_then(|point| ((point.value as u32 & 31) as u8).checked_sub(1))
            .filter(|channel| *channel < 16)
            .unwrap_or(0);
        let articulation =
            art_map.for_note(integer(note, "articulation", 0, u16::MAX.into())? as u16);
        if let Some(art) = &articulation {
            max_shift_ms = max_shift_ms.max((shift_ms + art.shift).abs() + art.lead + 20.0);
        }
        if slot {
            tail = tail.max(duration);
        }
        notes.push(Note {
            id: id as u32,
            pitch,
            channel,
            length: duration,
            probability,
            articulation,
            start: number(note, "start", 0.0, -MAX_BEAT, MAX_BEAT)?,
            velocity: number(note, "velocity", 1.0, 0.0, 1.0)? as f32,
            release: clip::velocity(number(note, "releaseVelocity", 0.0, 0.0, 1.0)? as f32),
            expressions: [
                bend,
                flat_points(mpe, "pressure", 0.0, 1.0)?,
                flat_points(mpe, "slide", 0.0, 1.0)?,
            ],
        });
    }
    notes.sort_by(|a, b| a.start.total_cmp(&b.start));

    let mut controllers = Vec::new();
    for controller in array(value, "controllers")? {
        let number = integer(controller, "ctl", 64, 129)? as u8;
        let channel = (integer(controller, "channel", 0, 16)? as u8).saturating_sub(1);
        let beats = array(controller, "beats")?;
        let values = array(controller, "values")?;
        let shapes = array(controller, "curves")?;
        if beats.len() != values.len() {
            return Err(MidiError::Field("controllers.values"));
        }
        let mut points = Vec::with_capacity(beats.len());
        for (i, (beat, value)) in beats.iter().zip(values).enumerate() {
            let min = if number == 128 { -1.0 } else { 0.0 };
            points.push(Point {
                beat: scalar(beat, "controllers.beats", -MAX_BEAT, MAX_BEAT)?,
                value: scalar(value, "controllers.values", min, 1.0)? as f32,
                shape: shapes.get(i).map_or(Ok(0.0), |shape| {
                    scalar(shape, "controllers.curves", -1.0, 1.0)
                })? as f32,
            });
        }
        if !points.is_empty() {
            points.sort_by(|a, b| a.beat.total_cmp(&b.beat));
            controllers.push(Controller {
                number,
                channel,
                points,
            });
        }
    }
    let mut events = Vec::new();
    for event in array(value, "events")? {
        // Controls imported with such notes follow them to channel 1.
        let channel = Some((integer(event, "channel", 1, 16)? as u8).saturating_sub(1))
            .filter(|channel| unrouted_channels & (1 << channel) == 0)
            .unwrap_or(0);
        let kind = if !event["program"].is_null() {
            MidiEventKind::ProgramChange {
                program: integer(event, "program", 0, 127)? as u8,
            }
        } else if !event["controller"].is_null() {
            if event["value"].is_null() {
                return Err(MidiError::Field("events.value"));
            }
            MidiEventKind::ControlChange {
                controller: integer(event, "controller", 0, 127)? as u8,
                value: integer(event, "value", 0, 127)? as u8,
            }
        } else if !event["channelPressure"].is_null() {
            MidiEventKind::ChannelPressure {
                value: integer(event, "channelPressure", 0, 127)? as u8,
            }
        } else if !event["pitchBend"].is_null() {
            MidiEventKind::PitchBend {
                value: integer(event, "pitchBend", 8192, 16_383)? as u16,
            }
        } else if !event["pitch"].is_null() && !event["pressure"].is_null() {
            MidiEventKind::PolyPressure {
                pitch: integer(event, "pitch", 0, 127)? as u8,
                value: integer(event, "pressure", 0, 127)? as u8,
            }
        } else {
            return Err(MidiError::Field("events"));
        };
        events.push(DiscreteEvent {
            beat: number(event, "beat", 0.0, 0.0, MAX_BEAT)?,
            channel,
            kind,
        });
    }
    events.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    let mut velocity_points = array(value, "velocityEnvelope")?
        .iter()
        .map(|point| {
            Ok(Point {
                beat: number(point, "beat", 0.0, -MAX_BEAT, MAX_BEAT)?,
                value: number(point, "value", 1.0, 0.0, 1.0)? as f32,
                shape: number(point, "curve", 0.0, -1.0, 1.0)? as f32,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    velocity_points.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    Ok(Clip {
        start,
        length,
        active,
        loop_region,
        notes,
        controllers,
        events,
        velocity_points,
        shift_ms,
        max_shift_ms,
        tail,
    })
}

fn read_track_controllers(track: &Value) -> Result<Vec<Controller>, MidiError> {
    let mut controllers: Vec<Controller> = Vec::new();
    for lane in array(track, "automation")? {
        if lane["target"].as_u64() != Some(7) {
            continue;
        }
        let controller = integer(lane, "paramIndex", 130, 129)? as u8;
        if controller == 130 {
            return Err(MidiError::Field("automation.paramIndex"));
        }
        if matches!(controller, 6 | 38 | 96..=101 | 120..=127)
            || lane["suppressRead"].as_bool() == Some(true)
        {
            continue;
        }
        let channel = (integer(lane, "channel", 0, 16)? as u8).saturating_sub(1);
        let min = if controller == 128 { -1.0 } else { 0.0 };
        let mut points = array(lane, "points")?
            .iter()
            .map(|point| {
                Ok(Point {
                    beat: number(point, "beat", 0.0, 0.0, MAX_BEAT)?,
                    value: number(point, "value", 0.0, min, 1.0)? as f32,
                    shape: number(point, "curve", 0.0, -1.0, 1.0)? as f32,
                })
            })
            .collect::<Result<Vec<_>, MidiError>>()?;
        if points.is_empty() {
            continue;
        }
        if controllers.iter().any(|lane| lane.number == controller) {
            return Err(MidiError::Field("automation.paramIndex"));
        }
        points.sort_by(|a, b| a.beat.total_cmp(&b.beat));
        controllers.push(Controller {
            number: controller,
            channel,
            points,
        });
    }
    Ok(controllers)
}

fn flat_points(
    value: &Value,
    field: &'static str,
    min: f64,
    max: f64,
) -> Result<Vec<Point>, MidiError> {
    let values = array(value, field)?;
    if values.len() % 2 != 0 {
        return Err(MidiError::Field(field));
    }
    let mut points = Vec::new();
    for pair in values.chunks_exact(2) {
        points.push(Point {
            beat: f64::from(scalar(&pair[0], field, 0.0, MAX_BEAT)? as f32),
            value: scalar(&pair[1], field, min, max)? as f32,
            shape: 0.0,
        });
    }
    points.sort_by(|a, b| a.beat.total_cmp(&b.beat));
    Ok(points)
}

fn array<'a>(value: &'a Value, field: &'static str) -> Result<&'a [Value], MidiError> {
    match &value[field] {
        Value::Null => Ok(&[]),
        Value::Array(values) => Ok(values),
        _ => Err(MidiError::Field(field)),
    }
}

fn boolean(value: &Value, field: &'static str, default: bool) -> Result<bool, MidiError> {
    match &value[field] {
        Value::Null => Ok(default),
        Value::Bool(value) => Ok(*value),
        _ => Err(MidiError::Field(field)),
    }
}

fn integer(value: &Value, field: &'static str, default: u64, max: u64) -> Result<u64, MidiError> {
    match &value[field] {
        Value::Null => Ok(default),
        value => value
            .as_u64()
            .filter(|value| *value <= max)
            .ok_or(MidiError::Field(field)),
    }
}

fn number(
    value: &Value,
    field: &'static str,
    default: f64,
    min: f64,
    max: f64,
) -> Result<f64, MidiError> {
    match &value[field] {
        Value::Null => Ok(default),
        value => scalar(value, field, min, max),
    }
}

fn scalar(value: &Value, field: &'static str, min: f64, max: f64) -> Result<f64, MidiError> {
    value
        .as_f64()
        .filter(|value| (min..=max).contains(value))
        .ok_or(MidiError::Field(field))
}
