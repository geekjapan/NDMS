// SPDX-License-Identifier: AGPL-3.0-only

use super::{BlockDsp, BlockRouting, Branch, Frame, MidiEvent, Sidechain, SidechainResolver};

#[derive(Default)]
pub(super) struct BranchBuffers {
    events: Vec<MidiEvent>,
    pub(super) frames: Vec<Frame>,
    #[cfg(test)]
    worker: Option<usize>,
}

type InsertKey<'a> = ((usize, usize), Sidechain<'a>);

pub(super) fn stage<'a>(
    branches: &mut [Branch],
    buffers: &mut Vec<BranchBuffers>,
    (routed, played): (&mut Vec<MidiEvent>, &mut Vec<MidiEvent>),
    routing: &BlockRouting<'_>,
    dsp: BlockDsp<'a, '_>,
    sidechain: &mut SidechainResolver<'a, '_>,
    frames: usize,
) -> Vec<InsertKey<'a>> {
    buffers.resize_with(branches.len(), BranchBuffers::default);
    let mut keys = Vec::new();
    for (index, (branch, buffers)) in branches.iter_mut().zip(buffers).enumerate() {
        if let Some(readback) = dsp.readback {
            readback.set(index, 0.0);
        }
        buffers.frames.resize(frames, [0.0; 2]);
        buffers.events.clear();
        buffers.events.extend_from_slice(routing.route(
            index,
            branch,
            dsp.context.start_frame,
            frames,
            routed,
            played,
        ));
        if branch.processes_inserts() {
            for slot in 0..branch.effects.len() {
                if let Some(key) = sidechain(&[(index, slot)]) {
                    keys.push(((index, slot), key));
                }
            }
        }
    }
    keys
}

pub(super) fn render<'a>(
    branches: &mut [Branch],
    buffers: &mut [BranchBuffers],
    index: usize,
    dsp: BlockDsp<'a, '_>,
    keys: &[InsertKey<'a>],
) {
    if let [branch] = branches {
        let buffers = &mut buffers[0];
        #[cfg(test)]
        {
            buffers.worker = rayon_core::current_thread_index();
        }
        branch.render(
            index,
            &mut buffers.frames,
            &buffers.events,
            dsp,
            &mut |path| {
                let &[address] = path else {
                    return None;
                };
                keys.iter()
                    .find_map(|&(key_address, key)| (key_address == address).then_some(key))
            },
        );
    } else {
        let mid = branches.len() / 2;
        let (first, rest) = branches.split_at_mut(mid);
        let (first_buffers, rest_buffers) = buffers.split_at_mut(mid);
        rayon_core::join(
            || render(first, first_buffers, index, dsp, keys),
            || render(rest, rest_buffers, index + mid, dsp, keys),
        );
    }
}

#[cfg(test)]
mod tests;
