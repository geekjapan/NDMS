// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, ScrollArea, Ui};
use ndms_assistant::{
    ActProposal, Cancellation, Decision, ManualHit, preview_model_act, propose_act, search_manual,
};
use ndms_session::{Command, ProjectSession, Stamp, TrackId};
use serde_json::Value;

use crate::{scripting::ScriptPanel, theme};

mod history;
mod local;
mod semantic;
use local::{Context, LocalPanel, Target};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Ask,
    Act,
}

pub(crate) enum AssistantAction {
    Search,
    Preview(Stamp),
    Apply(Stamp),
    Discard,
}

#[derive(Default)]
pub(crate) struct AssistantPanel {
    mode: Mode,
    search: String,
    search_results: Option<Vec<ManualHit>>,
    semantic: Option<semantic::Worker>,
    draft: Draft,
    proposal: Option<Proposal>,
    status: Option<Status>,
    local: LocalPanel,
    history: history::History,
}

struct Proposal {
    edit: ActProposal,
    summary: Vec<String>,
    model: bool,
}

#[derive(Default)]
struct Draft {
    tempo: Option<f64>,
    track: Option<TrackId>,
    volume: Option<f64>,
    name: Option<String>,
}

struct Status {
    text: String,
    error: bool,
}

impl AssistantPanel {
    pub(crate) fn new(state_root: Option<&std::path::Path>) -> Self {
        Self {
            history: history::History::new(state_root),
            ..Self::default()
        }
    }

    pub(crate) fn project_opened(&mut self, document: &ndms_project::ProjectDocument) {
        self.mode = Mode::Ask;
        self.history.open_project(document);
    }

    pub(crate) fn project_saved(
        &mut self,
        before: &ndms_project::ProjectDocument,
        after: &ndms_project::ProjectDocument,
    ) {
        self.history.project_saved(before, after);
    }

    pub(crate) fn reset(&mut self) {
        self.semantic = None;
        self.search.clear();
        self.search_results = None;
        self.proposal = None;
        self.local.reset();
        self.draft = Draft::default();
        self.status = None;
    }

    pub(crate) fn sync_manual_search(&mut self, recording: bool) {
        if recording || self.mode != Mode::Ask {
            self.semantic = None;
        }
    }

    pub(crate) fn close_model(&mut self) {
        self.semantic = None;
        self.local.cancel();
        if self
            .proposal
            .as_ref()
            .is_some_and(|proposal| proposal.model)
        {
            self.proposal = None;
        }
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        session: Option<&ProjectSession>,
        recording: bool,
        scripts: Option<&ScriptPanel>,
    ) -> Option<AssistantAction> {
        if self.proposal.as_ref().is_some_and(|proposal| {
            session.is_none_or(|session| session.stamp() != proposal.edit.stamp())
        }) {
            self.proposal = None;
            self.status = Some(Status {
                text: "The project changed. Prepare a fresh preview.".into(),
                error: true,
            });
        }

        if self.history.show(ui, self.mode == Mode::Ask) {
            self.mode = Mode::Ask;
            self.proposal = None;
            self.draft = Draft::default();
            self.local.clear_question();
            self.status = None;
        }
        if self.mode == Mode::Ask {
            self.history.show_transcript(ui);
        }
        ui.horizontal(|ui| {
            let previous = self.mode;
            ui.selectable_value(&mut self.mode, Mode::Ask, "Ask");
            ui.selectable_value(&mut self.mode, Mode::Act, "Act · Project edits");
            if previous != self.mode {
                self.proposal = None;
                self.local.cancel();
                self.status = None;
            }
        });
        ui.separator();
        if !recording && self.mode == Mode::Ask {
            self.manual_model_controls(ui);
        }
        let action = match self.mode {
            Mode::Ask => self.show_ask(ui),
            Mode::Act => self.show_act(ui, session, recording),
        };
        if matches!(action, Some(AssistantAction::Search)) {
            ui.ctx().request_repaint();
        }
        ui.separator();
        let context = if self.mode == Mode::Act && self.proposal.is_none() && action.is_none() {
            session.and_then(|session| {
                let (track, _) = self.draft.selected(session)?;
                Some(Context {
                    target: Target {
                        stamp: session.stamp(),
                        track,
                    },
                    session,
                })
            })
        } else {
            None
        };
        let script_context = if self.mode == Mode::Ask && self.local.enabled() {
            scripts
                .zip(session)
                .and_then(|(scripts, session)| scripts.assistant_script_context(session))
        } else {
            None
        };
        if let Some(reply) = self.local.show(
            ui,
            self.mode,
            context,
            recording,
            self.history.full(),
            script_context.as_deref(),
        ) {
            match reply {
                local::Reply::Act(target, reply) => {
                    if let Some(session) = session {
                        self.receive_model_proposal(session, target, &reply);
                    }
                }
                local::Reply::Ask(turn) => {
                    if let Err(answer) = self.history.record(turn) {
                        self.local.show_unsaved_answer(answer);
                    }
                }
            }
            ui.ctx().request_repaint();
        }
        if !self.local.enabled()
            && self
                .proposal
                .as_ref()
                .is_some_and(|proposal| proposal.model)
        {
            self.proposal = None;
        }
        if let Some(query) = self.local.take_manual_query() {
            self.search = query;
            ui.ctx().request_repaint();
            return Some(AssistantAction::Search);
        }
        if let Some(status) = &self.status {
            ui.colored_label(
                if status.error {
                    theme::DANGER
                } else {
                    theme::GREEN
                },
                &status.text,
            );
        }
        action
    }

    fn receive_model_proposal(&mut self, session: &ProjectSession, target: Target, reply: &str) {
        let result = preview_model_act(
            session,
            target.stamp,
            target.track,
            reply,
            &Cancellation::default(),
        );
        match result {
            Ok(edit) => {
                let summary = model_summary(
                    session.document().manifest(),
                    edit.preview_manifest(),
                    session.track_index(target.track),
                );
                self.proposal = Some(Proposal {
                    edit,
                    summary,
                    model: true,
                });
                self.status = None;
            }
            Err(_) => {
                self.status = Some(Status {
                    text: "The local model did not return a valid edit. Retry or prepare an edit manually.".into(),
                    error: true,
                });
            }
        }
    }

    fn show_ask(&mut self, ui: &mut Ui) -> Option<AssistantAction> {
        ui.label(theme::secondary("Search the manual included with NDMS."));
        let submit = ui
            .horizontal(|ui| {
                let input = crate::theme::text_edit(
                    ui,
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text("Search manual")
                        .char_limit(256)
                        .desired_width((ui.available_width() - 94.0).max(90.0)),
                );
                if input.changed() {
                    self.search_results = None;
                }
                let clicked = ui
                    .add_enabled(
                        !self.search.trim().is_empty(),
                        theme::primary_button("Search"),
                    )
                    .clicked();
                clicked || (input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            })
            .inner;
        if let Some(results) = &self.search_results {
            if results.is_empty() {
                ui.label(theme::secondary("No manual topics matched."));
            } else {
                ScrollArea::vertical()
                    .id_salt("manual-results")
                    .max_height(250.0)
                    .show(ui, |ui| {
                        for result in results {
                            theme::panel(theme::WELL, 10, 8).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(theme::strong(result.title, 14.0));
                                ui.label(result.excerpt.replace("**", "").replace('`', ""));
                                if let Some((_, lines)) = result.source.rsplit_once('#') {
                                    ui.label(theme::secondary(format!("Nota reference · {lines}")));
                                }
                            });
                        }
                    });
            }
        }
        (submit && !self.search.trim().is_empty()).then_some(AssistantAction::Search)
    }

    fn show_act(
        &mut self,
        ui: &mut Ui,
        session: Option<&ProjectSession>,
        recording: bool,
    ) -> Option<AssistantAction> {
        let Some(session) = session else {
            ui.label("Open a project to preview an edit.");
            return None;
        };
        ui.label(theme::secondary(
            "Choose a target for the local model or prepare a manual edit.",
        ));
        if recording {
            ui.label(theme::secondary("Act is paused while recording."));
        }
        if let Some(proposal) = &self.proposal {
            theme::panel(theme::WELL, 10, 8).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(theme::strong("Review proposed changes", 14.0));
                if proposal.summary.is_empty() {
                    ui.label("The project already has these values.");
                }
                for change in &proposal.summary {
                    ui.label(change);
                }
            });
            return ui
                .horizontal(|ui| {
                    if ui
                        .add_enabled(!recording, theme::primary_button("Apply as one edit"))
                        .clicked()
                    {
                        Some(AssistantAction::Apply(proposal.edit.stamp()))
                    } else if ui.add(theme::quiet_button("Discard preview")).clicked() {
                        Some(AssistantAction::Discard)
                    } else {
                        None
                    }
                })
                .inner;
        }
        self.draft.show(ui, session);
        ui.add_enabled(
            !recording && self.draft.ready(session),
            theme::primary_button("Preview change"),
        )
        .clicked()
        .then_some(AssistantAction::Preview(session.stamp()))
    }
}

impl AssistantPanel {
    pub(crate) fn dispatch(
        &mut self,
        action: AssistantAction,
        session: Option<&mut ProjectSession>,
        recording: bool,
    ) -> bool {
        self.status = None;
        if recording
            && matches!(
                &action,
                AssistantAction::Preview(_) | AssistantAction::Apply(_)
            )
        {
            self.status = Some(Status {
                text: "Act is paused while recording.".into(),
                error: true,
            });
            return false;
        }
        match self.handle(action, session) {
            Ok(changed) => changed,
            Err(error) => {
                self.status = Some(Status {
                    text: error,
                    error: true,
                });
                false
            }
        }
    }

    fn handle(
        &mut self,
        action: AssistantAction,
        session: Option<&mut ProjectSession>,
    ) -> Result<bool, String> {
        let cancel = Cancellation::default();
        match action {
            AssistantAction::Search if self.mode == Mode::Ask => {
                self.search_results = None;
                let query = ndms_assistant::manual_query_prefix(&self.search);
                self.search_results =
                    Some(search_manual(query, 12, &cancel).map_err(|error| error.to_string())?);
                if let Some(worker) = &mut self.semantic {
                    worker.submit(query);
                }
                if query.len() < self.search.len() {
                    self.status = Some(Status {
                        text: "Searching the first part of the request. The full question is unchanged.".into(),
                        error: false,
                    });
                }
                Ok(false)
            }
            AssistantAction::Preview(stamp) if self.mode == Mode::Act => {
                let session = session.ok_or("Open a project to preview an edit.")?;
                let (commands, summary) = self.draft.commands(session);
                let edit = propose_act(
                    ndms_assistant::Mode::Act,
                    session,
                    stamp,
                    &commands,
                    &cancel,
                )
                .map_err(|error| error.to_string())?;
                self.proposal = Some(Proposal {
                    edit,
                    summary,
                    model: false,
                });
                Ok(false)
            }
            AssistantAction::Apply(stamp) if self.mode == Mode::Act => {
                let session = session.ok_or("Open a project to apply an edit.")?;
                let proposal = self
                    .proposal
                    .take()
                    .ok_or("Prepare and review a change first.")?;
                if stamp != session.stamp() || stamp != proposal.edit.stamp() {
                    return Err("The project changed. Prepare a fresh preview.".into());
                }
                let result = proposal
                    .edit
                    .resolve(session, Decision::Confirm, &cancel)
                    .map_err(|error| error.to_string())?;
                let changed = result.is_some_and(|result| result != stamp);
                self.status = Some(Status {
                    text: if changed {
                        "Changes applied. Undo reverts the entire preview."
                    } else {
                        "The project already has these values."
                    }
                    .into(),
                    error: false,
                });
                Ok(changed)
            }
            AssistantAction::Discard => {
                self.proposal = None;
                Ok(false)
            }
            _ => Err("This action is unavailable in the current mode.".into()),
        }
    }
}

impl Draft {
    fn selected<'a>(&self, session: &'a ProjectSession) -> Option<(TrackId, &'a Value)> {
        let track = self.track?;
        let index = session.track_index(track)?;
        Some((track, session.document().manifest()["tracks"].get(index)?))
    }

    fn ready(&self, session: &ProjectSession) -> bool {
        self.name
            .as_ref()
            .is_none_or(|name| !name.trim().is_empty())
            && ((self.volume.is_none() && self.name.is_none()) || self.selected(session).is_some())
            && (self.tempo.is_some() || self.volume.is_some() || self.name.is_some())
    }

    fn show(&mut self, ui: &mut Ui, session: &ProjectSession) {
        let tempo = session.document().manifest()["transport"]["bpm"]
            .as_f64()
            .unwrap_or(120.0);
        ui.horizontal(|ui| {
            if toggle(ui, &mut self.tempo, "Tempo", tempo)
                && let Some(bpm) = &mut self.tempo
            {
                ui.add(
                    egui::DragValue::new(bpm)
                        .range(20.0..=300.0)
                        .speed(0.25)
                        .suffix(" BPM"),
                )
                .on_hover_text("Proposed tempo");
            }
        });

        let tracks = session.document().manifest()["tracks"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        if tracks.is_empty() {
            return;
        }
        let selected_label = self
            .track
            .and_then(|id| session.track_index(id))
            .map(|index| track_label(&tracks[index], index));
        let previous = self.track;
        egui::ComboBox::from_label("Target track")
            .selected_text(selected_label.as_deref().unwrap_or("Choose…"))
            .show_ui(ui, |ui| {
                for (index, track) in tracks.iter().enumerate() {
                    if let Some(id) = session.track_id(index) {
                        ui.selectable_value(&mut self.track, Some(id), track_label(track, index));
                    }
                }
            });
        if self.track != previous {
            self.volume = None;
            self.name = None;
        }
        if let Some((_, track)) = self.selected(session) {
            ui.horizontal(|ui| {
                let volume = track["volume"].as_f64().unwrap_or(1.0);
                if toggle(ui, &mut self.volume, "Volume", volume)
                    && let Some(value) = &mut self.volume
                {
                    ui.add(egui::DragValue::new(value).range(0.0..=1.5).speed(0.01))
                        .on_hover_text("Proposed linear gain");
                }
            });
            ui.horizontal(|ui| {
                if toggle(
                    ui,
                    &mut self.name,
                    "Rename",
                    track["name"].as_str().unwrap_or_default().into(),
                ) && let Some(name) = &mut self.name
                {
                    crate::theme::text_edit(
                        ui,
                        egui::TextEdit::singleline(name)
                            .hint_text("New track name")
                            .char_limit(96),
                    );
                }
            });
        }
    }

    fn commands(&self, session: &ProjectSession) -> (Vec<Command>, Vec<String>) {
        let mut commands = Vec::new();
        let mut summary = Vec::new();
        if !self.ready(session) {
            return (commands, summary);
        }
        if let Some(bpm) = self.tempo {
            let old = session.document().manifest()["transport"]["bpm"]
                .as_f64()
                .unwrap_or(120.0);
            commands.push(Command::SetTempo { bpm });
            summary.push(format!("Tempo · {old} → {bpm} BPM"));
        }
        if let Some((track, value)) = self.selected(session) {
            let old_name = value["name"].as_str().unwrap_or("Untitled");
            if let Some(volume) = self.volume {
                let old_volume = value["volume"].as_f64().unwrap_or(1.0);
                commands.push(Command::SetVolume {
                    track,
                    value: volume,
                });
                summary.push(format!("{old_name:?} volume · {old_volume} → {volume}"));
            }
            if let Some(name) = &self.name {
                commands.push(Command::RenameTrack {
                    track,
                    name: name.clone(),
                });
                summary.push(format!("Track name · {old_name:?} → {name:?}"));
            }
        }
        (commands, summary)
    }
}

fn model_summary(before: &Value, after: &Value, track: Option<usize>) -> Vec<String> {
    let mut summary = Vec::new();
    let bpm = |manifest: &Value| manifest["transport"]["bpm"].as_f64().unwrap_or(120.0);
    if bpm(before) != bpm(after) {
        summary.push(format!("Tempo · {} → {} BPM", bpm(before), bpm(after)));
    }
    let Some(index) = track else {
        return summary;
    };
    let before = &before["tracks"][index];
    let after = &after["tracks"][index];
    let old_name = before["name"].as_str().unwrap_or("Untitled");
    let new_name = after["name"].as_str().unwrap_or("Untitled");
    let track = format!("Track {} ({old_name:?})", index + 1);
    if old_name != new_name {
        summary.push(format!("{track} name · {old_name:?} → {new_name:?}"));
    }
    for (key, default) in [("volume", 1.0), ("pan", 0.0)] {
        let old = before[key].as_f64().unwrap_or(default);
        let new = after[key].as_f64().unwrap_or(default);
        if old != new {
            summary.push(format!("{track} {key} · {old} → {new}"));
        }
    }
    for key in ["mute", "solo"] {
        let old = before[key].as_bool().unwrap_or(false);
        let new = after[key].as_bool().unwrap_or(false);
        if old != new {
            let state = |on| if on { "on" } else { "off" };
            summary.push(format!("{track} {key} · {} → {}", state(old), state(new)));
        }
    }
    summary
}

fn toggle<T>(ui: &mut Ui, value: &mut Option<T>, label: &str, initial: T) -> bool {
    let mut active = value.is_some();
    if ui.checkbox(&mut active, label).changed() {
        *value = active.then_some(initial);
    }
    active
}

fn track_label(track: &Value, index: usize) -> String {
    format!(
        "{} · {}",
        index + 1,
        track["name"].as_str().unwrap_or("Untitled")
    )
}

#[cfg(test)]
mod tests {
    use ndms_project::ProjectDocument;
    use ndms_session::TrackKind;

    use super::*;

    #[test]
    fn ask_searches_offline_and_rejects_edit_actions() {
        let mut panel = AssistantPanel {
            search: "tempo".into(),
            ..Default::default()
        };
        assert!(!panel.dispatch(AssistantAction::Search, None, false));
        assert!(
            panel
                .search_results
                .as_ref()
                .unwrap()
                .iter()
                .any(|hit| hit.title.contains("Tempo"))
        );
        let mut session = ProjectSession::new(ProjectDocument::new());
        let stamp = session.stamp();
        assert!(!panel.dispatch(AssistantAction::Preview(stamp), Some(&mut session), false));
        assert!(panel.proposal.is_none());
        assert_eq!(session.stamp(), stamp);
    }

    #[test]
    fn act_discard_and_stale_confirmation_preserve_history_and_explicit_apply_is_one_edit() {
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Synthetic".into(),
                }],
            )
            .unwrap();
        let mut panel = AssistantPanel {
            mode: Mode::Act,
            draft: Draft {
                tempo: Some(148.0),
                track: session.track_id(0),
                volume: Some(0.35),
                name: None,
            },
            ..Default::default()
        };
        let stamp = session.stamp();
        assert!(!panel.dispatch(AssistantAction::Preview(stamp), Some(&mut session), false));
        assert_eq!(session.stamp(), stamp);
        panel.dispatch(AssistantAction::Discard, Some(&mut session), false);
        assert!(!panel.dispatch(AssistantAction::Apply(stamp), Some(&mut session), false));
        assert_eq!(session.stamp(), stamp);

        panel.dispatch(AssistantAction::Preview(stamp), Some(&mut session), false);
        let next = session
            .apply(stamp, &[Command::SetTempo { bpm: 131.0 }])
            .unwrap();
        assert!(!panel.dispatch(AssistantAction::Apply(stamp), Some(&mut session), false));
        assert_eq!(session.stamp(), next);
        let before = session.document().manifest().clone();
        panel.dispatch(AssistantAction::Preview(next), Some(&mut session), false);
        assert!(!panel.dispatch(AssistantAction::Apply(next), Some(&mut session), true));
        assert_eq!(session.stamp(), next);
        assert!(panel.dispatch(AssistantAction::Apply(next), Some(&mut session), false));
        assert_eq!(session.document().manifest()["transport"]["bpm"], 148.0);
        assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.35);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }

    #[test]
    fn model_preview_is_discarded_on_close_and_applied_only_at_its_revision() {
        let doc = ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39,
                "transport": {"bpm": 120},
                "tracks": [{"type": 0, "name": "Calibrator", "volume": 0.5, "pan": 0, "mute": true}]
            }))
            .unwrap();
        let mut session = ProjectSession::new(doc);
        let mut panel = AssistantPanel {
            mode: Mode::Act,
            ..Default::default()
        };
        let stamp = session.stamp();
        let track = session.track_id(0).unwrap();
        let target = Target { stamp, track };
        let original = session.document().manifest().clone();
        let output = r#"{"name":"Copper","bpm":126,"pan":-0.25,"solo":true}"#;

        panel.receive_model_proposal(&session, target, output);
        let proposal = panel.proposal.as_ref().unwrap();
        assert!(proposal.model);
        assert_eq!(
            proposal.summary,
            [
                "Tempo · 120 → 126 BPM",
                "Track 1 (\"Calibrator\") name · \"Calibrator\" → \"Copper\"",
                "Track 1 (\"Calibrator\") pan · 0 → -0.25",
                "Track 1 (\"Calibrator\") mute · on → off",
                "Track 1 (\"Calibrator\") solo · off → on",
            ]
        );
        assert_eq!(session.document().manifest(), &original);
        assert!(!session.can_undo());
        panel.close_model();
        assert!(!panel.dispatch(AssistantAction::Apply(stamp), Some(&mut session), false));
        assert!(!session.can_undo());

        panel.receive_model_proposal(&session, target, output);
        assert!(panel.dispatch(AssistantAction::Apply(stamp), Some(&mut session), false));
        let track = &session.document().manifest()["tracks"][0];
        assert_eq!(track["name"], "Copper");
        assert_eq!(track["pan"], -0.25);
        assert_eq!(track["mute"], false);
        assert_eq!(track["solo"], true);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
        assert!(!session.can_undo());
        panel.receive_model_proposal(&session, target, output);
        assert!(panel.proposal.is_none());
    }
}
