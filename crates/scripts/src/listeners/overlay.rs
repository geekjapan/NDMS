// SPDX-License-Identifier: AGPL-3.0-only
// Temporary listener edits, adapted from Nota's per-script restore journal.

use super::*;
use ndms_session::{Command, TrackId};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Volume(TrackId),
    Pan(TrackId),
    Send(TrackId, u8),
    Tempo,
}

impl Target {
    fn of(command: &Command) -> Option<Self> {
        match *command {
            Command::SetVolume { track, .. } => Some(Self::Volume(track)),
            Command::SetPan { track, .. } => Some(Self::Pan(track)),
            Command::SetSend { track, bus, .. } => Some(Self::Send(track, bus)),
            Command::SetTempo { .. } => Some(Self::Tempo),
            _ => None,
        }
    }

    fn value(self, session: &ProjectSession) -> Option<f64> {
        let data = session.document().manifest();
        let node = |track| {
            session
                .track_index(track)
                .map(|index| &data["tracks"][index])
        };
        Some(match self {
            Self::Volume(track) => node(track)?["volume"].as_f64().unwrap_or(1.),
            Self::Pan(track) => node(track)?["pan"].as_f64().unwrap_or(0.),
            Self::Send(track, bus) => node(track)?["sends"][usize::from(bus)]
                .as_f64()
                .unwrap_or(0.),
            Self::Tempo => data["transport"]["bpm"].as_f64().unwrap_or(120.),
        })
    }
}

struct Change {
    target: Target,
    before: f64,
    command: Command,
}

struct Batch {
    changes: Vec<Change>,
    samples: Option<publication::PublicationCheck>,
}

pub(crate) struct Overlay {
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
    // Only replay absolute fader writes. An edit to the underlying control takes precedence.
    fn carry(
        &mut self,
        session: &ProjectSession,
        overwritten: &[Target],
    ) -> (Vec<Batch>, Vec<Command>) {
        let Some(previous) = self.preview.take().filter(Overlay::shared) else {
            return Default::default();
        };
        let mut batches = previous.batches;
        let mut commands = Vec::new();
        batches.retain_mut(|batch| {
            batch.changes.retain(|change| {
                if overwritten.contains(&change.target)
                    || change.target.value(session) != Some(change.before)
                {
                    return false;
                }
                commands.push(change.command.clone());
                true
            });
            !batch.changes.is_empty()
        });
        (batches, commands)
    }

    pub(super) fn restore(
        &mut self,
        host: &ScriptHost,
        session: &ProjectSession,
        staged: &mut StagedRun,
    ) -> Result<(), ScriptError> {
        let targets: Vec<_> = staged.commands.iter().filter_map(Target::of).collect();
        let (mut batches, mut commands) = self.carry(session, &targets);
        if commands.len() + staged.commands.len() > crate::wire::MAX_EDITS {
            return Err(ScriptError::Input("too many simultaneous listener edits"));
        }
        commands.extend_from_slice(&staged.commands);
        let preview = session.preview(staged.stamp, &commands)?;
        host.verify_staged(staged, &self.cancel)?;
        let mut changes = Vec::<Change>::new();
        for command in staged.commands.iter().rev() {
            if let Some(target) = Target::of(command)
                && !changes.iter().any(|change| change.target == target)
                && let Some(before) = target.value(session)
            {
                changes.push(Change {
                    target,
                    before,
                    command: command.clone(),
                });
            }
        }
        batches.push(Batch {
            changes,
            samples: staged.sample_publication.take(),
        });
        self.preview = Some(Overlay { preview, batches });
        Ok(())
    }

    fn after_keep(&mut self, session: &ProjectSession, targets: &[Target]) {
        let (batches, commands) = self.carry(session, targets);
        if !commands.is_empty()
            && let Ok(preview) = session.preview(session.stamp(), &commands)
        {
            self.preview = Some(Overlay { preview, batches });
        }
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
        self.after_keep(session, &[]);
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
        self.after_keep(session, &targets);
        Ok(result)
    }
}
