// SPDX-License-Identifier: AGPL-3.0-only
// Temporary listener edits, adapted from Nota's per-script restore journal.

use super::*;
use ndms_session::{Command, CommandSnapshot, ListenerTarget as Target};

struct Change {
    target: Target,
    command: Command,
}

struct Batch {
    changes: Vec<Change>,
    samples: Option<publication::PublicationCheck>,
}

pub(crate) struct Overlay {
    before: CommandSnapshot,
    preview: EditPreview,
    batches: Vec<Batch>,
}

impl Overlay {
    fn shared(&self) -> bool {
        self.batches
            .iter()
            .all(|batch| publication::check(batch.samples.as_deref()).is_ok())
    }

    pub(super) fn document(&self, session: &ProjectSession) -> Option<&ProjectDocument> {
        (self.preview.stamp() == session.stamp() && self.shared()).then(|| self.preview.document())
    }
}

impl ListenerSession {
    /// An explicit tempo write takes over automation even at the nominal project BPM.
    pub fn preview_tempo(&self, session: &ProjectSession) -> Option<f64> {
        self.preview(session)?;
        self.preview
            .as_ref()?
            .batches
            .iter()
            .rev()
            .flat_map(|batch| batch.changes.iter().rev())
            .find_map(|change| match change.command {
                Command::SetTempo { bpm } => Some(bpm),
                _ => None,
            })
    }

    // Keep commands in invocation order. Solo can depend on an earlier mute.
    // A manual edit to the underlying control always takes precedence.
    fn carry(
        &self,
        session: &ProjectSession,
        overwritten: &[Target],
    ) -> (Vec<Target>, Vec<Command>) {
        let Some(previous) = self.preview.as_ref().filter(|overlay| overlay.shared()) else {
            return Default::default();
        };
        previous
            .batches
            .iter()
            .flat_map(|batch| &batch.changes)
            .filter(|change| {
                !overwritten.contains(&change.target)
                    && change.target.unchanged_since(&previous.before, session)
            })
            .map(|change| (change.target, change.command.clone()))
            .unzip()
    }

    // Release old input grants only after the new batch has passed validation.
    fn replace_preview(
        &mut self,
        session: &ProjectSession,
        preview: EditPreview,
        retained: &[Target],
        new: Option<Batch>,
    ) {
        let mut batches = self
            .preview
            .take()
            .map(|old| old.batches)
            .unwrap_or_default();
        batches.retain_mut(|batch| {
            batch
                .changes
                .retain(|change| retained.contains(&change.target));
            !batch.changes.is_empty()
        });
        batches.extend(new);
        self.preview = Some(Overlay {
            before: session.command_snapshot(),
            preview,
            batches,
        });
    }

    pub(super) fn restore(
        &mut self,
        host: &ScriptHost,
        session: &ProjectSession,
        staged: &mut StagedRun,
    ) -> Result<(), ScriptError> {
        let targets = staged
            .commands
            .iter()
            .map(Target::of)
            .collect::<Option<Vec<_>>>()
            .ok_or(ScriptError::Input("unsupported listener edit"))?;
        let (retained, mut commands) = self.carry(session, &targets);
        if commands.len() + staged.commands.len() > crate::wire::MAX_EDITS {
            return Err(ScriptError::Input("too many simultaneous listener edits"));
        }
        commands.extend_from_slice(&staged.commands);
        let preview = session.preview(staged.stamp, &commands)?;
        host.verify_staged(staged, &self.cancel)?;
        let changes = targets
            .into_iter()
            .zip(commands.into_iter().skip(retained.len()))
            .map(|(target, command)| Change { target, command })
            .collect();
        let batch = Batch {
            changes,
            samples: staged.sample_publication.take(),
        };
        self.replace_preview(session, preview, &retained, Some(batch));
        Ok(())
    }

    fn rebase(&mut self, session: &ProjectSession, targets: &[Target]) {
        let (retained, commands) = self.carry(session, targets);
        if !commands.is_empty()
            && let Ok(preview) = session.preview(session.stamp(), &commands)
        {
            self.replace_preview(session, preview, &retained, None);
        } else {
            self.clear_preview();
        }
    }

    /// An explicit edit back to the stored value can leave the revision unchanged.
    /// Release only the controls the user touched, including the shared mute/solo state.
    pub fn release_manual_controls(
        &mut self,
        session: &ProjectSession,
        commands: &[Command],
    ) -> bool {
        if self.preview(session).is_none() {
            return false;
        }
        let targets: Vec<_> = commands.iter().filter_map(Target::of).collect();
        if !self.preview.as_ref().is_some_and(|overlay| {
            overlay
                .batches
                .iter()
                .flat_map(|batch| &batch.changes)
                .any(|change| targets.contains(&change.target))
        }) {
            return false;
        }
        self.rebase(session, &targets);
        true
    }

    /// Retain untouched live controls only within the project and review that created them.
    pub fn refresh_preview(&mut self, session: &ProjectSession) -> Result<(), ScriptError> {
        if self.approval.revoked()
            || self.cancel.is_cancelled()
            || session.stamp().generation != self.generation
        {
            self.clear_preview();
            return Err(ScriptError::Cancelled);
        }
        self.review.verify_session(session)?;
        self.rebase(session, &[]);
        Ok(())
    }

    pub(super) fn keep(
        &mut self,
        host: &ScriptHost,
        session: &mut ProjectSession,
        staged: StagedRun,
    ) -> Result<RunResult, ScriptError> {
        let targets: Vec<_> = staged.commands.iter().filter_map(Target::of).collect();
        let result = host.commit_run(session, staged, &self.cancel, None)?;
        self.rebase(session, &targets);
        Ok(result)
    }
}
