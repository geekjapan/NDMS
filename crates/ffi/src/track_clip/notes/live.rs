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

#[test]
fn linked_live_edits_save_and_undo_as_one_gesture_without_interrupting_the_chord() {
    use crate::history::*;
    let engine = nota_engine_create();
    let track = nota_engine_add_instrument_track(engine);
    let clip = nota_track_add_midi_clip(engine, track, 0.0, 64.0);
    let other = nota_track_add_midi_clip(engine, track, 64.0, 64.0);
    assert_eq!(
        crate::change(engine, |e| e.edit_manifest(|m| {
            for clip in m["tracks"][0]["midiClips"].as_array_mut().unwrap() {
                clip["clipSourceId"] = json!(7);
            }
            Ok(())
        })),
        NotaResult::Ok
    );
    let mut notes = [
        note(60, 0.0, 32.0),
        note(67, 0.0, 32.0),
        note(72, 40.0, 1.0),
    ];
    assert_eq!(
        unsafe { nota_clip_set_notes(engine, track, clip, notes.as_ptr(), 3) },
        NotaResult::Ok
    );
    nota_engine_clear_undo_history(engine);
    let mut reference = None;
    access(engine, (), (), |e| {
        reference = ndms_engine::Renderer::prepare(e.document(), e.sample_rate()).ok();
    });
    let mut reference = reference.unwrap();
    let mut compare = || {
        let mut frames = [[0.0; 2]; 512];
        reference.process(&mut frames);
        assert!(render(engine, 1) == frames.as_flattened());
    };
    assert_eq!(nota_transport_play(engine), NotaResult::Ok);
    for _ in 0..12 {
        compare();
    }
    notes[2].pitch = 73;
    assert_eq!(
        unsafe { nota_clip_set_notes(engine, track, clip, notes.as_ptr(), 3) },
        NotaResult::Ok
    );
    compare();
    notes[2].pitch = 74;
    assert_eq!(
        unsafe { nota_clip_set_notes_live(engine, track, clip, notes.as_ptr(), 3) },
        NotaResult::Ok
    );
    compare();
    let check = |pitch| {
        for index in [clip, other] {
            let mut actual = notes;
            assert_eq!(
                unsafe { nota_clip_get_notes(engine, track, index, actual.as_mut_ptr(), 3) },
                3
            );
            assert_eq!(actual[2].pitch, pitch);
        }
    };
    check(74);
    assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
    compare();
    check(72);
    assert_eq!(nota_engine_can_undo(engine), 0);
    assert_eq!(nota_engine_redo(engine), NotaResult::Ok);
    compare();
    check(74);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live.nota");
    assert!(access(engine, false, false, |e| ndms_storage::save_as(
        e.document(),
        &path
    )
    .is_ok()));
    let reopened = ndms_project::ProjectDocument::open(&path).unwrap();
    for index in 0..2 {
        assert_eq!(
            reopened.manifest()["tracks"][0]["midiClips"][index]["notes"][2]["pitch"],
            74
        );
    }

    let before = render(engine, 1);
    assert_eq!(
        unsafe { nota_clip_set_notes_live(engine, track, clip, ptr::null(), 0) },
        NotaResult::Ok
    );
    // The deleted chord ends with its own release, like any note-off
    // (Nota ea4778c2 core/EngineLifecycle.cpp 325-435).
    let held = peak(&before);
    let release: Vec<_> = (0..200).map(|_| peak(&render(engine, 1))).collect();
    assert!(
        release[0] <= held && release[0] > 1e-3,
        "{} {held}",
        release[0]
    );
    assert!(release[199] < 1e-6, "{}", release[199]);
    nota_engine_destroy(engine);
}

#[test]
fn recording_a_quick_tap_keeps_one_block_and_undoes_once() {
    use crate::{
        history::*, recording::nota_engine_set_recording, track_clip::nota_track_set_armed,
    };
    let engine = nota_engine_create();
    let track = nota_engine_add_instrument_track(engine);
    assert_eq!(nota_track_set_armed(engine, track, 1), NotaResult::Ok);
    nota_engine_clear_undo_history(engine);
    assert_eq!(nota_engine_set_recording(engine, 1), NotaResult::Ok);
    assert_eq!(nota_track_note_on(engine, track, 60, 0.9), NotaResult::Ok);
    assert_eq!(nota_track_note_off(engine, track, 60), NotaResult::Ok);
    assert!(peak(&render(engine, 1)) > 0.001);
    let end = access(engine, 0.0, 0.0, |e| e.position());
    render(engine, 5);
    assert_eq!(crate::nota_transport_stop(engine), NotaResult::Ok);
    let mut tap = note(0, 0.0, 0.0);
    assert_eq!(
        unsafe { nota_clip_get_notes(engine, track, 0, &mut tap, 1) },
        1
    );
    assert_eq!(tap.pitch, 60);
    assert_eq!(tap.start_beat, 0.0);
    assert!((tap.length_beats - end).abs() < 1e-9);
    assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
    assert_eq!(nota_clip_note_count(engine, track, 0), 0);
    assert_eq!(nota_engine_can_undo(engine), 0);
    assert_eq!(nota_engine_redo(engine), NotaResult::Ok);
    assert_eq!(nota_clip_note_count(engine, track, 0), 1);
    nota_engine_destroy(engine);
}

#[test]
fn consecutive_taps_share_neither_attack_nor_release_blocks() {
    let play = |burst: bool| {
        let engine = nota_engine_create();
        let track = nota_engine_add_instrument_track(engine);
        let mut audio = render(engine, 4);
        for velocity in [0.4, 0.9] {
            assert_eq!(
                nota_track_note_on(engine, track, 60, velocity),
                NotaResult::Ok
            );
            if !burst {
                audio.extend(render(engine, 1));
            }
            assert_eq!(nota_track_note_off(engine, track, 60), NotaResult::Ok);
            if !burst {
                audio.extend(render(engine, 1));
            }
        }
        audio.extend(render(engine, if burst { 40 } else { 36 }));
        nota_engine_destroy(engine);
        audio
    };
    let reference = play(false);
    let burst = play(true);
    assert!(peak(&reference[6 * 1024..7 * 1024]) > 0.001);
    assert_eq!(burst.iter().zip(reference).position(|(a, b)| *a != b), None);
}

#[test]
fn repeated_taps_record_the_two_attack_blocks() {
    use crate::{recording::nota_engine_set_recording, track_clip::nota_track_set_armed};
    let engine = nota_engine_create();
    let track = nota_engine_add_instrument_track(engine);
    assert_eq!(nota_track_set_armed(engine, track, 1), NotaResult::Ok);
    assert_eq!(nota_engine_set_recording(engine, 1), NotaResult::Ok);
    for velocity in [0.4, 0.9] {
        assert_eq!(
            nota_track_note_on(engine, track, 60, velocity),
            NotaResult::Ok
        );
        assert_eq!(nota_track_note_off(engine, track, 60), NotaResult::Ok);
    }
    render(engine, 1);
    let block = access(engine, 0.0, 0.0, |e| e.position());
    render(engine, 5);
    assert_eq!(crate::nota_transport_stop(engine), NotaResult::Ok);
    let mut taps = [note(0, 0.0, 0.0); 2];
    assert_eq!(
        unsafe { nota_clip_get_notes(engine, track, 0, taps.as_mut_ptr(), 2) },
        2
    );
    assert_eq!(taps[0].start_beat, 0.0);
    assert!((taps[1].start_beat - 2.0 * block).abs() < 1e-9);
    assert!(taps.iter().all(|t| (t.length_beats - block).abs() < 1e-9));
    nota_engine_destroy(engine);
}

#[test]
fn inserting_an_earlier_note_and_undoing_it_keeps_the_attack_and_release() {
    use crate::history::*;

    for (name, add) in INSTRUMENTS {
        let engine = nota_engine_create();
        let track = add(engine);
        let clip = nota_track_add_midi_clip(engine, track, 0.0, 4.0);
        let notes = [note(72, 0.0, 0.02), note(60, 0.05, 0.25)];
        let replace = |notes: &[NotaNoteData]| {
            assert_eq!(
                unsafe {
                    nota_clip_set_notes(engine, track, clip, notes.as_ptr(), notes.len() as i32)
                },
                NotaResult::Ok
            );
        };
        replace(&notes[1..]);
        let mut reference = None;
        access(engine, (), (), |e| {
            reference = ndms_engine::Renderer::prepare(e.document(), e.sample_rate()).ok();
        });
        let mut reference = reference.unwrap();
        assert_eq!(nota_transport_play(engine), NotaResult::Ok);
        for block in 0..70 {
            match block {
                6 => replace(&notes),
                8 => assert_eq!(nota_engine_undo(engine), NotaResult::Ok),
                10 => assert_eq!(nota_engine_redo(engine), NotaResult::Ok),
                _ => {}
            }
            let mut expected = [[0.0; 2]; 512];
            reference.process(&mut expected);
            if block == 6 {
                assert!(peak(expected.as_flattened()) > 0.001);
            }
            assert!(
                render(engine, 1) == expected.as_flattened(),
                "{name} block {block}"
            );
        }
        assert_eq!(nota_clip_note_count(engine, track, clip), 2);
        nota_engine_destroy(engine);
    }
}

#[test]
fn two_input_channels_record_one_note_until_the_last_owner_releases() {
    use crate::{history::*, recording::*, track_clip::nota_track_set_armed};
    let engine = nota_engine_create();
    let track = nota_engine_add_instrument_track(engine);
    assert_eq!(nota_track_set_armed(engine, track, 1), NotaResult::Ok);
    nota_engine_clear_undo_history(engine);
    assert_eq!(nota_engine_set_recording(engine, 1), NotaResult::Ok);
    let key = |channel, velocity| {
        nota_engine_push_midi_for_test(engine, 0, 0x90, channel, 60, velocity);
    };
    key(0, 96);
    assert!(peak(&render(engine, 1)) > 0.001);
    key(15, 48);
    render(engine, 1);
    key(0, 0);
    render(engine, 1);
    assert_eq!(
        access(engine, None, None, |e| e.rendered_keys(track)),
        Some(1 << 60)
    );
    let end = access(engine, 0.0, 0.0, |e| e.position());
    key(15, 0);
    render(engine, 1);
    assert_eq!(
        access(engine, None, None, |e| e.rendered_keys(track)),
        Some(0)
    );
    assert_eq!(crate::nota_transport_stop(engine), NotaResult::Ok);
    assert_eq!(nota_clip_note_count(engine, track, 0), 1);
    let mut recorded = note(0, 0.0, 0.0);
    assert_eq!(
        unsafe { nota_clip_get_notes(engine, track, 0, &mut recorded, 1) },
        1
    );
    assert_eq!(recorded.pitch, 60);
    assert_eq!(recorded.velocity, 96.0 / 127.0);
    assert!((recorded.length_beats - end).abs() < 1e-9);
    assert_eq!(nota_engine_undo(engine), NotaResult::Ok);
    assert_eq!(nota_clip_note_count(engine, track, 0), 0);
    assert_eq!(nota_engine_redo(engine), NotaResult::Ok);
    assert_eq!(nota_clip_note_count(engine, track, 0), 1);
    nota_engine_destroy(engine);
}

#[test]
fn repeated_note_ons_in_one_burst_record_each_retrigger() {
    use crate::{recording::*, track_clip::nota_track_set_armed};
    let engine = nota_engine_create();
    let track = nota_engine_add_instrument_track(engine);
    assert_eq!(nota_track_set_armed(engine, track, 1), NotaResult::Ok);
    assert_eq!(nota_engine_set_recording(engine, 1), NotaResult::Ok);
    for velocity in [48, 72, 96, 0] {
        nota_engine_push_midi_for_test(engine, 0, 0x90, 3, 60, velocity);
    }
    render(engine, 1);
    let block = access(engine, 0.0, 0.0, |e| e.position());
    render(engine, 5);
    assert_eq!(crate::nota_transport_stop(engine), NotaResult::Ok);
    let mut notes = [note(0, 0.0, 0.0); 3];
    assert_eq!(
        unsafe { nota_clip_get_notes(engine, track, 0, notes.as_mut_ptr(), 3) },
        3
    );
    for (index, note) in notes.iter().enumerate() {
        assert_eq!(note.velocity, (48 + 24 * index) as f32 / 127.0);
        assert!((note.start_beat - index as f64 * block).abs() < 1e-9);
        assert!((note.length_beats - block).abs() < 1e-9);
    }
    nota_engine_destroy(engine);
}

#[test]
fn a_held_note_after_a_burst_starts_when_its_attack_reaches_the_renderer() {
    use crate::{recording::*, track_clip::nota_track_set_armed};
    for (burst, onset) in [(&[48, 96][..], 1), (&[48, 0, 96], 2), (&[48, 72, 96], 2)] {
        let engine = nota_engine_create();
        let track = nota_engine_add_instrument_track(engine);
        assert_eq!(nota_track_set_armed(engine, track, 1), NotaResult::Ok);
        assert_eq!(nota_engine_set_recording(engine, 1), NotaResult::Ok);
        for &velocity in burst {
            nota_engine_push_midi_for_test(engine, 0, 0x90, 3, 60, velocity);
        }
        render(engine, 1);
        let block = access(engine, 0.0, 0.0, |e| e.position());
        render(engine, 3);
        nota_engine_push_midi_for_test(engine, 0, 0x90, 3, 60, 0);
        render(engine, 1);
        assert_eq!(crate::nota_transport_stop(engine), NotaResult::Ok);
        let mut notes = [note(0, 0.0, 0.0); 3];
        let count = unsafe { nota_clip_get_notes(engine, track, 0, notes.as_mut_ptr(), 3) };
        assert_eq!(count, burst.iter().filter(|&&v| v > 0).count() as i32);
        let held = &notes[count as usize - 1];
        assert_eq!(held.velocity, 96.0 / 127.0);
        assert!(
            (held.start_beat - f64::from(onset) * block).abs() < 1e-9,
            "burst {burst:?} started at block {}",
            held.start_beat / block
        );
        assert!((held.length_beats - f64::from(4 - onset) * block).abs() < 1e-9);
        nota_engine_destroy(engine);
    }
}
