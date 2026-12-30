// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{self, RichText, Ui};
use ndms_custom::{Kind, ProgramDigest};
use ndms_engine::custom::CustomTelemetry;
use ndms_session::{Command, ProjectSession, Stamp};

use crate::custom_devices::{
    Action, Device, Notice, ReplacementReview, Review, SampleSlots, Target,
    export::Confirmation,
    library::{Card, CardLibrary},
    source_edit,
};
use crate::scripting::DraftOrigin;
use crate::theme;

mod faceplate;
mod patch;

fn parameter_control(
    ui: &Ui,
    session: &ProjectSession,
    device: Device,
    parameter: &ndms_custom::Parameter,
    response: &egui::Response,
    normalized: f32,
) -> Option<Command> {
    use ndms_session::{AutomationTarget, DeviceKind};
    let key = device.automation_key(session, parameter.slot)?;
    let command = |normalized| Command::SetCustomDeviceParameter {
        device: device.id,
        parameter_id: parameter.id,
        normalized,
    };
    let control = crate::control_automation::Control {
        session,
        track: Some(device.track),
        key,
        target: AutomationTarget::Device {
            device: device.id,
            param: usize::from(parameter.slot),
        },
        reset: command(parameter.normalized(parameter.default) as f32),
    };
    if device.stage == DeviceKind::Instrument {
        let owner = &session.document().manifest()["tracks"][session.track_index(device.track)?];
        let name = owner["automation"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|lane| crate::control_automation::named_slot(lane, -1))
            .filter_map(|lane| lane["pluginParamId"].as_str())
            .find(|id| {
                Review::controller_parameters(session, device).and_then(|p| p.instrument_slot(id))
                    == Some(usize::from(parameter.slot))
            })
            .unwrap_or(&parameter.name);
        control.named(ui, response, name);
    } else {
        control.show(ui, response);
    }
    if response.dragged() || response.drag_stopped() {
        crate::record::parameters::touch(
            ui.ctx(),
            session.stamp(),
            command(normalized),
            response.drag_stopped(),
        );
    }
    (response.drag_stopped() || response.changed() && !response.dragged())
        .then(|| command(normalized))
}

#[derive(Default)]
pub(super) struct Inspector {
    pub(super) edit_script: Option<(Stamp, Device)>,
    request: Option<Action>,
    /// What the cards of one frame asked for. One action runs in each frame.
    requests: VecDeque<Action>,
    /// The device whose action runs. Its card shows an error.
    acting: Option<Device>,
    file_request: Option<(Stamp, Device, Asset)>,
    /// The device that a card showed last.
    current: Option<Selection>,
    /// The other devices, which the dock or another window may show in the same frame.
    others: Vec<Selection>,
    drafts: HashMap<(u64, Device), Draft>,
    proposal: Option<Proposal>,
    pending_replacement: Option<Device>,
}

struct Proposal {
    origin: DraftOrigin,
    target: Device,
    draft: Draft,
    request: String,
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
    faceplate: faceplate::Editor,
    review: Option<Arc<Review>>,
    inspected: bool,
    telemetry: Option<Arc<CustomTelemetry>>,
    /// The inspected version differs from the one that `telemetry` follows: a WAV came back.
    needs_approval: bool,
    remembered: bool,
    library: CardLibrary,
    save_name: Option<String>,
    export: Option<Confirmation<Option<Arc<Review>>>>,
    feedback: Option<Result<&'static str, String>>,
    draft: Option<Draft>,
    recheck: bool,
    replacement: Option<Box<ReplacementReview>>,
    knobs: BTreeMap<u32, f64>,
}

struct Draft {
    stamp: Stamp,
    baseline_source: Option<String>,
    source: String,
    samples: Option<SampleSlots>,
    patch_editor: patch::Editor,
    validation: Option<Result<(), String>>,
    live_validation: Option<(Result<(), String>, Option<usize>)>,
    submitted: bool,
}

fn on_track(target: Target) -> Option<Device> {
    match target {
        Target::Track(device) => Some(device),
        _ => None,
    }
}

fn acting_on(action: &Action) -> Option<Device> {
    match action {
        Action::Inspect { device, .. }
        | Action::Revoke { device, .. }
        | Action::ClearFault { device, .. } => on_track(*device),
        Action::Approve { review, .. } | Action::Remember { review, .. } => on_track(review.target),
        Action::ApplyReviewed(review) => on_track(review.successor.target),
        Action::LoadSample { device, .. }
        | Action::ClearSample { device, .. }
        | Action::Export { device, .. }
        | Action::Library { device, .. }
        | Action::ReviewReplacement { device, .. } => Some(*device),
    }
}

fn told_about(notice: &Notice) -> Option<Device> {
    match notice {
        Notice::Inspected { review, .. } | Notice::ReplacementApplied { review, .. } => {
            on_track(review.target)
        }
        Notice::ReplacementReviewed(review) => on_track(review.successor.target),
        Notice::Approved { device, .. }
        | Notice::ReplacementQueued(device)
        | Notice::Revoked(device) => on_track(*device),
        Notice::LibrarySaved(device, _)
        | Notice::LibraryUsed(device)
        | Notice::Exported(device) => Some(*device),
        Notice::Forgotten | Notice::Inactive | Notice::FaultCleared => None,
    }
}

impl Inspector {
    pub(super) fn can_edit_script(&self) -> bool {
        self.pending_replacement.is_none() && self.proposal.is_none()
    }

    /// Go on with what is known about a device. The device before it keeps its own draft.
    fn turn_to(&mut self, device: Device) {
        if self.current.as_ref().is_some_and(|s| s.device == device) {
            return;
        }
        if let Some(index) = self.others.iter().position(|s| s.device == device) {
            let next = self.others.swap_remove(index);
            self.others.extend(self.current.replace(next));
        }
    }

    /// Whether the card's controls stand where its author put them. Such a card is as wide as
    /// FreeCard whatever it processes (CustomDeviceCard.cs:43).
    pub(super) fn has_free_card(&self, device: ndms_session::DeviceId) -> bool {
        self.current
            .iter()
            .chain(&self.others)
            .find(|state| state.device.id == device)
            .is_some_and(|state| state.faceplate.is_placed())
    }

    pub(super) fn clear_stale_proposal(&mut self, stamp: Option<Stamp>) {
        self.proposal.take_if(|p| Some(p.draft.stamp) != stamp);
    }

    pub(super) fn revoke_mcp_draft(&mut self) {
        self.proposal.take_if(|p| p.origin == DraftOrigin::Mcp);
    }

    pub(super) fn stage_proposal(
        &mut self,
        session: &ProjectSession,
        track: ndms_session::TrackId,
        slot: usize,
        source: &str,
        request: &str,
        origin: DraftOrigin,
    ) -> Result<(), String> {
        let stamp = session.stamp();
        self.clear_stale_proposal(Some(stamp));
        if self.proposal.is_some() {
            return Err("Review or discard the pending device draft first.".into());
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
        let target = Device { track, id, stage };
        let applied = Review::read(session, target).ok();
        self.proposal = Some(Proposal {
            origin,
            target,
            draft: Draft {
                stamp,
                baseline_source: applied.as_ref().map(|r| r.source.clone()),
                source: source.to_owned(),
                samples: None,
                patch_editor: patch::Editor::new(applied.as_ref().map(|r| r.source.as_str())),
                validation: None,
                live_validation: None,
                submitted: false,
            },
            request: request.to_owned(),
        });
        Ok(())
    }

    pub(super) fn take_action(&mut self) -> Option<Action> {
        self.take_action_with_picker(|asset| match asset {
            Asset::Source(_) => crate::chooser::FileDialog::new()
                .set_title("Load a custom DSP file into the draft")
                .add_filter("Custom DSP", &["js", "notadevice"])
                .pick_file(),
            Asset::Sample(_) => crate::chooser::FileDialog::new()
                .set_title("Load an instrument sample")
                .add_filter("WAV, AIFF, FLAC and MP3", crate::browser::AUDIO_EXTENSIONS)
                .pick_file(),
            Asset::Export => crate::files::choose_destination(
                "Export custom device",
                "Custom device",
                "notadevice",
                None,
            ),
        })
    }

    fn replacement_pending(&self, device: Device) -> bool {
        self.pending_replacement == Some(device)
            || self.request.iter().chain(&self.requests).any(|request| {
                matches!(request, Action::ApplyReviewed(review)
                    if review.successor.target == Target::Track(device))
            })
    }

    fn take_action_with_picker(
        &mut self,
        pick: impl FnOnce(Asset) -> Option<PathBuf>,
    ) -> Option<Action> {
        let action = self.next_action(pick);
        self.acting = action.as_ref().and_then(acting_on);
        action
    }

    fn next_action(&mut self, pick: impl FnOnce(Asset) -> Option<PathBuf>) -> Option<Action> {
        if let Some((_, device, _)) = self.file_request {
            self.turn_to(device);
        }
        if let Some((stamp, device, asset)) = self.file_request.take()
            && (!matches!(asset, Asset::Source(_)) || !self.replacement_pending(device))
            && let Some(selection) = self
                .current
                .as_mut()
                .filter(|state| state.stamp == stamp && state.device == device)
            && (!matches!(asset, Asset::Source(_)) || selection.draft.is_some())
            && let Some(path) = pick(asset)
        {
            match asset {
                Asset::Export => {
                    let (path, reviewed) = Confirmation::select(
                        &mut selection.export,
                        path,
                        selection.review.clone(),
                    )?;
                    return Some(Action::Export {
                        stamp,
                        device,
                        path,
                        reviewed,
                    });
                }
                Asset::Source(kind) => match crate::custom_devices::import::draft(&path, kind) {
                    Ok(file) => {
                        selection.draft = Some(Draft {
                            stamp,
                            baseline_source: selection.review.as_ref().map(|r| r.source.clone()),
                            source: file.source,
                            samples: file.samples.map(Arc::from),
                            patch_editor: patch::Editor::new(
                                selection.review.as_ref().map(|r| r.source.as_str()),
                            ),
                            validation: None,
                            live_validation: None,
                            submitted: false,
                        });
                        selection.feedback = Some(Ok(
                            "File loaded into the draft. Validate and save it to the project.",
                        ));
                    }
                    Err(error) => selection.feedback = Some(Err(error)),
                },
                Asset::Sample(slot) => {
                    return Some(Action::LoadSample {
                        stamp,
                        device,
                        slot,
                        source: crate::browser::AudioDrop::File(path),
                    });
                }
            }
        }
        self.request.take().or_else(|| self.requests.pop_front())
    }

    pub(super) fn finish_replacement(&mut self, result: Result<Notice, String>) {
        self.acting = self.pending_replacement.take();
        self.receive(result.map(Some));
    }

    pub(super) fn receive(&mut self, result: Result<Option<Notice>, String>) {
        if let Ok(Some(Notice::ReplacementQueued(Target::Track(device)))) = &result {
            self.pending_replacement = Some(*device);
        }
        let acting = self.acting.take();
        let named = match &result {
            Ok(Some(notice)) => told_about(notice),
            _ => None,
        };
        if let Some(device) = named.or(acting) {
            self.turn_to(device);
        }
        if let Ok(Some(Notice::Forgotten)) = &result {
            // Their cards read the approval again when they are drawn.
            for other in &mut self.others {
                other.recheck |= other.review.is_some();
                other.telemetry = None;
                other.remembered = false;
            }
        }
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
                current.needs_approval = telemetry.is_none();
                current.telemetry = telemetry;
                current.remembered = remembered;
            }
            Ok(Some(Notice::ReplacementReviewed(review)))
                if review.successor.target == Target::Track(current.device)
                    && review.stamp() == current.stamp
                    && current.draft.is_some() =>
            {
                current.replacement = Some(review);
                current.feedback = None;
            }
            Ok(Some(Notice::ReplacementApplied {
                live,
                stamp,
                review,
                telemetry,
                remembered,
                library,
            })) if review.target == Target::Track(current.device) => {
                current.stamp = stamp;
                current.review = Some(review);
                current.telemetry = Some(telemetry);
                current.needs_approval = false;
                current.draft = None;
                current.replacement = None;
                current.library = library;
                current.save_name = None;
                current.remembered = remembered;
                current.knobs.clear();
                current.faceplate.refresh();
                current.inspected = true;
                current.feedback = Some(Ok(if live {
                    "Approved and switched during playback."
                } else {
                    "Applied and approved for this open project."
                }));
            }
            Ok(Some(Notice::Approved {
                device,
                telemetry,
                remembered,
            })) if Target::Track(current.device) == device => {
                current.telemetry = Some(telemetry);
                current.needs_approval = false;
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
                current.replacement = None;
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
            Err(error) => {
                self.edit_script = None;
                current.feedback = Some(Err(error));
            }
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
        self.turn_to(device);
        self.show_device(ui, session, device, kind, saved, commands);
        self.requests.extend(self.request.take());
        if !self.requests.is_empty() {
            ui.ctx().request_repaint();
        }
    }

    fn show_device(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        device: Device,
        kind: Kind,
        saved: bool,
        commands: &mut Vec<Command>,
    ) {
        let stamp = session.stamp();
        self.drafts
            .retain(|(generation, _), _| *generation == stamp.generation);
        if self.current.as_ref().is_none_or(|state| {
            state.stamp.generation != stamp.generation || state.device != device
        }) {
            self.others.extend(self.current.take());
            let mut kept = Vec::with_capacity(self.others.len());
            for mut other in self.others.drain(..) {
                if other.stamp.generation == stamp.generation
                    && other.device != device
                    && session.track_index(other.device.track).is_some()
                {
                    kept.push(other);
                } else if other.stamp.generation == stamp.generation
                    && let Some(draft) = other.draft.take()
                {
                    self.drafts
                        .insert((other.stamp.generation, other.device), draft);
                }
            }
            self.others = kept;
            let restored_draft = self.drafts.remove(&(stamp.generation, device));
            self.current = Some(Selection {
                stamp,
                device,
                faceplate: faceplate::Editor::default(),
                recheck: false,
                review: None,
                inspected: false,
                telemetry: None,
                needs_approval: false,
                remembered: false,
                library: CardLibrary::default(),
                save_name: None,
                export: None,
                feedback: None,
                draft: restored_draft,
                replacement: None,
                knobs: BTreeMap::new(),
            });
        }
        self.clear_stale_proposal(Some(stamp));
        let pending_replacement = self.replacement_pending(device);
        self.edit_script.take_if(|(when, _)| *when != stamp);
        let edit = self.edit_script == Some((stamp, device));
        self.edit_script.take_if(|(_, owner)| *owner == device);
        let selection = self.current.as_mut().expect("device selection");
        if selection.stamp != stamp {
            selection.stamp = stamp;
            selection.review = None;
            selection.replacement = None;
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
            selection.export = None;
            selection.telemetry = None;
            selection.needs_approval = false;
            selection.remembered = false;
            selection.feedback = None;
            selection.knobs.clear();
            selection.faceplate.refresh();
        }
        if std::mem::take(&mut selection.recheck) && saved {
            self.request = Some(Action::Inspect {
                stamp,
                device: device.into(),
            });
        }
        // The grant outlives this card, so a reselected device still knows why it stopped.
        if let Some((telemetry, _)) = Target::from(device).readback(ui.ctx(), stamp) {
            selection.telemetry = Some(telemetry);
        }
        if let Some((path, reviewed)) = Confirmation::show(&mut selection.export, ui) {
            self.request = Some(Action::Export {
                stamp,
                device,
                path,
                reviewed,
            });
            ui.ctx().request_repaint();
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
        if !saved {
            ui.label(theme::secondary(loc(
                "No program is loaded. Choose Write source to create one.",
            )));
        } else if let Some(telemetry) = &selection.telemetry {
            for slot in telemetry.silent_samples() {
                ui.label(
                    RichText::new(format!(
                        "Sample slot {} is silent. Its WAV is missing or damaged.",
                        slot + 1
                    ))
                    .color(theme::role("Warning")),
                );
            }
            if let Some(status) =
                crate::custom_devices::fault_status(telemetry).filter(|status| !status.waiting)
            {
                ui.horizontal_wrapped(|ui| {
                    // CustomDeviceCard.cs:174
                    ui.label(RichText::new(status.message).color(theme::role("TextSecondary")));
                    if status.can_clear && ui.button("Clear DSP fault").clicked() {
                        self.request = Some(Action::ClearFault {
                            stamp,
                            device: device.into(),
                        });
                    }
                });
            }
        } else if selection.faceplate.source_missing(ui, session, device) {
            // The faceplate below says that the program is gone. There is nothing to approve.
        } else {
            ui.label(theme::secondary(
                "Custom DSP needs approval. You can remember approval for this exact source and samples.",
            ));
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(saved, egui::Button::new("Inspect saved source"))
                .clicked()
            {
                self.request = Some(Action::Inspect { stamp, device: device.into() });
            }
            if ui
                .add_enabled(saved, egui::Button::new(loc("Export device…")))
                .on_hover_text(loc("Export the saved source and its sample slots."))
                .clicked()
            {
                self.file_request = Some((stamp, device, Asset::Export));
            }
            let review = selection.review.as_ref();
            let editable = !saved
                || review.is_some()
                || selection.feedback.as_ref().is_some_and(Result::is_err);
            let direct_source = (edit && saved && review.is_none() && selection.draft.is_none())
                .then(|| Review::read(session, device).ok().map(|r| r.source.clone()))
                .flatten();
            if edit && saved && review.is_none() && selection.draft.is_none() {
                self.request = Some(Action::Inspect {
                    stamp,
                    device: device.into(),
                });
                if direct_source.is_none() {
                    self.edit_script = Some((stamp, device));
                }
                ui.ctx().request_repaint();
            }
            let button = if saved { "Edit source" } else { "Write source" };
            if !pending_replacement
                && selection.draft.is_none()
                && (ui
                    .add_enabled(editable, egui::Button::new(button))
                    .on_disabled_hover_text(loc("Inspect the saved source first."))
                    .clicked()
                    || edit && (!saved || review.is_some() || direct_source.is_some()))
            {
                let baseline_source = review
                    .map(|r| r.source.clone())
                    .or(direct_source)
                    .or_else(|| {
                        saved
                            .then(|| Review::read(session, device).ok().map(|r| r.source.clone()))
                            .flatten()
                    });
                let initial_source = baseline_source
                    .clone()
                    .unwrap_or_else(|| starter(kind).to_owned());
                selection.draft = Some(Draft {
                    stamp,
                    baseline_source,
                    patch_editor: patch::Editor::new(saved.then_some(initial_source.as_str())),
                    source: initial_source,
                    samples: None,
                    validation: None,
                    live_validation: None,
                    submitted: false,
                });
            }
            if ui
                .button("Revoke approval")
                .on_hover_text(loc("Deactivate this version. If remembered, also forget it on this computer and deactivate all matching devices."))
                .clicked()
            {
                self.request = Some(Action::Revoke { stamp, device: device.into() });
            }
        });
        if pending_replacement {
            ui.label(loc("Preparing the reviewed replacement for playback…"));
            if let Some(draft) = &selection.draft {
                readonly_source(ui, "custom-pending-source", &draft.source);
            }
            return;
        }
        if selection.draft.is_none()
            && selection.library.available
            && let Some(review) = &selection.review
        {
            let library = &mut selection.library;
            ui.label(theme::strong(&library.name, 13.0));
            if library.copies.len() > 1 {
                ui.menu_button(loc("Choose saved copy…"), |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(240.0)
                        .show(ui, |ui| {
                            for (index, copy) in library.copies.iter().enumerate() {
                                let entry = &copy.entry;
                                if ui
                                    .selectable_label(library.selected == Some(index), &entry.file)
                                    .on_hover_text(&entry.description)
                                    .clicked()
                                {
                                    library.selected = Some(index);
                                    ui.close();
                                }
                            }
                        });
                });
                if let Some(copy) = library.matching() {
                    ui.label(theme::secondary(&copy.entry.file));
                }
            }
            let mut intent = None;
            let mut focus_name = false;
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        library.copies.is_empty() || library.matching().is_some(),
                        egui::Button::new(loc("Save")),
                    )
                    .on_hover_text(loc("Save this project version in the device library."))
                    .on_disabled_hover_text(loc(
                        "Choose which saved copy to replace, or use Save as.",
                    ))
                    .clicked()
                {
                    intent = Some(Card::Save);
                }
                if selection.save_name.is_none() && ui.button(loc("Save as…")).clicked() {
                    selection.save_name = Some(String::new());
                    focus_name = true;
                }
                if library.matching().is_some_and(|copy| copy.differs)
                    && ui.button(loc("Use the saved version")).clicked()
                {
                    intent = Some(Card::UseSaved);
                }
            });
            if let Some(name) = &mut selection.save_name {
                let cancel = ui
                    .horizontal_wrapped(|ui| {
                        let label = ui.label(loc("New device name"));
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
                        let save = ui.add_enabled(valid, egui::Button::new(loc("Save copy")));
                        if valid && (enter || save.clicked()) {
                            intent = Some(Card::SaveAs(name.clone()));
                        }
                        ui.button(loc("Cancel")).clicked()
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
                    expected: library.matching().map(|copy| copy.entry.clone()),
                    intent,
                });
            }
        }
        if let Some(proposal) = self.proposal.as_ref().filter(|p| p.target == device) {
            let label = proposal.origin.label();
            let (open, discard) = ui
                .horizontal_wrapped(|ui| {
                    ui.label(format!("{label} draft · {}", proposal.request));
                    (
                        ui.add_enabled(
                            selection.draft.is_none(),
                            egui::Button::new(format!("Review {label} draft")),
                        )
                        .clicked(),
                        ui.button(format!("Discard {label} draft")).clicked(),
                    )
                })
                .inner;
            if open || discard {
                let draft = self.proposal.take().expect("current device draft").draft;
                if open {
                    selection.draft = Some(draft);
                }
            }
        }
        if let Some(message) = &selection.feedback {
            match message {
                Ok(text) => ui.label(*text),
                Err(error) => ui.label(RichText::new(error).color(theme::role("Warning"))),
            };
        }
        if let Some(review) = &selection.replacement {
            show_replacement_review(ui, review);
            let (approve, cancel) = ui
                .horizontal_wrapped(|ui| {
                    (
                        ui.button(if review.live() {
                            "Approve, save and switch"
                        } else {
                            "Approve and apply"
                        })
                        .clicked(),
                        ui.button(loc("Back to draft")).clicked(),
                    )
                })
                .inner;
            if approve || cancel {
                let reviewed = selection.replacement.take().expect("reviewing replacement");
                if approve {
                    self.request = Some(Action::ApplyReviewed(reviewed));
                }
            }
            return;
        }
        if selection.draft.is_some() {
            if ui.button(loc("Load DSP file into draft…")).clicked() {
                self.file_request = Some((stamp, device, Asset::Source(kind)));
            }
            if edit_source(ui, Some(session), selection, kind, commands) {
                let draft = selection.draft.as_ref().expect("reviewing a draft");
                self.request = Some(Action::ReviewReplacement {
                    stamp,
                    device,
                    source: draft.source.clone(),
                    samples: draft.samples.clone(),
                });
            }
            return;
        }
        let has_faceplate = saved && {
            let (shown, review_source) = selection.faceplate.show(
                ui,
                session,
                device,
                selection.telemetry.as_deref(),
                commands,
            );
            if let Some(source) = review_source {
                self.request = Some(Action::ReviewReplacement {
                    stamp,
                    device,
                    source,
                    samples: None,
                });
            }
            shown
        };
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
                    loc("Approval applies to this exact compiled program for this device in the open project."),
                );
                if !has_faceplate && !program.parameters.is_empty() {
                    ui.collapsing(loc("Program parameters"), |ui| {
                        for parameter in &program.parameters {
                            let current = device
                                .live_parameter(ui.ctx(), session, parameter.slot)
                                .unwrap_or_else(|| review.normalized(parameter));
                            let value = selection
                                .knobs
                                .entry(parameter.id)
                                .or_insert_with(|| parameter.display(current));
                            let response = ui.add(
                                faceplate::parameter::slider(value, parameter)
                                    .text(&parameter.name),
                            );
                            let normalized = parameter.normalized(*value) as f32;
                            if let Some(command) = parameter_control(
                                ui, session, device, parameter, &response, normalized,
                            ) && (response.drag_stopped() || normalized != current as f32)
                            {
                                commands.push(command);
                            }
                            if !response.dragged() {
                                selection.knobs.remove(&parameter.id);
                            }
                        }
                    });
                }
            }
            Err(error) => {
                ui.label(RichText::new(error).color(theme::role("Danger")));
            }
        }
        if kind == Kind::Instrument
            && review.validation.is_ok()
            && (!review.sample_labels.is_empty() || review.samples.iter().any(|d| *d != [0; 32]))
        {
            ui.collapsing(loc("Sample slots"), |ui| {
                if let Some(bytes) = review.sample_pcm_bytes {
                    const MIB: usize = 1024 * 1024;
                    ui.label(format!("Sample PCM · {:.2} MiB", bytes as f64 / MIB as f64))
                        .on_hover_text("Total of all slots. Each occupied slot counts, even if it uses the same sample.");
                } else {
                    ui.label(RichText::new("Sample PCM unavailable. Check the bound WAV files.").color(theme::role("Warning")));
                }
                for (slot, fingerprint) in review.samples.iter().enumerate() {
                    let declared = review.sample_labels.get(slot);
                    if declared.is_none() && *fingerprint == [0; 32] { continue; }
                    ui.push_id(slot, |ui| {
                        let row = ui.horizontal_wrapped(|ui| {
                            ui.label(declared.map_or("Unused slot", String::as_str));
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
                            if declared.is_some() && ui.button(loc("Load sample…"))
                                .on_hover_text(loc("Choose or drop audio here. Uses the first 10 minutes as mono.")).clicked() {
                                self.file_request = Some((stamp, device, Asset::Sample(slot)));
                            }
                            if !empty && ui.button(loc("Remove")).clicked() {
                                self.request = Some(Action::ClearSample { stamp, device, slot });
                                ui.ctx().request_repaint();
                            }
                        });
                        if declared.is_some()
                            && let Some(source) = crate::browser::take_sample_drop(ui, row.response.rect)
                        {
                            self.request = Some(Action::LoadSample { stamp, device, slot: slot as u8, source });
                            ui.ctx().request_repaint();
                        }
                    });
                }
            });
        }
        egui::ScrollArea::vertical()
            .id_salt("custom-source-text")
            .max_height(100.0)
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
                review.validation.is_ok()
                    && (selection.telemetry.is_none() || selection.needs_approval),
                egui::Button::new(loc("Approve this version")),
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
                egui::Button::new(loc("Approve and remember on this computer")),
            )
            .on_hover_text(loc("Allow these exact Custom DSP and sample contents when adding a saved device or opening a project on this computer."))
            .clicked()
        {
            self.request = Some(Action::Remember {
                stamp,
                review: Arc::clone(review),
            });
        }
        if selection.remembered {
            ui.label(theme::secondary(loc(
                "Approval remembered on this computer",
            )));
        }
        if let Some(telemetry) = &selection.telemetry {
            ui.label(theme::secondary(format!(
                "Approved · DSP load {:.1}%",
                telemetry.load() * 100.0
            )));
            if let Some(status) =
                crate::custom_devices::fault_status(telemetry).filter(|status| status.waiting)
            {
                ui.label(theme::secondary(status.message));
            }
        }
    }
}

fn show_replacement_review(ui: &mut Ui, review: &ReplacementReview) {
    let successor = &review.successor;
    if let Ok(program) = &successor.validation {
        ui.label(format!("Review {:?} DSP for this device", program.kind));
        if let Some(current) = review.outgoing_digest() {
            ui.label(format!("Current program: {current}"));
        }
        ui.label(format!("New program: {}", program.digest));
        ui.label(format!("Source digest: {}", review.source_digest()));
        for (slot, fingerprint) in successor.samples.iter().enumerate() {
            if *fingerprint != [0; 32] {
                ui.label(format!(
                    "Sample {}: {}",
                    slot + 1,
                    ProgramDigest::from_bytes(*fingerprint),
                ));
            } else if review.clears_sample(slot) {
                ui.label(format!("Sample {} will be cleared.", slot + 1));
            }
        }
        ui.label(if !review.live() {
            "Approval applies the reviewed source and sample slots to this project in one edit."
        } else if program.kind == Kind::Midi {
            "Approval saves this draft and switches during playback. Notes of the old version end. New notes use the approved draft."
        } else if program.kind == Kind::Instrument {
            "Approval saves this draft and switches during playback. Held voices fade out over 10 ms. New notes use the approved draft."
        } else {
            "Approval saves this draft and switches during playback with a 10 ms crossfade."
        });
        ui.label(loc("This approval applies only to the open project."));
    }
    readonly_source(ui, "custom-replacement-source", &successor.source);
}

fn readonly_source(ui: &mut Ui, id: &str, mut source: &str) {
    egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(160.0)
        .show(ui, |ui| {
            crate::theme::text_edit(
                ui,
                egui::TextEdit::multiline(&mut source)
                    .code_editor()
                    .desired_width(f32::INFINITY),
            );
        });
}

fn edit_source(
    ui: &mut Ui,
    session: Option<&ProjectSession>,
    selection: &mut Selection,
    kind: Kind,
    commands: &mut Vec<Command>,
) -> bool {
    let draft = selection.draft.as_mut().expect("active draft");
    let mut reverted = false;
    if draft.stamp != selection.stamp {
        let current_saved = selection
            .review
            .as_ref()
            .map(|r| r.source.clone())
            .or_else(|| {
                session.and_then(|s| {
                    Review::read(s, selection.device)
                        .ok()
                        .map(|r| r.source.clone())
                })
            });
        if current_saved == draft.baseline_source {
            // Unrelated edits elsewhere in the project leave this device's draft active
            // (Nota DeviceEditorWindow.cs:366-384).
            draft.stamp = selection.stamp;
        } else if draft.baseline_source.as_deref() == Some(draft.source.as_str()) {
            if let Some(updated) = current_saved {
                draft.source = updated.clone();
                draft.baseline_source = Some(updated);
                draft.validation = None;
                draft.live_validation = None;
            }
            draft.stamp = selection.stamp;
        } else {
            reverted = true;
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(loc(
                        "This device's saved source changed during editing. Keep editing against the current version, or discard the draft.",
                    ))
                    .color(theme::role("Warning")),
                );
                if ui.button(loc("Keep editing against current")).clicked() {
                    draft.baseline_source = current_saved;
                    draft.stamp = selection.stamp;
                    reverted = false;
                }
            });
        }
    }
    if draft.live_validation.is_none() {
        draft.live_validation = Some(validate_detail(&draft.source, kind));
    }
    let error_line = draft.live_validation.as_ref().and_then(|(_, line)| *line);
    let changed = draft
        .patch_editor
        .show(ui, &mut draft.source, kind, error_line);
    if changed {
        draft.validation = None;
        draft.live_validation = Some(validate_detail(&draft.source, kind));
        draft.submitted = false;
    }
    if let Some(samples) = &draft.samples {
        ui.label(format!(
            "Replace all sample slots with this package ({} loaded).",
            samples.len()
        ));
    }
    if let Some(result) = &draft.validation {
        match result {
            Ok(()) => {
                ui.label(theme::secondary(
                    "Draft validated. Review and apply it now, or save without approval.",
                ));
            }
            // DeviceEditorWindow.cs:300
            Err(error) => {
                let text = match draft.live_validation.as_ref().and_then(|(_, line)| *line) {
                    Some(line) => format!("Line {line}: {error}"),
                    None => error.clone(),
                };
                ui.label(RichText::new(text).color(theme::role("Danger")));
            }
        }
    } else if let Some((Err(error), line)) = &draft.live_validation {
        let text = match line {
            Some(line) => format!("Line {line}: {error}"),
            None => error.clone(),
        };
        ui.label(RichText::new(text).color(theme::role("Danger")));
    }
    let live_ok = !reverted
        && draft
            .live_validation
            .as_ref()
            .is_some_and(|(result, _)| result.is_ok());
    let shortcut_apply =
        live_ok && ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
    let (close, review) = ui
        .horizontal_wrapped(|ui| {
            if ui.button(loc("Validate draft")).clicked() {
                let (result, line) = validate_detail(&draft.source, kind);
                draft.validation = Some(result.clone());
                draft.live_validation = Some((result, line));
            }
            let valid = !reverted && draft.validation.as_ref().is_some_and(Result::is_ok);
            if ui
                .add_enabled(valid, egui::Button::new(loc("Save source")))
                .clicked()
            {
                commands.extend(source_edit(
                    selection.device,
                    &draft.source,
                    draft.samples.clone(),
                    selection.review.as_deref(),
                ));
                draft.submitted = true;
            }
            // The replacement preview validates the draft against the current
            // parameter slots and samples before offering approval.
            let review = ui
                .add_enabled(!reverted, egui::Button::new(loc("Review and apply…")))
                .on_hover_text(if kind == Kind::Midi {
                    loc("Validate the draft, then review its source before approving it for this project. Shortcut: Ctrl+S.")
                } else {
                    loc("Validate the draft, then review its source and samples before approving them for this project. During playback, the current device must already be approved. Shortcut: Ctrl+S.")
                })
                .clicked();
            (
                ui.button(loc("Discard draft")).clicked(),
                review || shortcut_apply,
            )
        })
        .inner;
    if close {
        selection.draft = None;
    }
    review && !close
}

fn completion_candidates(source: &str, kind: Kind) -> Vec<String> {
    let mut names: Vec<String> = [
        "device",
        "params",
        "process",
        "db",
        "hz",
        "ms",
        "cents",
        "int",
        "percent",
        "number",
        "toggle",
        "choice",
        "noteValue",
        "describe",
        "smooth",
        "dbToGain",
        "cents2ratio",
        "sin",
        "saw",
        "square",
        "tri",
        "lowpass",
        "highpass",
        "bandpass",
        "adsr",
        "delay",
        "sample",
        "beats",
        "clamp",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    if kind == Kind::Midi {
        names.extend(
            ["onNote", "onNoteOff", "send"]
                .into_iter()
                .map(str::to_owned),
        );
    }
    if kind == Kind::Instrument {
        names.extend(["voice", "voices", "note"].into_iter().map(str::to_owned));
    }
    if let Ok(bytes) = ndms_session::device_patch::compile(source, &[])
        && let Ok(meta) = ndms_custom::inspect_bytes(&bytes)
    {
        for param in meta.parameters {
            if !names.contains(&param.name) {
                names.push(param.name);
            }
        }
    }
    names
}

fn identifier_prefix(text: &str, cursor_chars: usize) -> Option<(usize, &str)> {
    let byte_end = text
        .char_indices()
        .nth(cursor_chars)
        .map_or(text.len(), |(index, _)| index);
    let before = &text[..byte_end];
    let start = before
        .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .map_or(0, |index| index + 1);
    let prefix = &before[start..];
    (prefix.len() >= 2
        && prefix
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic()))
    .then_some((start, prefix))
}

fn source_text(
    ui: &mut Ui,
    editor: &mut patch::Editor,
    source: &mut String,
    kind: Kind,
    error_line: Option<usize>,
) -> bool {
    let mut text = source.clone();
    let line_count = text.lines().count().max(1);
    let mut committed = false;
    let mut editor_id = None;
    egui::ScrollArea::vertical()
        .id_salt("custom-draft-text")
        .min_scrolled_height(150.0)
        .max_height(150.0)
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    for line in 1..=line_count {
                        let is_error = error_line == Some(line);
                        let label = if is_error {
                            RichText::new(format!("●{line:>3}"))
                                .monospace()
                                .color(theme::role("Warning"))
                        } else {
                            RichText::new(format!(" {line:>3}"))
                                .monospace()
                                .color(ui.visuals().weak_text_color())
                        };
                        ui.label(label);
                    }
                });
                let width = ui.available_width().max(80.0);
                let response = crate::theme::text_edit(
                    ui,
                    egui::TextEdit::multiline(&mut text)
                        .code_editor()
                        .desired_width(width),
                );
                editor_id = Some(response.id);
                if response.changed() {
                    committed = editor.commit(source, text.clone(), Some(response.id));
                }
            });
        });
    if let Some(id) = editor_id
        && !ndms_session::device_patch::DevicePatch::looks_like(source)
    {
        let cursor = egui::text_edit::TextEditState::load(ui.ctx(), id)
            .and_then(|state| state.cursor.char_range())
            .map_or_else(|| source.chars().count(), |range| range.primary.index);
        if let Some((start, prefix)) = identifier_prefix(source, cursor) {
            let prefix_len = prefix.len();
            let lower = prefix.to_ascii_lowercase();
            let byte_end = start + prefix_len;
            let matches: Vec<String> = completion_candidates(source, kind)
                .into_iter()
                .filter(|name| {
                    let cand = name.to_ascii_lowercase();
                    cand.starts_with(&lower) && cand != lower
                })
                .take(6)
                .collect();
            if !matches.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(theme::secondary(loc("Complete:")));
                    for candidate in matches {
                        if ui.small_button(&candidate).clicked() {
                            let mut next =
                                String::with_capacity(source.len() - prefix_len + candidate.len());
                            next.push_str(&source[..start]);
                            next.push_str(&candidate);
                            next.push_str(&source[byte_end..]);
                            committed |= editor.commit(source, next, Some(id));
                        }
                    }
                });
            }
        }
    }
    committed
}

fn validate_detail(source: &str, expected: Kind) -> (Result<(), String>, Option<usize>) {
    let bytes = match ndms_session::device_patch::compile(source, &[]) {
        Ok(bytes) => bytes,
        Err(error) => {
            let line = (error.line > 0).then_some(error.line);
            return (Err(error.to_string()), line);
        }
    };
    let metadata = match ndms_custom::inspect_bytes(&bytes) {
        Ok(metadata) => metadata,
        Err(error) => return (Err(error.to_string()), None),
    };
    if metadata.kind != expected {
        return (
            Err(format!(
                "This device needs a {expected:?} program. The draft declares {:?}.",
                metadata.kind
            )),
            None,
        );
    }
    (
        ndms_session::device_patch::faceplate::validate(source, &metadata.parameters)
            .map_err(|error| error.to_string()),
        None,
    )
}

fn validate(source: &str, expected: Kind) -> Result<(), String> {
    validate_detail(source, expected).0
}

fn starter(kind: Kind) -> &'static str {
    match kind {
        Kind::Audio => crate::custom_devices::starter::AUDIO,
        Kind::Midi => crate::custom_devices::starter::MIDI,
        Kind::Instrument => crate::custom_devices::starter::INSTRUMENT,
    }
}

impl super::DeviceEditor {
    pub(crate) fn capture_patch_shortcuts(&mut self, ctx: &egui::Context) {
        let shown = self.custom.current.iter_mut();
        for selection in shown.chain(&mut self.custom.others) {
            if selection.replacement.is_none()
                && let Some(draft) = selection.draft.as_mut()
                && !draft.submitted
            {
                draft.patch_editor.capture(ctx);
            }
        }
    }
}

#[cfg(test)]
impl super::DeviceEditor {
    pub(crate) fn poll_custom_action_with_file(&mut self, path: PathBuf) -> Option<Action> {
        self.custom.take_action_with_picker(|_| Some(path))
    }
}

#[cfg(test)]
mod editor_tests {
    use super::*;
    use crate::devices_editor::tests::text_position;
    use ndms_project::ProjectDocument;
    use ndms_session::DeviceKind;
    use serde_json::json;

    #[test]
    fn f2356_draft_persists_across_song_edits_and_device_switches_with_live_validation_and_ctrl_s()
    {
        let ctx = crate::devices_editor::tests::test_context();
        ctx.enable_accesskit();
        let mut session = ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion": 39,
                    "tracks": [{
                        "type": 0,
                        "devices": [{"builtinKind": 28}, {"builtinKind": 28}]
                    }]
                }))
                .unwrap(),
        );
        let track = session.track_id(0).unwrap();
        let first = Device {
            track,
            stage: DeviceKind::Audio,
            id: session.device_id(track, DeviceKind::Audio, 0).unwrap(),
        };
        let second = Device {
            track,
            stage: DeviceKind::Audio,
            id: session.device_id(track, DeviceKind::Audio, 1).unwrap(),
        };
        session
            .apply(
                session.stamp(),
                &[
                    Command::SetCustomDeviceSource {
                        device: first.id,
                        source: starter(Kind::Audio).into(),
                    },
                    Command::SetCustomDeviceSource {
                        device: second.id,
                        source: starter(Kind::Audio).into(),
                    },
                ],
            )
            .unwrap();

        let mut inspector = Inspector::default();
        let run = |inspector: &mut Inspector,
                   session: &ProjectSession,
                   device: Device,
                   events: Vec<egui::Event>| {
            let mut commands = Vec::new();
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 900.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        inspector.show(ui, session, device, Kind::Audio, true, &mut commands);
                    });
                },
            );
            (output, commands)
        };

        // Open first device, inspect, and open draft.
        let _ = run(&mut inspector, &session, first, vec![]);
        let review = Review::read(&session, first).unwrap();
        inspector.receive(Ok(Some(Notice::Inspected {
            review,
            telemetry: None,
            remembered: false,
            library: CardLibrary::default(),
        })));
        let (output, _) = run(&mut inspector, &session, first, vec![]);
        let pos = text_position(&output.shapes, "Edit source");
        let _ = run(
            &mut inspector,
            &session,
            first,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );

        // Mutate draft to invalid code and verify live validation + error line marker.
        let bad = "export default device({\n  kind: \"audio\",\n  process(l, r) { return [broken_ident, r]; },\n});";
        inspector
            .current
            .as_mut()
            .unwrap()
            .draft
            .as_mut()
            .unwrap()
            .source = bad.into();
        inspector
            .current
            .as_mut()
            .unwrap()
            .draft
            .as_mut()
            .unwrap()
            .live_validation = None;
        let (output, _) = run(&mut inspector, &session, first, vec![]);
        assert!(
            output.shapes.iter().any(
                |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains("Line 3:"))
            ),
            "expected live error line marker for line 3"
        );

        // Verify identifier completions find DSP built-ins and script params.
        let valid_edited = starter(Kind::Audio).replace("Output level", "Master level");
        let (start, prefix) = identifier_prefix("const g = dbTo", 14).unwrap();
        assert_eq!((start, prefix), (10, "dbTo"));
        let cands = completion_candidates(&valid_edited, Kind::Audio);
        assert!(cands.iter().any(|c| c == "dbToGain"));
        assert!(cands.iter().any(|c| c == "gain"));

        // Switch to second device, then back to first: draft must survive untouched!
        inspector
            .current
            .as_mut()
            .unwrap()
            .draft
            .as_mut()
            .unwrap()
            .source = valid_edited.clone();
        inspector
            .current
            .as_mut()
            .unwrap()
            .draft
            .as_mut()
            .unwrap()
            .live_validation = None;
        let _ = run(&mut inspector, &session, second, vec![]);
        assert!(inspector.current.as_ref().unwrap().draft.is_none());
        let _ = run(&mut inspector, &session, first, vec![]);
        assert_eq!(
            inspector
                .current
                .as_ref()
                .unwrap()
                .draft
                .as_ref()
                .unwrap()
                .source,
            valid_edited
        );

        // An unrelated song edit (tempo change) must NOT disable applying the draft!
        session
            .apply(session.stamp(), &[Command::SetTempo { bpm: 135.0 }])
            .unwrap();
        let _ = run(&mut inspector, &session, first, vec![]);
        while inspector.take_action().is_some() {}

        // Ctrl+S triggers ReviewReplacement cleanly even after the unrelated edit!
        let _ = run(
            &mut inspector,
            &session,
            first,
            vec![egui::Event::Key {
                key: egui::Key::S,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
        );
        match inspector.take_action() {
            Some(Action::ReviewReplacement {
                stamp,
                device,
                source,
                ..
            }) => {
                assert_eq!(stamp, session.stamp());
                assert_eq!(device, first);
                assert_eq!(source, valid_edited);
            }
            other => panic!(
                "expected Action::ReviewReplacement from Ctrl+S, got {}",
                other.is_some()
            ),
        }
    }
}
