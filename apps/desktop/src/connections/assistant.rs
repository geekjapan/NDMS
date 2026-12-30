// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use eframe::egui::{self, Ui};
use ndms_assistant::{
    ActProposal, Cancellation, Decision, ManualHit, Mode, preview_model_act, propose_act,
    search_manual_in_language,
};
use ndms_session::{Command, DeviceKind, ProjectSession, Stamp, TrackId};
use serde_json::Value;

use crate::{scripting::ScriptPanel, theme};

mod device;
mod history;
mod local;
pub(crate) mod manual;
mod markdown;
mod semantic;
mod tools;
use local::{Context, LocalPanel, Target};

pub(crate) enum AssistantAction {
    Search,
    PollTool,
    Guide(&'static str),
    Preview(Stamp),
    Apply(Stamp),
    Discard,
}

#[derive(Default)]
pub(crate) struct AssistantPanel {
    mode: Mode,
    /// What the field holds. The question that was asked last is in `search`.
    question: String,
    search: String,
    manual_language: &'static str,
    search_results: Option<Vec<ManualHit>>,
    manual_reader: manual::Reader,
    manual_guidance: Option<&'static str>,
    manual_key: String,
    semantic: Option<semantic::Worker>,
    auto_search_paused: bool,
    installed_search: Option<std::path::PathBuf>,
    draft: Draft,
    proposal: Option<Proposal>,
    status: Option<Status>,
    local: LocalPanel,
    history: history::History,
    tool: Option<Box<tools::Call>>,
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
    device: Option<device::Device>,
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
            local: LocalPanel::open(state_root),
            ..Self::default()
        }
    }

    pub(crate) fn project_opened(&mut self, document: &ndms_project::ProjectDocument) {
        self.mode = Mode::Ask;
        self.tool = None;
        self.local.clear_question();
        self.history.open_project(document);
        self.end_manual_walk();
    }

    pub(crate) fn project_saved(
        &mut self,
        before: &ndms_project::ProjectDocument,
        after: &ndms_project::ProjectDocument,
    ) {
        if !before.root().as_os_str().is_empty() && before.root() != after.root() {
            self.cancel_turn();
            self.local.clear_question();
        }
        self.history.project_saved(before, after);
    }

    pub(crate) fn reset(&mut self) {
        self.semantic = None;
        self.question.clear();
        self.search.clear();
        self.search_results = None;
        self.manual_reader = manual::Reader::default();
        self.end_manual_walk();
        self.proposal = None;
        self.local.reset();
        self.tool = None;
        self.draft = Draft::default();
        self.status = None;
    }

    pub(crate) fn sync_manual_search(&mut self, recording: bool) {
        if recording || self.mode != Mode::Ask {
            self.semantic = None;
        }
        if recording {
            self.cancel_turn();
            self.local.cancel_discovery();
        }
    }

    pub(crate) fn cancel_turn(&mut self) {
        self.local.cancel_request();
        self.stop_tool("Stopped");
        self.proposal = None;
    }

    pub(crate) fn close_model(&mut self) {
        self.end_manual_walk();
        self.semantic = None;
        self.local.cancel();
        self.stop_tool("Stopped");
        if self
            .proposal
            .as_ref()
            .is_some_and(|proposal| proposal.model)
        {
            self.proposal = None;
        }
    }

    pub(crate) fn show_model_settings(
        &mut self,
        ui: &mut Ui,
        recording: bool,
        language: crate::settings::Language,
    ) {
        self.local.page(ui, recording, language);
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        session: Option<&ProjectSession>,
        recording: bool,
        scripts: Option<(&ScriptPanel, bool)>,
    ) -> Option<AssistantAction> {
        self.sync_manual_search(recording);
        let mut mode = self.effective_mode(recording);
        if self.proposal.as_ref().is_some_and(|proposal| {
            session.is_none_or(|session| session.stamp() != proposal.edit.stamp())
        }) {
            self.proposal = None;
            self.status = Some(Status {
                text: "The project changed. Prepare a fresh preview.".into(),
                error: true,
            });
        }

        if self.history.show(ui) {
            self.question.clear();
            self.search.clear();
            self.search_results = None;
            self.manual_reader = manual::Reader::default();
            self.mode = Mode::Ask;
            mode = Mode::Ask;
            self.proposal = None;
            self.draft = Draft::default();
            self.local.clear_question();
            self.tool = None;
            self.end_manual_walk();
            self.status = None;
        }
        let running = self.tool.as_ref().and_then(|call| call.running());
        let guide = self.history.show_transcript(ui, running);
        let guide = guide.map(|topic| self.manual_reader.begin(topic));
        ui.add_enabled_ui(!recording, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut mode, Mode::Ask, loc("Ask"));
                ui.selectable_value(&mut mode, Mode::Act, loc("Act · Project edits"));
            });
        });
        if recording {
            ui.label(theme::secondary(loc(
                "Recording is active. Ask searches the manual.",
            )));
        } else if self.mode != mode {
            self.mode = mode;
            self.history.enter_mode(mode);
            self.end_manual_walk();
            self.proposal = None;
            self.local.cancel();
            self.stop_tool("Stopped");
            self.status = None;
        }
        ui.separator();
        let script_context = if !recording && self.local.enabled() {
            scripts
                .filter(|(_, visible)| *visible)
                .map(|(panel, _)| panel)
                .zip(session)
                .and_then(|(scripts, session)| scripts.assistant_script_context(session))
        } else {
            None
        };
        if self.tool.is_some() {
            let action = self.show_tool(
                ui,
                session,
                scripts.map(|(panel, _)| panel),
                script_context.as_deref(),
            );
            return guide.or(action);
        }
        if !recording && mode == Mode::Ask {
            self.manual_model_controls(ui);
        }
        let action = match mode {
            Mode::Ask => self.show_ask(ui),
            Mode::Act => self.show_act(ui, session),
        };
        if matches!(action, Some(AssistantAction::Search)) {
            ui.ctx().request_repaint();
        }
        ui.separator();
        let can_act = mode == Mode::Act && self.proposal.is_none() && action.is_none();
        let context = if can_act {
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
        if let Some(reply) = self.local.show(
            ui,
            mode,
            context,
            recording,
            local::Access {
                session,
                device: self.draft.device.filter(|_| mode == Mode::Act),
                scripts: scripts.map(|(panel, _)| panel),
                previous: self.history.previous_question(),
                chat_full: self.history.full(),
                script_context: script_context.as_deref(),
                can_act,
                history: Some(&self.history),
                language: self.manual_language,
            },
        ) {
            match reply {
                local::Reply::Tool(words, call) => {
                    self.status = None;
                    if let Some(Err(words)) = words.map(|words| self.history.record(words)) {
                        self.local.show_unsaved_answer(words);
                    }
                    self.tool = Some(call);
                }
                local::Reply::Act(target, reply) => {
                    if let Some(session) = session {
                        self.receive_model_proposal(session, target, &reply);
                    }
                }
                local::Reply::Message(turn) => {
                    if let Err(answer) = self.history.record(turn) {
                        self.local.show_unsaved_answer(answer);
                    }
                }
                local::Reply::Summary(before, text) => {
                    self.history.insert_summary(before, text);
                }
            }
            ui.ctx().request_repaint();
        }
        for skill in self.local.take_attached() {
            // The chat shows what it can. The request is already on its way.
            let _ = self.history.record(skill);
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
            self.question.clone_from(&query);
            self.search = query;
            ui.ctx().request_repaint();
            return Some(AssistantAction::Search);
        }
        if let Some(status) = &self.status {
            ui.colored_label(
                theme::color(if status.error {
                    theme::DANGER
                } else {
                    theme::GREEN
                }),
                &status.text,
            );
        }
        guide.or(action)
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
                    &[],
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
                    text:
                        "The model did not return a valid edit. Retry or prepare an edit manually."
                            .into(),
                    error: true,
                });
            }
        }
    }

    fn show_act(
        &mut self,
        ui: &mut Ui,
        session: Option<&ProjectSession>,
    ) -> Option<AssistantAction> {
        let Some(session) = session else {
            ui.label(loc("Open a project to preview an edit."));
            return None;
        };
        ui.label(theme::secondary(crate::settings::loc(
            "Choose a target for the model or prepare a manual edit.",
        )));
        if let Some(proposal) = &self.proposal {
            theme::panel(theme::WELL, 10, 8).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(theme::strong(loc("Review proposed changes"), 14.0));
                if proposal.summary.is_empty() {
                    ui.label(loc("The project already has these values."));
                }
                for change in &proposal.summary {
                    ui.label(change);
                }
            });
            return ui
                .horizontal(|ui| {
                    if ui.add(theme::primary_button("Apply as one edit")).clicked() {
                        Some(AssistantAction::Apply(proposal.edit.stamp()))
                    } else if ui
                        .add(theme::quiet_button(loc("Discard preview")))
                        .clicked()
                    {
                        Some(AssistantAction::Discard)
                    } else {
                        None
                    }
                })
                .inner;
        }
        self.draft.show(ui, session);
        ui.add_enabled(
            self.draft.ready(session),
            theme::primary_button("Preview change"),
        )
        .clicked()
        .then_some(AssistantAction::Preview(session.stamp()))
    }
}

impl AssistantPanel {
    fn effective_mode(&self, recording: bool) -> Mode {
        if recording { Mode::Ask } else { self.mode }
    }

    pub(crate) fn dispatch(
        &mut self,
        action: AssistantAction,
        session: Option<&mut ProjectSession>,
        recording: bool,
    ) -> bool {
        self.sync_manual_search(recording);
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
        if !recording
            && self.mode == Mode::Ask
            && matches!(action, AssistantAction::Search)
            && !self.search.trim().is_empty()
        {
            self.start_installed_search();
        }
        match self.handle(action, session, self.effective_mode(recording)) {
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
        mode: Mode,
    ) -> Result<bool, String> {
        let cancel = Cancellation::default();
        match action {
            AssistantAction::Search if mode == Mode::Ask => {
                self.manual_reader = manual::Reader::default();
                self.manual_guidance = None;
                self.search_results = None;
                let query = ndms_assistant::manual_query_prefix(&self.search);
                let hits = search_manual_in_language(query, self.manual_language, 12, &cancel)
                    .map_err(|error| error.to_string())?;
                if self
                    .history
                    .record(manual::turn(&self.search, &hits))
                    .is_err()
                {
                    self.status=Some(Status{error:true,text:"Search results are available below. Start a new chat to keep more questions.".into()});
                }
                self.search_results = Some(hits);
                if let Some(worker) = &mut self.semantic {
                    worker.submit(query, self.manual_language);
                }
                if query.len() < self.search.len() {
                    self.status = Some(Status {
                        text: "Searching the first part of the request. The full question is unchanged.".into(),
                        error: false,
                    });
                }
                Ok(false)
            }
            AssistantAction::Preview(stamp) if mode == Mode::Act => {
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
            AssistantAction::Apply(stamp) if mode == Mode::Act => {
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
                .on_hover_text(loc("Proposed tempo"));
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
        egui::ComboBox::from_label(loc("Target track"))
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
            self.device = None;
        }
        if let Some((id, track)) = self.selected(session) {
            device::choose(ui, session, id, track, &mut self.device);
            ui.horizontal(|ui| {
                let volume = track["volume"].as_f64().unwrap_or(1.0);
                if toggle(ui, &mut self.volume, "Volume", volume)
                    && let Some(value) = &mut self.volume
                {
                    ui.add(egui::DragValue::new(value).range(0.0..=1.5).speed(0.01))
                        .on_hover_text(loc("Proposed linear gain"));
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
                            .hint_text(loc("New track name"))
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

/// What an edit changes on the given tracks, and what it adds to the song.
fn model_summary(
    before: &Value,
    after: &Value,
    track: Option<usize>,
    created: &[usize],
) -> Vec<String> {
    let mut summary = Vec::new();
    let bpm = |manifest: &Value| manifest["transport"]["bpm"].as_f64().unwrap_or(120.0);
    if bpm(before) != bpm(after) {
        summary.push(format!("Tempo · {} → {} BPM", bpm(before), bpm(after)));
    }
    transport_summary(&before["transport"], &after["transport"], &mut summary);
    for &index in track.iter().chain(created) {
        track_summary(
            index,
            &before["tracks"][index],
            &after["tracks"][index],
            &mut summary,
        );
    }
    let count = |manifest: &Value| manifest["tracks"].as_array().map_or(0, Vec::len);
    for index in count(before)..count(after) {
        let track = &after["tracks"][index];
        let name = track["name"].as_str().filter(|name| !name.is_empty());
        summary.push(format!(
            "New track {} · {:?}",
            index + 1,
            name.unwrap_or("Untitled")
        ));
    }
    // The user approves what this list says, so nothing may change without a line in it.
    let described = track.iter().chain(created).copied().collect::<Vec<_>>();
    other_changes(before, after, &described, &mut summary);
    summary
}

fn transport_summary(before: &Value, after: &Value, summary: &mut Vec<String>) {
    let meter = |transport: &Value| {
        let part = |key: &str| transport[key].as_i64().unwrap_or(4);
        format!(
            "{}/{}",
            part("timeSigNumerator"),
            part("timeSigDenominator")
        )
    };
    let area = |transport: &Value| {
        let beat = |key: &str| transport[key].as_f64().unwrap_or_default();
        let state = if transport["loopOn"] == true {
            "on"
        } else {
            "off"
        };
        format!(
            "{state}, beats {} to {}",
            beat("loopStart"),
            beat("loopEnd")
        )
    };
    let key = |transport: &Value| {
        transport["key"]
            .as_str()
            .filter(|key| !key.is_empty())
            .unwrap_or("none")
            .to_owned()
    };
    for (label, old, new) in [
        ("Time signature", meter(before), meter(after)),
        ("Loop", area(before), area(after)),
        ("Project key", key(before), key(after)),
    ] {
        if old != new {
            summary.push(format!("{label} · {old} → {new}"));
        }
    }
}

/// The names of the fields that differ, without those in `known`.
fn changed_fields<'a>(before: &'a Value, after: &'a Value, known: &[&str]) -> Vec<&'a str> {
    let fields = |value: &'a Value| value.as_object().into_iter().flatten();
    let mut names = fields(before)
        .chain(fields(after))
        .map(|(name, _)| name.as_str())
        .filter(|name| !known.contains(name) && before[*name] != after[*name])
        .collect::<Vec<_>>();
    names.sort_unstable();
    names.dedup();
    names
}

/// Name every change that the lines above do not describe.
fn other_changes(before: &Value, after: &Value, described: &[usize], summary: &mut Vec<String>) {
    let transport = changed_fields(
        &before["transport"],
        &after["transport"],
        &[
            "bpm",
            "timeSigNumerator",
            "timeSigDenominator",
            "loopOn",
            "loopStart",
            "loopEnd",
            "key",
        ],
    );
    let project = changed_fields(before, after, &["tracks", "transport"]);
    if !transport.is_empty() || !project.is_empty() {
        summary.push(format!(
            "Project also changes · {}",
            [transport, project].concat().join(", ")
        ));
    }
    let old = before["tracks"].as_array().map_or(&[][..], Vec::as_slice);
    for (index, old) in old.iter().enumerate() {
        let known: &[&str] = if described.contains(&index) {
            &TRACK_FIELDS
        } else {
            &[]
        };
        let fields = changed_fields(old, &after["tracks"][index], known);
        if !fields.is_empty() {
            summary.push(format!(
                "Track {} ({:?}) also changes · {}",
                index + 1,
                old["name"].as_str().unwrap_or("Untitled"),
                fields.join(", ")
            ));
        }
    }
}

/// The fields of a track that [track_summary] names when they change. Solo keeps the earlier mute
/// state in `muteBeforeSolo`.
const TRACK_FIELDS: [&str; 13] = [
    "name",
    "volume",
    "pan",
    "sends",
    "mute",
    "solo",
    "muteBeforeSolo",
    "colorIndex",
    "midiClips",
    "audioClips",
    "instrument",
    "midiEffects",
    "devices",
];

fn track_summary(index: usize, before: &Value, after: &Value, summary: &mut Vec<String>) {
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
    for bus in 0..4 {
        let old = before["sends"][bus].as_f64().unwrap_or_default();
        let new = after["sends"][bus].as_f64().unwrap_or_default();
        if old != new {
            summary.push(format!("{track} send {} · {old} → {new}", bus + 1));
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
    let color = |value: &Value| match value["colorIndex"].as_i64() {
        Some(color) if color >= 0 => color.to_string(),
        _ => "none".into(),
    };
    if color(before) != color(after) {
        summary.push(format!(
            "{track} color · {} → {}",
            color(before),
            color(after)
        ));
    }
    let rows = |value: &Value| value.as_array().cloned().unwrap_or_default();
    for (chain, title, old, new) in [
        (
            DeviceKind::Instrument,
            "instrument",
            vec![before["instrument"].clone()],
            vec![after["instrument"].clone()],
        ),
        (
            DeviceKind::Midi,
            "MIDI effect",
            rows(&before["midiEffects"]),
            rows(&after["midiEffects"]),
        ),
        (
            DeviceKind::Audio,
            "audio effect",
            rows(&before["devices"]),
            rows(&after["devices"]),
        ),
    ] {
        insert_summary(&track, chain, title, (&old, &new), summary);
    }
    for (key, title) in [("midiClips", "MIDI clip"), ("audioClips", "audio clip")] {
        clip_summary(&track, title, &before[key], &after[key], summary);
    }
}

/// Name the inserts that a chain gains, loses or changes.
fn insert_summary(
    track: &str,
    chain: DeviceKind,
    title: &str,
    (before, after): (&[Value], &[Value]),
    summary: &mut Vec<String>,
) {
    let field = if chain == DeviceKind::Audio {
        "builtinKind"
    } else {
        "kind"
    };
    let name = |insert: &Value| {
        insert[field]
            .as_i64()
            .and_then(|kind| i32::try_from(kind).ok())
            .and_then(|kind| ndms_mcp::builtin_device_name(chain, kind))
            .unwrap_or("Device")
    };
    for at in 0..before.len().max(after.len()) {
        let line = match (before.get(at), after.get(at)) {
            (None, Some(new)) => format!("{track} new {title} · {}", name(new)),
            (Some(old), None) => format!("{track} {title} {} · {} removed", at + 1, name(old)),
            (Some(old), Some(new)) if old != new => {
                let on = |insert: &Value| insert["bypassed"] != true;
                let state = |insert| if on(insert) { "on" } else { "bypassed" };
                let subject = format!("{track} {title} {} ({})", at + 1, name(new));
                if on(old) == on(new) {
                    format!("{subject} · settings change")
                } else {
                    format!("{subject} · {} → {}", state(old), state(new))
                }
            }
            _ => continue,
        };
        summary.push(line);
    }
}

/// Name the clips that a track gains, loses or changes.
fn clip_summary(
    track: &str,
    title: &str,
    before: &Value,
    after: &Value,
    summary: &mut Vec<String>,
) {
    let list = |value: &Value| value.as_array().map_or(0, Vec::len);
    for clip in 0..list(before).max(list(after)) {
        let (old, new) = (&before[clip], &after[clip]);
        if old == new {
            continue;
        }
        let area = |clip: &Value| {
            let beat = |key: &str| clip[key].as_f64().unwrap_or_default();
            let start = beat("startBeat");
            format!("beats {start} to {}", start + beat("lengthBeats"))
        };
        let start = new["startBeat"].as_f64().unwrap_or_default();
        let (had, has) = (list(&old["notes"]), list(&new["notes"]));
        let known = summary.len();
        if old.is_null() {
            summary.push(format!("{track} new {title} · {}", area(new)));
        } else if new.is_null() {
            summary.push(format!("{track} {title} {} removed", clip + 1));
            continue;
        } else if area(old) != area(new) {
            summary.push(format!(
                "{track} {title} {} · {} → {}",
                clip + 1,
                area(old),
                area(new)
            ));
        }
        if has > had {
            summary.push(format!(
                "{track} {title} at beat {start} · {had} → {has} notes"
            ));
        }
        if summary.len() == known {
            summary.push(format!("{track} {title} {} · content changes", clip + 1));
        }
    }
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
                ..Default::default()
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
        assert!(!panel.dispatch(AssistantAction::Apply(next), Some(&mut session), false));
        assert!(!panel.dispatch(AssistantAction::Preview(next), Some(&mut session), false));
        assert!(panel.dispatch(AssistantAction::Apply(next), Some(&mut session), false));
        assert_eq!(session.document().manifest()["transport"]["bpm"], 148.0);
        assert_eq!(session.document().manifest()["tracks"][0]["volume"], 0.35);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }

    #[test]
    fn recording_enforces_manual_ask_and_retires_act_until_fresh_approval() {
        let mut session = synthetic_model_session();
        let original = session.document().manifest().clone();
        let stamp = session.stamp();
        let track = session.track_id(0).unwrap();
        let target = Target { stamp, track };
        let mut panel = AssistantPanel {
            mode: Mode::Act,
            search: "tempo".into(),
            ..Default::default()
        };
        panel.receive_model_proposal(&session, target, r#"{"bpm":140}"#);
        let pending = panel
            .local
            .stage_reply(Some(target), None, Ok(r#"{"bpm":150}"#.into()));

        panel.sync_manual_search(true);
        assert!(pending.is_cancelled());
        assert!(panel.proposal.is_none());
        assert!(matches!(panel.effective_mode(true), Mode::Ask));
        assert!(!panel.dispatch(AssistantAction::Search, Some(&mut session), true));
        assert!(
            panel
                .search_results
                .as_ref()
                .is_some_and(|results| !results.is_empty())
        );

        let ask = panel
            .local
            .stage_reply(None, Some("tempo"), Ok("Model answer".into()));
        panel.sync_manual_search(true);
        assert!(ask.is_cancelled());
        panel.sync_manual_search(false);
        assert!(matches!(panel.effective_mode(false), Mode::Act));
        assert!(!panel.dispatch(AssistantAction::Apply(stamp), Some(&mut session), false));
        assert_eq!(session.document().manifest(), &original);
        assert!(!session.can_undo());

        panel.receive_model_proposal(&session, target, r#"{"bpm":145}"#);
        assert!(panel.dispatch(AssistantAction::Apply(stamp), Some(&mut session), false));
        assert_eq!(session.document().manifest()["transport"]["bpm"], 145.0);
    }

    #[test]
    fn history_change_cancels_pending_act_and_retires_its_preview() {
        let mut session = synthetic_model_session();
        let stamp = session.stamp();
        let target = Target {
            stamp,
            track: session.track_id(0).unwrap(),
        };
        let mut panel = AssistantPanel {
            mode: Mode::Act,
            ..Default::default()
        };
        panel.receive_model_proposal(&session, target, r#"{"bpm":140}"#);
        let pending = panel
            .local
            .stage_reply(Some(target), None, Ok(r#"{"bpm":150}"#.into()));

        panel.cancel_turn();
        assert!(pending.is_cancelled());
        assert!(!panel.dispatch(AssistantAction::Apply(stamp), Some(&mut session), false));
        assert_eq!(session.stamp(), stamp);
        assert!(!session.can_undo());
    }

    #[test]
    #[ignore = "requires an explicitly approved local inference runtime with installed weights"]
    fn approved_local_model_act_reverts_with_one_undo() {
        // Set these only for an approved inference server with request logging disabled.
        assert_eq!(std::env::var("NDMS_P27_APPROVE").as_deref(), Ok("1"));
        let protocol = match std::env::var("NDMS_P27_PROTOCOL").as_deref() {
            Ok("openai") => ndms_assistant::ModelProtocol::OpenAi,
            Ok("ollama") => ndms_assistant::ModelProtocol::Ollama,
            _ => panic!("set NDMS_P27_PROTOCOL to openai or ollama"),
        };
        let address = std::env::var("NDMS_P27_SOCKET")
            .expect("set NDMS_P27_SOCKET to the approved numeric loopback socket")
            .parse::<std::net::SocketAddr>()
            .expect("numeric loopback socket required");
        let name =
            std::env::var("NDMS_P27_MODEL").expect("set NDMS_P27_MODEL to the installed model");
        let address = ndms_assistant::ModelAddress::parse(&address.to_string(), protocol).unwrap();
        // Without permission for other computers, only a loopback address is accepted.
        let endpoint = ndms_assistant::ModelServer::new(protocol, address, None, false)
            .and_then(|server| server.model(&name))
            .expect("approved model");
        let mut session = synthetic_model_session();
        let original = session.document().manifest().clone();
        let stamp = session.stamp();
        let track = session.track_id(0).unwrap();
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_micros();
        let name = format!("Copper-{nonce}");
        let bpm = 126 + nonce % 19;
        let prompt = ndms_assistant::act_prompt(
            &format!("Set tempo to {bpm} BPM and rename the track to {name}."),
            &session,
            track,
        )
        .unwrap();
        let reply = endpoint
            .reply(&prompt, &Cancellation::default())
            .expect("approved service must return one inference result");

        let mut panel = AssistantPanel {
            mode: Mode::Act,
            ..Default::default()
        };
        panel.receive_model_proposal(&session, Target { stamp, track }, &reply);
        let proposal = panel.proposal.as_ref().expect("valid model edit preview");
        let preview = proposal.edit.preview_manifest();
        assert!(
            preview["transport"]["bpm"] == f64::from(bpm) && preview["tracks"][0]["name"] == name
        );
        assert_eq!(proposal.edit.commands().len(), 2);
        assert_eq!(session.document().manifest(), &original);
        assert!(!session.can_undo());

        assert!(panel.dispatch(AssistantAction::Apply(stamp), Some(&mut session), false));
        assert_eq!(session.stamp().revision, stamp.revision + 1);
        assert!(session.document().manifest()["transport"]["bpm"] == f64::from(bpm));
        assert!(session.document().manifest()["tracks"][0]["name"] == name);
        session
            .undo(session.stamp())
            .expect("undo the entire model edit");
        assert_eq!(session.document().manifest(), &original);
        assert!(!session.can_undo());
    }

    fn synthetic_model_session() -> ProjectSession {
        ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(serde_json::json!({
                    "formatVersion": 39,
                    "transport": {"bpm": 120},
                    "tracks": [{"type": 0, "name": "Calibrator", "volume": 0.5, "pan": 0}]
                }))
                .unwrap(),
        )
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
