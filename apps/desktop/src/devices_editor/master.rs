// SPDX-License-Identifier: AGPL-3.0-only

use super::{
    Card, CardLayout, Chain, Command, DeviceEditor, Ui, card_name, effect_panel, theme, window, xl,
};

#[cfg(test)]
mod tests;

impl DeviceEditor {
    /// Nota opens the Master's inserts in the same cards as a track's (DeviceChainView.cs:112-117).
    pub(super) fn master_card(
        &mut self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        commands: &mut Vec<Command>,
    ) {
        let _text = theme::device_card_text(ui);
        let mut size = xl::Size::Large;
        ui.horizontal_wrapped(|ui| {
            self.bypass_checkbox(ui, card, chain, &card_name(card), commands);
            if let Some((index, saved)) = xl::view(card) {
                size = saved;
                if let Some(next) = xl::choose(ui, chain.language, saved) {
                    xl::set_size(card, chain, index, next, commands);
                }
            } else if let Some((index, small)) = effect_panel::compact_view(card)
                && let Some(next) = window::controls::size(ui, chain.language, small)
            {
                commands.push(Command::SetDeviceParameter {
                    device: card.id,
                    index,
                    value: f64::from(next),
                });
            }
        });
        if self.master_only_body(ui, card, chain) {
            return;
        }
        let layout = CardLayout {
            xl: size == xl::Size::Xl,
            ..CardLayout::default()
        };
        self.card_body(ui, card, chain, commands, layout);
    }

    /// Plug-ins and custom effects on the Master keep their own approval. Reports whether the
    /// card is one of them.
    pub(super) fn master_only_body(
        &mut self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
    ) -> bool {
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        if super::is_plugin(card) {
            self.plugins.show_master_parameters(ui, chain.session, card);
            return true;
        }
        // The approval window reviews and runs the Master's custom effects.
        crate::custom_devices::kind(card.stage, card.value).is_some()
    }
}
