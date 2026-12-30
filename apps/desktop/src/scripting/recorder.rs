// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use ndms_mcp::RecorderAction;
use ndms_scripts::RecorderCommand;
use ndms_session::{SessionTakeKind, SessionTakePlan, TrackId};
use std::time::Instant;

use super::*;
use crate::{Desktop, record::ScriptRecorderRequest};

pub(super) fn prompt(
    session: &ProjectSession,
    action: RecorderCommand,
    label: impl Fn(TrackId) -> String,
) -> (String, &'static str) {
    match action {
        RecorderCommand::RecordSlot { track, scene } => {
            let (label, number) = (label(track), scene + 1);
            let message = match SessionTakePlan::changes_clip(session, track, scene) {
                None => {
                    format!("Record into {label} in scene {number} using its configured input?")
                }
                Some(SessionTakeKind::Midi) => {
                    format!("Overdub into the MIDI clip of {label} in scene {number}?")
                }
                Some(SessionTakeKind::Audio) => {
                    format!("Replace the audio clip of {label} in scene {number} with a new take?")
                }
            };
            (message, "Record slot")
        }
        RecorderCommand::RecordScene { scene } => {
            let message = SessionTakePlan::first_armed_empty_track(session, scene).map_or_else(
                || format!("Scene {} has no empty armed slot.", scene + 1),
                |track| {
                    format!(
                        "Record into {} in scene {} using its armed input?",
                        label(track),
                        scene + 1
                    )
                },
            );
            (message, "Record scene")
        }
        RecorderCommand::StopSlot { track } => (
            format!("Stop the current Session recording on {}?", label(track)),
            "Stop recording",
        ),
        RecorderCommand::Stop {} => (
            "Stop the current Session recordings?".into(),
            "Stop recording",
        ),
        RecorderCommand::RetryTake {} => (
            "Restart the take if recording is active? The old take stays in its recovery journal."
                .into(),
            "Retry take",
        ),
    }
}

impl Desktop {
    pub(crate) fn resolve_script_recorder(
        &mut self,
        action: &ScriptAction,
        ctx: &Context,
        allowed: bool,
    ) {
        let Intent::ResolveEdits { id, confirm: true } = action.intent else {
            return;
        };
        let current = self.script_recorder_snapshot();
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let result = (|| {
            let RunConfirmation {
                mut run, staged, ..
            } = self
                .scripts
                .confirmation
                .take_if(|pending| {
                    pending.id == id
                        && matches!(
                            pending.staged.transport_action(),
                            Some(PlaybackAction::Recorder(_))
                        )
                })
                .ok_or("This recording request is no longer pending.")?;
            let session = &mut workspace.session;
            if !allowed || action.stamp != session.stamp() || run.stamp != session.stamp() {
                return Err(
                    "Recording request discarded. Review the current project and recorder.".into(),
                );
            }
            let Some(PlaybackAction::Recorder(action)) = staged.transport_action() else {
                unreachable!("confirmed recorder action");
            };
            let snapshot = run
                .recorder
                .take()
                .ok_or("The recorder snapshot expired.")?;
            if snapshot != current {
                return Err("The recorder changed before confirmation.".into());
            }
            let review = self.scripts.verified_review(session)?;
            let host = review
                .approval
                .as_ref()
                .ok_or("Script approval was revoked.")?;
            let outcome = host
                .commit_transport_action(
                    session,
                    staged,
                    &run.cancel,
                    self.playback.transport_epoch,
                    ScriptTransport {
                        playing: self.playback.playing,
                        position_beats: self.playback.beat,
                        loop_record_replace: self.recording.loop_record_replace(),
                        ..Default::default()
                    },
                    &mut |_, _| Ok(()),
                )
                .map_err(|error| error.to_string())?;
            let (reply, receiver) = mpsc::channel();
            let lease = Arc::new(());
            let request = ScriptRecorderRequest {
                action: match action {
                    RecorderCommand::RecordSlot { track, scene } => {
                        RecorderAction::RecordSlot { track, scene }
                    }
                    RecorderCommand::RecordScene { scene } => RecorderAction::RecordScene { scene },
                    RecorderCommand::StopSlot { track } => RecorderAction::StopSlot { track },
                    RecorderCommand::Stop {} => RecorderAction::Stop,
                    RecorderCommand::RetryTake {} => RecorderAction::RetryTake,
                },
                stamp: session.stamp(),
                snapshot,
                lease: Arc::downgrade(&lease),
                bundle: review.bundle.clone(),
                host: host.clone(),
                reply,
            };
            let completion = Completion {
                outcome,
                effect: CompletionEffect::AwaitingRecorder {
                    reply: receiver,
                    _lease: lease,
                },
            };
            Ok((request, completion))
        })();
        self.scripts.feedback = Some(match result {
            Ok((request, completion)) => {
                self.apply_script_recorder(ctx, request);
                Ok(completion)
            }
            Err(error) => Err(error),
        });
        self.scripts.poll_recorder_reply(ctx);
        ctx.request_repaint();
    }
}

impl ScriptPanel {
    pub(super) fn awaiting_recorder(&self) -> bool {
        matches!(&self.feedback, Some(Ok(done)) if matches!(done.effect, CompletionEffect::AwaitingRecorder { .. }))
    }

    pub(super) fn poll_recorder_reply(&mut self, ctx: &Context) {
        let Some(Ok(completion)) = &mut self.feedback else {
            return;
        };
        let CompletionEffect::AwaitingRecorder { reply, .. } = &completion.effect else {
            return;
        };
        match reply.try_recv() {
            Ok(Ok(receipt)) => {
                completion.outcome.result = receipt;
                completion.effect = CompletionEffect::Recorder;
            }
            Ok(Err(error)) => self.feedback = Some(Err(error)),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.feedback = Some(Err("Recording request was interrupted.".into()));
            }
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(16))
            }
        }
    }
}

/// A tool that only reads, started by its key or the command list during a take.
pub(super) struct TakeRun {
    title: String,
    started: Instant,
}

impl Desktop {
    /// The name of the tool if it only reads. Such a tool leaves a take alone, so it runs at once
    /// (MainWindow.Input.cs 399-415). A tool that edits waits like every other edit.
    pub(crate) fn reading_tool(&self, action: &ScriptAction) -> Option<String> {
        let session = &self.workspace.as_ref()?.session;
        let (title, access) = match &action.intent {
            Intent::RunPalette { tool, .. } => (tool.title.clone(), tool.declaration.can),
            Intent::RunKeptPalette {
                tool, midi: None, ..
            } => {
                let tool = self.scripts.retained_tool(tool, session).ok()?;
                (display_source(tool.bundle.name()), tool.declaration.can)
            }
            _ => return None,
        };
        (access == ToolAccess::Read).then_some(title)
    }

    pub(crate) fn follow_tool_during_take(&mut self, title: String) {
        if let Some(Err(error)) = &self.scripts.feedback {
            self.status(error.clone());
        } else if let Some(run) = &mut self.scripts.pending {
            run.take = Some(TakeRun {
                title,
                started: Instant::now(),
            });
        }
    }

    fn poll_tool_during_take(&mut self, ctx: &Context) {
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let Some(TakeRun { title, started }) = self
            .scripts
            .pending
            .as_mut()
            .and_then(|run| run.take.take())
        else {
            return;
        };
        self.scripts.poll_run(
            &mut workspace.session,
            ctx,
            ScriptTransport {
                playing: self.playback.playing,
                position_beats: self.playback.beat,
                loop_record_replace: self.recording.loop_record_replace(),
                session_selection: None,
            },
            &mut self.device_editor,
        );
        if let Some(run) = &mut self.scripts.pending {
            run.take = Some(TakeRun { title, started });
            return;
        }
        let language = self.settings.preview().ui_language();
        let message = if let Some(Err(error)) = &self.scripts.feedback {
            error.clone()
        } else {
            format!(
                "{} · {title} · {} ms",
                language.text("Tool finished"),
                started.elapsed().as_millis()
            )
        };
        self.status(message);
        ctx.request_repaint();
    }

    pub(crate) fn poll_script_recorder(&mut self, ctx: &Context) {
        let capturing = self.recording.capturing();
        let available = self.script_recorder_interaction_available() && self.workspace.is_some();
        if capturing {
            self.scripts.discard_other_runs_for_capture(ctx);
            self.poll_tool_during_take(ctx);
        }
        let current = (available && capturing && self.scripts.has_active_recorder_run())
            .then(|| self.script_recorder_snapshot());
        let session = self.workspace.as_ref().map(|workspace| &workspace.session);
        self.scripts
            .poll_active_recorder(session, ctx, available, current.as_ref());
    }

    pub(crate) fn dispatch_active_recorder(&mut self, action: &ScriptAction, ctx: &Context) {
        if matches!(action.intent, Intent::Revoke) {
            if let Some(workspace) = self.workspace.as_mut() {
                self.scripts.dispatch_with_capture(
                    ScriptAction {
                        stamp: action.stamp,
                        intent: Intent::Revoke,
                    },
                    &mut workspace.session,
                    ctx,
                    ndms_scripts::ScriptTransport::default(),
                    |_| Default::default(),
                );
            }
            return;
        }
        if let Some(PlaybackAction::Recorder(request)) = self.scripts.confirming_transport(action) {
            let allowed = self.script_playback_allowed(matches!(
                request,
                RecorderCommand::Stop {} | RecorderCommand::StopSlot { .. }
            ));
            self.resolve_script_recorder(action, ctx, allowed);
            return;
        }

        if self.scripts.active_recorder_cancel(action) {
            ctx.request_repaint();
            return;
        }

        if !matches!(action.intent, Intent::Run) || !self.recording.capturing() {
            return;
        }
        let snapshot = self.script_recorder_snapshot();
        let Some(workspace) = &self.workspace else {
            return;
        };
        let session = &workspace.session;
        if action.stamp != session.stamp() {
            return;
        }
        self.scripts.start_active_recorder(
            session,
            ctx,
            snapshot,
            ScriptTransport {
                playing: self.playback.playing,
                position_beats: self.playback.beat,
                loop_record_replace: self.recording.loop_record_replace(),
                ..Default::default()
            },
        );
    }
}

impl ScriptPanel {
    pub(crate) fn show_active_recorder(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
    ) -> Option<ScriptAction> {
        self.sync_project(session);
        self.source_editor = None;
        let busy = self.busy();
        let mut intent = None;
        if let Some(review) = &mut self.review
            && review.approval.is_some()
        {
            let can_run = review.run_enabled(entries(session.document()));
            ui.label(display_source(review.bundle.reference()));
            if ui
                .add(theme::quiet_button(loc("Revoke approval")))
                .clicked()
            {
                intent = Some(Intent::Revoke);
            }
            ui.add_enabled_ui(!busy && can_run, |ui| {
                ui.label(loc("Arguments (JSON)"));
                ui.add(egui::TextEdit::singleline(&mut review.arguments).char_limit(16 * 1024));
                if ui
                    .add(theme::primary_button("Run recorder script"))
                    .clicked()
                {
                    intent = Some(Intent::Run);
                }
            });
        }
        if let Some(confirmation) = &self.confirmation
            && let Some(action @ PlaybackAction::Recorder(_)) =
                confirmation.staged.transport_action()
        {
            let (message, label) = playback_prompt(session, action);
            ui.label(message);
            ui.horizontal(|ui| {
                for (label, confirm) in [(label, true), ("Cancel", false)] {
                    if ui.add(theme::quiet_button(label)).clicked() {
                        intent = Some(Intent::ResolveEdits {
                            id: confirmation.id,
                            confirm,
                        });
                    }
                }
            });
        }
        if self.awaiting_recorder() || self.active_recorder_pending() {
            ui.spinner();
            if ui
                .add(theme::quiet_button(loc("Cancel recording request")))
                .clicked()
            {
                intent = Some(Intent::Cancel);
            }
        }
        match &self.feedback {
            Some(Ok(completion)) if matches!(completion.effect, CompletionEffect::Recorder) => {
                ui.label(format!(
                    "Recorder request completed. {}",
                    completion.outcome.result
                ));
            }
            Some(Ok(completion))
                if matches!(completion.effect, CompletionEffect::None)
                    && !self.console.displayed =>
            {
                let outcome = &completion.outcome;
                self.console
                    .record_run(outcome.into(), &outcome.result.to_string());
            }
            Some(Err(error)) => {
                let end = error.floor_char_boundary(error.len().min(OUTPUT_LIMIT));
                ui.colored_label(theme::role("Danger"), display_source(&error[..end]));
            }
            _ => (),
        }
        self.console.show(ui);

        intent.map(|intent| ScriptAction {
            stamp: session.stamp(),
            intent,
        })
    }

    fn start_active_recorder(
        &mut self,
        session: &ProjectSession,
        ctx: &Context,
        snapshot: crate::record::ScriptRecorderSnapshot,
        transport: ScriptTransport,
    ) {
        if self.busy() || self.draft.is_some() {
            return;
        }
        let runtime = self.session_runtime.clone();
        let pending = (|| {
            let review = self.verified_review(session)?;
            if !review.run_enabled(entries(session.document())) {
                return Err("Review and enable the recorder script first.".into());
            }
            let host = review
                .approval
                .clone()
                .ok_or("Approve the recorder script first.")?;
            if review.arguments.len() > 16 * 1024 {
                return Err("Script arguments exceed 16 KiB.".into());
            }
            let arguments =
                serde_json::from_str(&review.arguments).map_err(|error| error.to_string())?;
            let run = host
                .prepare_bundle(session, &review.bundle, arguments)
                .and_then(|run| run.with_transport(session, transport))
                .and_then(|run| super::with_runtime(run, runtime.as_ref(), session))
                .and_then(|run| run.with_active_recorder_controls(session, snapshot.epoch))
                .map_err(|error| error.to_string())?;
            Pending::spawn(
                session,
                ctx,
                host,
                run,
                Cancellation::default(),
                Purpose::Recorder,
                RunInputs {
                    recorder: Some(snapshot),
                    ..Default::default()
                },
            )
        })();
        match pending {
            Ok(run) => {
                self.feedback = None;
                self.pending = Some(run);
            }
            Err(error) => self.feedback = Some(Err(error)),
        }
        ctx.request_repaint();
    }

    fn active_recorder_pending(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|run| matches!(run.purpose, Purpose::Recorder))
    }

    fn active_recorder_cancel(&mut self, action: &ScriptAction) -> bool {
        match action.intent {
            Intent::Cancel if self.active_recorder_pending() => {
                self.pending.as_ref().expect("recorder run").cancel.cancel();
            }
            Intent::Cancel if self.awaiting_recorder() => self.feedback = None,
            Intent::ResolveEdits { id, confirm: false }
                if self.confirmation.as_ref().is_some_and(|confirmation| {
                    confirmation.id == id
                        && matches!(
                            confirmation.staged.transport_action(),
                            Some(PlaybackAction::Recorder(_))
                        )
                }) =>
            {
                self.confirmation = None;
                self.feedback = Some(Err("Script run cancelled.".into()));
            }
            _ => return false,
        }
        true
    }

    fn has_active_recorder_run(&self) -> bool {
        self.active_recorder_pending()
            || self
                .confirmation
                .as_ref()
                .is_some_and(|confirmation| matches!(confirmation.run.purpose, Purpose::Recorder))
    }

    fn discard_other_runs_for_capture(&mut self, ctx: &Context) {
        if let Some(run) = self
            .pending
            .take_if(|run| run.take.is_none() && !matches!(run.purpose, Purpose::Recorder))
        {
            run.cancel.cancel();
            self.feedback = Some(Err("Script run discarded because recording started.".into()));
            ctx.request_repaint();
        }
    }

    fn poll_active_recorder(
        &mut self,
        session: Option<&ProjectSession>,
        ctx: &Context,
        available: bool,
        current: Option<&crate::record::ScriptRecorderSnapshot>,
    ) {
        if available {
            self.poll_recorder_reply(ctx);
        } else if self.awaiting_recorder() {
            self.feedback = None;
            ctx.request_repaint();
        }

        let obsolete = |run: &Pending| {
            matches!(run.purpose, Purpose::Recorder)
                && (run.cancel.is_cancelled()
                    || session.is_none_or(|session| run.stamp != session.stamp())
                    || current.is_none()
                    || run.recorder.as_ref() != current)
        };
        let pending_discarded = self.pending.take_if(|run| obsolete(run)).is_some();
        let confirmation_discarded = self
            .confirmation
            .take_if(|confirmation| obsolete(&confirmation.run))
            .is_some();
        if pending_discarded || confirmation_discarded {
            self.feedback = Some(Err(
                "The recorder changed or the request was cancelled.".into()
            ));
            ctx.request_repaint();
        }
        let Some((run, session)) = self
            .pending
            .as_ref()
            .filter(|run| matches!(run.purpose, Purpose::Recorder))
            .zip(session)
        else {
            return;
        };
        let result = match run.result.try_recv() {
            Ok(result) => result.map_err(|error| error.to_string()),
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("The script worker stopped unexpectedly.".into())
            }
        };
        let run = self.pending.take().expect("recorder run completed");
        let result = result.and_then(|(staged, _)| {
            if !matches!(staged.transport_action(), Some(PlaybackAction::Recorder(_))) {
                return Err("A run during capture must request one recorder operation.".into());
            }
            let review = self.verified_review(session)?;
            if !review
                .approval
                .as_ref()
                .is_some_and(|host| host.is_approved(review.bundle.fingerprint()))
            {
                return Err("Script approval was revoked.".into());
            }
            self.confirmation = Some(RunConfirmation {
                id: NEXT_CONFIRMATION.fetch_add(1, Ordering::Relaxed),
                run,
                staged,
                version_writer: None,
                theme: None,
            });
            Ok(())
        });
        self.feedback = result.err().map(Err);
        ctx.request_repaint();
    }
}
