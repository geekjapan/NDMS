// SPDX-License-Identifier: AGPL-3.0-only

//! Names for the devices inside racks and Rhythm voices, which are stored by position only.

use std::{collections::HashMap, sync::Arc};

use ndms_racks::{RackKind, RackState};

use crate::{DeviceId, DeviceKind, ProjectSession, RackEdit, device::Location, edit::Candidate};

/// Where a device is inside a rack. A Rhythm voice counts as a chain of audio effects.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RackChildAddress {
    /// The chain of the outer rack that holds a nested Drum Rack.
    pub outer_chain: Option<usize>,
    pub chain: usize,
    pub kind: DeviceKind,
    /// Zero for the instrument of a chain.
    pub slot: usize,
}

/// One device inside a rack, wherever edits, undo and redo take it.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RackChildId {
    layout: u64,
    named_at: RackChildAddress,
}

/// How many devices each chain holds.
#[derive(Clone, Debug, Default)]
pub(crate) struct Shape {
    pub midi: usize,
    pub effects: usize,
    pub nested: Vec<Shape>,
}

impl Shape {
    pub fn of(root: &RackState) -> Vec<Self> {
        root.chains
            .iter()
            .map(|chain| Self {
                midi: chain.midi.len(),
                effects: chain.effects.len(),
                nested: match chain.instrument.payload.rack() {
                    Some(rack) if root.kind == RackKind::Instrument => Self::of(rack),
                    _ => Vec::new(),
                },
            })
            .collect()
    }
}

pub(crate) type Layouts = HashMap<DeviceId, Arc<Layout>>;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Layout {
    /// Devices that no recorded edit moved are named by this number and their position.
    base: u64,
    chains: Option<Vec<Names>>,
}

/// `None` is a device that the current edit adds.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Names {
    instrument: Option<RackChildId>,
    midi: Vec<Option<RackChildId>>,
    effects: Vec<Option<RackChildId>>,
    nested: Vec<Names>,
}

impl Names {
    fn list(&mut self, kind: DeviceKind) -> Option<&mut Vec<Option<RackChildId>>> {
        match kind {
            DeviceKind::Audio => Some(&mut self.effects),
            DeviceKind::Midi => Some(&mut self.midi),
            DeviceKind::Instrument => None,
        }
    }

    /// Match the devices of the rack, and name the ones that have no name yet.
    fn fit(chains: &mut Vec<Self>, shape: &[Shape], outer_chain: Option<usize>, layout: u64) {
        chains.resize_with(shape.len(), Self::default);
        for (chain, (names, shape)) in chains.iter_mut().zip(shape).enumerate() {
            let name = |kind, slot| RackChildId {
                layout,
                named_at: RackChildAddress {
                    outer_chain,
                    chain,
                    kind,
                    slot,
                },
            };
            names
                .instrument
                .get_or_insert_with(|| name(DeviceKind::Instrument, 0));
            for (list, count, kind) in [
                (&mut names.midi, shape.midi, DeviceKind::Midi),
                (&mut names.effects, shape.effects, DeviceKind::Audio),
            ] {
                list.resize(count, None);
                for (slot, id) in list.iter_mut().enumerate() {
                    id.get_or_insert_with(|| name(kind, slot));
                }
            }
            if outer_chain.is_none() {
                Self::fit(&mut names.nested, &shape.nested, Some(chain), layout);
            }
        }
    }

    fn find(
        chains: &[Self],
        outer_chain: Option<usize>,
        id: RackChildId,
    ) -> Option<RackChildAddress> {
        chains.iter().enumerate().find_map(|(chain, names)| {
            let at = |kind, slot| RackChildAddress {
                outer_chain,
                chain,
                kind,
                slot,
            };
            let slot = |list: &[Option<RackChildId>]| list.iter().position(|x| *x == Some(id));
            if names.instrument == Some(id) {
                return Some(at(DeviceKind::Instrument, 0));
            }
            slot(&names.midi)
                .map(|slot| at(DeviceKind::Midi, slot))
                .or_else(|| slot(&names.effects).map(|slot| at(DeviceKind::Audio, slot)))
                .or_else(|| Self::find(&names.nested, Some(chain), id))
        })
    }

    fn apply(chains: &mut Vec<Self>, edit: &RackEdit) -> Option<()> {
        match *edit {
            RackEdit::MoveChain { chain, index } => {
                let names = (chain < chains.len()).then(|| chains.remove(chain))?;
                (index <= chains.len()).then(|| chains.insert(index, names))?;
            }
            RackEdit::DuplicateChain { index, .. } => {
                (index <= chains.len()).then(|| chains.insert(index, Self::default()))?;
            }
            RackEdit::RemoveChain { chain } => {
                (chain < chains.len()).then(|| chains.remove(chain))?;
            }
            RackEdit::SetChainInstrument { chain, .. } => {
                let names = chains.get_mut(chain)?;
                names.instrument = None;
                names.nested.clear();
            }
            RackEdit::MoveChild {
                chain,
                kind,
                slot,
                index,
            } => {
                let list = chains.get_mut(chain)?.list(kind)?;
                let id = (slot < list.len()).then(|| list.remove(slot))?;
                (index <= list.len()).then(|| list.insert(index, id))?;
            }
            RackEdit::MoveChildToChain {
                chain,
                kind,
                slot,
                destination,
            } => {
                let list = chains.get_mut(chain)?.list(kind)?;
                let id = (slot < list.len()).then(|| list.remove(slot))?;
                chains.get_mut(destination)?.list(kind)?.push(id);
            }
            RackEdit::DuplicateChild {
                chain, kind, index, ..
            } => insert(chains, chain, kind, index)?,
            RackEdit::RemoveChild { chain, kind, slot } => {
                let list = chains.get_mut(chain)?.list(kind)?;
                (slot < list.len()).then(|| list.remove(slot))?;
            }
            // New chains and devices are appended.
            _ => {}
        }
        Some(())
    }
}

fn insert(chains: &mut [Names], chain: usize, kind: DeviceKind, index: usize) -> Option<()> {
    let list = chains.get_mut(chain)?.list(kind)?;
    (index <= list.len()).then(|| list.insert(index, None))
}

fn moves_devices(edit: &RackEdit) -> bool {
    matches!(
        edit,
        RackEdit::AddChain { .. }
            | RackEdit::AddHostedInstrumentChain { .. }
            | RackEdit::RemoveChain { .. }
            | RackEdit::SetChainInstrument { .. }
            | RackEdit::MoveChain { .. }
            | RackEdit::DuplicateChain { .. }
            | RackEdit::AddChild { .. }
            | RackEdit::AddHostedEffect { .. }
            | RackEdit::RemoveChild { .. }
            | RackEdit::MoveChild { .. }
            | RackEdit::MoveChildToChain { .. }
            | RackEdit::DuplicateChild { .. }
    )
}

/// The rack before an edit that adds, moves or removes devices.
pub(crate) fn before(edit: &RackEdit, root: &RackState) -> Option<Vec<Shape>> {
    moves_devices(edit).then(|| Shape::of(root))
}

pub(crate) fn follow(
    batch: &mut Candidate<'_>,
    rack: DeviceId,
    before: &[Shape],
    outer_chain: Option<usize>,
    edit: &RackEdit,
    after: &[Shape],
) {
    record(batch, rack, before, outer_chain, after, |chains| {
        Names::apply(chains, edit)
    });
}

/// A device that the clipboard puts into a rack.
pub(crate) fn follow_insert(
    batch: &mut Candidate<'_>,
    rack: DeviceId,
    before: &[Shape],
    at: RackChildAddress,
    after: &[Shape],
) {
    record(batch, rack, before, at.outer_chain, after, |chains| {
        insert(chains, at.chain, at.kind, at.slot)
    });
}

/// An effect that leaves its Rhythm voice. New ones are appended.
pub(crate) fn follow_voices(
    batch: &mut Candidate<'_>,
    rhythm: DeviceId,
    before: &[Shape],
    removed: Option<(usize, usize)>,
    after: &[Shape],
) {
    record(batch, rhythm, before, None, after, |chains| {
        if let Some((voice, slot)) = removed {
            let list = &mut chains.get_mut(voice)?.effects;
            (slot < list.len()).then(|| list.remove(slot))?;
        }
        Some(())
    });
}

fn record(
    batch: &mut Candidate<'_>,
    rack: DeviceId,
    before: &[Shape],
    outer_chain: Option<usize>,
    after: &[Shape],
    edit: impl FnOnce(&mut Vec<Names>) -> Option<()>,
) {
    let mut layout = batch
        .ids
        .3
        .get(&rack)
        .map_or_else(Layout::default, |layout| layout.as_ref().clone());
    let recorded = layout.chains.take();
    // A device that no edit recorded must not take the name that another one kept.
    let missing = match recorded {
        Some(_) => crate::identity::next_id(),
        None => layout.base,
    };
    let mut chains = recorded.unwrap_or_default();
    Names::fit(&mut chains, before, None, missing);
    let edited = match outer_chain {
        Some(outer) => chains.get_mut(outer).map(|names| &mut names.nested),
        None => Some(&mut chains),
    };
    let next = crate::identity::next_id();
    if edited.and_then(edit).is_none() {
        // The edit does not fit the devices it was recorded for. Give them all new names.
        chains.clear();
    }
    Names::fit(&mut chains, after, None, next);
    layout.chains = Some(chains);
    batch.ids.3.insert(rack, Arc::new(layout));
}

/// A kit replaced the pads of a Drum Rack. None of them is one of the earlier ones.
pub(crate) fn replace_pads(
    batch: &mut Candidate<'_>,
    rack: DeviceId,
    before: &[Shape],
    outer_chain: Option<usize>,
    after: &[Shape],
) {
    record(batch, rack, before, outer_chain, after, |chains| {
        chains.clear();
        Some(())
    });
}

/// The rack was replaced in place. None of its devices is one of the earlier ones.
pub(crate) fn replace(batch: &mut Candidate<'_>, rack: DeviceId) {
    let layout = Layout {
        base: crate::identity::next_id(),
        chains: None,
    };
    batch.ids.3.insert(rack, Arc::new(layout));
}

pub(crate) fn prune(batch: &mut Candidate<'_>) {
    let removed: Vec<_> = batch
        .ids
        .3
        .keys()
        .copied()
        .filter(|rack| Location::resolve(&batch.ids, *rack).is_err())
        .collect();
    for rack in removed {
        batch.ids.3.remove(&rack);
    }
}

impl ProjectSession {
    /// The name of the device at this position. The rack may hold no device there.
    pub fn rack_child_id(&self, rack: DeviceId, address: RackChildAddress) -> Option<RackChildId> {
        let layout = self.current.ids.3.get(&rack);
        let Some(chains) = layout.and_then(|layout| layout.chains.as_ref()) else {
            return Some(RackChildId {
                layout: layout.map_or(0, |layout| layout.base),
                named_at: address,
            });
        };
        let chains = match address.outer_chain {
            Some(outer) => &chains.get(outer)?.nested,
            None => chains,
        };
        let names = chains.get(address.chain)?;
        match address.kind {
            DeviceKind::Instrument => names.instrument.filter(|_| address.slot == 0),
            DeviceKind::Midi => *names.midi.get(address.slot)?,
            DeviceKind::Audio => *names.effects.get(address.slot)?,
        }
    }

    /// Where the named device is now. `None` once it left the rack.
    pub fn rack_child_address(&self, rack: DeviceId, id: RackChildId) -> Option<RackChildAddress> {
        let layout = self.current.ids.3.get(&rack);
        match layout.and_then(|layout| layout.chains.as_ref()) {
            Some(chains) => Names::find(chains, None, id),
            None => (id.layout == layout.map_or(0, |layout| layout.base)).then_some(id.named_at),
        }
    }
}
