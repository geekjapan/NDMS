// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{
    live_midi::*, nota_engine_create, nota_engine_destroy, nota_engine_render_device_block,
    nota_transport_play, track_instrument::*,
};

fn note(pitch: i32, start_beat: f64, length_beats: f64) -> NotaNoteData {
    NotaNoteData {
        pitch,
        start_beat,
        length_beats,
        velocity: 0.8,
        expr_id: 0,
        articulation_id: 0,
        muted: 0,
    }
}

fn render(engine: *mut NotaEngine, count: usize) -> Vec<f32> {
    let mut out = vec![0.0; 1024 * count];
    for block in out.chunks_exact_mut(1024) {
        assert_eq!(
            unsafe { nota_engine_render_device_block(engine, block.as_mut_ptr(), 512) },
            NotaResult::Ok
        );
    }
    out
}

type Instrument = extern "C" fn(*mut NotaEngine) -> i32;
const INSTRUMENTS: [(&str, Instrument); 3] = [
    ("subtractive", nota_engine_add_instrument_track),
    ("volt", nota_engine_add_volt_synth_track),
    ("keys", nota_engine_add_keys_track),
];

fn tap(add: Instrument, between_blocks: bool) -> Vec<f32> {
    let engine = nota_engine_create();
    let track = add(engine);
    render(engine, 4);
    assert_eq!(nota_track_note_on(engine, track, 60, 0.9), NotaResult::Ok);
    let mut audio = if between_blocks {
        Vec::new()
    } else {
        render(engine, 1)
    };
    assert_eq!(nota_track_note_off(engine, track, 60), NotaResult::Ok);
    audio.extend(render(engine, 40 - audio.len() / 1024));
    nota_engine_destroy(engine);
    audio
}

fn peak(audio: &[f32]) -> f32 {
    audio.iter().fold(0.0, |max, x| max.max(x.abs()))
}

#[test]
fn quick_tap_between_blocks_sounds_for_one_block_then_releases() {
    let mut mismatches = Vec::new();
    for (name, add) in INSTRUMENTS {
        let expected = tap(add, false);
        let quick = tap(add, true);
        assert!(peak(&expected) > 0.001);
        if quick != expected {
            mismatches.push((name, peak(&quick), peak(&expected)));
        }
    }
    assert!(
        mismatches.is_empty(),
        "(instrument, tap peak, reference peak) {mismatches:?}"
    );
}

fn held(add: Instrument, edit: bool) -> Vec<f32> {
    let engine = nota_engine_create();
    let track = add(engine);
    let clip = nota_track_add_midi_clip(engine, track, 0.0, 64.0);
    let mut notes = [note(60, 0.0, 32.0), note(72, 40.0, 1.0)];
    assert_eq!(
        unsafe { nota_clip_set_notes(engine, track, clip, notes.as_ptr(), 2) },
        NotaResult::Ok
    );
    assert_eq!(nota_transport_play(engine), NotaResult::Ok);
    let mut audio = render(engine, 90);
    if edit {
        notes[1].pitch = 74;
        assert_eq!(
            unsafe { nota_clip_set_notes_live(engine, track, clip, notes.as_ptr(), 2) },
            NotaResult::Ok
        );
    }
    audio.extend(render(engine, 90));
    nota_engine_destroy(engine);
    audio
}

#[test]
fn held_note_continues_across_unrelated_live_edit() {
    let mut mismatches = Vec::new();
    for (name, add) in INSTRUMENTS {
        let plain = held(add, false);
        let edited = held(add, true);
        let at = 90 * 1024;
        assert!(plain[..at] == edited[..at]);
        assert!(peak(&plain[at..]) > 0.001);
        if plain != edited {
            let error = plain[at..]
                .iter()
                .zip(&edited[at..])
                .map(|(a, b)| (a - b).powi(2))
                .sum::<f32>();
            mismatches.push((name, (error / at as f32).sqrt()));
        }
    }
    assert!(
        mismatches.is_empty(),
        "(instrument, RMS error) {mismatches:?}"
    );
}
