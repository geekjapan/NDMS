// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;
use crate::{
    device_links::{Clipboard, RackClip, place_rack_midi_route},
    state::Engine,
};

const MAX_CHILDREN: usize = 1024;
const MAX_INSTRUMENT_MIDI_CHAINS: usize = 16;
const MIDI_SLOT_BASE: i32 = -1000;

fn children(chain: &Chain, midi: bool) -> &[Child] {
    if midi { &chain.midi } else { &chain.effects }
}

fn children_mut(chain: &mut Chain, midi: bool) -> &mut Vec<Child> {
    if midi {
        &mut chain.midi
    } else {
        &mut chain.effects
    }
}

struct Target {
    track: i32,
    host: i32,
    chain: i32,
}

impl Target {
    fn rack(&self, engine: &Engine) -> Result<RackState> {
        let rack = read_rack(engine, self.track, self.host)?;
        at(&rack.chains, self.chain).ok_or(INVALID)?;
        Ok(rack)
    }

    fn list(&self, midi: bool) -> List {
        List::Children {
            track: self.track,
            host: self.host,
            chain: self.chain,
            midi,
        }
    }

    fn accepts(kind: RackKind, midi: bool) -> bool {
        if midi {
            matches!(kind, RackKind::Instrument | RackKind::Midi)
        } else {
            kind != RackKind::Midi
        }
    }

    fn midi_limit(&self) -> bool {
        self.host == -1 && self.chain as usize >= MAX_INSTRUMENT_MIDI_CHAINS
    }
}

fn copy(e: *mut NotaEngine, target: Target, slot: i32, midi: bool) -> i32 {
    access(e, 0, 0, |engine| {
        let Ok(rack) = target.rack(engine) else {
            return 0;
        };
        let Some(child) = at(children(&rack.chains[target.chain as usize], midi), slot) else {
            return 0;
        };
        i32::from(Clipboard::capture_child(
            engine,
            target.track,
            (target.host, target.chain, slot),
            child,
            midi,
        ))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_device_copy(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
) -> i32 {
    copy(
        e,
        Target {
            track: t,
            host,
            chain,
        },
        slot,
        false,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_midi_copy(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
) -> i32 {
    copy(
        e,
        Target {
            track: t,
            host,
            chain,
        },
        slot,
        true,
    )
}

fn position(len: usize, requested: i32) -> usize {
    usize::try_from(requested)
        .ok()
        .filter(|&i| i <= len)
        .unwrap_or(len)
}

fn insertable(child: &Child, midi: bool) -> bool {
    if midi {
        (0..=5).contains(&child.kind)
    } else {
        child.kind != 5
            && child.plugin_id.is_empty()
            && ndms_effects::builtin_is_supported(child.kind as u32)
    }
}

#[derive(Default)]
struct Paste {
    midi: Vec<Child>,
    audio: Vec<Child>,
    skipped: usize,
    midi_route: Option<serde_json::Value>,
}

impl Paste {
    fn insert(
        mut self,
        engine: &mut Engine,
        target: Target,
        midi_at: i32,
        audio_at: i32,
    ) -> Result<(Option<usize>, Option<usize>)> {
        let midi_count = self.midi.len();
        let audio_count = self.audio.len();
        with_edit(
            engine,
            |engine| {
                edit_rack_with_manifest(
                    engine,
                    target.track,
                    target.host,
                    true,
                    |rack, manifest, owner| {
                        let mut first = [None; 2];
                        for (midi, added, requested) in
                            [(true, self.midi, midi_at), (false, self.audio, audio_at)]
                        {
                            if added.is_empty() {
                                continue;
                            }
                            let chain = index(target.chain)?;
                            let list = children_mut(&mut rack.chains[chain], midi);
                            let count = list.len();
                            if count + added.len() > MAX_CHILDREN {
                                return Err(INVALID);
                            }
                            let at = position(count, requested);
                            let inserted = added.len();
                            let map: Vec<_> = (0..count)
                                .map(|old| Some(if old >= at { old + inserted } else { old }))
                                .collect();
                            links::remap_children(manifest, owner, target.host, chain, midi, &map)
                                .map_err(|_| INVALID)?;
                            list.splice(at..at, added);
                            if midi && let Some(route) = self.midi_route.take() {
                                place_rack_midi_route(
                                    manifest,
                                    owner,
                                    target.host,
                                    target.chain,
                                    at,
                                    route,
                                )?;
                            }
                            for mapping in &mut rack.mappings {
                                if mapping.chain == target.chain
                                    && let Some(slot) = mapping_slot(mapping.device, midi)
                                    && slot >= at
                                {
                                    mapping.device = encoded_slot(slot + inserted, midi);
                                }
                            }
                            first[usize::from(!midi)] = Some(at);
                        }
                        Ok((first[0], first[1]))
                    },
                )
            },
            |ids, &(first_midi, first_audio)| {
                for (midi, start) in [(true, first_midi), (false, first_audio)] {
                    if let Some(start) = start {
                        let count = if midi { midi_count } else { audio_count };
                        for i in start..start + count {
                            ids.edit(target.list(midi), Edit::Insert(i));
                        }
                    }
                }
            },
        )
    }
}

fn paste_single(e: *mut NotaEngine, target: Target, at: i32, midi: bool) -> i32 {
    access(e, -1, -1, |engine| {
        let Ok(rack) = target.rack(engine) else {
            return -1;
        };
        let Ok(mut clips) = engine.device_clipboard.rack_clips(engine.document()) else {
            return -1;
        };
        if clips.len() != 1 {
            return -1;
        }
        let (child, route) = match (clips.remove(0), midi) {
            (RackClip::Instrument, _) => return -1,
            (RackClip::Audio(child), false) => (child, None),
            (RackClip::Midi(child, route), true) => (child, route),
            _ => return -2,
        };
        if !Target::accepts(rack.kind, midi) {
            return -2;
        }
        if !insertable(&child, midi) {
            return -3;
        }
        if midi && target.midi_limit() {
            return -5;
        }
        let mut paste = Paste {
            midi_route: route,
            ..Paste::default()
        };
        let devices = if midi {
            &mut paste.midi
        } else {
            &mut paste.audio
        };
        devices.push(child);
        paste
            .insert(engine, target, at, at)
            .map_or(-1, |(m, a)| m.or(a).map_or(-1, |at| at as i32))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_device_paste(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    at: i32,
) -> i32 {
    paste_single(
        e,
        Target {
            track: t,
            host,
            chain,
        },
        at,
        false,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_midi_paste(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    at: i32,
) -> i32 {
    paste_single(
        e,
        Target {
            track: t,
            host,
            chain,
        },
        at,
        true,
    )
}

/// # Safety
/// Each non-null output points to writable storage for one properly aligned integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_chain_paste_devices(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    midi_at: i32,
    audio_at: i32,
    skipped: *mut i32,
    first_midi: *mut i32,
    first_audio: *mut i32,
) -> i32 {
    if [skipped, first_midi, first_audio]
        .iter()
        .any(|p| !p.is_null() && !p.is_aligned())
    {
        return -1;
    }
    access(e, -1, -1, |engine| {
        let target = Target {
            track: t,
            host,
            chain,
        };
        let Ok(rack) = target.rack(engine) else {
            return -1;
        };
        let write = |p: *mut i32, v| {
            if !p.is_null() {
                unsafe { p.write(v) }
            }
        };
        write(skipped, 0);
        write(first_midi, -1);
        write(first_audio, -1);
        let Ok(clips) = engine.device_clipboard.rack_clips(engine.document()) else {
            return -3;
        };
        if clips.is_empty() {
            return -1;
        }
        let mut paste = Paste::default();
        for clip in clips {
            match clip {
                RackClip::Audio(child)
                    if Target::accepts(rack.kind, false) && insertable(&child, false) =>
                {
                    paste.audio.push(child);
                }
                RackClip::Midi(child, _)
                    if Target::accepts(rack.kind, true)
                        && !target.midi_limit()
                        && insertable(&child, true) =>
                {
                    paste.midi.push(child);
                }
                _ => paste.skipped += 1,
            }
        }
        let count = paste.midi.len() + paste.audio.len();
        write(skipped, paste.skipped as i32);
        if count == 0 {
            return 0;
        }
        paste
            .insert(engine, target, midi_at, audio_at)
            .map_or(-1, |(midi, audio)| {
                write(first_midi, midi.map_or(-1, |index| index as i32));
                write(first_audio, audio.map_or(-1, |index| index as i32));
                count as i32
            })
    })
}

fn mapping_slot(device: i32, midi: bool) -> Option<usize> {
    let value = if midi {
        i64::from(MIDI_SLOT_BASE) - i64::from(device)
    } else {
        i64::from(device)
    };
    usize::try_from(value).ok()
}

fn encoded_slot(index: usize, midi: bool) -> i32 {
    if midi {
        MIDI_SLOT_BASE - index as i32
    } else {
        index as i32
    }
}

fn move_to(e: *mut NotaEngine, target: Target, slot: i32, to: i32, midi: bool) -> i32 {
    access(e, -1, -1, |engine| {
        if to == target.chain {
            return -1;
        }
        let (Ok(from_chain), Ok(to_chain), Ok(from_slot)) =
            (index(target.chain), index(to), index(slot))
        else {
            return -1;
        };
        let Ok(rack) = target.rack(engine) else {
            return -1;
        };
        let list = children(&rack.chains[from_chain], midi);
        let Some(destination) = rack.chains.get(to_chain) else {
            return -1;
        };
        if from_slot >= list.len() || !Target::accepts(rack.kind, midi) {
            return -1;
        }
        if midi && target.host == -1 && to_chain >= MAX_INSTRUMENT_MIDI_CHAINS {
            return -5;
        }
        let count = list.len();
        let to_slot = children(destination, midi).len();
        with_edit(
            engine,
            |engine| {
                edit_rack_with_manifest(
                    engine,
                    target.track,
                    target.host,
                    true,
                    |rack, manifest, owner| {
                        links::transfer_child(
                            manifest,
                            owner,
                            target.host,
                            from_chain,
                            midi,
                            from_slot,
                            count,
                            (to_chain, to_slot),
                        )
                        .map_err(|_| INVALID)?;
                        let child =
                            children_mut(&mut rack.chains[from_chain], midi).remove(from_slot);
                        children_mut(&mut rack.chains[to_chain], midi).push(child);
                        for mapping in &mut rack.mappings {
                            if mapping.chain == target.chain
                                && let Some(slot) = mapping_slot(mapping.device, midi)
                            {
                                if slot == from_slot {
                                    mapping.chain = to;
                                    mapping.device = encoded_slot(to_slot, midi);
                                } else if slot > from_slot {
                                    mapping.device = encoded_slot(slot - 1, midi);
                                }
                            }
                        }
                        Ok(to_slot as i32)
                    },
                )
            },
            |ids, _| {
                ids.transfer_child(
                    target.track,
                    target.host,
                    midi,
                    (target.chain, from_slot),
                    (to, to_slot),
                )
            },
        )
        .unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_device_move_to(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
    to: i32,
) -> i32 {
    move_to(
        e,
        Target {
            track: t,
            host,
            chain,
        },
        slot,
        to,
        false,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_midi_move_to(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    slot: i32,
    to: i32,
) -> i32 {
    move_to(
        e,
        Target {
            track: t,
            host,
            chain,
        },
        slot,
        to,
        true,
    )
}
