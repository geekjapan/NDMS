// SPDX-License-Identifier: AGPL-3.0-only
// A/B comparison adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{HashMap, HashSet};

use eframe::egui::Ui;
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, SessionError, Stamp};

use super::{Card, parameters};

type Snapshot = Vec<(usize, f64)>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    A,
    B,
}

impl Side {
    fn label(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::B => "B",
        }
    }

    fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }
}

#[derive(Clone)]
struct Banks {
    active: Side,
    values: [Snapshot; 2],
}

impl Banks {
    fn new(values: &Snapshot) -> Self {
        Self {
            active: Side::A,
            values: [values.clone(), values.clone()],
        }
    }
}

pub(crate) struct CompareEdit {
    stamp: Stamp,
    device: DeviceId,
    side: Side,
    outgoing: Snapshot,
    commands: Vec<Command>,
}

impl CompareEdit {
    pub(super) fn apply(&self, session: &mut ProjectSession) -> Result<Stamp, SessionError> {
        session.apply_manual(self.stamp, &self.commands)
    }
}

struct Wrapped {
    original: Vec<(DeviceKind, Option<i32>, DeviceId)>,
    restored: Vec<DeviceId>,
}

#[derive(Default)]
pub(super) struct Compare {
    banks: HashMap<DeviceId, Banks>,
    wrapped: HashMap<DeviceId, Wrapped>,
    pending: Option<CompareEdit>,
}

impl Compare {
    pub(super) fn wrap(
        &mut self,
        rack: DeviceId,
        original: Vec<(DeviceKind, Option<i32>, DeviceId)>,
    ) {
        if original
            .iter()
            .any(|(_, _, id)| self.banks.contains_key(id))
        {
            self.wrapped.insert(
                rack,
                Wrapped {
                    original,
                    restored: Vec::new(),
                },
            );
        }
    }

    pub(super) fn unwrap_cards(&mut self, rack: DeviceId, restored: &[Card<'_>]) {
        let Some(group) = self.wrapped.get_mut(&rack) else {
            return;
        };
        group.restored.clear();
        // Rack edits can insert or reorder other devices. Match each original
        // at most once, in chain order, like the card signatures in Nota.
        let mut remaining = group.original.clone();
        for card in restored {
            let kind = super::kind(*card);
            let Some(index) = remaining
                .iter()
                .position(|(stage, code, _)| card.stage == *stage && kind == *code)
            else {
                continue;
            };
            let (_, _, old) = remaining.remove(index);
            if let Some(banks) = self.banks.get(&old).cloned() {
                group.restored.push(card.id);
                self.banks.insert(card.id, banks);
            }
        }
    }

    pub(super) fn prune(&mut self, session: &ProjectSession) {
        if self.banks.is_empty() {
            return;
        }
        let mut live: HashSet<_> = session.device_order().collect();
        self.wrapped.retain(|rack, group| {
            live.contains(rack)
                || group.original.iter().any(|(_, _, id)| live.contains(id))
                || group.restored.iter().any(|id| live.contains(id))
        });
        for group in self.wrapped.values() {
            live.extend(group.original.iter().map(|(_, _, id)| *id));
            live.extend(&group.restored);
        }
        self.banks.retain(|device, _| live.contains(device));
    }

    pub(super) fn take_edit(&mut self) -> Option<CompareEdit> {
        self.pending.take()
    }

    pub(super) fn commit(&mut self, edit: CompareEdit) {
        if let Some(banks) = self.banks.get_mut(&edit.device) {
            banks.values[banks.active as usize] = edit.outgoing;
            banks.active = edit.side;
        }
    }

    pub(super) fn menu(
        &mut self,
        ui: &mut Ui,
        card: Card<'_>,
        stamp: Stamp,
        instrument: Option<&Result<Vec<f32>, String>>,
    ) {
        let Ok(params) = parameters(card.stage, card.value, instrument) else {
            return;
        };
        let current: Snapshot = params.iter().filter_map(|param| param.snapshot()).collect();
        if current.is_empty() {
            return;
        }

        let banks = self
            .banks
            .entry(card.id)
            .or_insert_with(|| Banks::new(&current));
        ui.menu_button(
            crate::settings::loc_format("Compare: {0}", &[banks.active.label()]),
            |ui| {
                let destination = banks.active.other();
                for side in [Side::A, Side::B] {
                    if ui.radio(banks.active == side, side.label()).clicked()
                        && side != banks.active
                    {
                        self.pending = Some(CompareEdit {
                            stamp,
                            device: card.id,
                            side,
                            outgoing: current.clone(),
                            commands: banks.values[side as usize]
                                .iter()
                                .map(|&(index, value)| Command::SetDeviceParameter {
                                    device: card.id,
                                    index,
                                    value,
                                })
                                .collect(),
                        });
                        ui.close();
                    }
                }
                ui.separator();
                if ui
                    .button(format!(
                        "Copy {} to {}",
                        banks.active.label(),
                        destination.label()
                    ))
                    .clicked()
                {
                    banks.values[destination as usize] = current;
                    ui.close();
                }
            },
        );
    }
}

#[cfg(test)]
mod tests;
