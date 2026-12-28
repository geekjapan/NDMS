// SPDX-License-Identifier: AGPL-3.0-only
// Auto Filter XL follows Nota DeviceChainView.Xl at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Rect, Ui};
use ndms_session::{
    Command, DeviceKind, ProjectSession, TrackId,
    preset::{self, PresetTarget},
};
use serde_json::Value;

use super::{Card, Chain, effect_panel, kind, stage_values, window::controls};
use crate::settings::Language;

pub(super) const DOCK_HEIGHT: f32 = 765.0;
const KIND: i32 = 7;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Size {
    Large = 0,
    Small = 1,
    Xl = 2,
}

#[derive(Clone, Copy)]
pub(super) enum Placement {
    Inline,
    Panel,
    Placeholder(Rect),
}

pub(super) fn view(card: Card<'_>) -> Option<(usize, Size)> {
    if kind(card) != Some(KIND) {
        return None;
    }
    let (index, small) = effect_panel::compact_view(card)?;
    let size = match card.value["params"][index]
        .as_f64()
        .map(f64::round_ties_even)
    {
        Some(2.0) => Size::Xl,
        _ if small => Size::Small,
        _ => Size::Large,
    };
    Some((index, size))
}

fn cards<'a>(
    session: &'a ProjectSession,
    track: TrackId,
    track_node: &'a Value,
) -> impl Iterator<Item = Card<'a>> {
    let stage = DeviceKind::Audio;
    stage_values(track_node, stage)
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
}

pub(super) fn active<'a>(
    session: &'a ProjectSession,
    track: TrackId,
    track_node: &'a Value,
) -> Option<Card<'a>> {
    cards(session, track, track_node).find(|&card| {
        card.value["folded"] != true && view(card).is_some_and(|(_, size)| size == Size::Xl)
    })
}

pub(super) fn set_size(
    card: Card<'_>,
    chain: Chain<'_>,
    index: usize,
    size: Size,
    commands: &mut Vec<Command>,
) {
    if size == Size::Xl {
        commands.extend(
            cards(chain.session, chain.track, chain.node).filter_map(|other| {
                let (index, saved) = view(other)?;
                (other.id != card.id && saved == Size::Xl).then_some(Command::SetDeviceParameter {
                    device: other.id,
                    index,
                    value: f64::from(Size::Large as u8),
                })
            }),
        );
    }
    commands.push(Command::SetDeviceParameter {
        device: card.id,
        index,
        value: f64::from(size as u8),
    });
}

pub(super) fn choose(ui: &mut Ui, language: Language, size: Size) -> Option<Size> {
    let mut selected = size;
    for (label, value, english, japanese) in [
        ("S", Size::Small, "Small device view", "小さいデバイス表示"),
        ("L", Size::Large, "Large device view", "大きいデバイス表示"),
        ("XL", Size::Xl, "XL device view", "特大デバイス表示"),
    ] {
        let help = controls::localized(language, english, japanese);
        let response = ui
            .selectable_value(&mut selected, value, label)
            .on_hover_text(help);
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::SelectableLabel,
                response.enabled(),
                selected == value,
                help,
            )
        });
    }
    (selected != size).then_some(selected)
}

pub(super) fn presets(ui: &mut Ui, card: Card<'_>, chain: Chain<'_>, commands: &mut Vec<Command>) {
    let tag = preset::state(chain.session, chain.track, card.stage, card.slot);
    let caption = if tag.name.is_empty() {
        "Init".to_owned()
    } else if tag.modified {
        format!("{} *", tag.name)
    } else {
        tag.name
    };
    if let Some(preset) = controls::picker(ui, chain.language, card.stage, KIND, &tag.id, &caption)
        && let Some(patch) = preset.patch(true)
    {
        commands.push(Command::ApplyDevicePreset {
            target: PresetTarget::InPlace {
                track: chain.track,
                index: card.slot,
            },
            patch,
            tag: Some((preset.id.clone(), preset.name().to_owned())),
        });
    }
}

#[cfg(test)]
mod tests;
