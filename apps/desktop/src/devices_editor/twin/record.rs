// SPDX-License-Identifier: AGPL-3.0-only
// A chord lands when the last key lifts, as in TwinSeq.cpp at ea4778c2.

use eframe::egui::{self, Ui};
use ndms_engine::TwinInput;
use ndms_racks::{Chain, RackKind};
use ndms_session::twin::{TwinEdit, TwinSequenceEdit};
use std::sync::Arc;

use super::Controls;

/// The keys of the track that a rack chain passes on, and how a pad tunes them
/// (crates/racks/src/instrument.rs).
#[derive(Clone, Copy)]
pub(super) struct Zone {
    key: [i32; 2],
    velocity: [i32; 2],
    tune: i32,
}

impl Zone {
    pub(super) const TRACK: Self = Self {
        key: [0, 127],
        velocity: [1, 127],
        tune: 0,
    };

    pub(super) fn new(rack: RackKind, chain: &Chain) -> Self {
        if rack == RackKind::Drum && chain.trigger >= 0 {
            Self {
                key: [chain.trigger; 2],
                tune: chain.tune.clamp(-48, 48),
                ..Self::TRACK
            }
        } else {
            Self {
                key: chain.key,
                velocity: chain.velocity,
                tune: 0,
            }
        }
    }

    /// The pitch the instrument gets. A release always passes, whatever its velocity was.
    fn admit(self, pitch: u8, velocity: u8) -> Option<u8> {
        let inside = |[low, high]: [i32; 2], value| (low..=high).contains(&i32::from(value));
        (inside(self.key, pitch) && (velocity == 0 || inside(self.velocity, velocity)))
            .then(|| (i32::from(pitch) + self.tune).clamp(0, 127) as u8)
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
    fn poll(
        &mut self,
        input: &Arc<TwinInput>,
        length: u8,
        zone: Zone,
    ) -> Option<Vec<(u8, Vec<u8>, u8)>> {
        let Some((previous, cursor)) = &mut self.reader else {
            self.reader = Some((input.clone(), input.cursor()));
            return Some(Vec::new());
        };
        if !Arc::ptr_eq(previous, input) {
            *previous = input.clone();
            *cursor = 0;
        }
        let mut rows = Vec::new();
        for (key, velocity) in input.read(cursor)? {
            let Some(pitch) = zone.admit(key, velocity) else {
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
            egui::Button::selectable(rec.is_some(), "Record"),
        )
        .on_hover_text(
            "Play a chord, then release every key to advance. Arm this track for live MIDI.",
        )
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
        let zone = controls.rack.map_or(Zone::TRACK, |rack| rack.program.zone);
        match rec.poll(input, length, zone) {
            Some(rows) if !rows.is_empty() => controls.edit(TwinEdit::Sequence {
                pattern,
                change: TwinSequenceEdit::Record(rows),
            }),
            None => {
                rec.down = 0;
                rec.notes.clear();
                rec.velocity = 0;
                ui.label("Incomplete chord discarded");
            }
            _ => {}
        }
    }
    if ui
        .button("Skip")
        .on_hover_text("Record a rest and advance")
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
