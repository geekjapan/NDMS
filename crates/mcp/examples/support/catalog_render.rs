// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::File;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use ndms_engine::{BuiltinDeviceAction, BuiltinDeviceOutcome, Renderer};
use ndms_export::{ExportOptions, export_mix, export_stems};
use ndms_mcp::{
    DeviceActionReadback, DeviceActionRequest, DeviceActionTarget, ExportDepth, ExportFormat,
    ExportKind, ExportRequest, HostAction, HostOutcome, HostRequest, HostRequestError,
    RecorderAction, SessionAction, SessionRuntimeView, SessionSlotState, SessionSlotView,
};
use ndms_session::{ProjectSession, Stamp};
use ndms_transport::TempoMap;

const RATE: u32 = 48_000;

pub struct Owner {
    exports: tempfile::TempDir,
    session: Option<(Stamp, Renderer)>,
}

impl Owner {
    pub fn new() -> std::io::Result<Self> {
        Ok(Self {
            exports: tempfile::tempdir()?,
            session: None,
        })
    }

    pub fn apply(&mut self, project: &mut ProjectSession, request: HostRequest) {
        let stamp = project.stamp();
        if request.is_cancelled() || stamp != request.expected_stamp() {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return;
        }
        match request.action() {
            HostAction::DeviceAction(action) => {
                let outcome = restart_arp(project, *action);
                request.finish_device_action(project, outcome);
            }
            HostAction::Export(action) => {
                let outcome = export(project, action, self.exports.path());
                request.finish(outcome, stamp);
            }
            HostAction::Session(action) => {
                let outcome = self
                    .renderer(project)
                    .and_then(|renderer| run_session(project, renderer, *action));
                request.finish(outcome, stamp);
            }
            HostAction::Recorder(RecorderAction::CaptureScene { .. }) => {
                let active = self
                    .view(project)
                    .active_slots
                    .into_iter()
                    .filter(|slot| slot.state == SessionSlotState::Playing)
                    .map(|slot| (slot.track, slot.scene))
                    .collect();
                let _ = request.commit_scene_capture(project, active);
            }
            _ => request.finish(Err(HostRequestError::Unavailable), stamp),
        }
    }

    fn renderer(&mut self, project: &ProjectSession) -> Result<&mut Renderer, HostRequestError> {
        let stamp = project.stamp();
        if self
            .session
            .as_ref()
            .is_none_or(|(current, _)| *current != stamp)
        {
            let mut renderer = Renderer::prepare(project.document(), RATE)
                .map_err(|_| HostRequestError::Failed)?;
            step(&mut renderer)?;
            self.session = Some((stamp, renderer));
        }
        Ok(&mut self.session.as_mut().expect("prepared Session renderer").1)
    }

    pub fn view(&self, project: &ProjectSession) -> SessionRuntimeView {
        let stamp = project.stamp();
        let mut view = SessionRuntimeView {
            stamp,
            position_beats: 0.,
            active_slots: vec![],
        };
        if let Some((_, renderer)) = self
            .session
            .as_ref()
            .filter(|(current, _)| *current == stamp)
        {
            view.position_beats = renderer.session_beat();
            for index in 0..renderer.session_track_count() {
                let Some(track) = project.track_id(index) else {
                    continue;
                };
                let active = renderer.active_slot(index);
                if let Some(scene) = active {
                    view.active_slots.push(SessionSlotView {
                        track,
                        scene,
                        state: SessionSlotState::Playing,
                        position_beats: renderer.active_slot_position(index).unwrap_or(0.),
                    });
                }
                if let Some(scene) = renderer
                    .pending_slot(index)
                    .filter(|scene| Some(*scene) != active)
                {
                    view.active_slots.push(SessionSlotView {
                        track,
                        scene,
                        state: SessionSlotState::Queued,
                        position_beats: 0.,
                    });
                }
            }
        }
        view
    }
}

fn step(renderer: &mut Renderer) -> Result<(), HostRequestError> {
    renderer
        .process_offline(&mut [[0.; 2]; 64])
        .map_err(|_| HostRequestError::Failed)
}

fn run_session(
    project: &ProjectSession,
    renderer: &mut Renderer,
    action: SessionAction,
) -> Result<HostOutcome, HostRequestError> {
    let index = |track| {
        project
            .track_index(track)
            .ok_or(HostRequestError::Unavailable)
    };
    let applied = match action {
        SessionAction::LaunchScene { scene } => renderer.queue_scene(scene).map(|_| ()),
        SessionAction::LaunchSlot {
            track,
            scene,
            velocity,
        } => renderer
            .queue_slot_with_velocity(index(track)?, scene, velocity, true)
            .map(|_| ()),
        SessionAction::ReleaseSlot { track, scene } => {
            renderer.release_slot(index(track)?, scene).map(|_| ())
        }
        SessionAction::StopSlot { track } => renderer.stop_slot(index(track)?).map(|_| ()),
        SessionAction::StopScene { scene } => renderer.stop_scene(scene).map(|_| ()),
        SessionAction::StopAll => renderer.stop_all_session().map(|_| ()),
        SessionAction::CancelScene { scene } => {
            return Ok(HostOutcome::SessionCancelled(
                renderer.cancel_scene_row(scene),
            ));
        }
        SessionAction::CancelSlot { track, scene } => {
            return Ok(HostOutcome::SessionCancelled(
                renderer.cancel_slot_if_pending(index(track)?, scene),
            ));
        }
        SessionAction::BackToArrangement { track: Some(track) } => {
            renderer.return_track_to_arrangement(index(track)?)
        }
        SessionAction::BackToArrangement { track: None } => {
            renderer.return_to_arrangement();
            Ok(())
        }
    };
    applied.map_err(|_| HostRequestError::Unavailable)?;
    step(renderer)?;
    Ok(HostOutcome::SessionDone)
}

fn restart_arp(
    session: &ProjectSession,
    request: DeviceActionRequest,
) -> Result<DeviceActionReadback, HostRequestError> {
    let Ok(DeviceActionTarget::RestartArp { track, slot }) = request.target(session) else {
        return Err(HostRequestError::Unavailable);
    };
    let mut renderer =
        Renderer::prepare(session.document(), RATE).map_err(|_| HostRequestError::Failed)?;
    match renderer.run_builtin_device_action(BuiltinDeviceAction::RestartArp { track, slot }) {
        BuiltinDeviceOutcome::Applied => Ok(DeviceActionReadback::State { live: false }),
        _ => Err(HostRequestError::Unavailable),
    }
}

fn export(
    session: &ProjectSession,
    request: &ExportRequest,
    directory: &Path,
) -> Result<HostOutcome, HostRequestError> {
    use ndms_export::ExportFormat::{Wav16, Wav24, WavF32};
    let format = match (request.format, request.depth) {
        (ExportFormat::Wav, ExportDepth::Pcm16) => Wav16,
        (ExportFormat::Wav, ExportDepth::Pcm24) => Wav24,
        (ExportFormat::Wav, ExportDepth::Float32) => WavF32,
        _ => return Err(HostRequestError::Unavailable),
    };
    let doc = session.document();
    let tempo = TempoMap::from_manifest(doc.manifest()).map_err(|_| HostRequestError::Failed)?;
    let start = tempo.beat_to_frame(request.start_beat, RATE);
    let end = tempo.beat_to_frame(request.start_beat + request.total_beats, RATE);
    let options = ExportOptions {
        format,
        range: Some(start..end),
        ..ExportOptions::default()
    };
    let cancel = AtomicBool::new(false);
    let report = match request.kind {
        ExportKind::Master => export_mix(
            doc,
            &directory.join("fixture-master.wav"),
            &options,
            &cancel,
        ),
        ExportKind::Stems => export_stems(doc, &directory.join("fixture-stems"), &options, &cancel),
    }
    .map_err(|_| HostRequestError::Failed)?;
    for path in &report.files {
        let file = File::open(path).map_err(|_| HostRequestError::Failed)?;
        let wav = ndms_media::WavReader::open(file).map_err(|_| HostRequestError::Failed)?;
        if (wav.sample_rate(), wav.len() as u64, wav.channels()) != (RATE, end - start, 2) {
            return Err(HostRequestError::Failed);
        }
    }
    match request.kind {
        ExportKind::Master => Ok(HostOutcome::ExportedMaster {
            receipt: report
                .files
                .first()
                .and_then(|path| path.file_name())
                .and_then(|name| name.to_str())
                .ok_or(HostRequestError::Failed)?
                .to_owned(),
        }),
        ExportKind::Stems => Ok(HostOutcome::ExportedStems {
            count: u32::try_from(report.files.len()).map_err(|_| HostRequestError::Failed)?,
        }),
    }
}
