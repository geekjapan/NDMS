// SPDX-License-Identifier: AGPL-3.0-only
// Device focus order adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{DeviceKind, ProjectSession, TrackId};
use serde_json::{Value, json};

use crate::midi_monitor::{DeviceKnob, hosted};
use crate::settings::Language;

use super::{
    Card, DeviceEditor, builtin_kind, card_name, parameters, rack_kind, registered_slug,
    stage_values,
};

impl DeviceEditor {
    pub(crate) fn controller_focus(
        &mut self,
        session: &ProjectSession,
        track: Option<TrackId>,
        direction: Option<i8>,
    ) -> Value {
        let Some((track, index)) =
            track.and_then(|id| session.track_index(id).map(|index| (id, index)))
        else {
            return Value::Null;
        };
        let cards = cards(session, track, index);
        if cards.is_empty() {
            return Value::Null;
        }
        let current = focused(&cards, self.selected);
        let selected = direction.map_or(current, |direction| {
            current
                .saturating_add_signed(isize::from(direction))
                .min(cards.len() - 1)
        });
        let card = cards[selected];
        if direction.is_some() {
            self.select_one(Some(card.id));
        }
        let (section, prefix, index) = match card.stage {
            DeviceKind::Midi => ("midi", "builtin:midi:", json!(card.slot)),
            DeviceKind::Instrument => ("instrument", "builtin:inst:", json!(-1)),
            DeviceKind::Audio => ("audio", "builtin:fx:", json!(card.slot)),
        };
        let (device, type_key) = if let Some(rack) = rack_kind(card) {
            let kind = match rack {
                ndms_racks::RackKind::Audio => "audio",
                ndms_racks::RackKind::Instrument => "inst",
                ndms_racks::RackKind::Midi => "midi",
                ndms_racks::RackKind::Drum => "drum",
            };
            (card_name(card), format!("rack:{kind}"))
        } else if let Some(kind) = builtin_kind(card.stage, card.value)
            && let Some(slug) = registered_slug(card.stage, kind)
        {
            (card_name(card), format!("{prefix}{slug}"))
        } else {
            ("Device".into(), format!("{prefix}unknown"))
        };
        let native = (card.stage == DeviceKind::Instrument).then(|| {
            ndms_instruments::read_parameter_values(session.document(), card.value)
                .map_err(|error| error.to_string())
        });
        let params =
            parameters::parameters(card.stage, card.value, native.as_ref()).unwrap_or_default();
        let knobs = (0..8)
            .map(|knob| {
                let param = params.get(knob);
                json!({
                    "knob": knob + 1,
                    "name": param.map(parameters::Parameter::name),
                    "value": param.and_then(parameters::Parameter::normalized),
                })
            })
            .collect::<Vec<_>>();
        json!({
            "track": track, "section": section, "index": index,
            "rackChain": null, "rackSlot": null, "device": device, "typeKey": type_key,
            "knobMode": "Device", "page": 0, "pageCount": usize::from(!params.is_empty()),
            "pageName": if params.is_empty() { "" } else { "Main" }, "params": knobs,
        })
    }

    pub(crate) fn select_remote_device(
        &mut self,
        session: &ProjectSession,
        track: TrackId,
        device: ndms_session::DeviceId,
    ) -> bool {
        let Some(index) = session.track_index(track) else {
            return false;
        };
        let row = &session.document().manifest()["tracks"][index];
        if super::find_card(session, track, row, device).is_none() {
            return false;
        }
        self.select_palette_device(session.stamp(), track, device);
        true
    }

    pub(crate) fn hardware_focus_name(
        &self,
        session: &ProjectSession,
        track: TrackId,
    ) -> Option<(ndms_session::DeviceId, String)> {
        let cards = cards(session, track, session.track_index(track)?);
        cards
            .get(focused(&cards, self.selected))
            .map(|card| (card.id, card_name(*card)))
    }

    pub(crate) fn hardware_knobs(
        &self,
        session: &ProjectSession,
        track: TrackId,
        hosted: Option<&hosted::Surface<'_>>,
    ) -> Vec<DeviceKnob> {
        let Some(index) = session.track_index(track) else {
            return Vec::new();
        };
        let cards = cards(session, track, index);
        cards
            .get(focused(&cards, self.selected))
            .map_or_else(Vec::new, |card| card_knobs(session, *card, hosted))
    }

    /// The entry in a card's menu that edits what the knobs do on every device of its type.
    pub(super) fn controller_pages_item(
        &self,
        ui: &mut eframe::egui::Ui,
        session: &ProjectSession,
        card: Card<'_>,
        language: Language,
    ) {
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        let hosted = self.hosted_midi_surface(session);
        #[cfg(not(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )))]
        let hosted: Option<hosted::Surface<'_>> = None;
        let knobs = card_knobs(session, card, hosted.as_ref());
        let label = language.text("Edit controller pages…");
        crate::midi_monitor::page_menu(ui, label, || card_name(card), knobs);
    }
}

/// Every control of one device, in the order of its card.
fn card_knobs(
    session: &ProjectSession,
    card: Card<'_>,
    hosted: Option<&hosted::Surface<'_>>,
) -> Vec<DeviceKnob> {
    if let Some(surface) = hosted.filter(|surface| surface.device.id == card.id) {
        return surface
            .info
            .parameters
            .iter()
            .filter_map(|parameter| {
                let address = hosted::Address {
                    device: surface.device,
                    parameter: parameter.id,
                };
                let parameter = surface.parameter(address)?;
                Some(DeviceKnob::Hosted {
                    address,
                    name: parameter.name.clone(),
                    value: surface.normalized(parameter)?,
                })
            })
            .collect();
    }
    if rack_kind(card).is_some() {
        let Ok(state) = session.rack_state(card.id) else {
            return Vec::new();
        };
        let macros = state.macro_values.into_iter().zip(state.macro_names);
        return macros
            .enumerate()
            .map(|(index, (value, name))| DeviceKnob::Macro {
                device: card.id,
                index,
                name: if name.is_empty() {
                    format!("Macro {}", index + 1)
                } else {
                    name
                },
                value: value.into(),
            })
            .collect();
    }
    parameters::surface_controls(session.document(), card.stage, card.value)
        .into_iter()
        .map(|parameter| parameter.surface_knob(card.id))
        .collect()
}

fn cards(session: &ProjectSession, track: TrackId, index: usize) -> Vec<Card<'_>> {
    let node = &session.document().manifest()["tracks"][index];
    [DeviceKind::Midi, DeviceKind::Instrument, DeviceKind::Audio]
        .into_iter()
        .flat_map(|stage| {
            stage_values(node, stage)
                .iter()
                .enumerate()
                .filter_map(move |(slot, value)| {
                    Some(Card {
                        id: session.device_id(track, stage, slot)?,
                        stage,
                        slot,
                        value,
                    })
                })
        })
        .collect()
}

fn focused(cards: &[Card<'_>], selected: Option<ndms_session::DeviceId>) -> usize {
    cards
        .iter()
        .position(|card| Some(card.id) == selected)
        .or_else(|| {
            cards
                .iter()
                .position(|card| card.stage == DeviceKind::Instrument)
        })
        .unwrap_or_default()
}
