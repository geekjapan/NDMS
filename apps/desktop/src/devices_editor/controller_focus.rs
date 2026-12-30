// SPDX-License-Identifier: AGPL-3.0-only
// Device focus order adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{DeviceKind, ProjectSession, RackHostedAddress, TrackId};
use serde_json::{Value, json};

use crate::midi_monitor::{DeviceKnob, hosted};
use crate::settings::Language;

use super::{
    Card, DeviceEditor, RackChild, builtin_kind, card_name, parameters, rack_kind,
    racks::{self, RackPlace},
    registered_slug, stage_values,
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
        let Some(mut focus) = self.focus(session, &cards) else {
            return Value::Null;
        };
        if let Some(direction) = direction {
            // A rack is one device to the buttons that step through the chain.
            let at = focus
                .at
                .saturating_add_signed(isize::from(direction))
                .min(cards.len() - 1);
            self.select_one(Some(cards[at].id));
            focus = Focus::card(at);
        }
        let card = cards[focus.at];
        let (section, index) = match card.stage {
            DeviceKind::Midi => ("midi", json!(card.slot)),
            DeviceKind::Instrument => ("instrument", json!(-1)),
            DeviceKind::Audio => ("audio", json!(card.slot)),
        };
        let prefix = |stage| match stage {
            DeviceKind::Midi => "builtin:midi:",
            DeviceKind::Instrument => "builtin:inst:",
            DeviceKind::Audio => "builtin:fx:",
        };
        let (device, type_key) = if let Some((address, child)) = &focus.child {
            let key = if child.plugin_id.is_empty() {
                let slug = registered_slug(address.stage, child.kind).unwrap_or("unknown");
                format!("{}{slug}", prefix(address.stage))
            } else {
                format!("plugin:{}", child.plugin_id)
            };
            (self.child_title(address.stage, child), key)
        } else if let Some(rack) = rack_kind(card) {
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
            (card_name(card), format!("{}{slug}", prefix(card.stage)))
        } else if let Some(plugin) = card.value["pluginId"].as_str() {
            (card_name(card), format!("plugin:{plugin}"))
        } else {
            (card_name(card), format!("{}unknown", prefix(card.stage)))
        };
        let native = (card.stage == DeviceKind::Instrument).then(|| {
            ndms_instruments::read_parameter_values(session.document(), card.value)
                .map_err(|error| error.to_string())
        });
        let params = if focus.child.is_some() {
            Vec::new()
        } else {
            parameters::parameters(card.stage, card.value, native.as_ref()).unwrap_or_default()
        };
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
            "rackChain": focus.place.map(|(chain, _)| chain),
            "rackSlot": focus.place.map(|(_, slot)| slot),
            "device": device, "typeKey": type_key,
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
        let focus = self.focus(session, &cards)?;
        let card = cards[focus.at];
        let name = match &focus.child {
            Some((address, child)) => self.child_title(address.stage, child),
            None => card_name(card),
        };
        Some((card.id, name))
    }

    /// The device that the knobs are on. The selection inside a rack leads to the device in the
    /// chain, as FocusedDevice.cs:282-330 and ControllerService.cs:391-412 resolve it.
    fn focus(&self, session: &ProjectSession, cards: &[Card<'_>]) -> Option<Focus> {
        let selected = Focus::card(focused(cards, self.selected));
        let default = Focus::card(focused(cards, None));
        let card = cards.get(selected.at)?;
        let Some((_, place)) = self.racks.place.filter(|(rack, _)| *rack == card.id) else {
            return Some(selected);
        };
        let Ok(state) = session.rack_state(card.id) else {
            return Some(selected);
        };
        let place = match place {
            // The chain keeps the selection of a device that is gone.
            RackPlace::Device { chain, stage, slot }
                if racks::child_at(&state, chain, stage, slot).is_none() =>
            {
                RackPlace::Chain(chain)
            }
            place => place,
        };
        let instrument = state.kind == ndms_racks::RackKind::Instrument;
        let (chain, stage, slot, row) = match place {
            // The rack's macros reach the MIDI effects in an Instrument Rack.
            RackPlace::Device { chain, stage, slot } if instrument && stage == DeviceKind::Midi => {
                return Some(Focus {
                    place: Some((chain, slot as i64)),
                    ..selected
                });
            }
            RackPlace::Device { chain, stage, slot } => (chain, stage, slot, slot as i64),
            RackPlace::Chain(chain) if instrument => (chain, DeviceKind::Instrument, 0, -1),
            RackPlace::Chain(_) | RackPlace::Nothing => return Some(default),
        };
        let Some((_, child)) = racks::child_at(&state, chain, stage, slot) else {
            return Some(default);
        };
        let address = RackChild {
            rack: card.id,
            chain,
            stage,
            slot,
        };
        Some(Focus {
            at: selected.at,
            place: Some((chain, row)),
            child: Some((address, child.clone())),
        })
    }

    fn child_title(&self, stage: DeviceKind, child: &ndms_racks::Child) -> String {
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        if let Ok(plugin) = child.plugin_id.parse()
            && let Some(name) = self.plugins.plugin_name(plugin)
        {
            return name.to_owned();
        }
        racks::child_name(child, stage)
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
        let Some(focus) = self.focus(session, &cards) else {
            return Vec::new();
        };
        let card = cards[focus.at];
        match &focus.child {
            Some((address, _)) => child_knobs(session, *address, hosted),
            None => card_knobs(session, card, hosted),
        }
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
        crate::midi_monitor::page_menu(ui, label, || card_name(card), knobs, card_type_key(card));
    }
}

fn card_type_key(card: Card<'_>) -> Option<String> {
    let prefix = |stage| match stage {
        DeviceKind::Midi => "builtin:midi:",
        DeviceKind::Instrument => "builtin:inst:",
        DeviceKind::Audio => "builtin:fx:",
    };
    if let Some(rack) = rack_kind(card) {
        let kind = match rack {
            ndms_racks::RackKind::Audio => "audio",
            ndms_racks::RackKind::Instrument => "inst",
            ndms_racks::RackKind::Midi => "midi",
            ndms_racks::RackKind::Drum => "drum",
        };
        Some(format!("rack:{kind}"))
    } else if let Some(kind) = builtin_kind(card.stage, card.value)
        && let Some(slug) = registered_slug(card.stage, kind)
    {
        Some(format!("{}{slug}", prefix(card.stage)))
    } else {
        card.value["pluginId"]
            .as_str()
            .filter(|plugin| !plugin.is_empty())
            .map(|plugin| format!("plugin:{plugin}"))
    }
}

struct Focus {
    /// Its card in the track's chain.
    at: usize,
    /// The chain and the slot in its rack. The chain's instrument is slot -1.
    place: Option<(usize, i64)>,
    child: Option<(RackChild, ndms_racks::Child)>,
}

impl Focus {
    fn card(at: usize) -> Self {
        Self {
            at,
            place: None,
            child: None,
        }
    }
}

/// Every control of one device in a rack, in the order of its card.
fn child_knobs(
    session: &ProjectSession,
    address: RackChild,
    hosted: Option<&hosted::Surface<'_>>,
) -> Vec<DeviceKnob> {
    let slot = (address.stage != DeviceKind::Instrument).then_some(address.slot);
    let leaf = session.rack_hosted_id(
        address.rack,
        RackHostedAddress {
            drum: None,
            chain: address.chain,
            slot,
        },
    );
    if let Some(surface) = hosted.filter(|surface| Some(surface.device.id) == leaf) {
        return hosted_knobs(surface);
    }
    let Ok(state) = session.rack_state(address.rack) else {
        return Vec::new();
    };
    racks::child_controls(session.document(), &state, address)
}

fn hosted_knobs(surface: &hosted::Surface<'_>) -> Vec<DeviceKnob> {
    let parameters = surface.info.parameters.iter();
    parameters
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
        .collect()
}

/// Every control of one device, in the order of its card.
fn card_knobs(
    session: &ProjectSession,
    card: Card<'_>,
    hosted: Option<&hosted::Surface<'_>>,
) -> Vec<DeviceKnob> {
    if let Some(surface) = hosted.filter(|surface| surface.device.id == card.id) {
        return hosted_knobs(surface);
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
