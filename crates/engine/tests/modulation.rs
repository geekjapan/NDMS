// SPDX-License-Identifier: AGPL-3.0-only

use std::path::Path;

use ndms_engine::{NodeId, Renderer, ScopeSample};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

const RATE: u32 = 48_000;

fn project(manifest: Value, path: &Path) -> ProjectDocument {
    let bundle = path.join("cv.nota");
    std::fs::create_dir(&bundle).unwrap();
    Audio {
        sample_rate: RATE,
        frames: vec![[0.125, 0.0625]; 2048],
    }
    .write_pcm16(&bundle.join("source.wav"))
    .unwrap();
    std::fs::write(
        bundle.join("project.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    ProjectDocument::open(&bundle).unwrap()
}

#[test]
fn cross_track_lfo_holds_polarity_at_64_frame_boundaries() {
    let temp = tempfile::tempdir().unwrap();
    let doc = project(
        json!({
            "formatVersion":39,
            "tracks":[
                {"type":0,"modulators":[
                    {"id":3,"kind":0,"waveform":3,"tempoSync":false,"rateHz":281.25},
                    {"id":4,"kind":6,"inputA":3}
                ],"cvLinks":[{"source":3,"targetTrack":1,"device":0,"param":7,
                            "sourceChain":null,"sourceSlot":null,"targetChain":null,"targetSlot":null}]},
                {"type":0,"pan":-1,"devices":[{"builtinKind":4}],
                 "audioClips":[{"sample":"source.wav","startBeat":0.0}]}
            ]
        }),
        temp.path(),
    );
    let mut baseline_manifest = doc.manifest().clone();
    baseline_manifest["tracks"][0]["cvLinks"] = json!([]);
    let baseline = doc.with_manifest(baseline_manifest).unwrap();
    let mut dry = [[0.0; 2]; 256];
    Renderer::prepare(&baseline, RATE)
        .unwrap()
        .process(&mut dry);
    assert!(dry[63][0] > 0.0);

    for block in [13, 64, 256] {
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        let mut wet = [[0.0; 2]; 256];
        for output in wet.chunks_mut(block) {
            renderer.process(output);
        }
        for (i, (&wet, &dry)) in wet.iter().zip(&dry).enumerate() {
            assert_eq!(
                wet[0],
                if (128..192).contains(&i) {
                    dry[0]
                } else {
                    -dry[0]
                },
                "frame {i}"
            );
        }
        assert_eq!(renderer.modulator_value(NodeId::Track(0), 3), Some(1.0));
        let observers = renderer.modulator_observers();
        assert_eq!(observers.len(), 2);
        assert_eq!(observers[0].node, NodeId::Track(0));
        assert_eq!(observers[0].id, 3);
        assert_eq!(observers[0].value.get(), 1.0);
        let mut scope = [ScopeSample::default(); 4];
        assert_eq!(
            renderer.read_modulator_scope(NodeId::Track(0), 4, &mut scope),
            4
        );
        assert_eq!(scope.map(|s| s.value), [1.0, 1.0, -1.0, 1.0]);
        assert_eq!(observers[1].scope.as_ref().unwrap().read(&mut scope), 4);
        assert_eq!(scope.map(|s| s.value), [1.0, 1.0, -1.0, 1.0]);
        assert!(
            scope
                .iter()
                .all(|sample| sample.delta_seconds == 64.0 / RATE as f32)
        );
    }
}

#[test]
fn audio_parameter_routes_chain_into_master_at_each_segment() {
    let temp = tempfile::tempdir().unwrap();
    let doc = project(
        json!({
            "formatVersion":39,
            "tracks":[{"type":0,"pan":-1,"modulators":[{"id":0,"kind":4,"depth":1.0}],
                "cvLinks":[
                    {"source":0,"device":0,"param":7},
                    {"sourceKind":1,"sourceDevice":0,"sourceParam":7,"targetTrack":-2,"device":0,"param":7}
                ],
                "devices":[{"builtinKind":4}],
                "audioClips":[{"sample":"source.wav","startBeat":0.0}]
            }],
            "master":{"devices":[{"builtinKind":4}]}
        }),
        temp.path(),
    );
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    let mut pcm = [[0.0; 2]; 128];
    let mut tap = [[0.0; 2]; 128];
    renderer.process_track_tap(&mut pcm, 0, &mut tap).unwrap();
    assert!(tap[100][0] < 0.0);
    assert_eq!(pcm[100][0], -tap[100][0]);

    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["cvLinks"][1]["targetChain"] = json!(0);
    let nested = doc.with_manifest(manifest).unwrap();
    // RenderRoutingPlan.cpp 162-184: a path into a device that is not a rack is inert.
    let mut skipped = [[0.0; 2]; 128];
    let mut renderer = Renderer::prepare(&nested, RATE).unwrap();
    renderer
        .process_track_tap(&mut skipped, 0, &mut tap)
        .unwrap();
    assert!(tap[100][0] < 0.0);
    assert_eq!(skipped[100][0], tap[100][0]);
}

#[test]
fn midi_gate_updates_the_next_control_interval_from_delivered_notes() {
    let temp = tempfile::tempdir().unwrap();
    let doc = project(
        json!({
            "formatVersion":39,
            "transport":{"bpm":120},
            "tracks":[
                {"type":1,"mainOutput":-1,
                 "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                    {"pitch":69,"start":0,"length":80.0/24000.0,"velocity":0.75}
                 ]}],
                 "modulators":[{"id":3,"kind":2,"waveform":1,"attack":0.1,"release":1.0}],
                 "cvLinks":[{"source":3,"targetTrack":1,"device":0,"param":7}]
                },
                {"type":0,"pan":-1,"devices":[{"builtinKind":4}],
                 "audioClips":[{"sample":"source.wav","startBeat":0.0}]}
            ]
        }),
        temp.path(),
    );
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    let mut pcm = [[0.0; 2]; 192];
    renderer.process(&mut pcm);
    assert!(pcm[63][0] > 0.0);
    assert!(pcm[64][0] < 0.0);
    assert!(pcm[127][0] < 0.0);
    assert!(pcm[128][0] > 0.0);
    renderer.seek(0);
    let mut replay = [[0.0; 2]; 192];
    renderer.process(&mut replay);
    assert_eq!(pcm, replay);
}

#[test]
fn cv_reaches_both_group_and_return_inserts_without_changing_sends() {
    let temp = tempfile::tempdir().unwrap();
    let doc = project(
        json!({
            "formatVersion":39,
            "tracks":[
                {"type":0,"groupId":2,"pan":-1,"sends":[0.25],"sendPre":[true],
                 "audioClips":[{"sample":"source.wav","startBeat":0.0}]},
                {"type":2,"returnIndex":0,"pan":-1,"devices":[{"builtinKind":4}]},
                {"type":3,"pan":-1,"devices":[{"builtinKind":4}],
                 "modulators":[{"id":3,"kind":4,"depth":1.0}]}
            ]
        }),
        temp.path(),
    );
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][2]["cvLinks"] = json!([
        {"source":3,"targetTrack":1,"device":0,"param":7},
        {"source":3,"device":0,"param":7}
    ]);
    let cv = doc.with_manifest(manifest).unwrap();
    let mut baseline = Renderer::prepare(&doc, RATE).unwrap();
    let mut renderer = Renderer::prepare(&cv, RATE).unwrap();
    let dry = baseline.render(256, 73).unwrap();
    let wet = renderer.render(256, 73).unwrap();
    assert!(dry.frames[200][0] > 0.0);
    assert_eq!(
        wet.frames,
        dry.frames.iter().map(|[l, r]| [-l, *r]).collect::<Vec<_>>()
    );
}

/// RenderRoutingPlan.cpp 112-207 compiles an unresolved end to an inert entry, and
/// EngineModulationApply.cpp 91-116 skips that entry alone.
#[test]
fn unresolved_cv_links_are_skipped_without_losing_the_song_or_the_saved_link() {
    let temp = tempfile::tempdir().unwrap();
    let working = json!({"source":3,"targetTrack":1,"device":0,"param":7});
    let doc = project(
        json!({
            "formatVersion":39,
            "tracks":[
                {"type":1,"instrument":{"kind":6},"midiEffects":[{"kind":4}],
                 "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                    {"pitch":60,"start":0,"length":0.5,"velocity":0.75}]}],
                 "modulators":[{"id":3,"kind":0,"waveform":3,"tempoSync":false,"rateHz":281.25}],
                 "cvLinks":[working]},
                {"type":0,"pan":-1,"devices":[{"builtinKind":4}],
                 "audioClips":[{"sample":"source.wav","startBeat":0.0}]}
            ],
            "master":{"devices":[{"builtinKind":4}]}
        }),
        temp.path(),
    );
    let render = |doc: &ProjectDocument| {
        let mut pcm = vec![[0.0; 2]; 1024];
        Renderer::prepare(doc, RATE).unwrap().process(&mut pcm);
        pcm
    };
    let expected = render(&doc);
    let mut unlinked = doc.manifest().clone();
    unlinked["tracks"][0]["cvLinks"] = json!([]);
    assert_ne!(render(&doc.with_manifest(unlinked).unwrap()), expected);

    let broken = [
        // A removed source, track, device, rack chain and rack child.
        json!({"source":99,"targetTrack":1,"device":0,"param":7}),
        json!({"source":3,"targetTrack":9,"device":0,"param":7}),
        json!({"source":3,"targetTrack":1,"device":4,"param":7}),
        json!({"source":3,"targetTrack":1,"device":-1,"param":7}),
        json!({"source":3,"targetTrack":1,"device":0,"targetChain":0,"targetSlot":0,"param":7}),
        json!({"source":3,"targetTrack":-2,"device":0,"targetChain":0,"param":7}),
        json!({"sourceKind":1,"sourceDevice":2,"sourceParam":0,"targetTrack":1,"device":0,"param":7}),
        json!({"sourceKind":1,"sourceDevice":-1,"sourceParam":0,"targetTrack":1,"device":0,"param":7}),
        // Parameters outside the device, including one that was never chosen.
        json!({"source":3,"targetTrack":1,"device":0,"param":999}),
        json!({"source":3,"targetTrack":1,"device":0,"param":-1}),
        json!({"source":3,"targetKind":1,"device":-1,"param":999}),
        json!({"source":3,"targetKind":2,"device":0,"param":999}),
        // A latency setting is not a control-rate target.
        json!({"source":3,"targetTrack":1,"device":0,"param":15}),
        // Instrument and MIDI targets on a strip that has neither.
        json!({"source":3,"targetKind":1,"targetTrack":1,"device":-1,"param":0}),
        json!({"source":3,"targetKind":2,"targetTrack":1,"device":0,"param":0}),
        json!({"source":3,"targetKind":1,"targetTrack":-2,"device":-1,"param":0}),
    ];
    let with = |links: Vec<Value>| {
        let mut manifest = doc.manifest().clone();
        manifest["tracks"][0]["cvLinks"] = json!(links);
        doc.with_manifest(manifest).unwrap()
    };
    for link in &broken {
        let doc = with(vec![link.clone(), working.clone()]);
        assert!(render(&doc) == expected, "{link}");
        // The listener hears about each one, except a cable whose control was never chosen.
        let renderer = Renderer::prepare(&doc, RATE).unwrap();
        let notices = renderer.skipped_controls();
        assert_eq!(notices.len(), usize::from(link["param"] != -1), "{link}");
        for notice in notices {
            assert!(notice.contains("CV cable was skipped"), "{notice}");
        }
    }
    let mut links = broken.to_vec();
    links.push(working.clone());
    let all = with(links.clone());
    assert!(render(&all) == expected);
    assert_eq!(all.manifest()["tracks"][0]["cvLinks"], json!(links));
}
