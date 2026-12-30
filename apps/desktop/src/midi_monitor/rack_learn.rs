// SPDX-License-Identifier: AGPL-3.0-only
// MIDI Learn follows Nota MidiLearnService.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::BTreeMap;
use std::sync::Weak;

use eframe::egui::{self, Context, Ui};
use ndms_session::{
    Command, DeviceId, LaunchMapping, LaunchSource, ProjectSession, RackEdit, Stamp, TrackId,
};

use super::mapping::Edits;

const AVAILABLE: &str = "rack-midi-learn-armed";
const PICK: &str = "rack-midi-learn-pick";

#[derive(Clone)]
pub(super) enum Mode {
    Shared,
    Script(Weak<()>),
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) struct Target {
    pub rack: DeviceId,
    pub chain: usize,
    pub solo: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Pick {
    stamp: Stamp,
    target: Target,
}

impl Pick {
    pub fn bind(
        self,
        session: &ProjectSession,
        source: LaunchSource,
    ) -> Result<Command, &'static str> {
        if self.stamp != session.stamp() {
            return Err("The rack changed. Select its MIDI Learn control again.");
        }
        Ok(self.target.mapping(Some(LaunchMapping::new(source))))
    }
}

impl Target {
    pub fn mapping(self, mapping: Option<LaunchMapping>) -> Command {
        Command::EditRack {
            rack: self.rack,
            edit: RackEdit::SetChainMidiMapping {
                chain: self.chain,
                solo: self.solo,
                mapping,
            },
        }
    }

    pub fn mix(self, value: bool) -> Command {
        Command::EditRack {
            rack: self.rack,
            edit: RackEdit::SetChainMix {
                chain: self.chain,
                volume: None,
                pan: None,
                mute: (!self.solo).then_some(value),
                solo: self.solo.then_some(value),
                transpose: None,
            },
        }
    }

    pub fn label(self, session: &ProjectSession, track: TrackId) -> String {
        let action = if self.solo { "Solo" } else { "Mute" };
        chain_label(session, track, self.rack, self.chain, action)
    }
}

pub(super) fn chain_label(
    session: &ProjectSession,
    track: TrackId,
    rack: DeviceId,
    index: usize,
    action: &str,
) -> String {
    let track = super::mapping::track_name(session, track).unwrap_or("Unnamed track");
    let chain = session
        .rack_state(rack)
        .ok()
        .and_then(|rack| {
            let pad = rack.kind == ndms_racks::RackKind::Drum;
            let chain = rack.chains.get(index)?;
            Some(if !chain.name.is_empty() {
                chain.name.clone()
            } else if pad && chain.trigger >= 0 {
                format!("Pad {}", chain.trigger)
            } else {
                format!("Chain {}", index + 1)
            })
        })
        .unwrap_or_else(|| format!("Missing chain {}", index + 1));
    format!("{track} · {chain} · {action}")
}

#[derive(Clone, Copy)]
pub(super) struct Mapping {
    pub track: TrackId,
    pub target: Target,
    pub binding: LaunchMapping,
    current: bool,
}

pub(super) type Mappings = Vec<Mapping>;

pub(super) fn read(session: &ProjectSession) -> Mappings {
    let mut switches = BTreeMap::new();
    session
        .rack_midi_mappings()
        .filter_map(|(track, rack, chain, solo, binding)| {
            let values = switches.entry(rack).or_insert_with(|| {
                session.rack_state(rack).map_or_else(
                    |_| Vec::new(),
                    |rack| {
                        rack.chains
                            .into_iter()
                            .map(|chain| [chain.mute, chain.solo])
                            .collect()
                    },
                )
            });
            let current = values.get(chain)?[usize::from(solo)];
            Some(Mapping {
                track,
                target: Target { rack, chain, solo },
                binding,
                current,
            })
        })
        .collect()
}

pub(super) fn claims(mappings: &[Mapping], source: LaunchSource) -> bool {
    mappings
        .iter()
        .any(|mapping| mapping.binding.source == source)
}

pub(super) fn apply(
    mappings: &[Mapping],
    source: LaunchSource,
    (before, pressed): (bool, bool),
    edits: &mut Edits,
) -> bool {
    let mut matched = false;
    for &Mapping {
        target,
        binding,
        current,
        ..
    } in mappings
    {
        if binding.source != source {
            continue;
        }
        matched = true;
        if before != pressed && pressed != binding.invert {
            let (_, value) = edits.rack_mix.entry(target).or_insert((current, current));
            *value = !*value;
        }
    }
    matched
}

pub(super) fn prepare(ctx: &Context, mode: Option<Mode>) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::new(AVAILABLE), mode));
}

pub(crate) fn select(ui: &mut Ui, label: &str, stamp: Stamp, target: Target) -> bool {
    let Some(mode) = ui
        .data(|data| data.get_temp::<Option<Mode>>(egui::Id::new(AVAILABLE)))
        .flatten()
    else {
        return false;
    };
    // MidiLearnOverlay.cs:100
    if ui
        .add(
            egui::Button::new(format!("Learn {label}"))
                .fill(crate::theme::role("Accent").gamma_multiply_u8(0x26)),
        )
        .clicked()
    {
        ui.data_mut(|data| data.insert_temp(egui::Id::new(PICK), (Pick { stamp, target }, mode)));
    }
    true
}

pub(super) fn take_pick(ctx: &Context) -> Option<(Pick, Mode)> {
    ctx.data_mut(|data| {
        let id = egui::Id::new(PICK);
        let picked = data.get_temp(id);
        data.remove::<(Pick, Mode)>(id);
        picked
    })
}

#[cfg(test)]
pub(super) fn queue_pick_for_test(ctx: &Context, stamp: Stamp, target: Target, mode: Mode) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::new(PICK), (Pick { stamp, target }, mode)));
}
