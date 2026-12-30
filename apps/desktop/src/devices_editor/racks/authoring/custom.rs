// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use eframe::egui::{self, Ui};
use ndms_session::{
    AutomationTarget, DeviceKind, RackChildAddress, RackCustomParameter, RackEdit, Stamp, TrackId,
};
use std::sync::Arc;

use super::RackEditor;
use crate::custom_devices::{self, Action, Device, RackOwner, Review, Target};
use crate::theme;

type Cached = (Stamp, Result<Arc<Review>, String>);

impl RackEditor<'_> {
    fn custom_target(&self, chain: usize, slot: usize) -> Target {
        Target::Rack {
            owner: match self.address {
                ndms_engine::RackAddress::Audio(slot) if self.track == TrackId::MASTER => {
                    RackOwner::Master(slot)
                }
                address => RackOwner::Track(Device {
                    track: self.track,
                    id: self.rack,
                    stage: if matches!(address, ndms_engine::RackAddress::Audio(_)) {
                        DeviceKind::Audio
                    } else {
                        DeviceKind::Instrument
                    },
                }),
            },
            outer_chain: self.outer_chain,
            chain,
            slot,
        }
    }

    /// Read the saved source, once for each revision. This neither approves nor runs it.
    pub(super) fn custom_review(
        &self,
        ctx: &egui::Context,
        chain: usize,
        slot: usize,
    ) -> Result<Arc<Review>, String> {
        let device = self.custom_target(chain, slot);
        let id = egui::Id::new(("custom-rack-review", device));
        let saved = ctx.data(|data| data.get_temp::<Cached>(id));
        if let Some((when, review)) = saved
            && when == self.stamp
        {
            return review;
        }
        let review = Review::read(self.session, device);
        ctx.data_mut(|data| data.insert_temp(id, (self.stamp, review.clone())));
        review
    }

    pub(in crate::devices_editor::racks) fn show_custom(
        &mut self,
        ui: &mut Ui,
        chain: usize,
        slot: usize,
        bypassed: bool,
    ) {
        let device = self.custom_target(chain, slot);
        let stamp = self.stamp;
        let review = match self.custom_review(ui.ctx(), chain, slot) {
            Ok(review) => review,
            Err(error) => {
                ui.colored_label(theme::role("Warning"), error);
                return;
            }
        };
        let readback = device.readback(ui.ctx(), stamp);
        let approved = readback.is_some();
        if let Some((telemetry, _)) = &readback {
            ui.label(theme::secondary(if bypassed {
                "Approved · Bypassed"
            } else {
                "Approved for this project session"
            }));
            if ui.button(loc("Revoke approval")).clicked() {
                *self.custom_action = Some(Action::Revoke { stamp, device });
            }
            if let Some(status) = custom_devices::fault_status(telemetry) {
                ui.colored_label(theme::role("Warning"), status.message);
                if status.can_clear && ui.button("Clear DSP fault").clicked() {
                    *self.custom_action = Some(Action::ClearFault { stamp, device });
                }
            }
        } else {
            ui.label(theme::secondary(loc("Inactive until approved")));
        }
        ui.collapsing(loc("Review saved source"), |ui| {
            let mut text = review.source.as_str();
            ui.add(
                egui::TextEdit::multiline(&mut text)
                    .code_editor()
                    .desired_width((ui.available_width() - 12.).max(32.)),
            );
            if !approved
                && review.validation.is_ok()
                && ui.button(loc("Approve this version")).clicked()
            {
                *self.custom_action = Some(Action::Approve {
                    stamp,
                    review: review.clone(),
                });
            }
        });
        let program = match &review.validation {
            Ok(program) => program,
            Err(error) => {
                ui.colored_label(theme::role("Warning"), error);
                return;
            }
        };
        let fingerprint = program.source_fingerprint;
        // The draft stays with its device, wherever an edit, the dock or a window takes it.
        let child = self.session.rack_child_id(
            self.rack,
            RackChildAddress {
                outer_chain: self.outer_chain,
                chain,
                kind: DeviceKind::Audio,
                slot,
            },
        );
        let draft_id = egui::Id::new((
            "custom-rack-draft",
            stamp.generation,
            self.rack,
            child,
            fingerprint,
        ));
        ui.collapsing(loc("Edit source"), |ui| {
            let mut draft = ui
                .data_mut(|data| data.remove_temp::<String>(draft_id))
                .unwrap_or_else(|| review.source.clone());
            ui.add(
                egui::TextEdit::multiline(&mut draft)
                    .code_editor()
                    .char_limit(custom_devices::SOURCE_LIMIT)
                    .desired_width((ui.available_width() - 12.).max(32.)),
            );
            ui.label(theme::secondary(loc(
                "After saving, review and approve the new version.",
            )));
            if ui
                .add_enabled(
                    draft != review.source,
                    egui::Button::new(loc("Save rack source")),
                )
                .clicked()
            {
                self.apply(RackEdit::SetCustomSource {
                    chain,
                    slot,
                    expected: Some(fingerprint),
                    source: draft.clone(),
                });
            }
            if !ui.button(loc("Discard edits")).clicked() && draft != review.source {
                ui.data_mut(|data| data.insert_temp(draft_id, draft));
            }
        });
        let owner = (self.track != TrackId::MASTER).then_some(self.track);
        for parameter in &program.parameters {
            let control = RackCustomParameter {
                outer_chain: self.outer_chain,
                chain,
                slot,
                parameter: parameter.slot,
            };
            let key = custom_devices::rack_key(self.host_index().into(), control);
            let live = readback.as_ref().and_then(|(telemetry, playing)| {
                if !playing || bypassed {
                    return None;
                }
                telemetry.touched_parameter(parameter.slot).or_else(|| {
                    let (Some(_), None) =
                        crate::control_automation::lane_status(self.session, owner, |lane| {
                            custom_devices::rack_lane(lane) == Some(key)
                        })?
                    else {
                        return None;
                    };
                    telemetry.automated_parameter(parameter.slot)
                })
            });
            let drag_id = draft_id.with(("drag", stamp.revision, parameter.slot));
            let mut value = ui
                .data_mut(|data| data.remove_temp::<f32>(drag_id))
                .or(live)
                .unwrap_or_else(|| review.normalized(parameter) as f32);
            let label = ui.label(&parameter.name);
            ui.spacing_mut().slider_width = (ui.available_width()
                - ui.spacing().interact_size.x
                - 2. * ui.spacing().item_spacing.x)
                .max(32.);
            let response = ui
                .add(egui::Slider::new(&mut value, 0.0..=1.0))
                .labelled_by(label.id);
            let command = |normalized| control.command(self.rack, normalized);
            crate::control_automation::Control {
                session: self.session,
                track: owner,
                key,
                target: AutomationTarget::RackCustom {
                    rack: self.rack,
                    control,
                },
                reset: command(parameter.normalized(parameter.default) as f32),
            }
            .show(ui, &response);
            if response.dragged() {
                ui.data_mut(|data| data.insert_temp(drag_id, value));
            }
            if response.dragged() || response.drag_stopped() {
                crate::record::parameters::touch(
                    ui.ctx(),
                    stamp,
                    command(value),
                    response.drag_stopped(),
                );
            }
            if response.drag_stopped() || response.changed() && !response.dragged() {
                self.commands.push(command(value));
            }
        }
    }
}
