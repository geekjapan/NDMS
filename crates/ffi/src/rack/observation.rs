// SPDX-License-Identifier: AGPL-3.0-only

use ndms_engine::{NodeId, RackAddress};

use super::{Address, ROOT, read_rack};
use crate::{
    NotaEngine, access,
    state::{Engine, MASTER_TRACK_ID},
};

pub(crate) fn readback(
    engine: &Engine,
    track: i32,
    host: i32,
) -> Option<&ndms_racks::RackReadback> {
    let node = if track == MASTER_TRACK_ID {
        NodeId::Master
    } else {
        NodeId::Track(engine.track_index(track)?)
    };
    let address = match Address::from_host(host).ok()? {
        Address::Instrument => RackAddress::Instrument,
        Address::Pad(chain) => RackAddress::Drum(chain),
        Address::Audio(index) => RackAddress::Audio(index),
        Address::Midi(index) => RackAddress::Midi(index),
    };
    if engine.runtime.running() {
        engine.runtime.rack_readback(node, address)
    } else {
        engine.cached_renderer()?.rack_readback(node, address)
    }
}

pub(crate) fn meter(e: *const NotaEngine, track: i32, host: i32, chain: i32) -> f32 {
    access(e, 0.0, 0.0, |engine| {
        readback(engine, track, host)
            .and_then(|rack| rack.chain_level(chain.try_into().ok()?))
            .unwrap_or(0.0)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_chain_meter(e: *const NotaEngine, track: i32, chain: i32) -> f32 {
    meter(e, track, ROOT, chain)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_meter(
    e: *const NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
) -> f32 {
    meter(e, track, host, chain)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_live_selector(e: *const NotaEngine, track: i32, host: i32) -> f32 {
    access(e, 0.5, 0.5, |engine| {
        if let Some(observed) = readback(engine, track, host) {
            return observed.selector();
        }
        if read_rack(engine, track, host).is_ok() {
            0.5
        } else {
            0.0
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_chain_sampler_play_position(
    e: *const NotaEngine,
    track: i32,
    chain: i32,
) -> f32 {
    nota_rackdev_chain_sampler_play_position(e, track, ROOT, chain)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_sampler_play_position(
    e: *const NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
) -> f32 {
    access(e, -1.0, -1.0, |engine| {
        readback(engine, track, host)
            .and_then(|rack| rack.sampler_position(chain.try_into().ok()?))
            .unwrap_or(-1.0)
    })
}

fn midi_readback(
    engine: &mut Engine,
    track: i32,
    host: i32,
    chain: i32,
    slot: i32,
) -> Option<&ndms_midi_effects::MidiEffectObserver> {
    let (chain, slot) = (usize::try_from(chain).ok()?, usize::try_from(slot).ok()?);
    engine.track_index(track)?;
    if !engine.runtime.running() && engine.cached_renderer().is_none() {
        engine.session_renderer().ok()?;
    }
    readback(engine, track, host)?.midi(chain, slot)
}

pub(crate) fn midi_last(
    e: *const NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    slot: i32,
    input: bool,
) -> i32 {
    access(e, -1, -1, |engine| {
        midi_readback(engine, track, host, chain, slot).map_or(-1, |observer| {
            if input {
                observer.last_in()
            } else {
                observer.last_out()
            }
        })
    })
}

/// # Safety
/// A non-null output points to cap writable floats if cap is positive.
pub(crate) unsafe fn midi_scope(
    e: *const NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    slot: i32,
    out: *mut f32,
    cap: i32,
) -> i32 {
    if out.is_null() || !out.is_aligned() || cap <= 0 {
        return 0;
    }
    access(e, 0, 0, |engine| {
        midi_readback(engine, track, host, chain, slot).map_or(0, |observer| {
            let mut initialized = [0.0; ndms_midi_effects::MIDI_SCOPE_CAPACITY];
            let cap = (cap as usize).min(initialized.len());
            let written = observer.scope(&mut initialized[..cap]);
            unsafe { std::ptr::copy_nonoverlapping(initialized.as_ptr(), out, written) };
            written as i32
        })
    })
}

pub(crate) fn midi_command(
    e: *mut NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    slot: i32,
    command: i32,
) {
    if command == 1 {
        access(e, (), (), |engine| {
            if let Some(observer) = midi_readback(engine, track, host, chain, slot) {
                observer.command(command);
            }
        });
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_chain_midi_last_in(
    e: *const NotaEngine,
    track: i32,
    chain: i32,
    slot: i32,
) -> i32 {
    midi_last(e, track, ROOT, chain, slot, true)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_chain_midi_last_out(
    e: *const NotaEngine,
    track: i32,
    chain: i32,
    slot: i32,
) -> i32 {
    midi_last(e, track, ROOT, chain, slot, false)
}

/// # Safety
/// A non-null output points to cap writable floats if cap is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rack_chain_midi_scope(
    e: *const NotaEngine,
    track: i32,
    chain: i32,
    slot: i32,
    out: *mut f32,
    cap: i32,
) -> i32 {
    unsafe { midi_scope(e, track, ROOT, chain, slot, out, cap) }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_chain_midi_command(
    e: *mut NotaEngine,
    track: i32,
    chain: i32,
    slot: i32,
    command: i32,
) {
    midi_command(e, track, ROOT, chain, slot, command);
}

fn chain_readback(
    engine: &mut Engine,
    track: i32,
    host: i32,
    chain: i32,
) -> Option<(&ndms_racks::RackReadback, usize)> {
    let chain = usize::try_from(chain).ok()?;
    if track != MASTER_TRACK_ID {
        engine.track_index(track)?;
    }
    if !engine.runtime.running() && engine.cached_renderer().is_none() {
        engine.session_renderer().ok()?;
    }
    Some((readback(engine, track, host)?, chain))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_instrument_voice_count(
    e: *const NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
) -> i32 {
    access(e, -1, -1, |engine| {
        chain_readback(engine, track, host, chain)
            .and_then(|(rack, chain)| rack.voice_count(chain))
            .unwrap_or(-1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_chain_instrument_voice_count(
    e: *const NotaEngine,
    track: i32,
    chain: i32,
) -> i32 {
    nota_rackdev_chain_instrument_voice_count(e, track, ROOT, chain)
}

/// # Safety
/// A non-null output provides aligned storage for cap writable integers when cap is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_chain_instrument_held_notes(
    e: *const NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    out: *mut i32,
    cap: i32,
) -> i32 {
    if out.is_null() || !out.is_aligned() || cap <= 0 {
        return 0;
    }
    access(e, 0, 0, |engine| {
        let Some((rack, chain)) = chain_readback(engine, track, host, chain) else {
            return 0;
        };
        let mut pitches = [0; 128];
        let cap = (cap as usize).min(pitches.len());
        let count = rack.held_notes(chain, &mut pitches[..cap]);
        for (index, &pitch) in pitches[..count].iter().enumerate() {
            unsafe { out.add(index).write(i32::from(pitch)) };
        }
        count as i32
    })
}

/// # Safety
/// A non-null output provides aligned storage for cap writable integers when cap is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rack_chain_instrument_held_notes(
    e: *const NotaEngine,
    track: i32,
    chain: i32,
    out: *mut i32,
    cap: i32,
) -> i32 {
    unsafe { nota_rackdev_chain_instrument_held_notes(e, track, ROOT, chain, out, cap) }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_device_gain_reduction(
    e: *const NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    slot: i32,
) -> f32 {
    access(e, 0.0, 0.0, |engine| {
        chain_readback(engine, track, host, chain)
            .and_then(|(rack, chain)| rack.effect(chain, slot.try_into().ok()?))
            .map_or(0.0, |effect| effect.gain_reduction_db())
    })
}

/// # Safety
/// A non-null output points to cap aligned writable floats if cap is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_chain_device_scope(
    e: *const NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    slot: i32,
    out: *mut f32,
    cap: i32,
) -> i32 {
    if out.is_null() || !out.is_aligned() || cap <= 0 {
        return 0;
    }
    access(e, 0, 0, |engine| {
        let Some(effect) = chain_readback(engine, track, host, chain)
            .and_then(|(rack, chain)| rack.effect(chain, slot.try_into().ok()?))
        else {
            return 0;
        };
        let mut scratch = [0.0; ndms_effects::EFFECT_SCOPE_CAPACITY];
        let cap = (cap as usize).min(scratch.len());
        let written = effect.read_scope(&mut scratch[..cap]);
        unsafe { std::ptr::copy_nonoverlapping(scratch.as_ptr(), out, written) };
        written as i32
    })
}

/// # Safety
/// A non-null output points to cap aligned writable floats when cap is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_chain_instrument_scope(
    e: *const NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    out: *mut f32,
    cap: i32,
) -> i32 {
    if out.is_null() || !out.is_aligned() || cap < 2 {
        return 0;
    }
    access(e, 0, 0, |engine| {
        let Some((rack, chain)) = chain_readback(engine, track, host, chain) else {
            return 0;
        };
        let mut initialized = [0.0; ndms_instruments::GRAIN_SCOPE_VALUES];
        let cap = (cap as usize).min(initialized.len());
        let count = rack.instrument_scope(chain, &mut initialized[..cap]);
        unsafe { std::ptr::copy_nonoverlapping(initialized.as_ptr(), out, count) };
        count as i32
    })
}

/// # Safety
/// A non-null output points to cap aligned writable floats when cap is positive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rack_chain_instrument_scope(
    e: *const NotaEngine,
    track: i32,
    chain: i32,
    out: *mut f32,
    cap: i32,
) -> i32 {
    unsafe { nota_rackdev_chain_instrument_scope(e, track, ROOT, chain, out, cap) }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_device_action(
    e: *mut NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    slot: i32,
    id: i32,
    index: i32,
    value: f32,
) {
    let Ok(slot) = usize::try_from(slot) else {
        return;
    };
    access(e, (), (), |engine| {
        if let Some(sender) = chain_readback(engine, track, host, chain)
            .and_then(|(rack, chain)| rack.effect_actions(chain, slot))
        {
            sender.enqueue(id, index, value);
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_instrument_action(
    e: *mut NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    id: i32,
    index: i32,
    value: f32,
) {
    access(e, (), (), |engine| {
        if id != 14
            && value.is_finite()
            && crate::track_instrument::twin::action(engine, track, host, chain, id, index, value)
        {
            return;
        }
        if id == 1 && engine.finish_deferred_rewind().is_err() {
            return;
        }
        if let Some(sender) = chain_readback(engine, track, host, chain)
            .and_then(|(rack, chain)| rack.instrument_actions(chain))
        {
            sender.enqueue(id, index, value);
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_chain_instrument_action(
    e: *mut NotaEngine,
    track: i32,
    chain: i32,
    id: i32,
    index: i32,
    value: f32,
) {
    nota_rackdev_chain_instrument_action(e, track, ROOT, chain, id, index, value);
}
