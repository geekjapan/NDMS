// SPDX-License-Identifier: AGPL-3.0-only

use super::{
    Chain, Child, Payload, ProjectDocument, RATE, RackKind, RackState, Renderer, Value, json, note,
    tap,
};

const FRAMES: usize = 3000;

#[derive(Clone, Copy, Debug)]
enum Route {
    Direct,
    Chain,
    Pad,
}

fn song(kind: i32, route: Route, params: Option<&[f32]>, extra: Value) -> ProjectDocument {
    let state: Vec<u8> = params
        .into_iter()
        .flatten()
        .flat_map(|p| p.to_le_bytes())
        .collect();
    let mut child = Child {
        kind,
        payload: Payload::Bytes(state.clone()),
        ..Child::default()
    };
    let (kind, bytes) = match route {
        Route::Direct => (kind, state),
        Route::Chain | Route::Pad => {
            if matches!(route, Route::Pad) {
                let mut drum = RackState::empty(RackKind::Drum);
                drum.chains.push(Chain {
                    trigger: 60,
                    instrument: child,
                    ..Chain::default()
                });
                child = Child {
                    kind: 4,
                    payload: Payload::Rack(Box::new(drum)),
                    ..Child::default()
                };
            }
            let mut host = RackState::empty(RackKind::Instrument);
            host.chains.push(Chain {
                instrument: child,
                ..Chain::default()
            });
            (3, host.encode().unwrap())
        }
    };
    let mut doc = ProjectDocument::new();
    let mut instrument = json!({"kind":kind});
    if !bytes.is_empty() {
        let (saved, state) = doc.with_plugin_state(&bytes).unwrap();
        doc = saved;
        instrument["state"] = json!(state);
    }
    let mut track = json!({"type":1, "instrument":instrument,
        "midiClips":[{"startBeat":0,"lengthBeats":0.25,"notes":[note(60,127,0,2400)]}]});
    for (key, value) in extra.as_object().unwrap() {
        track[key] = value.clone();
    }
    doc.with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},"tracks":[track]}))
        .unwrap()
}

fn cable(route: Route, parameter: usize, modulator: Value) -> Value {
    let mut link = json!({"source":0,"targetKind":1,"device":-1,"param":parameter});
    if !matches!(route, Route::Direct) {
        link["targetChain"] = json!(0);
        link["targetSlot"] = json!(-1);
    }
    if matches!(route, Route::Pad) {
        link["device"] = json!(-100_000);
    }
    json!({"modulators":[modulator], "cvLinks":[link]})
}

fn constant(value: f32) -> Value {
    json!({"id":0,"kind":4,"depth":value})
}

// The original accepts every instrument control except the saved card size.
#[test]
fn a_constant_cable_matches_a_constant_lane_on_every_instrument_control() {
    for registration in ndms_instruments::REGISTRATIONS {
        let kind = registration.kind;
        for (index, parameter) in registration.parameters.iter().enumerate() {
            let Some(id) = ndms_instruments::named_automation_parameter(kind, index) else {
                continue;
            };
            let value = if parameter.default >= 0.5 { 0.25 } else { 0.75 };
            let lane = song(
                kind,
                Route::Direct,
                None,
                json!({"automation":[{"target":3,"deviceIndex":-1,"pluginParamId":id,
                    "points":[{"beat":0,"value":value}]}]}),
            );
            let wired = song(
                kind,
                Route::Direct,
                None,
                cable(Route::Direct, index, constant(value)),
            );
            let mut renderer = Renderer::prepare(&wired, RATE)
                .unwrap_or_else(|error| panic!("kind {kind} {id}: {error}"));
            let mut heard = vec![[0.; 2]; FRAMES];
            renderer.process(&mut heard);
            let mut expected = vec![[0.; 2]; FRAMES];
            Renderer::prepare(&lane, RATE)
                .unwrap()
                .process(&mut expected);
            assert!(heard == expected, "kind {kind} {id}");
        }
    }
}

#[test]
fn cables_reach_every_grain_aurora_bass_and_physical_control_inside_racks() {
    for kind in [2, 5, 7, 10] {
        let registration = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == kind)
            .unwrap();
        for (index, parameter) in registration.parameters.iter().enumerate() {
            let value = if parameter.default >= 0.5 { 0.25 } else { 0.75 };
            let render = |route| {
                tap(
                    &song(kind, route, None, cable(route, index, constant(value))),
                    0,
                    FRAMES,
                    128,
                )
            };
            let direct = render(Route::Direct);
            for route in [Route::Chain, Route::Pad] {
                assert!(
                    render(route)
                        .iter()
                        .flatten()
                        .zip(direct.iter().flatten())
                        .all(|(a, b)| (a - b).abs() < 2e-6),
                    "{route:?} {kind} {}",
                    parameter.id
                );
            }
        }
    }
}

#[test]
fn an_lfo_on_a_release_reserves_the_longest_tail_it_can_reach() {
    for (kind, id) in [
        (10, "release"),
        (5, "release"),
        (7, "release"),
        (2, "noteoff"),
    ] {
        let registration = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|entry| entry.kind == kind)
            .unwrap();
        let index = registration
            .parameters
            .iter()
            .position(|p| p.id == id)
            .unwrap();
        // Physical's Note Off shortens the release as it rises.
        let [short, long] = if kind == 2 { [1., 0.4] } else { [0., 0.6] };
        let mut params: Vec<f32> = registration.parameters.iter().map(|p| p.default).collect();
        params[index] = short;
        let lane = |points| json!({"automation":[{"target":3,"deviceIndex":-1,"pluginParamId":id,"points":points}]});
        for route in [Route::Direct, Route::Chain, Route::Pad] {
            let duration = |extra| {
                Renderer::prepare(&song(kind, route, Some(&params), extra), RATE)
                    .unwrap()
                    .duration_frames()
            };
            let plain = duration(json!({}));
            let lfo = json!({"id":0,"kind":0,"depth":0.6,"tempoSync":false,"rateHz":3.0});
            let wired = duration(cable(route, index, lfo));
            let reference = Renderer::prepare(
                &song(
                    kind,
                    Route::Direct,
                    Some(&params),
                    lane(json!([{"beat":0,"value":short},{"beat":0.1,"value":long}])),
                ),
                RATE,
            )
            .unwrap()
            .duration_frames();
            assert!(plain < reference, "{kind} {route:?}: {plain} / {reference}");
            assert!(
                wired >= reference,
                "{kind} {route:?}: {wired} / {reference}"
            );
        }
    }
}
