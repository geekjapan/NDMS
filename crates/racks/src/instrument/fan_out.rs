// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from RackInstrument.cpp:596-662 and DrumRack.cpp:213-251.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::ops::Range;

use ndms_instruments::{Helpers, for_each};

use super::{
    BlockDsp, BlockRouting, Branch, EVENT_CAPACITY, Frame, InstrumentRack, MidiEvent,
    SidechainResolver, Source,
};
use crate::lanes::{KEYS, Keys, LANES, Lane, MIN_FRAMES, is_worth_splitting};

/// Buffers that let several chains sound at once. Empty until something splits the rack.
#[derive(Default)]
pub(super) struct FanOut {
    lanes: Vec<ChainLane>,
    events: Vec<MidiEvent>,
}

#[derive(Default)]
struct ChainLane {
    audio: Lane,
    events: Range<usize>,
}

impl FanOut {
    /// Allocate what a block of `frames` needs for `chains` chains.
    fn reserve(&mut self, chains: usize, frames: usize) {
        let lanes = chains.min(LANES).max(self.lanes.len());
        self.lanes.resize_with(lanes, ChainLane::default);
        for lane in &mut self.lanes {
            lane.audio.reserve(frames);
        }
        self.events.clear();
        self.events.reserve_exact(EVENT_CAPACITY);
    }
}

impl Branch {
    /// A pad that still loads keeps its notes on the calling thread.
    fn splits(&self) -> bool {
        let settled = (self.loading.as_ref())
            .is_none_or(|loading| self.source.is_some() && loading.is_empty());
        settled && self.is_builtin() && self.insert_count() <= KEYS
    }

    fn insert_count(&self) -> usize {
        let nested = match &self.source {
            Some(Source::Drum(rack)) => rack.branches.iter().map(|pad| pad.effects.len()).sum(),
            _ => 0,
        };
        nested + self.effects.len()
    }

    /// Ask for every key in the order in which the chain itself would.
    fn collect_keys<'a>(
        &self,
        index: usize,
        sidechain: &mut SidechainResolver<'a, '_>,
        keys: &mut Keys<'a>,
    ) {
        if let Some(Source::Drum(rack)) = &self.source {
            let sounding = |pad: &Branch| pad.source.is_some() && pad.processes_inserts();
            for (pad, _) in rack
                .branches
                .iter()
                .enumerate()
                .filter(|(_, pad)| sounding(pad))
            {
                for slot in 0..rack.branches[pad].effects.len() {
                    keys.ask(&[(index, 0), (pad, slot)], &mut *sidechain);
                }
            }
        }
        if self.processes_inserts() {
            for slot in 0..self.effects.len() {
                keys.ask(&[(index, slot)], &mut *sidechain);
            }
        }
    }
}

impl InstrumentRack {
    /// Allocate what a device callback needs to split this rack or one inside it.
    /// Returns how many parts can sound at once, or 0 when nothing can be split.
    pub fn reserve_helpers(&mut self) -> usize {
        let parts = |branch: &mut Branch| match &mut branch.source {
            Some(Source::Drum(rack)) => rack.reserve_helpers(),
            Some(Source::Instrument(leaf)) => leaf.helper_tasks(),
            Some(Source::Hosted(_)) | None => 0,
        };
        let nested = self.branches.iter_mut().map(parts).max().unwrap_or(0);
        if !self.has_enough_chains() {
            return nested;
        }
        let chains = self.sounding().count();
        self.fan_out.reserve(chains, self.scratch.len());
        chains.max(nested)
    }

    fn sounding(&self) -> impl Iterator<Item = &Branch> {
        self.branches
            .iter()
            .filter(|branch| branch.source.is_some())
    }

    fn has_enough_chains(&self) -> bool {
        let effects = self.sounding().flat_map(|branch| &branch.effects);
        let running = effects.filter(|effect| effect.is_running()).count();
        is_worth_splitting(self.sounding().count(), running)
            && self.branches.iter().all(Branch::splits)
    }

    /// An offline render also splits smaller racks, and allocates when it does.
    pub(super) fn can_fan_out(&self, helpers: &dyn Helpers, frames: usize) -> bool {
        if helpers.is_offline() {
            frames >= 128 && self.sounding().count() > 1 && self.branches.iter().all(Branch::splits)
        } else {
            frames >= MIN_FRAMES && !self.fan_out.lanes.is_empty() && self.has_enough_chains()
        }
    }
}

/// Render the chains that sound side by side and mix them in chain order. Routing,
/// admission and keys stay on the calling thread, also in chain order.
pub(super) fn render<'a>(
    (branches, fan_out): (&mut [Branch], &mut FanOut),
    (routed, played): (&mut Vec<MidiEvent>, &mut Vec<MidiEvent>),
    routing: &BlockRouting<'_>,
    dsp: BlockDsp<'a, '_>,
    sidechain: &mut SidechainResolver<'a, '_>,
    (helpers, frames): (&dyn Helpers, usize),
    mut mix: impl FnMut(&Branch, &[Frame]),
) {
    if helpers.is_offline() {
        fan_out.reserve(branches.len(), frames);
    }
    let FanOut { lanes, events } = fan_out;
    let mut finish = |first: usize,
                      branches: &mut [Branch],
                      lanes: &mut [ChainLane],
                      events: &[MidiEvent],
                      keys: &Keys<'a>| {
        let mut jobs: [Option<(usize, &mut Branch, &mut ChainLane)>; LANES] =
            [const { None }; LANES];
        let sounding = (branches.iter_mut().enumerate().skip(first))
            .filter(|(_, branch)| branch.source.is_some());
        let used = lanes.len();
        for ((job, (index, branch)), lane) in jobs.iter_mut().zip(sounding).zip(lanes) {
            *job = Some((index, branch, lane));
        }
        for_each(helpers, &mut jobs[..used], |_, job| {
            if let Some((index, branch, lane)) = job {
                let events = &events[lane.events.clone()];
                let output = lane.audio.frames(frames);
                branch.render(
                    *index,
                    output,
                    events,
                    dsp,
                    &mut |path| keys.find(path),
                    None,
                );
            }
        });
        for (_, branch, lane) in jobs[..used].iter_mut().flatten() {
            mix(branch, lane.audio.frames(frames));
        }
    };
    let (mut first, mut used) = (0, 0);
    let mut keys = Keys::new();
    events.clear();
    for index in 0..branches.len() {
        if let Some(readback) = dsp.readback {
            readback.set(index, 0.0);
        }
        let branch = &mut branches[index];
        if branch.source.is_none() {
            continue;
        }
        let inserts = branch.insert_count();
        let start = dsp.context.start_frame;
        let incoming = routing.route(index, branch, start, frames, routed, played);
        if used == lanes.len()
            || events.len() + incoming.len() > events.capacity()
            || !keys.has_room(inserts)
        {
            finish(
                first,
                &mut branches[..index],
                &mut lanes[..used],
                events,
                &keys,
            );
            (first, used) = (index, 0);
            keys = Keys::new();
            events.clear();
        }
        let start = events.len();
        events.extend_from_slice(incoming);
        lanes[used].events = start..events.len();
        used += 1;
        branches[index].collect_keys(index, sidechain, &mut keys);
    }
    finish(first, branches, &mut lanes[..used], events, &keys);
}

#[cfg(test)]
mod tests;
