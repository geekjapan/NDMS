// SPDX-License-Identifier: AGPL-3.0-only
// Temporary listener edits, adapted from Nota's per-script restore journal.

use super::*;
use ndms_session::{Command, CommandSnapshot, ListenerTarget as Target};

struct Change {
    target: Target,
    command: Command,
}

/// The controls that the commands move, one by one.
fn split(commands: &[Command]) -> Option<Vec<(Target, Command)>> {
    let parts: Option<Vec<_>> = commands.iter().map(Target::split).collect();
    Some(parts?.concat())
}

fn targets(commands: &[Command]) -> Vec<Target> {
    let parts = commands.iter().filter_map(Target::split).flatten();
    parts.map(|(target, _)| target).collect()
}

/// What a listener's temporary edits depend on. They end together with any of it.
#[derive(Clone)]
struct Owner {
    approval: Arc<crate::Approval>,
    cancel: Cancellation,
    tool_grants: crate::ToolGrants,
}

struct Batch {
    changes: Vec<Change>,
    owner: Owner,
    samples: Option<publication::PublicationCheck>,
}

impl Batch {
    fn current(&self) -> bool {
        !self.owner.cancel.is_cancelled()
            && !self.owner.approval.revoked()
            && self.owner.tool_grants.check().is_ok()
            && publication::check(self.samples.as_deref()).is_ok()
    }
}

struct Layer {
    before: CommandSnapshot,
    preview: EditPreview,
    batches: Vec<Batch>,
}

/// The temporary edits of every listening script, in the order in which they were made. Scripts
/// share one project, so a later write to a control covers an earlier one by another script.
#[derive(Default)]
pub struct ListenerOverlay(Option<Layer>);

impl ListenerOverlay {
    fn current(&self) -> bool {
        self.0
            .as_ref()
            .is_none_or(|layer| layer.batches.iter().all(Batch::current))
    }

    /// The caller renders this document while the reviews, project and input grants are current.
    pub fn document(&self, session: &ProjectSession) -> Option<&ProjectDocument> {
        let layer = self.0.as_ref()?;
        (layer.preview.stamp() == session.stamp() && self.current())
            .then(|| layer.preview.document())
    }

    fn changes(&self) -> impl DoubleEndedIterator<Item = &Change> {
        self.0
            .iter()
            .flat_map(|layer| &layer.batches)
            .flat_map(|batch| &batch.changes)
    }

    /// An explicit tempo write takes over automation even at the nominal project BPM.
    pub fn tempo(&self, session: &ProjectSession) -> Option<f64> {
        self.document(session)?;
        self.changes()
            .rev()
            .find_map(|change| match change.command {
                Command::SetTempo { bpm } => Some(bpm),
                _ => None,
            })
    }

    /// The project as the handlers read it, with every temporary edit in place.
    pub(super) fn view(&self, session: &ProjectSession) -> Option<ProjectSession> {
        self.document(session)?;
        let layer = self.0.as_ref()?;
        Some(session.view_preview(&layer.preview, self.tempo(session).is_some()))
    }

    pub fn clear(&mut self) {
        self.0 = None;
    }

    /// Playback starts. The edits made while it was stopped become the project's own values,
    /// without an undo step. Nota's ScriptHost.Listeners.cs 176-191 empties its journal here.
    pub fn settle(&mut self, session: &mut ProjectSession) -> Result<(), ScriptError> {
        self.refresh(session);
        let (_, commands) = self.carry(session, &[]);
        self.clear();
        if !commands.is_empty() {
            let edit = session.preview_listener_edit(session.stamp(), &commands)?;
            session.commit_listener_edit(edit)?;
        }
        Ok(())
    }

    // Keep commands in invocation order. Solo can depend on an earlier mute.
    // A manual edit to the underlying control always takes precedence.
    fn carry(
        &self,
        session: &ProjectSession,
        overwritten: &[Target],
    ) -> (Vec<Target>, Vec<Command>) {
        let Some(layer) = &self.0 else {
            return Default::default();
        };
        layer
            .batches
            .iter()
            .filter(|batch| batch.current())
            .flat_map(|batch| &batch.changes)
            .filter(|change| {
                !overwritten.contains(&change.target)
                    && change.target.unchanged_since(&layer.before, session)
            })
            .map(|change| (change.target, change.command.clone()))
            .unzip()
    }

    // Release old input grants only after the new batch has passed validation.
    fn replace(
        &mut self,
        session: &ProjectSession,
        preview: EditPreview,
        retained: &[Target],
        new: Option<Batch>,
    ) {
        let mut batches = self.0.take().map(|old| old.batches).unwrap_or_default();
        batches.retain_mut(|batch| {
            batch
                .changes
                .retain(|change| retained.contains(&change.target));
            batch.current() && !batch.changes.is_empty()
        });
        batches.extend(new);
        self.0 = Some(Layer {
            before: session.command_snapshot(),
            preview,
            batches,
        });
    }

    fn rebase(&mut self, session: &ProjectSession, targets: &[Target]) {
        let (retained, commands) = self.carry(session, targets);
        if !commands.is_empty()
            && let Ok(preview) = session.preview(session.stamp(), &commands)
        {
            self.replace(session, preview, &retained, None);
        } else {
            self.clear();
        }
    }

    /// Drop the edits of listeners that ended and carry the others onto the current revision.
    pub fn refresh(&mut self, session: &ProjectSession) {
        if self
            .0
            .as_ref()
            .is_some_and(|layer| layer.preview.stamp() != session.stamp())
            || !self.current()
        {
            self.rebase(session, &[]);
        }
    }

    /// An explicit edit back to the stored value can leave the revision unchanged.
    /// Release only the controls the user touched, including the shared mute/solo state.
    pub fn release_manual_controls(
        &mut self,
        session: &ProjectSession,
        commands: &[Command],
    ) -> bool {
        if self.document(session).is_none() {
            return false;
        }
        let targets = targets(commands);
        if !self
            .changes()
            .any(|change| targets.contains(&change.target))
        {
            return false;
        }
        self.rebase(session, &targets);
        true
    }
}

impl ListenerSession {
    pub(super) fn restore(
        &self,
        overlay: &mut ListenerOverlay,
        host: &ScriptHost,
        session: &ProjectSession,
        staged: &mut StagedRun,
    ) -> Result<(), ScriptError> {
        let edits =
            split(&staged.commands).ok_or(ScriptError::Input("unsupported listener edit"))?;
        let targets: Vec<_> = edits.iter().map(|(target, _)| *target).collect();
        let (retained, mut commands) = overlay.carry(session, &targets);
        if commands.len() + edits.len() > crate::wire::MAX_EDITS {
            return Err(ScriptError::Input("too many simultaneous listener edits"));
        }
        commands.extend(edits.into_iter().map(|(_, command)| command));
        let preview = session.preview(staged.stamp, &commands)?;
        host.verify_staged(staged, &self.cancel)?;
        let changes = targets
            .into_iter()
            .zip(commands.into_iter().skip(retained.len()))
            .map(|(target, command)| Change { target, command })
            .collect();
        let batch = Batch {
            changes,
            owner: Owner {
                approval: self.approval.clone(),
                cancel: self.cancel.clone(),
                tool_grants: self.tool_grants.clone(),
            },
            samples: staged.sample_publication.take(),
        };
        overlay.replace(session, preview, &retained, Some(batch));
        Ok(())
    }

    pub(super) fn keep(
        &self,
        overlay: &mut ListenerOverlay,
        host: &ScriptHost,
        session: &mut ProjectSession,
        staged: StagedRun,
    ) -> Result<RunResult, ScriptError> {
        let targets = targets(&staged.commands);
        let result = host.commit_run(session, staged, &self.cancel, None)?;
        overlay.rebase(session, &targets);
        Ok(result)
    }
}
