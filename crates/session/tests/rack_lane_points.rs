// SPDX-License-Identifier: AGPL-3.0-only
// Points of a lane go by its index alone, whatever holds its device:
// EngineAutomationWrite.cpp:708-743 at Nota ea4778c2.

use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackReadBudget, RackState};
use ndms_session::{AutomationBreakpoint, Command, ProjectSession};
use serde_json::{Value, json};

const UTILITY: i32 = 4;
const TRANSPOSE: i32 = 2;

fn rack(kind: RackKind) -> RackState {
    let mut rack = RackState::empty(kind);
    let mut chain = Chain {
        trigger: if kind == RackKind::Drum { 60 } else { -1 },
        ..Default::default()
    };
    if kind != RackKind::Midi {
        chain.effects = vec![
            Child {
                kind: UTILITY,
                ..Default::default()
            },
            Child {
                kind: -1,
                plugin_id: "7".into(),
                bypassed: true,
                ..Default::default()
            },
        ];
    }
    // The engine plays no MIDI effect on a drum pad yet.
    if matches!(kind, RackKind::Instrument | RackKind::Midi) {
        chain.midi = vec![Child {
            kind: TRANSPOSE,
            params: vec![0., 0., 0.],
            ..Default::default()
        }];
    }
    if matches!(kind, RackKind::Instrument | RackKind::Drum) {
        chain.instrument.kind = 0;
    }
    rack.chains.push(chain);
    if kind == RackKind::Instrument {
        let mut pads = RackState::empty(RackKind::Drum);
        pads.chains.push(Chain {
            trigger: 60,
            instrument: Child {
                kind: 0,
                ..Default::default()
            },
            ..Default::default()
        });
        rack.chains.push(Chain {
            instrument: Child {
                kind: 4,
                payload: Payload::Rack(Box::new(pads)),
                ..Default::default()
            },
            ..Default::default()
        });
    }
    rack
}

fn lane(target: i64, host: i64, param: i64, chain: i64, slot: i64, id: Option<&str>) -> Value {
    let mut lane = json!({"target":target,"deviceIndex":host,"paramIndex":param,"chain":chain,
        "slot":slot,"later":7,"points":[]});
    if let Some(id) = id {
        lane["pluginParamId"] = json!(id);
    }
    lane
}

/// An Instrument Rack, a Drum Rack, an Effect Rack and a MIDI Rack, and a master Effect Rack.
fn session(automation: [Value; 4], master: Value) -> ProjectSession {
    let mut document = ProjectDocument::new();
    let mut store = |kind| {
        let (next, reference) = document
            .with_plugin_state(&rack(kind).encode().unwrap())
            .unwrap();
        document = next;
        reference
    };
    let [instrument, drum, audio, midi] = [
        RackKind::Instrument,
        RackKind::Drum,
        RackKind::Audio,
        RackKind::Midi,
    ]
    .map(&mut store);
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"instrument":{"kind":3,"state":instrument}},
        {"type":1,"instrument":{"kind":4,"state":drum}},
        {"type":0,"devices":[{"builtinKind":UTILITY},{"builtinKind":5,"state":audio}]},
        {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":6,"state":midi}]}
    ]);
    for (track, lanes) in automation.into_iter().enumerate() {
        manifest["tracks"][track]["automation"] = lanes;
    }
    manifest["master"]["devices"] = json!([{"builtinKind":5,"state":audio}]);
    manifest["master"]["automation"] = master;
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn point(beat: f64, value: f64) -> AutomationBreakpoint {
    AutomationBreakpoint {
        beat,
        value,
        curve: 0.,
    }
}

fn owner(session: &ProjectSession, track: Option<usize>) -> &Value {
    let manifest = session.document().manifest();
    track.map_or(&manifest["master"], |track| &manifest["tracks"][track])
}

fn write(track: Option<ndms_session::TrackId>, index: usize, points: &[(f64, f64)]) -> Command {
    Command::ReplaceLanePoints {
        track,
        index,
        expected: None,
        points: points.iter().map(|&(b, v)| point(b, v)).collect(),
    }
}

#[test]
fn f2215_every_built_in_rack_child_lane_takes_points_by_index() {
    let flat = json!({"target":2,"deviceIndex":1,"paramIndex":0,"points":[]});
    let mut session = session(
        [
            json!([
                lane(2, -1, 0, 0, 0, None),
                lane(4, -1, 2, 0, -1000, None),
                lane(3, -1, -1, 0, -1, Some("cutoff")),
                lane(3, -1, -1, 1, -1, Some("macro1")),
            ]),
            json!([
                lane(2, -1, 0, 0, 0, None),
                lane(3, -1, -1, 0, -1, Some("cutoff")),
            ]),
            json!([lane(2, 1, 0, 0, 0, None), flat]),
            json!([lane(4, -1000, 2, 0, -1000, None)]),
        ],
        json!([lane(2, 0, 0, 0, 0, None)]),
    );
    for (track, count) in [
        (Some(0), 4),
        (Some(1), 2),
        (Some(2), 1),
        (Some(3), 1),
        (None, 1),
    ] {
        let id = track.map(|track| session.track_id(track).unwrap());
        let ranges = session.rack_lane_ranges(id, &mut RackReadBudget::default());
        assert_eq!(
            ranges.keys().copied().collect::<Vec<_>>(),
            (0..count).collect::<Vec<_>>()
        );
        for index in 0..count {
            let before = session.document().manifest().clone();
            let mut expected = owner(&session, track)["automation"].clone();
            session
                .apply(
                    session.stamp(),
                    &[write(
                        id,
                        index,
                        &[(4., 1.), (0., 0.), (2., 0.25), (2., 0.75)],
                    )],
                )
                .unwrap();
            expected[index]["points"] = json!([
                {"beat":0.0,"value":0.0,"curve":0.0}, {"beat":2.0,"value":0.25,"curve":0.0},
                {"beat":2.0,"value":0.75,"curve":0.0}, {"beat":4.0,"value":1.0,"curve":0.0}
            ]);
            assert_eq!(owner(&session, track)["automation"], expected);
            let written = session.document().manifest().clone();
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &before);
            session.redo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &written);
            session
                .apply(session.stamp(), &[write(id, index, &[])])
                .unwrap();
            assert_eq!(
                owner(&session, track)["automation"][index]["points"],
                json!([])
            );
        }
    }
}

#[test]
fn f2215_a_plug_in_a_suppressed_lane_and_a_missing_child_stay_refused() {
    let mut suppressed = lane(4, -1, 2, 0, -1000, None);
    suppressed["suppressRead"] = json!(true);
    let mut session = session(
        [
            json!([
                lane(3, -1, -1, 0, 1, Some("1")),
                suppressed,
                lane(2, -1, 0, 4, 0, None),
                lane(2, -1, 0, 0, 9, None),
                lane(2, -100_001, 0, 0, 0, None),
                lane(3, -1, -1, 0, -1, Some("absent")),
                lane(2, 0, 0, 0, 0, None),
                json!({"target":0,"points":[]}),
                lane(4, -1, 2, 0, -1000, None),
            ]),
            json!([]),
            json!([]),
            json!([]),
        ],
        json!([]),
    );
    let track = session.track_id(0);
    let before = session.document().manifest().clone();
    let ranges = session.rack_lane_ranges(track, &mut RackReadBudget::default());
    assert_eq!(ranges.into_keys().collect::<Vec<_>>(), [8]);
    for index in (0..8).chain([9]) {
        let edit = write(track, index, &[(0., 0.5)]);
        assert!(session.apply(session.stamp(), &[edit]).is_err(), "{index}");
    }
    // A value outside the range of the control, and a lane that is not the expected one.
    assert!(
        session
            .apply(session.stamp(), &[write(track, 8, &[(0., 99.)])])
            .is_err()
    );
    let moved = Command::ReplaceLanePoints {
        track,
        index: 8,
        expected: Some([4, -1, 1, 0, -1000]),
        points: Vec::new(),
    };
    assert!(session.apply(session.stamp(), &[moved]).is_err());
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn f2215_the_engine_prepares_the_written_lanes() {
    let mut session = session(
        [
            json!([
                lane(4, -1, 2, 0, -1000, None),
                lane(3, -1, -1, 0, -1, Some("cutoff")),
                lane(3, -1, -1, 1, -1, Some("macro1")),
            ]),
            json!([lane(3, -1, -1, 0, -1, Some("cutoff"))]),
            json!([lane(2, 1, 0, 0, 0, None)]),
            json!([lane(4, -1000, 2, 0, -1000, None)]),
        ],
        json!([lane(2, 0, 0, 0, 0, None)]),
    );
    let lanes = [
        (Some(0), 3),
        (Some(1), 1),
        (Some(2), 1),
        (Some(3), 1),
        (None, 1),
    ];
    let commands: Vec<_> = lanes
        .into_iter()
        .flat_map(|(track, count)| (0..count).map(move |index| (track, index)))
        .map(|(track, index)| {
            let track = track.map(|track| session.track_id(track).unwrap());
            write(track, index, &[(0., 0.), (1., 1.)])
        })
        .collect();
    session.apply(session.stamp(), &commands).unwrap();
    ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
}
