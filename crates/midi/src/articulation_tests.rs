// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;
use serde_json::json;

use crate::{ArticulationAction, MidiEvent, MidiEventKind, MidiTimeline};

fn example() -> MidiTimeline {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{
        "type": 1,
        "articulationMap": {
            "format": "nota-articulation-map", "version": 1,
            "articulations": [
                {"id":1,"actions":[
                    {"kind":"keyswitch","data1":24,"data2":1},
                    {"kind":"controlChange","data1":58,"data2":81},
                    {"kind":"programChange","data1":12}
                ]},
                {"id":2,"actions":[{"kind":"controlChange","data1":58,"data2":76}]},
                {"id":3,"trigger":"momentary","actions":[
                    {"kind":"keyswitch","channel":2,"data1":30,"data2":127}
                ]},
                {"id":4,"trigger":"momentary","actions":[
                    {"kind":"keyswitch","channel":2,"data1":30,"data2":127}
                ]}
            ]
        },
        "midiClips": [
            {"lengthBeats":8,"notes":[
                {"start":0,"length":0.25,"pitch":60,"articulation":1},
                {"start":2,"length":0.25,"pitch":61,"articulation":1},
                {"start":3,"length":2,"pitch":62,"articulation":3}
            ]},
            {"lengthBeats":8,"notes":[
                {"start":1,"length":0.25,"pitch":63,"articulation":2},
                {"start":3.5,"length":0.25,"pitch":64,"articulation":4}
            ]}
        ]
    }]);
    let document = document.with_manifest(manifest).unwrap();
    MidiTimeline::prepare(&document, &TempoMap::constant(120.0).unwrap(), 1000).unwrap()
}

fn switches(events: &[(u64, MidiEvent)], key: u8) -> Vec<(u64, bool, u8)> {
    events
        .iter()
        .filter_map(|(frame, event)| match event.kind {
            MidiEventKind::ArticulationAction {
                action: ArticulationAction::KeyOn { pitch, .. },
                ..
            } if pitch == key => Some((*frame, true, event.channel)),
            MidiEventKind::ArticulationAction {
                action: ArticulationAction::KeyOff { pitch, .. },
                ..
            } if pitch == key => Some((*frame, false, event.channel)),
            _ => None,
        })
        .collect()
}

#[test]
fn overlapping_clips_reselect_latches_and_share_keys_across_articulations() {
    let timeline = example();
    let mut arrangement = Vec::new();
    timeline.arrangement_track_events(0, 0, 3000, |mut event| {
        let frame = u64::from(event.frame_offset);
        event.frame_offset = 0;
        arrangement.push((frame, event));
    });
    assert_eq!(
        switches(&arrangement, 24),
        [
            (0, true, 0),
            (20, false, 0),
            (1000, true, 0),
            (1020, false, 0)
        ]
    );
    assert_eq!(
        switches(&arrangement, 30),
        [(1500, true, 1), (1750, true, 1), (2500, false, 1)]
    );
    assert!(matches!(
        arrangement[1].1.kind,
        MidiEventKind::ArticulationAction {
            action: ArticulationAction::KeyOn { pitch: 24, .. },
            ..
        }
    ));
    assert_eq!(
        arrangement[2].1.kind,
        MidiEventKind::ArticulationAction {
            action: ArticulationAction::Control {
                controller: 58,
                value: 81
            },
            addressed: false,
        }
    );
    assert_eq!(
        arrangement[3].1.kind,
        MidiEventKind::ArticulationAction {
            action: ArticulationAction::Program { program: 12 },
            addressed: false,
        }
    );
    assert!(matches!(
        arrangement[4].1.kind,
        MidiEventKind::NoteOn { pitch: 60, .. }
    ));

    let mut player = timeline.new_player();
    let mut dynamic = Vec::new();
    for start in (0..3000).step_by(10) {
        player
            .process(&timeline, 10, |mut event| {
                let frame = start + u64::from(event.frame_offset);
                event.frame_offset = 0;
                dynamic.push((frame, event));
            })
            .unwrap();
    }
    assert_eq!(dynamic, arrangement);
}

#[test]
fn chase_carries_latching_release_into_later_block_during_a_restage() {
    let timeline = example();
    let mut player = timeline.new_player();
    let mut events = Vec::new();
    player.seek(250);
    for start in [250, 260, 270] {
        player
            .process(&timeline, 10, |event| {
                events.push((start + u64::from(event.frame_offset), event));
            })
            .unwrap();
    }
    assert_eq!(switches(&events, 24), [(250, true, 0), (270, false, 0)]);
}

#[test]
fn loop_seam_releases_indexed_keys_before_the_new_latch() {
    let timeline = example();
    let mut player = timeline.new_player();
    player.wrap_arrangement(1000, Some(1510));
    let mut events = Vec::new();
    player
        .process(&timeline, 1, |event| events.push((1000, event)))
        .unwrap();
    assert_eq!(switches(&events, 30), [(1000, false, 1)]);
    assert_eq!(switches(&events, 24), [(1000, true, 0)]);
    let release = events
        .iter()
        .position(|(_, event)| {
            matches!(
                event.kind,
                MidiEventKind::ArticulationAction {
                    action: ArticulationAction::KeyOff { pitch: 30, .. },
                    ..
                }
            )
        })
        .unwrap();
    let press = events
        .iter()
        .position(|(_, event)| {
            matches!(
                event.kind,
                MidiEventKind::ArticulationAction {
                    action: ArticulationAction::KeyOn { pitch: 24, .. },
                    ..
                }
            )
        })
        .unwrap();
    assert!(release < press);
}

#[test]
fn switching_from_indexed_playback_transfers_each_switch_hold_without_repressing() {
    let timeline = example();
    let mut player = timeline.new_player();
    let mut events = Vec::new();
    player.sync_arrangement(1800);
    player
        .process(&timeline, 750, |event| {
            events.push((1800 + u64::from(event.frame_offset), event));
        })
        .unwrap();
    assert_eq!(switches(&events, 30), [(2500, false, 1)]);

    events.clear();
    player.sync_arrangement(10);
    player
        .process(&timeline, 50, |event| {
            events.push((10 + u64::from(event.frame_offset), event));
        })
        .unwrap();
    assert_eq!(switches(&events, 24), [(20, false, 0)]);
}

#[test]
fn muting_flushes_the_switch_without_restarting_the_session_slot() {
    let empty = ProjectDocument::new();
    let mut manifest = empty.manifest().clone();
    manifest["sceneCount"] = json!(1);
    manifest["session"] = json!({"launchQuant":0});
    manifest["tracks"] = json!([{
        "type": 1,
        "articulationMap": {
            "format":"nota-articulation-map","version":1,"articulations":[
                {"id":1,"actions":[{"kind":"keyswitch","data1":24,"data2":100}]},
                {"id":2,"trigger":"momentary","actions":[{"kind":"keyswitch","data1":24,"data2":100}]}
            ]
        },
        "sessionSlots":[{"scene":0,"lengthBeats":4.0,"notes":[
            {"start":0.0,"length":1.0,"pitch":60,"articulation":1},
            {"start":0.046875,"length":1.0,"pitch":61,"articulation":2}
        ]}]
    }]);
    let document = empty.with_manifest(manifest).unwrap();
    let timeline =
        MidiTimeline::prepare(&document, &TempoMap::constant(120.0).unwrap(), 48_000).unwrap();
    let mut player = timeline.new_player();
    player.queue_slot(&timeline, 0, 0).unwrap();
    let mut events = Vec::new();
    for (start, frames, audible) in [(0, 512, true), (512, 256, false), (768, 512, true)] {
        player.set_articulation_enabled(0, audible);
        player
            .process(&timeline, frames, |event| {
                events.push((start + u64::from(event.frame_offset), event));
            })
            .unwrap();
    }
    assert_eq!(
        switches(&events, 24),
        [(0, true, 0), (512, false, 0), (1125, true, 0)]
    );
    assert!(
        player
            .active_slot_position(&timeline, 0)
            .is_some_and(|beat| (beat - 1280.0 / 24_000.0).abs() < 1e-9)
    );
}
