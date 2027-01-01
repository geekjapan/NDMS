// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
#[cfg(target_os = "macos")]
use std::path::Path;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
use ndms_custom::{Approval, Program, ProgramDigest};
use ndms_engine::custom::CustomPrograms;
#[cfg(target_os = "macos")]
use ndms_engine::custom::CustomTelemetry;
use ndms_engine::{
    HostedNode, HostedOfflineRenderer, PreparedHostedInsert, PreparedOfflineHostedInsert,
    RenderError, Renderer,
};
#[cfg(target_os = "macos")]
use ndms_plugins::start_playback_for_callback;
use ndms_plugins::{
    BLOCK_FRAMES, PlaybackConfig, PluginCommand, PluginControl, PluginEvent, PluginHost, PluginId,
    PluginState,
};
use ndms_project::ProjectDocument;
use serde_json::json;

const RATE: u32 = 48_000;
const TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(target_os = "macos")]
const ID: PluginId = PluginId::AppleLowPass;
#[cfg(target_os = "macos")]
const FRAMES: usize = 4096;

fn worker() -> PathBuf {
    std::env::var_os("NDMS_TEST_HOSTED_WORKER")
        .expect("set NDMS_TEST_HOSTED_WORKER to the self-built plug-in host binary")
        .into()
}

#[cfg(target_os = "macos")]
fn document() -> (ProjectDocument, ProjectDocument) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/reference/source.nota");
    let plain = ProjectDocument::open(&root).unwrap();
    let mut manifest = plain.manifest().clone();
    manifest["tracks"][0]["devices"] = json!([{ "builtinKind": -1, "pluginId": ID.to_string() }]);
    let hosted = plain.with_manifest(manifest).unwrap();
    (plain, hosted)
}

#[cfg(target_os = "macos")]
fn native(worker: &Path) -> PluginHost {
    PluginHost::open(worker, ID, RATE, TIMEOUT).unwrap()
}

#[cfg(target_os = "macos")]
fn state(worker: &Path) -> PluginState {
    let mut host = native(worker);
    host.set_parameter(0, 350.0).unwrap();
    let state = host.save_state().unwrap();
    host.close().unwrap();
    state
}

fn event(control: &mut PluginControl) -> PluginEvent {
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        if let Some(event) = control.poll_event() {
            return event;
        }
        thread::sleep(Duration::from_millis(1));
    }
    panic!("timed out waiting for the approved plugin host");
}

#[cfg(target_os = "macos")]
fn offline(worker: &Path, project: &ProjectDocument, state: &PluginState) -> HostedOfflineRenderer {
    let insert = offline_insert(worker, 0, state);
    HostedOfflineRenderer::prepare(project, RATE, vec![insert]).unwrap()
}

#[cfg(target_os = "macos")]
fn offline_insert(worker: &Path, slot: usize, state: &PluginState) -> PreparedOfflineHostedInsert {
    let mut host = native(worker);
    host.restore_state(state).unwrap();
    PreparedOfflineHostedInsert::new(HostedNode::Track(0), slot, host).unwrap()
}

#[cfg(target_os = "macos")]
fn realtime(
    worker: &Path,
    project: &ProjectDocument,
    state: PluginState,
    callback_frames: usize,
) -> (Renderer, Arc<Mutex<PluginControl>>, usize) {
    let (insert, control, delay) = realtime_insert(worker, 0, state, callback_frames);
    let renderer = Renderer::prepare_with_hosted_inserts(project, RATE, vec![insert]).unwrap();
    (renderer, control, delay)
}

#[cfg(target_os = "macos")]
fn realtime_insert(
    worker: &Path,
    slot: usize,
    state: PluginState,
    callback_frames: usize,
) -> (PreparedHostedInsert, Arc<Mutex<PluginControl>>, usize) {
    let (mut control, effect) = start_playback_for_callback(
        PlaybackConfig {
            worker: worker.to_owned(),
            id: ID,
            sample_rate: RATE,
            initial_state: Some(state),
            timeout: TIMEOUT,
        },
        callback_frames,
    )
    .unwrap();
    assert!(matches!(event(&mut control), PluginEvent::Ready(_)));
    let delay = effect.latency_frames() as usize;
    let control = Arc::new(Mutex::new(control));
    let insert =
        PreparedHostedInsert::new(HostedNode::Track(0), slot, effect, Arc::clone(&control))
            .unwrap();
    (insert, control, delay)
}

fn close_pcm(actual: &[[f32; 2]], expected: &[[f32; 2]]) {
    assert_eq!(actual.len(), expected.len());
    for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert!(
            actual
                .iter()
                .zip(expected)
                .all(|(actual, expected)| (actual - expected).abs() <= 1e-6),
            "frame {index}: {actual:?} != {expected:?}"
        );
    }
}

#[cfg(target_os = "macos")]
fn same_tile(actual: &[[f32; 2]], expected: &[[f32; 2]]) -> bool {
    actual.iter().zip(expected).all(|(actual, expected)| {
        actual
            .iter()
            .zip(expected)
            .all(|(actual, expected)| (actual - expected).abs() <= 1e-6)
    })
}

#[cfg(target_os = "macos")]
fn paced_callbacks(
    renderer: &mut Renderer,
    callback_frames: usize,
    period: Duration,
) -> [[f32; 2]; FRAMES] {
    let mut actual = [[0.0; 2]; FRAMES];
    let mut next = Instant::now();
    for block in actual.chunks_exact_mut(callback_frames) {
        assert_eq!(watch_memory(|| renderer.process(block)), 0);
        next += period;
        thread::sleep(next.saturating_duration_since(Instant::now()));
    }
    actual
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "uses the approved stock macOS AU worker specified by NDMS_TEST_HOSTED_WORKER"]
fn synchronous_isolated_host_matches_native_wet_pcm() {
    let worker = worker();
    let (plain, hosted) = document();
    assert!(Renderer::prepare(&hosted, RATE).is_err());
    let state = state(&worker);
    let mut reference = native(&worker);
    reference.restore_state(&state).unwrap();
    let dry = Renderer::prepare(&plain, RATE)
        .unwrap()
        .render(FRAMES, 128)
        .unwrap();
    let mut expected = vec![[0.0; 2]; BLOCK_FRAMES];
    for block in dry.frames.chunks_exact(BLOCK_FRAMES) {
        expected.extend(reference.process(block.try_into().unwrap(), &[]).unwrap());
    }
    assert_ne!(expected[BLOCK_FRAMES..], dry.frames);
    for block in [17, 128, 512] {
        let mut renderer = offline(&worker, &hosted, &state);
        let actual = renderer.render(expected.len(), block).unwrap();
        close_pcm(&actual.frames, &expected);
        renderer.seek(0).unwrap();
        close_pcm(
            &renderer.render(expected.len(), block).unwrap().frames,
            &expected,
        );
    }

    let mut two_paths = hosted.manifest().clone();
    two_paths["tracks"]
        .as_array_mut()
        .unwrap()
        .push(plain.manifest()["tracks"][0].clone());
    let two_paths = hosted.with_manifest(two_paths).unwrap();
    let mut mixed = offline(&worker, &two_paths, &state);
    let latency = BLOCK_FRAMES + reference.info().latency_frames as usize;
    let mut pdc_expected = expected.clone();
    for (sum, dry) in pdc_expected[latency..].iter_mut().zip(&dry.frames) {
        for (sample, dry) in sum.iter_mut().zip(dry) {
            *sample = (*sample + dry).clamp(-1.0, 1.0);
        }
    }
    close_pcm(
        &mixed.render(pdc_expected.len(), 512).unwrap().frames,
        &pdc_expected,
    );
    reference.close().unwrap();
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "uses the approved stock macOS AU worker specified by NDMS_TEST_HOSTED_WORKER"]
fn negotiated_pipeline_delivers_wet_audio_across_128_and_512_frame_callbacks() {
    let worker = worker();
    let (plain, hosted) = document();
    let state = state(&worker);
    let mut offline = offline(&worker, &hosted, &state);
    let expected = offline.render(FRAMES, 127).unwrap();
    let dry = Renderer::prepare(&plain, RATE)
        .unwrap()
        .render(FRAMES, 128)
        .unwrap();

    for callback_frames in [128, 512] {
        let (mut renderer, control, delay) =
            realtime(&worker, &hosted, state.clone(), callback_frames);
        assert_eq!(renderer.main_latency(), delay);
        assert!(renderer.render(64, 64).is_err());
        assert_eq!(
            renderer.hosted_telemetry().minimum_pipeline_frames,
            callback_frames as u64
        );
        let held = Arc::downgrade(&control);
        drop(control);
        let actual = paced_callbacks(&mut renderer, callback_frames, Duration::from_millis(25));
        close_pcm(&actual, &expected.frames);
        let status = renderer.hosted_telemetry();
        assert_eq!(
            (status.unavailable, status.underruns, status.late_blocks),
            (0, 0, 0)
        );
        assert!(held.upgrade().is_some());
        drop(renderer);
        assert!(held.upgrade().is_none());

        let (mut renderer, _control, delay) =
            realtime(&worker, &hosted, state.clone(), callback_frames);
        let period = Duration::from_secs_f64(callback_frames as f64 / f64::from(RATE));
        let actual = paced_callbacks(&mut renderer, callback_frames, period);
        assert!(actual[..64].iter().all(|frame| *frame == [0.0; 2]));
        let mut wet_tiles = 0;
        let mut dry_tiles = 0;
        let intrinsic = delay - 64;
        let mut aligned_dry = vec![[0.0; 2]; intrinsic];
        aligned_dry.extend(dry.frames.iter().copied());
        for (actual, (wet, dry)) in actual[64..].chunks_exact(BLOCK_FRAMES).zip(
            expected.frames[BLOCK_FRAMES..]
                .chunks_exact(BLOCK_FRAMES)
                .zip(aligned_dry.chunks_exact(BLOCK_FRAMES)),
        ) {
            match (same_tile(actual, wet), same_tile(actual, dry)) {
                (true, false) => wet_tiles += 1,
                (false, true) => dry_tiles += 1,
                (true, true) => {}
                (false, false) => panic!("host output matched neither wet PCM nor aligned dry PCM"),
            }
        }
        let telemetry = renderer.hosted_telemetry();
        println!(
            "{callback_frames} frames at 48 kHz: {wet_tiles} distinguishable wet, {dry_tiles} distinguishable dry, {} underruns, {} late",
            telemetry.underruns, telemetry.late_blocks,
        );
        assert!(wet_tiles > 0);
        assert!(telemetry.underruns >= dry_tiles);
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "uses the approved stock macOS AU worker specified by NDMS_TEST_HOSTED_WORKER"]
fn worker_failure_preserves_the_aligned_dry_path() {
    let worker = worker();
    let (plain, hosted) = document();
    let state = state(&worker);
    let (mut renderer, control, delay) = realtime(&worker, &hosted, state, 512);
    let invalid = PluginState::from_bytes(ID, b"bplist00invalid".to_vec()).unwrap();
    {
        let mut control = control.lock().unwrap();
        control
            .try_command(PluginCommand::RestoreState(invalid))
            .unwrap();
        assert!(matches!(event(&mut control), PluginEvent::Failed(_)));
    }
    let mut output = [[0.0; 2]; FRAMES];
    for block in output.chunks_exact_mut(512) {
        assert_eq!(watch_memory(|| renderer.process(block)), 0);
    }
    assert_eq!(renderer.hosted_telemetry().unavailable, 1);
    assert!(output[..delay].iter().all(|frame| *frame == [0.0; 2]));
    let mut dry = Renderer::prepare(&plain, RATE).unwrap();
    close_pcm(
        &output[delay..],
        &dry.render(FRAMES - delay, 64).unwrap().frames,
    );
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "uses the approved stock macOS AU worker specified by NDMS_TEST_HOSTED_WORKER"]
fn prepared_binding_rejects_wrong_document_slot_id_and_rate() {
    let worker = worker();
    let (_, hosted) = document();
    for (slot, rate, changed_id, reason) in [
        (3, RATE, false, "invalid hosted insert binding"),
        (0, 44_100, false, "expected 44100 Hz"),
        (0, RATE, true, "does not match the project plugin"),
    ] {
        let (mut control, effect) = start_playback_for_callback(
            PlaybackConfig {
                worker: worker.clone(),
                id: ID,
                sample_rate: RATE,
                initial_state: None,
                timeout: TIMEOUT,
            },
            128,
        )
        .unwrap();
        assert!(matches!(event(&mut control), PluginEvent::Ready(_)));
        let insert = PreparedHostedInsert::new(
            HostedNode::Track(0),
            slot,
            effect,
            Arc::new(Mutex::new(control)),
        )
        .unwrap();
        let document = if changed_id {
            let mut manifest = hosted.manifest().clone();
            manifest["tracks"][0]["devices"][0]["pluginId"] = json!("au:aufx:xxxx:appl");
            hosted.with_manifest(manifest).unwrap()
        } else {
            hosted.clone()
        };
        let error =
            Renderer::prepare_with_hosted_inserts(&document, rate, vec![insert]).unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
    }
}

thread_local! {
    static MEMORY: Cell<Option<usize>> = const { Cell::new(None) };
}

fn watch_memory(run: impl FnOnce()) -> usize {
    MEMORY.set(Some(0));
    run();
    MEMORY.replace(None).unwrap()
}

struct MeteredAllocator;

#[global_allocator]
static ALLOCATOR: MeteredAllocator = MeteredAllocator;

fn count() {
    let _ = MEMORY.try_with(|counter| {
        if let Some(previous) = counter.get() {
            counter.set(Some(previous + 1));
        }
    });
}

// SAFETY: Every operation forwards the original arguments to System.
unsafe impl GlobalAlloc for MeteredAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count();
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "uses the approved stock macOS AU worker specified by NDMS_TEST_HOSTED_WORKER"]
fn custom_and_hosted_inserts_require_independent_approval_and_render_in_one_graph() {
    let worker = worker();
    let (_, hosted) = document();
    let bytes = include_bytes!("../../../tools/abi/groups/custom/scope_gain.ncdp");
    let digest = ProgramDigest::of(bytes);
    let approval = Approval::for_reviewed_digest(digest);
    let program = Program::load(bytes, Some(approval.clone())).unwrap();
    let telemetry = Arc::new(CustomTelemetry::default());
    let mut programs = CustomPrograms::default();
    programs
        .register(42, program, Default::default(), Arc::clone(&telemetry))
        .unwrap();
    let mut manifest = hosted.manifest().clone();
    manifest["tracks"][0]["devices"]
        .as_array_mut()
        .unwrap()
        .insert(
            0,
            json!({
                "builtinKind":28,"ndmsCustomInstance":42,"ndmsCustomProgram":digest.to_string()
            }),
        );
    let combined = hosted.with_manifest(manifest.clone()).unwrap();
    let state = state(&worker);
    let expected = offline(&worker, &hosted, &state)
        .render(FRAMES, 128)
        .unwrap();
    let expected: Vec<_> = expected
        .frames
        .iter()
        .map(|frame| frame.map(|sample| sample * 2.0))
        .collect();

    let mut render = HostedOfflineRenderer::prepare_with_custom(
        &combined,
        RATE,
        vec![offline_insert(&worker, 1, &state)],
        &programs,
    )
    .unwrap();
    close_pcm(&render.render(FRAMES, 173).unwrap().frames, &expected);
    assert_eq!(telemetry.read_tap(0, &mut [0.0; 8]), 0);

    let (insert, _control, _) = realtime_insert(&worker, 1, state.clone(), 128);
    let mut live =
        Renderer::prepare_with_hosted_inserts_and_custom(&combined, RATE, vec![insert], &programs)
            .unwrap();
    let live_pcm = paced_callbacks(&mut live, 128, Duration::from_millis(25));
    close_pcm(&live_pcm, &expected);
    assert_eq!(live.hosted_telemetry().unavailable, 0);
    assert_eq!(live.hosted_telemetry().underruns, 0);
    assert_eq!(telemetry.read_tap(0, &mut [0.0; 8]), 8);

    assert!(matches!(
        Renderer::prepare_with_custom(&combined, RATE, &programs),
        Err(RenderError::Unsupported { feature, .. }) if feature.contains("hosted effect")
    ));
    assert!(matches!(
        HostedOfflineRenderer::prepare(&combined, RATE, vec![offline_insert(&worker, 1, &state)]),
        Err(RenderError::Unsupported { feature, .. }) if feature.contains("approved binding")
    ));
    manifest["tracks"][0]["devices"][0]["ndmsCustomProgram"] =
        json!(ProgramDigest::of(b"other-program").to_string());
    let stale = hosted.with_manifest(manifest).unwrap();
    assert!(matches!(
        HostedOfflineRenderer::prepare_with_custom(
            &stale,
            RATE,
            vec![offline_insert(&worker, 1, &state)],
            &programs
        ),
        Err(RenderError::Custom { .. })
    ));

    let approved_snapshot = programs.clone();
    approval.revoke();
    assert!(matches!(
        render.process(&mut [[0.0; 2]; 64]),
        Err(RenderError::CustomFault)
    ));
    live.process(&mut [[0.0; 2]; 128]);
    assert_eq!(telemetry.fault().0, 3);
    assert!(matches!(
        HostedOfflineRenderer::prepare_with_custom(
            &combined,
            RATE,
            vec![offline_insert(&worker, 1, &state)],
            &approved_snapshot
        ),
        Err(RenderError::Custom { .. })
    ));
}

#[test]
#[ignore = "uses the approved self-built VST3 note fixture and an independent host worker"]
fn hosted_instrument_routes_notes_and_authored_automation_in_both_graphs() {
    use ndms_plugins::{BinaryFormat, StagedBinary, start_binary_playback_for_callback};

    let worker = worker();
    let path = PathBuf::from(std::env::var_os("NDMS_TEST_VST3_INSTRUMENT").unwrap());
    let approval = StagedBinary::stage(BinaryFormat::Vst3, &path)
        .unwrap()
        .approve();
    let id: PluginId = "vst3:4e444d53544553544e4f544556335431".parse().unwrap();
    let beat = |frame| f64::from(frame) / 24_000.0;
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "transport":{"bpm":120},
            "tracks":[{
                "type":1,
                "volume":1.0,
                "pan":0.0,
                "instrument":{"kind":-1,"pluginId":id.to_string()},
                "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                    {"pitch":60,"start":beat(13),"length":beat(56),"velocity":1.0}
                ]}],
                "automation":[{"target":3,"deviceIndex":-1,"pluginParamId":"0","points":[
                    {"beat":0,"value":0.5},{"beat":beat(21),"value":0.25}
                ]}]
            }]
        }))
        .unwrap();

    assert!(Renderer::prepare(&project, RATE).is_err());
    let open = || PluginHost::open_binary(&worker, id, &approval, RATE, TIMEOUT).unwrap();
    assert!(PreparedOfflineHostedInsert::new(HostedNode::Track(0), 0, open()).is_err());
    let mut orphan = project.manifest().clone();
    orphan["tracks"][0]["automation"][0]["pluginParamId"] = json!("999");
    let orphan = project.with_manifest(orphan).unwrap();
    let offline = |project| {
        HostedOfflineRenderer::prepare(
            project,
            RATE,
            vec![PreparedOfflineHostedInsert::new_instrument(0, open()).unwrap()],
        )
    };
    // Nota retains lanes for missing stable IDs without applying them to another parameter.
    let mut tap = [[0.0; 2]; 192];
    let mut unbound = offline(&orphan).unwrap();
    for chunk in tap.chunks_mut(64) {
        unbound
            .process_track_tap(&mut [[0.0; 2]; 64], 0, chunk)
            .unwrap();
    }
    assert_eq!(tap[..77], [[0.0; 2]; 77]);
    assert_eq!(tap[77..133], [[0.5; 2]; 56]);
    assert_eq!(tap[133..], [[0.0; 2]; 59]);
    assert_eq!(
        orphan.manifest()["tracks"][0]["automation"][0]["pluginParamId"],
        "999"
    );
    let mut malformed = orphan.manifest().clone();
    malformed["tracks"][0]["automation"][0]["points"][0]["value"] = json!(1.5);
    let bad_project = project.with_manifest(malformed).unwrap();
    assert!(matches!(offline(&bad_project), Err(RenderError::Hosted(_))));
    let mut dense = project.manifest().clone();
    dense["tracks"][0]["midiClips"][0]["notes"] = json!(
        (0..=ndms_plugins::wire::MAX_MIDI_EVENTS)
            .map(|index| json!({"pitch":index % 128,"start":0.0,"length":0.1,"velocity":1.0}))
            .collect::<Vec<_>>()
    );
    let dense = project.with_manifest(dense).unwrap();
    for frames in [1, 64] {
        let mut dense = offline(&dense).unwrap();
        assert!(matches!(
            dense.process(&mut [[0.0; 2]; 64][..frames]),
            Err(RenderError::Hosted(_))
        ));
        assert!(dense.process(&mut [[0.0; 2]; 64]).is_err());
    }
    let mut old = None;
    for partition in [11, 91, 128] {
        let mut renderer = offline(&project).unwrap();
        let mut main = [[0.0; 2]; 192];
        let mut tap = [[0.0; 2]; 192];
        for (main, tap) in main.chunks_mut(partition).zip(tap.chunks_mut(partition)) {
            renderer.process_track_tap(main, 0, tap).unwrap();
        }
        assert_eq!(tap[..77], [[0.0; 2]; 77]);
        assert_eq!(tap[77..85], [[0.5; 2]; 8]);
        assert_eq!(tap[85..133], [[0.25; 2]; 48]);
        assert_eq!(tap[133..], [[0.0; 2]; 59]);
        if let Some(old) = old {
            assert_eq!(main, old);
        }
        old = Some(main);
        renderer.seek(0).unwrap();
        assert_eq!(renderer.render(192, partition).unwrap().frames[..], main);
    }

    // The Macro is 1 and holds from frame 0. Its cable takes the place of the level's lane.
    let mut wired = project.manifest().clone();
    wired["tracks"][0]["modulators"] = json!([{"id":1,"kind":4,"depth":1.0}]);
    wired["tracks"][0]["cvLinks"] =
        json!([{"source":1,"targetKind":1,"device":-1,"param":0,"base":0.5,"depth":0.25}]);
    let wired = project.with_manifest(wired).unwrap();
    for partition in [11, 64, 128] {
        let mut renderer = offline(&wired).unwrap();
        let mut tap = [[0.0; 2]; 192];
        for tap in tap.chunks_mut(partition) {
            let mut main = vec![[0.0; 2]; tap.len()];
            renderer.process_track_tap(&mut main, 0, tap).unwrap();
        }
        assert_eq!(tap[..77], [[0.0; 2]; 77]);
        assert_eq!(tap[77..133], [[0.75; 2]; 56]);
        assert_eq!(tap[133..], [[0.0; 2]; 59]);
    }

    let (mut control, endpoint) = start_binary_playback_for_callback(
        PlaybackConfig {
            worker,
            id,
            sample_rate: RATE,
            initial_state: None,
            timeout: TIMEOUT,
        },
        &approval,
        BLOCK_FRAMES,
    )
    .unwrap();
    let PluginEvent::Ready(info) = event(&mut control) else {
        panic!("the instrument did not start");
    };
    assert!(info.instrument);
    let defaults: Vec<_> = info.parameters.iter().map(|p| p.default).collect();
    assert_eq!(control.starting_values(), defaults);
    let control = Arc::new(Mutex::new(control));
    let insert = PreparedHostedInsert::new_instrument(0, endpoint, control).unwrap();
    let mut renderer = Renderer::prepare_with_hosted_inserts(&project, RATE, vec![insert]).unwrap();
    renderer.wait_for_hosted_replies(TIMEOUT);
    let mut rejected = [[0.0; 2]; 1];
    assert!(renderer.process_offline(&mut rejected).is_err());
    let mut output = [[0.0; 2]; 192];
    for block in output.chunks_mut(64) {
        assert_eq!(watch_memory(|| renderer.process(block)), 0);
    }
    close_pcm(&output, &old.unwrap());
    let telemetry = renderer.hosted_telemetry();
    assert_eq!(telemetry.inserts, 1);
    assert_eq!(telemetry.underruns, 0);
    assert_eq!(telemetry.minimum_pipeline_frames, 64);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "uses the approved self-built VST3 gain fixture and an independent host worker"]
fn hosted_effect_automation_uses_the_stable_parameter_and_exact_breakpoint() {
    use ndms_plugins::{BinaryFormat, StagedBinary};

    let worker = worker();
    let path = PathBuf::from(std::env::var_os("NDMS_TEST_VST3_FIXTURE").unwrap());
    let approval = StagedBinary::stage(BinaryFormat::Vst3, &path)
        .unwrap()
        .approve();
    let id: PluginId = "vst3:4e444d53544553544741494e56335431".parse().unwrap();
    let (plain, _) = document();
    let tempo = ndms_transport::TempoMap::from_manifest(plain.manifest()).unwrap();
    let mut manifest = plain.manifest().clone();
    manifest["tracks"][0]["devices"] = json!([{"builtinKind":-1,"pluginId":id.to_string()}]);
    let breakpoint = 101;
    manifest["tracks"][0]["automation"] = json!([{
        "target":3,"deviceIndex":0,"pluginParamId":"0",
        "points":[{"beat":0,"value":0.5},{"beat":tempo.frame_to_beat(breakpoint, RATE),"value":0.25}]
    }]);
    let project = plain.with_manifest(manifest).unwrap();
    let host = PluginHost::open_binary(&worker, id, &approval, RATE, TIMEOUT).unwrap();
    let insert = PreparedOfflineHostedInsert::new(HostedNode::Track(0), 0, host).unwrap();
    let mut wet = HostedOfflineRenderer::prepare(&project, RATE, vec![insert]).unwrap();
    let mut dry = Renderer::prepare(&plain, RATE).unwrap();
    let total = 256;
    let mut main = [[0.0; 2]; 256];
    let mut dry_tap = [[0.0; 2]; 256];
    let mut wet_tap = [[0.0; 2]; 256];
    dry.process_track_tap(&mut main, 0, &mut dry_tap).unwrap();
    wet.process_track_tap(&mut main, 0, &mut wet_tap).unwrap();
    for index in 0..total - BLOCK_FRAMES {
        let frame = index as u64;
        let expected_gain = if frame < 64 {
            0.5
        } else if frame < breakpoint {
            0.5 - 0.25 * 64.0 / breakpoint as f32
        } else {
            0.25
        };
        for (wet, dry) in wet_tap[index + BLOCK_FRAMES].iter().zip(dry_tap[index]) {
            assert!((wet - dry * expected_gain).abs() < 1e-6, "frame {index}");
        }
    }
}

fn live_binary(
    approval: &ndms_plugins::ApprovedBinary,
    id: PluginId,
    state: Option<PluginState>,
    frames: usize,
) -> (Arc<Mutex<PluginControl>>, ndms_plugins::PluginEffect) {
    let (mut control, endpoint) = ndms_plugins::start_binary_playback_for_callback(
        PlaybackConfig {
            worker: worker(),
            id,
            sample_rate: RATE,
            initial_state: state,
            timeout: TIMEOUT,
        },
        approval,
        frames,
    )
    .unwrap();
    assert!(matches!(event(&mut control), PluginEvent::Ready(_)));
    (Arc::new(Mutex::new(control)), endpoint)
}

#[test]
#[ignore = "requires the explicitly approved self-built VST3 note instrument fixture"]
fn hosted_rack_instruments_render_midi_at_direct_chain_and_nested_pad() {
    use ndms_engine::{PreparedOfflineRackInstrument, StreamingPolicy};
    use ndms_plugins::{BinaryFormat, StagedBinary};
    use ndms_racks::{Chain, Child, HostedInstrumentAddress, Payload, RackKind, RackState};

    let path = PathBuf::from(std::env::var_os("NDMS_TEST_VST3_INSTRUMENT").unwrap());
    let approval = StagedBinary::stage(BinaryFormat::Vst3, &path)
        .unwrap()
        .approve();
    let id: PluginId = "vst3:4e444d53544553544e4f544556335431".parse().unwrap();
    let open = || PluginHost::open_binary(&worker(), id, &approval, RATE, TIMEOUT).unwrap();
    let beat = |frame| f64::from(frame) / 24_000.0;

    for nested in [false, true] {
        let leaf = Child {
            plugin_id: id.to_string(),
            ..Child::default()
        };
        let mut rack = RackState::empty(RackKind::Instrument);
        let instrument = if nested {
            let mut drum = RackState::empty(RackKind::Drum);
            drum.chains.push(Chain {
                instrument: leaf,
                trigger: 60,
                ..Chain::default()
            });
            Child {
                kind: 4,
                payload: Payload::Rack(Box::new(drum)),
                ..Child::default()
            }
        } else {
            leaf
        };
        rack.chains.push(Chain {
            instrument,
            ..Chain::default()
        });
        let (document, reference) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let document = document
            .with_manifest(json!({
                "formatVersion": 39,
                "transport": {"bpm": 120},
                "tracks": [{
                    "type": 1, "volume": 1.0, "pan": 0.0,
                    "instrument": {"kind": 3, "state": reference},
                    "midiClips": [{"startBeat": 0, "lengthBeats": 1, "notes": [
                        {"pitch": 60, "start": beat(13), "length": beat(56), "velocity": 1.0}
                    ]}]
                }]
            }))
            .unwrap();

        assert!(Renderer::prepare(&document, RATE).is_err());
        let prepare = |chain| {
            HostedOfflineRenderer::prepare_with_rack_plugins(
                &document,
                RATE,
                vec![],
                vec![],
                vec![
                    PreparedOfflineRackInstrument::new(
                        0,
                        HostedInstrumentAddress {
                            drum: nested.then_some(0),
                            chain,
                        },
                        open(),
                    )
                    .unwrap(),
                ],
                &CustomPrograms::default(),
                StreamingPolicy::Memory,
            )
        };
        assert!(prepare(1).is_err());
        let mut expected = None;
        for partition in [11, 91, 128] {
            let mut renderer = prepare(0).unwrap();
            let mut main = [[0.0; 2]; 192];
            let mut tap = [[0.0; 2]; 192];
            for (main, tap) in main.chunks_mut(partition).zip(tap.chunks_mut(partition)) {
                renderer.process_track_tap(main, 0, tap).unwrap();
            }
            assert_eq!(tap[..77], [[0.0; 2]; 77]);
            assert!(
                tap[77..133]
                    .iter()
                    .all(|frame| frame[0] > 0.0 && frame[1] > 0.0)
            );
            assert_eq!(tap[133..], [[0.0; 2]; 59]);
            if let Some(previous) = expected {
                assert_eq!(main, previous);
            }
            expected = Some(main);
        }

        let address = HostedInstrumentAddress {
            drum: nested.then_some(0),
            chain: 0,
        };
        let (control, endpoint) = live_binary(&approval, id, None, BLOCK_FRAMES);
        let insert =
            PreparedHostedInsert::new_rack_instrument(0, address, endpoint, control.clone())
                .unwrap();
        let mut renderer =
            Renderer::prepare_with_hosted_inserts(&document, RATE, vec![insert]).unwrap();
        assert_eq!(renderer.main_latency(), BLOCK_FRAMES);
        renderer.wait_for_hosted_replies(TIMEOUT);
        assert!(renderer.process_offline(&mut [[0.0; 2]; 1]).is_err());
        let mut live = [[0.0; 2]; 192];
        // A UI command holding the control handle cannot block audio.
        let _control = control.lock().unwrap();
        for block in live.chunks_mut(BLOCK_FRAMES) {
            assert_eq!(watch_memory(|| renderer.process(block)), 0);
        }
        close_pcm(&live, &expected.unwrap());
        let telemetry = renderer.hosted_telemetry();
        assert_eq!(telemetry.inserts, 1);
        assert_eq!(telemetry.underruns, 0);
        assert_eq!(telemetry.minimum_pipeline_frames, BLOCK_FRAMES as u64);
        renderer.seek(0);
        for block in live.chunks_mut(BLOCK_FRAMES) {
            assert_eq!(watch_memory(|| renderer.process(block)), 0);
        }
        close_pcm(&live, &expected.unwrap());
    }
}

#[test]
#[ignore = "requires the explicitly approved self-built VST3 gain and note fixtures"]
fn live_rack_effect_restores_state_and_applies_only_its_nested_automation() {
    use ndms_engine::HostedEffectAddress;
    use ndms_plugins::{BinaryFormat, ParameterEvent, StagedBinary};
    use ndms_racks::{Chain, Child, RackKind, RackState};

    let fixture = |name| {
        let path = PathBuf::from(std::env::var_os(name).unwrap());
        StagedBinary::stage(BinaryFormat::Vst3, &path)
            .unwrap()
            .approve()
    };
    let gain = fixture("NDMS_TEST_VST3_FIXTURE");
    let note = fixture("NDMS_TEST_VST3_INSTRUMENT");
    let gain_id: PluginId = "vst3:4e444d53544553544741494e56335431".parse().unwrap();
    let note_id: PluginId = "vst3:4e444d53544553544e4f544556335431".parse().unwrap();
    let mut native = PluginHost::open_binary(&worker(), gain_id, &gain, RATE, TIMEOUT).unwrap();
    let input = [[1.0; 2]; BLOCK_FRAMES];
    let parameter = ParameterEvent {
        id: 0,
        frame_offset: 0,
        value: 0.375,
    };
    assert_eq!(
        native.process(&input, &[parameter]).unwrap(),
        [[0.375; 2]; BLOCK_FRAMES]
    );
    let saved = native.save_state().unwrap();
    native.close().unwrap();

    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains.push(Chain {
        effects: vec![Child {
            plugin_id: gain_id.to_string(),
            ..Child::default()
        }],
        ..Chain::default()
    });
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let beat = |frame| f64::from(frame) / 24_000.0;
    let manifest = json!({
        "formatVersion": 39,
        "transport": {"bpm": 120},
        "tracks": [{
            "type": 1, "volume": 1.0, "pan": 0.0,
            "instrument": {"kind": -1, "pluginId": note_id.to_string()},
            "midiClips": [{"startBeat": 0, "lengthBeats": 1, "notes": [
                {"pitch": 60, "start": beat(13), "length": beat(56), "velocity": 1.0}
            ]}],
            "devices": [{"builtinKind": 5, "state": reference}]
        }]
    });
    let address = HostedEffectAddress {
        drum: None,
        chain: 0,
        slot: 0,
    };
    let prepare = |manifest, address| {
        let document = doc.with_manifest(manifest).unwrap();
        let (note_control, note_endpoint) = live_binary(&note, note_id, None, 64);
        let (gain_control, gain_endpoint) = live_binary(&gain, gain_id, Some(saved.clone()), 128);
        let inserts = vec![
            PreparedHostedInsert::new_instrument(0, note_endpoint, note_control).unwrap(),
            PreparedHostedInsert::new_rack_effect(
                HostedNode::Track(0),
                Some(0),
                address,
                gain_endpoint,
                gain_control.clone(),
            )
            .unwrap(),
        ];
        Renderer::prepare_with_hosted_inserts(&document, RATE, inserts)
            .map(|renderer| (renderer, gain_control))
    };
    assert!(prepare(manifest.clone(), HostedEffectAddress { slot: 1, ..address }).is_err());
    for parameter in [None, Some("999"), Some("0")] {
        let mut manifest = manifest.clone();
        let breakpoint = 21 + 64;
        if let Some(id) = parameter {
            manifest["tracks"][0]["automation"] = json!([{
                "target": 3, "deviceIndex": 0, "chain": 0, "slot": 0,
                "pluginParamId": id, "points": [
                    {"beat": 0.0, "value": 0.5},
                    {"beat": beat(breakpoint), "value": 0.25, "curve": 0.0}
                ]
            }]);
            let mut wrong_id = manifest.clone();
            wrong_id["tracks"][0]["automation"][0]["pluginParamId"] = json!("vst2-p0");
            assert!(matches!(
                prepare(wrong_id, address),
                Err(RenderError::Hosted(
                    ndms_engine::HostedInsertError::UnsupportedRouting(_)
                ))
            ));
        }
        let (mut renderer, control) = prepare(manifest, address).unwrap();
        assert_eq!(renderer.main_latency(), 128);
        renderer.wait_for_hosted_replies(TIMEOUT);
        let mut main = [[0.0; 2]; 320];
        let mut tap = [[0.0; 2]; 320];
        for (main, tap) in main.chunks_mut(64).zip(tap.chunks_mut(64)) {
            assert_eq!(
                watch_memory(|| renderer.process_track_tap(main, 0, tap).unwrap()),
                0
            );
        }
        assert_eq!(tap[..141], [[0.0; 2]; 141]);
        assert_eq!(tap[197..], [[0.0; 2]; 123]);
        if parameter == Some("0") {
            let early_gain = 0.5 - 0.25 * 64.0 / breakpoint as f32;
            close_pcm(&tap[141..149], &[[0.5 * early_gain; 2]; 8]);
            close_pcm(&tap[149..197], &[[0.125; 2]; 48]);
        } else {
            close_pcm(&tap[141..197], &[[0.1875; 2]; 56]);
            let mut control = control.lock().unwrap();
            control.try_command(PluginCommand::SaveState).unwrap();
            let PluginEvent::StateSaved(reopened) = event(&mut control) else {
                panic!("live rack worker did not return its state");
            };
            assert_eq!(reopened.as_bytes(), saved.as_bytes());
        }
        let telemetry = renderer.hosted_telemetry();
        assert_eq!(telemetry.inserts, 2);
        assert_eq!(telemetry.unavailable, 0);
        assert_eq!(telemetry.underruns, 0);
        assert_eq!(telemetry.minimum_pipeline_frames, 64);
    }
}

#[test]
#[ignore = "requires the self-built worker and a VST2 fixture with the transport feature"]
fn hosted_tiles_keep_the_input_clock_across_callback_sizes_and_loop_wraps() {
    use ndms_plugins::{BinaryFormat, StagedBinary};

    let path = PathBuf::from(std::env::var_os("NDMS_TEST_VST2_TRANSPORT_FIXTURE").unwrap());
    let approval = StagedBinary::stage(BinaryFormat::Vst2, &path)
        .unwrap()
        .approve();
    let id: PluginId = "vst2:4e444732".parse().unwrap();
    let plain = ProjectDocument::new();
    let mut manifest = plain.manifest().clone();
    manifest["master"]["devices"] = json!([{"builtinKind":-1, "pluginId":id.to_string()}]);
    manifest["master"]["automation"] = json!([{"target":6,"points":[
        {"beat":0,"value":120},{"beat":4,"value":120},{"beat":4,"value":60}
    ]}]);
    manifest["transport"] = json!({
        "loopOn":true, "loopStart":3.984375, "loopEnd":4.0078125,
        "meterMarkers":[{"bar":0,"numerator":4,"denominator":4},
                        {"bar":1,"numerator":3,"denominator":8}]
    });
    let project = plain.with_manifest(manifest).unwrap();

    // Beat 4 is frame 96,000. The 750-frame loop deliberately cuts through a native tile.
    const START: u64 = 95_872;
    const LENGTH: usize = 2048;
    let check = |samples: &[[f32; 2]]| {
        for (tile, block) in samples.chunks_exact(BLOCK_FRAMES).enumerate() {
            let block = std::array::from_fn::<_, 6, _>(|i| block[i].map(|v| v * 1_048_576.0));
            let frame = 95_625 + (START - 95_625 + (tile * BLOCK_FRAMES) as u64) % 750;
            let (beat, bpm, signature) = if frame < 96_000 {
                (frame as f64 / 24_000.0, 120.0, [4.0, 4.0])
            } else {
                (4.0 + (frame - 96_000) as f64 / 48_000.0, 60.0, [3.0, 8.0])
            };
            assert_eq!(block[0], [frame as f32, RATE as f32], "tile {tile}");
            assert_eq!(block[1], [beat as f32, bpm]);
            assert_eq!(block[2][1] as u32 & 6, 6, "playing and cycling");
            assert_eq!(block[3], [3.984_375, 4.007_812_5]);
            assert_eq!(block[4], signature);
            assert_eq!(block[5], [64.0, 0.0]);
        }
    };

    let host = PluginHost::open_binary(&worker(), id, &approval, RATE, TIMEOUT).unwrap();
    let insert = PreparedOfflineHostedInsert::new(HostedNode::Master, 0, host).unwrap();
    let mut offline = HostedOfflineRenderer::prepare(&project, RATE, vec![insert]).unwrap();
    offline.seek(START).unwrap();
    let reference = offline.render(LENGTH + BLOCK_FRAMES, 17).unwrap().frames;
    check(&reference[BLOCK_FRAMES..]);
    offline.seek(97_000).unwrap();
    let after = offline.render(2 * BLOCK_FRAMES, 128).unwrap().frames;
    assert_eq!(after[BLOCK_FRAMES][0] * 1_048_576.0, 97_000.0);
    assert_eq!(
        (after[BLOCK_FRAMES + 2][1] * 1_048_576.0) as u32 & 6,
        2,
        "seek past loop"
    );

    for frames in [64, 128, 129, 512] {
        let (control, endpoint) = live_binary(&approval, id, None, frames);
        let insert = PreparedHostedInsert::new(HostedNode::Master, 0, endpoint, control).unwrap();
        let mut live = Renderer::prepare_with_hosted_inserts(&project, RATE, vec![insert]).unwrap();
        live.seek(START);
        live.wait_for_hosted_replies(TIMEOUT);
        assert_eq!(live.main_latency(), 64);
        let mut output = vec![[0.; 2]; LENGTH + 64];
        for block in output.chunks_mut(frames) {
            assert_eq!(watch_memory(|| live.process(block)), 0);
        }
        assert_eq!(live.hosted_telemetry().underruns, 0);
        check(&output[64..]);
        assert_eq!(output[64..], reference[BLOCK_FRAMES..]);
    }
}

fn rack_gain_document(bypassed: bool) -> ProjectDocument {
    use ndms_racks::{Chain, Child, RackKind, RackState};

    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains.push(Chain {
        effects: vec![Child {
            plugin_id: "vst2:4e444732".into(),
            bypassed,
            ..Child::default()
        }],
        ..Chain::default()
    });
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    doc.with_manifest(json!({
        "formatVersion":39, "transport":{"bpm":120},
        "tracks":[{
            "type":1,"volume":1.0,"pan":0.0,"instrument":{"kind":18},
            "midiClips":[{"startBeat":0,"lengthBeats":1,"active":true,
                "notes":[{"pitch":60,"start":0,"length":0.5,"velocity":1.0}]}],
            "devices":[{"builtinKind":5,"state":reference}],
            "automation":[{"target":3,"deviceIndex":0,"chain":0,"slot":0,
                "pluginParamId":"vst2-p0","points":[
                    {"beat":0,"value":0.25},
                    {"beat":BLOCK_FRAMES as f64 / 24_000.0,"value":0.75}
                ]},{"target":0,"points":[{"beat":0,"value":0.8}]}]
        }]
    }))
    .unwrap()
}

fn dry_offline_pcm(doc: &ProjectDocument) -> [[f32; 2]; 3 * BLOCK_FRAMES] {
    let mut pcm = [[0.0; 2]; 3 * BLOCK_FRAMES];
    Renderer::prepare(doc, RATE)
        .unwrap()
        .process_offline(&mut pcm)
        .unwrap();
    pcm
}

#[test]
fn nested_hosted_automation_keeps_dry_waveform_when_unavailable_or_bypassed() {
    for bypassed in [false, true] {
        let doc = rack_gain_document(bypassed);
        let mut manifest = doc.manifest().clone();
        manifest["tracks"][0]["automation"]
            .as_array_mut()
            .unwrap()
            .remove(0);
        let dry = dry_offline_pcm(&doc.with_manifest(manifest).unwrap());
        assert!(dry.iter().any(|frame| frame[0].abs() > 1e-4));
        close_pcm(&dry_offline_pcm(&doc), &dry);

        // A lane past the chain's last insert finds no device (EngineAutomation.cpp:88).
        let mut wrong = doc.manifest().clone();
        wrong["tracks"][0]["automation"][0]["slot"] = json!(1);
        close_pcm(&dry_offline_pcm(&doc.with_manifest(wrong).unwrap()), &dry);

        let mut malformed = doc.manifest().clone();
        malformed["tracks"][0]["automation"][0]["points"] = json!("bad");
        assert!(Renderer::prepare(&doc.with_manifest(malformed).unwrap(), RATE).is_err());
    }
}

#[test]
#[ignore = "requires the explicitly approved self-built VST2 gain fixture and worker"]
fn nested_hosted_automation_applies_to_approved_offline_rack_gain() {
    use ndms_engine::{HostedEffectAddress, PreparedOfflineRackEffect, StreamingPolicy};
    use ndms_plugins::{BinaryFormat, StagedBinary};

    let path = PathBuf::from(std::env::var_os("NDMS_TEST_VST2_FIXTURE").unwrap());
    let approval = StagedBinary::stage(BinaryFormat::Vst2, &path)
        .unwrap()
        .approve();
    let id = "vst2:4e444732".parse().unwrap();
    let address = HostedEffectAddress {
        drum: None,
        chain: 0,
        slot: 0,
    };
    let prepare = |doc: &ProjectDocument, address| {
        let host = PluginHost::open_binary(&worker(), id, &approval, RATE, TIMEOUT).unwrap();
        let effect =
            PreparedOfflineRackEffect::new(HostedNode::Track(0), Some(0), address, host).unwrap();
        HostedOfflineRenderer::prepare_with_rack_plugins(
            doc,
            RATE,
            vec![],
            vec![effect],
            vec![],
            &CustomPrograms::default(),
            StreamingPolicy::Memory,
        )
    };

    let doc = rack_gain_document(false);
    let mut renderer = prepare(&doc, address).unwrap();
    let mut wet = [[0.0; 2]; 3 * BLOCK_FRAMES];
    let mut tap = [[0.0; 2]; 3 * BLOCK_FRAMES];
    renderer.process_track_tap(&mut wet, 0, &mut tap).unwrap();
    let mut freeze_renderer = prepare(&doc, address).unwrap();
    assert_eq!(
        freeze_renderer.prepare_track_capture(0).unwrap(),
        BLOCK_FRAMES
    );
    let mut main = [[0.0; 2]; 3 * BLOCK_FRAMES];
    let mut freeze = [[0.0; 2]; 3 * BLOCK_FRAMES];
    freeze_renderer
        .process_freeze_tap(&mut main, 0, &mut freeze)
        .unwrap();
    close_pcm(&freeze, &tap);

    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["automation"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    let dry = dry_offline_pcm(&doc.with_manifest(manifest).unwrap());
    assert!(
        dry[..BLOCK_FRAMES]
            .iter()
            .any(|frame| frame[0].abs() > 1e-4)
    );
    assert!(
        dry[BLOCK_FRAMES..2 * BLOCK_FRAMES]
            .iter()
            .any(|frame| frame[0].abs() > 1e-4)
    );
    assert_eq!(wet[..BLOCK_FRAMES], [[0.0; 2]; BLOCK_FRAMES]);
    for (tile, gain) in [0.25, 0.75].into_iter().enumerate() {
        let expected = dry[tile * BLOCK_FRAMES..(tile + 1) * BLOCK_FRAMES]
            .iter()
            .map(|frame| frame.map(|sample| sample * gain))
            .collect::<Vec<_>>();
        close_pcm(
            &wet[(tile + 1) * BLOCK_FRAMES..(tile + 2) * BLOCK_FRAMES],
            &expected,
        );
    }

    let mut manifest = doc.manifest().clone();
    let mut orphan = manifest["tracks"][0]["automation"][0].clone();
    orphan["pluginParamId"] = json!("vst2-p123");
    manifest["tracks"][0]["automation"]
        .as_array_mut()
        .unwrap()
        .push(orphan.clone());
    let revised = doc.with_manifest(manifest.clone()).unwrap();
    let mut renderer = prepare(&revised, address).unwrap();
    let mut revised_wet = [[0.0; 2]; 3 * BLOCK_FRAMES];
    let mut revised_tap = [[0.0; 2]; 3 * BLOCK_FRAMES];
    renderer
        .process_track_tap(&mut revised_wet, 0, &mut revised_tap)
        .unwrap();
    close_pcm(&revised_tap, &tap);
    let mut renderer = prepare(&revised, address).unwrap();
    renderer.prepare_track_capture(0).unwrap();
    renderer
        .process_freeze_tap(&mut main, 0, &mut revised_tap)
        .unwrap();
    close_pcm(&revised_tap, &freeze);
    assert_eq!(revised.manifest()["tracks"][0]["automation"][2], orphan);

    for (field, value) in [
        ("pluginParamId", json!("vst2-p-1")),
        ("points", json!([{"beat":0,"value":1.25}])),
    ] {
        let mut invalid = manifest.clone();
        invalid["tracks"][0]["automation"][2][field] = value;
        assert!(
            prepare(&doc.with_manifest(invalid).unwrap(), address).is_err(),
            "{field} must be rejected for a lane addressing the hosted insert"
        );
    }

    // Gain is known, but slot 1 has no device. This lane must survive without
    // changing the gain of slot 0.
    let absent = json!({
        "target":3,"deviceIndex":0,"chain":0,"slot":1,"pluginParamId":"vst2-p0",
        "points":[{"beat":0,"value":1.0}]
    });
    manifest["tracks"][0]["automation"][2] = absent.clone();
    let dir = tempfile::tempdir().unwrap();
    let write_bundle = |path: &std::path::Path, rows: &serde_json::Value| {
        std::fs::create_dir(path).unwrap();
        for state in doc.staged_plugin_states() {
            let (reference, source) = state.unwrap();
            let destination = path.join(reference);
            std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
            std::fs::copy(source, destination).unwrap();
        }
        std::fs::write(path.join("project.json"), serde_json::to_vec(rows).unwrap()).unwrap();
    };
    let original = dir.path().join("original.nota");
    write_bundle(&original, &manifest);
    let original_json = std::fs::read(original.join("project.json")).unwrap();
    let loaded = ProjectDocument::open(&original).unwrap();
    let render = |doc: &ProjectDocument| {
        let mut renderer = prepare(doc, address).unwrap();
        let mut mix = [[0.0; 2]; 3 * BLOCK_FRAMES];
        let mut tap = [[0.0; 2]; 3 * BLOCK_FRAMES];
        renderer.process_track_tap(&mut mix, 0, &mut tap).unwrap();
        (mix, tap)
    };
    let (loaded_mix, loaded_tap) = render(&loaded);
    close_pcm(&loaded_mix, &wet);
    close_pcm(&loaded_tap, &tap);
    assert_eq!(loaded.manifest()["tracks"][0]["automation"][2], absent);

    let saved = dir.path().join("saved.nota");
    write_bundle(&saved, loaded.manifest());
    let saved_json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(saved.join("project.json")).unwrap()).unwrap();
    assert_eq!(saved_json["tracks"][0]["automation"][2], absent);
    assert_eq!(
        std::fs::read(original.join("project.json")).unwrap(),
        original_json
    );
    let reopened = ProjectDocument::open(&saved).unwrap();
    let (saved_mix, saved_tap) = render(&reopened);
    close_pcm(&saved_mix, &wet);
    close_pcm(&saved_tap, &tap);

    let mut no_valid_lane = reopened.manifest().clone();
    no_valid_lane["tracks"][0]["automation"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    let (default_mix, _) = render(&reopened.with_manifest(no_valid_lane).unwrap());
    assert_eq!(default_mix[..BLOCK_FRAMES], [[0.0; 2]; BLOCK_FRAMES]);
    close_pcm(
        &default_mix[BLOCK_FRAMES..],
        &dry[..2 * BLOCK_FRAMES]
            .iter()
            .map(|frame| frame.map(|sample| sample * 0.5))
            .collect::<Vec<_>>(),
    );
    assert!(prepare(&doc, HostedEffectAddress { slot: 1, ..address }).is_err());
    assert!(prepare(&rack_gain_document(true), address).is_err());
}

#[test]
#[ignore = "requires the explicitly approved self-built VST2 gain fixture and worker"]
fn direct_hosted_orphan_automation_keeps_the_plugin_at_its_saved_value() {
    use ndms_plugins::{BinaryFormat, StagedBinary};

    let path = PathBuf::from(std::env::var_os("NDMS_TEST_VST2_FIXTURE").unwrap());
    let approval = StagedBinary::stage(BinaryFormat::Vst2, &path)
        .unwrap()
        .approve();
    let id: PluginId = "vst2:4e444732".parse().unwrap();
    let doc = rack_gain_document(false);
    let mut manifest = doc.manifest().clone();
    let row = &mut manifest["tracks"][0];
    row["devices"] = json!([{"builtinKind":-1,"pluginId":id.to_string()}]);
    let orphan = json!({
        "target":3,"deviceIndex":0,"pluginParamId":"vst2-p123",
        "points":[{"beat":0,"value":0.0}]
    });
    row["automation"][0] = orphan.clone();
    let revised = doc.with_manifest(manifest.clone()).unwrap();
    let render = |doc: &ProjectDocument| {
        let host = PluginHost::open_binary(&worker(), id, &approval, RATE, TIMEOUT).unwrap();
        let insert = PreparedOfflineHostedInsert::new(HostedNode::Track(0), 0, host).unwrap();
        let mut renderer = HostedOfflineRenderer::prepare(doc, RATE, vec![insert]).unwrap();
        let mut frames = [[0.0; 2]; 3 * BLOCK_FRAMES];
        renderer.process(&mut frames).unwrap();
        frames
    };

    manifest["tracks"][0]["automation"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    let expected = render(&doc.with_manifest(manifest).unwrap());
    assert!(expected.iter().any(|frame| frame[0].abs() > 1e-4));
    close_pcm(&render(&revised), &expected);
    assert_eq!(revised.manifest()["tracks"][0]["automation"][0], orphan);
}

#[test]
#[ignore = "requires the explicitly approved self-built VST2 note fixture and worker"]
fn nested_hosted_automation_applies_to_approved_offline_rack_instrument() {
    use ndms_engine::{HostedInstrumentAddress, PreparedOfflineRackInstrument, StreamingPolicy};
    use ndms_plugins::{BinaryFormat, StagedBinary};
    use ndms_racks::{Chain, Child, RackKind, RackState};

    let path = PathBuf::from(std::env::var_os("NDMS_TEST_VST2_INSTRUMENT_FIXTURE").unwrap());
    let approval = StagedBinary::stage(BinaryFormat::Vst2, &path)
        .unwrap()
        .approve();
    let id: PluginId = "vst2:4e444e32".parse().unwrap();
    for (kind, instrument_kind) in [(RackKind::Instrument, 3), (RackKind::Drum, 4)] {
        let mut rack = RackState::empty(kind);
        rack.chains.push(Chain {
            instrument: Child {
                plugin_id: id.to_string(),
                ..Child::default()
            },
            trigger: 60,
            ..Chain::default()
        });
        let (doc, state) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let doc = doc
            .with_manifest(json!({
                "formatVersion":39,"transport":{"bpm":120},
                "tracks":[{
                    "type":1,"volume":1.0,"pan":0.0,
                    "instrument":{"kind":instrument_kind,"state":state},
                    "midiClips":[{"startBeat":0,"lengthBeats":1,"active":true,
                        "notes":[{"pitch":60,"start":0,"length":0.5,"velocity":1.0}]}],
                    "automation":[{"target":3,"deviceIndex":-1,"chain":0,"slot":-1,
                        "pluginParamId":"vst2-p0","points":[
                            {"beat":0,"value":0.125},
                            {"beat":BLOCK_FRAMES as f64 / 24_000.0,"value":0.375}
                        ]}]
                }]
            }))
            .unwrap();
        assert!(Renderer::prepare(&doc, RATE).is_err());
        let address = HostedInstrumentAddress {
            drum: None,
            chain: 0,
        };
        let render = |doc: &ProjectDocument| {
            let host = PluginHost::open_binary(&worker(), id, &approval, RATE, TIMEOUT).unwrap();
            let mut renderer = HostedOfflineRenderer::prepare_with_rack_plugins(
                doc,
                RATE,
                vec![],
                vec![],
                vec![PreparedOfflineRackInstrument::new(0, address, host).unwrap()],
                &CustomPrograms::default(),
                StreamingPolicy::Memory,
            )
            .unwrap();
            let mut pcm = [[0.0; 2]; 3 * BLOCK_FRAMES];
            renderer.process(&mut pcm).unwrap();
            pcm
        };

        let mut manifest = doc.manifest().clone();
        manifest["tracks"][0]["automation"] = json!([]);
        let unautomated = render(&doc.with_manifest(manifest).unwrap());
        let automated = render(&doc);
        assert_eq!(automated[..BLOCK_FRAMES], [[0.0; 2]; BLOCK_FRAMES]);
        for (tile, ratio) in [0.25, 0.75].into_iter().enumerate() {
            let range = (tile + 1) * BLOCK_FRAMES..(tile + 2) * BLOCK_FRAMES;
            assert!(
                unautomated[range.clone()]
                    .iter()
                    .all(|frame| frame[0].abs() > 1e-4)
            );
            let expected = unautomated[range.clone()]
                .iter()
                .map(|frame| frame.map(|sample| sample * ratio))
                .collect::<Vec<_>>();
            close_pcm(&automated[range], &expected);
        }

        let mut manifest = doc.manifest().clone();
        manifest["tracks"][0]["instrument"]["bypassed"] = json!(true);
        let pcm = dry_offline_pcm(&doc.with_manifest(manifest).unwrap());
        assert_eq!(pcm, [[0.0; 2]; 3 * BLOCK_FRAMES]);
    }
}
