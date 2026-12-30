// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Diagnostic case ordering follows Nota ea4778c2 RenderSelfTests.cpp.

use ndms_midi::{ArticulationAction as Action, MidiEvent, MidiTimeline};
use ndms_transport::TempoMap;

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct At {
    frame: u64,
    channel: u8,
    action: Action,
}

fn expected_action(event: MidiEvent, start: u64) -> Option<At> {
    let MidiEventKind::ArticulationAction { action, .. } = event.kind else {
        return None;
    };
    Some(At {
        frame: start + u64::from(event.frame_offset),
        channel: event.channel,
        action,
    })
}

fn table() -> Value {
    json!({"format":"nota-articulation-map","version":1,"defaultArticulationId":1,
    "articulations":[
        {"id":1,"actions":[
            {"kind":"keyswitch","data1":24,"data2":1},
            {"kind":"keyswitch","data1":35,"data2":1},
            {"kind":"controlChange","data1":58,"data2":81}
        ]},
        {"id":2,"noteOffsetMs":-150.0,"triggerLeadMs":30.0,
            "actions":[{"kind":"controlChange","data1":58,"data2":76}]},
        {"id":3,"trigger":"momentary","actions":[{"kind":"keyswitch","channel":2,"data1":30,"data2":127}]}
    ]})
}

fn clip(notes: &[(f64, u16)], length: f64) -> Value {
    let notes: Vec<_> = notes.iter().map(|&(beat, id)| json!({"pitch":60,"start":beat,"length":length,"articulation":id,"velocity":0.8})).collect();
    json!({"lengthBeats":8.0,"notes":notes})
}

fn document(map: Value, clips: Vec<Value>, shift: f64) -> Option<ProjectDocument> {
    input(json!({"type":1,"instrument":{"kind":0},"midiClips":clips,
        "midiOffsetMs":shift,"articulationMap":map}))
}

fn timeline(document: &ProjectDocument) -> Option<MidiTimeline> {
    MidiTimeline::prepare(document, &TempoMap::constant(120.0).ok()?, RATE).ok()
}

fn arrangement(timeline: &MidiTimeline, start: u64, frames: u32) -> Vec<At> {
    let mut out = Vec::new();
    timeline.arrangement_track_events(0, start, frames, |event| {
        out.extend(expected_action(event, start))
    });
    out
}

fn chase(timeline: &MidiTimeline, start: u64, frames: u32, seam: Option<u64>) -> Option<Vec<At>> {
    let mut result = Vec::new();
    let mut player = timeline.new_player();
    player.wrap_arrangement(start, seam);
    player
        .process(timeline, frames, |event| {
            result.extend(expected_action(event, start))
        })
        .ok()?;
    Some(result)
}

fn keys(events: &[At], pitch: u8, pressed: bool) -> Vec<u64> {
    events
        .iter()
        .filter_map(|event| match event.action {
            Action::KeyOn { pitch: key, .. } if key == pitch && pressed => Some(event.frame),
            Action::KeyOff { pitch: key, .. } if key == pitch && !pressed => Some(event.frame),
            _ => None,
        })
        .collect()
}

fn cc(events: &[At], control: u8, value: u8) -> Vec<u64> {
    events
        .iter()
        .filter_map(|event| {
            (event.action
                == Action::Control {
                    controller: control,
                    value,
                })
            .then_some(event.frame)
        })
        .collect()
}

fn verify(condition: bool, code: i32) -> Result<(), i32> {
    condition.then_some(()).ok_or(code)
}

pub(super) fn run() -> Result<(), i32> {
    arrangement_cases()?;
    delivery_cases()?;
    session_cases()?;
    integration_cases()
}

fn arrangement_cases() -> Result<(), i32> {
    let map = table();
    let authored = clip(&[(0.0, 1), (1.0, 1), (2.0, 2), (3.0, 3), (4.0, 0)], 1.0);
    let full = document(map.clone(), vec![authored.clone()], 0.0)
        .and_then(|doc| timeline(&doc))
        .filter(MidiTimeline::has_articulation_switches)
        .ok_or(1)?;
    let run = arrangement(&full, 0, 144_000);
    verify(
        matches!(
            run.as_slice(),
            [
                At {
                    frame: 0,
                    action: Action::KeyOn { pitch: 24, .. },
                    ..
                },
                At {
                    frame: 0,
                    action: Action::KeyOn { pitch: 35, .. },
                    ..
                },
                At {
                    frame: 0,
                    action: Action::Control {
                        controller: 58,
                        value: 81
                    },
                    ..
                },
                ..
            ]
        ),
        2,
    )?;
    verify(
        keys(&run, 24, false).first() == Some(&960) && keys(&run, 35, false).first() == Some(&960),
        3,
    )?;
    verify(keys(&run, 24, true) == [0, 96_000], 4)?;
    verify(cc(&run, 58, 76) == [39_360], 5)?;
    verify(
        keys(&run, 30, true) == [72_000]
            && keys(&run, 30, false) == [96_000]
            && run
                .iter()
                .filter(|event| {
                    matches!(
                        event.action,
                        Action::KeyOn { pitch: 30, .. } | Action::KeyOff { pitch: 30, .. }
                    )
                })
                .all(|event| event.channel == 1),
        6,
    )?;
    verify(cc(&run, 58, 81) == [0, 96_000], 7)?;
    verify(run.len() == 13, 8)?;
    let shifted = document(map.clone(), vec![authored.clone()], -100.0)
        .and_then(|doc| timeline(&doc))
        .ok_or(9)?;
    let shifted = arrangement(&shifted, 0, 144_000);
    verify(cc(&shifted, 58, 76) == [34_560], 9)?;
    verify(keys(&shifted, 30, true) == [67_200], 10)?;
    let landing = chase(&full, 60_000, 2048, None).ok_or(11)?;
    verify(landing.len() == 1 && cc(&landing, 58, 76) == [60_000], 11)?;
    verify(arrangement(&full, 60_000, 2048).is_empty(), 12)?;
    let landing = chase(&full, 84_000, 512, None).ok_or(13)?;
    verify(keys(&landing, 30, true) == [84_000], 13)?;
    let wrapped = chase(&full, 96_000, 512, Some(144_000)).ok_or(14)?;
    verify(
        cc(&wrapped, 58, 76).is_empty() && cc(&wrapped, 58, 81) == [96_000],
        14,
    )?;
    let short = document(map.clone(), vec![clip(&[(0.0, 1)], 0.5)], 0.0)
        .and_then(|doc| timeline(&doc))
        .ok_or(15)?;
    let seam = chase(&short, 0, 512, Some(100)).ok_or(15)?;
    verify(
        keys(&seam, 24, false) == [0] && keys(&seam, 35, false) == [0],
        15,
    )?;
    let tight = document(map.clone(), vec![clip(&[(0.0, 1), (0.04, 3)], 0.01)], 0.0)
        .and_then(|doc| timeline(&doc))
        .ok_or(16)?;
    let same_sample: Vec<_> = arrangement(&tight, 960, 1)
        .into_iter()
        .map(|event| event.action)
        .collect();
    verify(
        matches!(
            same_sample.as_slice(),
            [
                Action::KeyOff { .. },
                Action::KeyOff { .. },
                Action::KeyOn { pitch: 30, .. }
            ]
        ),
        16,
    )?;
    verify(ndms_midi::articulation_buffer_check(), 17)?;
    let mut muted = authored.clone();
    muted["active"] = json!(false);
    let muted = document(map, vec![muted], 0.0)
        .and_then(|doc| timeline(&doc))
        .ok_or(18)?;
    verify(arrangement(&muted, 0, 144_000).is_empty(), 18)
}

fn delivery_cases() -> Result<(), i32> {
    let map = json!({"format":"nota-articulation-map","version":1,"articulations":[
        {"id":1,"actions":[
            {"kind":"keyswitch","data1":24,"data2":1},
            {"kind":"controlChange","channel":5,"data1":58,"data2":81},
            {"kind":"programChange","data1":12}
        ]}
    ]});
    let input = document(map, vec![clip(&[(100.0 / SPB, 1)], 0.5)], 0.0).ok_or(19)?;
    let (mut builtin, probe) = segmented_renderer(&input).ok_or(19)?;
    builtin.process(&mut [[0.0; 2]; 128]);
    let trace = probe.results().ok_or(19)?;
    verify(
        trace
            .iter()
            .filter_map(|item| match item {
                Delivery::Event(event) => Some(event),
                _ => None,
            })
            .all(|event| !matches!(event.kind, MidiEventKind::ArticulationAction { .. })),
        19,
    )?;
    let (inserts, trace) = hosted::diagnostics::instrument(RATE).map_err(|_| 20)?;
    let mut host = Renderer::prepare_hosted(
        &input,
        RATE,
        inserts,
        &Default::default(),
        StreamingPolicy::Memory,
        [],
    )
    .map_err(|_| 20)?;
    host.process(&mut [[0.0; 2]; 128]);
    let result = trace.blocks().ok_or(20)?;
    let packet = result.get(1).ok_or(20)?;
    verify(
        packet
            .iter()
            .map(|event| (event.frame_offset, event.data))
            .eq([
                (36, [0x90, 24, 1]),
                (36, [0xb4, 58, 81]),
                (36, [0xc0, 12, 0]),
                (36, [0x90, 60, 102]),
            ]),
        20,
    )?;
    verify(
        packet.last().is_some_and(|event| event.data[0] & 15 == 0),
        21,
    )?;

    let doc = document(table(), vec![clip(&[(0.0, 1), (1.0, 1)], 0.5)], 0.0).ok_or(22)?;
    let old = timeline(&doc).ok_or(22)?;
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["midiClips"][0]["notes"][1]["articulation"] = json!(2);
    let new = doc
        .with_manifest(manifest)
        .ok()
        .and_then(|doc| timeline(&doc))
        .ok_or(22)?;
    verify(
        cc(&arrangement(&old, 0, 48_000), 58, 76).is_empty()
            && cc(&arrangement(&new, 0, 48_000), 58, 76) == [15_360],
        22,
    )
}

fn slot_document(map: Value, slots: Vec<Value>, shift: f64) -> Option<ProjectDocument> {
    let doc = input(
        json!({"type":1,"instrument":{"kind":0},"sessionSlots":slots,
        "midiOffsetMs":shift,"articulationMap":map}),
    )?;
    let mut manifest = doc.manifest().clone();
    manifest["sceneCount"] = json!(2);
    manifest["session"] = json!({"launchQuant":0});
    doc.with_manifest(manifest).ok()
}

fn slot(scene: usize, beats: f64, repeat: bool, notes: &[(f64, u16)], duration: f64) -> Value {
    let mut slot = clip(notes, duration);
    slot["scene"] = json!(scene);
    slot["lengthBeats"] = json!(beats);
    slot["loop"] = json!(repeat);
    slot
}

fn player_slot(timeline: &MidiTimeline, frames: u32) -> Option<Vec<MidiEvent>> {
    let mut player = timeline.new_player();
    player.queue_slot(timeline, 0, 0).ok()?;
    let mut events = Vec::new();
    player
        .process(timeline, frames, |event| events.push(event))
        .ok()?;
    Some(events)
}

fn slot_actions(map: Value, clip: Value, frames: u32) -> Option<Vec<At>> {
    let timeline = timeline(&slot_document(map, vec![clip], 0.0)?)?;
    Some(
        player_slot(&timeline, frames)?
            .into_iter()
            .filter_map(|event| expected_action(event, 0))
            .collect(),
    )
}

fn session_cases() -> Result<(), i32> {
    let map = table();
    let three = slot_actions(
        map.clone(),
        slot(0, 2.0, true, &[(0.0, 1), (1.0, 2)], 1.0),
        144_000,
    )
    .ok_or(23)?;
    verify(
        keys(&three, 24, true) == [0, 48_000, 96_000]
            && cc(&three, 58, 76) == [15_360, 63_360, 111_360],
        23,
    )?;
    let once = slot_actions(
        map.clone(),
        slot(0, 2.0, false, &[(0.0, 1), (1.0, 2)], 1.0),
        144_000,
    )
    .ok_or(24)?;
    verify(
        keys(&once, 24, true) == [0] && cc(&once, 58, 76) == [15_360] && cc(&once, 58, 81) == [0],
        24,
    )?;
    let early = slot_actions(
        map.clone(),
        slot(0, 2.0, true, &[(0.0, 2), (1.0, 1)], 1.0),
        96_000,
    )
    .ok_or(25)?;
    verify(
        cc(&early, 58, 76) == [0, 39_360, 87_360] && keys(&early, 24, true) == [24_000, 72_000],
        25,
    )?;

    let first = document(map.clone(), vec![clip(&[(0.0, 1), (1.0, 1)], 1.0)], 0.0)
        .and_then(|doc| timeline(&doc))
        .ok_or(26)?;
    let landed = chase(&first, 12_000, 1536, None).ok_or(26)?;
    verify(
        keys(&landed, 24, true) == [12_000] && keys(&landed, 24, false) == [12_960],
        26,
    )?;
    let overlap = document(
        map.clone(),
        vec![clip(&[(0.0, 1), (2.0, 1)], 0.5), clip(&[(1.0, 2)], 0.5)],
        0.0,
    )
    .and_then(|doc| timeline(&doc))
    .ok_or(27)?;
    let overlap = arrangement(&overlap, 0, 72_000);
    verify(
        cc(&overlap, 58, 81) == [0, 48_000] && cc(&overlap, 58, 76) == [15_360],
        27,
    )?;
    let shared = document(
        map.clone(),
        vec![clip(&[(3.0, 3)], 2.0), clip(&[(3.5, 3)], 0.25)],
        0.0,
    )
    .and_then(|doc| timeline(&doc))
    .ok_or(28)?;
    let shared = arrangement(&shared, 0, 144_000);
    verify(
        keys(&shared, 30, true) == [72_000, 84_000] && keys(&shared, 30, false) == [120_000],
        28,
    )?;

    let late_map = json!({"format":"nota-articulation-map","version":1,"articulations":[
        {"id":1,"trigger":"momentary","noteOffsetMs":1500,"actions":[
            {"kind":"keyswitch","data1":40,"data2":100}
        ]}
    ]});
    let late = slot_actions(
        late_map.clone(),
        slot(0, 1.0, true, &[(0.0, 1)], 0.25),
        144_000,
    )
    .ok_or(29)?;
    verify(keys(&late, 40, true) == [72_000, 96_000, 120_000], 29)?;
    let earlier = slot_actions(
        late_map,
        slot(0, 0.0625, true, &[(0.0, 1)], 0.03125),
        73_500,
    )
    .ok_or(30)?;
    verify(
        keys(&earlier, 40, true) == [72_000] && keys(&earlier, 40, false) == [72_750],
        30,
    )?;

    for aliases in [false, true] {
        let (one, two) = if aliases { (0, 1) } else { (2, 2) };
        let keys_map = json!({"format":"nota-articulation-map","version":1,"articulations":[
            {"id":1,"trigger":"momentary","actions":[{"kind":"keyswitch","channel":one,"data1":30,"data2":100}]},
            {"id":2,"trigger":"momentary","actions":[{"kind":"keyswitch","channel":two,"data1":30,"data2":100}]}
        ]});
        let data = document(
            keys_map,
            vec![clip(&[(0.0, 1)], 2.0), clip(&[(0.5, 2)], 0.5)],
            0.0,
        )
        .and_then(|doc| timeline(&doc))
        .ok_or(31)?;
        verify(arrangement(&data, 23_900, 512).is_empty(), 31)?;
        let final_release = arrangement(&data, 47_900, 512);
        verify(
            keys(&final_release, 30, false) == [48_000]
                && final_release[0].channel == (if aliases { 0 } else { 1 }),
            31,
        )?;
    }

    for shift in [-100.0, 100.0] {
        let mut authored = slot(0, 1.0, true, &[(0.5, 1)], 0.25);
        authored["notes"][0]["mpe"] = json!({"pressure":[0.0,0.25,0.25,0.75]});
        let authored = slot_document(
            json!({"format":"nota-articulation-map","version":1,"articulations":[
                {"id":1,"noteOffsetMs":shift,"actions":[]}
            ]}),
            vec![authored],
            shift,
        )
        .and_then(|doc| timeline(&doc))
        .ok_or(32)?;
        let paced = player_slot(&authored, 24_000).ok_or(32)?;
        let position = if shift > 0.0 { 21600 } else { 2400 };
        verify(
            paced.iter().any(|event| {
                event.frame_offset == position
                    && matches!(event.kind, MidiEventKind::NoteOn { pitch: 60, .. })
            }) && paced.iter().any(|event| {
                event.frame_offset == position
                    && matches!(
                        event.kind,
                        MidiEventKind::Expression {
                            pitch: 60,
                            dimension: ndms_midi::ExpressionDimension::Pressure,
                            value: 0.25,
                            ..
                        }
                    )
            }),
            32,
        )?;
    }
    let long = slot_document(Value::Null, vec![slot(0, 1.0, true, &[(0.0, 0)], 3.0)], 0.0)
        .and_then(|doc| timeline(&doc))
        .ok_or(33)?;
    verify(
        player_slot(&long, 72_001).ok_or(33)?.iter().any(|event| {
            event.frame_offset == 72_000
                && matches!(event.kind, MidiEventKind::NoteOff { pitch: 60, .. })
        }),
        33,
    )?;

    let mut play = first.new_player();
    play.seek(12_000);
    let mut events = Vec::new();
    for frame in 12_000..=12_960 {
        play.process(&first, 1, |event| {
            events.extend(expected_action(event, frame))
        })
        .map_err(|_| 34)?;
    }
    verify(
        keys(&events, 24, true) == [12_000]
            && keys(&events, 35, true) == [12_000]
            && keys(&events, 24, false) == [12_960]
            && keys(&events, 35, false) == [12_960],
        34,
    )?;

    let lead_map = json!({"format":"nota-articulation-map","version":1,"articulations":[
        {"id":1,"triggerLeadMs":30,"actions":[{"kind":"keyswitch","data1":24,"data2":100}]}
    ]});
    for legato in [false, true] {
        let mut destination = slot(1, 1.0, true, &[(if legato { 0.5 } else { 0.0 }, 1)], 1.0);
        destination["legato"] = json!(legato);
        let source = slot(0, 1.0, true, &[], 0.5);
        let data =
            timeline(&slot_document(lead_map.clone(), vec![source, destination], 0.0).ok_or(35)?)
                .ok_or(35)?;
        let mut playback = data.new_player();
        let start = if legato { 12_000 } else { 0 };
        if legato {
            playback.queue_slot(&data, 0, 0).map_err(|_| 35)?;
            playback.process(&data, 12_000, |_| {}).map_err(|_| 35)?;
        }
        playback.queue_slot(&data, 0, 1).map_err(|_| 35)?;
        let mut events = Vec::new();
        for frame in [start, start + 512] {
            playback
                .process(&data, 512, |event| {
                    events.extend(expected_action(event, frame))
                })
                .map_err(|_| 35)?;
        }
        verify(
            keys(&events, 24, true) == [start] && keys(&events, 24, false) == [start + 960],
            35,
        )?;
    }
    Ok(())
}

fn integration_cases() -> Result<(), i32> {
    preserve_release()?;
    pending_session()?;
    gated_session()?;
    rack_cases()
}

fn hosted_renderer(
    document: &ProjectDocument,
) -> Option<(Renderer, hosted::diagnostics::TraceSink)> {
    let (inserts, trace) = hosted::diagnostics::instrument(RATE).ok()?;
    let renderer = Renderer::prepare_hosted(
        document,
        RATE,
        inserts,
        &Default::default(),
        StreamingPolicy::Memory,
        [],
    )
    .ok()?;
    Some((renderer, trace))
}

fn check_wire(trace: &hosted::diagnostics::TraceSink, message: [u8; 3]) -> Option<Vec<u64>> {
    let blocks = trace.blocks()?;
    Some(
        blocks
            .into_iter()
            .enumerate()
            .flat_map(|(block, events)| {
                events.into_iter().filter_map(move |event| {
                    (event.data == message)
                        .then_some((block * 64) as u64 + u64::from(event.frame_offset))
                })
            })
            .collect(),
    )
}

fn preserve_release() -> Result<(), i32> {
    for chased in [false, true] {
        for clear in [false, true] {
            for next_bpm in [60.0, 240.0] {
                let mut target = slot(1, 1.0, true, &[(0.0, 1), (0.5, 2)], 0.25);
                target["legato"] = json!(chased);
                let source = slot(0, 1.0, true, &[], 0.25);
                let initial = slot_document(table(), vec![source, target], 0.0).ok_or(36)?;
                let mut manifest = initial.manifest().clone();
                manifest["sceneCount"] = json!(3);
                manifest["tracks"][0]["sessionNoStop"] = json!([2]);
                manifest["session"]["scenes"] = json!([{"index":2,"tempo":next_bpm}]);
                let initial = initial.with_manifest(manifest).map_err(|_| 36)?;
                let (mut first, prior) = hosted_renderer(&initial).ok_or(36)?;
                let start = if chased { 3_000 } else { 0 };
                if chased {
                    first.queue_slot(0, 0).map_err(|_| 36)?;
                    first.process(&mut [[0.0; 2]; 3_000]);
                }
                first.queue_slot(0, 1).map_err(|_| 36)?;
                first.process(&mut [[0.0; 2]; 512]);
                verify(check_wire(&prior, [0x90, 24, 1]) == Some(vec![start]), 36)?;
                let (mut destination, trace) = if clear {
                    let mut manifest = initial.manifest().clone();
                    manifest["tracks"][0]
                        .as_object_mut()
                        .ok_or(36)?
                        .remove("articulationMap");
                    let edited = initial.with_manifest(manifest).map_err(|_| 36)?;
                    let (mut destination, trace) = hosted_renderer(&edited).ok_or(36)?;
                    verify(destination.continue_session_from(&mut first), 36)?;
                    (destination, trace)
                } else {
                    (first, prior)
                };
                destination.queue_scene(2).map_err(|_| 36)?;
                destination.process(&mut [[0.0; 2]; 512]);
                verify(
                    destination.active_slot(0) == Some(1) && destination.session_bpm() == next_bpm,
                    36,
                )?;
                let release = if clear { 448 } else { start + 960 };
                verify(check_wire(&trace, [0x80, 24, 0]) == Some(vec![release]), 36)?;
            }
        }
    }
    Ok(())
}

fn pending_session() -> Result<(), i32> {
    verify(ndms_midi::articulation_pending_check(), 37)?;
    let document = slot_document(
        table(),
        vec![
            slot(0, 1.0, true, &[(0.0, 1)], 0.25),
            slot(1, 1.0, true, &[], 0.25),
        ],
        0.0,
    )
    .ok_or(37)?;
    let timeline = timeline(&document).ok_or(37)?;
    for stop in [false, true] {
        let mut player = timeline.new_player();
        player.queue_slot(&timeline, 0, 0).map_err(|_| 37)?;
        player.process(&timeline, 512, |_| {}).map_err(|_| 37)?;
        verify(player.has_articulation_holds(), 37)?;
        if stop {
            player.stop_slot(&timeline, 0).map_err(|_| 37)?;
        } else {
            player.queue_slot(&timeline, 0, 1).map_err(|_| 37)?;
        }
        let mut actions = Vec::new();
        player
            .process(&timeline, 512, |event| {
                actions.extend(expected_action(event, 512))
            })
            .map_err(|_| 37)?;
        verify(
            !player.has_articulation_holds() && keys(&actions, 24, false) == [512],
            37,
        )?;
    }
    Ok(())
}

fn gated_session() -> Result<(), i32> {
    for solo in [false, true] {
        let mut map = table();
        map["articulations"][2]["actions"][0] = json!({"kind":"keyswitch","data1":24,"data2":100});
        let mut manifest = slot_document(
            map,
            vec![slot(0, 4.0, true, &[(0.0, 1), (0.046875, 3)], 1.0)],
            0.0,
        )
        .ok_or(38)?
        .manifest()
        .clone();
        manifest["tracks"]
            .as_array_mut()
            .ok_or(38)?
            .push(json!({"type":0}));
        let original = ProjectDocument::new()
            .with_manifest(manifest.clone())
            .map_err(|_| 38)?;
        let (mut first, trace) = hosted_renderer(&original).ok_or(38)?;
        first.queue_slot(0, 0).map_err(|_| 38)?;
        first.process(&mut [[0.0; 2]; 512]);
        verify(check_wire(&trace, [0x90, 24, 1]) == Some(vec![0]), 38)?;

        if solo {
            manifest["tracks"][1]["solo"] = json!(true)
        } else {
            manifest["tracks"][0]["mute"] = json!(true)
        }
        let muted = original.with_manifest(manifest).map_err(|_| 38)?;
        let (mut during, _) = hosted_renderer(&muted).ok_or(38)?;
        verify(during.continue_session_from(&mut first), 38)?;
        during.process(&mut [[0.0; 2]; 256]);
        let (mut last, trace) = hosted_renderer(&original).ok_or(38)?;
        verify(last.continue_session_from(&mut during), 38)?;
        last.process(&mut [[0.0; 2]; 512]);
        verify(
            last.active_slot(0) == Some(0)
                && check_wire(&trace, [0x90, 24, 100]) == Some(vec![357])
                && check_wire(&trace, [0x80, 24, 0]) == Some(Vec::new()),
            38,
        )?;
    }
    Ok(())
}

fn rack_project(nested: bool, mapped: bool, note: bool) -> Option<ProjectDocument> {
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
    let leaf = Child {
        plugin_id: TEST_PLUGIN.into(),
        ..Default::default()
    };
    let hosted = if nested {
        let mut drum = RackState::empty(RackKind::Drum);
        drum.chains.push(Chain {
            instrument: leaf,
            trigger: 60,
            ..Default::default()
        });
        Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Default::default()
        }
    } else {
        leaf
    };
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument: hosted,
        midi: vec![Child {
            kind: 4,
            ..Default::default()
        }],
        ..Default::default()
    });
    rack.chains.push(Chain {
        instrument: Child {
            kind: 0,
            ..Default::default()
        },
        ..Default::default()
    });
    let (empty, state) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().ok()?)
        .ok()?;
    let mut manifest = empty.manifest().clone();
    let patches = if note {
        vec![clip(&[(100.0 / SPB, u16::from(mapped))], 200.0 / SPB)]
    } else {
        vec![]
    };
    manifest["tracks"] = json!([{"type":1,"instrument":{"kind":3,"state":state},
        "articulationMap":{"format":"nota-articulation-map","version":1,
            "articulations":[{"id":1,"actions":[{"kind":"keyswitch","channel":2,"data1":24,"data2":100}]}]},
        "midiClips":patches
    }]);
    empty.with_manifest(manifest).ok()
}

const TEST_PLUGIN: &str = "vst3:42424242424242424242424242424242";

fn rack_renderer(
    document: &ProjectDocument,
    nested: bool,
) -> Option<(Renderer, hosted::diagnostics::TraceSink)> {
    let (inserts, trace) =
        hosted::diagnostics::rack_instrument(RATE, TEST_PLUGIN, nested.then_some(0)).ok()?;
    let renderer = Renderer::prepare_hosted(
        document,
        RATE,
        inserts,
        &Default::default(),
        StreamingPolicy::Memory,
        [],
    )
    .ok()?;
    Some((renderer, trace))
}

fn rack_cases() -> Result<(), i32> {
    for nested in [false, true] {
        let mut normal = rack_renderer(&rack_project(nested, false, true).ok_or(39)?, nested)
            .ok_or(39)?
            .0;
        let (mut mapped, trace) =
            rack_renderer(&rack_project(nested, true, true).ok_or(39)?, nested).ok_or(39)?;
        let plain = normal.render(1152, 64).map_err(|_| 39)?.frames;
        let articulated = mapped.render(1152, 64).map_err(|_| 39)?.frames;
        let blocks = trace.blocks().ok_or(39)?;
        verify(
            plain == articulated && plain.iter().any(|sample| sample[0].abs() > 1e-6),
            39,
        )?;
        verify(
            matches!(blocks.get(1).map(Vec::as_slice),Some([key,note])
            if key.frame_offset==36 && key.data==[0x91,24,100]
            && note.frame_offset==36 && note.data[0]==0x90 && note.data[1]==60),
            39,
        )?;
        verify(check_wire(&trace, [0x81, 24, 0]) == Some(vec![1060]), 39)?;

        for cc in [64, 66] {
            for addressed_alias in [false, true] {
                let (mut rack, trace) =
                    rack_renderer(&rack_project(nested, false, false).ok_or(40)?, nested)
                        .ok_or(40)?;
                let simple = input(json!({"type":1,"instrument":{"kind":0}})).ok_or(40)?;
                let (mut builtin, voice_trace) = segmented_renderer(&simple).ok_or(40)?;
                let second = if addressed_alias { 0 } else { 1 };
                for (channel, value, addressed) in [
                    (0, 127, false),
                    (second, 127, addressed_alias),
                    (0, 0, false),
                    (second, 0, addressed_alias),
                ] {
                    let event = event(
                        0,
                        channel,
                        MidiEventKind::ControlChange {
                            controller: cc,
                            value,
                        },
                    );
                    let live = if addressed {
                        LiveMidiEvent::addressed_controller(event)
                    } else {
                        LiveMidiEvent::new(event)
                    };
                    for renderer in [&mut rack, &mut builtin] {
                        renderer.queue_live_midi(&[live]).map_err(|_| 40)?;
                        renderer.process(&mut [[0.0; 2]; 64]);
                    }
                }
                let wire: Vec<_> = trace
                    .blocks()
                    .ok_or(40)?
                    .into_iter()
                    .flatten()
                    .map(|event| event.data)
                    .collect();
                let expected = if addressed_alias {
                    vec![[0xb0, cc, 127], [0xb0, cc, 127], [0xb0, cc, 0]]
                } else {
                    vec![
                        [0xb0, cc, 127],
                        [0xb1, cc, 127],
                        [0xb0, cc, 0],
                        [0xb1, cc, 0],
                    ]
                };
                verify(wire == expected, 40)?;
                verify(
                    voice_trace
                        .results()
                        .ok_or(40)?
                        .into_iter()
                        .filter_map(|event| match event {
                            Delivery::Event(event) => Some(event.kind.with_wire_controller()),
                            _ => None,
                        })
                        .eq([
                            MidiEventKind::ControlChange {
                                controller: cc,
                                value: 127,
                            },
                            MidiEventKind::ControlChange {
                                controller: cc,
                                value: 0,
                            },
                        ]),
                    40,
                )?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn all_pinned_checks_are_exercised() {
    assert_eq!(run().err().unwrap_or_default(), 0);
}

#[cfg(test)]
#[test]
fn hosted_arrangement_matches_pinned_nota_articulation_trace() {
    use std::fmt::Write;

    let authored = clip(&[(0.0, 1), (1.0, 1), (2.0, 2), (3.0, 3), (4.0, 0)], 1.0);
    let mut edited = authored.clone();
    edited["notes"][1]["articulation"] = json!(2);
    let tie = clip(&[(0.0, 1), (0.04, 3)], 0.01);
    let mut actual = String::new();

    for (name, clip, offset) in [
        ("original", authored.clone(), 0.0),
        ("shifted", authored, -100.0),
        ("edited", edited, 0.0),
        ("same-frame release", tie, 0.0),
    ] {
        let project = document(table(), vec![clip], offset).unwrap();
        let (inserts, trace) = hosted::diagnostics::instrument(RATE).unwrap();
        let mut renderer = Renderer::prepare_hosted(
            &project,
            RATE,
            inserts,
            &Default::default(),
            StreamingPolicy::Memory,
            [],
        )
        .unwrap();
        renderer.process(&mut vec![[0.0; 2]; 144_384]);

        let blocks = trace.blocks().unwrap();
        assert_eq!(blocks.len() * ndms_plugins::BLOCK_FRAMES, 144_384);
        writeln!(actual, "{name}").unwrap();
        for (index, events) in blocks.iter().enumerate() {
            for event in events {
                let [status, data1, data2] = event.data;
                if matches!(status & 0xf0, 0x80 | 0x90) && data1 == 60 {
                    continue;
                }
                let frame = index * ndms_plugins::BLOCK_FRAMES + event.frame_offset as usize;
                writeln!(actual, "{frame} {status:02x} {data1} {data2}").unwrap();
            }
        }
    }

    assert_eq!(
        actual.lines().collect::<Vec<_>>(),
        include_str!("../../../../tools/reference/articulation/nota-ea4778c2.txt")
            .lines()
            .collect::<Vec<_>>(),
    );
}
