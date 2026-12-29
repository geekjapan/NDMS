// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from dsp/rt/ScratchArena.h and the fan-out conditions of RackDevice.cpp:335.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_effects::{Frame, Sidechain};

/// Most chains that sound side by side, as in `ChainScratchBank::kMaxSlots`.
pub(crate) const LANES: usize = 64;
/// Most sidechain keys that the chains of one round can use.
pub(crate) const KEYS: usize = 128;

/// Waking a worker costs more than fewer frames. A tempo curve renders frame by frame.
pub(crate) const MIN_FRAMES: usize = 16;

/// Nota splits a rack with five chains, or with three that have three effects.
pub(crate) fn is_worth_splitting(chains: usize, effects: usize) -> bool {
    chains >= 5 || (chains >= 3 && effects >= 3)
}

/// The output of one chain while others sound beside it.
#[derive(Default)]
pub(crate) struct Lane {
    frames: Vec<Frame>,
    #[cfg(test)]
    pub worker: Option<usize>,
}

impl Lane {
    /// Allocates only while the lane is shorter than `frames`.
    pub fn reserve(&mut self, frames: usize) {
        if self.frames.len() < frames {
            self.frames.resize(frames, [0.0; 2]);
        }
    }

    pub fn frames(&mut self, count: usize) -> &mut [Frame] {
        #[cfg(test)]
        if let Some(worker) = rayon_core::current_thread_index() {
            self.worker = Some(worker);
        }
        &mut self.frames[..count]
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.frames.len()
    }
}

/// Where an insert sits: a chain and a slot, inside the rack's own chain and slot.
type Path = ([(usize, usize); 2], usize);

/// The keys of the chains that sound together. The resolver hands them out on the
/// calling thread, and the chains look them up on theirs.
pub(crate) struct Keys<'a> {
    found: [Option<(Path, Sidechain<'a>)>; KEYS],
    count: usize,
}

impl<'a> Keys<'a> {
    pub fn new() -> Self {
        Self {
            found: [None; KEYS],
            count: 0,
        }
    }

    pub fn has_room(&self, keys: usize) -> bool {
        self.count + keys <= KEYS
    }

    /// Ask the resolver for the insert at `path`, which has one or two steps.
    pub fn ask(
        &mut self,
        path: &[(usize, usize)],
        mut resolve: impl FnMut(&[(usize, usize)]) -> Option<Sidechain<'a>>,
    ) {
        if let Some(key) = resolve(path) {
            let mut at = [(0, 0); 2];
            at[..path.len()].copy_from_slice(path);
            self.found[self.count] = Some(((at, path.len()), key));
            self.count += 1;
        }
    }

    pub fn find(&self, path: &[(usize, usize)]) -> Option<Sidechain<'a>> {
        let mut found = self.found[..self.count].iter().flatten();
        found.find_map(|&((at, steps), key)| (&at[..steps] == path).then_some(key))
    }
}
