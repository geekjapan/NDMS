// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::mpsc;

use eframe::egui::{self, Context};
use ndms_mcp::{HostAction, HostRequest, HostRequestError, PreparedSampleLoad, SampleDestination};
use ndms_session::{ProjectSession, SampleInstrumentKind};

use crate::analysis::AnalysisPanel;

#[derive(Default)]
pub(super) struct Reviews {
    pending: Option<HostRequest>,
    staging: Option<Staging>,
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

impl Reviews {
    pub(super) fn submit(
        &mut self,
        request: HostRequest,
        analysis: &AnalysisPanel,
        session: &ProjectSession,
    ) {
        let HostAction::SampleLoad(action) = request.action() else {
            request.finish(Err(HostRequestError::Unavailable), session.stamp());
            return;
        };
        if self.pending.is_some()
            || self.staging.is_some()
            || analysis
                .mcp_sample_candidate(&action.reference)
                .is_none_or(|sample| {
                    sample.right_input.is_some()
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
        analysis: &AnalysisPanel,
        session: &mut ProjectSession,
        recording_busy: bool,
        beat: f64,
    ) -> (bool, bool) {
        let stamp = session.stamp();
        if let Some(staging) = self.staging.take() {
            let authorized =
                !recording_busy && analysis.mcp_sample_candidate(&staging.reference).is_some();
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
        let Some(candidate) = analysis.mcp_sample_candidate(&action.reference) else {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return (true, false);
        };
        let detected_root = candidate.detected_root;
        let root = detected_root
            .filter(|_| action.detect_root)
            .unwrap_or(action.root);
        let target = destination(session, action.destination);
        let response = egui::Modal::new("mcp-sample-approval".into()).show(ctx, |ui| {
            ui.set_width(390.);
            ui.heading("Load a sample for the local MCP client?");
            ui.label(&candidate.name);
            if matches!(
                action.destination,
                SampleDestination::SessionAudioSlot { .. }
            ) {
                let seconds =
                    candidate.audio.frames.len() as f64 / f64::from(candidate.audio.sample_rate);
                ui.label(format!("{} · {:.3} s", action.display_name, seconds));
                ui.label(target);
                ui.small("If the slot already contains audio, this replaces its source.");
            } else if matches!(action.destination, SampleDestination::Chamber { .. }) {
                ui.label(target);
                ui.small("This selects the sample as the Chamber impulse response.");
            } else {
                ui.label(format!("{target} · MIDI root {root}"));
            }
            ui.horizontal(|ui| {
                if ui.button("Load sample").clicked() {
                    Some(true)
                } else if ui.button("Decline").clicked() {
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
                let Ok(work) = request.prepare_sample_load_at(session, detected_root, beat) else {
                    return (true, false);
                };
                let (sender, result) = mpsc::channel();
                if std::thread::Builder::new()
                    .name("ndms-mcp-sample".into())
                    .spawn(move || {
                        if work.is_cancelled() {
                            work.reject(HostRequestError::Disconnected);
                        } else if let Ok(asset) = candidate.prepare() {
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
