// SPDX-License-Identifier: AGPL-3.0-only

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::fs;

use ndms_engine::{RenderError, Renderer};
use ndms_media::Audio;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};
use tempfile::TempDir;

type Frame = [f32; 2];
const RATE: u32 = 48_000;

struct CountingAllocator;

thread_local! {
    static HEAP_OPS: Cell<Option<usize>> = const { Cell::new(None) };
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn count_heap_op() {
    let _ = HEAP_OPS.try_with(|ops| {
        if let Some(n) = ops.get() {
            ops.set(Some(n + 1));
        }
    });
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_heap_op();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count_heap_op();
        unsafe { System.dealloc(ptr, layout) }
    }
}

fn bundle(manifest: Value, samples: &[(&str, &[Frame])]) -> (TempDir, ProjectDocument) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("synthetic.nota");
    fs::create_dir_all(root.join("samples")).unwrap();
    for &(name, frames) in samples {
        Audio {
            sample_rate: RATE,
            frames: frames.to_vec(),
        }
        .write_wav(&root.join("samples").join(name))
        .unwrap();
    }
    fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    let doc = ProjectDocument::open(&root).unwrap();
    (dir, doc)
}

fn compare_paths(doc: &ProjectDocument, frames: usize) -> Vec<Frame> {
    compare_paths_in(doc, frames, 257)
}

fn compare_paths_in(doc: &ProjectDocument, frames: usize, call: usize) -> Vec<Frame> {
    let mut engine = Renderer::prepare(doc, RATE).unwrap();
    let offline = engine.render(frames, 128).unwrap().frames;
    engine.seek(0);
    let mut realtime = vec![[f32::NAN; 2]; frames];
    HEAP_OPS.set(Some(0));
    for block in realtime.chunks_mut(call) {
        engine.process(block);
    }
    let heap_ops = HEAP_OPS.replace(None);
    assert_eq!(heap_ops, Some(0));
    assert_eq!(engine.position(), frames as u64);
    assert!(!engine.faulted());
    for (index, (live, offline)) in realtime.iter().zip(&offline).enumerate() {
        assert_eq!(live, offline, "PCM differs at frame {index}");
    }
    offline
}

#[test]
fn fusion_offline_parameter_edits_keep_history_and_repeat_across_block_sizes() {
    use ndms_engine::{EffectId, InsertContinuation, NodeId};

    let mut input = vec![[0.25, -0.125]; 8192];
    input[1049] = [0.75, 0.5];
    input[4352] = [-0.5, 0.75];
    let (_dir, doc) = bundle(
        json!({
            "formatVersion":39,
            "tracks":[{"audioClips":[{"sample":"samples/synthetic.wav"}]}]
        }),
        &[("synthetic.wav", &input)],
    );
    let prepare = |algorithm: u8, quality: u8| {
        let mut manifest = doc.manifest().clone();
        manifest["tracks"][0]["devices"] = json!([{
            "builtinKind":29, "params":[0.5,0.5,0.5,0,f32::from(algorithm)/14.0,f32::from(quality)/2.0]
        }]);
        Renderer::prepare(&doc.with_manifest(manifest).unwrap(), RATE).unwrap()
    };
    let id = EffectId {
        node: NodeId::Track(0),
        slot: Some(0),
    };
    let render = |block| {
        let mut engine = prepare(4, 0);
        let mut pcm = engine.render(1024, block).unwrap().frames;
        for (quality, index, value, latency) in [(0, 4, 3.0 / 14.0, 256), (2, 5, 1.0, 1024)] {
            let mut next = prepare(3, quality);
            assert_eq!(next.main_latency(), latency);
            next.seek(engine.position());
            next.continue_insert_from(
                &mut engine,
                id,
                InsertContinuation::Parameter { index, value },
            );
            pcm.extend(next.render(3072, block).unwrap().frames);
            engine = next;
        }
        pcm
    };
    let dry = compare_paths(&doc, input.len());
    let pcm = render(128);
    assert_eq!(pcm, render(223));
    assert!(pcm[1024..].iter().all(|s| s[0].abs() > 0.01));
    // The delay grows by half a frame per frame on both edits.
    assert_eq!(pcm[1075], dry[1049]);
    assert_eq!(pcm[5121], dry[4352]);
    assert_eq!(&pcm[6200..], &dry[6200 - 1024..pcm.len() - 1024]);
}

#[test]
fn offline_echo_histories_advance_only_by_rendered_frames() {
    let mut input = [[0.0; 2]; 768];
    input[32] = [0.75, -0.25];
    input[620] = [0.375, -0.125];
    let (dir, doc) = bundle(
        json!({
            "formatVersion":39,
            "tracks":[{
                "audioClips":[{"sample":"samples/pulses.wav"}],
                "devices":[{"builtinKind":3},{"builtinKind":5,"state":"plugin-states/rack.bin"}]
            }],
            "master":{"devices":[{"builtinKind":2}]}
        }),
        &[("pulses.wav", &input)],
    );
    write_rack(
        &dir,
        vec![ndms_racks::Child {
            kind: 2,
            ..Default::default()
        }],
    );
    let prepare = || {
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        let mut observers: Vec<_> = renderer
            .observe_effects()
            .into_iter()
            .map(|effect| effect.observer.unwrap())
            .collect();
        observers.push(
            renderer.observe_racks()[0]
                .readback
                .effect(0, 0)
                .unwrap()
                .clone(),
        );
        assert_eq!(observers.len(), 3);
        (renderer, observers)
    };
    let histories = |readers: &[ndms_engine::EffectObserver]| {
        readers
            .iter()
            .map(|reader| {
                let mut scope = [0.0; 5131];
                assert_eq!(reader.read_desktop_scope(&mut scope), scope.len());
                scope[11..].to_vec()
            })
            .collect::<Vec<_>>()
    };
    let (mut slow, readers) = prepare();
    let mut audio = slow.render(317, 89).unwrap().frames;
    let initial = histories(&readers);
    assert!(initial.iter().all(|trace| trace[1535] > -40.0));
    // Simulate a slow file sink between contiguous chunks. No upper time bound.
    std::thread::sleep(std::time::Duration::from_millis(85));
    let paused = histories(&readers);
    audio.extend(slow.render(input.len() - 317, 73).unwrap().frames);

    let (mut fast, controls) = prepare();
    assert_eq!(audio, fast.render(input.len(), 128).unwrap().frames);
    for (i, (actual, expected)) in histories(&readers)
        .iter()
        .zip(histories(&controls))
        .enumerate()
    {
        let hits = |trace: &[f32]| {
            trace[..1536]
                .iter()
                .enumerate()
                .filter_map(|(idx, &db)| (db > -40.0).then_some(idx))
                .collect::<Vec<_>>()
        };
        assert_eq!(hits(actual), [1532, 1535], "observer {i}");
        assert_eq!(actual, &expected);
        assert_eq!(hits(&paused[i]), hits(&initial[i]));
        assert_eq!(initial[i], paused[i]);
    }
}

#[test]
fn sleeping_strips_still_scroll_offline_echo_histories() {
    for kind in [2, 3] {
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":1, "instrument":{"kind":6}, "devices":[{"builtinKind":kind}]}]
            }))
            .unwrap();
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        let observer = renderer.observe_effects().remove(0).observer.unwrap();
        let mut scope = [0.0; 5131];
        let mut audio = [[0.0; 2]; 192];
        let mut cue = audio;
        // Send a single synthetic monitor pulse, then let the silent strip sleep.
        renderer
            .process_offline_with_monitor(
                &mut audio,
                &mut cue,
                |_, _, _| {},
                |_| {},
                |_, offset, block| {
                    block.fill([0.0; 2]);
                    if offset == 0 {
                        block[0] = [0.75; 2];
                    }
                    true
                },
                true,
            )
            .unwrap();
        assert_eq!(observer.read_scope(&mut scope), scope.len());
        assert!(scope[11 + 1535] > -20.0);
        let silence = renderer.render(192 * 1536, 128).unwrap();
        assert!(
            silence
                .frames
                .last()
                .unwrap()
                .iter()
                .all(|x| x.abs() < 1e-5)
        );
        assert_eq!(observer.read_scope(&mut scope), scope.len());
        let hit = scope[11..11 + 1536].iter().position(|&x| x > -20.0);
        assert_eq!(hit, None, "kind {kind}");
    }
}

#[test]
fn stopped_chamber_finishes_at_the_parked_position_on_audio_tracks_and_master() {
    let strip = json!({
        "devices":[{"builtinKind":20},{"builtinKind":22}],
        "automation":[{"target":2,"deviceIndex":0,"paramIndex":6,"points":[
            {"beat":0,"value":0.375},{"beat":0.01,"value":0.375},{"beat":0.01,"value":0}
        ]}]
    });
    let mut rack = strip.clone();
    rack["devices"][0] = json!({"builtinKind":5,"state":"plugin-states/rack.bin"});
    rack["automation"][0]["chain"] = json!(0);
    rack["automation"][0]["slot"] = json!(0);
    for manifest in [
        json!({"formatVersion":39,"tracks":[strip]}),
        json!({"formatVersion":39,"tracks":[],"master":strip}),
        json!({"formatVersion":39,"tracks":[rack]}),
        json!({"formatVersion":39,"tracks":[],"master":rack}),
    ] {
        let (dir, doc) = bundle(manifest, &[]);
        write_rack(
            &dir,
            vec![ndms_racks::Child {
                kind: 20,
                ..Default::default()
            }],
        );
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        let effects = renderer.observe_effects();
        let racks = renderer.observe_racks();
        let observer = match racks.first() {
            Some(rack) => rack.readback.effect(0, 0).unwrap(),
            None => effects[0].observer.as_ref().unwrap(),
        };
        let mut block = [[0.0; 2]; 128];
        renderer.process(&mut block);
        renderer.stop_with_session_changes(128, |_| {});
        let mut scope = [0.0; 22];
        for _ in 0..2000 {
            if !renderer.has_live_preview() {
                break;
            }
            HEAP_OPS.set(Some(0));
            renderer.process_live_preview(&mut block, None);
            assert_eq!(HEAP_OPS.replace(None), Some(0));
            assert_eq!(block, [[0.0; 2]; 128]);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(observer.read_scope(&mut scope), 22);
        assert_eq!(scope[8], 0.0, "IR still building");
        assert_eq!(scope[12], 0.8, "IR followed a point past the stop");
        assert_eq!(renderer.position(), 128);
        assert!(
            !renderer.has_live_preview(),
            "the analyzer kept the graph running"
        );
    }
}

/// Nota runs the devices of a stopped song on (RenderGraphExecutor.cpp:151), so their meters fall.
#[test]
fn the_meters_of_a_stopped_song_fall_to_rest_and_then_the_graph_ends() {
    // The envelope of Auto Filter, the peaks of Dynamic EQ, the momentary and short-term loudness
    // of Ceiling, and the gain and the state of Shutter.
    let rest = [
        (7, [(3, 0.0), (6, 0.0)]),
        (13, [(19, -120.0), (20, -120.0)]),
        (14, [(3, -120.0), (4, -120.0)]),
        (19, [(1, 0.0), (4, 0.0)]),
    ];
    for (kind, slots) in rest {
        let track = json!({"type":1,"devices":[{"builtinKind":kind}]});
        let (_dir, doc) = bundle(json!({"bpm":120,"tracks":[track]}), &[]);
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        let effects = renderer.observe_effects();
        let observer = effects[0].observer.as_ref().unwrap();
        let noise = noise();
        let mut input = |_: usize, _: u64, frames: &mut [Frame]| {
            frames.copy_from_slice(&noise[..frames.len()]);
            true
        };
        let mut block = [[0.0; 2]; 256];
        for _ in 0..94 {
            renderer.process_live_preview_with_track_monitor(&mut block, None, Some(&mut input));
        }
        let mut scope = [0.0; 32];
        assert_eq!(observer.read_scope(&mut scope), 32, "{kind}");
        for (slot, value) in slots {
            assert!(scope[slot] - value > 0.05, "{kind} {slot}: {scope:?}");
        }
        let mut frames = 0;
        while renderer.has_live_preview() {
            HEAP_OPS.set(Some(0));
            renderer.process_live_preview(&mut block, None);
            assert_eq!(HEAP_OPS.replace(None), Some(0));
            frames += block.len();
            assert!(frames < 8 * RATE as usize, "{kind} keeps the graph running");
        }
        observer.read_scope(&mut scope);
        for (slot, value) in slots {
            assert!(
                (scope[slot] - value).abs() < 1e-3,
                "{kind} {slot}: {scope:?}"
            );
        }
    }
}

#[test]
fn a_stopped_song_holds_a_synced_filter_at_the_playhead() {
    // Auto Filter reads the song's beat even while the song is stopped (AutoFilter.cpp:291, 383),
    // and Nota passes the playhead then (RenderGraphExecutor.cpp:151).
    let mut params: Vec<f64> = ndms_effects::builtin_parameters(7)
        .unwrap()
        .iter()
        .map(|parameter| f64::from(parameter.default))
        .collect();
    for (index, value) in [(1, 0.6), (9, 0.8), (16, 1.0), (19, 1.0)] {
        params[index] = value;
    }
    let filter = json!({"builtinKind":7,"params":params});
    for on_master in [false, true] {
        let strips = if on_master {
            [json!([]), json!([filter])]
        } else {
            [json!([filter]), json!([])]
        };
        let [track, master] = strips.map(|devices| json!({"devices":devices}));
        let mut track = track;
        track["type"] = json!(1);
        let (_dir, doc) = bundle(json!({"bpm":120,"tracks":[track],"master":master}), &[]);
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        renderer.process(&mut [[0.0; 2]; 6_144]);
        renderer.stop_with_session_changes(6_144, |_| {});
        let noise = noise();
        let mut input = |_: usize, _: u64, frames: &mut [Frame]| {
            frames.copy_from_slice(&noise[..frames.len()]);
            true
        };
        let mut callback = || {
            let mut block = [[0.0; 2]; 256];
            renderer.process_live_preview_with_track_monitor(&mut block, None, Some(&mut input));
            block
        };
        let first = (0..94).map(|_| callback()).last().unwrap();
        // A quarter of a second later a moving LFO is half a cycle away.
        let later = (0..47).map(|_| callback()).last().unwrap();
        assert!(first.iter().flatten().any(|sample| sample.abs() > 0.05));
        let moved = first.iter().flatten().zip(later.iter().flatten());
        let moved = moved.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(moved < 1.0e-5, "on Master: {on_master}, moved by {moved}");
    }
}

#[test]
fn silent_volt_with_inserts_advances_and_renders_a_scheduled_note() {
    let note_frame = 2_400;
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{
                "type":1,
                "instrument":{"kind":6},
                "devices":[{"builtinKind":0},{"builtinKind":1},{"builtinKind":3}],
                "midiClips":[{
                    "startBeat":0,
                    "lengthBeats":1,
                    "notes":[{"pitch":60,"start":0.1,"length":0.125,"velocity":0.75}]
                }]
            }]
        }))
        .unwrap();
    let output = compare_paths(&document, note_frame + 512);
    assert!(output[..note_frame].iter().all(|frame| *frame == [0.0; 2]));
    assert!(
        output[note_frame..]
            .iter()
            .flatten()
            .any(|sample| sample.abs() > 1e-5)
    );
}

#[test]
fn serial_track_and_master_inserts_align_the_unprocessed_path() {
    let mut signal = [[0.0; 2]; 1024];
    signal[23] = [0.25, -0.125];
    let clip = json!([{"sample":"samples/synthetic.wav","startBeat":0}]);
    let (_dir, doc) = bundle(
        json!({
            "formatVersion":39,
            "tracks":[
                {"audioClips":clip,"devices":[
                    {"builtinKind":4,"params":[0,0,100,0,120,0,0,1,0]},
                    {"builtinKind":1,"params":[-18,1,10,120,0,6,100,2]}
                ]},
                {"audioClips":clip}
            ],
            "master":{"devices":[
                {"builtinKind":14,"params":[0,0,120,0,0,1]},
                {"builtinKind":4,"params":[0,0,100,0,120,0,0,0,1]}
            ]}
        }),
        &[("synthetic.wav", &signal)],
    );
    let engine = Renderer::prepare(&doc, RATE).unwrap();
    assert_eq!(engine.main_latency(), 144);
    assert_eq!(engine.duration_frames(), 1168);
    let output = compare_paths(&doc, 1200);
    let mut manifest = doc.manifest().clone();
    for track in 0..2 {
        manifest["tracks"][track]["devices"] = json!([]);
    }
    manifest["master"]["devices"] = json!([]);
    let dry = doc.with_manifest(manifest).unwrap();
    let dry_pcm = compare_paths(&dry, 1024);
    assert!(dry_pcm[23][1] < 0.0);
    assert_eq!(output[23 + 144], [0.0, -dry_pcm[23][1]]);
    assert!(
        output
            .iter()
            .enumerate()
            .all(|(index, &frame)| index == 23 + 144 || frame == [0.0; 2])
    );
}

#[test]
fn a_pre_insert_detector_hears_a_key_muted_by_its_own_inserts() {
    let source = [[0.05; 2]; 4096];
    let mut key = [[0.0; 2]; 4096];
    key[777..2800].fill([0.8; 2]);
    let (_dir, doc) = bundle(
        json!({
            "formatVersion":39,
            "tracks":[
                {
                    "audioClips":[{"sample":"samples/program.wav","startBeat":0}],
                    "devices":[{"builtinKind":1,"params":[-35,8,0.1,20,0,0,100,1],
                        "sidechainSource":1,"sidechainTapPre":true,"sidechainGain":-3}]
                },
                {
                    "mainOutput":-1,
                    "audioClips":[{"sample":"samples/key.wav","startBeat":0}],
                    "devices":[{"builtinKind":4,"params":[0,0,100,0,120,0,1]}]
                }
            ]
        }),
        &[("program.wav", &source), ("key.wav", &key)],
    );
    let keyed = compare_paths(&doc, 4200);
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["devices"][0]["sidechainTapPre"] = json!(false);
    let after_insert = doc.with_manifest(manifest).unwrap();
    let unkeyed = compare_paths(&after_insert, 4200);
    assert_eq!(
        keyed
            .iter()
            .zip(&unkeyed)
            .position(|(keyed, unkeyed)| keyed != unkeyed),
        Some(777),
    );
    assert!(keyed[1024][0] < unkeyed[1024][0] / 10.0);
    assert_eq!(unkeyed[1024], [0.05 * std::f32::consts::FRAC_1_SQRT_2; 2]);
    assert!(keyed[3900][0] > keyed[1024][0] * 2.0);
}

#[test]
fn device_preview_swaps_only_the_requested_curve_without_heap_work() {
    use ndms_engine::{MidiPreview, NodeId};

    let (_dir, doc) = bundle(
        json!({
            "formatVersion":39,
            "tracks":[{
                "audioClips":[{"sample":"samples/level.wav","startBeat":0}],
                "devices":[{"builtinKind":4}],
                "automation":[
                    {"target":2,"deviceIndex":0,"paramIndex":7,"points":[{"beat":0,"value":0}]},
                    {"target":2,"deviceIndex":0,"paramIndex":8,"points":[{"beat":0,"value":1}]}
                ]
            }],
            "master":{"devices":[{"builtinKind":4}], "automation":[
                {"target":2,"deviceIndex":0,"paramIndex":7,"points":[{"beat":0,"value":0}]}
            ]}
        }),
        &[("level.wav", &[[0.25, 0.125]; 2048])],
    );
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    let mut plain = [[0.; 2]; 128];
    renderer.process(&mut [[0.; 2]; 256]);
    renderer.process(&mut plain);
    assert!(plain[0][0] > 0.1 && plain[0][1] < -0.05);
    let preview = |node, parameter| {
        let mut manifest = doc.manifest().clone();
        let owner = match node {
            NodeId::Track(track) => &mut manifest["tracks"][track],
            NodeId::Master => &mut manifest["master"],
        };
        owner["automation"][0]["points"][0]["value"] = json!(1);
        MidiPreview::prepare_device_automation(
            &doc.with_manifest(manifest).unwrap(),
            f64::from(RATE),
            None,
            node,
            0,
            parameter,
        )
    };
    assert!(preview(NodeId::Track(0), 8).is_err());
    let mut track = preview(NodeId::Track(0), 7).unwrap();
    let mut master = preview(NodeId::Master, 7).unwrap();
    assert!(!track.replaces(&master));
    for edit in [&mut track, &mut master] {
        let mut block = [[0.; 2]; 128];
        HEAP_OPS.set(Some(0));
        assert!(renderer.swap_midi_preview(edit));
        renderer.process(&mut block);
        assert_eq!(block, plain.map(|[l, r]| [-l, r]));
        assert!(renderer.swap_midi_preview(edit));
        renderer.process(&mut block);
        assert_eq!(block, plain);
        assert_eq!(HEAP_OPS.replace(None), Some(0));
    }
}

#[test]
fn insert_automation_follows_fixed_grid_and_exact_breakpoints() {
    let input = [[0.25, -0.125]; 512];
    let point = |frame, value| json!({"beat":f64::from(frame) / 24_000.0,"value":value});
    let (_dir, doc) = bundle(
        json!({
            "formatVersion":39,
            "tracks":[{
                "audioClips":[{"sample":"samples/level.wav","startBeat":0}],
                "devices":[{"builtinKind":4}],
                "automation":[
                    {"target":2,"deviceIndex":0,"paramIndex":7,
                        "points":[point(0,0),point(200,1)]},
                    {"target":2,"deviceIndex":0,"paramIndex":8,
                        "points":[point(0,0),point(93,0),point(93,1)]}
                ]
            }]
        }),
        &[("level.wav", &input)],
    );
    let output = compare_paths(&doc, 512);
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["automation"] = json!([]);
    let dry = doc.with_manifest(manifest).unwrap();
    let dry_pcm = compare_paths(&dry, 512);
    assert!(dry_pcm[92][0] > 0.1);
    assert_eq!(output[92], dry_pcm[92]);
    assert_eq!(output[93], [dry_pcm[93][0], -dry_pcm[93][1]]);
    assert_eq!(output[127], [dry_pcm[127][0], -dry_pcm[127][1]]);
    assert_eq!(output[128], [-dry_pcm[128][0], -dry_pcm[128][1]]);

    let mut seek = Renderer::prepare(&doc, RATE).unwrap();
    seek.seek(93);
    let mut slot = [[0.0; 2]; 37];
    seek.process(&mut slot);
    assert_eq!(slot, output[93..130]);
}

#[test]
fn unidentified_plugins_leave_audio_and_later_automation_in_place() {
    let input = [[0.25, -0.125]; 256];
    let (_dir, doc) = bundle(
        json!({
            "formatVersion":39,
            "master":{"devices":[{"builtinKind":-1,"pluginId":""}]},
            "tracks":[{
                "audioClips":[{"sample":"samples/dry.wav","startBeat":0}],
                "devices":[{"builtinKind":-1},{"builtinKind":4}],
                "automation":[{"target":2,"deviceIndex":1,"paramIndex":7,
                    "points":[{"beat":0,"value":1}]}]
            },{
                "type":1,
                "instrument":{"kind":-1,"pluginId":""}
            }]
        }),
        &[("dry.wav", &input)],
    );
    let output = compare_paths(&doc, input.len());
    let mut clean = doc.manifest().clone();
    clean["master"]["devices"] = json!([]);
    clean["tracks"][0]["devices"] = json!([{"builtinKind":4}]);
    clean["tracks"][0]["automation"][0]["deviceIndex"] = json!(0);
    clean["tracks"].as_array_mut().unwrap().pop();
    let expected = compare_paths(&doc.with_manifest(clean).unwrap(), input.len());
    assert!(expected[64][0] < 0.0);
    assert_eq!(output, expected);
    // Nota names the track, not a manifest path (ProjectService.cs 258, 489 and 695).
    for location in [
        "Master: plug-in effect 1",
        "Track 1: plug-in effect 1",
        "Track 2: plug-in instrument",
    ] {
        assert!(
            doc.warnings().iter().any(|message| {
                message.starts_with(location) && message.contains("missing plug-in ID")
            }),
            "{:?}",
            doc.warnings()
        );
    }
}

#[test]
fn a_missing_plugin_id_plays_the_default_synth_without_loading_foreign_state() {
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "tracks":[{
                "type":1,
                "instrument":{"kind":-1, "state":"plugin-states/unidentified.bin"},
                "midiClips":[{"startBeat":0,"lengthBeats":1,
                    "notes":[{"pitch":60,"start":0,"length":0.125,"velocity":0.75}]}]
            }]
        }))
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["instrument"] = json!({"kind":0});
    let synth = doc.with_manifest(manifest).unwrap();
    let expected = compare_paths(&synth, 2048);
    assert!(expected.iter().any(|frame| frame[0].abs() > 0.0001));
    assert_eq!(compare_paths(&doc, expected.len()), expected);

    let mut bypassed = doc.manifest().clone();
    bypassed["tracks"][0]["instrument"]["bypassed"] = json!(true);
    let muted = doc.with_manifest(bypassed).unwrap();
    assert_eq!(compare_paths(&muted, 512), [[0.0; 2]; 512]);
    let mut identified = doc.manifest().clone();
    identified["tracks"][0]["instrument"]["pluginId"] = json!("synthetic.unavailable");
    assert!(Renderer::prepare(&doc.with_manifest(identified).unwrap(), RATE).is_err());
}

#[test]
fn prepare_rejects_missing_state_and_unknown_devices() {
    for (device, expected) in [
        (json!({"builtinKind":99}), "effect kind 99"),
        (
            json!({"builtinKind":-1,"pluginId":"synthetic.unsupported.fx"}),
            "synthetic.unsupported.fx",
        ),
        (
            json!({"builtinKind":13,"state":"plugin-states/missing.bin"}),
            "missing.bin",
        ),
        (
            json!({"builtinKind":4,"sidechainSource":1}),
            "utility sidechain",
        ),
    ] {
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"devices":[device]}, {}]
            }))
            .unwrap();
        let error = Renderer::prepare(&doc, RATE).unwrap_err();
        assert!(matches!(
            error,
            RenderError::Unsupported { .. } | RenderError::InvalidSetting(_)
        ));
        assert!(error.to_string().contains(expected), "{error}");
    }
    let bypassed = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "tracks":[{"devices":[{"builtinKind":-1,"bypassed":true,"state":"plugin-states/missing.bin"}]}]
    })).unwrap();
    let mut engine = Renderer::prepare(&bypassed, RATE).unwrap();
    assert_eq!(engine.render(64, 16).unwrap().frames, [[0.0; 2]; 64]);
}

#[test]
fn saved_dynamic_eq_annotations_load_through_the_prepared_bundle() {
    let source = [[0.05; 2]; 512];
    let (_dir, doc) = bundle(
        json!({
            "formatVersion":39,
            "tracks":[{"audioClips":[{"sample":"samples/tap.wav","startBeat":0}],
                       "devices":[{"builtinKind":13}]}]
        }),
        &[("tap.wav", &source)],
    );
    let mut payload = b"NEQ1".to_vec();
    payload.extend_from_slice(&[3, 0, b'A', b'i', b'r']);
    payload.extend_from_slice(&[0; 30]);
    let (annotated, reference) = doc.with_plugin_state(&payload).unwrap();
    let mut manifest = annotated.manifest().clone();
    manifest["tracks"][0]["devices"][0]["state"] = json!(reference);
    let annotated = annotated.with_manifest(manifest).unwrap();
    assert_eq!(compare_paths(&doc, 1024), compare_paths(&annotated, 1024));
}

#[test]
fn synced_auto_pan_uses_the_new_tempo_inside_a_process_block() {
    let input = [[0.25, 0.25]; 4096];
    let change_beat = 1001.0 / 24_000.0;
    let (_dir, doc) = bundle(
        json!({
            "formatVersion":39,
            "tracks":[{
                "audioClips":[{"sample":"samples/level.wav","startBeat":0}],
                "devices":[{"builtinKind":9,"params":[0.6,1,0.75,0,0,1,1,1]}]
            }],
            "master":{"automation":[{"target":6,"points":[
                {"beat":0.0,"value":120.0},
                {"beat":change_beat,"value":120.0},
                {"beat":change_beat,"value":240.0}
            ]}]}
        }),
        &[("level.wav", &input)],
    );
    let output = compare_paths(&doc, 4096);
    let sustained = output[1000];
    let first_engaged = output[1001..]
        .iter()
        .position(|&sample| sample != sustained);
    assert_eq!(first_engaged.map(|offset| offset + 1001), Some(1251));
    assert!(output[1298][0] < sustained[0] * 0.38);
}

#[test]
fn session_slot_audio_reaches_the_same_insert_chain() {
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "sceneCount":1,
            "session":{"launchQuant":0,"follow":false,"scenes":[{"index":0}]},
            "tracks":[{
                "type":1,
                "sessionSlots":[{
                    "scene":0,"lengthBeats":1,"loop":true,
                    "notes":[{"pitch":60,"start":0,"length":0.25,"velocity":0.7}]
                }]
            }]
        }))
        .unwrap();
    let mut manifest = project.manifest().clone();
    manifest["tracks"][0]["devices"] = json!([{"builtinKind":1,"params":[-18,1,10,120,0,6,100,2]}]);
    let delayed = project.with_manifest(manifest).unwrap();
    let render_slot = |doc: &ProjectDocument, block| {
        let mut renderer = Renderer::prepare(doc, RATE).unwrap();
        assert_eq!(renderer.queue_slot(0, 0).unwrap(), 0);
        renderer.render(1024, block).unwrap().frames
    };
    let dry = render_slot(&project, 128);
    let first = dry.iter().position(|&frame| frame != [0.0; 2]).unwrap();
    let wet = render_slot(&delayed, 128);
    assert_eq!(
        wet.iter().position(|&frame| frame != [0.0; 2]),
        Some(first + 96)
    );
    for (index, (&dry, &wet)) in dry.iter().zip(&wet[96..]).enumerate() {
        assert_eq!(dry, wet, "Session insert differs at frame {index}");
    }

    let mut realtime = Renderer::prepare(&delayed, RATE).unwrap();
    assert_eq!(realtime.queue_slot(0, 0).unwrap(), 0);
    let mut pcm = [[0.0; 2]; 1024];
    HEAP_OPS.set(Some(0));
    for block in pcm.chunks_mut(128) {
        realtime.process(block);
    }
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    for (index, (&actual, &expected)) in pcm.iter().zip(&wet).enumerate() {
        assert_eq!(actual, expected, "Session render differs at frame {index}");
    }
}

fn write_rack(dir: &TempDir, children: Vec<ndms_racks::Child>) {
    let mut rack = ndms_racks::RackState::empty(ndms_racks::RackKind::Audio);
    rack.chains.push(ndms_racks::Chain {
        effects: children,
        ..Default::default()
    });
    let states = dir.path().join("synthetic.nota/plugin-states");
    fs::create_dir_all(&states).unwrap();
    fs::write(states.join("rack.bin"), rack.encode().unwrap()).unwrap();
}

#[test]
fn master_rack_child_receives_its_authored_detector() {
    let program = [[0.05; 2]; 4096];
    let mut detector = [[0.0; 2]; 4096];
    detector[777..2800].fill([0.8; 2]);
    let (dir, doc) = bundle(
        json!({
            "formatVersion":39,
            "tracks":[
                {"audioClips":[{"sample":"samples/program.wav"}]},
                {"mainOutput":-1,"audioClips":[{"sample":"samples/key.wav"}],
                    "devices":[{"builtinKind":4,"params":[0,0,100,0,120,0,1]}]}
            ],
            "master":{
                "devices":[{"builtinKind":5,"state":"plugin-states/rack.bin"}],
                "nestedSidechains":[{"host":0,"chain":0,"slot":0,"source":1,"tapPre":true,"gainDb":-3}]
            }
        }),
        &[("program.wav", &program), ("key.wav", &detector)],
    );
    write_rack(
        &dir,
        vec![ndms_racks::Child {
            kind: 1,
            params: vec![-35.0, 8.0, 0.1, 20.0, 0.0, 0.0, 100.0, 1.0],
            ..Default::default()
        }],
    );
    let pre = compare_paths(&doc, 4200);
    let mut manifest = doc.manifest().clone();
    manifest["master"]["nestedSidechains"][0]["tapPre"] = json!(false);
    let post = compare_paths(&doc.with_manifest(manifest).unwrap(), 4200);
    assert_eq!(pre[..777], post[..777]);
    assert!(pre[1024][0] < post[1024][0] / 10.0);
    assert!(post[1024][0] > 0.02);
}

#[test]
fn rack_child_automation_changes_the_pcm_and_reports_the_applied_value() {
    let input = [[0.25, -0.125]; 512];
    let step = 93.0 / 24_000.0;
    let (dir, doc) = bundle(
        json!({
            "formatVersion":39,
            "tracks":[{
                "audioClips":[{"sample":"samples/level.wav"}],
                "devices":[{"builtinKind":5,"state":"plugin-states/rack.bin"}],
                "automation":[{"target":2,"deviceIndex":0,"chain":0,"slot":1,"paramIndex":8,
                    "points":[{"beat":0,"value":0},{"beat":step,"value":0},{"beat":step,"value":1}]}]
            }]
        }),
        &[("level.wav", &input)],
    );
    write_rack(
        &dir,
        vec![
            ndms_racks::Child {
                kind: 4,
                ..Default::default()
            },
            ndms_racks::Child {
                kind: 4,
                ..Default::default()
            },
        ],
    );
    let rendered = compare_paths(&doc, 512);
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["automation"] = json!([]);
    let unautomated = compare_paths(&doc.with_manifest(manifest).unwrap(), 512);
    assert!(unautomated[93][0] > 0.1 && unautomated[93][1] < -0.05);
    assert_eq!(rendered[..93], unautomated[..93]);
    assert_eq!(rendered[93], [unautomated[93][0], -unautomated[93][1]]);

    let mut engine = Renderer::prepare(&doc, RATE).unwrap();
    let effect = ndms_engine::EffectId {
        node: ndms_engine::NodeId::Track(0),
        slot: Some(0),
    };
    assert_eq!(engine.applied_rack_parameter(effect, (0, 1), 8), None);
    engine.process(&mut [[0.; 2]; 128]);
    assert_eq!(engine.applied_rack_parameter(effect, (0, 1), 8), Some(1.0));
    assert_eq!(engine.applied_rack_parameter(effect, (0, 0), 8), None);
    engine.seek(0);
    assert_eq!(engine.applied_rack_parameter(effect, (0, 1), 8), None);
}

#[test]
fn fft_inserts_keep_native_peaks_and_compensation_at_64_128_and_512_frames() {
    const FRAMES: usize = 8192;
    const PULSE: usize = 2051;
    const CENTER_GAIN: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let mut source = vec![[0.0; 2]; FRAMES];
    let mut key = source.clone();
    let mut dry = source.clone();
    // The silent preroll covers the arrangement clip's automatic edge fade.
    for i in 256..4096 {
        source[i] = [
            ((i * 17 % 73) as f32 - 36.0) / 2048.0,
            ((i * 13 % 51) as f32 - 25.0) / 2048.0,
        ];
        if i == PULSE {
            source[i] = [0.5, -0.375];
        }
        key[i] = [
            source[i][0] + ((i * 15 % 61) as f32 - 30.0) / 4096.0,
            source[i][1] + ((i * 9 % 47) as f32 - 23.0) / 4096.0,
        ];
    }
    dry[PULSE][1] = -0.75;
    let oracle = std::env::var_os("NDMS_P18_NATIVE_PCM").map(std::path::PathBuf::from);
    // Nota ea4778c2, acceptance/native.cpp, plus the dry route delayed by the device latency.
    for (kind, latency, left_peak, expected_left, native_right_at_dry, tolerance) in [
        (27, 1024, 3076, -0.259_214_04, -0.097_505_29, 2e-6),
        (29, 2048, 4099, 0.387_958_2, -0.3046377, 4e-5),
    ] {
        let mut device = json!({"builtinKind":kind});
        if kind == 29 {
            device["sidechainSource"] = json!(1);
            device["sidechainTapPre"] = json!(true);
        }
        let (_dir, doc) = bundle(
            json!({
                "formatVersion":39,
                "mixer":{"panLaw":"balance","panLawLegacy":true},
                "tracks":[
                    {"audioClips":[{"sample":"samples/program.wav"}],"devices":[device]},
                    {"audioClips":[{"sample":"samples/key.wav"}],"mainOutput":-1},
                    {"audioClips":[{"sample":"samples/dry.wav"}]}
                ]
            }),
            &[
                ("program.wav", &source),
                ("key.wav", &key),
                ("dry.wav", &dry),
            ],
        );
        let right_peak = PULSE + latency;
        let native = oracle.as_ref().map(|dir| {
            let bytes = fs::read(dir.join(format!("{kind}.pcm"))).unwrap();
            assert_eq!(bytes.len(), 8 * FRAMES);
            bytes
                .chunks_exact(4)
                .enumerate()
                .map(|(i, raw)| {
                    let sample = f32::from_le_bytes(raw.try_into().unwrap());
                    assert!(sample.is_finite(), "kind {kind}, native sample {i}");
                    if i == 2 * right_peak + 1 {
                        sample * CENTER_GAIN + dry[PULSE][1] * CENTER_GAIN
                    } else {
                        sample * CENTER_GAIN
                    }
                })
                .collect::<Vec<_>>()
        });
        let mut expected = None;
        for size in [64, 128, 512] {
            let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
            assert_eq!(renderer.main_latency(), latency, "kind {kind}");
            let mut pcm = vec![[f32::NAN; 2]; FRAMES];
            for block in pcm.chunks_mut(size) {
                renderer.process(block);
            }
            assert!(!renderer.faulted(), "kind {kind}, block {size}");
            assert!(
                pcm.iter().flatten().all(|sample| sample.is_finite()),
                "kind {kind}, block {size}"
            );
            let peaks = [0, 1].map(|channel| {
                (0..FRAMES)
                    .max_by(|&a, &b| pcm[a][channel].abs().total_cmp(&pcm[b][channel].abs()))
                    .unwrap()
            });
            assert_eq!(peaks, [left_peak, right_peak], "kind {kind}, block {size}");
            for (actual, reference) in [
                (pcm[left_peak][0], expected_left * CENTER_GAIN),
                (
                    pcm[right_peak][1],
                    native_right_at_dry * CENTER_GAIN + dry[PULSE][1] * CENTER_GAIN,
                ),
            ] {
                assert!(
                    (actual - reference).abs() <= tolerance,
                    "kind {kind}, block {size}: peak {actual} vs {reference}"
                );
            }
            if let Some(native) = &native {
                let error = pcm
                    .iter()
                    .flatten()
                    .zip(native)
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0, f32::max);
                eprintln!("kind {kind}, block {size}: native max absolute error {error:e}");
                assert!(
                    error <= tolerance,
                    "kind {kind}, block {size}: native PCM error {error:e}"
                );
            }
            if let Some(reference) = &expected {
                assert!(
                    &pcm == reference,
                    "kind {kind}, block {size}: PCM changed with partitioning"
                );
            } else {
                expected = Some(pcm);
            }
        }
    }
}

#[test]
fn same_revision_audio_approval_preserves_playhead_and_fades_from_dry() {
    use ndms_custom::{Approval, Program, ProgramDigest};
    use ndms_engine::custom::{CustomPrograms, CustomTelemetry, DIGEST_FIELD, INSTANCE_FIELD};
    use std::sync::Arc;

    let bytes = ndms_custom::compiler::compile(
        "export default device({ process(l, r) { return [l * 2, r * 2]; } });",
    )
    .unwrap();
    let digest = ProgramDigest::of(&bytes);
    let mut manifest = json!({"formatVersion":39, "tracks":[{
        "type":0, "volume":1.0, "pan":0.0,
        "audioClips":[{"sample":"samples/input.wav","startBeat":0.0}],
        "devices":[{"builtinKind":28, INSTANCE_FIELD:1, DIGEST_FIELD:digest.to_string()}],
    }]});
    let (_scratch, approved) = bundle(manifest.clone(), &[("input.wav", &[[0.125, -0.25]; 4096])]);
    manifest["tracks"][0]["devices"][0]["ndmsCustomDisabled"] = json!(true);
    let disabled = approved.with_manifest(manifest).unwrap();
    let mut running = Renderer::prepare(&disabled, RATE).unwrap();
    running.process(&mut [[0.0; 2]; 128]);

    let approval = Approval::for_reviewed_digest(digest);
    let program = Program::load(&bytes, Some(approval.clone())).unwrap();
    let telemetry = Arc::new(CustomTelemetry::default());
    let mut programs = CustomPrograms::default();
    programs
        .register(1, program, Default::default(), telemetry.clone())
        .unwrap();
    let mut next = Renderer::prepare_with_custom(&approved, RATE, &programs).unwrap();
    let mut wet = [[0.0; 2]; 512];
    HEAP_OPS.set(Some(0));
    let installed = next.continue_hosted_attach_from(&mut running, true);
    let position_at_install = next.position();
    next.process(&mut wet);
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    assert!(installed);
    assert_eq!(position_at_install, 128);
    let mut dry = [[0.0; 2]; 512];
    running.process(&mut dry);
    assert_ne!(dry[0], [0.0, 0.0]);
    for (index, (sample, dry)) in wet.into_iter().zip(dry).enumerate() {
        let gain = 1.0 + index.min(480) as f32 / 480.0;
        for (sample, dry) in sample.into_iter().zip(dry) {
            assert!(
                (sample - dry * gain).abs() < 1e-6,
                "frame {index}: {sample} vs {}",
                dry * gain
            );
        }
    }
    assert_eq!(telemetry.fault().0, 0);

    approval.revoke();
    HEAP_OPS.set(Some(0));
    next.process(&mut wet);
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    running.process(&mut dry);
    assert_eq!(wet, dry);
    assert_eq!(telemetry.fault().0, 3);
}

const RAMP_FRAMES: usize = 4096;
const EDIT: usize = 743;

fn at(frame: f64) -> f64 {
    frame / 24_000.0
}

fn stepped(target: Value, frame: usize, [before, after]: [f64; 2]) -> Value {
    let beat = at(frame as f64);
    let mut lane = target;
    lane["points"] = json!([
        {"beat":0, "value":before}, {"beat":beat, "value":before}, {"beat":beat, "value":after}
    ]);
    lane
}

fn noise() -> Vec<Frame> {
    let sample = |i: usize, step, range| ((i * step % range) as f32 - range as f32 / 2.0) / 256.0;
    (0..RAMP_FRAMES)
        .map(|i| [sample(i, 17, 113), sample(i, 13, 97)])
        .collect()
}

/// Process one device in the calls that Nota makes, which end at each of `cuts`.
fn native_calls(
    device: &Value,
    input: &[Frame],
    cuts: &[usize],
    mut edit: impl FnMut(&mut ndms_effects::Effect, usize),
) -> Vec<Frame> {
    let mut effect = ndms_effects::Effect::prepare(device, RATE, input.len()).unwrap();
    let mut output = input.to_vec();
    let mut cuts = cuts.to_vec();
    cuts.extend([0, input.len()]);
    cuts.sort_unstable();
    cuts.dedup();
    for call in cuts.windows(2) {
        edit(&mut effect, call[0]);
        let context = ndms_effects::ProcessContext {
            bpm: 120.0,
            start_frame: call[0] as u64,
            beats_per_bar: 4.0,
            beat: at(call[0] as f64),
            playing: true,
            sidechain: None,
        };
        effect.process(&mut output[call[0]..call[1]], context);
    }
    output
}

fn callbacks(frames: usize) -> impl Iterator<Item = usize> {
    (0..RAMP_FRAMES).step_by(frames)
}

/// Render device callbacks in shorter spans. Returns the first track and the main output.
fn render_calls(doc: &ProjectDocument, callback: usize, span: usize) -> [Vec<Frame>; 2] {
    let mut renderer = Renderer::prepare(doc, RATE).unwrap();
    let mut main = vec![[0.0; 2]; RAMP_FRAMES];
    let mut track = main.clone();
    HEAP_OPS.set(Some(0));
    for (main, track) in main.chunks_mut(callback).zip(track.chunks_mut(callback)) {
        renderer.begin_device_output_callback(main.len());
        for (main, track) in main.chunks_mut(span).zip(track.chunks_mut(span)) {
            renderer.process_track_tap(main, 0, track).unwrap();
        }
    }
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    [track, main]
}

fn assert_frames(actual: &[Frame], expected: &[Frame], label: &str) {
    let first = actual.iter().zip(expected).position(|(a, b)| a != b);
    assert_eq!(first, None, "{label}: first different frame");
}

fn ramped_song(track: Value, master: Value) -> (TempDir, ProjectDocument) {
    let mut tracks = vec![
        json!({"volume":1, "pan":0, "audioClips":[{"sample":"samples/noise.wav","startBeat":0}]}),
    ];
    tracks[0]
        .as_object_mut()
        .unwrap()
        .extend(track.as_object().unwrap().clone());
    bundle(
        json!({"formatVersion":39, "mixer":{"panLaw":"balance"}, "tracks":tracks, "master":master}),
        &[("noise.wav", &noise())],
    )
}

/// The clip as it reaches the first insert on its track and on Master.
fn dry_clip() -> [Vec<Frame>; 2] {
    let (_dir, doc) = ramped_song(json!({}), json!({}));
    render_calls(&doc, 256, 256)
}

#[test]
fn gain_steps_ramp_to_the_end_of_the_native_call_at_every_block_size() {
    // (kind, parameter, values) for each device whose gains ramp once per call.
    let devices: [(u32, u32, [f64; 2]); 9] = [
        (1, 4, [0.0, 12.0]),
        (1, 6, [100.0, 0.0]),
        (6, 6, [2.0, 8.0]),
        (6, 7, [0.125, 0.875]),
        (8, 9, [0.3, 0.8]),
        (12, 9, [0.3, 0.8]),
        (14, 1, [-6.0, 6.0]),
        (17, 3, [0.3, 0.7]),
        (17, 13, [0.2, 0.9]),
    ];
    let inputs = dry_clip();
    for (kind, parameter, values) in devices {
        let mut device = json!({"builtinKind":kind});
        if kind == 1 {
            device["params"] = json!([-40, 6]);
        }
        let lane = stepped(
            json!({"target":2, "deviceIndex":0, "paramIndex":parameter}),
            EDIT,
            values,
        );
        let strip = json!({"devices":[device], "automation":[lane]});
        let (_track, on_track) = ramped_song(strip.clone(), json!({}));
        let (_master, on_master) = ramped_song(json!({}), strip);
        let latency = Renderer::prepare(&on_track, RATE).unwrap().main_latency();
        let mut short = None;
        for block in [63, 128, 256, 257, 512, 1024, 4096] {
            let cuts: Vec<_> = callbacks(block).chain([EDIT]).collect();
            let mut expected = inputs.each_ref().map(|input| {
                native_calls(&device, input, &cuts, |effect, frame| {
                    effect.set_parameter(parameter, values[usize::from(frame >= EDIT)] as f32);
                })
            });
            // The main output is limited to full scale.
            for sample in expected[1].iter_mut().flatten() {
                *sample = sample.clamp(-1.0, 1.0);
            }
            for (place, doc) in [&on_track, &on_master].into_iter().enumerate() {
                let label = format!("{kind}/{parameter}, place {place}, block {block}");
                let streamed = render_calls(doc, block, 128);
                assert_frames(&streamed[place], &expected[place], &label);
                let mut renderer = Renderer::prepare(doc, RATE).unwrap();
                let offline = renderer.render(RAMP_FRAMES, block).unwrap().frames;
                assert_frames(&offline, &streamed[1], &label);
            }
            let [expected, _] = expected;
            if block == 256 {
                short = Some(expected);
            } else if block == RAMP_FRAMES {
                let short = short.as_ref().unwrap();
                assert!(
                    (EDIT..999 + latency).any(|i| (expected[i][0] - short[i][0]).abs() > 1e-3),
                    "{kind}/{parameter}: the block size has no audible effect"
                );
            }
        }
    }
}

#[test]
fn gain_ramps_end_only_where_nota_divides_the_device_call() {
    let [input, master_input] = dry_clip();
    let device = json!({"builtinKind":6});
    let output = stepped(
        json!({"target":2, "deviceIndex":0, "paramIndex":6}),
        EDIT,
        [2.0, 8.0],
    );
    let expected = |input: &[Frame], cuts: &[usize]| {
        native_calls(&device, input, cuts, |effect, frame| {
            effect.set_parameter(6, if frame >= EDIT { 8.0 } else { 2.0 });
        })
    };
    let whole = expected(&input, &[EDIT]);
    let strip = json!({"devices":[device], "automation":[output]});
    let render = |doc: &ProjectDocument| {
        let [track, _] = render_calls(doc, RAMP_FRAMES, 128);
        track
    };

    // A tempo change ends a track call, but Master gets the whole callback.
    let cut = EDIT + 100;
    let tempo = json!({"target":6, "deviceIndex":-1, "paramIndex":-1, "points":[
        {"beat":0, "value":120}, {"beat":at(cut as f64 - 0.5), "value":120},
        {"beat":at(cut as f64 - 0.5), "value":90}
    ]});
    let (_dir, doc) = ramped_song(strip.clone(), json!({"automation":[tempo]}));
    let divided = expected(&input, &[EDIT, cut]);
    assert_frames(&render(&doc), &divided, "tempo change on a track");
    assert_ne!(divided, whole);
    let mut master = strip.clone();
    master["automation"].as_array_mut().unwrap().push(tempo);
    let (_dir, doc) = ramped_song(json!({}), master);
    let [_, main] = render_calls(&doc, RAMP_FRAMES, 128);
    assert_frames(
        &main,
        &expected(&master_input, &[EDIT]),
        "tempo change on Master",
    );

    // A meter marker divides neither.
    let (_dir, doc) = ramped_song(strip.clone(), json!({}));
    let mut manifest = doc.manifest().clone();
    manifest["transport"] = json!({"bpm":960, "meterMarkers":[
        {"bar":0, "numerator":1, "denominator":16}, {"bar":1, "numerator":3, "denominator":4}
    ]});
    let beat = EDIT as f64 / 3000.0;
    for point in &mut manifest["tracks"][0]["automation"][0]["points"]
        .as_array_mut()
        .unwrap()[1..]
    {
        point["beat"] = json!(beat);
    }
    let metered = doc.with_manifest(manifest).unwrap();
    assert_frames(&render(&metered), &whole, "meter change");

    // Another sloped lane on the same device divides the call on the 64-frame song grid.
    let slope = json!({"target":2, "deviceIndex":0, "paramIndex":0, "points":[
        {"beat":0, "value":2}, {"beat":at(6400.0), "value":2.4}
    ]});
    let mut sloped = strip.clone();
    sloped["automation"].as_array_mut().unwrap().push(slope);
    let (_dir, doc) = ramped_song(sloped, json!({}));
    let grid: Vec<_> = callbacks(64).chain([EDIT]).collect();
    assert_frames(&render(&doc), &expected(&input, &grid), "sloped neighbour");

    // CV divides every track call into 64-frame control intervals.
    let mut linked = strip.clone();
    linked["modulators"] = json!([{"id":1, "kind":4, "depth":0.0}]);
    linked["cvLinks"] = json!([{"source":1, "device":0, "param":0, "base":2.0}]);
    let (_dir, doc) = ramped_song(linked, json!({}));
    assert_frames(&render(&doc), &expected(&input, &grid), "CV control");

    // The loop seam ends the call after the last frame of the region.
    let (_dir, doc) = ramped_song(strip, json!({}));
    let mut manifest = doc.manifest().clone();
    manifest["transport"] = json!({"loopOn":true, "loopStart":0.0, "loopEnd":at(cut as f64)});
    let looped = doc.with_manifest(manifest).unwrap();
    assert_frames(&render(&looped)[..cut], &divided[..cut], "loop seam");
}

#[test]
fn rack_gain_ramps_ignore_automation_on_sibling_devices() {
    let amp = || ndms_racks::Child {
        kind: 6,
        params: ndms_effects::builtin_parameters(6)
            .unwrap()
            .iter()
            .map(|parameter| parameter.default)
            .collect(),
        ..ndms_racks::Child::default()
    };
    let child = |slot: usize, parameter: usize| json!({"target":2, "deviceIndex":0, "chain":0, "slot":slot, "paramIndex":parameter});
    let mut sibling = child(1, 0);
    sibling["points"] = json!([{"beat":0, "value":2}, {"beat":at(6400.0), "value":2.4}]);
    let (dir, doc) = ramped_song(
        json!({
            "devices":[{"builtinKind":5, "state":"plugin-states/rack.bin"}],
            "automation":[stepped(child(0, 6), EDIT, [2.0, 8.0]), sibling],
        }),
        json!({}),
    );
    write_rack(&dir, vec![amp(), amp()]);

    let [input, _] = dry_clip();
    let device = json!({"builtinKind":6});
    for block in [128, 512, 4096] {
        let cuts: Vec<_> = callbacks(block).chain([EDIT]).collect();
        let first = native_calls(&device, &input, &cuts, |effect, frame| {
            effect.set_parameter(6, if frame >= EDIT { 8.0 } else { 2.0 });
        });
        let grid: Vec<_> = callbacks(block).chain(callbacks(64)).collect();
        let expected = native_calls(&device, &first, &grid, |_, _| {});
        let [track, _] = render_calls(&doc, block, 128);
        assert_frames(&track, &expected, &format!("rack at {block}"));
    }
}

#[test]
fn auto_shift_follows_scale_on_playback_and_render_without_altering_the_project() {
    let tone: Vec<_> = (0..8192)
        .map(|i| [(0.3 * (std::f64::consts::TAU * 447.1 * i as f64 / RATE as f64).sin()) as f32; 2])
        .collect();
    let (_dir, doc) = bundle(
        json!({
            "formatVersion":39,
            "tracks":[
                {"audioClips":[{"sample":"samples/tone.wav"}],
                 "devices":[{"builtinKind":10,"params":[0,0.25,1,0.15,0.5,1,0.3636,0,0.5,1]}]},
                {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":2,"params":[11,10,0,1,0,0,0,0,0,0,0,0,0,0,0]}]}
            ]
        }),
        &[("tone.wav", &tone)],
    );
    let original = doc.manifest().clone();
    let mut manual = original.clone();
    let params = &mut manual["tracks"][0]["devices"][0]["params"];
    params[9] = json!(0);
    let fallback = compare_paths(&doc.with_manifest(manual.clone()).unwrap(), tone.len());
    // B only, expressed as Auto Shift's absolute pitch classes.
    let mut notes: Vec<_> = ndms_effects::builtin_parameters(10)
        .unwrap()
        .iter()
        .map(|p| p.default)
        .collect();
    notes[0] = 1.;
    notes[17] = 1.;
    notes[18..29].fill(0.);
    notes[29] = 1.;
    manual["tracks"][0]["devices"][0]["params"] = json!(notes);
    let expected = compare_paths(&doc.with_manifest(manual).unwrap(), tone.len());
    assert!(
        expected
            .iter()
            .zip(&fallback)
            .any(|(a, b)| (a[0] - b[0]).abs() > 0.05)
    );
    let actual = compare_paths(&doc, tone.len());
    assert!(actual == expected);
    assert_eq!(*doc.manifest(), original);
}

#[test]
fn auto_shift_reads_an_automated_scale_at_the_detector_hop() {
    let tone: Vec<_> = (0..8192)
        .map(|i| [(0.3 * (std::f64::consts::TAU * 447.1 * i as f64 / RATE as f64).sin()) as f32; 2])
        .collect();
    // Change A to B eight samples after the hop at 4096. A 257-frame
    // callback straddles both, while a 128-frame callback ends at the hop.
    let (_dir, doc) = bundle(
        json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[
                {"audioClips":[{"sample":"samples/tone.wav"}],
                 "devices":[{"builtinKind":10,"params":[0,0.25,1,0.15,0.5,1,0.3636,0,0.5,1]}]},
                {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":2,"params":[9,10,0,1,0,0,0,0,0,0,0,0,0,0,0]}],
                 "automation":[{"target":4,"deviceIndex":0,"paramIndex":0,
                 "points":[{"beat":0,"value":9},{"beat":0.171,"value":9},{"beat":0.171,"value":11}]}]}
            ]
        }),
        &[("tone.wav", &tone)],
    );
    let actual = compare_paths(&doc, tone.len());
    let mut fixed = doc.manifest().clone();
    fixed["tracks"][1]["automation"] = json!([]);
    let reference = compare_paths(&doc.with_manifest(fixed).unwrap(), tone.len());
    assert!(actual[..4096] == reference[..4096]);
    assert!(actual[6000..] != reference[6000..]);
}

#[test]
fn auto_shift_in_a_master_rack_prefers_its_midi_track_scale_to_an_earlier_track() {
    let tone: Vec<_> = (0..8192)
        .map(|i| [(0.3 * (std::f64::consts::TAU * 447.1 * i as f64 / RATE as f64).sin()) as f32; 2])
        .collect();
    let (dir, doc) = bundle(
        json!({
            "formatVersion":39,
            "tracks":[
                {"audioClips":[{"sample":"samples/tone.wav"}]},
                {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":2,"params":[0,0]}]},
                {"type":1,"instrument":{"kind":0},"midiEffects":[{"kind":2,"params":[0,8]}]}
            ],
            "master":{
                "devices":[{"builtinKind":5,"state":"plugin-states/rack.bin"}],
                "nestedSidechains":[{"host":0,"chain":0,"slot":0,"source":2}]
            }
        }),
        &[("tone.wav", &tone)],
    );
    let render = |scale, follow| {
        write_rack(
            &dir,
            vec![ndms_racks::Child {
                kind: 10,
                params: vec![0., scale, 1., 0.15, 0.5, 1., 0.3636, 0., 0.5, follow],
                ..Default::default()
            }],
        );
        compare_paths(&doc, tone.len())
    };
    let followed = render(0.25, 1.);
    assert!(followed == render(1., 0.));
    assert!(followed != render(0.25, 0.));
}

#[test]
fn rack_previews_override_only_the_addressed_child_and_restore_automation() {
    let (dir, doc) = bundle(
        json!({
            "formatVersion":39,
            "tracks":[{
                "audioClips":[{"sample":"samples/level.wav"}],
                "devices":[{"builtinKind":5,"state":"plugin-states/rack.bin"}],
                "automation":[{"target":2,"deviceIndex":0,"chain":0,"slot":1,"paramIndex":8,
                    "points":[{"beat":0,"value":1}]}]
            }]
        }),
        &[("level.wav", &[[0.25, -0.125]; 4096])],
    );
    let utility = ndms_racks::Child {
        kind: 4,
        ..Default::default()
    };
    write_rack(
        &dir,
        vec![
            utility.clone(),
            utility.clone(),
            ndms_racks::Child {
                bypassed: true,
                ..utility
            },
        ],
    );
    let mut engine = Renderer::prepare(&doc, RATE).unwrap();
    let controls: Vec<_> = engine
        .effect_parameter_previews()
        .enumerate()
        .filter(|(_, (_, param, _))| *param == 8)
        .collect();
    assert_eq!(controls.len(), 2);
    assert_ne!(controls[0].1.0, controls[1].1.0);
    let mut block = [[0.; 2]; 128];
    for _ in 0..4 {
        engine.process(&mut block);
    }
    let baseline = block[127];
    assert!(baseline[0] > 0.1 && baseline[1] > 0.05);
    HEAP_OPS.set(Some(0));
    engine.set_effect_parameter_preview(controls[1].0, Some(0.));
    engine.process(&mut block);
    let active = block[127];
    engine.set_effect_parameter_preview(controls[1].0, None);
    engine.process(&mut block);
    let restored = block[127];
    engine.set_effect_parameter_preview(controls[0].0, Some(1.));
    engine.set_effect_parameter_preview(controls[1].0, Some(0.));
    engine.process(&mut block);
    let both = block[127];
    engine.clear_effect_parameter_previews();
    engine.process(&mut block);
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    assert_eq!(active, [baseline[0], -baseline[1]]);
    assert_eq!(restored, baseline);
    assert_eq!(both, baseline);
    assert_eq!(block[127], baseline);
}

fn shutter_map() -> Value {
    let mut params: Vec<_> = ndms_effects::builtin_parameters(19)
        .unwrap()
        .iter()
        .map(|p| p.default)
        .collect();
    params[5] = 1.0;
    params[6] = 0.0;
    params[16] = 1.0;
    params[17] = 0.0;
    params[18] = 0.75;
    params[22] = 0.0;
    params[27] = 0.125;
    params[28] = 0.0;
    params[29] = 1.0;
    json!({"builtinKind":19,"params":params})
}

#[test]
fn unpatched_pattern_out_reports_the_last_sample_even_without_cv_links() {
    let doc = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39, "bpm":120,
            "tracks":[{"type":0,"devices":[shutter_map()]}]}))
        .unwrap();
    let mut engine = Renderer::prepare(&doc, RATE).unwrap();
    let insert = ndms_engine::EffectId {
        node: ndms_engine::NodeId::Track(0),
        slot: Some(0),
    };
    assert_eq!(engine.cv_audio_parameter(insert, None, 27), Some(1.0));
    engine.process(&mut [[0.0; 2]; 64]);
    let value = engine.cv_audio_parameter(insert, None, 27).unwrap();
    assert!((value - 0.44769758).abs() < 1e-6);
    assert_eq!(engine.cv_audio_parameter(insert, None, 28), None);
}

#[test]
fn shutter_pattern_out_pans_an_earlier_insert_at_control_boundaries() {
    let frames = [[0.25; 2]; 4096];
    let (_dir, doc) = bundle(
        json!({
            "formatVersion":39, "bpm":120,
            "tracks":[{
                "audioClips":[{"sample":"samples/level.wav"}],
                "devices":[{"builtinKind":4}, shutter_map()],
                "cvLinks":[{"sourceKind":1,"sourceDevice":1,"sourceParam":27,
                             "device":0,"param":1,"base":-1.0}]
            }]
        }),
        &[("level.wav", &frames)],
    );
    // A host call reads the live output again (RenderBlockLoop.cpp:535-575 and
    // EngineModulationApply.cpp:23-41), so only calls that end on the control grid agree.
    let wet = compare_paths_in(&doc, frames.len(), 256);
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["cvLinks"] = json!([]);
    let dry = compare_paths(&doc.with_manifest(manifest.clone()).unwrap(), frames.len());
    assert!(dry[63][0] > 0.0 && dry[63][0] == dry[63][1]);
    assert_eq!(wet[63], [0.0, dry[63][1]]);
    let smooth = 1.0 - (-1.0_f32 / (0.005 * RATE as f32)).exp();
    assert!((wet[64][0] / dry[64][0] - smooth).abs() < 1e-6);
    let first_right = 1.0 + (2.0 * 0.44769758 - 1.0) * smooth;
    assert!((wet[64][1] / dry[64][1] - first_right).abs() < 1e-6);
    assert!((wet[2048][1] / dry[2048][1] - 0.5).abs() < 0.001);
    assert!(wet[3900][0] < 0.01 && wet[3900][1] > dry[3900][1] * 0.95);

    manifest["tracks"][0]["cvLinks"] = doc.manifest()["tracks"][0]["cvLinks"].clone();
    manifest["tracks"][0]["devices"][1]["bypassed"] = json!(true);
    assert_eq!(
        compare_paths(&doc.with_manifest(manifest).unwrap(), frames.len()),
        dry
    );
}

// Shutter.cpp:441 publishes the output as it renders, and EngineModulationApply.cpp:23-41 reads it
// where each segment begins: at a host call as well as on the 64-frame control grid.
#[test]
fn shutter_output_is_read_again_where_a_host_call_begins() {
    let doc = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39, "bpm":120, "tracks":[{
            "type":0,"devices":[{"builtinKind":4}, shutter_map()],
            "cvLinks":[{"sourceKind":1,"sourceDevice":1,"sourceParam":27,
                         "device":0,"param":1,"base":-1.0}]
        }]}))
        .unwrap();
    let mut engine = Renderer::prepare(&doc, RATE).unwrap();
    let insert = ndms_engine::EffectId {
        node: ndms_engine::NodeId::Track(0),
        slot: Some(1),
    };
    let mut moved = 0;
    for call in 0..20 {
        let output = engine.cv_audio_parameter(insert, None, 27).unwrap();
        let held = engine.cv_parameter_observers().next().unwrap().get();
        engine.process(&mut [[0.0; 2]; 50]);
        let value = engine.cv_parameter_observers().next().unwrap().get();
        if call * 50 / 64 == (call * 50 + 49) / 64 && call > 0 {
            assert_eq!(value, Some(2.0 * output - 1.0), "call {call}");
            moved += usize::from(value != held);
        }
    }
    assert!(moved > 2, "the output moved in {moved} calls");
}

#[test]
fn shutter_output_follows_all_automated_steps_across_tracks_and_master() {
    let mut source = shutter_map();
    source["params"][22] = json!(1.0);
    let lanes = (0..32)
        .map(|i| {
            json!({
                "target":2,"deviceIndex":0,"paramIndex":28+i,
                "points":[{"beat":0.0, "value":(i % 2) as f32}]
            })
        })
        .collect::<Vec<_>>();
    let frames = [[0.25; 2]; 24000];
    let (_dir, doc) = bundle(
        json!({
            "formatVersion":39,"bpm":120,
            "tracks":[{"type":0,"audioClips":[{"sample":"samples/level.wav"}],
                        "devices":[{"builtinKind":4}]},
                      {"type":0,"devices":[source],"automation":lanes,
                       "audioClips":[{"sample":"samples/level.wav"}],
                       "cvLinks":[
                         {"sourceKind":1,"sourceDevice":0,"sourceParam":27,"targetTrack":0,"device":0,"param":7},
                         {"sourceKind":1,"sourceDevice":0,"sourceParam":27,"targetTrack":-2,"device":0,"param":8}
                       ]}],
            "master":{"devices":[{"builtinKind":4}]}
        }),
        &[("level.wav", &frames)],
    );
    // Calls end on the control grid, where the live output is read in any case.
    let audio = compare_paths_in(&doc, frames.len(), 256);
    for step in 0..32 {
        let [left, right] = audio[step * 750 + 500];
        if step % 2 == 0 {
            assert!(left > 0.3 && right > 0.3, "step {step}: {left}, {right}");
        } else {
            assert!(
                left.abs() < 1e-6 && right < -0.3,
                "step {step}: {left}, {right}"
            );
        }
    }
}

#[test]
fn shutter_output_reads_audio_and_instrument_rack_children() {
    use ndms_racks::{Chain, Child, RackKind, RackState};
    let params = serde_json::from_value::<Vec<f32>>(shutter_map()["params"].clone()).unwrap();
    for kind in [RackKind::Audio, RackKind::Instrument] {
        let audio = kind == RackKind::Audio;
        let mut rack = RackState::empty(kind);
        rack.chains.push(Chain {
            instrument: if audio {
                Child::default()
            } else {
                Child {
                    kind: 6,
                    ..Child::default()
                }
            },
            effects: vec![Child {
                kind: 19,
                params: params.clone(),
                ..Child::default()
            }],
            ..Chain::default()
        });
        let (doc, state) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let mut track = if audio {
            json!({"type":0,"devices":[{"builtinKind":5,"state":state},{"builtinKind":4}]})
        } else {
            json!({"type":1,"instrument":{"kind":3,"state":state},"devices":[{"builtinKind":4}],
                "midiClips":[{"startBeat":0,"lengthBeats":1,
                            "notes":[{"pitch":60,"start":0,"length":0.25,"velocity":0.75}]}]})
        };
        track["cvLinks"] = json!([{"sourceKind":1,"sourceDevice":if audio {0} else {-1},
            "sourceChain":0,"sourceSlot":0,"sourceParam":27,"device":usize::from(audio),"param":7}]);
        let doc = doc
            .with_manifest(json!({"formatVersion":39,"tracks":[track]}))
            .unwrap();
        let mut engine = Renderer::prepare(&doc, RATE).unwrap();
        let observer = engine.cv_parameter_observers().next().unwrap().clone();
        let mut block = [[0.0; 2]; 64];
        HEAP_OPS.set(Some(0));
        engine.process(&mut block);
        let insert = ndms_engine::EffectId {
            node: ndms_engine::NodeId::Track(0),
            slot: audio.then_some(0),
        };
        let output = engine.cv_audio_parameter(insert, Some((0, 0)), 27).unwrap();
        engine.process(&mut block);
        assert_eq!(HEAP_OPS.replace(None), Some(0));
        let value = observer.get().unwrap();
        assert_eq!(value, output);
        assert!((value - 0.44769758).abs() < 1e-6, "{kind:?}: {value}");
    }
}

/// EngineModulationApply.cpp 23-45 and 91-116 reads the last published output for each link,
/// so feedback settles over control segments. RenderRoutingPlan.cpp 112-207 leaves missing
/// ends inert. Neither stops the song.
#[test]
fn shutter_output_feedback_reads_the_previous_segment_and_missing_ends_are_inert() {
    let link = |src, from, dst, to| {
        json!({
            "sourceKind":1,"sourceDevice":src,"sourceParam":from,"device":dst,"param":to
        })
    };
    let doc = ProjectDocument::new();
    let prepare_with = |shutter: Value, links: Vec<Value>| {
        let input = doc
            .with_manifest(json!({"formatVersion":39,"tracks":[{
                "devices":[shutter,{"builtinKind":4},shutter],"cvLinks":links
            }]}))
            .unwrap();
        Renderer::prepare(&input, RATE).unwrap()
    };
    let prepare = |links| prepare_with(shutter_map(), links);
    let read = |engine: &Renderer, slot, param| {
        let node = ndms_engine::NodeId::Track(0);
        engine.cv_audio_parameter(
            ndms_engine::EffectId {
                node,
                slot: Some(slot),
            },
            None,
            param,
        )
    };
    let mut block = [[0.0; 2]; 64];
    // At full depth the output is the smoothed pattern itself.
    let mut full = shutter_map();
    full["params"][18] = json!(1.0);
    let mut pattern = prepare_with(full, vec![link(0, 27, 1, 0)]);
    let pattern: Vec<_> = std::iter::repeat_with(|| {
        pattern.process(&mut block);
        read(&pattern, 0, 27).unwrap()
    })
    .take(6)
    .collect();
    let mut direct = prepare(vec![link(0, 27, 0, 18)]);
    // Starting from its minimum, the gain passes the normalized value through.
    let mut gain = link(0, 27, 1, 0);
    gain["base"] = json!(ndms_effects::builtin_parameters(4).unwrap()[0].minimum);
    let mut around = prepare(vec![gain, link(1, 0, 2, 18), link(2, 27, 0, 18)]);
    let mut depth = 1.0;
    for value in pattern {
        direct.process(&mut block);
        around.process(&mut block);
        for (engine, slot) in [(&direct, 0), (&around, 2), (&around, 0)] {
            let actual = read(engine, slot, 18).unwrap();
            assert!((actual - depth).abs() < 1e-6, "{actual} != {depth}");
        }
        depth = 1.0 - depth * (1.0 - value);
    }
    for links in [
        vec![link(0, 61, 1, 0)],
        vec![link(3, 27, 1, 0)],
        vec![link(0, 27, 1, 99)],
    ] {
        let mut engine = prepare(links);
        engine.process(&mut block);
        assert_eq!(engine.cv_parameter_observers().count(), 0);
    }
    prepare(vec![
        link(0, 27, 0, 0),
        link(0, 27, 2, 18),
        link(2, 27, 0, 25),
    ]);
}

#[test]
fn chamber_low_shelf_matches_nota_pcm() {
    // Rendered by Nota at ea4778c2. The dry path is open and the EQ is last, so a 40 Hz tone on
    // the left and a 90 Hz tone on the right meet only the low shelf.
    let tone = |hz: f64, i: usize| {
        (0.004 * (std::f64::consts::TAU * hz * i as f64 / f64::from(RATE)).sin()) as f32
    };
    let tones: Vec<Frame> = (0..9600).map(|i| [tone(40.0, i), tone(90.0, i)]).collect();
    for (gain, expected) in [
        (
            0.25,
            [
                [-0.6246871, -0.0147115],
                [0.114408, -0.255508],
                [0.1111348, -0.2486667],
            ],
        ),
        (
            0.45,
            [
                [-0.227, -0.03032384],
                [0.05155595, -0.114254],
                [0.05037098, -0.1118841],
            ],
        ),
        (
            0.52,
            [
                [0.1167659, 0.01838812],
                [-0.02750106, 0.06067181],
                [-0.02689231, 0.05947415],
            ],
        ),
        (
            0.6,
            [
                [0.7317444, 0.1626388],
                [-0.1915001, 0.4195327],
                [-0.1876908, 0.4122921],
            ],
        ),
    ] {
        let mut params: Vec<_> = ndms_effects::builtin_parameters(20)
            .unwrap()
            .iter()
            .map(|parameter| parameter.default)
            .collect();
        (params[1], params[33], params[36]) = (0.0, gain, 1.0);
        let (_dir, doc) = bundle(
            json!({"formatVersion":39, "mixer":{"panLaw":"balance"}, "tracks":[{
                "volume":1, "pan":0, "audioClips":[{"sample":"samples/tones.wav", "startBeat":0}],
                "devices":[{"builtinKind":20, "params":params}]
            }]}),
            &[("tones.wav", &tones)],
        );
        let pcm = Renderer::prepare(&doc, RATE)
            .unwrap()
            .render(9600, 256)
            .unwrap()
            .frames;
        for (frame, expected) in [300, 2400, 7201].into_iter().zip(expected) {
            for (sample, expected) in pcm[frame].into_iter().zip(expected) {
                assert!(
                    (sample - expected).abs() < 5e-6,
                    "gain {gain}, frame {frame}: {sample} != {expected}"
                );
            }
        }
    }
}

#[test]
fn a_device_judges_silence_over_a_whole_nota_call() {
    // Rendered by Nota at ea4778c2 in calls of 8192 frames. The devices sleep from the first
    // tone to the call at frame 40960, where the second tone begins 2340 frames later. Nota runs
    // that whole call, silence included, so it differs by up to 0.023 from calls of 256 frames.
    let tone = |hz: f64, i: usize| match i {
        300..1300 | 43_300..45_000 => {
            (0.5 * (std::f64::consts::TAU * hz * i as f64 / f64::from(RATE)).sin()) as f32
        }
        _ => 0.0,
    };
    let tones: Vec<Frame> = (0..49_152)
        .map(|i| [tone(440.0, i), tone(660.0, i)])
        .collect();
    let cases = [
        (
            1,
            None,
            [
                (43718, [-0.3298039, 0.2295273]),
                (44000, [0.2510074, -1.562173e-13]),
            ],
        ),
        (
            9,
            Some((0, 1.0)),
            [
                (43301, [-0.1184357, 0.1261542]),
                (43330, [0.2619709, -0.1740824]),
            ],
        ),
        (
            18,
            None,
            [
                (45800, [0.05709422, -0.08522991]),
                (45934, [0.3775608, 0.260644]),
            ],
        ),
        (
            21,
            None,
            [
                (43509, [-0.1059182, 0.3268786]),
                (44000, [0.07980119, -0.0004136258]),
            ],
        ),
    ];
    for (kind, change, expected) in cases {
        let mut params: Vec<_> = ndms_effects::builtin_parameters(kind)
            .unwrap()
            .iter()
            .map(|parameter| parameter.default)
            .collect();
        if let Some((index, value)) = change {
            params[index] = value;
        }
        let (_dir, doc) = bundle(
            json!({"formatVersion":39, "mixer":{"panLaw":"balance"}, "tracks":[{
                "volume":1, "pan":0, "audioClips":[{"sample":"samples/tones.wav", "startBeat":0}],
                "devices":[{"builtinKind":kind, "params":params}]
            }]}),
            &[("tones.wav", &tones)],
        );
        let pcm = Renderer::prepare(&doc, RATE)
            .unwrap()
            .render(tones.len(), 8192)
            .unwrap()
            .frames;
        for (frame, expected) in expected {
            for (sample, expected) in pcm[frame].into_iter().zip(expected) {
                assert!(
                    (sample - expected).abs() < 5e-6,
                    "kind {kind}, frame {frame}: {sample} != {expected}"
                );
            }
        }
    }
}

#[test]
fn an_eighteen_db_bell_uses_two_stages() {
    // Rendered by Nota at ea4778c2 (EqFilterBank.cpp 310-311): Bell, 1 kHz, +12 dB, 18 dB/oct.
    let tone = |hz: f64, i: usize| match i {
        300..1300 => (0.5 * (std::f64::consts::TAU * hz * i as f64 / f64::from(RATE)).sin()) as f32,
        _ => 0.0,
    };
    let tones: Vec<Frame> = (0..2400)
        .map(|i| [tone(440.0, i), tone(660.0, i)])
        .collect();
    let mut params: Vec<_> = ndms_effects::builtin_parameters(0)
        .unwrap()
        .iter()
        .map(|parameter| parameter.default)
        .collect();
    (params[15], params[17], params[18], params[43]) = (1.0, 1000.0, 12.0, 4.0);
    let (_dir, doc) = bundle(
        json!({"formatVersion":39, "mixer":{"panLaw":"balance"}, "tracks":[{
            "volume":1, "pan":0, "audioClips":[{"sample":"samples/tones.wav", "startBeat":0}],
            "devices":[{"builtinKind":0, "params":params}]
        }]}),
        &[("tones.wav", &tones)],
    );
    let pcm = Renderer::prepare(&doc, RATE)
        .unwrap()
        .render(tones.len(), 256)
        .unwrap()
        .frames;
    for (frame, expected) in [
        (330, [0.5782478, -0.6703538]),
        (711, [-0.5359527, -0.894284]),
        (1200, [0.4784216, -0.5735804]),
    ] {
        for (sample, expected) in pcm[frame].into_iter().zip::<Frame>(expected) {
            assert!(
                (sample - expected).abs() < 5e-6,
                "frame {frame}: {sample} != {expected}"
            );
        }
    }
}

#[test]
fn a_full_strata_loop_at_192_khz_loads_from_the_project() {
    let frames = 192_000_usize * 16;
    let mut state = Vec::with_capacity(20 + 8 * (12 + frames * 8));
    for word in [1, 192_000, frames as i32, 8, 8_i32] {
        state.extend(word.to_le_bytes());
    }
    state.resize(20 + 8 * (12 + frames * 8), 0);
    let end = state.len();
    state[end - 4..].copy_from_slice(&0.5_f32.to_le_bytes());
    let device = json!({"builtinKind": 15, "state": "plugin-states/full.bin"});
    let (dir, _) = bundle(
        json!({"formatVersion": 39, "tracks": [{"type": 0, "devices": [device]}]}),
        &[],
    );
    let root = dir.path().join("synthetic.nota");
    fs::create_dir_all(root.join("plugin-states")).unwrap();
    fs::write(root.join("plugin-states/full.bin"), &state).unwrap();
    let doc = ProjectDocument::open(&root).unwrap();
    let mut renderer = Renderer::prepare(&doc, 192_000).unwrap();
    let observer = renderer.observe_effects().remove(0).observer.unwrap();
    assert!(observer.read_strata_loop(usize::MAX).unwrap() == state);
}
