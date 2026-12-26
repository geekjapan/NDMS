// SPDX-License-Identifier: AGPL-3.0-only
// A/B comparison adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::{HashMap, HashSet};

use eframe::egui::Ui;
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, SessionError, Stamp};

use super::{Card, array, parameters, stage_values};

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

#[derive(Default)]
pub(super) struct Compare {
    banks: HashMap<DeviceId, Banks>,
    pending: Option<CompareEdit>,
}

impl Compare {
    pub(super) fn prune(&mut self, session: &ProjectSession) {
        if self.banks.is_empty() {
            return;
        }
        let mut live = HashSet::new();
        for (index, track) in array(&session.document().manifest()["tracks"])
            .iter()
            .enumerate()
        {
            if let Some(id) = session.track_id(index) {
                for stage in [DeviceKind::Midi, DeviceKind::Instrument, DeviceKind::Audio] {
                    live.extend(
                        (0..stage_values(track, stage).len())
                            .filter_map(|slot| session.device_id(id, stage, slot)),
                    );
                }
            }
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
        ui.menu_button(format!("Compare: {}", banks.active.label()), |ui| {
            let destination = banks.active.other();
            for side in [Side::A, Side::B] {
                if ui.radio(banks.active == side, side.label()).clicked() && side != banks.active {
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
        });
    }
}

#[cfg(test)]
mod tests;
