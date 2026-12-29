// SPDX-License-Identifier: AGPL-3.0-only
// A chord lands when the last key lifts, as in TwinSeq.cpp at ea4778c2.

use crate::settings::loc;
use eframe::egui::{self, Ui};
use ndms_engine::TwinInput;
use ndms_racks::RackKind;
use ndms_session::twin::{TwinEdit, TwinSequenceEdit};
use std::sync::Arc;

use super::Controls;

/// The live keys of the track, as they reach this Twin.
#[derive(Clone, Copy)]
pub(in super::super) struct Keys<'a> {
    pub input: &'a Arc<TwinInput>,
    /// The racks in between, from the track inwards.
    pub gates: &'a [Gate],
}

/// The notes that a rack hands to one of its chains.
#[derive(Clone, Copy)]
pub(in super::super) enum Gate {
    Layer { key: [i32; 2], velocity: [i32; 2] },
    Pad { trigger: i32, tune: i32 },
}

impl Gate {
    pub(in super::super) fn new(rack: RackKind, chain: &ndms_racks::Chain) -> Self {
        if rack == RackKind::Drum {
            Self::Pad {
                trigger: chain.trigger,
                tune: chain.tune.clamp(-48, 48),
            }
        } else {
            Self::Layer {
                key: chain.key,
                velocity: chain.velocity,
            }
        }
    }

    /// The pitch behind the gate. A release has velocity 0.
    fn pass(self, pitch: u8, velocity: u8) -> Option<u8> {
        let note = i32::from(pitch);
        let within = |[low, high]: [i32; 2], value| (low..=high).contains(&value);
        match self {
            Self::Layer {
                key,
                velocity: range,
            } => (within(key, note) && (velocity == 0 || within(range, i32::from(velocity))))
                .then_some(pitch),
            Self::Pad { trigger, tune } => {
                (note == trigger).then(|| (note + tune).clamp(0, 127) as u8)
            }
        }
    }
}

#[derive(Clone, Default)]
struct Recorder {
    reader: Option<(Arc<TwinInput>, u64)>,
    down: u128,
    notes: Vec<u8>,
    velocity: u8,
    cursor: u8,
}

impl Recorder {
    fn poll(&mut self, keys: Keys<'_>, length: u8) -> Option<Vec<(u8, Vec<u8>, u8)>> {
        let input = keys.input;
        let Some((previous, cursor)) = &mut self.reader else {
            self.reader = Some((input.clone(), input.cursor()));
            return Some(Vec::new());
        };
        if !Arc::ptr_eq(previous, input) {
            *previous = input.clone();
            *cursor = 0;
        }
        let mut rows = Vec::new();
        for (pitch, velocity) in input.read(cursor)? {
            let Some(pitch) = keys
                .gates
                .iter()
                .try_fold(pitch, |pitch, gate| gate.pass(pitch, velocity))
            else {
                continue;
            };
            let bit = 1u128 << pitch;
            if velocity > 0 {
                self.down |= bit;
                if self.notes.len() < 6 && !self.notes.contains(&pitch) {
                    self.notes.push(pitch);
                }
                self.velocity = self.velocity.max(velocity);
            } else {
                self.down &= !bit;
                if self.down == 0 && !self.notes.is_empty() {
                    rows.push((
                        self.cursor,
                        std::mem::take(&mut self.notes),
                        std::mem::take(&mut self.velocity),
                    ));
                    self.cursor = (self.cursor + 1) % length;
                }
            }
        }
        Some(rows)
    }
}

pub(super) fn show(
    ui: &mut Ui,
    controls: &mut Controls<'_>,
    pattern: u8,
    length: u8,
    keys: Option<Keys<'_>>,
) -> Option<u8> {
    let key = ui.id().with(("record", pattern));
    let frame = ui.ctx().cumulative_frame_nr();
    let mut rec = ui
        .data_mut(|d| d.remove_temp::<(u64, Recorder)>(key))
        .filter(|(last, _)| {
            frame.saturating_sub(*last) <= 1
                && ui.input(|i| i.focused && !i.key_pressed(egui::Key::Escape))
        })
        .map(|(_, rec)| rec);
    if ui
        .add_enabled(
            keys.is_some() || rec.is_some(),
            egui::Button::selectable(rec.is_some(), loc("Record")),
        )
        .on_hover_text(loc(
            "Play a chord, then release every key to advance. Arm this track for live MIDI.",
        ))
        .clicked()
    {
        rec = if rec.is_some() {
            None
        } else {
            Some(Recorder::default())
        };
    }
    let mut rec = rec?;
    if rec.cursor >= length {
        rec.cursor = 0;
    }
    if let Some(keys) = keys {
        match rec.poll(keys, length) {
            Some(rows) if !rows.is_empty() => controls.edit(TwinEdit::Sequence {
                pattern,
                change: TwinSequenceEdit::Record(rows),
            }),
            None => {
                rec.down = 0;
                rec.notes.clear();
                rec.velocity = 0;
                ui.label(loc("Incomplete chord discarded"));
            }
            _ => {}
        }
    }
    if ui
        .button("Skip")
        .on_hover_text(loc("Record a rest and advance"))
        .clicked()
    {
        controls.edit(TwinEdit::Sequence {
            pattern,
            change: TwinSequenceEdit::Rest(rec.cursor),
        });
        rec.cursor = (rec.cursor + 1) % length;
    }
    let cursor = rec.cursor;
    ui.label(format!("Rec {}", cursor + 1));
    ui.data_mut(|d| d.insert_temp(key, (frame, rec)));
    ui.ctx().request_repaint();
    Some(cursor)
}
