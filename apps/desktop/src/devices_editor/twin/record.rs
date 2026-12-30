// SPDX-License-Identifier: AGPL-3.0-only
// A chord lands when the last key lifts, as in TwinSeq.cpp at ea4778c2.

use crate::settings::loc;
use eframe::egui::{self, Ui};
use ndms_engine::TwinInput;
use ndms_session::twin::{TwinEdit, TwinSequenceEdit};
use std::sync::Arc;

use super::Controls;

#[derive(Clone, Default)]
struct Recorder {
    reader: Option<(Arc<TwinInput>, u64)>,
    down: u128,
    notes: Vec<u8>,
    velocity: u8,
    cursor: u8,
}

impl Recorder {
    fn poll(&mut self, input: &Arc<TwinInput>, length: u8) -> Option<Vec<(u8, Vec<u8>, u8)>> {
        let Some((previous, cursor)) = &mut self.reader else {
            self.reader = Some((input.clone(), input.cursor()));
            return Some(Vec::new());
        };
        let mut played = previous.read(cursor)?;
        if !Arc::ptr_eq(previous, input) {
            *previous = input.clone();
            *cursor = 0;
            played.extend(input.read(cursor)?);
        }
        let mut rows = Vec::new();
        for (pitch, velocity) in played {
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
    input: Option<&Arc<TwinInput>>,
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
            input.is_some() || rec.is_some(),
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
    if let Some(input) = input {
        match rec.poll(input, length) {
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
