// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use ndms_remote::Fader;

pub(super) struct EventWatch {
    pub(super) listener: ListenerSession,
    pub(super) stamp: Stamp,
    playing: Option<bool>,
    next: Option<TransportEvent>,
    mix: Vec<(Fader, f64)>,
}

struct TransportEvent {
    playing: bool,
    beat: f64,
}

pub(super) fn has_transport_listener(inspection: &ScriptInspection) -> bool {
    inspection
        .listeners
        .iter()
        .any(|listener| matches!(listener.event.as_str(), "transportStart" | "transportStop"))
}

impl EventWatch {
    fn observe(&mut self, ctx: &Context, playing: bool, beat: f64) {
        if self
            .playing
            .replace(playing)
            .is_some_and(|previous| previous != playing)
        {
            self.listener.clear_preview();
            self.next = Some(TransportEvent { playing, beat });
            ctx.request_repaint();
        }
    }

    pub(super) fn show(
        &self,
        ui: &mut Ui,
        session: &ProjectSession,
        running: bool,
    ) -> Option<Intent> {
        let stop = ui
            .horizontal(|ui| {
                let stop = ui.add(theme::quiet_button("Stop event watch")).clicked();
                if running {
                    ui.spinner();
                }
                ui.label("Watching playback start and stop");
                stop
            })
            .inner;
        if let Some(preview) = self.listener.preview(session) {
            ui.label("Temporary project preview");
            if !self.mix.is_empty() {
                ui.label("Track volume and pan changes are live until playback stops.");
            }
            let tempo = &preview.manifest()["transport"]["bpm"];
            if tempo != &session.document().manifest()["transport"]["bpm"]
                && let Some(bpm) = tempo.as_f64()
            {
                ui.label(format!("Preview tempo {bpm} BPM"));
            }
        }
        stop.then_some(Intent::StopWatch)
    }
}

fn mix_changes(session: &ProjectSession, preview: &ProjectDocument) -> Vec<(Fader, f64)> {
    let mut changes = Vec::new();
    let tracks = &session.document().manifest()["tracks"];
    // Listener commands cannot insert, remove or reorder tracks.
    let Some(after) = preview.manifest()["tracks"].as_array() else {
        return changes;
    };
    if tracks.as_array().map(Vec::len) != Some(after.len()) {
        return changes;
    }
    for (index, track) in after.iter().enumerate() {
        let Some(id) = session.track_id(index) else {
            continue;
        };
        for (key, target) in [("volume", Fader::Volume(id)), ("pan", Fader::Pan(id))] {
            if track[key] != tracks[index][key]
                && let Some(value) = track[key].as_f64()
            {
                changes.push((target, value));
            }
        }
    }
    changes
}

impl ScriptPanel {
    pub(crate) fn mix_previews(&self, session: &ProjectSession) -> &[(Fader, f64)] {
        self.watch
            .as_ref()
            .filter(|watch| watch.listener.preview(session).is_some())
            .map_or(&[], |watch| watch.mix.as_slice())
    }

    pub(super) fn start_event_watch(&mut self, session: &ProjectSession) -> Result<(), String> {
        if self.busy() {
            return Err("A script or event watch is already running.".into());
        }
        let review = self.verified_review(session)?;
        let host = review
            .approval
            .as_ref()
            .ok_or("Approve these bytes first.")?;
        let inspection = review
            .inspection
            .as_ref()
            .filter(|inspection| has_transport_listener(inspection))
            .ok_or("Inspect an approved script with playback listeners first.")?;
        let listener = host
            .start_listeners(session, &review.bundle, inspection)
            .map_err(|error| error.to_string())?;
        self.watch = Some(EventWatch {
            listener,
            stamp: session.stamp(),
            playing: None,
            next: None,
            mix: Vec::new(),
        });
        Ok(())
    }

    pub(crate) fn stop_event_watch(&mut self) {
        if let Some(mut watch) = self.watch.take() {
            watch.listener.stop();
            self.feedback = None;
        }
    }

    pub(crate) fn poll_with_transport(
        &mut self,
        session: &mut ProjectSession,
        ctx: &Context,
        transport: ScriptTransport,
    ) {
        if let Some(watch) = &mut self.watch {
            watch.observe(ctx, transport.playing, transport.position_beats);
        }
        self.poll_run(session, ctx, transport);
        if self.pending.is_none()
            && let Some(watch) = &mut self.watch
            && let Some(event) = watch.next.take()
            && let Err(error) = self.run_event(session, ctx, event, transport)
        {
            self.revoke_review();
            self.feedback = Some(Err(error));
            ctx.request_repaint();
        }
    }

    fn run_event(
        &mut self,
        session: &ProjectSession,
        ctx: &Context,
        event: TransportEvent,
        transport: ScriptTransport,
    ) -> Result<(), String> {
        let review = self.verified_review(session)?;
        let host = review
            .approval
            .clone()
            .ok_or("Script approval was revoked.")?;
        let samples = review.share_samples.clone();
        let watch = self.watch.as_ref().ok_or("Event watch has stopped.")?;
        let name = if event.playing {
            "transportStart"
        } else {
            "transportStop"
        };
        if let Some(run) = watch
            .listener
            .prepare_event(
                &host,
                session,
                name,
                serde_json::json!({"beat": event.beat}),
            )
            .map_err(|error| error.to_string())?
        {
            self.feedback = None;
            self.pending = Some(Pending::spawn(
                session,
                ctx,
                host,
                run.with_transport(session, transport)
                    .and_then(|run| samples::attach(run, samples.as_ref()))
                    .map_err(|error| error.to_string())?,
                watch.listener.cancellation().clone(),
                Purpose::Event,
                super::RunInputs::default(),
            )?);
            ctx.request_repaint();
        }
        Ok(())
    }

    pub(super) fn finish_event(
        &mut self,
        session: &mut ProjectSession,
        result: Result<StagedRun, String>,
    ) -> bool {
        let Some(watch) = &self.watch else {
            return false;
        };
        if watch.next.is_some() {
            return false;
        }
        let before = session.stamp();
        let result = result.and_then(|staged| {
            let host = self
                .verified_review(session)?
                .approval
                .clone()
                .ok_or("Script approval was revoked.")?;
            let watch = self.watch.as_mut().ok_or("Event watch has stopped.")?;
            let outcome = watch
                .listener
                .apply_event(&host, session, staged)
                .map_err(|error| error.to_string())?;
            if watch.playing == Some(false) {
                watch.listener.clear_preview();
            }
            watch.mix = watch
                .listener
                .preview(session)
                .map(|preview| mix_changes(session, preview))
                .unwrap_or_default();
            watch.stamp = session.stamp();
            Ok(Completion {
                outcome,
                edited: session.stamp() != before,
            })
        });
        if result.is_err() {
            self.stop_event_watch();
        }
        self.feedback = Some(result);
        session.stamp() != before
    }
}
