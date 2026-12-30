// SPDX-License-Identifier: AGPL-3.0-only

#[path = "rack_render/bend.rs"]
mod bend;
#[path = "rack_render/effects.rs"]
mod effects;
#[path = "rack_render/grain.rs"]
mod grain;
#[path = "rack_render/instrument_cv.rs"]
mod instrument_cv;

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    fs,
    path::Path,
};

use ndms_engine::{GraphMap, RenderError, Renderer};
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use serde_json::{Value, json};

const RATE: u32 = 48_000;
const FPB: f64 = 24_000.0;

struct Allocator;
thread_local! {
    static HEAP_OPS: Cell<Option<usize>> = const { Cell::new(None) };
}

#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

fn count() {
    let _ = HEAP_OPS.try_with(|counter| {
        if let Some(total) = counter.get() {
            counter.set(Some(total + 1));
        }
    });
}

// SAFETY: Delegate the unchanged pointer and layout to System.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count();
        unsafe { System.dealloc(pointer, layout) };
    }
}

fn project(root: &Path, tracks: Value, states: &[(&str, &[u8])]) -> ProjectDocument {
    let dir = root.join("plugin-states");
    fs::create_dir_all(&dir).unwrap();
    for (name, state) in states {
        fs::write(dir.join(name), state).unwrap();
    }
    let manifest = json!({"formatVersion":39,"tracks":tracks});
    fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    ProjectDocument::open(root).unwrap()
}

fn note(pitch: u8, velocity: u8, start: u32, end: u32) -> Value {
    json!({
        "pitch":pitch,
        "velocity":f64::from(velocity)/127.0,
        "start":f64::from(start)/FPB,
        "length":f64::from(end-start)/FPB,
    })
}

fn instrument(kind: i32, state: &str, notes: Value) -> Value {
    json!({
        "type":1,
        "instrument":{"kind":kind,"state":format!("plugin-states/{state}")},
        "midiClips":[{"startBeat":0,"lengthBeats":0.25,"notes":notes}],
    })
}

fn tap(doc: &ProjectDocument, track: usize, frames: usize, block: usize) -> Vec<[f32; 2]> {
    let mut renderer = Renderer::prepare(doc, RATE).unwrap();
    let mut signal = vec![[0.0; 2]; frames];
    let mut main = vec![[0.0; 2]; frames];
    HEAP_OPS.set(Some(0));
    for (main, signal) in main.chunks_mut(block).zip(signal.chunks_mut(block)) {
        renderer.process_track_tap(main, track, signal).unwrap();
    }
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    signal
}

fn compare(samples: &[[f32; 2]], native: &[u8]) {
    assert_eq!(samples.len() * 8, native.len());
    let max_delta = samples
        .iter()
        .flatten()
        .zip(native.chunks_exact(4))
        .map(|(&sample, bytes)| {
            assert!(sample.is_finite());
            (sample - f32::from_le_bytes(bytes.try_into().unwrap())).abs()
        })
        .fold(0.0_f32, f32::max);
    assert!(max_delta <= 2e-6, "maximum PCM error {max_delta:e}");
}

#[test]
fn saved_mosaic_graph_reports_only_missing_pcm_and_shares_with_a_nested_drum() {
    use ndms_instruments::{MosaicAddress, MosaicLoader, with_mosaic_program};
    use std::sync::{Arc, Mutex};

    let folder = tempfile::tempdir().unwrap();
    let sample = |name: &str, amplitude| {
        ndms_media::Audio {
            sample_rate: RATE,
            frames: vec![[amplitude; 2]; 1024],
        }
        .write_wav(&folder.path().join(name))
        .unwrap();
    };
    sample("a.wav", 0.25);
    sample("b.wav", -0.25);
    let direct = with_mosaic_program(None, "file a.wav\nzone f=0\n").unwrap();
    let nested = with_mosaic_program(None, "file a.wav\nfile b.wav\nzone f=0\nzone f=1\n").unwrap();
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        trigger: 36,
        instrument: Child {
            kind: 17,
            payload: Payload::Bytes(nested),
            ..Default::default()
        },
        ..Default::default()
    });
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Default::default()
        },
        ..Default::default()
    });
    let doc = project(
        folder.path(),
        json!([
            instrument(17, "direct.bin", json!([note(60, 90, 0, 200)])),
            instrument(3, "nested.bin", json!([])),
        ]),
        &[
            ("direct.bin", &direct),
            ("nested.bin", &rack.encode().unwrap()),
        ],
    );
    let events = Arc::new(Mutex::new(Vec::new()));
    let output = events.clone();
    let loader = MosaicLoader::new(Arc::default(), move |address, progress| {
        output
            .lock()
            .unwrap()
            .push((address, progress.files_done, progress.files_total));
    });
    let mut renderer = Renderer::prepare_with_mosaic_loading(
        &doc,
        RATE,
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        Vec::new(),
        &Default::default(),
        ndms_engine::StreamingPolicy::Memory,
        Some(&loader),
    )
    .unwrap();
    let pad = MosaicAddress::Rack {
        track: 1,
        drum: Some(0),
        chain: 0,
    };
    assert_eq!(
        *events.lock().unwrap(),
        [
            (MosaicAddress::Track(0), 0, 1),
            (MosaicAddress::Track(0), 1, 1),
            (pad, 1, 2),
            (pad, 2, 2),
        ]
    );
    let instruments = renderer.observe_instruments().unwrap().unwrap();
    let racks = renderer.observe_instrument_racks();
    let drum = racks
        .iter()
        .find(|rack| rack.address == ndms_engine::RackAddress::Drum(0))
        .unwrap();
    let a = &instruments.mosaic(0).unwrap().zone(0).unwrap().audio;
    let child = drum.readback.mosaic(0).unwrap();
    assert!(Arc::ptr_eq(a, &child.zone(0).unwrap().audio));
    assert_ne!(a.frames[0], child.zone(1).unwrap().audio.frames[0]);
    fs::remove_file(folder.path().join("a.wav")).unwrap();
    fs::remove_file(folder.path().join("b.wav")).unwrap();
    let mut main = [[0.0; 2]; 128];
    let mut signal = main;
    HEAP_OPS.set(Some(0));
    renderer
        .process_track_tap(&mut main, 0, &mut signal)
        .unwrap();
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    assert!(signal.iter().flatten().any(|v| v.abs() > 1e-4));
}

#[test]
fn instrument_and_nested_drum_racks_reach_the_engine_from_native_states() {
    let folder = tempfile::tempdir().unwrap();
    let instrument_bytes = include_bytes!("../../racks/tests/instrument/instrument-v11.bin");
    let nested_drum = include_bytes!("../../racks/tests/instrument/drum-v11.bin");
    let direct = instrument(
        3,
        "rack.bin",
        json!([note(59, 100, 17, 217), note(60, 91, 81, 217)]),
    );
    let doc = project(
        folder.path(),
        json!([direct]),
        &[("rack.bin", instrument_bytes)],
    );
    let native = include_bytes!("../../racks/tests/instrument/instrument-v11.f32le");
    compare(&tap(&doc, 0, 512, 127), native);

    let drum_notes = json!([note(36, 100, 5, 8), note(38, 91, 72, 76)]);
    let nested = instrument(3, "rack.bin", drum_notes.clone());
    let doc = project(folder.path(), json!([nested]), &[("rack.bin", nested_drum)]);
    let native = include_bytes!("../../racks/tests/instrument/drum-v11.f32le");
    compare(&tap(&doc, 0, 512, 127), native);

    let state = RackState::decode(RackKind::Instrument, nested_drum).unwrap();
    let drum_state = state.chains[0]
        .instrument
        .payload
        .rack()
        .unwrap()
        .encode()
        .unwrap();
    let direct = instrument(4, "rack.bin", drum_notes);
    let doc = project(folder.path(), json!([direct]), &[("rack.bin", &drum_state)]);
    let first = tap(&doc, 0, 512, 64);
    assert_ne!(first[42], [0.0; 2]);
    assert_eq!(first[94], [0.0; 2]);
    assert_ne!(first[109], [0.0; 2]);
    assert_eq!(first, tap(&doc, 0, 512, 127));
}

fn sampler_drum(frames: i64) -> RackState {
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        trigger: 60,
        instrument: Child {
            kind: 1,
            ..Child::default()
        },
        sampler: Some(ndms_racks::EmbeddedSample {
            root: 60,
            loop_enabled: false,
            channels: 1,
            frames,
            sample_rate: RATE.into(),
            samples: (0..frames).map(|i| (i % 53 - 26) as f32 / 64.).collect(),
        }),
        ..Chain::default()
    });
    drum
}

#[test]
fn drum_sampler_releases_a_lifted_key_when_a_lane_ends_one_shot_playback() {
    let folder = tempfile::tempdir().unwrap();
    let state = sampler_drum(4096).encode().unwrap();
    let mut track = instrument(4, "drum.bin", json!([note(60, 127, 0, 256)]));
    let make = |track: &Value| project(folder.path(), json!([track]), &[("drum.bin", &state)]);
    let plain = tap(&make(&track), 0, 8192, 128);
    assert!(plain[2048..].iter().any(|frame| frame[0].abs() > 0.01));
    for id in ["loopmode", "voicemode"] {
        track["automation"] = json!([{
            "target":3, "chain":0, "slot":-1, "deviceIndex":-1, "pluginParamId":id,
            "points":[{"beat":0,"value":0.0}, {"beat":512./FPB,"value":0.0},
                      {"beat":512./FPB,"value":0.5}]
        }]);
        let doc = make(&track);
        let pcm = tap(&doc, 0, 8192, 128);
        assert_eq!(pcm[..512], plain[..512]);
        assert!(pcm[512..640].iter().any(|frame| frame[0].abs() > 0.01));
        assert!(pcm[1024..].iter().all(|frame| *frame == [0.; 2]), "{id}");
        assert_eq!(pcm, tap(&doc, 0, 8192, 73));
    }
}

#[test]
fn drum_exports_cover_unsliced_one_shots_at_the_played_pitch() {
    let folder = tempfile::tempdir().unwrap();
    for (explicit, tune, transpose, frames) in [
        (false, 0, None, 16384),
        (true, -12, None, 32768),
        (false, 0, Some(0.0), 65536),
    ] {
        let mut drum = sampler_drum(16384);
        let mut track = instrument(4, "drum.bin", json!([note(60, 127, 0, 256)]));
        if explicit {
            let program = ndms_instruments::SamplerProgram::default().rack_pad(0..16384);
            let state =
                ndms_instruments::sampler_program_state(&json!({}), None, &program).unwrap();
            drum.chains[0].instrument.payload = Payload::Bytes(
                ndms_instruments::sampler_control_state(&json!({}), &state, 17, 0.5).unwrap(),
            );
        }
        drum.chains[0].tune = tune;
        if let Some(value) = transpose {
            track["automation"] = json!([{
                "target":3, "chain":0, "slot":-1, "deviceIndex":-1, "pluginParamId":"transpose",
                "points":[{"beat":0,"value":value}]
            }]);
        }
        let doc = project(
            folder.path(),
            json!([track]),
            &[("drum.bin", &drum.encode().unwrap())],
        );
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        let end = renderer.duration_frames() as usize;
        assert!(
            (frames..=frames * 2).contains(&end),
            "{end} for {frames} frames"
        );
        let audio = renderer.render(end, 97).unwrap();
        assert!(
            audio.frames[frames - 32..frames]
                .iter()
                .any(|x| x[0].abs() > 0.01)
        );
        assert_eq!(audio.frames.last(), Some(&[0.; 2]));
    }
}

#[test]
fn synced_drum_pad_uses_the_song_tempo_until_a_gate_owns_the_release() {
    let folder = tempfile::tempdir().unwrap();
    let mut drum = sampler_drum(16384);
    let track = instrument(4, "drum.bin", json!([note(60, 127, 0, 256)]));
    let mut program = ndms_instruments::SamplerProgram::default();
    program.playback = ndms_instruments::SamplerPlayback::Sync;
    program.source_bpm = 120.;
    for gated in [false, true] {
        if gated {
            program.policy = ndms_instruments::SamplerSlicePolicy::Gate;
        }
        drum.chains[0].instrument.payload = Payload::Bytes(
            ndms_instruments::sampler_program_state(&json!({}), None, &program).unwrap(),
        );
        let doc = project(
            folder.path(),
            json!([track]),
            &[("drum.bin", &drum.encode().unwrap())],
        );
        let mut manifest = doc.manifest().clone();
        manifest["transport"]["bpm"] = json!(60);
        let doc = doc.with_manifest(manifest).unwrap();
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        let end = renderer.duration_frames() as usize;
        let pcm = renderer.render(end, 128).unwrap().frames;
        assert!(pcm[..256].iter().any(|frame| frame[0].abs() > 0.001));
        if gated {
            assert!(end < 16384);
            assert!(pcm[1024..].iter().all(|frame| *frame == [0.; 2]));
        } else {
            assert!(end >= 32768);
            assert!(pcm[30000..].iter().any(|frame| frame[0].abs() > 0.001));
        }
        assert_eq!(pcm.last(), Some(&[0.; 2]));
    }
}

#[test]
fn midi_rack_transposition_reaches_synth_in_its_effect_chain_position() {
    let folder = tempfile::tempdir().unwrap();
    let synth = include_bytes!("../../instruments/tests/reference/synth.bin");
    let mut state = RackState::empty(RackKind::Midi);
    state.thru = false;
    state.chains.push(Chain {
        transpose: 12,
        ..Chain::default()
    });
    let bytes = state.encode().unwrap();
    let velocity = json!({"kind":4,"params":[1,90.0/126.0,0,0,2,1,0,0,0]});
    let mut track = instrument(0, "synth.bin", json!([note(57, 127, 17, 273)]));
    track["midiEffects"] = json!([
        velocity.clone(),
        {"kind":6,"state":"plugin-states/midi.bin"},
        {"kind":4,"bypassed":true},
    ]);
    let doc = project(
        folder.path(),
        json!([track]),
        &[("synth.bin", synth), ("midi.bin", &bytes)],
    );
    let expected = include_bytes!("../../instruments/tests/reference/synth.f32le");
    compare(&tap(&doc, 0, 1024, 128), expected);
}

#[test]
fn audio_rack_uses_saved_chain_gain_and_rejects_unwired_nested_routes() {
    let folder = tempfile::tempdir().unwrap();
    let sample_path = folder.path().join("samples");
    fs::create_dir_all(&sample_path).unwrap();
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/impulse.wav"),
        sample_path.join("impulse.wav"),
    )
    .unwrap();
    let mut state = RackState::empty(RackKind::Audio);
    state.chains.push(Chain {
        gain: 0.5,
        effects: vec![Child {
            kind: 4,
            ..Child::default()
        }],
        ..Chain::default()
    });
    let bytes = state.encode().unwrap();
    let mut track = json!({
        "devices":[{"builtinKind":5,"state":"plugin-states/audio.bin"}],
        "audioClips":[{"sample":"samples/impulse.wav"}],
    });
    let doc = project(
        folder.path(),
        json!([track.clone()]),
        &[("audio.bin", &bytes)],
    );
    let signal = tap(&doc, 0, 1024, 128);
    assert!((signal[257][0] - 0.25).abs() < 1e-6);
    assert!((signal[513][1] + 0.125).abs() < 1e-6);

    track["nestedSidechains"] = json!([{"host":0,"chain":0,"slot":0,"source":1}]);
    let doc = project(
        folder.path(),
        json!([track, {"type":0}]),
        &[("audio.bin", &bytes)],
    );
    assert!(matches!(
        Renderer::prepare(&doc, RATE),
        Err(RenderError::Unsupported { feature, .. }) if feature == "rack child audio sidechain"
    ));
}

#[test]
fn intrinsic_instrument_rack_delay_compensates_parallel_and_routed_sources() {
    let folder = tempfile::tempdir().unwrap();
    let synth = include_bytes!("../../instruments/tests/reference/synth.bin");
    let mut state = RackState::empty(RackKind::Instrument);
    state.chains.push(Chain {
        instrument: Child {
            kind: 0,
            payload: Payload::Bytes(synth.to_vec()),
            ..Child::default()
        },
        effects: vec![Child {
            kind: 4,
            params: vec![
                0.0, 0.0, 100.0, 0.0, 120.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -14.0, 0.0,
                1.0, -1.0, 0.0,
            ],
            ..Child::default()
        }],
        ..Chain::default()
    });
    let state = state.encode().unwrap();
    let notes = json!([note(69, 91, 17, 273)]);
    let mut routed = instrument(3, "rack.bin", notes.clone());
    let mut direct = instrument(0, "synth.bin", notes);
    routed["pan"] = json!(-1);
    direct["pan"] = json!(1);
    let assets = [
        ("rack.bin", state.as_slice()),
        ("synth.bin", synth.as_slice()),
    ];
    let doc = project(
        folder.path(),
        json!([routed.clone(), direct.clone()]),
        &assets,
    );
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    assert_eq!(renderer.main_latency(), 16);
    let audio = renderer.render(512, 127).unwrap();
    assert_eq!(
        audio.frames.iter().position(|frame| *frame != [0.0; 2]),
        Some(33)
    );
    for frame in audio.frames {
        assert!((frame[0] - frame[1]).abs() <= 2e-6);
    }

    routed["mainOutput"] = json!(2);
    direct["mainOutput"] = json!(2);
    let doc = project(folder.path(), json!([routed, direct, {"type":3}]), &assets);
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    assert_eq!(renderer.main_latency(), 16);
    let audio = renderer.render(512, 127).unwrap();
    assert_eq!(
        audio.frames.iter().position(|frame| *frame != [0.0; 2]),
        Some(33)
    );
}

#[test]
fn offline_chamber_ramp_matches_the_direct_insert_even_when_rendering_pauses() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    ndms_media::Audio {
        sample_rate: RATE,
        frames: (0..12_288)
            .map(|i| [0.2 * ((i % 17) as f32 / 17.0 - 0.5); 2])
            .collect(),
    }
    .write_wav(&root.join("input.wav"))
    .unwrap();
    let mut params: Vec<_> = ndms_effects::builtin_parameters(20)
        .unwrap()
        .iter()
        .map(|p| p.default)
        .collect();
    for (index, value) in [(0, 0.0), (1, 1.0), (3, 0.0), (6, 1.0), (11, 0.0)] {
        params[index] = value;
    }
    let mut response = vec![[0.0; 4]; 8192];
    response[0][0] = 1.0;
    response[3500][0] = 0.5;
    let ir = ndms_effects::encode_chamber_ir("test", &response, RATE, 1).unwrap();
    let mut track = json!({
        "audioClips":[{"sample":"input.wav"}],
        "devices":[{"builtinKind":20, "params":params, "state":"plugin-states/ir.bin"}]
    });
    let render = |doc: ProjectDocument, pause: bool| {
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        let mut pcm = vec![[0.0; 2]; 12_288];
        for (index, block) in pcm.chunks_mut(512).enumerate() {
            if pause && index % 4 == 1 {
                std::thread::sleep(std::time::Duration::from_millis(45));
            }
            renderer.process_offline(block).unwrap();
        }
        pcm
    };
    let fixed = render(project(root, json!([track]), &[("ir.bin", &ir)]), false);
    track["automation"] = json!([{
        "target":2,"deviceIndex":0,"paramIndex":8,
        "points":[{"beat":0,"value":1},{"beat":0.5,"value":0.25}]
    }]);
    let direct = render(project(root, json!([track]), &[("ir.bin", &ir)]), false);
    assert!(
        direct[..6000] != fixed[..6000],
        "the ramp had no audible effect"
    );
    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains.push(Chain {
        effects: vec![Child {
            kind: 20,
            params,
            payload: Payload::Bytes(ir),
            ..Child::default()
        }],
        ..Chain::default()
    });
    track["devices"] = json!([{"builtinKind":5,"state":"plugin-states/rack.bin"}]);
    track["automation"][0]["chain"] = json!(0);
    track["automation"][0]["slot"] = json!(0);
    let doc = project(
        root,
        json!([track]),
        &[("rack.bin", &rack.encode().unwrap())],
    );
    for pause in [false, true] {
        let actual = render(doc.clone(), pause);
        assert_eq!(actual.iter().zip(&direct).position(|(a, b)| a != b), None);
    }
}

#[test]
fn chamber_macro_reaches_rack_inserts_before_serial_and_parallel_rendering() {
    let folder = tempfile::tempdir().unwrap();
    let mut rack = RackState::empty(RackKind::Instrument);
    let voice = Child {
        kind: 6,
        ..Child::default()
    };
    rack.chains.push(Chain {
        instrument: voice.clone(),
        effects: vec![Child {
            kind: 20,
            ..Child::default()
        }],
        ..Chain::default()
    });
    rack.chains.push(Chain {
        instrument: voice,
        ..Chain::default()
    });
    rack.mappings.push(ndms_racks::MacroMapping {
        macro_index: 0,
        chain: 0,
        device: 0,
        parameter: 6,
        min: 0.0,
        max: 1.0,
        curve: 0,
    });
    let mut track = instrument(3, "rack.bin", json!([note(60, 90, 1, 640)]));
    track["automation"] = json!([{
        "target":3, "deviceIndex":-1, "pluginParamId":"macro1",
        "points":[{"beat":0,"value":0.375}]
    }]);
    let doc = project(
        folder.path(),
        json!([track]),
        &[("rack.bin", &rack.encode().unwrap())],
    );
    let render = |count| {
        let mut workers = ndms_engine::RenderWorkers::new(count).unwrap();
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        let readback = renderer.observe_instrument_racks().remove(0).readback;
        let mut pcm = [[0.0; 2]; 1024];
        workers
            .process_offline_observed(&mut renderer, &mut pcm, None, |_, _, _| {}, |_| {})
            .unwrap();
        let mut scope = [0.0; 22];
        assert_eq!(readback.effect(0, 0).unwrap().read_scope(&mut scope), 22);
        assert_eq!((scope[8], scope[12]), (0.0, 0.8));
        assert!(pcm.iter().flatten().any(|&x| x != 0.0));
        pcm
    };
    assert_eq!(render(0), render(2));
}

#[test]
fn cv_drives_audio_rack_children_and_observes_their_live_parameter() {
    let folder = tempfile::tempdir().unwrap();
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/impulse.wav");
    fs::copy(sample, folder.path().join("impulse.wav")).unwrap();
    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains.push(Chain {
        effects: vec![Child {
            kind: 4,
            ..Child::default()
        }],
        ..Chain::default()
    });
    let bytes = rack.encode().unwrap();
    let mut track = json!({
        "devices":[{"builtinKind":5,"state":"plugin-states/audio.bin"},{"builtinKind":4}],
        "audioClips":[{"sample":"impulse.wav"}],
        "modulators":[{"id":0,"kind":4,"depth":1}],
        "cvLinks":[{"source":0,"device":0,"targetChain":0,"targetSlot":0,"param":7}]
    });
    let doc = project(
        folder.path(),
        json!([track.clone()]),
        &[("audio.bin", &bytes)],
    );
    assert_eq!(tap(&doc, 0, 1024, 128)[257][0], -0.5);

    track["automation"] = json!([{
        "target":2, "deviceIndex":0, "chain":0, "slot":0, "paramIndex":7,
        "points":[{"beat":0.0, "value":0.0}]
    }]);
    let doc = project(
        folder.path(),
        json!([track.clone()]),
        &[("audio.bin", &bytes)],
    );
    assert_eq!(tap(&doc, 0, 1024, 73)[257][0], -0.5);

    track["cvLinks"].as_array_mut().unwrap().push(json!({
        "sourceKind":1,"sourceDevice":0,"sourceChain":0,"sourceSlot":0,"sourceParam":7,
        "device":1,"param":7,
    }));
    let doc = project(folder.path(), json!([track]), &[("audio.bin", &bytes)]);
    assert_eq!(tap(&doc, 0, 1024, 73)[257][0], 0.5);
}

#[test]
fn cv_controls_instrument_rack_macros_and_nested_drum_children() {
    use ndms_racks::MacroMapping;

    let folder = tempfile::tempdir().unwrap();
    let voice = || Child {
        kind: 0,
        payload: Payload::Bytes(
            include_bytes!("../../instruments/tests/reference/synth.bin").to_vec(),
        ),
        ..Child::default()
    };
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.macro_values[0] = 1.0;
    rack.mappings.push(MacroMapping {
        macro_index: 0,
        chain: 0,
        device: -2,
        parameter: 0,
        min: 0.0,
        max: 1.0,
        curve: 0,
    });
    rack.chains.push(Chain {
        instrument: voice(),
        ..Chain::default()
    });
    let bytes = rack.encode().unwrap();
    let mut track = instrument(3, "rack.bin", json!([note(69, 91, 17, 273)]));
    let doc = project(
        folder.path(),
        json!([track.clone()]),
        &[("rack.bin", &bytes)],
    );
    let dry = tap(&doc, 0, 512, 128);
    track["modulators"] = json!([{"id":0,"kind":4,"depth":0.5}]);
    track["cvLinks"] = json!([{"source":0,"targetKind":1,"device":-1,"param":0}]);
    let doc = project(folder.path(), json!([track]), &[("rack.bin", &bytes)]);
    let wet = tap(&doc, 0, 512, 113);
    assert_eq!(
        wet,
        dry.iter()
            .map(|frame| frame.map(|sample| sample * 0.5))
            .collect::<Vec<_>>()
    );

    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains.push(Chain {
        trigger: 36,
        instrument: voice(),
        effects: vec![Child {
            kind: 4,
            ..Child::default()
        }],
        ..Chain::default()
    });
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(drum)),
            ..Child::default()
        },
        ..Chain::default()
    });
    let bytes = rack.encode().unwrap();
    let mut track = instrument(3, "rack.bin", json!([note(36, 91, 17, 273)]));
    let doc = project(
        folder.path(),
        json!([track.clone()]),
        &[("rack.bin", &bytes)],
    );
    let dry = tap(&doc, 0, 512, 128);
    assert_ne!(dry[40][0], 0.0);
    track["modulators"] = json!([{"id":0,"kind":4,"depth":1.0}]);
    track["cvLinks"] =
        json!([{"source":0,"device":-100000,"targetChain":0,"targetSlot":0,"param":7}]);
    let doc = project(folder.path(), json!([track]), &[("rack.bin", &bytes)]);
    let wet = tap(&doc, 0, 512, 127);
    assert_eq!(wet, dry.iter().map(|[l, r]| [-l, *r]).collect::<Vec<_>>());
}

#[test]
fn arpeggiator_cc_drives_only_the_addressed_instrument_or_drum_rack_insert() {
    use ndms_midi_effects::MidiEffectKind;

    let folder = tempfile::tempdir().unwrap();
    let voice = || Child {
        kind: 0,
        payload: Payload::Bytes(
            include_bytes!("../../instruments/tests/reference/synth.bin").to_vec(),
        ),
        ..Child::default()
    };
    let branch = |pitch| Chain {
        trigger: pitch,
        key: [pitch, pitch],
        instrument: voice(),
        effects: vec![Child {
            kind: 4,
            ..Child::default()
        }],
        ..Chain::default()
    };
    let arp = MidiEffectKind::Arpeggiator;
    let mut params: Vec<_> = (0..arp.param_count())
        .map(|index| arp.param(index).unwrap().default)
        .collect();
    params[109] = 127.0;

    for (nested_source, drum) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut state = RackState::empty(RackKind::Instrument);
        state.chains.push(Chain {
            gain: 0.0,
            instrument: voice(),
            midi: if nested_source {
                vec![Child {
                    kind: 0,
                    params: params.clone(),
                    ..Child::default()
                }]
            } else {
                Vec::new()
            },
            ..Chain::default()
        });
        let (host, chain) = if drum {
            let mut drum = RackState::empty(RackKind::Drum);
            drum.chains = vec![branch(61), branch(62)];
            state.chains.push(Chain {
                instrument: Child {
                    kind: 4,
                    payload: Payload::Rack(Box::new(drum)),
                    ..Child::default()
                },
                ..Chain::default()
            });
            (-100001, 0)
        } else {
            state.chains.extend([branch(61), branch(62)]);
            (-1, 1)
        };
        let bytes = state.encode().unwrap();
        for pitch in [61, 62] {
            let mut track = instrument(3, "rack.bin", json!([note(pitch, 91, 0, 512)]));
            if nested_source {
                track["nestedCcRoutes"] = json!([{
                    "host":-1, "chain":0, "index":0, "destDevice":host,
                    "destChain":chain, "destSlot":0, "param":7, "depth":0.75
                }]);
            } else {
                track["midiEffects"] = json!([{
                    "kind":0,"params":params,"ccDestDevice":host,"ccDestChain":chain,
                    "ccDestSlot":0,"ccDestParam":7,"ccDepth":0.75
                }]);
            }
            let wet = project(
                folder.path(),
                json!([track.clone()]),
                &[("rack.bin", &bytes)],
            );
            let wet = tap(&wet, 0, 512, 128);
            if nested_source {
                track["nestedCcRoutes"][0]["depth"] = json!(0.25);
            } else {
                track["midiEffects"][0]["ccDepth"] = json!(0.25);
                track["midiEffects"][0]["ccDestSlot"] = json!(null);
            }
            let dry = project(folder.path(), json!([track]), &[("rack.bin", &bytes)]);
            let dry = tap(&dry, 0, 512, 128);
            assert!(dry[..128].iter().any(|frame| frame[0].abs() > 1e-4));
            assert!(dry[128..].iter().any(|frame| frame[0].abs() > 1e-4));
            for (frame, ([l, r], wet)) in dry.into_iter().zip(wet).enumerate() {
                let invert = pitch == 61 && (!nested_source || frame >= 128);
                assert_eq!(
                    [if invert { -l } else { l }, r],
                    wet,
                    "nested source {nested_source}, Drum Rack {drum}, pitch {pitch}, frame {frame}",
                );
            }
        }
    }
}

#[test]
fn instrument_rack_cc_paths_without_a_target_leave_the_song_playing() {
    let folder = tempfile::tempdir().unwrap();
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument: Child {
            kind: 0,
            ..Child::default()
        },
        midi: vec![Child {
            kind: 0,
            ..Child::default()
        }],
        effects: vec![Child {
            kind: 4,
            ..Child::default()
        }],
        ..Chain::default()
    });
    let bytes = rack.encode().unwrap();
    let mut track = instrument(3, "rack.bin", json!([note(57, 91, 17, 273)]));
    track["nestedCcRoutes"] = json!([{
        "host":-1, "chain":0, "index":0, "destDevice":-1, "destChain":0,
        "destSlot":0, "param":7, "depth":1
    }]);
    let doc = project(folder.path(), json!([track]), &[("rack.bin", &bytes)]);
    let render = |doc: &ProjectDocument| {
        let mut renderer = Renderer::prepare(doc, RATE).unwrap();
        let notices = renderer.skipped_controls().len();
        (renderer.render(2048, 128).unwrap().frames, notices)
    };
    assert_eq!(render(&doc).1, 0);
    let mut unlinked = doc.manifest().clone();
    unlinked["tracks"][0]["nestedCcRoutes"] = json!([]);
    let unlinked = render(&doc.with_manifest(unlinked).unwrap()).0;
    assert!(unlinked.iter().any(|frame| frame[0].abs() > 0.001));

    // Nota finds no device for these routes and plays on (RenderLiveMidi.cpp:239).
    for (field, value) in [
        ("destDevice", json!(-100000)),
        ("destDevice", json!(-1000)),
        ("destChain", json!(8)),
        ("destChain", json!(null)),
        ("destSlot", json!(8)),
        ("destSlot", json!(-1)),
        ("index", json!(4)),
        ("param", json!(999)),
    ] {
        let mut manifest = doc.manifest().clone();
        manifest["tracks"][0]["nestedCcRoutes"][0][field] = value;
        let malformed = doc.with_manifest(manifest).unwrap();
        assert_eq!(render(&malformed), (unlinked.clone(), 1), "{field}");
    }
}

#[test]
fn cv_reaches_midi_effects_and_midi_rack_macros_before_synthesis() {
    use ndms_racks::MacroMapping;

    let folder = tempfile::tempdir().unwrap();
    let state = include_bytes!("../../instruments/tests/reference/synth.bin");
    let baseline = include_bytes!("../../instruments/tests/reference/synth.f32le");
    let mut track = instrument(0, "synth.bin", json!([note(57, 91, 17, 273)]));
    track["midiEffects"] = json!([{"kind":2,"params":[0,9,0]}]);
    track["modulators"] = json!([{"id":0,"kind":4,"depth":0.25}]);
    track["cvLinks"] = json!([{"source":0,"targetKind":2,"device":0,"param":2}]);
    let doc = project(
        folder.path(),
        json!([track.clone()]),
        &[("synth.bin", state)],
    );
    compare(&tap(&doc, 0, 1024, 128), baseline);

    let mut rack = RackState::empty(RackKind::Midi);
    rack.thru = false;
    rack.chains.push(Chain {
        midi: vec![Child {
            kind: 2,
            params: vec![0.0, 9.0, 0.0],
            ..Child::default()
        }],
        ..Chain::default()
    });
    rack.mappings.push(MacroMapping {
        macro_index: 0,
        chain: 0,
        device: -1000,
        parameter: 2,
        min: 0.0,
        max: 24.0,
        curve: 0,
    });
    let rack = rack.encode().unwrap();
    track["midiEffects"] =
        json!([{"kind":4,"bypassed":true},{"kind":6,"state":"plugin-states/midi.bin"}]);
    track["modulators"][0]["depth"] = json!(0.5);
    track["cvLinks"][0]["device"] = json!(1);
    track["cvLinks"][0]["param"] = json!(0);
    let doc = project(
        folder.path(),
        json!([track]),
        &[("synth.bin", state), ("midi.bin", &rack)],
    );
    compare(&tap(&doc, 0, 1024, 73), baseline);
}

#[test]
fn nested_midi_cv_transposes_only_the_addressed_scale_before_synthesis() {
    for (kind, host) in [(RackKind::Instrument, -1), (RackKind::Midi, -1001)] {
        let folder = tempfile::tempdir().unwrap();
        let mut rack = RackState::empty(kind);
        rack.thru = false;
        rack.chains.push(Chain {
            instrument: if kind == RackKind::Instrument {
                Child {
                    kind: 0,
                    ..Child::default()
                }
            } else {
                Child::default()
            },
            midi: vec![
                Child {
                    kind: 4,
                    ..Child::default()
                },
                Child {
                    kind: 2,
                    params: vec![0.0, 9.0, 0.0],
                    ..Child::default()
                },
            ],
            ..Chain::default()
        });
        let bytes = rack.encode().unwrap();
        let mut track = instrument(3, "rack.bin", json!([note(57, 91, 17, 273)]));
        if kind == RackKind::Midi {
            track["instrument"] = json!({"kind":0});
            track["midiEffects"] = json!([{"kind":4},{"kind":6,"state":"plugin-states/rack.bin"}]);
        }
        let doc = project(folder.path(), json!([track]), &[("rack.bin", &bytes)]);
        let dry = tap(&doc, 0, 512, 128);
        let mut expected = doc.manifest().clone();
        expected["tracks"][0]["midiClips"][0]["notes"][0]["pitch"] = json!(69);
        let raised = tap(&doc.with_manifest(expected).unwrap(), 0, 512, 128);
        assert_ne!(dry, raised);

        let mut linked = doc.manifest().clone();
        linked["tracks"][0]["modulators"] = json!([{"id":0,"kind":4,"depth":0.25}]);
        linked["tracks"][0]["cvLinks"] = json!([{
            "source":0,"targetKind":2,"device":host,"targetChain":0,"targetSlot":-1001,"param":2
        }]);
        linked["tracks"][0]["automation"] = json!([{
            "target":4, "deviceIndex":host, "chain":0, "slot":-1001, "paramIndex":2,
            "points":[{"beat":0.0,"value":-12.0}]
        }]);
        let wet = doc.with_manifest(linked.clone()).unwrap();
        for block in [37, 128] {
            assert_eq!(tap(&wet, 0, 512, block), raised);
        }
        // RenderRoutingPlan.cpp 112-207 leaves only the cable without an end silent, so
        // the lane underneath it plays.
        let mut unlinked = linked.clone();
        unlinked["tracks"][0]["cvLinks"] = json!([]);
        let lane = tap(&doc.with_manifest(unlinked).unwrap(), 0, 512, 128);
        assert_ne!(lane, raised);
        for (field, value) in [
            ("targetSlot", -1),
            ("targetSlot", -1002),
            ("targetChain", 1),
            ("param", 99),
        ] {
            let mut invalid = linked.clone();
            invalid["tracks"][0]["cvLinks"][0][field] = json!(value);
            assert_eq!(tap(&doc.with_manifest(invalid).unwrap(), 0, 512, 128), lane);
        }
    }
}

#[test]
fn cv_reaches_volt_cutoff_in_an_instrument_chain_and_a_nested_pad() {
    for nested in [false, true] {
        let folder = tempfile::tempdir().unwrap();
        let mut rack = RackState::empty(RackKind::Instrument);
        let mut child = Child {
            kind: 6,
            ..Child::default()
        };
        if nested {
            let mut drum = RackState::empty(RackKind::Drum);
            drum.chains.push(Chain {
                trigger: 36,
                instrument: child,
                ..Chain::default()
            });
            child = Child {
                kind: 4,
                payload: Payload::Rack(Box::new(drum)),
                ..Child::default()
            };
        }
        rack.chains.push(Chain {
            instrument: child,
            ..Chain::default()
        });
        let bytes = rack.encode().unwrap();
        let mut track = instrument(3, "rack.bin", json!([note(36, 91, 17, 900)]));
        let dry = project(
            folder.path(),
            json!([track.clone()]),
            &[("rack.bin", &bytes)],
        );
        let original = tap(&dry, 0, 1024, 128);
        assert!(original.iter().any(|sample| sample[0] != 0.0));
        let host = if nested { -100000 } else { -1 };
        track["modulators"] = json!([{"id":0,"kind":4,"depth":0.05}]);
        track["cvLinks"] = json!([{"source":0,"targetKind":1,"device":host,"targetChain":0,"targetSlot":-1,"param":16}]);
        let wet = project(folder.path(), json!([track]), &[("rack.bin", &bytes)]);
        let filtered = tap(&wet, 0, 1024, 73);
        assert!(filtered.iter().any(|sample| sample[0] != 0.0));
        assert_ne!(filtered, original);
        assert_eq!(filtered, tap(&wet, 0, 1024, 128));
    }
}

#[test]
fn operator_curves_reach_held_notes_in_song_and_rack_exports() {
    let folder = tempfile::tempdir().unwrap();
    let init = include_bytes!("../../instruments/src/operator/reference/operator0.bin");
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument: Child {
            kind: 9,
            payload: Payload::Bytes(init.to_vec()),
            ..Child::default()
        },
        ..Chain::default()
    });
    let bytes = rack.encode().unwrap();
    let states = [("op.bin", init.as_slice()), ("rack.bin", bytes.as_slice())];
    let notes = json!([note(69, 127, 0, 5800)]);
    for (kind, file) in [(9, "op.bin"), (3, "rack.bin")] {
        let mut track = instrument(kind, file, notes.clone());
        let make = |track: &Value| project(folder.path(), json!([track]), &states);
        let original = make(&track);
        let plain = tap(&original, 0, 8192, 128);
        let mut lane = json!({"target":3,"deviceIndex":-1,"pluginParamId":"filfreq",
            "points":[{"beat":0,"value":0.0},{"beat":0.2,"value":1.0}]});
        if kind == 3 {
            lane["chain"] = json!(0);
            lane["slot"] = json!(-1);
        }
        track["automation"] = json!([lane]);
        let doc = make(&track);
        let signal = tap(&doc, 0, 8192, 128);
        assert!(
            signal
                .iter()
                .zip(&plain)
                .any(|(a, b)| (a[0] - b[0]).abs() > 0.1),
            "kind {kind} ignored filfreq"
        );
        assert_eq!(signal, tap(&doc, 0, 8192, 73));
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        let mut main = vec![[0.0; 2]; 8192];
        let mut offline = main.clone();
        for (main, out) in main.chunks_mut(97).zip(offline.chunks_mut(97)) {
            renderer.process_offline_track_tap(main, 0, out).unwrap();
        }
        assert_eq!(signal, offline);
        track["automation"][0]["suppressRead"] = json!(true);
        assert_eq!(plain, tap(&make(&track), 0, 8192, 128));
    }
}

#[test]
fn rack_exports_include_the_full_pitch_shifted_mosaic_release_sample() {
    let folder = tempfile::tempdir().unwrap();
    ndms_media::Audio {
        sample_rate: RATE,
        frames: (0..16384)
            .map(|i| [(i % 63 - 31) as f32 / 128.; 2])
            .collect(),
    }
    .write_pcm16(&folder.path().join("tone.wav"))
    .unwrap();
    let state = ndms_instruments::with_mosaic_program(
        None,
        "mosaic 1\nfile tone.wav\nzone f=0 root=60 klo=60 khi=60 lm=1\nzone f=0 root=60 klo=60 khi=60 trig=1\n",
    )
    .unwrap();
    for (rack_kind, kind) in [(RackKind::Instrument, 3), (RackKind::Drum, 4)] {
        let mut rack = RackState::empty(rack_kind);
        rack.chains.push(Chain {
            trigger: 60,
            instrument: Child {
                kind: 17,
                payload: Payload::Bytes(state.clone()),
                ..Child::default()
            },
            ..Chain::default()
        });
        let bytes = rack.encode().unwrap();
        let make = |track: &Value| {
            let doc = project(folder.path(), json!([track]), &[("rack.bin", &bytes)]);
            Renderer::prepare(&doc, RATE).unwrap()
        };
        let mut track = instrument(kind, "rack.bin", json!([note(60, 127, 0, 5700)]));
        let plain_end = make(&track).duration_frames();
        track["automation"] = json!([{
            "target":3, "chain":0, "slot":-1, "deviceIndex":-1, "pluginParamId":"transpose",
            "points":[{"beat":0, "value":0.5}, {"beat":0.125, "value":0.0}]
        }]);
        let mut renderer = make(&track);
        let end = renderer.duration_frames() as usize;
        let audio = renderer.render(end, 97).unwrap();
        assert!(
            audio.frames[plain_end as usize..]
                .iter()
                .any(|x| x[0].abs() > 0.001)
        );
        assert_eq!(audio.frames.last(), Some(&[0.0; 2]));
        track["automation"][0]["suppressRead"] = json!(true);
        assert_eq!(make(&track).duration_frames(), plain_end);
    }
}

#[test]
fn automated_operator_release_is_audible_past_the_preset_tail() {
    let folder = tempfile::tempdir().unwrap();
    let init = include_bytes!("../../instruments/src/operator/reference/operator0.bin");
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains.push(Chain {
        instrument: Child {
            kind: 9,
            payload: Payload::Bytes(init.to_vec()),
            ..Child::default()
        },
        ..Chain::default()
    });
    rack.mappings.push(ndms_racks::MacroMapping {
        macro_index: 0,
        chain: 0,
        device: -1,
        parameter: 33,
        min: 1.0,
        max: 0.0,
        curve: 0,
    });
    rack.macro_values[0] = 0.65;
    let bytes = rack.encode().unwrap();
    let states = [("op.bin", init.as_slice()), ("rack.bin", bytes.as_slice())];
    for (kind, file, id) in [
        (9, "op.bin", "drel"),
        (3, "rack.bin", "drel"),
        (3, "rack.bin", "macro1"),
    ] {
        let mut track = instrument(kind, file, json!([note(69, 127, 0, 5700)]));
        let make = |track: &Value| {
            Renderer::prepare(&project(folder.path(), json!([track]), &states), RATE).unwrap()
        };
        let plain_end = make(&track).duration_frames();
        let mut lane = json!({"target":3, "deviceIndex":-1, "pluginParamId":id,
            "points":[{"beat":0,"value":if id == "macro1" {0.25} else {0.75}}]});
        if kind == 3 && id == "drel" {
            lane["chain"] = json!(0);
            lane["slot"] = json!(-1);
        }
        track["automation"] = json!([lane]);
        let mut renderer = make(&track);
        let end = renderer.duration_frames();
        assert!(
            end > plain_end + 8000,
            "kind {kind} {id}: {end} vs {plain_end}"
        );
        let audio = renderer.render(end as usize, 127).unwrap();
        assert!(
            audio.frames[plain_end as usize..]
                .iter()
                .any(|x| x[0].abs() > 0.001)
        );
        assert_eq!(audio.frames.last(), Some(&[0.0; 2]));
    }
}

#[test]
fn coalesced_operator_gesture_keeps_phase_and_note_off_across_graph_install() {
    let init = include_bytes!("../../instruments/src/operator/reference/operator0.bin");
    let song = |state: &[u8], automation: Value| {
        let (doc, reference) = ProjectDocument::new().with_plugin_state(state).unwrap();
        doc.with_manifest(json!({
            "formatVersion":39,"transport":{"bpm":120},
            "tracks":[{"type":1,"instrument":{"kind":9,"state":reference},"automation":automation,
            "midiClips":[{"startBeat":0,"lengthBeats":0.25,"notes":[note(69,127,0,5000)]}]}]
        }))
        .unwrap()
    };
    let before = song(init, json!([]));
    let mut old = Renderer::prepare(&before, RATE).unwrap();
    let mut changed = *init;
    changed[35 * 4..36 * 4].copy_from_slice(&0.15_f32.to_le_bytes());
    changed[36 * 4..37 * 4].copy_from_slice(&0.87_f32.to_le_bytes());
    let after = song(&changed, json!([]));
    let mut new = Renderer::prepare(&after, RATE).unwrap();
    let map = GraphMap::in_place(&before, &after);
    let step = |id: &str, from: f32, to: f32| {
        json!({
            "target":3,"deviceIndex":-1,"pluginParamId":id,"points":[
                {"beat":0,"value":from}, {"beat":2048.0/FPB,"value":from},
                {"beat":2048.0/FPB,"value":to}]
        })
    };
    let stepped = song(
        init,
        json!([step("filfreq", 0.85, 0.15), step("filreso", 0.1, 0.87)]),
    );
    let mut reference = Renderer::prepare(&stepped, RATE).unwrap();
    let mut expected = vec![[0.0; 2]; 8192];
    reference.process(&mut expected);
    let mut actual = vec![[0.0; 2]; 8192];
    HEAP_OPS.set(Some(0));
    old.process(&mut actual[..2048]);
    assert!(new.continue_from(&mut old, &map));
    new.process(&mut actual[2048..]);
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    assert!(expected[2048..5000].iter().any(|x| x[0].abs() > 0.001));
    assert_eq!(expected.last(), Some(&[0.0; 2]));
    for (i, (a, b)) in actual.iter().zip(&expected).enumerate() {
        assert!((a[0] - b[0]).abs() < 2e-6, "frame {i}: {a:?} vs {b:?}");
    }
}

#[test]
fn named_instrument_level_lanes_change_song_audio_without_allocations() {
    for kind in [0, 2, 5, 6, 7, 8, 9, 11, 13, 14, 15, 16] {
        let id = if matches!(kind, 0 | 5 | 11) {
            "gain"
        } else {
            "volume"
        };
        let settings = if kind == 0 {
            json!({})
        } else {
            json!({"kind":kind})
        };
        let frames = if kind == 8 { 32_768 } else { 4096 };
        let sound = |suppressed: bool| {
            let project=ProjectDocument::new().with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":1,"instrument":settings,
                "midiClips":[{"startBeat":0,"lengthBeats":2,"notes":[note(63,110,0,36000)]}],
                "automation":[{"target":3,"deviceIndex":-1,"pluginParamId":id,"suppressRead":suppressed,
                    "points":[{"beat":0,"value":0.0}]}]}]
            })).unwrap();
            tap(&project, 0, frames, 127)
        };
        let plain = sound(true);
        let muted = sound(false);
        let peak = |frames: &[[f32; 2]]| {
            frames
                .iter()
                .flatten()
                .map(|x| x.abs())
                .fold(0_f32, f32::max)
        };
        assert!(peak(&plain) > 1e-4, "kind {kind} silent before automation");
        assert!(
            peak(&muted) < peak(&plain) * 0.01,
            "kind {kind} ignored {id} ({} / {})",
            peak(&muted),
            peak(&plain)
        );
    }
}

#[test]
fn removing_a_named_lane_restores_the_saved_value_on_the_same_voice() {
    let song = |lanes: Value| {
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":9},"automation":lanes,
                "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[note(69,115,0,16000)]}]}]
            }))
            .unwrap()
    };
    let lane = json!({"target":3,"pluginParamId":"volume","deviceIndex":-1,"points":[{"beat":0,"value":0.0}]});
    let (silenced, plain) = (song(json!([lane])), song(json!([])));
    let map = GraphMap::in_place(&silenced, &plain);
    let mut muted = Renderer::prepare(&silenced, RATE).unwrap();
    let mut restored = Renderer::prepare(&plain, RATE).unwrap();
    let mut reference = Renderer::prepare(&plain, RATE).unwrap();
    let mut initial = [[0.; 2]; 1024];
    let mut a = initial;
    let mut b = a;
    reference.process(&mut b);
    reference.process(&mut b);
    assert!(b.iter().flatten().any(|x| x.abs() > 0.001));
    HEAP_OPS.set(Some(0));
    muted.process(&mut initial);
    assert!(restored.continue_from(&mut muted, &map));
    restored.process(&mut a);
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    assert!(initial.iter().flatten().all(|x| *x == 0.));
    let peak = a
        .iter()
        .flatten()
        .zip(b.iter().flatten())
        .map(|(a, b)| (a - b).abs())
        .fold(0_f32, f32::max);
    assert!(peak < 2e-6, "error after lane removal: {peak}");
}

#[test]
fn instrument_and_nested_drum_effect_previews_take_priority_over_cv_until_release() {
    use ndms_engine::{EffectId, EffectTarget, NodeId};
    use ndms_racks::HostedEffectAddress;
    let folder = tempfile::tempdir().unwrap();
    for nested in [false, true] {
        let voice = Chain {
            trigger: if nested { 36 } else { -1 },
            instrument: Child {
                kind: 0,
                ..Child::default()
            },
            effects: vec![Child {
                kind: 4,
                ..Child::default()
            }],
            ..Default::default()
        };
        let mut rack = RackState::empty(RackKind::Instrument);
        rack.chains.push(if nested {
            let mut drum = RackState::empty(RackKind::Drum);
            drum.chains.push(voice);
            Chain {
                instrument: Child {
                    kind: 4,
                    payload: Payload::Rack(Box::new(drum)),
                    ..Child::default()
                },
                ..Default::default()
            }
        } else {
            voice
        });
        let bytes = rack.encode().unwrap();
        let mut track = instrument(3, "rack.bin", json!([note(36, 91, 17, 4800)]));
        track["modulators"] = json!([{"id":0,"kind":4,"depth":1.0}]);
        track["cvLinks"] = json!([{"source":0,"device":if nested {-100000} else {-1},"targetChain":0,"targetSlot":0,"param":7}]);
        let doc = project(folder.path(), json!([track]), &[("rack.bin", &bytes)]);
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        let mut reference = Renderer::prepare(&doc, RATE).unwrap();
        let target = EffectTarget::Rack {
            host: EffectId {
                node: NodeId::Track(0),
                slot: None,
            },
            child: HostedEffectAddress {
                drum: nested.then_some(0),
                chain: 0,
                slot: 0,
            },
        };
        let index = renderer
            .effect_parameter_previews()
            .position(|(id, param, _)| id == target && param == 7)
            .unwrap();
        for preview in [None, Some(0.), None] {
            let mut actual = [[0.; 2]; 256];
            let mut expected = actual;
            reference.process(&mut expected);
            assert!(expected.iter().any(|frame| frame[0].abs() > 0.001));
            HEAP_OPS.set(Some(0));
            renderer.set_effect_parameter_preview(index, preview);
            renderer.process(&mut actual);
            assert_eq!(HEAP_OPS.replace(None), Some(0));
            if preview.is_some() {
                for frame in &mut expected {
                    frame[0] = -frame[0];
                }
            }
            assert_eq!(actual, expected, "nested {nested}, preview {preview:?}");
        }
    }
}

#[test]
fn instrument_rack_gain_ramps_end_at_the_next_midi_event() {
    const FRAMES: usize = 4096;
    const EDIT: usize = 743;
    let amp = json!({"builtinKind":6});
    let folder = tempfile::tempdir().unwrap();
    let song = |with_amp: bool, notes: &Value| {
        let mut rack = RackState::empty(RackKind::Instrument);
        rack.mappings.push(ndms_racks::MacroMapping {
            macro_index: 0,
            chain: 0,
            device: 0,
            parameter: 6,
            min: 2.0,
            max: 8.0,
            curve: 0,
        });
        let effect = Child {
            kind: 6,
            params: ndms_effects::builtin_parameters(6)
                .unwrap()
                .iter()
                .map(|parameter| parameter.default)
                .collect(),
            ..Child::default()
        };
        rack.chains.push(Chain {
            instrument: Child {
                kind: 6,
                ..Child::default()
            },
            effects: if with_amp { vec![effect] } else { vec![] },
            ..Chain::default()
        });
        let mut track = instrument(3, "rack.bin", notes.clone());
        let beat = EDIT as f64 / FPB;
        track["automation"] = json!([{"target":3, "deviceIndex":-1, "pluginParamId":"macro1",
            "points":[{"beat":0,"value":0},{"beat":beat,"value":0},{"beat":beat,"value":1}]}]);
        project(
            folder.path(),
            json!([track]),
            &[("rack.bin", &rack.encode().unwrap())],
        )
    };

    // The second note starts, or the only note ends, inside the 256-frame ramp.
    for (notes, event) in [
        (json!([note(60, 100, 0, 4000)]), None),
        (
            json!([note(60, 100, 0, 4000), note(67, 100, 833, 3000)]),
            Some(833),
        ),
        (json!([note(60, 100, 0, 791)]), Some(791)),
    ] {
        let dry = tap(&song(false, &notes), 0, FRAMES, 256);
        let doc = song(true, &notes);
        for block in [64, 256, 257, 512, FRAMES] {
            let mut cuts: Vec<_> = (0..FRAMES).step_by(block).chain([EDIT, FRAMES]).collect();
            cuts.extend(event);
            cuts.sort_unstable();
            cuts.dedup();
            let mut effect = ndms_effects::Effect::prepare(&amp, RATE, FRAMES).unwrap();
            let mut expected = dry.clone();
            for call in cuts.windows(2) {
                effect.set_parameter(6, if call[0] >= EDIT { 8.0 } else { 2.0 });
                effect.process(
                    &mut expected[call[0]..call[1]],
                    ndms_effects::ProcessContext {
                        start_frame: call[0] as u64,
                        beat: call[0] as f64 / FPB,
                        bpm: 120.0,
                        playing: true,
                        beats_per_bar: 4.0,
                        sidechain: None,
                    },
                );
            }
            let actual = tap(&doc, 0, FRAMES, block);
            let first = actual.iter().zip(&expected).position(|(a, b)| a != b);
            assert_eq!(first, None, "event {event:?}, block {block}");
        }
    }
}

#[test]
fn observing_midi_instrument_and_audio_racks_preserves_pcm_without_heap_operations() {
    use ndms_racks::EmbeddedSample;

    let root = tempfile::tempdir().unwrap();
    let mut instrument_rack = RackState::empty(RackKind::Instrument);
    instrument_rack.chains.push(Chain {
        instrument: Child {
            kind: 1,
            ..Default::default()
        },
        sampler: Some(EmbeddedSample {
            root: 60,
            loop_enabled: false,
            channels: 1,
            frames: 4096,
            sample_rate: f64::from(RATE),
            samples: vec![0.25; 4096],
        }),
        ..Default::default()
    });
    let mut midi = RackState::empty(RackKind::Midi);
    midi.chains.push(Chain::default());
    let mut audio = RackState::empty(RackKind::Audio);
    audio.chains = vec![
        Chain {
            pan: -1.,
            ..Default::default()
        },
        Chain {
            pan: 1.,
            ..Default::default()
        },
    ];
    let parallel = audio.encode().unwrap();
    audio.mode = 1;
    let mut track = instrument(3, "instrument", json!([note(60, 103, 0, 4096)]));
    track["midiEffects"] = json!([{"kind":6,"state":"plugin-states/midi"}]);
    track["devices"] = json!([
        {"builtinKind":5,"state":"plugin-states/parallel"},
        {"builtinKind":5,"state":"plugin-states/series"}
    ]);
    let doc = project(
        root.path(),
        json!([track]),
        &[
            ("instrument", &instrument_rack.encode().unwrap()),
            ("midi", &midi.encode().unwrap()),
            ("parallel", &parallel),
            ("series", &audio.encode().unwrap()),
        ],
    );
    let reference = tap(&doc, 0, 2048, 64);
    assert!(reference.iter().flatten().any(|&x| x != 0.0));
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    let observers = renderer.observe_racks();
    assert_eq!(observers.len(), 4);
    let mut signal = [[0.0; 2]; 2048];
    let mut main = [[0.0; 2]; 64];
    HEAP_OPS.set(Some(0));
    for block in signal.chunks_mut(64) {
        renderer.process_track_tap(&mut main, 0, block).unwrap();
    }
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    assert!(
        signal
            .iter()
            .flatten()
            .zip(reference.iter().flatten())
            .all(|(a, b)| a.to_bits() == b.to_bits())
    );
    for observer in observers {
        assert!(
            observer.readback.chain_level(0).unwrap() > 0.,
            "{:?}",
            observer.address
        );
    }
}

#[test]
fn level_follows_each_pad_of_a_drum_rack_before_and_after_its_inserts() {
    use ndms_engine::{EffectId, NodeId};
    use ndms_racks::EmbeddedSample;

    // Nota keeps both taps of a part apart from the track fader and from pad mute
    // (RenderSessionAndMonitor.cpp:460-469, RackInstrument.cpp:663-673).
    const HALF: f32 = -6.0206;
    let folder = tempfile::tempdir().unwrap();
    let pad = |trigger, gain, insert| Chain {
        trigger,
        gain,
        instrument: Child {
            kind: 1,
            ..Child::default()
        },
        sampler: Some(EmbeddedSample {
            root: trigger,
            loop_enabled: false,
            channels: 1,
            frames: 48_000,
            sample_rate: 48_000.0,
            samples: (0..48_000)
                .map(|n| 0.4 * (std::f32::consts::TAU * (n % 48) as f32 / 48.0).sin())
                .collect(),
        }),
        effects: vec![Child {
            kind: 4,
            params: vec![insert],
            ..Child::default()
        }],
        ..Chain::default()
    };
    let target = |part: i32, pre: bool, muted: bool| {
        let mut drum = RackState::empty(RackKind::Drum);
        drum.chains = vec![pad(36, 0.5, HALF), pad(38, 1.0, 0.0)];
        drum.chains[0].mute = muted;
        let bytes = drum.encode().unwrap();
        let mut track = instrument(
            4,
            "drum.bin",
            json!([note(36, 127, 0, 48_000), note(38, 127, 0, 48_000)]),
        );
        track["midiClips"][0]["lengthBeats"] = json!(2);
        track["volume"] = json!(0.25);
        let mut keyed = track.clone();
        keyed["devices"] = json!([{"builtinKind":18,
            "sidechainSource":1,"sidechainPart":part,"sidechainTapPre":pre}]);
        let doc = project(
            folder.path(),
            json!([keyed, track]),
            &[("drum.bin", &bytes)],
        );
        let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
        renderer.enable_effect_observation();
        renderer.render(48_000, 256).unwrap();
        let id = EffectId {
            node: NodeId::Track(0),
            slot: Some(0),
        };
        let mut scope = [0.0; 21];
        assert_eq!(
            renderer.effect_observer(id).unwrap().read_scope(&mut scope),
            21
        );
        assert_eq!(scope[18], 1.0, "Level must hear a reference");
        scope[3]
    };
    let source = target(1, true, false);
    assert!(source > -60.0, "{source}");
    for (part, pre, muted, expected) in [
        (0, true, false, 0.0),
        (0, false, false, 2.0 * HALF),
        (1, false, false, 0.0),
        (0, true, true, 0.0),
        (0, false, true, 2.0 * HALF),
    ] {
        let actual = target(part, pre, muted) - source;
        assert!(
            (actual - expected).abs() < 0.01,
            "pad {part}, pre {pre}, muted {muted}: {actual} LU, not {expected}"
        );
    }
}

#[test]
fn observed_rack_children_take_actions_in_the_callback_without_heap_traffic() {
    let root = tempfile::tempdir().unwrap();
    // Every effect that a chain can hold. Kind 5 is the rack and 28 needs a script.
    let kinds: Vec<i32> = (0..31).filter(|kind| ![5, 28].contains(kind)).collect();
    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains = kinds
        .iter()
        .map(|&kind| Chain {
            effects: vec![Child {
                kind,
                ..Default::default()
            }],
            ..Default::default()
        })
        .collect();
    let mut track = instrument(0, "synth", json!([note(60, 103, 0, 4096)]));
    track["instrument"] = json!({"kind":0});
    track["devices"] = json!([{"builtinKind":5,"state":"plugin-states/rack"}]);
    let doc = project(
        root.path(),
        json!([track]),
        &[("rack", &rack.encode().unwrap())],
    );
    let mut renderer = Renderer::prepare(&doc, RATE).unwrap();
    let rack = renderer.observe_racks().pop().unwrap().readback;
    let mut frames = [[0.0; 2]; 256];
    renderer.process(&mut frames);

    let mut sent = Vec::new();
    for (chain, &kind) in kinds.iter().enumerate() {
        assert!(
            rack.effect(chain, 0).is_some(),
            "kind {kind} has no readback"
        );
        if let Some(actions) = rack.effect_actions(chain, 0) {
            sent.push(kind);
            for id in 0..8 {
                actions.enqueue(id, 0, 0.0);
            }
        }
    }
    assert_eq!(
        sent,
        [
            0, 2, 3, 4, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 18, 19, 22, 23, 24, 25
        ]
    );
    HEAP_OPS.set(Some(0));
    for _ in 0..64 {
        renderer.process(&mut frames);
    }
    assert_eq!(HEAP_OPS.replace(None), Some(0));
    assert!(frames.iter().flatten().all(|sample| sample.is_finite()));
}
