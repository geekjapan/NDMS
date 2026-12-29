// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::GraphMap;
use ndms_racks::MacroMapping;

use super::{
    Chain, Child, FPB, HEAP_OPS, Payload, ProjectDocument, RATE, RackKind, RackState, Renderer,
    json, note, tap,
};

fn rack(kind: RackKind, instrument: Child, parameter: i32) -> RackState {
    let mut rack = RackState::empty(kind);
    rack.chains.push(Chain {
        trigger: 60,
        instrument,
        ..Chain::default()
    });
    rack.mappings.push(MacroMapping {
        macro_index: 0,
        chain: 0,
        device: -1,
        parameter,
        min: 1.,
        max: 0.,
        curve: 0,
    });
    rack
}

#[derive(Clone, Copy, Debug)]
enum Route {
    Direct,
    Chain,
    Macro,
    Nested,
}

const ROUTES: [Route; 4] = [Route::Direct, Route::Chain, Route::Macro, Route::Nested];

fn song(route: Route, parameter: usize, lane: Option<&[(u32, f32)]>) -> ProjectDocument {
    let mut params = ndms_instruments::parameter_values(10, None).unwrap();
    params[18] = 0.;
    params[22] = 0.47;
    song_with_patch(route, &params, parameter, lane)
}

fn song_with_patch(
    route: Route,
    params: &[f32],
    parameter: usize,
    lane: Option<&[(u32, f32)]>,
) -> ProjectDocument {
    let initial = params[parameter];
    let state: Vec<u8> = params.iter().flat_map(|p| p.to_le_bytes()).collect();
    let grain = Child {
        kind: 10,
        payload: Payload::Bytes(state.clone()),
        ..Child::default()
    };
    let (kind, bytes) = match route {
        Route::Direct => (10, state),
        Route::Chain | Route::Macro => {
            let mut host = rack(RackKind::Instrument, grain, parameter as i32);
            if matches!(route, Route::Chain) {
                host.mappings.clear();
            }
            host.macro_values[0] = 1. - initial;
            (3, host.encode().unwrap())
        }
        Route::Nested => {
            let mut drum = rack(RackKind::Drum, grain, parameter as i32);
            drum.macro_values[0] = 1. - initial;
            let child = Child {
                kind: 4,
                payload: Payload::Rack(Box::new(drum)),
                ..Child::default()
            };
            let mut host = rack(RackKind::Instrument, child, 0);
            host.macro_values[0] = initial;
            (3, host.encode().unwrap())
        }
    };
    let (doc, state) = ProjectDocument::new().with_plugin_state(&bytes).unwrap();
    let lanes: Vec<_> = lane
        .into_iter()
        .map(|points| {
            let id = match route {
                Route::Macro | Route::Nested => "macro1",
                _ => ndms_instruments::named_automation_parameter(10, parameter).unwrap(),
            };
            let points: Vec<_> = points
                .iter()
                .map(|&(at, v)| {
                    let value = if matches!(route, Route::Macro) {
                        1. - v
                    } else {
                        v
                    };
                    json!({"beat":f64::from(at)/FPB, "value":value})
                })
                .collect();
            let mut lane = json!({"target":3,"deviceIndex":-1,"pluginParamId":id,"points":points});
            if matches!(route, Route::Chain) {
                lane["chain"] = json!(0);
                lane["slot"] = json!(-1);
            }
            lane
        })
        .collect();
    doc.with_manifest(json!({
        "formatVersion":39,"transport":{"bpm":120},
        "tracks":[{"type":1,"instrument":{"kind":kind,"state":state},"automation":lanes,
        "midiClips":[{"startBeat":0,"lengthBeats":0.25,"notes":[note(60,127,0,5400)]}]}]
    }))
    .unwrap()
}

#[test]
fn all_grain_lanes_reach_the_same_held_voice_through_each_route() {
    // Binary fractions stay exact through both reversed macro ranges.
    let mut patch = [0.25; 23];
    patch[11..=13].copy_from_slice(&[0., 0., 0.875]);
    patch[17] = 0.5;
    patch[19] = 0.75;
    patch[20] = 0.5;
    patch[22] = 0.5;
    let mut direct = Vec::new();
    for route in ROUTES {
        let plain = tap(&song_with_patch(route, &patch, 0, None), 0, 6000, 113);
        for (index, &initial) in patch.iter().enumerate() {
            let at = match index {
                15 => 128,
                16 | 17 => 512,
                18 => 5480,
                _ => 1280,
            };
            let value = if initial >= 0.75 { 0.125 } else { 0.75 };
            let step = [(0, initial), (at, initial), (at, value)];
            let doc = song_with_patch(route, &patch, index, Some(&step));
            let edited = tap(&doc, 0, 6000, 73);
            let name = ndms_instruments::named_automation_parameter(10, index).unwrap();
            let mut delta = edited.iter().zip(&plain).map(|(a, b)| (a[0] - b[0]).abs());
            assert!(
                delta.by_ref().take(at as usize).all(|d| d < 1e-6),
                "early {route:?} {name}"
            );
            assert!(delta.any(|d| d > 1e-5), "unchanged {route:?} {name}");
            if matches!(route, Route::Direct) {
                direct.push(edited);
            } else {
                assert!(
                    edited
                        .iter()
                        .flatten()
                        .zip(direct[index].iter().flatten())
                        .all(|(a, b)| (a - b).abs() < 2e-6),
                    "different from direct {route:?} {name}"
                );
            }
        }
    }
}

#[test]
fn position_follows_a_held_note_in_live_offline_and_nested_renders() {
    for route in ROUTES {
        let curve = [(0, 0.3), (1024, 0.3), (4080, 0.7)];
        let doc = song(route, 0, Some(&curve));
        let live = tap(&doc, 0, 6000, 73);
        let mut muted = doc.manifest().clone();
        muted["tracks"][0]["automation"][0]["suppressRead"] = json!(true);
        let plain = tap(&doc.with_manifest(muted).unwrap(), 0, 6000, 128);
        assert!(live[..1024] == plain[..1024], "{route:?}");
        assert!(
            live[2000..5400]
                .iter()
                .zip(&plain[2000..])
                .any(|(a, b)| (a[0] - b[0]).abs() > 0.001),
            "{route:?}"
        );
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        let mut out = vec![[0.; 2]; 6000];
        let mut main = out.clone();
        for (block, tapped) in main.chunks_mut(97).zip(out.chunks_mut(97)) {
            renderer
                .process_offline_track_tap(block, 0, tapped)
                .unwrap();
        }
        assert!(live == out, "offline {route:?}");
        renderer.seek(0);
        renderer.process_track_tap(&mut main, 0, &mut out).unwrap();
        assert!(live == out, "seek {route:?}");
    }
}

#[test]
fn a_release_curve_reserves_the_tail_through_both_macro_levels() {
    for route in ROUTES {
        let before = Renderer::prepare(&song(route, 18, None), RATE)
            .unwrap()
            .duration_frames();
        let mut renderer =
            Renderer::prepare(&song(route, 18, Some(&[(0, 0.), (4900, 0.68)])), RATE).unwrap();
        let end = renderer.duration_frames();
        assert!(end > before + 4000, "{route:?}: {before} / {end}");
        let audio = renderer.render(end as usize, 127).unwrap();
        assert!(
            audio.frames[before as usize..]
                .iter()
                .flatten()
                .any(|v| v.abs() > 0.001),
            "{route:?}"
        );
        assert_eq!(audio.frames.last(), Some(&[0.; 2]));
    }
}

#[test]
fn removing_a_volume_lane_restores_the_saved_patch_on_the_same_voice() {
    for route in ROUTES {
        let plain = song(route, 19, None);
        let mut reference = Renderer::prepare(&plain, RATE).unwrap();
        let muted = song(route, 19, Some(&[(0, 0.)]));
        let map = GraphMap::in_place(&muted, &plain);
        let mut old = Renderer::prepare(&muted, RATE).unwrap();
        let mut new = Renderer::prepare(&plain, RATE).unwrap();
        let mut expected = vec![[0.; 2]; 6000];
        let mut output = expected.clone();
        reference.process(&mut expected);
        HEAP_OPS.set(Some(0));
        old.process(&mut output[..2048]);
        assert!(new.continue_from(&mut old, &map));
        new.process(&mut output[2048..]);
        assert_eq!(HEAP_OPS.replace(None), Some(0));
        assert!(
            output[..2048].iter().all(|&x| x == [0.; 2]),
            "mute {route:?}"
        );
        assert!(expected[2048..].iter().flatten().any(|v| v.abs() > 0.001));
        assert!(
            output[2048..]
                .iter()
                .flatten()
                .zip(expected[2048..].iter().flatten())
                .all(|(a, b)| (a - b).abs() < 2e-6),
            "restore {route:?}"
        );
    }
}
