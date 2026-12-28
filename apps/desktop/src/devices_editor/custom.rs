// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{self, RichText, Ui};
use ndms_custom::{Kind, ProgramDigest};
use ndms_engine::custom::CustomTelemetry;
use ndms_session::{Command, ProjectSession, Stamp};

use crate::custom_devices::{
    Action, Device, Notice, Review, Target,
    library::{Card, CardLibrary},
};
use crate::theme::{self, WARNING};

mod faceplate;
mod patch;

#[derive(Default)]
pub(super) struct Inspector {
    request: Option<Action>,
    file_request: Option<(Stamp, Device, Asset)>,
    imported_sample: Option<(Stamp, Command)>,
    current: Option<Selection>,
    mcp_draft: Option<(Device, Draft, String)>,
    faceplate: faceplate::Editor,
}

#[derive(Clone, Copy)]
enum Asset {
    Source(Kind),
    Sample(u8),
    Export,
}

struct Selection {
    stamp: Stamp,
    device: Device,
    review: Option<Arc<Review>>,
    inspected: bool,
    telemetry: Option<Arc<CustomTelemetry>>,
    remembered: bool,
    library: CardLibrary,
    save_name: Option<String>,
    feedback: Option<Result<&'static str, String>>,
    draft: Option<Draft>,
    knobs: BTreeMap<u32, f64>,
}

struct Draft {
    stamp: Stamp,
    source: String,
    samples: Vec<(u8, Vec<u8>)>,
    patch_editor: patch::Editor,
    validation: Option<Result<(), String>>,
    submitted: bool,
}

impl Inspector {
    pub(super) fn clear_mcp_draft_if_stale(&mut self, stamp: Option<Stamp>) {
        if self
            .mcp_draft
            .as_ref()
            .is_some_and(|(_, draft, _)| Some(draft.stamp) != stamp)
        {
            self.mcp_draft = None;
        }
    }

    pub(super) fn stage_mcp_draft(
        &mut self,
        session: &ProjectSession,
        track: ndms_session::TrackId,
        slot: usize,
        source: &str,
        request: &str,
    ) -> Result<(), String> {
        let stamp = session.stamp();
        self.clear_mcp_draft_if_stale(Some(stamp));
        if self.mcp_draft.is_some() {
            return Err("Review or discard the pending MCP device draft first.".into());
        }
        let stage = ndms_session::DeviceKind::Audio;
        let index = session.track_index(track).ok_or("Unknown track.")?;
        let value = session.document().manifest()["tracks"][index]["devices"]
            .get(slot)
            .ok_or("Unknown audio effect.")?;
        if crate::custom_devices::kind(stage, value) != Some(Kind::Audio) {
            return Err("The selected insert is not a Custom audio effect.".into());
        }
        let id = session
            .device_id(track, stage, slot)
            .ok_or("Unknown audio effect.")?;
        validate(source, Kind::Audio)?;
        self.mcp_draft = Some((
            Device { track, id, stage },
            Draft {
                stamp,
                source: source.to_owned(),
                samples: Vec::new(),
                patch_editor: patch::Editor::default(),
                validation: None,
                submitted: false,
            },
            request.to_owned(),
        ));
        Ok(())
    }

    pub(super) fn take_action(&mut self) -> Option<Action> {
        self.take_action_with_picker(|asset| match asset {
            Asset::Source(_) => crate::chooser::FileDialog::new()
                .set_title("Load a custom DSP file into the draft")
                .add_filter("Custom DSP", &["js", "notadevice"])
                .pick_file(),
            Asset::Sample(_) => crate::chooser::FileDialog::new()
                .set_title("Load a WAV into the custom instrument")
                .add_filter("WAV", &["wav"])
                .pick_file(),
            Asset::Export => crate::files::choose_destination(
                "Export custom device",
                "Custom device",
                "notadevice",
                None,
            ),
        })
    }

    fn take_action_with_picker(
        &mut self,
        pick: impl FnOnce(Asset) -> Option<PathBuf>,
    ) -> Option<Action> {
        if let Some((stamp, device, asset)) = self.file_request.take()
            && let Some(selection) = self
                .current
                .as_mut()
                .filter(|state| state.stamp == stamp && state.device == device)
            && (!matches!(asset, Asset::Source(_)) || selection.draft.is_some())
            && let Some(path) = pick(asset)
        {
            match asset {
                Asset::Export => {
                    return Some(Action::Export {
                        stamp,
                        device,
                        path,
                        reviewed: selection.review.clone(),
                    });
                }
                Asset::Source(kind) => match crate::custom_devices::import::draft(&path, kind) {
                    Ok(file) => {
                        selection.draft = Some(Draft {
                            stamp,
                            source: file.source,
                            samples: file.samples,
                            patch_editor: patch::Editor::default(),
                            validation: None,
                            submitted: false,
                        });
                        selection.feedback = Some(Ok(
                            "File loaded into the draft. Validate and save it to the project.",
                        ));
                    }
                    Err(error) => selection.feedback = Some(Err(error)),
                },
                Asset::Sample(slot) => match crate::custom_devices::import::sample(&path) {
                    Ok(wav) => {
                        self.imported_sample = Some((
                            stamp,
                            Command::SetCustomDeviceSample {
                                device: device.id,
                                slot,
                                wav: Some(wav),
                            },
                        ));
                    }
                    Err(error) => selection.feedback = Some(Err(error)),
                },
            }
        }
        self.request.take()
    }

    pub(super) fn take_command(&mut self, session: Option<&ProjectSession>) -> Option<Command> {
        let (stamp, command) = self.imported_sample.take()?;
        if session.is_some_and(|session| session.stamp() == stamp) {
            Some(command)
        } else {
            if let Some(selection) = &mut self.current {
                selection.feedback = Some(Err(
                    "The project changed before the sample could be added.".into(),
                ));
            }
            None
        }
    }

    pub(super) fn receive(&mut self, result: Result<Option<Notice>, String>) {
        let Some(current) = &mut self.current else {
            return;
        };
        match result {
            Ok(Some(Notice::Inspected {
                review,
                telemetry,
                remembered,
                library,
            })) if Target::Track(current.device) == review.target => {
                let saved = current
                    .draft
                    .as_ref()
                    .is_some_and(|draft| draft.submitted && draft.source == review.source);
                if saved {
                    current.draft = None;
                    current.feedback = Some(Ok(
                        "Saved to the project. Review this version before approving playback.",
                    ));
                } else {
                    current.feedback = None;
                }
                current.review = Some(review);
                current.inspected = true;
                current.library = library;
                current.telemetry = telemetry;
                current.remembered = remembered;
            }
            Ok(Some(Notice::Approved {
                device,
                telemetry,
                remembered,
            })) if Target::Track(current.device) == device => {
                current.telemetry = Some(telemetry);
                current.remembered = remembered;
                current.feedback = Some(Ok(if remembered {
                    "Approved and remembered on this computer. Press Play to load this version."
                } else {
                    "Approved for this open project. Press Play to load this version."
                }));
            }
            Ok(Some(Notice::Revoked(device))) if Target::Track(current.device) == device => {
                current.telemetry = None;
                current.remembered = false;
                current.feedback = Some(Ok(
                    "Approval revoked. Live and prepared renders lose access to this program.",
                ));
            }
            Ok(Some(Notice::LibrarySaved(device, library))) if current.device == device => {
                current.library = library;
                current.save_name = None;
                current.feedback = Some(Ok("Custom device saved to the library."));
            }
            Ok(Some(Notice::LibraryUsed(device))) if current.device == device => {
                current.feedback = Some(Ok(
                    "Saved version copied to the project. Review it before playback.",
                ));
            }
            Ok(Some(Notice::Exported(device))) if current.device == device => {
                current.feedback = Some(Ok("Custom device exported."));
            }
            Ok(Some(Notice::Forgotten)) if current.review.is_some() => {
                let stamp = current.stamp;
                let device = current.device;
                current.telemetry = None;
                current.remembered = false;
                self.request = Some(Action::Inspect {
                    stamp,
                    device: device.into(),
                });
            }
            Ok(Some(Notice::Inactive)) => {
                current.telemetry = None;
                current.feedback = Some(Ok("This program has no active approval."));
            }
            Ok(Some(Notice::FaultCleared)) => {
                current.feedback = Some(Ok("Fault reset requested."));
            }
            Err(error) => current.feedback = Some(Err(error)),
            _ => {}
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        device: Device,
        kind: Kind,
        saved: bool,
        commands: &mut Vec<Command>,
    ) {
        let stamp = session.stamp();
        if self.current.as_ref().is_none_or(|state| {
            state.stamp.generation != stamp.generation || state.device != device
        }) {
            self.faceplate = faceplate::Editor::default();
            self.current = Some(Selection {
                stamp,
                device,
                review: None,
                inspected: false,
                telemetry: None,
                remembered: false,
                library: CardLibrary::default(),
                save_name: None,
                feedback: None,
                draft: None,
                knobs: BTreeMap::new(),
            });
        }
        self.clear_mcp_draft_if_stale(Some(stamp));
        let selection = self.current.as_mut().expect("device selection");
        if selection.stamp != stamp {
            selection.stamp = stamp;
            selection.review = None;
            let submitted = selection
                .draft
                .as_ref()
                .is_some_and(|draft| draft.submitted);
            if saved && (selection.inspected || submitted) {
                self.request = Some(Action::Inspect {
                    stamp,
                    device: device.into(),
                });
                ui.ctx().request_repaint();
            }
            selection.library = CardLibrary::default();
            selection.save_name = None;
            selection.telemetry = None;
            selection.remembered = false;
            selection.feedback = None;
            selection.knobs.clear();
            self.faceplate.refresh();
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::strong("Custom DSP", 13.0));
            if let Some(program) = selection
                .review
                .as_ref()
                .and_then(|review| review.validation.as_ref().ok())
                .filter(|program| program.kind == Kind::Instrument)
            {
                let active = selection
                    .telemetry
                    .as_ref()
                    .map_or(0, |t| t.active_voices());
                ui.label(theme::secondary(format!(
                    "Voices {active}/{}",
                    program.voices
                )));
            }
        });
        ui.label(theme::secondary(
            "Custom DSP needs approval. You can remember approval for this exact source and samples.",
        ));
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(saved, egui::Button::new("Inspect saved source"))
                .clicked()
            {
                self.request = Some(Action::Inspect { stamp, device: device.into() });
            }
            if ui
                .add_enabled(saved, egui::Button::new("Export device…"))
                .on_hover_text("Export the saved source and its sample slots.")
                .clicked()
            {
                self.file_request = Some((stamp, device, Asset::Export));
            }
            let review = selection.review.as_ref();
            let editable = !saved
                || review.is_some()
                || selection.feedback.as_ref().is_some_and(Result::is_err);
            let button = if saved { "Edit source" } else { "Write source" };
            if selection.draft.is_none()
                && ui
                    .add_enabled(editable, egui::Button::new(button))
                    .on_disabled_hover_text("Inspect the saved source first.")
                    .clicked()
            {
                selection.draft = Some(Draft {
                    stamp,
                    source: review
                        .map_or_else(|| starter(kind).to_owned(), |review| review.source.clone()),
                    samples: Vec::new(),
                    patch_editor: patch::Editor::default(),
                    validation: None,
                    submitted: false,
                });
            }
            if ui
                .button("Revoke approval")
                .on_hover_text("Deactivate this version. If remembered, also forget it on this computer and deactivate all matching devices.")
                .clicked()
            {
                self.request = Some(Action::Revoke { stamp, device: device.into() });
            }
        });
        if selection.draft.is_none()
            && selection.library.available
            && let Some(review) = &selection.review
        {
            ui.label(theme::strong(&selection.library.name, 13.0));
            let mut intent = None;
            let mut focus_name = false;
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(selection.library.can_save, egui::Button::new("Save"))
                    .on_hover_text("Save this project version in the device library.")
                    .on_disabled_hover_text("Several saved copies share this name. Use Save as.")
                    .clicked()
                {
                    intent = Some(Card::Save);
                }
                if selection.save_name.is_none() && ui.button("Save as…").clicked() {
                    selection.save_name = Some(String::new());
                    focus_name = true;
                }
                if selection.library.differs && ui.button("Use the saved version").clicked() {
                    intent = Some(Card::UseSaved);
                }
            });
            if let Some(name) = &mut selection.save_name {
                let cancel = ui
                    .horizontal_wrapped(|ui| {
                        let label = ui.label("New device name");
                        let field = ui
                            .add(
                                egui::TextEdit::singleline(name)
                                    .desired_width(140.0)
                                    .char_limit(64),
                            )
                            .labelled_by(label.id);
                        if focus_name {
                            field.request_focus();
                        }
                        let enter = field.lost_focus()
                            && ui.input(|input| input.key_pressed(egui::Key::Enter));
                        let valid = !name.trim().is_empty();
                        let save = ui.add_enabled(valid, egui::Button::new("Save copy"));
                        if valid && (enter || save.clicked()) {
                            intent = Some(Card::SaveAs(name.clone()));
                        }
                        ui.button("Cancel").clicked()
                    })
                    .inner;
                if cancel {
                    selection.save_name = None;
                }
            }
            if let Some(intent) = intent {
                self.request = Some(Action::Library {
                    stamp,
                    device,
                    review: Arc::clone(review),
                    expected: selection.library.matching.clone(),
                    intent,
                });
            }
        }
        if let Some((_, _, request)) = self
            .mcp_draft
            .as_ref()
            .filter(|(target, _, _)| *target == device)
        {
            let (open, discard) = ui
                .horizontal_wrapped(|ui| {
                    ui.label(format!("MCP draft · {request}"));
                    (
                        ui.add_enabled(
                            selection.draft.is_none(),
                            egui::Button::new("Review MCP draft"),
                        )
                        .clicked(),
                        ui.button("Discard MCP draft").clicked(),
                    )
                })
                .inner;
            if open || discard {
                let (_, draft, _) = self.mcp_draft.take().expect("current device draft");
                if open {
                    selection.draft = Some(draft);
                }
            }
        }
        if let Some(message) = &selection.feedback {
            match message {
                Ok(text) => ui.label(*text),
                Err(error) => ui.label(RichText::new(error).color(WARNING)),
            };
        }
        if selection.draft.is_some() {
            if ui.button("Load DSP file into draft…").clicked() {
                self.file_request = Some((stamp, device, Asset::Source(kind)));
            }
            edit_source(ui, selection, kind, commands);
            return;
        }
        let has_faceplate = saved
            && self.faceplate.show(
                ui,
                session,
                device,
                selection.telemetry.as_deref(),
                commands,
            );
        let Some(review) = &selection.review else {
            return;
        };
        match &review.validation {
            Ok(program) => {
                ui.label(format!(
                    "Validated {:?} DSP · {} parameters",
                    program.kind,
                    program.parameters.len()
                ));
                ui.label(theme::secondary(format!("Program digest {}", program.digest))).on_hover_text(
                    "Approval applies to this exact compiled program for this device in the open project.",
                );
                if !has_faceplate && !program.parameters.is_empty() {
                    ui.collapsing("Program parameters", |ui| {
                        for parameter in &program.parameters {
                            let current = review.normalized(parameter);
                            let value = selection
                                .knobs
                                .entry(parameter.id)
                                .or_insert_with(|| parameter.display(current));
                            let response = ui.add(
                                egui::Slider::new(value, parameter.minimum..=parameter.maximum)
                                    .text(&parameter.name)
                                    .suffix(&parameter.unit)
                                    .step_by(match parameter.curve {
                                        ndms_custom::Curve::Stepped
                                        | ndms_custom::Curve::Toggle => 1.0,
                                        _ => 0.0,
                                    }),
                            );
                            let normalized = parameter.normalized(*value) as f32;
                            if (response.drag_stopped()
                                || response.changed() && !response.dragged())
                                && normalized != current as f32
                            {
                                commands.push(Command::SetCustomDeviceParameter {
                                    device: device.id,
                                    parameter_id: parameter.id,
                                    normalized,
                                });
                            }
                        }
                    });
                }
            }
            Err(error) => {
                ui.label(RichText::new(error).color(WARNING));
            }
        }
        if kind == Kind::Instrument && review.validation.is_ok() {
            ui.collapsing("Sample slots", |ui| {
                for (slot, fingerprint) in review.samples.iter().enumerate() {
                    ui.push_id(slot, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let empty = *fingerprint == [0; 32];
                            let label = if empty {
                                format!("Slot {} · Empty", slot + 1)
                            } else {
                                format!("Slot {} · Bound", slot + 1)
                            };
                            ui.label(label).on_hover_text(if empty {
                                "No sample is bound.".into()
                            } else {
                                ProgramDigest::from_bytes(*fingerprint).to_string()
                            });
                            let slot = slot as u8;
                            if ui.button("Load WAV…").clicked() {
                                self.file_request = Some((stamp, device, Asset::Sample(slot)));
                            }
                            if !empty && ui.button("Remove").clicked() {
                                commands.push(Command::SetCustomDeviceSample {
                                    device: device.id,
                                    slot,
                                    wav: None,
                                });
                            }
                        });
                    });
                }
            });
        }
        egui::ScrollArea::vertical()
            .id_salt("custom-source-text")
            .max_height(160.0)
            .show(ui, |ui| {
                crate::theme::text_edit(
                    ui,
                    egui::TextEdit::multiline(&mut review.source.as_str())
                        .code_editor()
                        .desired_width(f32::INFINITY),
                );
            });
        if ui
            .add_enabled(
                review.validation.is_ok() && selection.telemetry.is_none(),
                egui::Button::new("Approve this version"),
            )
            .clicked()
        {
            self.request = Some(Action::Approve {
                stamp,
                review: Arc::clone(review),
            });
        }
        if ui
            .add_enabled(
                review.validation.is_ok() && !selection.remembered,
                egui::Button::new("Approve and remember on this computer"),
            )
            .on_hover_text("Allow the same validated Custom DSP and samples when opening any project on this computer.")
            .clicked()
        {
            self.request = Some(Action::Remember {
                stamp,
                review: Arc::clone(review),
            });
        }
        if selection.remembered {
            ui.label(theme::secondary("Approval remembered on this computer"));
        }
        if let Some(telemetry) = &selection.telemetry {
            let (fault, beat, instruction) = telemetry.fault();
            ui.label(theme::secondary(format!(
                "Approved · DSP load {:.1}%",
                telemetry.load() * 100.0
            )));
            if fault != 0 {
                let reason = match fault {
                    1 => "Non-finite DSP output",
                    3 => "Program approval was revoked",
                    _ => "DSP processing halted",
                };
                let message = if instruction >= 0 {
                    format!("{reason} at beat {beat:.2}, instruction {instruction}")
                } else {
                    format!("{reason} at beat {beat:.2}")
                };
                ui.label(RichText::new(message).color(WARNING));
                if ui.button("Clear DSP fault").clicked() {
                    self.request = Some(Action::ClearFault {
                        stamp,
                        device: device.into(),
                    });
                }
            }
        }
    }
}

fn edit_source(ui: &mut Ui, selection: &mut Selection, kind: Kind, commands: &mut Vec<Command>) {
    let draft = selection.draft.as_mut().expect("active draft");
    let reverted = draft.stamp != selection.stamp;
    if reverted {
        ui.label(
            RichText::new(
                "The project changed during editing. Copy the draft before reopening the source.",
            )
            .color(WARNING),
        );
    }
    let patch_source = ndms_session::device_patch::DevicePatch::looks_like(&draft.source);
    let changed = if patch_source {
        // Keep the JSON disclosure and draft actions reachable below the graph.
        let remaining = ui.clip_rect().bottom() - ui.next_widget_position().y;
        let mut changed = egui::ScrollArea::vertical()
            .id_salt("custom-patch-board")
            .max_height((remaining - 6.0 * ui.spacing().interact_size.y).max(236.0))
            .show(ui, |ui| draft.patch_editor.edit(ui, &mut draft.source))
            .inner;
        egui::CollapsingHeader::new("Patch JSON")
            .default_open(true)
            .show(ui, |ui| {
                if source_text(ui, &mut draft.source) {
                    draft.patch_editor = patch::Editor::default();
                    changed = true;
                }
            });
        changed
    } else {
        source_text(ui, &mut draft.source)
    };
    if changed {
        draft.validation = None;
        draft.submitted = false;
    }
    if !draft.samples.is_empty() {
        ui.label(format!("Imported sample slots: {}", draft.samples.len()));
    }
    if let Some(result) = &draft.validation {
        match result {
            Ok(()) => ui.label(theme::secondary(
                "Draft validated. Save it to the project, then review it for playback.",
            )),
            Err(error) => ui.label(RichText::new(error).color(WARNING)),
        };
    }
    let close = ui
        .horizontal_wrapped(|ui| {
            if ui.button("Validate draft").clicked() {
                draft.validation = Some(validate(&draft.source, kind));
            }
            if ui
                .add_enabled(
                    !reverted && draft.validation.as_ref().is_some_and(Result::is_ok),
                    egui::Button::new("Save source"),
                )
                .clicked()
            {
                commands.push(Command::SetCustomDeviceSource {
                    device: selection.device.id,
                    source: draft.source.clone(),
                });
                // Release the old sample space before applying the replacement slots.
                for (slot, _) in &draft.samples {
                    commands.push(Command::SetCustomDeviceSample {
                        device: selection.device.id,
                        slot: *slot,
                        wav: None,
                    });
                }
                for (slot, wav) in &draft.samples {
                    commands.push(Command::SetCustomDeviceSample {
                        device: selection.device.id,
                        slot: *slot,
                        wav: Some(wav.clone()),
                    });
                }
                draft.submitted = true;
            }
            ui.button("Discard draft").clicked()
        })
        .inner;
    if close {
        selection.draft = None;
    }
}

fn source_text(ui: &mut Ui, source: &mut String) -> bool {
    egui::ScrollArea::vertical()
        .id_salt("custom-draft-text")
        .max_height(220.0)
        .show(ui, |ui| {
            crate::theme::text_edit(
                ui,
                egui::TextEdit::multiline(source)
                    .code_editor()
                    .desired_width(f32::INFINITY),
            )
            .changed()
        })
        .inner
}

fn validate(source: &str, expected: Kind) -> Result<(), String> {
    let bytes =
        ndms_session::device_patch::compile(source, &[]).map_err(|error| error.to_string())?;
    let metadata = ndms_custom::inspect_bytes(&bytes).map_err(|error| error.to_string())?;
    if metadata.kind != expected {
        return Err(format!(
            "This device needs a {expected:?} program. The draft declares {:?}.",
            metadata.kind
        ));
    }
    ndms_session::device_patch::faceplate::validate(source, &metadata.parameters)
        .map_err(|error| error.to_string())
}

fn starter(kind: Kind) -> &'static str {
    match kind {
        Kind::Audio => {
            "export default device({
  process(left, right) { return [left, right]; },
});"
        }
        Kind::Midi => {
            "export default device({
  kind: 'midi',
  onNote(note) { send(note); },
  onNoteOff(note) { send(note); },
});"
        }
        Kind::Instrument => {
            "export default device({
  kind: 'instrument',
  voice: { process() { return [0, 0]; } },
});"
        }
    }
}

#[cfg(test)]
impl super::DeviceEditor {
    pub(crate) fn poll_custom_action_with_file(&mut self, path: PathBuf) -> Option<Action> {
        self.custom.take_action_with_picker(|_| Some(path))
    }
}
