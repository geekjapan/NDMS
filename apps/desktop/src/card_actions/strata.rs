// SPDX-License-Identifier: AGPL-3.0-only

use std::time::{Duration, Instant};

use eframe::egui::Context;
use ndms_effects::{ActionSender, DeviceAction, EffectObserver, StrataStatus};
use ndms_engine::{EffectId, NodeId, RackAddress};
use ndms_session::{DeviceKind, ProjectSession, Stamp, StrataLayerEdit, StrataTarget, TrackId};

use super::{Completed, EffectRequest, EffectTarget};
use crate::{Desktop, devices_editor::RackStrata, playback::DeviceMeters};

/// One Strata effect, as the project stores it and as the running graph addresses it.
#[derive(Clone, Copy)]
pub(super) struct Place {
    stamp: Stamp,
    target: StrataTarget,
    track: TrackId,
    /// The insert that runs the effect. The slot is empty for a track's instrument rack.
    effect: EffectId,
    rack: Option<(RackAddress, usize, usize)>,
    bypassed: bool,
}

impl Place {
    pub(super) fn on_channel(session: &ProjectSession, target: &EffectTarget) -> Option<Self> {
        Self::find(session, target, DeviceKind::Audio)
    }

    pub(super) fn in_rack(
        session: &ProjectSession,
        target: &EffectTarget,
        child: RackStrata,
    ) -> Option<Self> {
        let RackStrata {
            outer_chain,
            chain,
            slot,
            bypassed,
        } = child;
        let place = [DeviceKind::Audio, DeviceKind::Instrument]
            .into_iter()
            .find_map(|stage| Self::find(session, target, stage))?;
        let address = match place.effect.slot {
            Some(slot) => RackAddress::Audio(slot),
            None => outer_chain.map_or(RackAddress::Instrument, RackAddress::Drum),
        };
        Some(Self {
            target: StrataTarget::RackChild {
                rack: target.device,
                outer_chain,
                chain,
                slot,
            },
            rack: Some((address, chain, slot)),
            bypassed: place.bypassed || bypassed,
            ..place
        })
    }

    fn find(session: &ProjectSession, target: &EffectTarget, stage: DeviceKind) -> Option<Self> {
        if target.stamp != session.stamp()
            || session.device_id(target.track, stage, target.slot) != Some(target.device)
        {
            return None;
        }
        let node = crate::devices_editor::node_id(session, target.track)?;
        let manifest = session.document().manifest();
        let owner = match node {
            NodeId::Master => &manifest["master"],
            NodeId::Track(track) => &manifest["tracks"][track],
        };
        let audio = stage == DeviceKind::Audio;
        let row = if audio {
            &owner["devices"][target.slot]
        } else {
            &owner["instrument"]
        };
        Some(Self {
            stamp: target.stamp,
            target: target.device.into(),
            track: target.track,
            effect: EffectId {
                node,
                slot: audio.then_some(target.slot),
            },
            rack: None,
            bypassed: row["bypassed"] == true,
        })
    }

    /// Nota watches the tracks and every rack chain for a first loop, but no Master insert
    /// (StrataDeviceBody.cs:108-122, 486-487).
    fn sets_tempo(&self) -> bool {
        self.track != TrackId::MASTER || self.rack.is_some()
    }

    /// The running processor. Rack effects take commands through their own queue.
    fn live<'a>(
        &self,
        session: &ProjectSession,
        meters: &'a DeviceMeters,
    ) -> Option<(&'a EffectObserver, Option<&'a ActionSender>)> {
        match self.rack {
            Some((rack, chain, slot)) => meters
                .rack_effect(session, self.track, rack, chain, slot)
                .map(|(_, observer, actions)| (observer, actions)),
            None => meters
                .effect(session, self.track, self.effect.slot?)
                .map(|(_, observer)| (observer, None)),
        }
    }
}

/// Tells one recorded loop from the next.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct StrataTake {
    target: StrataTarget,
    take: usize,
}

pub(crate) struct Capture {
    place: Place,
    /// Commands on a track have a receipt. A rack effect reports through its own status.
    request: Option<ndms_realtime::SessionRequestId>,
    observer: EffectObserver,
    before: StrataStatus,
    first_pass: bool,
    stopping: bool,
    meters: DeviceMeters,
    stalled_since: Option<Instant>,
}

impl Desktop {
    pub(crate) fn strata_busy(&self) -> bool {
        self.strata_capture.is_some() || self.card_job.as_ref().is_some_and(|job| job.storing_loop)
    }

    pub(super) fn strata_request(
        &mut self,
        ctx: &Context,
        place: Place,
        request: EffectRequest,
    ) -> Result<(), String> {
        let request = match request {
            EffectRequest::RackStrata(_, request) => *request,
            request => request,
        };
        if let EffectRequest::DeviceAction(action) = request {
            return self.strata_action(ctx, place, action);
        }
        if self.card_job.is_some() || self.strata_capture.is_some() {
            return Err(super::DEVICE_FILE_BUSY.into());
        }
        self.export_strata(ctx, request)
    }

    pub(super) fn export_strata(
        &mut self,
        ctx: &Context,
        request: EffectRequest,
    ) -> Result<(), String> {
        match request {
            EffectRequest::ExportWave(name, audio) => {
                self.export_card_wave(ctx, name, 2, move || Some(audio))
            }
            EffectRequest::ExportWavePrepared(name, prepare) => {
                self.export_card_wave(ctx, name, 2, prepare)
            }
            _ => Err("The action is unavailable for this device.".into()),
        }
    }

    /// The loop being recorded, or `None` once only storing it remains.
    pub(crate) fn strata_take(&self) -> Option<StrataTake> {
        self.strata_capture
            .as_ref()
            .filter(|capture| {
                self.strata_command_pending(capture)
                    || capture
                        .observer
                        .strata_status()
                        .is_none_or(|status| status.recording || status.queued)
            })
            .map(|capture| StrataTake {
                target: capture.place.target,
                take: capture.before.take,
            })
    }

    fn strata_command_pending(&self, capture: &Capture) -> bool {
        capture
            .request
            .is_some_and(|id| self.playback.card_action_pending(id))
    }

    pub(super) fn strata_action(
        &mut self,
        ctx: &Context,
        place: Place,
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
        let expected = place.stamp;
        let target = place.target;
        if self.card_job.is_some()
            || self.strata_capture.as_ref().is_some_and(|old| {
                old.place.stamp != expected
                    || old.place.target != target
                    || self.strata_command_pending(old)
            })
        {
            return Err("Finish the current device operation first.".into());
        }
        let layer = action.index as usize;
        // Strata keeps its own clock, so a connected graph runs the loop while the song is stopped.
        let meters = (!place.bypassed)
            .then(|| self.playback.device_meters(session))
            .flatten();
        if meters.is_none() && !place.bypassed && (self.playback.playing || self.playback.preparing)
        {
            return Err("Waiting for audio.".into());
        }
        let Some(meters) = meters else {
            if self.strata_capture.is_some() || action.id < 5 {
                return Err("Start playback with Strata enabled to use the loop transport.".into());
            }
            let snapshot = session.command_snapshot();
            return self.start_card_job(ctx, true, move || {
                let edit = match action.id {
                    5 => snapshot.preview_strata_state(target, None),
                    6 => snapshot.preview_strata_layer(
                        target,
                        layer,
                        StrataLayerEdit::Muted(action.value == 1.0),
                    ),
                    _ => snapshot.preview_strata_layer(
                        target,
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

        let (observer, actions) = place
            .live(session, &meters)
            .ok_or("Waiting for the Strata processor.")?;
        let observer = observer.clone();
        let before = observer.strata_status().ok_or("Strata is updating.")?;
        if (action.id >= 6 && (before.recording || layer >= before.layers))
            || ((2..=5).contains(&action.id) && before.layers == 0 && self.strata_capture.is_none())
            || (action.id <= 1 && before.layers == 8 && !before.recording)
        {
            return Err("This action is unavailable for the current layers.".into());
        }
        let request = if let Some(actions) = actions {
            if !actions.enqueue(action.id as i32, action.index, action.value) {
                return Err("Strata is still working on earlier commands.".into());
            }
            None
        } else {
            Some(
                self.playback
                    .submit_card_action(session, place.effect, 15, action)?,
            )
        };
        if before.recording || self.strata_capture.is_some() || !matches!(action.id, 2 | 3) {
            self.strata_capture = Some(Capture {
                place,
                request,
                observer,
                before,
                first_pass: self
                    .strata_capture
                    .as_ref()
                    .map_or(action.id <= 1 && before.layers == 0, |old| old.first_pass),
                stopping: action.id == 3,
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
        let expected = capture.place.stamp;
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
        if capture.request.is_some()
            && self.playback.superseded_strata == capture.request
            && !capture.before.recording
            && !capture.before.queued
        {
            self.recording.strata_settled();
            return;
        }
        let status = capture.observer.strata_status();
        let pending = self.strata_command_pending(&capture);
        let Some(status) = status
            .filter(|s| !pending && !s.recording && !s.queued && s.take != capture.before.take)
        else {
            // A take ends on a Strata command, even after the transport stops.
            if !pending && status.is_some_and(|s| s.recording || s.queued) {
                capture.stalled_since = None;
                if self.recording.stops_strata() && !capture.stopping {
                    capture.stopping = true;
                    let place = capture.place;
                    self.strata_capture = Some(capture);
                    let stop = DeviceAction {
                        id: 3,
                        index: 0,
                        value: 0.0,
                    };
                    if let Err(error) = self.strata_action(ctx, place, stop) {
                        self.error("Could not stop the Strata loop", error);
                    }
                    return;
                }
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
        let bpm = if capture.first_pass
            && capture.place.sets_tempo()
            && !workspace.session.tempo_automated()
        {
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
                .preview_strata_capture(capture.place.target, bytes.as_deref(), bpm)
                .map_err(|error| error.to_string())?;
            Ok(Completed::Edit {
                expected,
                applied_to: Some((capture.meters, capture.place.effect)),
                label: "Strata loop",
                edit: Box::new(edit),
            })
        });
        if let Err(error) = result {
            self.error("Could not store the Strata loop", error);
        }
    }
}
