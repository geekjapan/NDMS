// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Rack grouping follows EngineRackGrouping.cpp.

use ndms_racks::{RackError, RackKind, grouping};

use super::*;
use crate::{NotaEngine, access, rack::read_rack};

fn group(
    engine: &mut Engine,
    track: i32,
    midi_first: i32,
    midi_count: i32,
    with_instrument: bool,
    fx_first: i32,
    fx_count: i32,
) -> i32 {
    let Some(owner) = owner(engine, track) else {
        return -2;
    };
    let plan = match grouping::plan_group(
        engine.document().manifest(),
        owner,
        (midi_first, midi_count),
        with_instrument,
        (fx_first, fx_count),
    ) {
        Ok(plan) => plan,
        Err(RackError::Invalid("device runs are not contiguous across the instrument")) => {
            return -3;
        }
        Err(RackError::Invalid("a rack cannot go inside another rack")) => return -4,
        Err(RackError::Invalid("MIDI racks hold built-in MIDI effects only")) => return -5,
        Err(RackError::Invalid("this instrument cannot go in a rack chain")) => return -6,
        Err(RackError::Invalid("only instrument tracks have MIDI effects and an instrument")) => {
            return -7;
        }
        Err(_) => return -2,
    };
    let host = plan.family.host(plan.index);
    let adjust = |identities: &mut crate::tracks::identity::RoutingIdentities, _: &i32| {
        identities.group(
            track,
            host,
            plan.effects.first..plan.effects.end(),
            plan.midi.first..plan.midi.end(),
        )
    };
    let node = match owner {
        LinkOwner::Track(index) => ndms_engine::NodeId::Track(index),
        LinkOwner::Master => ndms_engine::NodeId::Master,
    };
    let id = ndms_engine::EffectId {
        node,
        slot: (plan.family == Family::Effect).then_some(plan.effects.first),
    };
    let continuation = match plan.family {
        Family::Instrument => ndms_engine::InsertContinuation::GroupInstrument {
            effects: plan.effects.count,
            midi_first: plan.midi.first,
            midi_count: plan.midi.count,
        },
        Family::Midi => ndms_engine::InsertContinuation::GroupMidi {
            first: plan.midi.first,
            count: plan.midi.count,
        },
        Family::Effect => ndms_engine::InsertContinuation::GroupAudio {
            count: plan.effects.count,
        },
    };
    engine
        .edit_retaining_insert(id, continuation, |engine| {
            engine.edit_document_with_routing(
                |document| {
                    let mut manifest = document.manifest().clone();
                    let document = grouping::group(document, &mut manifest, owner, plan)
                        .map_err(|_| INVALID)?;
                    Ok((document.with_manifest(manifest).map_err(|_| INVALID)?, host))
                },
                adjust,
            )
        })
        .unwrap_or(-5)
}

fn ungroup(engine: &mut Engine, track: i32, family: Family, index: i32) -> Result<(i32, i32), i32> {
    let owner = owner(engine, track).ok_or(-2)?;
    let at = if family == Family::Instrument {
        0
    } else {
        usize::try_from(index).map_err(|_| -2)?
    };
    let host = family.host(at);
    let rack = read_rack(engine, track, host).map_err(|_| -2)?;
    if rack.kind == RackKind::Drum {
        return Err(-4);
    }
    let [chain] = rack.chains.as_slice() else {
        return Err(-3);
    };
    if family == Family::Instrument
        && chain.instrument.kind < 0
        && chain.instrument.plugin_id.is_empty()
    {
        return Err(-5);
    }
    engine
        .edit_document_with_routing(
            |original| {
                let mut manifest = original.manifest().clone();
                let (document, result) =
                    grouping::ungroup(original, &mut manifest, owner, family, at, &rack)
                        .map_err(|_| INVALID)?;
                let flags =
                    i32::from(result.macros_dropped) | i32::from(result.chain_mix_dropped) << 1;
                Ok((
                    document.with_manifest(manifest).map_err(|_| INVALID)?,
                    (result.restored as i32, flags),
                ))
            },
            |ids, _| ids.ungroup(track, host, at),
        )
        .map_err(|_| -5)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_group_devices(
    handle: *mut NotaEngine,
    track: i32,
    midi_first: i32,
    midi_count: i32,
    with_instrument: i32,
    fx_first: i32,
    fx_count: i32,
) -> i32 {
    access(handle, -2, -2, |engine| {
        group(
            engine,
            track,
            midi_first,
            midi_count,
            with_instrument != 0,
            fx_first,
            fx_count,
        )
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_wrap_device_in_rack(
    handle: *mut NotaEngine,
    track: i32,
    index: i32,
) -> i32 {
    access(handle, -1, -1, |engine| {
        group(engine, track, -1, 0, false, index, 1).max(-1)
    })
}

/// # Safety
/// A non-null flags output points to writable, aligned storage for one integer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_track_ungroup_rack(
    handle: *mut NotaEngine,
    track: i32,
    family: i32,
    index: i32,
    dropped: *mut i32,
) -> i32 {
    if !optional_out(dropped) {
        return -2;
    }
    unsafe { write_out(dropped, 0) };
    access(handle, -2, -2, |engine| {
        let Some(family) = Family::from_code(family) else {
            return -2;
        };
        match ungroup(engine, track, family, index) {
            Ok((count, flags)) => {
                unsafe { write_out(dropped, flags) };
                count
            }
            Err(code) => code,
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_track_unwrap_rack(handle: *mut NotaEngine, track: i32, index: i32) -> i32 {
    access(handle, -1, -1, |engine| {
        ungroup(engine, track, Family::Effect, index).map_or(-1, |(count, _)| count)
    })
}

#[cfg(test)]
#[test]
fn offline_wrap_moves_a_live_builtin_tail_into_the_rack() {
    let engine = crate::nota_engine_create();
    let track = crate::access(engine, -1, -1, |engine| {
        engine
            .add_track_row(json!({
                "type": 1,
                "instrument": {"kind": 0},
                "devices": [{"builtinKind": 2}],
                "midiClips": [{"startBeat":0.0,"lengthBeats":4.0,
                    "notes":[{"pitch":60,"start":0.0,"length":0.25,"velocity":1.0}]}]
            }))
            .unwrap()
    });
    let rate = 44_100.0;
    for parameter in [12, 19] {
        assert_eq!(
            crate::devices::nota_device_set_param(engine, track, 0, parameter, 1.0),
            NotaResult::Ok
        );
    }
    assert_eq!(crate::nota_transport_play(engine), NotaResult::Ok);
    let render = || {
        let mut output = [0.0_f32; 1024];
        assert_eq!(
            unsafe { crate::nota_engine_render_offline_at(engine, output.as_mut_ptr(), 512, rate) },
            NotaResult::Ok
        );
        let energy: f32 = output.iter().map(|sample| sample * sample).sum();
        (energy / output.len() as f32).sqrt()
    };
    (0..30).for_each(|_| {
        render();
    });
    assert_eq!(
        crate::devices::nota_device_set_param(engine, track, 0, 11, 1.0),
        NotaResult::Ok
    );
    for _ in 0..29 {
        render();
    }
    let before = render();
    assert_eq!(nota_track_wrap_device_in_rack(engine, track, 0), 0);
    let after = render();
    assert!(
        before > 1e-4 && after > before * 0.5,
        "tail: {before} → {after}"
    );
    crate::nota_engine_destroy(engine);
}

#[cfg(test)]
#[test]
fn offline_group_preserves_voices_and_delivers_original_note_off() {
    fn session() -> (*mut NotaEngine, i32) {
        let handle = crate::nota_engine_create();
        let track = access(handle, -1, -1, |engine| {
            engine
                .add_track_row(json!({
                    "type": 1,
                    "instrument": {"kind": 0},
                    "midiEffects": [{"kind": 1}, {"kind": 2}],
                    "midiClips": [{"startBeat": 0.0, "lengthBeats": 4.0,
                        "notes": [{"pitch": 60, "start": 0.0, "length": 0.25, "velocity": 1.0}]}]
                }))
                .unwrap()
        });
        assert_ne!(
            access(handle, -1, -1, |engine| {
                engine
                    .add_track_row(json!({
                        "type": 1,
                        "instrument": {"kind": 0},
                        "midiClips": [{"startBeat": 0.0, "lengthBeats": 4.0,
                            "notes": [{"pitch": 46, "start": 0.0, "length": 0.5, "velocity": 0.6}]}]
                    }))
                    .unwrap()
            }),
            track
        );
        assert_eq!(crate::nota_transport_play(handle), NotaResult::Ok);
        (handle, track)
    }

    fn block(handle: *mut NotaEngine) -> [f32; 1024] {
        let mut output = [0.0; 1024];
        assert_eq!(
            unsafe {
                crate::nota_engine_render_offline_at(handle, output.as_mut_ptr(), 512, 44_100.0)
            },
            NotaResult::Ok
        );
        output
    }

    for (instrument, first, count) in [(0, 0, 2), (0, 1, 1), (1, 0, 2), (1, 1, 1)] {
        let (edited, track) = session();
        let (reference, _) = session();
        assert_eq!(block(edited), block(reference));
        let host = nota_track_group_devices(edited, track, first, count, instrument, -1, 0);
        assert_eq!(host, if instrument == 1 { -1 } else { -1000 - first });
        let mut peak = 0.0_f32;
        let mut release = 0.0_f32;
        for _ in 0..100 {
            let a = block(edited);
            let b = block(reference);
            assert!(
                a.iter()
                    .zip(b)
                    .all(|(actual, expected)| (actual - expected).abs() <= 1e-6),
                "instrument {instrument}, run {first}+{count}, peak {peak}"
            );
            release = a.into_iter().map(f32::abs).fold(0.0, f32::max);
            peak = peak.max(release);
        }
        assert!(peak > 0.01 && release < 1e-6, "peak {peak}, end {release}");
        crate::nota_engine_destroy(edited);
        crate::nota_engine_destroy(reference);
    }
}
