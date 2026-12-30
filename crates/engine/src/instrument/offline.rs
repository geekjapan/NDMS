// SPDX-License-Identifier: AGPL-3.0-only

use super::{Frame, InstrumentKeys, MidiEvent, MidiRender, MidiScratch, TempoMap, TrackInstrument};
use crate::{TrackSource, midi_effects::CcRoute, routing_activity::ActivityBlock, strands::Tracks};
use rayon_core::ThreadPool;

#[derive(Default)]
struct Leaf {
    enabled: bool,
    events: Vec<MidiEvent>,
    pcm: Vec<Frame>,
}

pub(crate) struct OfflinePool {
    pub threads: ThreadPool,
    leaves: Vec<Leaf>,
    last: Option<u64>,
    active: bool,
}

impl OfflinePool {
    pub fn new(threads: ThreadPool) -> Self {
        Self {
            threads,
            leaves: Vec::new(),
            last: None,
            active: false,
        }
    }

    pub fn begin(
        &mut self,
        independent: impl Iterator<Item = usize>,
        tracks: &[TrackSource],
        midi_cc: &[Vec<CcRoute>],
        midi: Option<&MidiRender>,
    ) {
        self.last = None;
        self.active = false;
        if self.threads.current_num_threads() < 2
            || !midi.is_some_and(|midi| {
                !midi.uses_player() && !midi.has_routes() && !midi.live.has_engaged_input()
            })
        {
            return;
        }
        self.leaves.resize_with(tracks.len(), Leaf::default);
        for leaf in &mut self.leaves {
            leaf.enabled = false;
        }
        let mut count = 0;
        for index in independent {
            if let TrackSource::Instrument(instrument) = &tracks[index]
                && matches!(instrument.instrument, TrackInstrument::Leaf(_))
                && !instrument.bypassed
                && instrument.chain.is_empty()
                && midi_cc[index].is_empty()
            {
                self.leaves[index].enabled = true;
                count += 1;
            }
        }
        self.active = count > 1;
    }

    /// Prepare MIDI once on the calling thread, then render disjoint native sources
    /// for the exact mixer sub-block, including feedback splits.
    ///
    /// # Safety
    /// Nothing else may refer to any track until this returns.
    pub unsafe fn stage(
        &mut self,
        tracks: Tracks<'_>,
        (midi, scratch): (&MidiRender, &mut MidiScratch),
        tempo: &TempoMap,
        rate: f64,
        start: u64,
        (frames, activity): (usize, Option<ActivityBlock<'_>>),
    ) -> bool {
        if !self.active || self.last == Some(start) || frames < 64 {
            return true;
        }
        self.last = Some(start);
        // SAFETY: guaranteed by the caller.
        let tracks = unsafe { tracks.all() };
        for (index, (track, leaf)) in tracks.iter_mut().zip(&mut self.leaves).enumerate() {
            if !leaf.enabled {
                continue;
            }
            let TrackSource::Instrument(instrument) = track else {
                unreachable!()
            };
            let Some(events) = midi.prepare_events(
                scratch,
                instrument,
                (tempo, rate),
                index,
                start,
                (frames, activity),
            ) else {
                self.active = false;
                return false;
            };
            leaf.events.clear();
            leaf.events.extend_from_slice(events);
            leaf.pcm.resize(frames, [0.0; 2]);
        }
        self.threads
            .install(|| render(tracks, &mut self.leaves, tempo, rate, start, &self.threads));
        true
    }

    pub fn prepared(&self, index: usize, start: u64) -> Option<(&[Frame], &[MidiEvent])> {
        let leaf = self.leaves.get(index)?;
        (self.active && leaf.enabled && self.last == Some(start))
            .then_some((&leaf.pcm, &leaf.events))
    }
}

fn render(
    tracks: &mut [TrackSource],
    leaves: &mut [Leaf],
    tempo: &TempoMap,
    rate: f64,
    start: u64,
    pool: &ThreadPool,
) {
    if !leaves.iter().any(|leaf| leaf.enabled) {
        return;
    }
    if let [leaf] = leaves {
        let TrackSource::Instrument(instrument) = &mut tracks[0] else {
            unreachable!()
        };
        let keys = InstrumentKeys {
            helpers: Some(pool),
            ..Default::default()
        };
        instrument.begin_part_block();
        instrument.render(tempo, rate, start, (&mut leaf.pcm, keys), &mut leaf.events);
        return;
    }
    let mid = leaves.len() / 2;
    let (a, b) = leaves.split_at_mut(mid);
    let (left, right) = tracks.split_at_mut(mid);
    rayon_core::join(
        || render(left, a, tempo, rate, start, pool),
        || render(right, b, tempo, rate, start, pool),
    );
}
