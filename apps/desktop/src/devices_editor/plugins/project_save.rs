// SPDX-License-Identifier: AGPL-3.0-only

use std::task::Poll;
use std::time::Instant;

use super::*;
use crate::playback::{GraphChange, RoutingEdit};

/// The editors that a project save asks for their settings.
#[derive(Default)]
pub(super) struct Saving {
    waiting: Vec<DeviceId>,
    ready: Vec<(DeviceId, Settings)>,
    change: Option<GraphChange>,
}

#[derive(Clone)]
pub(super) struct Snapshot {
    pub(super) state: PluginState,
    pub(super) picture: Option<Vec<u8>>,
    pub(super) values: Vec<(u32, f32)>,
}

/// New settings with the changed parameters, or nothing new.
type Settings = Option<(Snapshot, Vec<u32>)>;
pub(super) type SnapshotResult = Result<Settings, String>;

pub(super) struct Capture {
    started: Instant,
    reply: Option<Receiver<SnapshotResult>>,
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
        let plugins = &mut self.plugins;
        for editor in plugins.editors() {
            if !editor
                .target
                .matches(session, &plugins.binaries, &plugins.rack_approved)
            {
                return Err("The plug-in editor belongs to an earlier device state.".into());
            }
            if editor.phase == Phase::CaptureFailed {
                return Err("The plug-in editor stopped before saving its settings. Dismiss it to discard those settings.".into());
            }
            if editor.phase != Phase::Closing
                && (editor.phase == Phase::Opening
                    || editor.capture.is_some()
                    || editor.mcp.is_some())
            {
                return Err(
                    "Wait for the plug-in editor to finish its current operation and retry.".into(),
                );
            }
        }
        plugins.saving = Saving::default();
        for editor in plugins.editor.iter_mut().chain(&mut plugins.behind) {
            // A closing editor gave its last settings to the project already.
            if editor.phase != Phase::Closing {
                editor.capture = Some(Capture {
                    started: Instant::now(),
                    reply: None,
                });
                plugins.saving.waiting.push(editor.target.device);
            }
        }
        Ok(!plugins.saving.waiting.is_empty())
    }

    /// The project takes the settings of all editors, or of none when one cannot answer.
    pub(crate) fn poll_project_snapshot(
        &mut self,
        ctx: &Context,
        session: Option<&mut ProjectSession>,
    ) -> Poll<Result<Option<GraphChange>, String>> {
        let plugins = &mut self.plugins;
        let ready = plugins.saving.ready.iter().map(|(device, _)| device);
        let devices = plugins.saving.waiting.iter().chain(ready);
        for device in devices {
            let Some(editor) = plugins.editor_on(*device) else {
                let error = plugins.notice.as_ref().map_or_else(
                    || "The plug-in editor stopped before returning its state.".into(),
                    |(_, error)| error.clone(),
                );
                return Poll::Ready(Err(error));
            };
            if !session.as_ref().is_some_and(|session| {
                editor
                    .target
                    .matches(session, &plugins.binaries, &plugins.rack_approved)
            }) {
                return Poll::Ready(Err(
                    "The project changed or cannot be edited during this save.".into(),
                ));
            }
        }
        for device in std::mem::take(&mut plugins.saving.waiting) {
            let editor = editors::find(&mut plugins.editor, &mut plugins.behind, device);
            match editor.expect("a waiting editor").poll_snapshot() {
                Poll::Pending => plugins.saving.waiting.push(device),
                Poll::Ready(Ok(snapshot)) => {
                    plugins.saving.ready.push((device, snapshot));
                }
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
            }
        }
        if !plugins.saving.waiting.is_empty() {
            ctx.request_repaint_after(POLL);
            return Poll::Pending;
        }
        if let Some(session) = session {
            for (device, snapshot) in std::mem::take(&mut plugins.saving.ready) {
                let editor = editors::find(&mut plugins.editor, &mut plugins.behind, device);
                if let Some(snapshot) = snapshot
                    && let Err(error) = editor.expect("a captured editor").keep_snapshot(
                        session,
                        snapshot,
                        &mut plugins.saving.change,
                    )
                {
                    return Poll::Ready(Err(error));
                }
            }
        }
        Poll::Ready(Ok(plugins.saving.change.take()))
    }

    /// Returns an edit that the caller of a failed save has not heard of.
    pub(crate) fn finish_project_snapshot(&mut self, captured: bool) -> Option<GraphChange> {
        let plugins = &mut self.plugins;
        let mut failed = Vec::new();
        for editor in plugins.editor.iter_mut().chain(&mut plugins.behind) {
            if editor.capture.take().is_some() && editor.phase == Phase::CaptureFailed && captured {
                failed.push(editor.target.device);
            }
        }
        for device in failed {
            plugins.close_editor(device);
        }
        std::mem::take(&mut plugins.saving).change
    }
}

impl ActiveEditor {
    fn keep_snapshot(
        &mut self,
        session: &mut ProjectSession,
        (mut snapshot, changed): (Snapshot, Vec<u32>),
        change: &mut Option<GraphChange>,
    ) -> Result<(), String> {
        let consent = self.parameters.picture_consent.load(Ordering::Acquire);
        if consent.is_multiple_of(2) {
            snapshot.picture = None;
        }
        let previous = session.stamp();
        let before = snapshot
            .picture
            .is_some()
            .then(|| RoutingEdit::before(session));
        let stamp = self
            .target
            .state_edit(
                snapshot.state.as_bytes().to_vec(),
                changed,
                snapshot.picture.take(),
            )
            .apply(session)
            .map_err(|error| error.to_string())?;
        if stamp != previous {
            let drawn = before.is_some_and(|before| before.presentation_only(session));
            if !drawn {
                *change = Some(GraphChange::Replace);
            } else if change.is_none() {
                *change = Some(GraphChange::Presentation);
            }
        }
        self.target.saved = self
            .target
            .current_state(session)
            .ok_or("The plug-in device disappeared during save.")?;
        self.snapshot = Some(snapshot);
        Ok(())
    }

    fn poll_snapshot(&mut self) -> Poll<SnapshotResult> {
        let Some((started, waiting)) =
            (self.capture.as_ref()).map(|capture| (capture.started, capture.reply.is_none()))
        else {
            return Poll::Ready(Err("The plug-in editor changed during save.".into()));
        };
        if waiting {
            let late = started.elapsed() >= WORKER_TIMEOUT;
            if !self.flush() {
                return if late {
                    Poll::Ready(Err("Timed out sending changes to the plug-in.".into()))
                } else {
                    Poll::Pending
                };
            }
            let (reply, receiver) = mpsc::sync_channel(1);
            match self
                .request
                .try_send(HostCommand::Snapshot(self.snapshot.clone(), reply))
            {
                Ok(()) => {
                    if let Some(capture) = &mut self.capture {
                        capture.reply = Some(receiver);
                    }
                }
                Err(TrySendError::Full(_)) if !late => return Poll::Pending,
                Err(TrySendError::Full(_)) => {
                    return Poll::Ready(Err("Timed out reading the plug-in settings.".into()));
                }
                Err(TrySendError::Disconnected(_)) => {
                    self.phase = Phase::CaptureFailed;
                    return Poll::Ready(Err("The plug-in editor stopped.".into()));
                }
            }
        }
        let reply = (self.capture.as_ref()).and_then(|capture| capture.reply.as_ref());
        match reply.expect("enqueued capture").try_recv() {
            Ok(result) => {
                if result.is_err() {
                    self.phase = Phase::CaptureFailed;
                }
                Poll::Ready(result)
            }
            // Saving and reading each automated value have separate worker deadlines.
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
