// SPDX-License-Identifier: AGPL-3.0-only

//! EngineCvTopology.cpp 70-85 (ea4778c2): every instrument parameter except the one with
//! the ID "view", and every MIDI effect parameter except the one named "View", is a CV input.
//! An effect plays a cable to every parameter but a latency setting (Device.h:112).

use ndms_engine::Renderer;
use ndms_instruments::REGISTRATIONS;
use ndms_midi_effects::MidiEffectKind;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, MacroMapping, RackKind, RackState};
use serde_json::{Value, json};

const RATE: u32 = 48_000;
/// 32768 frames to a beat, so 64-frame control ticks fall on exact beats.
const BPM: f64 = 87.890_625;
const BEAT: f64 = 32_768.0;
const HALF: usize = 2048;

fn song(instrument: Value, effects: Value) -> Value {
    json!({
        "formatVersion":39,
        "transport":{"bpm":BPM},
        "tracks":[{"type":1,"instrument":instrument,"midiEffects":effects,"automation":[],
            "midiClips":[{"startBeat":0,"lengthBeats":0.5,"notes":[
                {"pitch":57,"start":0.01,"length":0.2,"velocity":0.8},
                {"pitch":64,"start":0.07,"length":0.3,"velocity":0.7}
            ]}]
        }]
    })
}

/// A square LFO that starts high and flips every `HALF` frames.
fn square(manifest: &mut Value, mut link: Value) {
    manifest["tracks"][0]["modulators"] = json!([
        {"id":5,"kind":0,"waveform":3,"tempoSync":true,"rateSyncBeats":2.0 * HALF as f64 / BEAT}
    ]);
    link["source"] = json!(5);
    manifest["tracks"][0]["cvLinks"] = json!([link]);
}

/// The same steps as an automation lane.
fn steps(mut lane: Value, [low, high]: [f32; 2]) -> Value {
    let mut points = vec![json!({"beat":0,"value":high})];
    for i in 1..12 {
        let beat = (i * HALF) as f64 / BEAT;
        let [from, to] = if i % 2 == 1 { [high, low] } else { [low, high] };
        points.push(json!({"beat":beat,"value":from}));
        points.push(json!({"beat":beat,"value":to}));
    }
    lane["points"] = json!(points);
    lane
}

fn open(manifest: Value) -> ProjectDocument {
    ProjectDocument::new().with_manifest(manifest).unwrap()
}

fn render(doc: &ProjectDocument, block: usize) -> Vec<[f32; 2]> {
    let mut renderer = Renderer::prepare(doc, RATE).unwrap();
    let mut pcm = vec![[0.0; 2]; 20 * 1024];
    for chunk in pcm.chunks_mut(block) {
        renderer.process(chunk);
    }
    assert!(!renderer.faulted());
    pcm
}

fn duration(doc: &ProjectDocument) -> u64 {
    Renderer::prepare(doc, RATE).unwrap().duration_frames()
}

#[test]
fn instrument_cv_plays_like_a_lane_with_the_same_steps() {
    for (kind, id) in [
        (0, "cutoff"),
        (2, "volume"),
        (5, "position"),
        (6, "fil1reso"),
        (7, "filfreq"),
        (9, "volume"),
        (10, "volume"),
        (12, "volume"),
        (13, "volume"),
        (14, "volume"),
        (15, "volume"),
        (16, "drive"),
    ] {
        let instrument = REGISTRATIONS.iter().find(|row| row.kind == kind).unwrap();
        let Some(index) = instrument.parameters.iter().position(|row| row.id == id) else {
            let ids: Vec<_> = instrument.parameters.iter().map(|row| row.id).collect();
            panic!("{kind} has no {id}: {ids:?}");
        };
        let dry = song(json!({"kind":kind}), json!([]));
        let mut cv = dry.clone();
        square(
            &mut cv,
            json!({"targetKind":1,"device":-1,"param":index,"base":0.5,"depth":0.25}),
        );
        let mut lane = dry.clone();
        lane["tracks"][0]["automation"] = json!([steps(
            json!({"target":3,"deviceIndex":-1,"pluginParamId":id}),
            [0.25, 0.75],
        )]);
        let [dry, cv, lane] = [dry, cv, lane].map(open);
        // Monolith settles its controls once per block, so compare control ticks with ticks.
        let expected = render(&lane, 64);
        assert!(expected != render(&dry, 64), "{kind}/{id}");
        for block in [64, 512] {
            assert!(render(&cv, block) == expected, "{kind}/{id}, block {block}");
        }
        assert!(duration(&cv) >= duration(&lane), "{kind}/{id}");
    }
}

#[test]
fn midi_effect_cv_plays_like_a_lane_with_the_same_steps() {
    for (slot, kind) in MidiEffectKind::ALL.into_iter().enumerate() {
        let mut heard = 0;
        for index in 0..kind.param_count() {
            let info = kind.param(index).unwrap();
            // One slot of each Arpeggiator lane is enough here.
            if info.name == "View"
                || (kind == MidiEffectKind::Arpeggiator
                    && (13..125).contains(&index)
                    && (index - 13) % 16 != 1)
            {
                continue;
            }
            let dry = song(json!({"kind":0}), json!([{"kind":slot}]));
            let mut cv = dry.clone();
            // Override reaches both ends of the parameter's own range.
            square(
                &mut cv,
                json!({"targetKind":2,"device":0,"param":index,"mode":2}),
            );
            let mut lane = dry.clone();
            lane["tracks"][0]["automation"] = json!([steps(
                json!({"target":4,"deviceIndex":0,"paramIndex":index}),
                [info.min, info.max],
            )]);
            let [dry, cv, lane] = [dry, cv, lane].map(open);
            let expected = render(&lane, 256);
            heard += usize::from(expected != render(&dry, 256));
            for block in [64, 512] {
                assert!(render(&cv, block) == expected, "{kind:?}/{}", info.name);
            }
            assert_eq!(duration(&cv), duration(&lane), "{kind:?}/{}", info.name);
        }
        assert!(heard > 2, "{kind:?}: {heard}");
    }
}

/// Nota has no automatic song end. A held arpeggio plays until the user stops it.
#[test]
fn a_held_arpeggio_plays_without_an_automatic_end() {
    let hold = 8;
    let free = song(json!({"kind":0}), json!([{"kind":0}]));
    let mut cv = free.clone();
    square(
        &mut cv,
        json!({"targetKind":2,"device":0,"param":hold,"mode":2}),
    );
    let mut params = ndms_midi_effects::parameter_values(&json!({"kind":0})).unwrap();
    params[hold] = 1.0;
    let held = song(json!({"kind":0}), json!([{"kind":0,"params":params}]));
    for doc in [cv, held].map(open) {
        assert_eq!(duration(&doc), u64::MAX);
        assert!(render(&doc, 256).iter().flatten().any(|v| v.abs() > 0.01));
    }
    assert!(duration(&open(free)) < u64::from(RATE) * 60);
}

#[test]
fn rack_macros_carry_cv_to_their_midi_children_and_instruments() {
    for kind in [RackKind::Midi, RackKind::Instrument] {
        let mut rack = RackState::empty(kind);
        rack.thru = false;
        rack.mappings = vec![
            MacroMapping {
                macro_index: 0,
                chain: 0,
                device: -1000,
                parameter: 3,
                min: 0.1,
                max: 1.5,
                curve: 1,
            },
            MacroMapping {
                macro_index: 0,
                chain: 0,
                device: -1001,
                parameter: 6,
                min: 0.0,
                max: 80.0,
                curve: 1,
            },
        ];
        let child = |kind| Child {
            kind,
            ..Child::default()
        };
        let mut chain = Chain {
            midi: vec![child(0), child(1)],
            ..Chain::default()
        };
        if kind == RackKind::Instrument {
            chain.instrument.kind = 6;
            rack.mappings.push(MacroMapping {
                macro_index: 0,
                chain: 0,
                device: -1,
                parameter: 22,
                min: 0.2,
                max: 0.9,
                curve: 1,
            });
        }
        rack.chains.push(chain);
        let (doc, state) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let state = |kind| json!({"kind":kind,"state":state});
        let (base, link, lane) = if kind == RackKind::Midi {
            (
                song(json!({"kind":0}), json!([state(6)])),
                json!({"targetKind":2,"device":0}),
                json!({"target":4,"deviceIndex":0,"paramIndex":0}),
            )
        } else {
            (
                song(state(3), json!([])),
                json!({"targetKind":1,"device":-1}),
                json!({"target":3,"deviceIndex":-1,"paramIndex":-1,"pluginParamId":"macro1"}),
            )
        };
        // The macro itself, then a MIDI child's own parameter.
        let mut child = link.clone();
        child["targetKind"] = json!(2);
        child["device"] = json!(if kind == RackKind::Midi { -1000 } else { -1 });
        child["targetChain"] = json!(0);
        child["targetSlot"] = json!(-1001);
        let mut child_lane = json!({"target":4,"paramIndex":6,"chain":0,"slot":-1001});
        child_lane["deviceIndex"] = child["device"].clone();
        for (mut link, lane, param, range) in [
            (link, lane, 0, [0.0, 1.0]),
            (child, child_lane, 6, [0.0, 100.0]),
        ] {
            link["param"] = json!(param);
            link["mode"] = json!(2);
            let mut cv = base.clone();
            square(&mut cv, link);
            let mut automated = base.clone();
            automated["tracks"][0]["automation"] = json!([steps(lane, range)]);
            let [cv, automated] = [cv, automated].map(|row| doc.with_manifest(row).unwrap());
            let expected = render(&automated, 256);
            assert!(expected != render(&doc.with_manifest(base.clone()).unwrap(), 256));
            assert!(render(&cv, 97) == expected, "{kind:?}, parameter {param}");
            assert_eq!(duration(&cv), duration(&automated), "{kind:?}/{param}");
        }
    }
}

/// The automatic length must cover the longest release a cable can select.
#[test]
fn cv_reserves_the_tail_of_a_lane_over_the_same_range() {
    for instrument in REGISTRATIONS {
        for (index, parameter) in instrument.parameters.iter().enumerate() {
            if parameter.id == "view" || (instrument.kind == 18 && index % 50 != 0) {
                continue;
            }
            let dry = song(json!({"kind":instrument.kind}), json!([]));
            let mut cv = dry.clone();
            square(
                &mut cv,
                json!({"targetKind":1,"device":-1,"param":index,"base":0.5,"depth":0.5}),
            );
            let mut lane = dry;
            lane["tracks"][0]["automation"] = json!([steps(
                json!({"target":3,"deviceIndex":-1,"pluginParamId":parameter.id}),
                [0.0, 1.0],
            )]);
            let [cv, lane] = [cv, lane].map(|row| duration(&open(row)));
            assert!(
                cv >= lane && (cv == u64::MAX || cv <= lane * 2),
                "{}/{}: {cv} against {lane}",
                instrument.kind,
                parameter.id
            );
        }
    }
}

/// Device.h:112 and its overrides: these change the latency, so no cable moves them.
const LATENCY: [(u32, &[usize]); 5] = [
    (0, &[64, 65]),
    (4, &[15]),
    (13, &[135]),
    (27, &[22, 28, 31]),
    (29, &[4, 5]),
];

fn effect(kind: u32, links: &Value) -> ProjectDocument {
    let mut manifest = song(json!({"kind":0}), json!([]));
    let track = &mut manifest["tracks"][0];
    track["devices"] = json!([{"builtinKind":kind}]);
    track["modulators"] = json!([
        {"id":5,"kind":0,"waveform":3,"tempoSync":true,"rateSyncBeats":2.0 * HALF as f64 / BEAT}
    ]);
    track["cvLinks"] = links.clone();
    open(manifest)
}

#[test]
fn every_effect_control_but_a_latency_setting_takes_a_cable() {
    for kind in (0..=30).filter(|&kind| kind != 5 && ndms_effects::builtin_is_supported(kind)) {
        let fixed = LATENCY
            .iter()
            .find(|row| row.0 == kind)
            .map_or(&[][..], |row| row.1);
        let controls = ndms_effects::builtin_parameters(kind).unwrap();
        // Pattern Out carries a signal out of Shutter.
        let links: Vec<_> = (0..controls.len())
            .filter(|&index| (kind, index) != (19, 27))
            .map(|index| json!({"source":5,"device":0,"param":index,"mode":2}))
            .collect();
        let doc = effect(kind, &json!(links));
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        let expected: Vec<_> = fixed
            .iter()
            .map(|&index| {
                format!(
                    "Track 1, insert 1: {} does not move during playback. Its CV cable was skipped.",
                    controls[index].name
                )
            })
            .collect();
        assert_eq!(renderer.skipped_controls(), expected, "kind {kind}");
        for _ in 0..64 {
            renderer.process(&mut [[0.0; 2]; 128]);
        }
        assert!(!renderer.faulted(), "kind {kind}");
    }
}

#[test]
fn cables_move_the_controls_that_change_a_look_ahead_or_a_display() {
    for (kind, index) in [(0, 57), (1, 7), (14, 5), (14, 7), (18, 7), (21, 6)] {
        let link = json!([{"source":5,"device":0,"param":index,"mode":2}]);
        let info = ndms_effects::builtin_parameters(kind).unwrap()[index];
        let cable = effect(kind, &link);
        let mut lane = effect(kind, &json!([])).manifest().clone();
        lane["tracks"][0]["automation"] = json!([steps(
            json!({"target":2,"deviceIndex":0,"paramIndex":index}),
            [info.minimum, info.maximum],
        )]);
        let still = render(&effect(kind, &json!([])), 64);
        let played = render(&cable, 64);
        assert!(played != still, "{kind}/{} is inert", info.name);
        assert!(played == render(&open(lane), 64), "{kind}/{}", info.name);
    }
}
