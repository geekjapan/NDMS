// SPDX-License-Identifier: AGPL-3.0-only

use std::io::{self, Read};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use ndms_engine::Renderer;
use ndms_export::{ExportOptions, export_mix, export_stems};
use ndms_mcp::{
    AppearanceLook, AppearanceView, ApprovedSample, ApprovedSampleCatalog, DownloadCatalog,
    DownloadEntry, DownloadSource, ExportDepth, ExportFormat, ExportKind, ExportRequest,
    HostAction, HostOutcome, HostRequestError, McpServer, RecorderAction, SessionAction,
    SessionActionKind, SessionRuntimeView, SessionSlotState, SessionSlotView, TakeRetryResult,
    ThemeAction, ThemeReceipt, TransportView,
};
use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use ndms_session::ProjectSession;
use ndms_transport::TempoMap;
use serde_json::json;

const RATE: u32 = 48_000;

#[path = "support/plugins.rs"]
mod plugins;
#[path = "support/theme.rs"]
mod theme;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let document = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,
        "transport":{"bpm":120},
        "sceneCount":2,
        "session":{"launchQuant":1,"follow":false},
        "tracks":[{"type":1,"name":"Synthetic probe", "instrument":{"kind":0},
            "automation":[{"target":0,"points":[{"beat":0.0,"value":0.8}]}],
            "midiClips":[{"startBeat":0,"lengthBeats":1,"notes":[
                {"pitch":60,"start":0,"length":0.125,"velocity":0.75}
            ]}],
            "sessionSlots":[{"scene":0,"lengthBeats":1,"loop":true,"notes":[
                {"pitch":64,"start":0,"length":0.125,"velocity":0.5}
            ]}]
        }]
    }))?;
    let mut renderer = Renderer::prepare(&document, RATE)?;
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).ok_or("Missing fixture track")?;
    session.apply_manual(
        session.stamp(),
        &[ndms_session::Command::SetVolume { track, value: 0.9 }],
    )?;
    let mut server = McpServer::start(0)?;
    server.set_session_actions(&[
        SessionActionKind::LaunchScene,
        SessionActionKind::LaunchSlot,
        SessionActionKind::LaunchSlotVelocity,
        SessionActionKind::ReleaseSlot,
        SessionActionKind::StopSlot,
        SessionActionKind::StopScene,
        SessionActionKind::StopAll,
        SessionActionKind::CancelScene,
        SessionActionKind::CancelSlot,
        SessionActionKind::BackToArrangement,
    ]);
    server.set_export_requests_enabled(true);
    plugins::publish(&mut server, &session);
    server.set_recorder_requests_enabled(true);
    let mut loop_record_replace = false;
    server.set_user_presets(Some(&[]));
    server.set_preset_save_enabled(true);
    let samples = [
        ("sample-allowed", "Sample 1"),
        ("sample-ungranted", "Sample 2"),
    ];
    server.set_sample_catalog(Some(ApprovedSampleCatalog::new(
        samples
            .into_iter()
            .map(|(id, name)| ApprovedSample {
                id: id.into(),
                name: name.into(),
                kind: ndms_mcp::SampleKind::Unknown,
                bpm: 0.,
                key: None,
                duration_sec: 256. / f64::from(RATE),
                bpm_source: ndms_mcp::TempoSource::Unknown,
                timbre: None,
            })
            .collect(),
        0,
    )?))?;
    server.set_sample_load_publication(
        session.stamp(),
        true,
        &["ndms-sample:sample-allowed".into()],
    )?;
    let sample = PreparedAudio::stage(
        Arc::new(Audio {
            sample_rate: RATE,
            frames: vec![[0.25; 2]; 256],
        }),
        1,
    )?;
    let mosaic = ndms_mcp::MosaicPresetDocument::from_program(
        "Synthetic Mosaic",
        "mosaic 1\nsource folder\nfile bundleSample:0\ngroup\nzone f=0 root=60\n",
        &["Synthetic/sample.wav".into()],
        &[],
    )?;
    server.set_mosaic_preset_publication(Some((0, &[mosaic.row("Synthetic")])), false)?;
    server.set_download_catalog(Some(DownloadCatalog::new(
        vec![DownloadEntry {
            source: DownloadSource::Skills,
            id: "synthetic-package".into(),
            name: "Synthetic package".into(),
            version: "1.2.3".into(),
            installed_version: Some("1.2.2".into()),
            available: true,
        }],
        false,
    )?));
    server.set_download_requests_enabled(true);
    server.set_system_fonts(Some(vec!["Synthetic Font".into()].into()))?;
    server.set_file_preview_assets(session.stamp(), &["ndms-sample:sample-allowed".into()])?;
    let mut preview = None;
    let mut look = AppearanceLook::New;
    server.set_appearance_view(Some(AppearanceView {
        stored: look,
        worn: look,
    }));
    server.set_appearance_requests_enabled(true);
    server.set_theme_templates(Some(theme::templates()), None);
    server.set_theme_save_enabled(true);
    let output = tempfile::tempdir()?;
    let mut block = [[0.0; 2]; 128];

    static STOP: AtomicBool = AtomicBool::new(false);
    std::thread::spawn(|| {
        let _ = io::stdin().read(&mut [0]);
        STOP.store(true, Ordering::Release);
    });
    server.poll(&mut session);
    println!("{}", server.local_addr());
    while !STOP.load(Ordering::Acquire) {
        renderer.process_offline(&mut block)?;
        let mut active_slots = Vec::new();
        if let Some(scene) = renderer.active_slot(0) {
            active_slots.push(SessionSlotView {
                track,
                scene,
                state: SessionSlotState::Playing,
                position_beats: renderer.active_slot_position(0).unwrap_or_default(),
            });
        }
        if let Some(scene) = renderer.pending_slot(0)
            && !active_slots.iter().any(|slot| slot.scene == scene)
        {
            active_slots.push(SessionSlotView {
                track,
                scene,
                state: SessionSlotState::Queued,
                position_beats: 0.,
            });
        }
        server.set_session_runtime(Some(SessionRuntimeView {
            stamp: session.stamp(),
            position_beats: renderer.session_beat(),
            active_slots,
        }))?;
        server.set_loop_record_mode_view(loop_record_replace);
        server.set_automation_tools(session.stamp(), true, Vec::new());
        server.poll_with_host_requests(
            &mut session,
            TransportView {
                playing: true,
                position_beats: renderer.session_beat(),
            },
            |_, _| Err("No system audio output in the fixture".into()),
            |session, invocation| {
                invocation.finish(Err("No approved script".into()), session.stamp())
            },
            |session, request| {
                if let HostAction::Recorder(action) = request.action() {
                    let result = match action {
                        RecorderAction::RetryTake => {
                            Ok(HostOutcome::TakeRetried(TakeRetryResult::None))
                        }
                        RecorderAction::SetLoopRecordMode { replace } => {
                            loop_record_replace = *replace;
                            Ok(HostOutcome::RecorderDone)
                        }
                        _ => Err(HostRequestError::Unavailable),
                    };
                    request.finish(result, session.stamp());
                    return;
                }
                if let HostAction::SampleLoad(action) = request.action() {
                    if action.root == 61 {
                        request.finish(Err(HostRequestError::Denied), session.stamp());
                    } else {
                        let _ = request.commit_sample_load(session, sample.clone(), None);
                    }
                    return;
                }
                if matches!(request.action(), HostAction::Appearance(_)) {
                    let _ = request.commit_appearance(session.stamp(), |requested| {
                        look = requested;
                        preview = None;
                        Ok(AppearanceView {
                            stored: look,
                            worn: look,
                        })
                    });
                    return;
                }
                if matches!(request.action(), HostAction::Theme(_)) {
                    let _ = request.commit_theme(session.stamp(), |action| {
                        let mut saved = false;
                        match action {
                            ThemeAction::TryOn(draft) => preview = Some(draft.id().to_owned()),
                            ThemeAction::Revert => preview = None,
                            ThemeAction::Update(_) => saved = false,
                            ThemeAction::Render(_) => return Err(HostRequestError::Unavailable),
                            ThemeAction::Save(draft) => {
                                let target = output.path().join(format!("{}.json", draft.id()));
                                saved = std::fs::OpenOptions::new()
                                    .write(true)
                                    .create_new(true)
                                    .open(target)
                                    .and_then(|mut file| {
                                        use std::io::Write;
                                        file.write_all(draft.document_text().as_bytes())
                                    })
                                    .is_ok();
                            }
                        }
                        Ok(ThemeReceipt {
                            preview: preview.clone(),
                            worn: look,
                            saved,
                        })
                    });
                    return;
                }
                if matches!(
                    request.action(),
                    HostAction::MosaicPack(ndms_mcp::MosaicPackAction::Load {
                        preset: ndms_mcp::MosaicPresetSelection::Library(0),
                        ..
                    })
                ) {
                    let _ = request
                        .prepare_mosaic_preset(
                            session,
                            mosaic.plan().expect("valid fixture"),
                            vec![sample.clone()],
                        )
                        .and_then(|edit| edit.commit(session));
                    return;
                }
                let outcome = match request.action() {
                    HostAction::Session(action) => playback(&mut renderer, *action, session),
                    HostAction::Export(request) => export(session, request, output.path()),
                    HostAction::DeviceAction(_)
                    | HostAction::Downloads(_)
                    | HostAction::Recorder(_)
                    | HostAction::ProjectHistory(_)
                    | HostAction::MosaicImport(_)
                    | HostAction::MosaicPack(_)
                    | HostAction::Multisample(_)
                    | HostAction::FactoryKit(_)
                    | HostAction::RhythmAudition(_)
                    | HostAction::SampleLoad(_)
                    | HostAction::Appearance(_)
                    | HostAction::Theme(_)
                    | HostAction::Analysis(_)
                    | HostAction::SavePreset(_)
                    | HostAction::Controller(_)
                    | HostAction::ScriptDraft(_)
                    | HostAction::PluginEditor(_)
                    | HostAction::PluginParameters(_)
                    | HostAction::FilePreview(_) => Err(HostRequestError::Denied),
                };
                request.finish(outcome, session.stamp());
            },
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}

fn playback(
    renderer: &mut Renderer,
    action: SessionAction,
    session: &ProjectSession,
) -> Result<HostOutcome, HostRequestError> {
    let index = |track| {
        session
            .track_index(track)
            .ok_or(HostRequestError::Unavailable)
    };
    let failed = |_| HostRequestError::Failed;
    match action {
        SessionAction::LaunchScene { scene } => {
            renderer.queue_scene(scene).map_err(failed)?;
        }
        SessionAction::LaunchSlot {
            track,
            scene,
            velocity,
        } => {
            renderer
                .queue_slot_with_velocity(index(track)?, scene, velocity, true)
                .map_err(failed)?;
        }
        SessionAction::ReleaseSlot { track, scene } => {
            renderer
                .release_slot(index(track)?, scene)
                .map_err(failed)?;
        }
        SessionAction::StopSlot { track } => {
            renderer.stop_slot(index(track)?).map_err(failed)?;
        }
        SessionAction::CancelScene { scene } => {
            return Ok(HostOutcome::SessionCancelled(
                renderer.pending_scene() == Some(scene) && renderer.cancel_scene(),
            ));
        }
        SessionAction::CancelSlot { track, scene } => {
            let track = index(track)?;
            return Ok(HostOutcome::SessionCancelled(
                renderer.cancel_slot_if_pending(track, scene),
            ));
        }
        SessionAction::BackToArrangement { track: Some(track) } => {
            renderer
                .return_track_to_arrangement(index(track)?)
                .map_err(failed)?;
        }
        SessionAction::BackToArrangement { track: None } => renderer.return_to_arrangement(),
        SessionAction::StopScene { scene } => {
            renderer.stop_scene(scene).map_err(failed)?;
        }
        SessionAction::StopAll => {
            renderer.stop_all_session().map_err(failed)?;
        }
    }
    Ok(HostOutcome::SessionDone)
}

fn export(
    session: &ProjectSession,
    request: &ExportRequest,
    root: &Path,
) -> Result<HostOutcome, HostRequestError> {
    if !matches!(
        request.suggested_name.as_str(),
        "Approved mix.wav" | "Approved stems"
    ) {
        return Err(HostRequestError::Denied);
    }
    use ndms_export::ExportFormat as Format;
    let format = match (request.format, request.depth) {
        (ExportFormat::Wav, ExportDepth::Pcm16) => Format::Wav16,
        (ExportFormat::Wav, ExportDepth::Pcm24) => Format::Wav24,
        (ExportFormat::Wav, ExportDepth::Float32) => Format::WavF32,
        (ExportFormat::Flac, ExportDepth::Pcm16) => Format::Flac16,
        (ExportFormat::Flac, _) => Format::Flac24,
        (ExportFormat::Mp3, _) => Format::Mp3,
    };
    let document = session.document();
    let tempo =
        TempoMap::from_manifest(document.manifest()).map_err(|_| HostRequestError::Failed)?;
    let start = tempo.beat_to_frame(request.start_beat, RATE);
    let end = tempo.beat_to_frame(request.start_beat + request.total_beats, RATE);
    let options = ExportOptions {
        format,
        sample_rate: RATE,
        range: Some(start..end),
        mp3_bitrate_kbps: request.bitrate_kbps,
        ..ExportOptions::default()
    };
    let cancel = AtomicBool::new(false);
    match request.kind {
        ExportKind::Master => {
            let destination = root.join(format!("mix.{}", format.extension()));
            let report = export_mix(document, &destination, &options, &cancel)
                .map_err(|_| HostRequestError::Failed)?;
            let file = std::fs::read(&destination).map_err(|_| HostRequestError::Failed)?;
            if report.frames != end - start || !file.starts_with(b"RIFF") || file.len() <= 44 {
                return Err(HostRequestError::Failed);
            }
            Ok(HostOutcome::ExportedMaster {
                receipt: "synthetic-mix".into(),
            })
        }
        ExportKind::Stems => {
            let report = export_stems(document, &root.join("stems"), &options, &cancel)
                .map_err(|_| HostRequestError::Failed)?;
            Ok(HostOutcome::ExportedStems {
                count: report.files.len() as u32,
            })
        }
    }
}
