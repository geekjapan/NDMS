// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::mpsc::TrySendError;
use std::task::Poll;
use std::time::Instant;

use super::*;

#[derive(Clone)]
pub(super) struct Snapshot {
    pub(super) state: PluginState,
    pub(super) picture: Option<Vec<u8>>,
    pub(super) values: Vec<(u32, f32)>,
}

pub(super) type SnapshotResult = Result<Option<(Snapshot, Vec<u32>)>, String>;

pub(super) struct SnapshotReply {
    pub(super) closed_native: bool,
    pub(super) result: SnapshotResult,
}

pub(super) struct Capture {
    started: Instant,
    reply: Option<Receiver<SnapshotReply>>,
    reopen: bool,
}

impl Snapshot {
    pub(super) fn read(
        host: &mut PluginHost,
        previous: Option<&Self>,
        original_values: &[(u32, f32)],
        picture: Option<Vec<u8>>,
    ) -> SnapshotResult {
        let state = host.save_state().map_err(|error| error.to_string())?;
        let original_values = previous.map_or(original_values, |snapshot| &snapshot.values);
        let mut values = Vec::with_capacity(original_values.len());
        for &(id, _) in original_values {
            let value = host.parameter(id).map_err(|error| error.to_string())?;
            values.push((id, value));
        }
        Ok(Self {
            state,
            values,
            picture,
        }
        .changed_since(previous, original_values))
    }

    fn changed_since(
        self,
        previous: Option<&Self>,
        original_values: &[(u32, f32)],
    ) -> Option<(Self, Vec<u32>)> {
        let changed: Vec<_> = self
            .values
            .iter()
            .zip(original_values)
            .filter_map(|(&(id, value), &(_, original))| (value != original).then_some(id))
            .collect();
        if self.picture.is_none()
            && changed.is_empty()
            && previous.is_some_and(|previous| self.state.as_bytes() == previous.state.as_bytes())
        {
            return None;
        }
        Some((self, changed))
    }
}

impl crate::devices_editor::DeviceEditor {
    pub(crate) fn has_plugin_editor(&self) -> bool {
        self.plugins.editor.is_some()
    }

    pub(crate) fn begin_project_snapshot(
        &mut self,
        session: &ProjectSession,
    ) -> Result<bool, String> {
        let Some(editor) = &mut self.plugins.editor else {
            return Ok(false);
        };
        if !editor
            .target
            .matches(session, &self.plugins.binaries, &self.plugins.rack_approved)
        {
            return Err("The plug-in editor belongs to an earlier device state.".into());
        }
        if editor.phase == Phase::CaptureFailed {
            return Err("The plug-in editor stopped before saving its settings. Dismiss it to discard those settings.".into());
        }
        if matches!(
            editor.phase,
            Phase::Opening | Phase::Saving | Phase::Closing | Phase::ClosingWindow
        ) || editor.capture.is_some()
            || editor.mcp.is_some()
        {
            return Err(
                "Wait for the plug-in editor to finish its current operation and retry.".into(),
            );
        }
        editor.capture = Some(Capture {
            started: Instant::now(),
            reply: None,
            reopen: false,
        });
        Ok(true)
    }

    pub(crate) fn poll_project_snapshot(
        &mut self,
        ctx: &Context,
        session: Option<&mut ProjectSession>,
    ) -> Poll<Result<Option<crate::playback::GraphChange>, String>> {
        let Some(editor) = &mut self.plugins.editor else {
            let error = self.plugins.notice.as_ref().map_or_else(
                || "The plug-in editor stopped before returning its state.".into(),
                |(_, error)| error.clone(),
            );
            return Poll::Ready(Err(error));
        };
        let Some(session) = session.filter(|session| {
            editor
                .target
                .matches(session, &self.plugins.binaries, &self.plugins.rack_approved)
        }) else {
            return Poll::Ready(Err(
                "The project changed or cannot be edited during this save.".into(),
            ));
        };
        match editor.poll_snapshot() {
            Poll::Pending => {
                ctx.request_repaint_after(POLL);
                Poll::Pending
            }
            Poll::Ready(result) => Poll::Ready(result.and_then(|snapshot| {
                let Some((mut snapshot, changed)) = snapshot else {
                    return Ok(None);
                };
                if editor.parameters.picture_consent.load(Ordering::Acquire) % 2 == 0 {
                    snapshot.picture = None;
                }
                let target = &mut editor.target;
                let previous = session.stamp();
                let before = snapshot
                    .picture
                    .is_some()
                    .then(|| crate::playback::RoutingEdit::before(session));
                let stamp = target
                    .state_edit(
                        snapshot.state.as_bytes().to_vec(),
                        changed,
                        snapshot.picture.take(),
                    )
                    .apply(session)
                    .map_err(|error| error.to_string())?;
                target.saved = target
                    .current_state(session)
                    .ok_or("The plug-in device disappeared during save.")?;
                editor.snapshot = Some(snapshot);
                Ok((stamp != previous).then(|| {
                    if before.is_some_and(|before| before.presentation_only(session)) {
                        crate::playback::GraphChange::Presentation
                    } else {
                        crate::playback::GraphChange::Replace
                    }
                }))
            })),
        }
    }
    pub(crate) fn finish_project_snapshot(
        &mut self,
        session: Option<&ProjectSession>,
        captured: bool,
    ) {
        let Some(editor) = &mut self.plugins.editor else {
            return;
        };
        let Some(capture) = editor.capture.take() else {
            return;
        };
        if editor.phase == Phase::CaptureFailed {
            if captured {
                self.plugins.editor = None;
            }
            return;
        }
        if capture.reopen
            && session.is_some_and(|session| {
                editor
                    .target
                    .matches(session, &self.plugins.binaries, &self.plugins.rack_approved)
            })
            && editor.request.try_send(HostCommand::Reopen).is_ok()
        {
            editor.phase = Phase::Opening;
        }
    }
}

impl ActiveEditor {
    fn poll_snapshot(&mut self) -> Poll<SnapshotResult> {
        let Some(capture) = self.capture.as_mut() else {
            return Poll::Ready(Err("The plug-in editor changed during save.".into()));
        };
        if capture.reply.is_none() {
            if !self.parameters.flush_midi(&self.request) {
                if capture.started.elapsed() < WORKER_TIMEOUT {
                    return Poll::Pending;
                }
                return Poll::Ready(Err("Timed out sending MIDI changes to the plug-in.".into()));
            }
            let (reply, receiver) = mpsc::sync_channel(1);
            match self
                .request
                .try_send(HostCommand::Snapshot(self.snapshot.clone(), reply))
            {
                Ok(()) => capture.reply = Some(receiver),
                Err(TrySendError::Full(_)) if capture.started.elapsed() < WORKER_TIMEOUT => {
                    return Poll::Pending;
                }
                Err(TrySendError::Full(_)) => {
                    return Poll::Ready(Err("Timed out reading the plug-in settings.".into()));
                }
                Err(TrySendError::Disconnected(_)) => {
                    self.phase = Phase::CaptureFailed;
                    return Poll::Ready(Err("The plug-in editor stopped.".into()));
                }
            }
        }
        match capture.reply.as_ref().expect("enqueued capture").try_recv() {
            Ok(reply) => {
                if reply.result.is_err() {
                    self.phase = Phase::CaptureFailed;
                }
                capture.reopen = reply.closed_native;
                Poll::Ready(reply.result)
            }
            // Closing, saving and reading each automated value have separate worker deadlines.
            // Keep the reply until we know whether the native window needs to be reopened.
            Err(TryRecvError::Empty) => Poll::Pending,
            Err(TryRecvError::Disconnected) => {
                self.phase = Phase::CaptureFailed;
                Poll::Ready(Err("The plug-in editor stopped.".into()))
            }
        }
    }
}

#[cfg(test)]
mod tests;
