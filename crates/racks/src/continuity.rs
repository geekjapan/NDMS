// SPDX-License-Identifier: AGPL-3.0-only

//! What an edited rack takes over from the rack that is playing.
//!
//! Nota forks an edited rack and shares its chain devices with the fork, so nothing restarts
//! (devices/EngineRack.cpp, `forEdit` 162-227, and racks/RackCore.cpp, `forkFrom` 125-171).
//! Built-in chain devices have no ID here. The control thread matches them by content, and the
//! audio thread moves the state.

use std::mem::swap;

use ndms_effects::EffectEdit;
use ndms_project::{ProjectDocument, RackGrainAddress};
use serde_json::{Value, json};

use crate::audio::AudioChild;
use crate::instrument::Source;
use crate::{AudioRack, Chain, Child, InstrumentRack, RackKind, RackState};

/// Where the state of a rack goes in the rack that replaces it. Build it on the control thread.
#[derive(Clone, Debug, Default)]
pub enum RackMap {
    /// Both racks have the same chains and devices.
    #[default]
    Unchanged,
    /// One link per chain of the new rack.
    Edited(Box<[Option<ChainLink>]>),
}

#[derive(Clone, Debug)]
pub struct ChainLink {
    chain: usize,
    source: SourceLink,
    midi: bool,
    effects: Box<[Option<(usize, EffectEdit)>]>,
}

#[derive(Clone, Debug)]
enum SourceLink {
    Fresh,
    Kept,
    /// The program changed. Only a Sampler can keep its voices.
    Rebuilt,
    Nested(RackMap),
}

/// Where a chain of the new rack comes from.
struct ChainSource<'a> {
    chain: usize,
    source: Option<&'a SourceLink>,
    midi: bool,
    effects: Option<&'a [Option<(usize, EffectEdit)>]>,
}

/// The rack of one graph. Sample tables are kept in the document, by track.
#[derive(Debug)]
pub struct RackSite<'a> {
    pub document: &'a ProjectDocument,
    pub track: usize,
    pub state: RackState,
}

#[derive(Clone, Copy)]
struct Site<'a> {
    document: &'a ProjectDocument,
    track: usize,
    drum: Option<usize>,
    state: &'a RackState,
}

impl RackSite<'_> {
    fn site(&self) -> Site<'_> {
        Site {
            document: self.document,
            track: self.track,
            drum: None,
            state: &self.state,
        }
    }
}

/// Match rows that have no ID. Equal rows match first, from both ends, so an insertion or a
/// removal leaves its neighbours alone. The rows of one edit remain, and match in order.
pub fn match_rows<T>(old: &[T], next: &[T], equal: impl Fn(&T, &T) -> bool) -> Vec<Option<usize>> {
    let mut links = vec![None; next.len()];
    let mut used = vec![false; old.len()];
    let shared = old.len().min(next.len());
    let head = (0..shared)
        .take_while(|&index| equal(&old[index], &next[index]))
        .count();
    let tail = (0..shared - head)
        .take_while(|&index| equal(&old[old.len() - 1 - index], &next[next.len() - 1 - index]))
        .count();
    let ends = (0..head)
        .map(|index| (index, index))
        .chain((0..tail).map(|index| (old.len() - 1 - index, next.len() - 1 - index)));
    for (from, to) in ends {
        links[to] = Some(from);
        used[from] = true;
    }
    for to in 0..next.len() {
        if links[to].is_none()
            && let Some(from) =
                (0..old.len()).find(|&from| !used[from] && equal(&old[from], &next[to]))
        {
            links[to] = Some(from);
            used[from] = true;
        }
    }
    let edited: Vec<_> = (0..next.len()).filter(|&to| links[to].is_none()).collect();
    let left: Vec<_> = (0..old.len()).filter(|&from| !used[from]).collect();
    if edited.len() == left.len() {
        for (to, from) in edited.into_iter().zip(left) {
            links[to] = Some(from);
        }
    }
    links
}

impl Child {
    pub(crate) fn same_device(&self, next: &Self) -> bool {
        (self.kind, &self.plugin_id, self.bypassed) == (next.kind, &next.plugin_id, next.bypassed)
            && self.params == next.params
            && self.payload == next.payload
    }
}

fn effect_edit(old: &Child, next: &Child) -> Option<EffectEdit> {
    if (old.kind, &old.plugin_id) != (next.kind, &next.plugin_id) || old.bypassed || next.bypassed {
        return None;
    }
    if !next.plugin_id.is_empty() {
        // The worker decides whether it runs on.
        return Some(EffectEdit::default());
    }
    EffectEdit::between(
        u32::try_from(next.kind).ok()?,
        |index| old.params.get(index).copied(),
        |index| next.params.get(index).copied(),
        old.payload == next.payload,
    )
}

/// MIDI effects of the same kinds keep their notes. Their controls come from the new chain.
fn same_midi(old: &[Child], next: &[Child]) -> bool {
    old.len() == next.len()
        && old
            .iter()
            .zip(next)
            .all(|(old, next)| (old.kind, old.bypassed) == (next.kind, next.bypassed))
}

impl RackMap {
    /// Compare the devices as the racks prepare them, after their macros.
    pub fn new(mut old: RackSite<'_>, mut next: RackSite<'_>) -> Self {
        if old.state.kind != next.state.kind
            || old.state.apply_initial_macros().is_err()
            || next.state.apply_initial_macros().is_err()
        {
            return Self::Edited(next.state.chains.iter().map(|_| None).collect());
        }
        Self::between(old.site(), next.site())
    }

    fn between(old: Site<'_>, next: Site<'_>) -> Self {
        let chains = match_rows(&old.state.chains, &next.state.chains, PartialEq::eq)
            .into_iter()
            .enumerate()
            .map(|(index, from)| {
                let from = from?;
                let (before, after) = (&old.state.chains[from], &next.state.chains[index]);
                let source = match (
                    before.instrument.payload.rack(),
                    after.instrument.payload.rack(),
                ) {
                    (Some(before), Some(after)) => SourceLink::Nested(Self::between(
                        Site {
                            drum: Some(from),
                            state: before,
                            ..old
                        },
                        Site {
                            drum: Some(index),
                            state: after,
                            ..next
                        },
                    )),
                    (None, None) if lowest_pad(old, from) == lowest_pad(next, index) => {
                        source_link((old, from), (next, index))
                    }
                    _ => SourceLink::Fresh,
                };
                let effects = match_rows(&before.effects, &after.effects, Child::same_device)
                    .into_iter()
                    .zip(&after.effects)
                    .map(|(from, child)| {
                        let from = from?;
                        Some((from, effect_edit(&before.effects[from], child)?))
                    })
                    .collect();
                Some(ChainLink {
                    chain: from,
                    source,
                    midi: same_midi(&before.midi, &after.midi),
                    effects,
                })
            })
            .collect();
        Self::Edited(chains)
    }

    /// Whether the notes held in a MIDI rack stay in it. A changed chain list cuts them
    /// (racks/MidiRack.cpp, `structureOf` 84-94 and `cutAll` 121-137).
    pub fn keeps_midi(old: &RackState, next: &RackState) -> bool {
        old.chains.len() == next.chains.len()
            && (old.chains.iter().zip(&next.chains))
                .all(|(old, next)| same_midi(&old.midi, &next.midi))
    }

    fn chain(&self, index: usize) -> Option<ChainSource<'_>> {
        match self {
            Self::Unchanged => Some(ChainSource {
                chain: index,
                source: None,
                midi: true,
                effects: None,
            }),
            Self::Edited(chains) => {
                let link = chains.get(index)?.as_ref()?;
                Some(ChainSource {
                    chain: link.chain,
                    source: Some(&link.source),
                    midi: link.midi,
                    effects: Some(&link.effects),
                })
            }
        }
    }

    /// The old place of a chain that plays on.
    pub fn chain_before(&self, chain: usize) -> Option<usize> {
        Some(self.chain(chain)?.chain)
    }

    /// The place in the old rack of an effect that plays on.
    pub fn effect_before(&self, chain: usize, slot: usize) -> Option<(usize, usize)> {
        let link = self.chain(chain)?;
        let slot = match link.effects {
            Some(effects) => effects.get(slot)?.as_ref()?.0,
            None => slot,
        };
        Some((link.chain, slot))
    }

    /// The old chain of a nested drum rack that plays on, and its own map.
    pub fn drum_before(&self, chain: usize) -> Option<(usize, &Self)> {
        let link = self.chain(chain)?;
        match link.source {
            None => Some((link.chain, &Self::Unchanged)),
            Some(SourceLink::Nested(map)) => Some((link.chain, map)),
            Some(_) => None,
        }
    }
}

fn source_link((old, from): (Site<'_>, usize), (next, index): (Site<'_>, usize)) -> SourceLink {
    let (before, after) = (&old.state.chains[from], &next.state.chains[index]);
    let grain = |site: Site<'_>, chain| {
        let address = RackGrainAddress {
            track: site.track,
            drum: site.drum,
            chain,
        };
        crate::grain::sample(site.document, address).ok().flatten()
    };
    let mosaic = |site: Site<'_>| -> Value {
        site.document.manifest()["tracks"][site.track]["instrument"]["mosaicSamples"].clone()
    };
    let (old_child, child) = (&before.instrument, &after.instrument);
    if (old_child.kind, &old_child.plugin_id, old_child.bypassed)
        != (child.kind, &child.plugin_id, child.bypassed)
        || child.kind == 10 && grain(old, from) != grain(next, index)
        || child.kind == 17 && mosaic(old) != mosaic(next)
    {
        SourceLink::Fresh
    } else if same_source(before, after) {
        SourceLink::Kept
    } else {
        SourceLink::Rebuilt
    }
}

fn same_source(old: &Chain, next: &Chain) -> bool {
    let (before, after) = (&old.instrument, &next.instrument);
    if old.sampler != next.sampler {
        return false;
    }
    // The worker of a plug-in decides whether it runs on.
    if before.payload == after.payload || after.kind < 0 {
        return true;
    }
    let node = json!({
        "sampler": next.sampler.as_ref().map(crate::EmbeddedSample::editor_settings),
    });
    let bytes = |child: &'_ Child| -> Option<Vec<u8>> {
        let bytes = child.payload.bytes().unwrap_or_default();
        (!bytes.is_empty()).then(|| bytes.to_vec())
    };
    ndms_instruments::compatible_state_edit(
        after.kind,
        (&node, bytes(before).as_deref()),
        (&node, bytes(after).as_deref()),
    )
    .unwrap_or(false)
}

/// A sampler pad is prepared for the lowest note that can trigger it.
fn lowest_pad(site: Site<'_>, index: usize) -> Option<(i32, i32)> {
    let chain = &site.state.chains[index];
    (site.state.kind == RackKind::Drum && chain.instrument.kind == 1).then(|| {
        (
            chain.trigger,
            crate::instrument::lowest_tune(site.state, index),
        )
    })
}

impl AudioChild {
    /// Move a linked device. Returns `Some(changed)` when it continues, `None` when it starts again.
    fn continue_from(
        &mut self,
        previous: &mut Self,
        edit: &EffectEdit,
        driven: impl Fn(u32) -> bool,
    ) -> Option<bool> {
        match (self, previous) {
            (Self::Effect(next), Self::Effect(old)) => {
                next.continue_edit_with_change(old, edit, driven)
            }
            (Self::Custom(next), Self::Custom(old)) if next.same_grant(old.as_ref()) => {
                let mut changed = old.restore_parameters_from(next.as_ref(), &driven);
                swap(next, old);
                for &(index, value) in edit.controls() {
                    if !driven(index) {
                        next.set_parameter(index, value);
                        changed = true;
                    }
                }
                Some(changed)
            }
            (Self::Hosted(next), Self::Hosted(old)) if next.can_continue_from(old.as_ref()) => {
                next.continue_from(old.as_mut());
                Some(false)
            }
            _ => None,
        }
    }
}

fn continue_effects(
    next: &mut [AudioChild],
    old: &mut [AudioChild],
    link: &ChainSource<'_>,
    driven: impl Fn(usize, u32) -> bool,
    mut on_continued: impl FnMut(usize, usize),
) -> bool {
    let mut changed = false;
    match link.effects {
        Some(links) => {
            for (slot, (next, link)) in next.iter_mut().zip(links).enumerate() {
                if let Some((from, edit)) = link
                    && let Some(effect_changed) =
                        next.continue_from(&mut old[*from], edit, |param| driven(slot, param))
                {
                    on_continued(slot, *from);
                    changed |= effect_changed;
                }
            }
        }
        None => {
            // An empty edit does not allocate.
            let edit = EffectEdit::default();
            for (slot, (next, old)) in next.iter_mut().zip(old).enumerate() {
                if let Some(effect_changed) =
                    next.continue_from(old, &edit, |param| driven(slot, param))
                {
                    on_continued(slot, slot);
                    changed |= effect_changed;
                }
            }
        }
    }
    changed
}

impl AudioRack {
    /// Take over the devices that the edit leaves alone. Call it on the audio thread.
    pub fn continue_from(&mut self, previous: &mut Self, map: &RackMap) {
        self.continue_from_with(previous, map, |_, _| false);
    }

    /// Like [`Self::continue_from`], skipping base restoration for parameters that `driven` will
    /// write before processing (`None` targets rack macros, `Some((chain, slot))` a chain effect).
    /// Returns whether any child effect restored or changed a parameter.
    pub fn continue_from_with(
        &mut self,
        previous: &mut Self,
        map: &RackMap,
        driven: impl Fn(Option<(usize, usize)>, u32) -> bool,
    ) -> bool {
        if self.sample_rate != previous.sample_rate {
            return false;
        }
        self.dry_delay.continue_from(&mut previous.dry_delay);
        let mut changed = false;
        let mappings = &self.mappings;
        for (index, next) in self.chains.iter_mut().enumerate() {
            if let Some(link) = map.chain(index)
                && let Some(old) = previous.chains.get_mut(link.chain)
            {
                next.delay.continue_from(&mut old.delay);
                let child_driven = |slot: usize, param: u32| {
                    driven(Some((index, slot)), param)
                        || mappings.iter().enumerate().any(|(m, bindings)| {
                            driven(None, m as u32)
                                && bindings.iter().any(|binding| {
                                    matches!(
                                        binding.target,
                                        crate::audio::Target::Parameter {
                                            chain: c,
                                            slot: s,
                                            parameter: p,
                                        } if (c, s, p) == (index, slot, param)
                                    )
                                })
                        })
                };
                if continue_effects(
                    &mut next.devices,
                    &mut old.devices,
                    &link,
                    child_driven,
                    |_, _| {},
                ) {
                    changed = true;
                }
            }
        }
        changed
    }
}

impl InstrumentRack {
    /// Take over the voices and devices that the edit leaves alone. Call it on the audio thread.
    pub fn continue_from(&mut self, previous: &mut Self, map: &RackMap) {
        self.continue_from_with(previous, map, |_| false, |_, _| false);
    }

    /// Like [`Self::continue_from`], skipping base restoration for parameters driven by active
    /// automation, CV, Step CC or macros.
    pub fn continue_from_with(
        &mut self,
        previous: &mut Self,
        map: &RackMap,
        macro_driven: impl Fn(usize) -> bool,
        effect_driven: impl Fn(crate::HostedEffectAddress, u32) -> bool,
    ) {
        self.continue_nested_with(previous, map, None, &macro_driven, &effect_driven);
    }

    fn continue_nested_with(
        &mut self,
        previous: &mut Self,
        map: &RackMap,
        drum: Option<usize>,
        macro_driven: &dyn Fn(usize) -> bool,
        effect_driven: &dyn Fn(crate::HostedEffectAddress, u32) -> bool,
    ) {
        if self.rate != previous.rate {
            return;
        }
        if let (Some(next), Some(old)) = (&mut self.drum_time, &previous.drum_time) {
            next.rng = old.rng;
        }
        if let (Some(next), Some(old)) = (&mut self.mono, &mut previous.mono) {
            swap(&mut next.pressed, &mut old.pressed);
            next.total = old.total;
            next.remaining = old.remaining;
            next.bend = old.bend;
        }
        let macros = &self.macros;
        for (index, next) in self.branches.iter_mut().enumerate() {
            let Some(link) = map.chain(index) else {
                continue;
            };
            let Some(old) = previous.branches.get_mut(link.chain) else {
                continue;
            };
            swap(&mut next.loading, &mut old.loading);
            let kept = match (&mut next.source, &mut old.source) {
                (Some(Source::Instrument(next)), Some(Source::Instrument(old))) => {
                    match link.source {
                        None | Some(SourceLink::Kept) => {
                            next.continue_midi_routing_from(old);
                            true
                        }
                        Some(SourceLink::Rebuilt) => next.continue_program_from(old),
                        Some(SourceLink::Fresh | SourceLink::Nested(_)) => false,
                    }
                }
                // A plug-in cannot be told to end the notes of a changed MIDI chain.
                (Some(Source::Hosted(next)), Some(Source::Hosted(old)))
                    if link.midi
                        && matches!(link.source, None | Some(SourceLink::Kept))
                        && next.can_continue_from(old.as_ref()) =>
                {
                    next.continue_from(old.as_mut());
                    true
                }
                (Some(Source::Drum(next)), Some(Source::Drum(old))) => {
                    let map = match link.source {
                        None => Some(&RackMap::Unchanged),
                        Some(SourceLink::Nested(map)) => Some(map),
                        Some(_) => None,
                    };
                    if let Some(map) = map {
                        let nested_macro = |param: usize| {
                            macros.iter().enumerate().any(|(m, bindings)| {
                                macro_driven(m)
                                    && bindings.iter().any(|&(_, target)| {
                                        matches!(target, crate::instrument::MacroTarget::Drum(c, p) if (c, p) == (index, param))
                                    })
                            })
                        };
                        next.continue_nested_with(
                            old,
                            map,
                            Some(index),
                            &nested_macro,
                            effect_driven,
                        );
                    }
                    map.is_some()
                }
                _ => false,
            };
            if let (Some(next), Some(old)) = (&mut next.pad, &old.pad) {
                next.gain = old.gain;
            }
            if kept && link.midi {
                next.routed_pitches = old.routed_pitches;
                if let (Some(next), Some(old)) = (&mut next.midi, &mut old.midi) {
                    next.continue_midi_routing_from(old);
                }
            } else if kept {
                // The notes that a changed MIDI chain started end here
                // (racks/RackInstrument.cpp, `syncChains` 71-122).
                next.release_source();
            }
            let child_driven = |slot: usize, param: u32| {
                let address = crate::HostedEffectAddress {
                    drum,
                    chain: index,
                    slot,
                };
                effect_driven(address, param)
                    || macros.iter().enumerate().any(|(m, bindings)| {
                        macro_driven(m)
                            && bindings.iter().any(|&(_, target)| {
                                matches!(target, crate::instrument::MacroTarget::Audio(c, s, p) if (c, s, p) == (index, slot, param))
                            })
                    })
            };
            continue_effects(
                &mut next.effects,
                &mut old.effects,
                &link,
                child_driven,
                |slot, from| {
                    if let (Some(next_tail), Some(old_tail)) =
                        (next.tails.get_mut(slot), old.tails.get(from))
                    {
                        *next_tail = *old_tail;
                    }
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::match_rows;

    #[test]
    fn an_edit_leaves_the_other_rows_linked() {
        let links = |old: &[char], next: &[char]| match_rows(old, next, PartialEq::eq);
        let old = ['a', 'b', 'c'];
        assert_eq!(links(&old, &old), [Some(0), Some(1), Some(2)]);
        // One changed row still names the row that it replaces.
        assert_eq!(links(&old, &['a', 'x', 'c']), [Some(0), Some(1), Some(2)]);
        assert_eq!(
            links(&old, &['x', 'a', 'b', 'c']),
            [None, Some(0), Some(1), Some(2)]
        );
        assert_eq!(links(&old, &['b', 'c']), [Some(1), Some(2)]);
        assert_eq!(links(&old, &['c', 'a', 'b']), [Some(2), Some(0), Some(1)]);
        // Equal rows keep their order around an insertion and a removal.
        let pads = ['p', 'p', 'p'];
        assert_eq!(links(&pads, &['p', 'p']), [Some(0), Some(1)]);
        assert_eq!(
            links(&pads, &['p', 'p', 'p', 'q']),
            [Some(0), Some(1), Some(2), None]
        );
        assert_eq!(links(&[], &['a']), [None]);
    }
}
