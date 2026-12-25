// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Folded row rules follow PianoRowMap at Nota ea4778c2.

use std::sync::{
    Arc,
    mpsc::{self, Receiver, TryRecvError},
};
use std::time::Duration;

use eframe::egui::Context;
use ndms_racks::RackKind;
use ndms_session::TrackId;

use super::SelectedClip;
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
                            .map(|rack| {
                                Arc::new(
                                    rack.chains
                                        .into_iter()
                                        .filter_map(|chain| {
                                            let pitch = u8::try_from(chain.trigger)
                                                .ok()
                                                .filter(|pitch| *pitch < 128)?;
                                            Some((pitch, chain.name))
                                        })
                                        .collect(),
                                )
                            });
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

pub(super) struct PitchRows {
    pitches: Vec<u8>,
    indices: [u8; 128],
    pub(super) compact: bool,
}

impl PitchRows {
    pub(super) fn new(
        fold: bool,
        scale: bool,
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
            } else if scale {
                for (pitch, use_row) in represented.iter_mut().enumerate() {
                    *use_row |= !black_key(pitch as u8);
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
        let rows = PitchRows::new(true, true, &notes, Some(&pads));
        assert_eq!(rows.pitches, [61, 42, 36]);
        assert_eq!(rows.step(36, -1), 42);
        assert_eq!(rows.step(61, 1), 42);
        assert_eq!(rows.near(59), 0);
        assert_eq!(PitchRows::new(true, false, &[], Some(&[])).len(), 128);
    }
}
