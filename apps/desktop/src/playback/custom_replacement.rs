// SPDX-License-Identifier: AGPL-3.0-only

use ndms_realtime::HostedAttachOutcome;

use super::*;
use crate::custom_devices::{Notice, ReplacementReview};

impl Playback {
    pub(crate) fn publish_custom_readbacks(&self, ctx: &Context) {
        self.custom_permissions.publish_readbacks(ctx, self.playing);
    }

    #[cfg(test)]
    pub(crate) fn live_custom_plan(&self, session: &ProjectSession) -> custom_devices::Plan {
        self.custom_permissions.live_plan(session).unwrap()
    }

    pub(crate) fn preview_custom_parameters<'a>(
        &self,
        stamp: ndms_session::Stamp,
        commands: impl Iterator<Item = &'a ndms_session::Command> + Clone,
    ) {
        self.custom_permissions.preview_parameters(stamp, commands);
    }

    pub(crate) fn allows_custom_controller_parameter(
        &self,
        session: &ProjectSession,
        id: ndms_session::DeviceId,
        parameter: u32,
    ) -> bool {
        self.custom_permissions
            .allows_controller_parameter(session, id, parameter)
    }

    pub(crate) fn allows_custom_rack_controller_parameter(
        &self,
        session: &ProjectSession,
        rack: ndms_session::DeviceId,
        control: ndms_session::RackCustomParameter,
    ) -> bool {
        self.custom_permissions
            .allows_rack_controller_parameter(session, rack, control)
    }

    pub(crate) fn review_custom_replacement(
        &self,
        session: &ProjectSession,
        device: custom_devices::Device,
        source: &str,
        samples: Option<custom_devices::SampleSlots>,
    ) -> Result<Notice, String> {
        let review = self.custom_permissions.review_replacement(
            session,
            device,
            source,
            samples,
            self.playing,
        )?;
        Ok(Notice::ReplacementReviewed(Box::new(review)))
    }

    pub(crate) fn apply_stopped_custom(
        &mut self,
        session: &mut ProjectSession,
        reviewed: ReplacementReview,
    ) -> Result<Notice, String> {
        if self.custom_replacement.is_some() || self.playing && !reviewed.starts_device() {
            return Err("Playback changed. Review the draft again.".into());
        }
        let target = reviewed.target();
        let rate = self
            .output
            .as_ref()
            .map_or(48_000, |output| output.sample_rate());
        let notice = self
            .custom_permissions
            .apply_stopped(session, reviewed, rate)?;
        if self.playing && !self.starts_custom_during_playback(target) {
            self.custom_permissions_changed(Some(session));
        }
        Ok(notice)
    }

    pub(crate) fn begin_custom_replacement(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        reviewed: Box<ReplacementReview>,
    ) -> Result<(), String> {
        if reviewed.stamp() != session.stamp() {
            return Err("The project changed. Review a new live replacement.".into());
        }
        let target = stamp(session);
        if !self.playing
            || self.graph_target != Some(target)
            || self.pending.is_some()
            || self.hosted_install.is_some()
            || self.custom_replacement.is_some()
            || self.unpublished_non_routing_edit.is_some()
            || self.lookahead.is_some()
            || self.arrangement_bus_recording
            || self.device_action.is_some()
            || !self.studio_requests.is_empty()
            || self.custom_permissions.has_deferred_live_audio()
        {
            return Err("Live replacement needs settled playback. You can still save the draft for later approval.".into());
        }
        let output = self
            .output
            .as_mut()
            .ok_or("Start playback before switching.")?;
        let snapshot = output.snapshot();
        if !snapshot.playing
            || snapshot.closed
            || snapshot.faulted
            || snapshot.render_faulted
            || output.status().needs_reconnect
        {
            return Err("The current output is unavailable for live replacement.".into());
        }
        let rate = output.sample_rate();
        let frames = output
            .config()
            .buffer_frames
            .into_iter()
            .chain(output.status().callback_frames)
            .max();
        let (replacement, custom) = self
            .custom_permissions
            .approve_replacement(session, reviewed)?;
        let request = output
            .control()
            .request_hosted_attach(target)
            .map_err(|error| error.to_string())?;
        let mut plan = self.hosted_insert_plan(session)?;
        plan.custom = custom;
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        let plan = {
            let mut plan = self.hosted_loads.stage_graph(session, plan, false);
            plan.attach = true;
            plan
        };
        let document = replacement_playback_document(session, replacement.document())?;
        let mut job = prepare_graph_document(
            ctx,
            (session, document),
            plan,
            rate,
            frames,
            self.hosted_workers.clone(),
            GraphDestination::Publish {
                beat: self.beat,
                change: GraphChange::CustomReplacement,
            },
        )?;
        job.hosted_attach = Some(request.with_deadline(replacement.deadline));
        self.pending = Some(job);
        self.custom_replacement = Some(replacement);
        self.custom_replacement_notice = None;
        ctx.request_repaint();
        Ok(())
    }

    pub(crate) fn interrupt_custom_replacement(&mut self, session: Option<&ProjectSession>) {
        if self.cancel_custom_replacement("Another operation superseded the device replacement.") {
            self.custom_permissions_changed(session);
        }
    }

    pub(crate) fn take_custom_replacement_notice(&mut self) -> Option<Result<Notice, String>> {
        self.custom_replacement_notice.take()
    }

    pub(super) fn poll_custom_replacement(
        &mut self,
        ctx: &Context,
        session: &mut ProjectSession,
        recording: bool,
    ) {
        let Some(replacement) = &self.custom_replacement else {
            return;
        };
        if std::time::Instant::now() >= replacement.deadline
            && self
                .hosted_install
                .as_ref()
                .is_none_or(|(receipt, _)| receipt.outcome().is_none())
        {
            if self.cancel_custom_replacement(
                "The live switch timed out. Review the draft to try again.",
            ) {
                self.custom_permissions_changed(Some(session));
            }
            return;
        }
        let healthy = self.output.as_ref().is_some_and(|output| {
            let snapshot = output.snapshot();
            snapshot.playing
                && !snapshot.closed
                && !snapshot.faulted
                && !snapshot.render_faulted
                && !output.status().needs_reconnect
        });
        if replacement.stamp() != session.stamp()
            || self.graph_target != Some(stamp(session))
            || recording
            || !self.playing
            || !healthy
            || self.device_action.is_some()
            || !self.studio_requests.is_empty()
        {
            if self.cancel_custom_replacement(
                "Playback or the project changed before the device could switch.",
            ) {
                self.custom_permissions_changed(Some(session));
            }
            return;
        }
        let Some((receipt, _)) = self
            .hosted_install
            .as_ref()
            .filter(|(_, bindings)| bindings.change == GraphChange::CustomReplacement)
        else {
            if self.pending.is_none() {
                let error = self
                    .error
                    .clone()
                    .unwrap_or_else(|| "The replacement graph could not be prepared.".into());
                self.cancel_custom_replacement(&error);
            } else {
                ctx.request_repaint_after(Duration::from_millis(10));
            }
            return;
        };
        let Some(outcome) = receipt.outcome() else {
            ctx.request_repaint_after(Duration::from_millis(10));
            return;
        };
        let (_, mut bindings) = self.hosted_install.take().expect("replacement receipt");
        let replacement = self
            .custom_replacement
            .take()
            .expect("approved replacement");
        if outcome != HostedAttachOutcome::Applied {
            self.custom_replacement_notice = Some(Err(
                "The callback rejected the replacement. The saved device was not changed.".into(),
            ));
            return;
        }
        let old = stamp(session);
        let result = old
            .revision
            .checked_add(1)
            .map(|revision| GraphStamp { revision, ..old })
            .filter(|&target| self.advance_revision(target, false))
            .ok_or_else(|| "The output changed before the replacement could be saved.".to_owned())
            .and_then(|target| {
                let notice = self
                    .custom_permissions
                    .commit_replacement(session, replacement)?;
                #[cfg(any(
                    unix,
                    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
                ))]
                self.hosted_loads.advance_submitted(old, target);
                bindings.target = target;
                self.install_bindings(bindings);
                Ok(notice)
            });
        if result.is_err() {
            self.custom_permissions.refresh(session);
            self.custom_permissions_changed(Some(session));
        }
        self.custom_replacement_notice = Some(result);
    }

    // A receipt that cannot be withdrawn may already own the callback. Its revoked
    // successor is inert, and the stream must be reset before it can play again.
    pub(super) fn cancel_custom_replacement(&mut self, reason: &str) -> bool {
        let Some(replacement) = self.custom_replacement.take() else {
            return false;
        };
        drop(replacement);
        if self.pending.as_ref().is_some_and(|job| {
            matches!(
                job.destination,
                GraphDestination::Publish {
                    change: GraphChange::CustomReplacement,
                    ..
                }
            )
        }) {
            self.pending = None;
        }
        self.custom_replacement_notice = Some(Err(reason.to_owned()));
        if self
            .hosted_install
            .as_ref()
            .is_some_and(|(_, bindings)| bindings.change == GraphChange::CustomReplacement)
        {
            let (receipt, _) = self.hosted_install.take().expect("replacement receipt");
            return !receipt.withdraw()
                && matches!(receipt.outcome(), None | Some(HostedAttachOutcome::Applied));
        }
        false
    }
}

fn replacement_playback_document(
    session: &ProjectSession,
    candidate: &ProjectDocument,
) -> Result<ProjectDocument, String> {
    let std::borrow::Cow::Owned(live) = Playback::live_recording_document(session)? else {
        return Ok(candidate.clone());
    };
    let mut manifest = candidate.manifest().clone();
    // The source edit does not author monitoring or automation overrides.
    if let Some(tracks) = manifest["tracks"].as_array_mut() {
        for (index, track) in tracks.iter_mut().enumerate() {
            let live = &live.manifest()["tracks"][index];
            for field in ["monitor", "automation"] {
                if track[field] != live[field] {
                    track[field] = live[field].clone();
                }
            }
        }
    }
    if manifest["master"]["automation"] != live.manifest()["master"]["automation"] {
        manifest["master"]["automation"] = live.manifest()["master"]["automation"].clone();
    }
    candidate
        .with_manifest(manifest)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod automation_tests;
