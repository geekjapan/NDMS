// SPDX-License-Identifier: AGPL-3.0-only

//! The recovery journal of a take that a restart discarded.
//!
//! Nota keeps nothing of such a take (EngineRecordingAudio.cpp 37). NDMS keeps its journal and says
//! where it is, so only the user deletes it, after the place and the size are shown.

use super::*;
use crate::settings::{Translation, loc_format};

pub(super) struct PreviousTake {
    pub(super) journal: PathBuf,
    /// The size that the question shows. There is no question without it.
    asked: Option<u64>,
}

impl RecordingState {
    pub(super) fn discard_take(&mut self, journal: &Path) {
        self.previous_take = Some(PreviousTake {
            journal: journal.to_owned(),
            asked: None,
        });
    }

    /// A journal that is still being written, reviewed or saved cannot be deleted.
    pub(super) fn journal_in_use(&self, journal: &Path) -> bool {
        let phase = match &self.phase {
            Phase::Idle | Phase::Preparing(..) | Phase::Authorizing(..) => None,
            Phase::Capturing(capture) => Some(capture.directory()),
            Phase::Finishing(_, journal) | Phase::Saving(_, journal) => Some(journal.as_path()),
            Phase::Review(review) => Some(review.recording.directory()),
        };
        phase == Some(journal)
            || self
                .retired_slot_takes
                .iter()
                .any(|take| take.journal == journal)
            || self
                .joined_slots
                .iter()
                .any(|slot| slot.journal() == journal)
    }

    pub(super) fn draw_previous_take(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let Some(previous) = &self.previous_take else {
            return;
        };
        let place = previous.journal.display().to_string();
        // The button belongs to the message that names the journal.
        if !self
            .message
            .as_ref()
            .is_some_and(|message| message.contains(&place))
        {
            self.previous_take = None;
            return;
        }
        let ready = !self.journal_in_use(&previous.journal);
        let Some(size) = previous.asked.filter(|_| ready) else {
            if ui
                .add_enabled(ready, quiet_button(loc("Delete previous recording…")))
                .clicked()
            {
                match ndms_recording::journal_size(&previous.journal) {
                    Ok(size) => {
                        if let Some(previous) = &mut self.previous_take {
                            previous.asked = Some(size);
                        }
                    }
                    Err(error) => self.previous_take_kept(&error.to_string()),
                }
            }
            return;
        };
        let size = crate::browser::file_size(&Translation::shared(ui.ctx()), size);
        ui.label(
            RichText::new(loc_format(
                "Delete the previous recording at {0} ({1})? This cannot be undone.",
                &[&place, &size],
            ))
            .color(role("Warning")),
        );
        ui.horizontal_wrapped(|ui| {
            if ui
                .add(quiet_button(loc("Keep previous recording")))
                .clicked()
                && let Some(previous) = &mut self.previous_take
            {
                previous.asked = None;
            }
            if ui
                .add(quiet_button(loc("Delete previous recording")))
                .clicked()
            {
                actions.push(Action::Recording(RecordingAction::DeletePreviousTake));
            }
        });
    }

    /// Deletes the journal that the question named, and nothing else.
    pub(super) fn delete_previous_take(&mut self) {
        let Some(previous) = self
            .previous_take
            .as_ref()
            .filter(|previous| previous.asked.is_some())
        else {
            return;
        };
        let place = previous.journal.display().to_string();
        if self.journal_in_use(&previous.journal) {
            return;
        }
        match ndms_recording::delete_journal(&previous.journal) {
            Ok(()) => {
                self.previous_take = None;
                self.message = Some(loc_format("Deleted the recording at {0}.", &[&place]));
            }
            Err(error) => self.previous_take_kept(&error.to_string()),
        }
    }

    fn previous_take_kept(&mut self, error: &str) {
        let Some(previous) = &mut self.previous_take else {
            return;
        };
        previous.asked = None;
        self.message = Some(loc_format(
            "Could not delete the recording at {0}. {1}",
            &[&previous.journal.display().to_string(), error],
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::super::loop_mode_tests::{click, frame};
    use super::*;
    use egui::accesskit::Node;

    fn desktop() -> (Context, Desktop) {
        let ctx = Context::default();
        crate::theme::install(&ctx);
        ctx.enable_accesskit();
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
        (ctx, app)
    }

    fn journal(root: &Path) -> PathBuf {
        let config = ndms_recording::RecordingConfig {
            generation: 1,
            sample_rate: 48_000,
            start_frame: 0,
            punch_in: None,
            punch_out: None,
            loop_frames: None,
            project_loop: None,
            audio: vec![],
            midi: vec![ndms_recording::MidiRoute {
                track: 0,
                mode: ndms_recording::MidiMode::Overdub,
            }],
            session_slots: false,
            audio_queue_frames: 0,
            event_queue_capacity: 8,
        };
        let (_input, recorder) = ndms_recording::open(root, config).unwrap();
        let journal = recorder.directory().to_owned();
        recorder.finish(48_000).unwrap();
        journal
    }

    fn files(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        for entry in std::fs::read_dir(root).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files.extend(self::files(&path));
            } else {
                files.insert(path.clone(), std::fs::read(path).unwrap());
            }
        }
        files
    }

    fn nodes(output: &egui::FullOutput) -> impl Iterator<Item = &Node> {
        let update = output.platform_output.accesskit_update.as_ref().unwrap();
        update.nodes.iter().map(|(_, node)| node)
    }

    fn text(output: &egui::FullOutput, part: &str) -> bool {
        nodes(output).any(|node| {
            [node.label(), node.value()]
                .into_iter()
                .flatten()
                .any(|text| text.contains(part))
        })
    }

    const ASK: &str = "Delete previous recording…";
    const DELETE: &str = "Delete previous recording";

    /// NDMS keeps the journal that Nota drops, so its user can delete that one journal.
    #[test]
    fn f0152_only_the_user_deletes_the_journal_of_a_discarded_take() {
        let root = tempfile::tempdir().unwrap();
        let (ctx, mut app) = desktop();
        let (discarded, other) = (journal(root.path()), journal(root.path()));
        let origin = Origin::from_session(&app.workspace.as_ref().unwrap().session);
        let take = Capture::start_session(root.path(), origin, 48_000, 0, 0).unwrap();
        let current = take.directory().to_owned();
        app.recording.phase = Phase::Capturing(Box::new(take));
        app.recording.open = true;
        app.recording.message = Some(format!(
            "Take restarted. Previous recovery journal: {}",
            discarded.display()
        ));
        app.recording.discard_take(&discarded);
        let before = files(root.path());
        let kept: std::collections::BTreeMap<_, _> = before
            .iter()
            .filter(|(path, _)| !path.starts_with(&discarded))
            .map(|(path, bytes)| (path.clone(), bytes.clone()))
            .collect();
        assert!(kept.len() < before.len());
        assert!(kept.keys().any(|path| path.starts_with(&other)));
        assert!(kept.keys().any(|path| path.starts_with(&current)));

        // The question names the place and the size, and "Keep" changes nothing.
        let output = frame(&mut app, &ctx, vec![]);
        assert!(!text(&output, "cannot be undone"));
        frame(&mut app, &ctx, vec![click(&output, ASK)]);
        let output = frame(&mut app, &ctx, vec![]);
        let size: usize = before
            .iter()
            .filter(|(path, _)| path.starts_with(&discarded))
            .map(|(_, bytes)| bytes.len())
            .sum();
        assert!(size < 1024, "{size}");
        assert!(text(
            &output,
            &format!(
                "at {} ({size} B)? This cannot be undone.",
                discarded.display()
            )
        ));
        frame(
            &mut app,
            &ctx,
            vec![click(&output, "Keep previous recording")],
        );
        assert_eq!(files(root.path()), before);
        app.recording_action(RecordingAction::DeletePreviousTake, &ctx);
        assert_eq!(files(root.path()), before);

        let output = frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![click(&output, ASK)]);
        let output = frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![click(&output, DELETE)]);
        assert!(!discarded.exists());
        assert_eq!(files(root.path()), kept);
        assert_eq!(app.recording.active_take_journal(), Some(current.as_path()));
        let message = app.recording.message.as_deref().unwrap();
        assert!(message.contains(discarded.to_str().unwrap()), "{message}");
        let output = frame(&mut app, &ctx, vec![]);
        assert!(!text(&output, DELETE));
        ndms_recording::recover(&other).unwrap();
    }

    #[test]
    fn f0152_a_journal_in_use_cannot_be_deleted() {
        let root = tempfile::tempdir().unwrap();
        let (ctx, mut app) = desktop();
        let discarded = journal(root.path());
        let (_worker, receiver) = mpsc::channel();
        app.recording
            .retired_slot_takes
            .push(retry::RetiredSlotTake {
                journal: discarded.clone(),
                receiver,
            });
        app.recording.open = true;
        app.recording.message = Some(format!(
            "Take restarted. Previous recovery journal: {}",
            discarded.display()
        ));
        app.recording.discard_take(&discarded);
        let disabled = |output: &egui::FullOutput| {
            nodes(output)
                .find(|node| node.label() == Some(ASK))
                .expect("the button stays in sight")
                .is_disabled()
        };
        assert!(disabled(&frame(&mut app, &ctx, vec![])));
        app.recording.previous_take.as_mut().unwrap().asked = Some(1);
        app.recording_action(RecordingAction::DeletePreviousTake, &ctx);
        assert!(discarded.is_dir());

        app.recording.retired_slot_takes.clear();
        app.recording.previous_take.as_mut().unwrap().asked = None;
        assert!(!disabled(&frame(&mut app, &ctx, vec![])));

        // Another message takes the button with it.
        app.recording.message = Some("Recording canceled.".into());
        assert!(!text(&frame(&mut app, &ctx, vec![]), ASK));
        assert!(discarded.is_dir());
    }
}
