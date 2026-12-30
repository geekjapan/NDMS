// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::Ui;
use ndms_session::{Command, DeviceId, ProjectSession, TrackId};

use super::{
    Card, Chain, DeviceEditor, EffectRequest, EffectTarget, effect_panel, is_plugin, kind,
};
use crate::settings::Language;

#[cfg(test)]
mod tests;

impl Chain<'_> {
    /// Move a card within the chain that holds it.
    pub(super) fn move_card(self, device: DeviceId, index: usize) -> Command {
        if self.track == TrackId::MASTER {
            Command::MoveMasterDeviceCard { device, index }
        } else {
            Command::MoveDevice { device, index }
        }
    }
}

impl DeviceEditor {
    /// The Master's inserts use the cards of a track.
    pub(crate) fn show_master_chain(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        language: Language,
        commands: &mut Vec<Command>,
    ) {
        self.show_dock(ui, session, Some(TrackId::MASTER), language, commands);
    }

    /// The Master Utility matches its gain to the level that the whole song reaches.
    pub(super) fn master_gain_match(&mut self, ui: &mut Ui, card: Card<'_>, chain: Chain<'_>) {
        if chain.track != TrackId::MASTER || kind(card) != Some(4) || is_plugin(card) {
            return;
        }
        let observer = self
            .device_meters
            .as_ref()
            .and_then(|m| m.effect(chain.session, chain.track, card.slot))
            .map(|(_, observer)| observer);
        if let Some(gain) = effect_panel::master_gain_match(ui, card, observer) {
            self.effect_request = Some(EffectTarget {
                stamp: chain.session.stamp(),
                track: chain.track,
                device: card.id,
                slot: card.slot,
                request: EffectRequest::MasterUtilityGain(gain),
            });
        }
    }

    /// Plug-ins and Custom effects on the Master are approved outside their card.
    /// Returns whether this card needs no other body.
    pub(super) fn master_body(&mut self, ui: &mut Ui, card: Card<'_>, chain: Chain<'_>) -> bool {
        if chain.track != TrackId::MASTER {
            return false;
        }
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        if is_plugin(card) {
            self.plugins.show_master_parameters(ui, chain.session, card);
            return true;
        }
        // The approval window reviews and runs the Master's custom effects.
        crate::custom_devices::kind(card.stage, card.value).is_some()
    }
}
