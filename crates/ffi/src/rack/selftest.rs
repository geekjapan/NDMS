// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Rack diagnostics follow EngineRack.cpp at Nota ea4778c2.

use ndms_effects::{PrepareSpec, ProcessContext, Processor};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_racks::{AudioRack, Chain, Child, InstrumentRack};

use super::*;

fn context(start: usize, rate: u32) -> ProcessContext<'static> {
    ProcessContext {
        start_frame: start as u64,
        beat: start as f64 * 2.0 / f64::from(rate),
        bpm: 120.0,
        playing: true,
        beats_per_bar: 4.0,
        sidechain: None,
    }
}

fn audio_rack(state: &RackState, rate: u32, max_block: usize) -> Option<AudioRack> {
    AudioRack::prepare(
        state,
        PrepareSpec {
            sample_rate: rate,
            max_block,
        },
    )
    .ok()
}

fn gain_probe(rack: &mut AudioRack, level: f32, expected: f32) -> bool {
    let mut samples = [[level; 2]; 256];
    rack.process(&mut samples, context(0, 44_100));
    samples
        .iter()
        .flatten()
        .all(|&value| (value - expected).abs() <= 1e-3)
}

fn compressor_rack(chains: usize, pdc: bool) -> Option<RackState> {
    let mut state = RackState::empty(RackKind::Audio);
    state.pdc = pdc;
    state.chains = vec![Chain::default(); chains];
    let mut compressor = child_audio(1).ok()?;
    set_effect_param(&mut compressor, 1, 1.0).ok()?;
    set_effect_param(&mut compressor, 7, 2.0).ok()?;
    state.chains.last_mut()?.effects.push(compressor);
    if chains == 1 {
        state.dry_wet = 0.5;
    }
    Some(state)
}

fn impulse_alignment(chains: usize, block: usize, pdc: bool) -> Option<bool> {
    let state = compressor_rack(chains, pdc)?;
    let mut rack = audio_rack(&state, 48_000, 257)?;
    let latency = if pdc { 96 } else { 0 };
    if rack.latency_frames() != latency {
        return Some(false);
    }
    let mut buffer = vec![[0.0; 2]; block];
    let (mut direct, mut delayed) = (0.0, 0.0);
    for start in (0..514).step_by(block) {
        buffer.fill([0.0; 2]);
        let within = |frame: usize| (start..start + block).contains(&frame);
        if within(32) {
            buffer[32 - start] = [0.25; 2];
        }
        rack.process(&mut buffer, context(start, 48_000));
        if within(32) {
            direct = buffer[32 - start][0];
        }
        if within(128) {
            delayed = buffer[128 - start][0];
        }
    }
    let (expected_direct, expected_delayed) = if pdc {
        (0.0, 0.25 * chains as f32)
    } else {
        (0.25, 0.25)
    };
    Some((direct - expected_direct).abs() <= 1e-5 && (delayed - expected_delayed).abs() <= 1e-3)
}

fn device_check() -> Option<bool> {
    let mut state = RackState::empty(RackKind::Audio);
    if !gain_probe(&mut audio_rack(&state, 44_100, 256)?, 0.5, 0.5) {
        return Some(false);
    }
    state.chains = vec![
        Chain {
            effects: vec![child_audio(4).ok()?],
            ..Chain::default()
        };
        2
    ];
    if !gain_probe(&mut audio_rack(&state, 44_100, 256)?, 0.25, 0.5) {
        return Some(false);
    }
    state.chains[1].mute = true;
    if !gain_probe(&mut audio_rack(&state, 44_100, 256)?, 0.25, 0.25) {
        return Some(false);
    }
    let restored = RackState::decode(RackKind::Audio, &state.encode().ok()?).ok()?;
    if restored.chains.len() != 2
        || restored.chains[0].effects.len() != 1
        || !restored.chains[1].mute
    {
        return Some(false);
    }
    for chains in [1, 2, 5] {
        for block in [32, 257] {
            if !impulse_alignment(chains, block, true)? {
                return Some(false);
            }
        }
    }
    if !impulse_alignment(2, 257, false)? {
        return Some(false);
    }

    let mut state = compressor_rack(2, true)?;
    let mut active = audio_rack(&state, 48_000, 32)?;
    let mut buffer = [[0.0; 2]; 32];
    buffer[16] = [0.25; 2];
    active.process(&mut buffer, context(0, 48_000));
    state.chains[0].gain = 0.75;
    let _replacement = audio_rack(&state, 48_000, 32)?;
    for start in [32, 64, 96] {
        buffer.fill([0.0; 2]);
        active.process(&mut buffer, context(start, 48_000));
    }
    Some((buffer[16][0] - 0.5).abs() <= 1e-3)
}

fn note_peak(rack: &mut InstrumentRack, pitch: u8, blocks: usize) -> f32 {
    rack.reset();
    let note = MidiEvent {
        track: 0,
        role: 0,
        channel: 0,
        frame_offset: 0,
        kind: MidiEventKind::NoteOn {
            note_id: 1,
            pitch,
            velocity: 1.0,
        },
    };
    let mut buffer = [[0.0; 2]; 512];
    let mut peak = 0.0_f32;
    for block in 0..blocks {
        let events = if block == 0 {
            std::slice::from_ref(&note)
        } else {
            &[]
        };
        rack.process(&mut buffer, events, context(block * 512, 44_100));
        peak = buffer
            .iter()
            .flatten()
            .fold(peak, |peak, value| peak.max(value.abs()));
    }
    peak
}

fn drum_check() -> Option<bool> {
    let doc = ProjectDocument::new();
    let tempo = ndms_transport::TempoMap::from_manifest(doc.manifest()).ok()?;
    let mut state = RackState::empty(RackKind::Drum);
    state.chains = [36, 38]
        .into_iter()
        .map(|trigger| Chain {
            trigger,
            instrument: Child {
                kind: 0,
                ..Child::default()
            },
            ..Chain::default()
        })
        .collect();
    let mut playing = InstrumentRack::prepare(&doc, &state, 44_100, 512, &tempo).ok()?;
    if note_peak(&mut playing, 36, 8) <= 0.001
        || note_peak(&mut playing, 38, 8) <= 0.001
        || note_peak(&mut playing, 60, 4) > 1e-6
    {
        return Some(false);
    }

    let mut restored = RackState::decode(RackKind::Drum, &state.encode().ok()?).ok()?;
    if restored.chains.len() != 2
        || restored.chains[0].trigger != 36
        || restored.chains[1].trigger != 38
    {
        return Some(false);
    }
    for trigger in 40..80 {
        restored.chains[0].trigger = trigger;
        let _next = InstrumentRack::prepare(&doc, &restored, 44_100, 512, &tempo).ok()?;
    }
    Some(note_peak(&mut playing, 36, 8) > 0.001 && note_peak(&mut playing, 79, 4) <= 1e-6)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_rack_device_selftest(e: *mut NotaEngine) -> i32 {
    access(e, 0, 0, |_| i32::from(device_check() == Some(true)))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_drum_rack_selftest(e: *mut NotaEngine) -> i32 {
    access(e, 0, 0, |_| i32::from(drum_check() == Some(true)))
}
