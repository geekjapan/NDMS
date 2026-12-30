// SPDX-License-Identifier: AGPL-3.0-only

use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    mpsc::{self, Receiver, TryRecvError},
};

use eframe::egui::Context;
use ndms_engine::{EffectId, NodeId};
use ndms_media::Audio;
use ndms_project::PreparedAudio;
use ndms_session::{
    DeviceKind, EditPreview, PreparedSampleAssignment, PreparedSampleTarget, ProjectSession,
    SampleInstrumentKind, Stamp,
};

use crate::{
    Desktop,
    browser::AudioDrop,
    devices_editor::{self, EffectRequest, EffectTarget},
    files,
};

mod auto_shift;
pub(crate) mod rack_sample;
pub(crate) mod rhythm;
mod strata;
pub(super) use strata::{Capture, Take as StrataTake};

pub(super) struct Job {
    storing_loop: bool,
    rack_sample: Option<PreparedSampleTarget>,
    custom_sample: Option<ndms_session::DeviceId>,
    result: Receiver<Result<Completed, String>>,
}

enum SampleInput {
    Clip(ndms_session::ClipId),
    File(PathBuf),
}

enum Completed {
    Edit {
        expected: Stamp,
        applied_to: Option<(crate::playback::DeviceMeters, ndms_engine::EffectId)>,
        label: &'static str,
        edit: Box<EditPreview>,
    },
    Wave(PathBuf),
}

impl EffectTarget {
    /// Whether the target still names the rack or Rhythm that holds the requested child.
    fn is_parent(&self, session: &ProjectSession) -> bool {
        [DeviceKind::Audio, DeviceKind::Instrument]
            .into_iter()
            .any(|stage| session.device_id(self.track, stage, self.slot) == Some(self.device))
    }

    fn resolve(&self, session: &ProjectSession) -> Option<(EffectId, u32)> {
        let stage = if matches!(self.request, EffectRequest::LoadGrain(_)) {
            DeviceKind::Instrument
        } else {
            DeviceKind::Audio
        };
        if self.stamp != session.stamp()
            || session.device_id(self.track, stage, self.slot)? != self.device
        {
            return None;
        }
        let owner = devices_editor::node_id(session, self.track)?;
        let manifest = session.document().manifest();
        let row = match owner {
            NodeId::Track(index) => &manifest["tracks"][index],
            NodeId::Master => &manifest["master"],
        };
        let node = devices_editor::stage_values(row, stage).get(self.slot)?;
        if node["pluginId"].as_str().is_some_and(|id| !id.is_empty()) {
            return None;
        }
        let kind = devices_editor::builtin_kind(stage, node)?;
        let effect = EffectId {
            node: owner,
            slot: Some(self.slot),
        };
        Some((effect, u32::try_from(kind).ok()?))
    }
}

fn insert_row(session: &ProjectSession, effect: EffectId) -> &serde_json::Value {
    let manifest = session.document().manifest();
    let owner = match effect.node {
        NodeId::Track(index) => &manifest["tracks"][index],
        NodeId::Master => &manifest["master"],
    };
    &owner["devices"][effect.slot.unwrap_or_default()]
}

fn decode_sample(path: &Path) -> Result<PreparedAudio, String> {
    let input = ndms_import::decode_preview(path, usize::MAX, || false)
        .map_err(|error| error.to_string())?;
    PreparedAudio::stage(Arc::new(input.audio), input.metadata.channels)
        .map_err(|error| error.to_string())
}

/// The root that the file's name gives, or C4.
fn grain_root(path: &Path) -> u8 {
    path.file_name()
        .and_then(|name| name.to_str())
        .and_then(ndms_instruments::detect_root)
        .unwrap_or(60)
}

fn load_sample(assignment: PreparedSampleAssignment, path: &Path) -> Result<EditPreview, String> {
    assignment
        .prepare(decode_sample(path)?)
        .map(|(edit, _)| edit)
        .map_err(|error| error.to_string())
}

fn load_chamber_ir(
    assignment: PreparedSampleAssignment,
    path: &Path,
) -> Result<EditPreview, String> {
    if !path
        .metadata()
        .map_err(|error| error.to_string())?
        .is_file()
    {
        return Err("Choose a regular audio file.".into());
    }
    let source = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let input =
        ndms_import::decode_chamber_ir(source, PreparedAudio::MAX_VERIFIED_FRAMES, || false)
            .map_err(|error| error.to_string())?;
    let asset = PreparedAudio::stage_chamber_ir(
        Arc::new(input.audio),
        input.metadata.channels,
        input.right_input.map(Arc::new),
    )
    .map_err(|error| error.to_string())?;
    assignment
        .prepare(asset)
        .map(|(edit, _)| edit)
        .map_err(|error| error.to_string())
}

fn write_wave(path: &Path, audio: Audio, channels: u16) -> Result<(), String> {
    if audio.frames.is_empty() {
        return Err("The captured waveform is empty.".into());
    }
    let parent = path
        .parent()
        .ok_or("Choose a file in an existing folder.")?;
    let mut staged = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    audio
        .write_wav_to(staged.as_file_mut(), channels)
        .map_err(|error| error.to_string())?;
    staged
        .as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    staged
        .persist_noclobber(path)
        .map_err(|error| match error.error.kind() {
            std::io::ErrorKind::AlreadyExists => {
                "That file already exists. Choose a new name.".to_owned()
            }
            _ => error.error.to_string(),
        })?;
    Ok(())
}

impl Desktop {
    fn start_card_job(
        &mut self,
        ctx: &Context,
        storing_loop: bool,
        work: impl FnOnce() -> Result<Completed, String> + Send + 'static,
    ) -> Result<(), String> {
        let (sender, result) = mpsc::channel();
        let repaint = ctx.clone();
        std::thread::Builder::new()
            .name("ndms-device-file".into())
            .spawn(move || {
                let _ = sender.send(work());
                repaint.request_repaint();
            })
            .map_err(|error| error.to_string())?;
        self.card_job = Some(Job {
            result,
            storing_loop,
            rack_sample: None,
            custom_sample: None,
        });
        Ok(())
    }

    fn export_card_wave(
        &mut self,
        ctx: &Context,
        name: &str,
        channels: u16,
        prepare: impl FnOnce() -> Option<Audio> + Send + 'static,
    ) -> Result<(), String> {
        let Some(path) = files::choose_destination(
            "Export to a new WAV file",
            name.strip_suffix(".wav").unwrap_or(name),
            "wav",
            self.parent(),
        ) else {
            return Ok(());
        };
        self.start_card_job(ctx, false, move || {
            let audio = prepare().ok_or("The captured loop is no longer available.")?;
            write_wave(&path, audio, channels)?;
            Ok(Completed::Wave(path))
        })?;
        self.status("Exporting the waveform…");
        Ok(())
    }

    fn check_card_file_edit(&self) -> Result<(), String> {
        if self.modal.is_some()
            || self.exit_approved
            || self.pending_project_save.is_some()
            || self.recording.busy()
            || self.after_export.is_some()
            || self.freeze.is_some()
            || self.export.is_some()
        {
            return Err("Finish the current operation before editing a device.".into());
        }
        Ok(())
    }

    pub(super) fn begin_custom_sample(
        &mut self,
        ctx: &Context,
        stamp: Stamp,
        device: ndms_session::DeviceId,
        slot: u8,
        source: AudioDrop,
    ) -> Result<(), String> {
        self.check_card_file_edit()?;
        if self.card_job.is_some()
            || self.strata_capture.is_some()
            || self.browser.importing_audio()
        {
            return Err("Another audio file is still being processed.".into());
        }
        let session = &self
            .workspace
            .as_ref()
            .ok_or("The project has closed.")?
            .session;
        if stamp != session.stamp() {
            return Err(
                "The project changed. Open the current instrument before loading a sample.".into(),
            );
        }
        let clip = match &source {
            AudioDrop::Clip(drop) => Some(
                session
                    .prepare_clip_audio(drop.stamp, drop.clip)
                    .map_err(|error| error.to_string())?,
            ),
            _ => None,
        };
        let snapshot = session.command_snapshot();
        self.start_card_job(ctx, false, move || {
            let wav = match source {
                AudioDrop::Clip(_) => {
                    let audio =
                        clip.expect("captured above")().map_err(|error| error.to_string())?;
                    crate::custom_devices::import::sample(audio.path())?
                }
                AudioDrop::File(path) | AudioDrop::Library(path) => {
                    crate::custom_devices::import::sample(&path)?
                }
                AudioDrop::Factory(drop) if drop.stamp == stamp => {
                    let (mut audio, _) = drop.sound.render();
                    for frame in &mut audio.frames {
                        frame[0] = frame[0] * 0.5 + frame[1] * 0.5;
                    }
                    let mut wav = Vec::new();
                    audio
                        .write_wav_to(&mut wav, 1)
                        .map_err(|error| error.to_string())?;
                    wav
                }
                _ => {
                    return Err(
                        "Drop a sample from the current browser or a local audio file.".into(),
                    );
                }
            };
            let edit = snapshot
                .preview_custom_sample(device, slot, &wav)
                .map_err(|e| e.to_string())?;
            Ok(Completed::Edit {
                expected: stamp,
                applied_to: None,
                label: "instrument sample",
                edit: Box::new(edit),
            })
        })?;
        if let Some(job) = &mut self.card_job {
            job.custom_sample = Some(device);
        }
        self.status("Preparing the instrument sample…");
        Ok(())
    }

    fn rack_sample_target(
        &self,
        session: &ProjectSession,
        target: &PreparedSampleTarget,
    ) -> Result<Option<PreparedSampleTarget>, String> {
        if !matches!(
            target,
            PreparedSampleTarget::RackSamplerPopup { .. }
                | PreparedSampleTarget::RackChamber { .. }
        ) {
            return Ok(None);
        }
        if !self
            .device_editor
            .matches_rack_sample_popup(session, target)
        {
            return Err("The rack device changed. Select it again.".into());
        }
        Ok(Some(target.clone()))
    }

    fn begin_sample_drop(
        &mut self,
        ctx: &Context,
        stamp: Stamp,
        target: PreparedSampleTarget,
        input: SampleInput,
    ) -> Result<(), String> {
        self.check_card_file_edit()?;
        if self.card_job.is_some() || self.strata_capture.is_some() {
            return Err("Another device file is still being processed.".into());
        }
        let session = &self
            .workspace
            .as_ref()
            .ok_or("The project has closed.")?
            .session;
        let rack_sample = self.rack_sample_target(session, &target)?;
        let prepare: Box<dyn FnOnce() -> Result<EditPreview, String> + Send> = match input {
            SampleInput::Clip(clip) => {
                let prepare = session
                    .prepare_clip_sample(stamp, clip, target)
                    .map_err(|error| error.to_string())?;
                Box::new(move || prepare().map_err(|error| error.to_string()))
            }
            SampleInput::File(path) => {
                if self.browser.importing_audio() {
                    return Err("Another audio file is still being processed.".into());
                }
                // DeviceInsertService.cs:398-417
                let root = match &target {
                    PreparedSampleTarget::Instrument {
                        kind: SampleInstrumentKind::Grain,
                        ..
                    } => grain_root(&path),
                    _ => 60,
                };
                let assignment = session
                    .prepare_sample_assignment(stamp, target, root, "Sample 1")
                    .map_err(|error| error.to_string())?;
                Box::new(move || load_sample(assignment, &path))
            }
        };
        self.start_card_job(ctx, false, move || {
            let edit = prepare()?;
            Ok(Completed::Edit {
                expected: stamp,
                applied_to: None,
                label: "sample",
                edit: Box::new(edit),
            })
        })?;
        if let Some(job) = &mut self.card_job {
            job.rack_sample = rack_sample;
        }
        self.status("Preparing the sample…");
        Ok(())
    }

    fn begin_factory_sample(
        &mut self,
        ctx: &Context,
        drop: crate::browser::kit_samples::Drop,
    ) -> Result<(), String> {
        self.check_card_file_edit()?;
        if self.card_job.is_some()
            || self.strata_capture.is_some()
            || self.browser.importing_audio()
        {
            return Err("Another audio file is still being processed.".into());
        }
        let session = &self
            .workspace
            .as_ref()
            .ok_or("The project has closed.")?
            .session;
        let stamp = drop.source.stamp;
        let sound = drop.source.sound;
        let rack_sample = self.rack_sample_target(session, &drop.target)?;
        let assignment = session
            .prepare_sample_assignment(stamp, drop.target, sound.note(), "Sample 1")
            .map_err(|error| error.to_string())?;
        self.start_card_job(ctx, false, move || {
            let (edit, _) = assignment
                .prepare(sound.prepare()?)
                .map_err(|error| error.to_string())?;
            Ok(Completed::Edit {
                expected: stamp,
                applied_to: None,
                label: "factory sample",
                edit: Box::new(edit),
            })
        })?;
        if let Some(job) = &mut self.card_job {
            job.rack_sample = rack_sample;
        }
        self.status(format!("Preparing {}…", sound.name()));
        Ok(())
    }

    fn begin_chamber_ir(
        &mut self,
        ctx: &Context,
        stamp: Stamp,
        destination: PreparedSampleTarget,
        slot: usize,
        path: Option<PathBuf>,
    ) -> Result<(), String> {
        if self.card_job.is_some() || self.strata_capture.is_some() {
            return Err("Another device file is still being processed.".into());
        }
        let session = &self
            .workspace
            .as_ref()
            .ok_or("The project has closed.")?
            .session;
        if stamp != session.stamp() {
            return Err("The device changed. Select it again.".into());
        }
        let rack_sample = self.rack_sample_target(session, &destination)?;
        let Some(path) = path.or_else(|| {
            crate::chooser::FileDialog::new()
                .set_title("Load a Chamber impulse response")
                .add_filter("Audio", &["wav", "aif", "aiff", "flac", "mp3"])
                .pick_file()
        }) else {
            return Ok(());
        };
        // Keep the local filename out of the shareable project state.
        let name = format!("Sample {}", slot + 1);
        let assignment = session
            .prepare_sample_assignment(stamp, destination, 60, &name)
            .map_err(|error| error.to_string())?;
        self.start_card_job(ctx, false, move || {
            load_chamber_ir(assignment, &path).map(|edit| Completed::Edit {
                expected: stamp,
                applied_to: None,
                label: "Chamber impulse response",
                edit: Box::new(edit),
            })
        })?;
        if let Some(job) = &mut self.card_job {
            job.rack_sample = rack_sample;
        }
        self.status("Preparing the Chamber impulse response…");
        Ok(())
    }

    pub(super) fn card_request(
        &mut self,
        ctx: &Context,
        target: EffectTarget,
    ) -> Result<(), String> {
        self.check_card_file_edit()?;
        let session = &self
            .workspace
            .as_ref()
            .ok_or("The project has closed.")?
            .session;
        let is_parent = target.is_parent(session);
        if let EffectRequest::LoadRackIr(destination, path) = target.request {
            let PreparedSampleTarget::RackChamber { rack, slot, .. } = destination else {
                return Err("Select a rack Chamber effect.".into());
            };
            if target.device != rack || !is_parent {
                return Err("The rack changed. Select it again.".into());
            }
            return self.begin_chamber_ir(ctx, target.stamp, destination, slot, path);
        }
        if let EffectRequest::ExportChild(export) = target.request {
            if target.stamp != session.stamp() || !is_parent {
                return Err("The device changed. Select it again.".into());
            }
            self.check_card_job()?;
            return self.export_request(ctx, *export);
        }
        if let EffectRequest::RackStrata {
            target: strata,
            rack,
            bypassed,
            action,
        } = target.request
        {
            if target.stamp != session.stamp() || !is_parent {
                return Err("The rack changed. Select it again.".into());
            }
            let node = devices_editor::node_id(session, target.track)
                .ok_or("The rack changed. Select it again.")?;
            let slot = match rack {
                ndms_engine::RackAddress::Audio(slot) => Some(slot),
                _ => None,
            };
            let place = strata::Place {
                track: target.track,
                target: strata,
                effect: EffectId { node, slot },
                rack: Some(rack),
                bypassed,
            };
            return self.strata_action(ctx, target.stamp, place, action);
        }
        if let EffectRequest::MasterUtilityGain(gain) = target.request {
            if target.track != ndms_session::TrackId::MASTER
                || target.stamp != session.stamp()
                || session.master_audio_device_id(target.slot) != Some(target.device)
            {
                return Err("The device changed. Select it again.".into());
            }
            self.edit(ctx, |session| {
                session.set_master_utility_gain(target.stamp, target.device, gain)
            });
            return Ok(());
        }
        let (effect, kind) = target
            .resolve(session)
            .ok_or("The device changed. Select it again.")?;
        if let EffectRequest::DeviceAction(action) = &target.request {
            if kind == 15 {
                let place = strata::Place {
                    track: target.track,
                    target: target.device.into(),
                    effect,
                    rack: None,
                    bypassed: insert_row(session, effect)["bypassed"] == true,
                };
                return self.strata_action(ctx, target.stamp, place, *action);
            }
            self.playback
                .submit_card_action(session, effect, kind, *action)
                .map_err(str::to_owned)?;
            // Queue the meter reset against the current graph before editing Gain changes its stamp.
            if (kind, action.id) == (4, 1) {
                let row = insert_row(session, effect);
                if row["params"][0].as_f64().unwrap_or_default() == 0.0 {
                    return Ok(());
                }
                self.edit_device_commands(
                    ctx,
                    Some(target.stamp),
                    &[ndms_session::Command::SetDeviceParameter {
                        device: target.device,
                        index: 0,
                        value: 0.0,
                    }],
                    true,
                );
            }
            return Ok(());
        }
        self.check_card_job()?;
        match (kind, target.request) {
            (10, EffectRequest::LoadGrain(path)) => {
                let root = grain_root(&path);
                // The approved display label keeps local filenames out of shareable projects.
                let assignment = session
                    .prepare_sample_assignment(
                        target.stamp,
                        PreparedSampleTarget::Instrument {
                            track: target.track,
                            kind: SampleInstrumentKind::Grain,
                        },
                        root,
                        "Sample 1",
                    )
                    .map_err(|error| error.to_string())?;
                self.start_card_job(ctx, false, move || {
                    load_sample(assignment, &path).map(|edit| Completed::Edit {
                        expected: target.stamp,
                        applied_to: None,
                        label: "Grain sample",
                        edit: Box::new(edit),
                    })
                })?;
                self.status("Preparing the Grain sample…");
                Ok(())
            }
            (20, EffectRequest::LoadIr(path)) => self.begin_chamber_ir(
                ctx,
                target.stamp,
                PreparedSampleTarget::Chamber {
                    device: target.device,
                },
                target.slot,
                path,
            ),
            (15, export @ EffectRequest::ExportWave(..))
            | (15, export @ EffectRequest::ExportWavePrepared(..))
            | (22, export @ EffectRequest::ExportMono(..)) => self.export_request(ctx, export),
            _ => Err("The action is unavailable for this device.".into()),
        }
    }

    fn check_card_job(&self) -> Result<(), String> {
        if self.card_job.is_some() || self.strata_capture.is_some() {
            return Err("Another device file is still being processed.".into());
        }
        Ok(())
    }

    fn export_request(&mut self, ctx: &Context, export: EffectRequest) -> Result<(), String> {
        match export {
            EffectRequest::ExportWave(name, audio) => {
                self.export_card_wave(ctx, name, 2, move || Some(audio))
            }
            EffectRequest::ExportWavePrepared(name, prepare) => {
                self.export_card_wave(ctx, name, 2, prepare)
            }
            EffectRequest::ExportMono(name, sample_rate, samples) => {
                self.export_card_wave(ctx, name, 1, move || {
                    Some(Audio {
                        sample_rate,
                        frames: samples.into_iter().map(|sample| [sample; 2]).collect(),
                    })
                })
            }
            _ => Err("The action is unavailable for this device.".into()),
        }
    }

    pub(super) fn tick_card_job(&mut self, ctx: &Context) {
        if let Err(error) = self.begin_rhythm_sample(ctx, rhythm::choose) {
            self.error("Could not load the Rhythm sample", error);
        }
        if let Some(drop) = rack_sample::RackSample::take(ctx)
            && let Err(error) = self.begin_rack_sample(ctx, drop)
        {
            self.error("Could not load the rack sample", error);
        }
        if let Some(drop) = crate::browser::ClipSampleDrop::take(ctx)
            && let Err(error) = self.begin_sample_drop(
                ctx,
                drop.source.stamp,
                drop.target,
                SampleInput::Clip(drop.source.clip),
            )
        {
            self.error("Could not use the clip as a sample", error);
        }
        if let Some(drop) = devices_editor::SamplerFileDrop::take(ctx)
            && let Err(error) =
                self.begin_sample_drop(ctx, drop.stamp, drop.target, SampleInput::File(drop.path))
        {
            self.error("Could not load the Sampler file", error);
        }
        if let Some(drop) = crate::browser::kit_samples::Drop::take(ctx)
            && let Err(error) = self.begin_factory_sample(ctx, drop)
        {
            self.error("Could not use the factory sample", error);
        }
        let Some(job) = &self.card_job else { return };
        let result = match job.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("Device file processing stopped.".into()),
        };
        let (storing_loop, rack_sample, custom_sample) =
            self.card_job.take().map_or((false, None, None), |job| {
                (job.storing_loop, job.rack_sample, job.custom_sample)
            });
        match result {
            Ok(Completed::Wave(path)) => self.status(format!("Exported {}", path.display())),
            Ok(Completed::Edit {
                expected,
                edit,
                applied_to,
                label,
            }) => {
                let Some(workspace) = &mut self.workspace else {
                    return;
                };
                if workspace.session.stamp() != expected
                    || rack_sample.as_ref().is_some_and(|target| {
                        !self
                            .device_editor
                            .matches_rack_sample_popup(&workspace.session, target)
                    })
                    || self.recording.busy()
                    || self.pending_project_save.is_some()
                    || self.modal.is_some()
                {
                    self.error(
                        "Could not apply the device edit",
                        "The project changed while the audio was being prepared.",
                    );
                    return;
                }
                let live_tempo_changed = workspace.session.document().manifest()["transport"]["bpm"]
                    != edit.document().manifest()["transport"]["bpm"];
                let retained_strata = applied_to.filter(|(previous, _)| {
                    self.playback
                        .device_meters(&workspace.session)
                        .is_some_and(|active| active.same_processors(previous))
                });
                let change = match (live_tempo_changed, retained_strata) {
                    (true, Some((_, effect))) => crate::GraphChange::StrataTempo {
                        source: ndms_realtime::GraphStamp {
                            generation: expected.generation,
                            revision: expected.revision,
                        },
                        effect,
                    },
                    (true, None) => crate::GraphChange::Tempo,
                    (false, Some(_)) => crate::GraphChange::PreserveRender,
                    (false, None) => crate::GraphChange::Replace,
                };
                // These edits leave the chain around an open rack device as it is.
                let previous = (storing_loop || rack_sample.is_some())
                    .then(|| workspace.session.document_identity());
                let routing = (change == crate::GraphChange::Replace && self.playback.has_graph())
                    .then(|| crate::RoutingEdit::before(&workspace.session));
                if let Some(device) = custom_sample {
                    self.playback.custom_approvals().cover_own_edit(
                        &workspace.session,
                        device,
                        edit.document(),
                        crate::custom_devices::OwnEdit::Samples,
                    );
                }
                match workspace.session.commit_preview(*edit) {
                    Ok(after) => {
                        if let Some(previous) = previous {
                            self.device_editor
                                .finish_rack_sample_assignment(&workspace.session, &previous);
                        }
                        if after != expected {
                            let change = if routing.is_some_and(|before| {
                                before.morphing_inserts_only(&workspace.session)
                            }) {
                                crate::GraphChange::Routing
                            } else {
                                change
                            };
                            self.revision_changed_for_graph(ctx, change);
                        }
                        if storing_loop {
                            self.recording.strata_settled();
                        }
                        self.status(format!("Updated the {label}."));
                    }
                    Err(error) => self.error("Could not apply the device edit", error),
                }
            }
            Err(error) => self.error("Could not process the device file", error),
        }
    }
}

/// Interleaved float32 WAV with any channel count.
#[cfg(test)]
pub(crate) fn float_wav(channels: u16, sample_rate: u32, samples: &[f32]) -> Vec<u8> {
    let size = samples.len() as u32 * 4;
    let mut wav = b"RIFF".to_vec();
    wav.extend((size + 36).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x03\0");
    wav.extend(channels.to_le_bytes());
    wav.extend(sample_rate.to_le_bytes());
    wav.extend((sample_rate * u32::from(channels) * 4).to_le_bytes());
    wav.extend((channels * 4).to_le_bytes());
    wav.extend(b"\x20\0data");
    wav.extend(size.to_le_bytes());
    wav.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
    wav
}

#[cfg(test)]
mod tests;
