// SPDX-License-Identifier: AGPL-3.0-only
//! One link that cannot move its control must not keep the song from playing. Nota skips it
//! alone: Device.h:117, RackState.cpp:405, RenderLiveMidi.cpp:211 and
//! RenderParameterAutomation.cpp:90.

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, MacroMapping, Payload, RackKind, RackState};
use serde_json::{Value, json};

const RATE: u32 = 48_000;

/// One held chord on a synth, with the given fields added to its track.
fn song(track: Value) -> ProjectDocument {
    song_in(ProjectDocument::new(), track)
}

fn song_in(document: ProjectDocument, track: Value) -> ProjectDocument {
    let mut base = json!({
        "type":1, "volume":1.0, "instrument":{"kind":0},
        "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
            {"pitch":57,"start":0,"length":0.2,"velocity":0.8}
        ]}]
    });
    base.as_object_mut()
        .unwrap()
        .extend(track.as_object().unwrap().clone());
    document
        .with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},"tracks":[base]}))
        .unwrap()
}

fn with_rack(rack: &RackState) -> (ProjectDocument, String) {
    ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap()
}

fn render(document: &ProjectDocument) -> (Vec<[f32; 2]>, Vec<String>) {
    let mut renderer = Renderer::prepare(document, RATE).unwrap();
    let notices = renderer.skipped_controls().to_vec();
    (renderer.render(12_288, 128).unwrap().frames, notices)
}

/// The song plays as if only the bad link were missing, and one notice names that link.
fn skips(bad: &ProjectDocument, without: &ProjectDocument, notice: &str) {
    let (plain, quiet) = render(without);
    assert!(plain.iter().any(|frame| frame[0].abs() > 0.001));
    assert_eq!(quiet, [""; 0]);
    let (played, notices) = render(bad);
    assert_eq!(notices, [notice]);
    assert_eq!(played, plain, "{notice}");
}

fn ramp(address: Value, from: f64, to: f64) -> Value {
    let mut lane = address;
    lane["points"] = json!([{"beat":0,"value":from},{"beat":0.4,"value":to}]);
    lane
}

fn rack_of(kind: RackKind, chain: Chain, mappings: Vec<MacroMapping>) -> RackState {
    let mut rack = RackState::empty(kind);
    rack.chains.push(chain);
    rack.mappings = mappings;
    rack
}

fn link(device: i32, parameter: i32) -> MacroMapping {
    MacroMapping {
        macro_index: 0,
        chain: 0,
        device,
        parameter,
        min: 0.0,
        max: 1.0,
        curve: 0,
    }
}

fn effect(kind: i32) -> Child {
    Child {
        kind,
        ..Child::default()
    }
}

#[test]
fn a_lane_on_a_latency_control_is_skipped_beside_a_lane_that_plays() {
    for (kind, parameter, value) in [
        (0, 64, 2.0),
        (0, 65, 3.0),
        (4, 15, 1.0),
        (13, 135, 1.0),
        (27, 22, 2.0),
        (27, 28, 1.0),
        (27, 31, 1.0),
        (29, 4, 1.0),
        (29, 5, 1.0),
    ] {
        let info = &ndms_effects::builtin_parameters(kind).unwrap()[parameter];
        let volume = ramp(json!({"target":0}), 1.0, 0.25);
        let lane = ramp(
            json!({"target":2,"deviceIndex":0,"paramIndex":parameter}),
            f64::from(info.default),
            value,
        );
        let devices = json!([{"builtinKind":kind}]);
        skips(
            &song(json!({"devices":devices,"automation":[lane, volume]})),
            &song(json!({"devices":devices,"automation":[volume]})),
            &format!(
                "Track 1, insert 1: {} does not move during playback. Its automation was skipped.",
                info.name
            ),
        );
    }
}

#[test]
fn a_lane_past_the_last_control_is_skipped() {
    let devices = json!([{"builtinKind":4}]);
    let lane = ramp(
        json!({"target":2,"deviceIndex":0,"paramIndex":900}),
        0.0,
        1.0,
    );
    skips(
        &song(json!({"devices":devices,"automation":[lane]})),
        &song(json!({"devices":devices})),
        "Track 1, insert 1: Parameter 901 does not move during playback. \
         Its automation was skipped.",
    );
}

#[test]
fn an_audio_rack_plays_its_other_links_and_lanes() {
    // Chain gain and EQ Linear Quality share Macro 1. The chain has only one insert.
    let chain = Chain {
        effects: vec![effect(0)],
        ..Chain::default()
    };
    let mut good = rack_of(RackKind::Audio, chain.clone(), vec![link(-2, 0)]);
    good.macro_values[0] = 1.0;
    let quality = MacroMapping {
        max: 3.0,
        ..link(0, 65)
    };
    let mut bad = rack_of(
        RackKind::Audio,
        chain,
        vec![quality, link(-2, 0), link(4, 0), link(-1, 0)],
    );
    bad.macro_values[0] = 1.0;
    let macro_lane = ramp(
        json!({"target":3,"deviceIndex":0,"pluginParamId":"macro1"}),
        1.0,
        0.25,
    );
    let song = |rack: &RackState, lanes: Value| {
        let (document, state) = with_rack(rack);
        song_in(
            document,
            json!({"devices":[{"builtinKind":5,"state":state}],"automation":lanes}),
        )
    };
    skips(
        &song(&bad, json!([macro_lane])),
        &song(&good, json!([macro_lane])),
        "Track 1, insert 1: Linear Quality does not move during playback. \
         Its Macro 1 link was skipped.",
    );
    assert_ne!(
        render(&song(&good, json!([macro_lane]))).0,
        render(&song(&good, json!([]))).0
    );
    let child = |slot, parameter| {
        ramp(
            json!({"target":2,"deviceIndex":0,"chain":0,"slot":slot,"paramIndex":parameter}),
            0.0,
            3.0,
        )
    };
    skips(
        &song(&good, json!([child(0, 65)])),
        &song(&good, json!([])),
        "Track 1, insert 1: Linear Quality does not move during playback. \
         Its automation was skipped.",
    );
    // A lane whose device left the rack stays in the song without a word, as in Nota.
    let (dormant, notices) = render(&song(&good, json!([child(3, 0)])));
    assert_eq!(notices, [""; 0]);
    assert_eq!(dormant, render(&song(&good, json!([]))).0);
}

#[test]
fn an_instrument_rack_macro_moves_its_other_targets() {
    let chain = Chain {
        instrument: effect(0),
        effects: vec![effect(4)],
        ..Chain::default()
    };
    let song = |mappings: Vec<MacroMapping>, value: f32| {
        let mut rack = rack_of(RackKind::Instrument, chain.clone(), mappings);
        rack.macro_values[0] = value;
        let (document, state) = with_rack(&rack);
        song_in(
            document,
            json!({
                "instrument":{"kind":3,"state":state},
                "automation":[ramp(
                    json!({"target":3,"deviceIndex":-1,"pluginParamId":"macro1"}), 1.0, 0.2
                )]
            }),
        )
    };
    let limit = link(0, 15);
    let good = song(vec![link(-2, 0)], 1.0);
    skips(
        &song(vec![limit, link(-2, 0), link(-3, 0)], 1.0),
        &good,
        "Track 1: TP Limit does not move during playback. Its Macro 1 link was skipped.",
    );
    assert_ne!(render(&good).0, render(&song(vec![], 1.0)).0);
}

#[test]
fn a_built_in_effect_lane_inside_a_rack_does_not_stop_the_song() {
    let rack = rack_of(
        RackKind::Instrument,
        Chain {
            instrument: effect(0),
            effects: vec![effect(0)],
            ..Chain::default()
        },
        vec![],
    );
    let (document, state) = with_rack(&rack);
    let song = |lanes: Value| {
        song_in(
            document.clone(),
            json!({"instrument":{"kind":3,"state":state},"automation":lanes}),
        )
    };
    let lane = ramp(
        json!({"target":2,"deviceIndex":-1,"chain":0,"slot":0,"paramIndex":65}),
        0.0,
        3.0,
    );
    skips(
        &song(json!([lane])),
        &song(json!([])),
        "Track 1, chain 1: Linear Quality does not move during playback. Its automation was skipped.",
    );
}

#[test]
fn card_pages_and_retired_midi_controls_are_skipped() {
    let arp = json!([{"kind":0}]);
    let view = ndms_midi_effects::MidiEffectKind::Arpeggiator;
    let view = (0..view.param_count())
        .find(|&index| view.param(index).unwrap().name == "View")
        .unwrap();
    let lane = |parameter: usize| {
        ramp(
            json!({"target":4,"deviceIndex":0,"paramIndex":parameter}),
            0.0,
            1.0,
        )
    };
    let gate = ramp(json!({"target":4,"deviceIndex":0,"paramIndex":3}), 0.5, 1.0);
    for (parameter, name) in [(view, "View"), (400, "Parameter 401")] {
        skips(
            &song(json!({"midiEffects":arp,"automation":[lane(parameter), gate]})),
            &song(json!({"midiEffects":arp,"automation":[gate]})),
            &format!(
                "Track 1, MIDI effect 1: {name} does not move during playback. \
                 Its automation was skipped."
            ),
        );
    }

    let midi_rack = |device: i32| {
        let chain = Chain {
            midi: vec![effect(2)],
            ..Chain::default()
        };
        let transpose = MacroMapping {
            max: 12.0,
            ..link(-1000, 2)
        };
        let bad = MacroMapping {
            parameter: 90,
            ..transpose
        };
        rack_of(
            RackKind::Midi,
            chain,
            vec![transpose, MacroMapping { device, ..bad }],
        )
    };
    let macro_lane = ramp(json!({"target":4,"deviceIndex":0,"paramIndex":0}), 0.0, 1.0);
    let mut heard = Vec::new();
    for device in [-1000, -1004] {
        let (document, state) = with_rack(&midi_rack(device));
        let (frames, notices) = render(&song_in(
            document,
            json!({"midiEffects":[{"kind":6,"state":state}],"automation":[macro_lane]}),
        ));
        assert_eq!(notices, [""; 0]);
        heard.push(frames);
    }
    assert_eq!(heard[0], heard[1]);
}

#[test]
fn a_controller_route_without_a_moving_target_is_skipped() {
    let arp = |target: Value| {
        let mut arp = json!({"kind":0,"ccDepth":1.0});
        arp.as_object_mut()
            .unwrap()
            .extend(target.as_object().unwrap().clone());
        json!([arp])
    };
    let devices = json!([{"builtinKind":0},{"builtinKind":4}]);
    let plain = song(json!({"midiEffects":arp(json!({})),"devices":devices}));
    for (target, notice) in [
        (
            json!({"ccDestDevice":0,"ccDestParam":65}),
            "Track 1, CC target insert 1: Linear Quality does not move during playback. \
             Its CC link was skipped.",
        ),
        (
            json!({"ccDestDevice":1,"ccDestParam":70}),
            "Track 1, CC target insert 2: Parameter 71 does not move during playback. \
             Its CC link was skipped.",
        ),
        (
            json!({"ccDestDevice":-1,"ccDestChain":0,"ccDestSlot":2,"ccDestParam":0}),
            "Track 1: a CC link was skipped because its device is missing.",
        ),
    ] {
        skips(
            &song(json!({"midiEffects":arp(target),"devices":devices})),
            &plain,
            notice,
        );
    }
}

#[test]
fn a_twin_page_lane_is_skipped_beside_a_patch_lane() {
    let step = |id: &str, to: f64| {
        ramp(
            json!({"target":3,"deviceIndex":-1,"pluginParamId":id}),
            0.5,
            to,
        )
    };
    let twin = |lanes: Value| song(json!({"instrument":{"kind":18},"automation":lanes}));
    let cutoff = step("lo.a.ldcut", 0.9);
    skips(
        &twin(json!([step("view", 1.0), cutoff])),
        &twin(json!([cutoff])),
        "Track 1: view does not move during playback. Its automation was skipped.",
    );

    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument: Child {
            kind: 18,
            payload: Payload::Bytes(Vec::new()),
            ..Child::default()
        },
        ..Chain::default()
    });
    let (document, state) = with_rack(&rack);
    let song = |lanes: Value| {
        song_in(
            document.clone(),
            json!({"instrument":{"kind":3,"state":state},"automation":lanes}),
        )
    };
    let mut view = step("view", 1.0);
    view["chain"] = json!(0);
    view["slot"] = json!(-1);
    skips(
        &song(json!([view])),
        &song(json!([])),
        "Track 1: view does not move during playback. Its automation was skipped.",
    );
}
