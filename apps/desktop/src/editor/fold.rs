// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Folded row rules follow PianoRowMap at Nota ea4778c2.

use std::collections::BTreeMap;
use std::sync::{
    Arc,
    mpsc::{self, Receiver, TryRecvError},
};
use std::time::Duration;

use eframe::egui::Context;
use ndms_racks::{RackKind, RackState};
use ndms_session::{DeviceKind, TrackId};

use super::{SelectedClip, scale::Scale};
use crate::devices_editor::{device_name, registered_slug};
use crate::song::Note;

pub(super) type PadNames = Arc<Vec<(u8, String)>>;

#[derive(Default)]
pub(super) struct FoldPads {
    key: Option<PadKey>,
    pending: Option<Receiver<Option<PadNames>>>,
    loaded: Option<PadNames>,
}

#[derive(PartialEq, Eq)]
struct PadKey {
    generation: u64,
    track: TrackId,
    state: String,
}

impl FoldPads {
    pub(super) fn names(
        &mut self,
        ctx: &Context,
        target: SelectedClip<'_>,
        dragging: bool,
    ) -> Option<PadNames> {
        let instrument = &target.track_data["instrument"];
        if instrument["kind"].as_i64() != Some(4) {
            return None;
        }
        let state = instrument["state"].as_str().unwrap_or_default();
        let key = PadKey {
            generation: target.session.stamp().generation,
            track: target.track.id,
            state: state.into(),
        };
        if dragging {
            return (self.key.as_ref() == Some(&key))
                .then(|| self.loaded.clone())
                .flatten();
        }
        if self.key.as_ref() != Some(&key) {
            self.pending = None;
            self.loaded = None;
            self.key = Some(key);
            if !state.is_empty() {
                let document = target.session.document().clone();
                let state = state.to_owned();
                let (sender, receiver) = mpsc::sync_channel(1);
                let ctx = ctx.clone();
                if std::thread::Builder::new()
                    .name("ndms-fold-pads".into())
                    .spawn(move || {
                        let pads = ndms_racks::read_state(&document, RackKind::Drum, Some(&state))
                            .ok()
                            .map(|rack| Arc::new(pad_names(rack)));
                        let _ = sender.send(pads);
                        ctx.request_repaint();
                    })
                    .is_ok()
                {
                    self.pending = Some(receiver);
                }
            }
        }
        if let Some(receiver) = &self.pending {
            match receiver.try_recv() {
                Ok(names) => {
                    self.loaded = names;
                    self.pending = None;
                }
                Err(TryRecvError::Disconnected) => self.pending = None,
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(30)),
            }
        }
        self.loaded.clone().or_else(|| Some(Arc::default()))
    }
}

fn pad_names(rack: RackState) -> Vec<(u8, String)> {
    let mut names = BTreeMap::<u8, String>::new();
    for chain in rack.chains {
        let Ok(pitch @ 0..=127) = u8::try_from(chain.trigger) else {
            continue;
        };
        let name = if !chain.name.is_empty() {
            chain.name
        } else if !chain.instrument.plugin_id.is_empty() {
            chain.instrument.plugin_id
        } else if let Some(slug) = registered_slug(DeviceKind::Instrument, chain.instrument.kind) {
            device_name(slug)
        } else {
            super::note_name(pitch)
        };
        names
            .entry(pitch)
            .and_modify(|label| {
                label.push_str(" / ");
                label.push_str(&name);
            })
            .or_insert(name);
    }
    names.into_iter().collect()
}

pub(super) struct PitchRows {
    pitches: Vec<u8>,
    indices: [u8; 128],
    pub(super) compact: bool,
}

impl PitchRows {
    pub(super) fn new(
        fold: bool,
        scale: Scale,
        notes: &[Note],
        pads: Option<&[(u8, String)]>,
    ) -> Self {
        let mut represented = [!fold; 128];
        if fold {
            for note in notes {
                represented[note.pitch as usize] = true;
            }
            if let Some(pads) = pads {
                for (pitch, _) in pads {
                    represented[usize::from(*pitch)] = true;
                }
            } else if scale.enabled {
                for (pitch, use_row) in represented.iter_mut().enumerate() {
                    *use_row |= scale.contains(pitch as i32);
                }
            }
        }
        let compact = fold && represented.contains(&true) && represented.contains(&false);
        let pitches: Vec<_> = (0..128_u8)
            .rev()
            .filter(|pitch| !compact || represented[usize::from(*pitch)])
            .collect();
        let mut indices = [u8::MAX; 128];
        for (row, &pitch) in pitches.iter().enumerate() {
            indices[usize::from(pitch)] = row as u8;
        }
        Self {
            pitches,
            indices,
            compact,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.pitches.len()
    }

    pub(super) fn row(&self, pitch: u8) -> Option<usize> {
        let index = self.indices[usize::from(pitch)];
        (index != u8::MAX).then_some(usize::from(index))
    }

    pub(super) fn near(&self, pitch: u8) -> usize {
        self.row(pitch).unwrap_or_else(|| {
            self.pitches
                .iter()
                .enumerate()
                .min_by_key(|(_, value)| value.abs_diff(pitch))
                .map_or(0, |(index, _)| index)
        })
    }

    pub(super) fn pitch(&self, row: usize) -> u8 {
        self.pitches[row.min(self.len() - 1)]
    }

    pub(super) fn step(&self, pitch: u8, down: isize) -> u8 {
        self.pitch(self.near(pitch).saturating_add_signed(down))
    }
}

pub(super) fn black_key(pitch: u8) -> bool {
    matches!(pitch % 12, 1 | 3 | 6 | 8 | 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drum_pad_rows_take_priority_over_scale_without_hiding_off_pad_notes() {
        let notes = [Note {
            start: 0.0,
            end: 1.0,
            pitch: 61.0,
        }];
        let pads = [(36, "Kick".into()), (42, "Hat".into())];
        let mut scale = Scale::default();
        scale.enabled = true;
        let rows = PitchRows::new(true, scale, &notes, Some(&pads));
        assert_eq!(rows.pitches, [61, 42, 36]);
        assert_eq!(rows.step(36, -1), 42);
        assert_eq!(rows.step(61, 1), 42);
        assert_eq!(rows.near(59), 0);
        assert_eq!(
            PitchRows::new(true, Scale::default(), &[], Some(&[])).len(),
            128
        );
    }
}
