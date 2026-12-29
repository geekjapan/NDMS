// SPDX-License-Identifier: AGPL-3.0-only

use std::time::{Duration, Instant};

use eframe::egui::Context;
use ndms_effects::{DeviceAction, EffectObserver, StrataStatus};
use ndms_session::{DeviceId, Stamp, StrataLayerEdit};

use super::{Completed, EffectTarget};
use crate::Desktop;

pub(crate) struct Capture {
    stamp: Stamp,
    device: DeviceId,
    effect: ndms_engine::EffectId,
    request: ndms_realtime::SessionRequestId,
    observer: EffectObserver,
    before: StrataStatus,
    first_pass: bool,
    meters: crate::playback::DeviceMeters,
    stalled_since: Option<Instant>,
}

impl Desktop {
    pub(crate) fn strata_busy(&self) -> bool {
        self.strata_capture.is_some() || self.card_job.as_ref().is_some_and(|job| job.storing_loop)
    }

    pub(super) fn strata_action(
        &mut self,
        ctx: &Context,
        target: &EffectTarget,
        track: usize,
        action: DeviceAction,
    ) -> Result<(), String> {
        if !ndms_effects::accepts_live_action(15, action) {
            return Err("Invalid Strata action.".into());
        }
        let session = &self
            .workspace
            .as_ref()
            .ok_or("The project has closed.")?
            .session;
        let expected = target.stamp;
        let device = target.device;
        if self.card_job.is_some()
            || self.strata_capture.as_ref().is_some_and(|old| {
                old.stamp != expected
                    || old.device != device
                    || self.playback.card_action_pending(old.request)
            })
        {
            return Err("Finish the current device operation first.".into());
        }
        let layer = action.index as usize;
        let bypassed = session.document().manifest()["tracks"][track]["devices"][target.slot]["bypassed"]
            == true;
        // Strata keeps its own clock, so a connected graph runs the loop while the song is stopped.
        let meters = (!bypassed)
            .then(|| self.playback.device_meters(session))
            .flatten();
        if meters.is_none() && !bypassed && (self.playback.playing || self.playback.preparing) {
            return Err("Waiting for audio.".into());
        }
        let Some(meters) = meters else {
            if self.strata_capture.is_some() || action.id < 5 {
                return Err("Start playback with Strata enabled to use the loop transport.".into());
            }
            let snapshot = session.command_snapshot();
            return self.start_card_job(ctx, true, move || {
                let edit = match action.id {
                    5 => snapshot.preview_strata_state(device, None),
                    6 => snapshot.preview_strata_layer(
                        device,
                        layer,
                        StrataLayerEdit::Muted(action.value == 1.0),
                    ),
                    _ => snapshot.preview_strata_layer(
                        device,
                        layer,
                        StrataLayerEdit::GainDb(action.value),
                    ),
                }
                .map_err(|error| error.to_string())?;
                Ok(Completed::Edit {
                    expected,
                    applied_to: None,
                    label: "Strata loop",
                    edit: Box::new(edit),
                })
            });
        };

        let observer = meters
            .effect(session, target.track, target.slot)
            .map(|(_, o)| o.clone())
            .ok_or("Waiting for the Strata processor.")?;
        let before = observer.strata_status().ok_or("Strata is updating.")?;
        if (action.id >= 6 && (before.recording || layer >= before.layers))
            || ((2..=5).contains(&action.id) && before.layers == 0 && self.strata_capture.is_none())
            || (action.id <= 1 && before.layers == 8 && !before.recording)
        {
            return Err("This action is unavailable for the current layers.".into());
        }
        let request =
            self.playback
                .submit_card_action(session, Some(track), target.slot, 15, action)?;
        if before.recording || self.strata_capture.is_some() || !matches!(action.id, 2 | 3) {
            self.strata_capture = Some(Capture {
                stamp: expected,
                device,
                effect: ndms_engine::EffectId {
                    node: ndms_engine::NodeId::Track(track),
                    slot: Some(target.slot),
                },
                request,
                observer,
                before,
                first_pass: self
                    .strata_capture
                    .as_ref()
                    .map_or(action.id <= 1 && before.layers == 0, |old| old.first_pass),
                meters,
                stalled_since: None,
            });
            ctx.request_repaint();
        }
        Ok(())
    }

    pub(crate) fn tick_strata(&mut self, ctx: &Context) {
        let Some(mut capture) = self.strata_capture.take() else {
            return;
        };
        let Some(workspace) = &self.workspace else {
            return;
        };
        let expected = capture.stamp;
        if workspace.session.stamp() != expected
            || !self
                .playback
                .device_meters(&workspace.session)
                .is_some_and(|m| m.same_processors(&capture.meters))
        {
            self.error(
                "Could not store the Strata loop",
                "The project or audio graph changed.",
            );
            return;
        }
        // Stop can cancel a command before it reaches the processor. Keep any take already in progress.
        if self.playback.superseded_strata == Some(capture.request)
            && !capture.before.recording
            && !capture.before.queued
        {
            return;
        }
        let status = capture.observer.strata_status();
        let pending = self.playback.card_action_pending(capture.request);
        let Some(status) = status
            .filter(|s| !pending && !s.recording && !s.queued && s.take != capture.before.take)
        else {
            // A take ends on a Strata command, even after the transport stops.
            if !pending && status.is_some_and(|s| s.recording || s.queued) {
                capture.stalled_since = None;
            } else if capture
                .stalled_since
                .get_or_insert_with(Instant::now)
                .elapsed()
                > Duration::from_secs(2)
            {
                self.error(
                    "Could not store the Strata loop",
                    "The processor did not finish the command.",
                );
                return;
            }
            ctx.request_repaint_after(Duration::from_millis(25));
            self.strata_capture = Some(capture);
            return;
        };
        let bpm = if capture.first_pass && !workspace.session.tempo_automated() {
            status.first_loop_bpm()
        } else {
            None
        };
        let snapshot = workspace.session.command_snapshot();
        let result = self.start_card_job(ctx, true, move || {
            let bytes = if status.layers == 0 {
                None
            } else {
                Some(
                    capture
                        .observer
                        .read_strata_loop(ndms_project::MAX_STRATA_STATE_BYTES)
                        .ok_or("The loop changed or exceeds the project size limit.")?,
                )
            };
            if capture.observer.strata_status() != Some(status) {
                return Err("The Strata loop changed while copying it.".into());
            }
            let edit = snapshot
                .preview_strata_capture(capture.device, bytes.as_deref(), bpm)
                .map_err(|error| error.to_string())?;
            Ok(Completed::Edit {
                expected,
                applied_to: Some((capture.meters, capture.effect)),
                label: "Strata loop",
                edit: Box::new(edit),
            })
        });
        if let Err(error) = result {
            self.error("Could not store the Strata loop", error);
        }
    }
}
