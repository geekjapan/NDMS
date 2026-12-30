// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, mpsc};

use crate::settings::loc;

use eframe::egui::{self, Context};
use ndms_mcp::{HostAction, HostRequest, HostRequestError, PreparedSampleLoad, SampleDestination};
use ndms_project::PreparedAudio;
use ndms_session::{ProjectSession, SampleInstrumentKind};

use crate::{
    analysis::{AnalysisPanel, SampleCandidate},
    browser::{BrowserState, SharedFile},
};

/// The samples that a client may ask to load: the reviewed candidates, or the shared folders.
#[derive(Clone, Copy)]
pub(super) struct Shared<'a> {
    analysis: &'a AnalysisPanel,
    browser: &'a BrowserState,
}

impl<'a> Shared<'a> {
    pub(super) fn new(analysis: &'a AnalysisPanel, browser: &'a BrowserState) -> Self {
        Self { analysis, browser }
    }

    pub(super) fn find(self, reference: &str) -> Option<Sample> {
        if self.analysis.mcp_folder_requests() {
            return self
                .browser
                .shared_file(reference)
                .cloned()
                .map(Sample::File);
        }
        self.analysis
            .mcp_sample_candidate(reference)
            .map(Sample::Decoded)
    }

    pub(super) fn has(self, reference: &str) -> bool {
        self.find(reference).is_some()
    }
}

pub(super) enum Sample {
    Decoded(Arc<SampleCandidate>),
    /// Read on a worker after the owner approved it.
    File(SharedFile),
}

impl Sample {
    pub(super) fn name(&self) -> &str {
        match self {
            Self::Decoded(sample) => &sample.name,
            Self::File(file) => file.name(),
        }
    }

    fn seconds(&self) -> f64 {
        match self {
            Self::Decoded(sample) => {
                sample.audio.frames.len() as f64 / f64::from(sample.audio.sample_rate)
            }
            Self::File(file) => file.duration,
        }
    }

    fn detected_root(&self) -> Option<u8> {
        match self {
            Self::Decoded(sample) => sample.detected_root,
            Self::File(file) => ndms_instruments::detect_root(file.name()),
        }
    }

    fn prepare(self, chamber: bool, cancelled: impl Fn() -> bool) -> Option<PreparedAudio> {
        const MAX_FRAMES: usize = PreparedAudio::MAX_VERIFIED_FRAMES;
        match self {
            Self::Decoded(sample) => sample.prepare(),
            Self::File(file) if chamber => {
                let input =
                    ndms_import::decode_chamber_ir(file.open().ok()?, MAX_FRAMES, cancelled)
                        .ok()?;
                PreparedAudio::stage_chamber_ir(
                    Arc::new(input.audio),
                    input.metadata.channels,
                    input.right_input.map(Arc::new),
                )
            }
            Self::File(file) => {
                let (audio, channels) =
                    ndms_import::decode_import(file.open().ok()?, MAX_FRAMES).ok()?;
                PreparedAudio::stage(Arc::new(audio), channels)
            }
        }
        .ok()
    }
}

#[derive(Default)]
pub(super) struct Reviews {
    pending: Option<HostRequest>,
    staging: Option<Staging>,
    sharing_error: Option<&'static str>,
}

struct Staging {
    reference: String,
    result: mpsc::Receiver<PreparedSampleLoad>,
}

fn instrument_name(kind: SampleInstrumentKind) -> &'static str {
    match kind {
        SampleInstrumentKind::Sampler => "Sampler",
        SampleInstrumentKind::Grain => "Grain",
    }
}

fn destination(session: &ProjectSession, target: SampleDestination) -> String {
    let track_name = |track| {
        session
            .track_index(track)
            .and_then(|index| session.document().manifest()["tracks"][index]["name"].as_str())
            .unwrap_or("Unknown track")
    };
    match target {
        SampleDestination::Chamber { track, index } => format!(
            "Chamber impulse response on {} · device {}",
            if track == ndms_session::TrackId::MASTER {
                "Master"
            } else {
                track_name(track)
            },
            index.saturating_add(1)
        ),
        SampleDestination::SessionAudioSlot { track, scene } => {
            format!("{} · Session scene {}", track_name(track), scene + 1)
        }
        SampleDestination::NewTrack(kind) => format!("New {} track", instrument_name(kind)),
        SampleDestination::Instrument { track, kind } => {
            format!("{} on {}", instrument_name(kind), track_name(track))
        }
        SampleDestination::MosaicZone { track, .. } => {
            format!("New Mosaic zone on {}", track_name(track))
        }
        SampleDestination::RhythmVoice { track, voice } => {
            format!("Rhythm voice {} on {}", voice + 1, track_name(track))
        }
        SampleDestination::RackChain { track, chain } => {
            format!(
                "Sampler on {} · chain {}",
                track_name(track),
                chain.saturating_add(1)
            )
        }
    }
}

impl super::Grants {
    pub(crate) fn sample_sharing(
        &mut self,
        ui: &mut egui::Ui,
        server: &mut ndms_mcp::McpServer,
        session: &ProjectSession,
    ) {
        let mut first = true;
        for (index, row) in session.document().manifest()["tracks"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let Some(track) = session.track_id(index) else {
                continue;
            };
            let Some((kind, mut shared)) = server.prepared_sample_sharing(session, track) else {
                continue;
            };
            if first {
                ui.small(loc("Share the current sample's duration, format, sound boundaries and the root note in its name. This enables edits in seconds, trimming and zero snapping. File names and paths stay private."));
                first = false;
            }
            let name = row["name"].as_str().unwrap_or("Untitled");
            let label = format!(
                "Share {} on track {} · {name}",
                instrument_name(kind),
                index + 1
            );
            ui.push_id((track, session.stamp().revision), |ui| {
                if ui.checkbox(&mut shared, label).changed() {
                    self.samples.sharing_error =
                        server.share_prepared_sample(session, track, shared).err();
                }
            });
        }
        if let Some(error) = self.samples.sharing_error {
            ui.colored_label(crate::theme::role("Danger"), error);
        }
    }
}

impl Reviews {
    pub(super) fn submit(
        &mut self,
        request: HostRequest,
        shared: Shared<'_>,
        session: &ProjectSession,
    ) {
        let HostAction::SampleLoad(action) = request.action() else {
            request.finish(Err(HostRequestError::Unavailable), session.stamp());
            return;
        };
        if self.pending.is_some()
            || self.staging.is_some()
            || shared.find(&action.reference).is_none_or(|sample| {
                matches!(sample, Sample::Decoded(sample) if sample.channels > 2)
                    && !matches!(action.destination, SampleDestination::Chamber { .. })
            })
        {
            request.finish(Err(HostRequestError::Unavailable), session.stamp());
        } else {
            self.pending = Some(request);
        }
    }

    pub(super) fn show(
        &mut self,
        ctx: &Context,
        shared: Shared<'_>,
        session: &mut ProjectSession,
        recording_busy: bool,
        beat: f64,
    ) -> (bool, bool) {
        let stamp = session.stamp();
        if let Some(staging) = self.staging.take() {
            let authorized = !recording_busy && shared.has(&staging.reference);
            return match staging.result.try_recv() {
                Ok(edit) if authorized => {
                    let changed = edit
                        .commit(session)
                        .is_ok_and(|new_stamp| new_stamp != stamp);
                    (true, changed)
                }
                Ok(edit) => {
                    edit.reject(HostRequestError::Disconnected);
                    (true, false)
                }
                Err(mpsc::TryRecvError::Empty) if authorized => {
                    self.staging = Some(staging);
                    (true, false)
                }
                Err(_) => (true, false),
            };
        }
        let Some(request) = self.pending.take() else {
            return (false, false);
        };
        if request.is_cancelled() || request.expected_stamp() != stamp || recording_busy {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return (true, false);
        }
        let HostAction::SampleLoad(action) = request.action() else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return (true, false);
        };
        let Some(candidate) = shared.find(&action.reference) else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return (true, false);
        };
        let detected_root = candidate.detected_root();
        let root = detected_root
            .filter(|_| action.detect_root)
            .unwrap_or(action.root);
        let target = destination(session, action.destination);
        let response = egui::Modal::new("mcp-sample-approval".into()).show(ctx, |ui| {
            ui.set_width(390.);
            ui.heading(loc("Load a sample for the local MCP client?"));
            ui.label(candidate.name());
            if matches!(
                action.destination,
                SampleDestination::SessionAudioSlot { .. }
            ) {
                ui.label(format!(
                    "{} · {:.3} s",
                    action.display_name,
                    candidate.seconds()
                ));
                ui.label(target);
                ui.small(loc(
                    "If the slot already contains audio, this replaces its source.",
                ));
            } else if matches!(action.destination, SampleDestination::Chamber { .. }) {
                ui.label(target);
                ui.small(loc(
                    "This selects the sample as the Chamber impulse response.",
                ));
            } else {
                ui.label(format!("{target} · MIDI root {root}"));
            }
            ui.horizontal(|ui| {
                if ui.button(loc("Load sample")).clicked() {
                    Some(true)
                } else if ui.button(loc("Decline")).clicked() {
                    Some(false)
                } else {
                    None
                }
            })
            .inner
        });
        match response.inner {
            Some(true) => {
                let reference = action.reference.clone();
                let chamber = matches!(action.destination, SampleDestination::Chamber { .. });
                let Ok(work) = request.prepare_sample_load_at(session, detected_root, beat) else {
                    return (true, false);
                };
                let (sender, result) = mpsc::channel();
                if std::thread::Builder::new()
                    .name("ndms-mcp-sample".into())
                    .spawn(move || {
                        if work.is_cancelled() {
                            work.reject(HostRequestError::Disconnected);
                        } else if let Some(asset) =
                            candidate.prepare(chamber, || work.is_cancelled())
                        {
                            if let Ok(edit) = work.prepare(asset) {
                                let _ = sender.send(edit);
                            }
                        } else {
                            work.reject(HostRequestError::Failed);
                        }
                    })
                    .is_ok()
                {
                    self.staging = Some(Staging { reference, result });
                }
            }
            Some(false) => request.finish(Err(HostRequestError::Denied), stamp),
            None if response.should_close() => request.finish(Err(HostRequestError::Denied), stamp),
            None => self.pending = Some(request),
        }
        (true, false)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::Arc,
        thread,
        time::{Duration, Instant},
    };

    use eframe::egui::{
        CentralPanel, Event, RawInput,
        accesskit::{Action, ActionRequest},
    };
    use ndms_project::{PreparedAudio, ProjectDocument};
    use ndms_session::PreparedSampleTarget;
    use serde_json::json;

    use super::*;
    use crate::mcp_host::appearance::http_tests::{call, result, start};

    fn toggle(app: &mut crate::Desktop, ctx: &Context, label: &str) {
        let mut frame = |events| {
            app.sync_mcp_grants().unwrap();
            ctx.run(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        let server = app.mcp.server.as_mut().unwrap();
                        app.analysis.mcp_sharing(ui, server, &mut app.browser);
                        app.mcp.host.sample_sharing(
                            ui,
                            server,
                            &app.workspace.as_ref().unwrap().session,
                        );
                    });
                },
            )
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        let target = loop {
            if let Some(target) = frame(vec![])
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .find_map(|(id, node)| (node.label() == Some(label)).then_some(id))
            {
                break target;
            }
            assert!(Instant::now() < deadline, "Missing {label}");
            thread::sleep(Duration::from_millis(5));
        };
        frame(vec![Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target,
            data: None,
        })]);
    }

    #[test]
    fn selected_long_sample_reaches_the_approved_instrument_and_survives_undo_redo_and_save() {
        let fixture = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut app = start(
            &ctx,
            fixture.path(),
            "instruments,devices,library",
            ProjectDocument::new(),
        );
        let source = fixture.path().join("private-tone_F#3.wav");
        ndms_media::Audio {
            sample_rate: 8000,
            frames: (0..32 * 8000)
                .map(|i| [(i as f32 * std::f32::consts::TAU * 220. / 8000.).sin() * 0.25; 2])
                .collect(),
        }
        .write_wav(&source)
        .unwrap();
        app.analysis.prepare_mcp_samples(&ctx, vec![source.clone()]);
        toggle(&mut app, &ctx, "Share candidates");
        let catalog = result(&call(&mut app, &ctx, "search_samples", json!({}), |_| {}));
        let reference = &catalog["samples"][0]["path"];
        assert!(reference.as_str().unwrap().starts_with("ndms-sample:"));
        assert!(!catalog.to_string().contains("private-tone"));
        toggle(&mut app, &ctx, "Review approved sample loading requests");
        toggle(
            &mut app,
            &ctx,
            "Share metadata for approved instrument samples, including detected root notes",
        );
        let mut approved = 0;
        let track = result(&call(
            &mut app,
            &ctx,
            "add_sampler_track",
            json!({"path":reference,"detectRoot":true}),
            |app| {
                let mut frame = |events| {
                    ctx.run(
                        RawInput {
                            events,
                            ..Default::default()
                        },
                        |ctx| app.mcp_reviews(ctx),
                    )
                };
                if let Some(target) = frame(vec![])
                    .platform_output
                    .accesskit_update
                    .unwrap()
                    .nodes
                    .into_iter()
                    .find_map(|(id, node)| (node.label() == Some("Load sample")).then_some(id))
                {
                    approved += 1;
                    frame(vec![Event::AccessKitActionRequest(ActionRequest {
                        action: Action::Click,
                        target,
                        data: None,
                    })]);
                }
            },
        ));
        assert_eq!(approved, 1);
        let info = result(&call(
            &mut app,
            &ctx,
            "get_sampler_info",
            json!({"trackId":track}),
            |_| {},
        ));
        assert_eq!(info["rootNote"], 54, "{info}");
        assert_eq!(info["frames"], 32 * 8000, "{info}");
        assert!(!info.to_string().contains("private-tone"));
        let session = &mut app.workspace.as_mut().unwrap().session;
        let track = session.document().manifest()["tracks"][0].clone();
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest()["tracks"], json!([]));
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest()["tracks"][0], track);
        let bundle = fixture.path().join("Sampler.nota");
        ndms_storage::save_as(session.document(), &bundle).unwrap();
        let reopened = ProjectDocument::open(&bundle).unwrap();
        assert_eq!(
            reopened.manifest()["tracks"][0]["instrument"]["sampler"]["rootNote"],
            54
        );
        assert_eq!(
            ndms_media::Audio::read(&source).unwrap().frames.len(),
            32 * 8000
        );
    }

    #[test]
    fn desktop_sampler_sharing_needs_both_checkboxes_and_is_not_saved() {
        let fixture = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut app = start(
            &ctx,
            fixture.path(),
            "instruments,devices",
            ProjectDocument::new(),
        );
        let asset = PreparedAudio::stage(
            Arc::new(ndms_media::Audio {
                sample_rate: 8000,
                frames: vec![[0.25; 2]; 8000],
            }),
            1,
        )
        .unwrap();
        let session = &mut app.workspace.as_mut().unwrap().session;
        let (_, track) = session
            .assign_prepared_sample(
                session.stamp(),
                PreparedSampleTarget::NewTrack {
                    name: "Synthetic".into(),
                    kind: SampleInstrumentKind::Sampler,
                },
                asset.clone(),
                48,
                "Sample 1",
            )
            .unwrap();
        let device = json!({"track":track,"chain":"instrument"});
        let read = |app: &mut crate::Desktop| {
            result(&call(
                app,
                &ctx,
                "get_device_state",
                json!({"device":device}),
                |_| {},
            ))
        };
        let metadata =
            "Share metadata for approved instrument samples, including detected root notes";
        let checkbox = "Share Sampler on track 1 · Synthetic";
        assert_eq!(read(&mut app)["readouts"]["hasSample"], false);
        toggle(&mut app, &ctx, metadata);
        assert_eq!(read(&mut app)["readouts"]["hasSample"], false);
        toggle(&mut app, &ctx, checkbox);
        assert_eq!(read(&mut app)["readouts"]["durationSec"], 1.);
        let reply = call(
            &mut app,
            &ctx,
            "set_device_params",
            json!({"device":device,
            "values":{"startSec":0.25,"endSec":0.75,"root":"D4","gainDb":-12}}),
            |_| {},
        );
        assert_eq!(result(&reply)["readouts"], read(&mut app)["readouts"]);
        toggle(&mut app, &ctx, checkbox);
        assert_eq!(read(&mut app)["readouts"]["hasSample"], false);
        toggle(&mut app, &ctx, checkbox);
        assert_eq!(read(&mut app)["readouts"]["values"]["startSec"], 0.25);

        let path = fixture.path().join("Synthetic.nota");
        let session = &mut app.workspace.as_mut().unwrap().session;
        ndms_storage::save_as(session.document(), &path).unwrap();
        session.replace(ProjectDocument::open(&path).unwrap());
        let track = session.track_id(0).unwrap();
        let reopened = result(&call(
            &mut app,
            &ctx,
            "get_device_state",
            json!({"device":{"track":track,"chain":"instrument"},"raw":true}),
            |_| {},
        ));
        assert_eq!(reopened["readouts"]["hasSample"], false);
        assert_eq!(reopened["readouts"]["values"]["rootMidi"], 62);
        assert_eq!(reopened["readouts"]["values"]["gainDb"], -12.);
        assert_eq!(reopened["parameters"][4]["value"], 0.25);
        assert_eq!(reopened["parameters"][5]["value"], 0.75);
        app.stop_mcp();
    }
}
