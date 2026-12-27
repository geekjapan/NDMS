// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{Desktop, Transition, devices_editor::HostedApproval, files};
use ndms_session::{AutomationPoint, AutomationTarget, read_hosted_plugin_state};
use serde_json::json;

const STOCK: PluginId = PluginId::AppleLowPass;
const RATE: u32 = 48_000;
const BLOCK: usize = 64;
const FRAMES: usize = 1024;
const FIRST_IMPULSE: usize = 128;
const SECOND_IMPULSE: usize = 512;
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
    std::fs::write(
        root.join("project.json"),
        json!({
            "formatVersion": 39,
            "transport": {"bpm": 120},
            "tracks": [{
                "type": 0, "volume": 1.0, "pan": 0.0,
                "audioClips": [{"sample": "samples/impulses.wav", "startBeat": 0}],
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
    let worker = installed_worker("ndms-plugin-host")?;
    let mut control = PluginHost::open(&worker, STOCK, RATE, HOST_WAIT)?;
    control.set_parameter(CUTOFF, 350.0)?;
    let state = control.save_state()?;
    control.close()?;
    app.playback.approve_hosted(session, allowed.clone())?;
    session.apply(
        session.stamp(),
        &[
            Command::SetHostedPluginState {
                device,
                expected_state: None,
                bytes: state.as_bytes().to_vec(),
            },
            Command::SetDeviceBypass {
                device,
                bypassed: false,
            },
        ],
    )?;
    let cancel = AtomicBool::new(false);
    let initial = render_live(app.playback.hosted_plan(session)?.prepare_live(
        session.document(),
        RATE,
        Some(BLOCK as u32),
        Vec::new(),
        &cancel,
    )?);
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
    session.apply(
        session.stamp(),
        &points.map(|(beat, value, curve)| Command::SetAutomationPoint {
            target,
            beat,
            point: Some(AutomationPoint { value, curve }),
        }),
    )?;
    let automated = render_live(app.playback.hosted_plan(session)?.prepare_live(
        session.document(),
        RATE,
        Some(BLOCK as u32),
        Vec::new(),
        &cancel,
    )?);
    assert!(
        (initial[SECOND_IMPULSE + BLOCK][1] - automated[SECOND_IMPULSE + BLOCK][1]).abs() > 0.01
    );

    let saved = scratch.path().join("Saved.nota");
    assert!(app.save_to(&ctx, &saved, false));
    assert!(ProjectDocument::open(&root)?.manifest()["tracks"][0]["devices"].is_null());
    app.perform(Transition::Open(saved.clone()), &ctx);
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
    let mut control = PluginHost::open(&worker, STOCK, RATE, HOST_WAIT)?;
    assert_ne!(control.parameter(CUTOFF)?, 350.0);
    control.restore_state(&restored)?;
    assert_eq!(control.parameter(CUTOFF)?, 350.0);
    control.close()?;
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
    let prepare_live = || {
        plan.clone().prepare_live(
            session.document(),
            RATE,
            Some(BLOCK as u32),
            Vec::new(),
            &cancel,
        )
    };
    assert!(render_live(prepare_live()?) == automated);
    eprintln!("Apple AU Save As and reopened parameter/automation DSP verified");

    let mut live = prepare_live()?;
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
    Ok(())
}
