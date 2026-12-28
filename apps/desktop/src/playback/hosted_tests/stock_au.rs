// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{
    Action, Desktop, Transition,
    devices_editor::{DeviceEditorEdit, HostedApproval},
    files,
};
use ndms_session::{AutomationPoint, AutomationTarget, read_hosted_plugin_state};
use serde_json::json;

const STOCK: PluginId = PluginId::AppleLowPass;
const RATE: u32 = 48_000;
const BLOCK: usize = 64;
const FRAMES: usize = 1024;
const FIRST_IMPULSE: usize = 128;
const DRY_IMPULSE: usize = 384;
const SECOND_IMPULSE: usize = 512;
const FRAMES_PER_BEAT: f64 = 24_000.0;
const CUTOFF: u32 = 0;

fn approval(session: &ProjectSession) -> HostedApproval {
    let track = session.track_id(0).unwrap();
    HostedApproval {
        stamp: session.stamp(),
        track,
        device: session.device_id(track, DeviceKind::Audio, 0).unwrap(),
        plugin_id: STOCK,
        binary: None,
    }
}

fn render_live(mut graph: PreparedGraph) -> Vec<[f32; 2]> {
    let mut output = vec![[0.0; 2]; FRAMES];
    process_live(&mut graph, &mut output);
    output
}

fn process_live(graph: &mut PreparedGraph, output: &mut [[f32; 2]]) {
    for block in output.chunks_mut(BLOCK) {
        graph.renderer.process(block);
        std::thread::sleep(Duration::from_millis(20));
    }
    let telemetry = graph.renderer.hosted_telemetry();
    assert_eq!(telemetry.inserts, 1);
    assert_eq!(telemetry.underruns, 0);
    assert!(output.iter().flatten().all(|sample| sample.is_finite()));
}

fn prepare(
    app: &Desktop,
    ctx: &Context,
    callback: usize,
) -> Result<PreparedGraph, Box<dyn std::error::Error>> {
    let session = &app.workspace.as_ref().unwrap().session;
    let request = prepare_graph(
        ctx,
        session,
        app.playback.hosted_plan(session)?,
        RATE,
        Some(callback as u32),
        Vec::new(),
        GraphDestination::Publish {
            beat: 0.0,
            change: crate::playback::GraphChange::Replace,
        },
    )?;
    let (prepared, result) = request.result.recv_timeout(HOST_WAIT * 2)?;
    assert_eq!(prepared, stamp(session));
    Ok(result?.0)
}

fn verify_looped_callbacks(
    app: &mut Desktop,
    ctx: &Context,
    unlooped: &[[f32; 2]],
    dry_impulse: f32,
) -> Result<(), Box<dyn std::error::Error>> {
    const LOOP_FRAMES: usize = 768;
    app.dispatch(
        Action::Commands(vec![Command::SetLoop {
            enabled: true,
            start_beat: 0.0,
            end_beat: LOOP_FRAMES as f64 / FRAMES_PER_BEAT,
        }]),
        ctx,
    );
    let stamp = stamp(&app.workspace.as_ref().unwrap().session);
    let mut reference: Option<Vec<f32>> = None;
    for callback in [64, 128, 512] {
        let PreparedGraph {
            renderer,
            workers: _workers,
        } = prepare(app, ctx, callback)?;
        assert_eq!(renderer.main_latency(), callback);
        let (mut control, mut endpoint) = ndms_realtime::connect(renderer, stamp);
        control.play();
        let mut output = vec![0.0; FRAMES * 4];
        let mut wraps = 0;
        let mut previous = 0;
        for (index, block) in output.chunks_mut(callback * 2).enumerate() {
            endpoint.process_interleaved(block, 2);
            let snapshot = control.snapshot_for(stamp).unwrap();
            let position = ((index + 1) * callback) % LOOP_FRAMES;
            assert_eq!(snapshot.position, position as u64, "callback {callback}");
            assert_eq!(snapshot.session_bpm, 120.0);
            assert!((snapshot.session_beat - position as f64 / FRAMES_PER_BEAT).abs() < 1e-12);
            assert!(snapshot.playing && !snapshot.faulted && !snapshot.render_faulted);
            assert_eq!(snapshot.hosted_insert_count, 1);
            assert_eq!(snapshot.hosted_pipeline_frames, callback as u64);
            assert_eq!(snapshot.hosted_unavailable, 0);
            assert_eq!(snapshot.hosted_underruns, 0);
            assert_eq!(snapshot.hosted_late_blocks, 0);
            assert!(!snapshot.hosted_callback_exceeds_pipeline);
            wraps += usize::from(position < previous);
            previous = position;
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(wraps, 2);
        assert!(
            output[..(FIRST_IMPULSE + callback) * 2]
                .iter()
                .all(|&sample| sample == 0.0)
        );
        assert_eq!(output[(DRY_IMPULSE + callback) * 2 + 1], dry_impulse);
        let aligned = &output[callback * 2..(callback + LOOP_FRAMES * 2) * 2];
        assert!(
            aligned[..LOOP_FRAMES * 2]
                .iter()
                .eq(unlooped[BLOCK..BLOCK + LOOP_FRAMES].iter().flatten()),
            "callback {callback} changed first-pass AU render"
        );
        if let Some(reference) = &reference {
            assert!(
                aligned == reference,
                "callback {callback} changed looped AU render"
            );
        } else {
            reference = Some(aligned.to_vec());
        }
        eprintln!(
            "Apple AU {callback}-frame callback: compensated audio and two transport wraps verified"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires the self-built sibling ndms-plugin-host on macOS"]
fn apple_low_pass_project_preserves_controls_and_exports_without_interrupting_live_audio()
-> Result<(), Box<dyn std::error::Error>> {
    let scratch = tempfile::tempdir()?;
    let root = scratch.path().join("Source.nota");
    std::fs::create_dir_all(root.join("samples"))?;
    let mut input = vec![[0.0; 2]; FRAMES];
    input[FIRST_IMPULSE][0] = 0.5;
    input[SECOND_IMPULSE][1] = 0.5;
    ndms_media::Audio {
        sample_rate: RATE,
        frames: input,
    }
    .write_wav(&root.join("samples/impulses.wav"))?;
    let mut input = vec![[0.0; 2]; FRAMES];
    input[DRY_IMPULSE][1] = 0.25;
    ndms_media::Audio {
        sample_rate: RATE,
        frames: input,
    }
    .write_wav(&root.join("samples/reference.wav"))?;
    std::fs::write(
        root.join("project.json"),
        json!({
            "formatVersion": 39,
            "transport": {"bpm": 120},
            "tracks": [{
                "type": 0, "volume": 1.0, "pan": 0.0,
                "audioClips": [{"sample": "samples/impulses.wav", "startBeat": 0}],
            }, {
                "type": 0, "volume": 1.0, "pan": 0.0,
                "audioClips": [{"sample": "samples/reference.wav", "startBeat": 0}],
            }]
        })
        .to_string(),
    )?;
    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], Some(root.clone()), None, Default::default());
    let session = &mut app.workspace.as_mut().unwrap().session;
    let dry = Renderer::prepare(session.document(), RATE)?.render(FRAMES, BLOCK)?;
    let track = session.track_id(0).unwrap();
    session.apply(
        session.stamp(),
        &[Command::InsertHostedPlugin {
            track,
            index: 0,
            plugin_id: STOCK,
        }],
    )?;
    let allowed = approval(session);
    let device = allowed.device;
    app.playback.approve_hosted(session, allowed.clone())?;
    session.apply(
        session.stamp(),
        &[Command::SetDeviceBypass {
            device,
            bypassed: false,
        }],
    )?;
    let graph = prepare(&app, &ctx, BLOCK)?;
    let control = &graph.workers[0].control;
    control
        .lock()
        .unwrap()
        .try_command(PluginCommand::SetParameter {
            id: CUTOFF,
            value: 350.0,
        })?;
    let cancel = AtomicBool::new(false);
    let state = capture_host_state(control, &cancel)?;
    app.dispatch(
        Action::DeviceEditorEdit(DeviceEditorEdit::HostedState {
            commands: vec![Command::SetHostedPluginState {
                device,
                expected_state: None,
                bytes: state.as_bytes().to_vec(),
            }],
            plugin: STOCK,
            changed: vec![CUTOFF],
        }),
        &ctx,
    );
    let initial = render_live(graph);
    assert!(
        initial[..FIRST_IMPULSE + BLOCK]
            .iter()
            .all(|frame| *frame == [0.0; 2])
    );
    assert!(
        (dry.frames[FIRST_IMPULSE][0] - initial[FIRST_IMPULSE + BLOCK][0]).abs() > 0.1,
        "dry={:?}, wet={:?}",
        dry.frames[FIRST_IMPULSE],
        initial[FIRST_IMPULSE + BLOCK]
    );
    assert!(
        initial[FIRST_IMPULSE + BLOCK..SECOND_IMPULSE]
            .iter()
            .any(|frame| frame[0].abs() > 0.001)
    );

    let target = AutomationTarget::HostedEffect {
        effect: HostedEffect::Track(device),
        plugin: STOCK,
        parameter: CUTOFF,
    };
    let points = [(0.0, 0.015, 0.5), (0.016, 0.4, 0.0)];
    app.dispatch(
        Action::Commands(
            points
                .map(|(beat, value, _)| Command::SetAutomationPoint {
                    target,
                    beat,
                    point: Some(AutomationPoint { value, curve: 0.0 }),
                })
                .to_vec(),
        ),
        &ctx,
    );
    let linear = render_live(prepare(&app, &ctx, BLOCK)?);
    let (beat, value, curve) = points[0];
    app.dispatch(
        Action::Commands(vec![Command::SetAutomationPoint {
            target,
            beat,
            point: Some(AutomationPoint { value, curve }),
        }]),
        &ctx,
    );
    let automated = render_live(prepare(&app, &ctx, BLOCK)?);
    assert!(
        (linear[FIRST_IMPULSE + BLOCK][0] - automated[FIRST_IMPULSE + BLOCK][0]).abs() > 0.01,
        "editing only the curve must change interpolation at the first impulse"
    );
    assert!(
        (initial[SECOND_IMPULSE + BLOCK][1] - automated[SECOND_IMPULSE + BLOCK][1]).abs() > 0.01
    );

    let saved = scratch.path().join("Saved.nota");
    assert!(app.save_to(&ctx, &saved, false));
    assert!(ProjectDocument::open(&root)?.manifest()["tracks"][0]["devices"].is_null());
    app.perform(Transition::New, &ctx);
    drop(app);
    let mut app = Desktop::initialize(&ctx, vec![], Some(saved.clone()), None, Default::default());
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().root(), saved.canonicalize()?);
    assert!(!app.dirty());
    assert!(!app.playback.hosted_plan(session)?.is_active());
    assert!(app.playback.approve_hosted(session, allowed).is_err());
    let reopened = approval(session);
    let (_, _, row) = session
        .hosted_effect(HostedEffect::Track(reopened.device), STOCK)
        .unwrap();
    let reference = row["state"].as_str().unwrap();
    assert!(saved.join(reference).is_file());
    let restored = read_hosted_plugin_state(session.document(), STOCK, reference)?;
    assert_eq!(restored.as_bytes(), state.as_bytes());
    let lane = &session.document().manifest()["tracks"][0]["automation"][0];
    assert_eq!(lane["pluginParamId"], STOCK.automation_parameter_id(CUTOFF));
    assert_eq!(
        lane["points"],
        json!(
            points
                .map(|(beat, value, curve)| json!({"beat": beat, "value": value, "curve": curve}))
        )
    );
    app.playback.approve_hosted(session, reopened)?;
    let plan = app.playback.hosted_plan(session)?;
    let mut live = prepare(&app, &ctx, BLOCK)?;
    let live_state = capture_host_state(&live.workers[0].control, &cancel)?;
    let worker = installed_worker("ndms-plugin-host")?;
    let mut control = PluginHost::open(&worker, STOCK, RATE, HOST_WAIT)?;
    assert_ne!(control.parameter(CUTOFF)?, 350.0);
    for state in [&state, &live_state] {
        control.restore_state(state)?;
        assert_eq!(control.parameter(CUTOFF)?, 350.0);
    }
    control.close()?;
    assert!(render_live(prepare(&app, &ctx, BLOCK)?) == automated);
    eprintln!("Apple AU Save As and fresh Desktop parameter/automation DSP verified");

    let mut resumed = vec![[0.0; 2]; FRAMES];
    let (before_export, after_export) = resumed.split_at_mut(3 * BLOCK);
    process_live(&mut live, before_export);
    assert!(before_export == &automated[..3 * BLOCK]);
    let destination = scratch.path().join("Wet.wav");
    let job = files::ExportJob::start(
        &ctx,
        session.document(),
        destination.clone(),
        files::ExportMode::Mix,
        ndms_export::ExportOptions {
            range: Some(0..FRAMES as u64),
            block_size: BLOCK,
            ..Default::default()
        },
        Some(plan.clone()),
    )?;
    let until = Instant::now() + HOST_WAIT;
    let report = loop {
        if let Some(result) = job.poll() {
            break result?;
        }
        assert!(Instant::now() < until, "Apple AU export did not finish");
        std::thread::sleep(Duration::from_millis(2));
    };
    assert_eq!(report.files, std::slice::from_ref(&destination));
    let wet = ndms_media::Audio::read(&destination)?;
    assert_eq!(wet.sample_rate, RATE);
    assert_eq!(wet.frames.len(), FRAMES);
    assert!(
        wet.frames == automated,
        "offline and realtime renders differ"
    );
    process_live(&mut live, after_export);
    assert!(
        resumed == automated,
        "the existing realtime graph changed across export"
    );
    drop(live);
    verify_looped_callbacks(&mut app, &ctx, &automated, dry.frames[DRY_IMPULSE][1])?;
    Ok(())
}
