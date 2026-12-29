// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::Renderer;
use ndms_instruments::REGISTRATIONS;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, MacroMapping, Payload, RackKind, RackState};
use serde_json::json;

#[derive(Clone, Copy, Debug)]
enum Route {
    Track,
    Chain,
    Macro,
}

fn song(kind: i32, route: Route, points: &[(f64, f32)], tempo_lane: bool) -> Renderer {
    let id = match kind {
        9 => "drcurve",
        13 => "arcurve",
        _ => "rcurve",
    };
    let params = REGISTRATIONS
        .iter()
        .find(|p| p.kind == kind)
        .unwrap()
        .parameters;
    let patch: Vec<_> = params
        .iter()
        .flat_map(|p| {
            match p.id {
                "dsus" | "sustain" | "asustain" | "decayon" => 1_f32,
                "drel" => 0.5,
                "release" => 0.55,
                "adecay" => 0.4,
                "denvexp" | "envexp" | "aenvexp" => 0.,
                _ => p.default,
            }
            .to_le_bytes()
        })
        .collect();
    let mut lane = json!({"deviceIndex":-1,"target":3,"pluginParamId":id,
        "points":points.iter().map(|&(beat, value)| json!({"beat":beat,"value":value})).collect::<Vec<_>>()});
    let (device, state) = if matches!(route, Route::Track) {
        (kind, patch)
    } else {
        let mut rack = RackState::empty(RackKind::Instrument);
        rack.chains.push(Chain {
            instrument: Child {
                kind,
                payload: Payload::Bytes(patch),
                ..Child::default()
            },
            ..Chain::default()
        });
        if matches!(route, Route::Macro) {
            rack.mappings.push(MacroMapping {
                macro_index: 0,
                chain: 0,
                device: -1,
                parameter: params.iter().position(|p| p.id == id).unwrap() as i32,
                min: 0.,
                max: 1.,
                curve: 0,
            });
            lane["pluginParamId"] = json!("macro1");
        } else {
            lane["chain"] = json!(0);
            lane["slot"] = json!(-1);
        }
        (3, rack.encode().unwrap())
    };
    let (doc, state) = ProjectDocument::new().with_plugin_state(&state).unwrap();
    let mut manifest = json!({"formatVersion":39,"tracks":[{
        "type":1, "instrument":{"kind":device,"state":state},
        "midiClips":[{"startBeat":0,"lengthBeats":0.25,"notes":[{"pitch":69,"velocity":1,"start":0,"length":0.25}]}],
        "automation":[lane]
    }]});
    if tempo_lane {
        manifest["master"] = json!({"automation":[{"target":6, "points":[
            {"beat":0, "value":120, "curve":-0.5}, {"beat":0.5, "value":150}
        ]}]});
    }
    Renderer::prepare(&doc.with_manifest(manifest).unwrap(), 48000).unwrap()
}

const RESET: &[(f64, f32)] = &[(0., 0.), (0.376, 0.), (0.376, 0.5), (0.38, 0.5), (0.38, 0.)];

#[test]
fn curved_release_after_a_straight_span_renders_to_silence() {
    for kind in [9, 7, 6, 13] {
        for route in [Route::Track, Route::Chain, Route::Macro] {
            for tempo_lane in [false, true] {
                let first_end = song(kind, route, &[(0., 0.)], tempo_lane).duration_frames();
                let mut renderer = song(kind, route, RESET, tempo_lane);
                let end = renderer.duration_frames() as usize;
                let audio = renderer.render(20000, 128).unwrap();
                let last = audio
                    .frames
                    .iter()
                    .rposition(|f| f[0].abs() > 1e-6)
                    .unwrap();
                assert!(
                    last > first_end as usize && last < end && end < 20000,
                    "kind={kind} {route:?} tempo_lane={tempo_lane} initial={first_end} last={last} predicted end={end}"
                );
                if kind == 9 && tempo_lane {
                    for block in [64, 512] {
                        let copy = song(kind, route, RESET, tempo_lane)
                            .render(end, block)
                            .unwrap();
                        assert!(
                            copy.frames == audio.frames[..end],
                            "{route:?} block {block}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn late_or_continuously_bent_changes_do_not_extend_the_song() {
    for route in [Route::Track, Route::Chain, Route::Macro] {
        let duration = |pts: &[(f64, f32)]| song(9, route, pts, false).duration_frames();
        let end = duration(&[(0., 0.)]);
        assert_eq!(end, duration(&[(0., 0.), (2., 0.), (2., 0.5), (3., 0.)]));
        assert_eq!(end, duration(&[(0., 0.), (0.38, 0.25), (2., 0.)]));
        assert_eq!(
            duration(RESET),
            duration(&[RESET, &[(3., 0.), (3., 0.5), (3.1, 0.)]].concat())
        );
    }
}

#[test]
fn a_single_slow_sweep_cannot_hold_a_voice_until_the_last_breakpoint() {
    let end = song(9, Route::Track, &[(0., 0.), (500., 1.)], false).duration_frames();
    assert!(end < 20000, "{end}");
}
