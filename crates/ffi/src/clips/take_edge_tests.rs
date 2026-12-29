// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Expected numbers were printed by the engine built from Nota ea4778c2 for the same C ABI calls.

use super::arrangement::nota_clip_resize_audio;
use super::takes::{
    nota_clip_joined_edges, nota_track_restore_take, nota_track_take_comp, nota_track_take_delete,
};
use super::tempo_table_tests::{RISING, Rig};
use crate::NotaResult;
use crate::history::nota_engine_undo;

fn joins(rig: &Rig) -> [i32; 4] {
    std::array::from_fn(|clip| nota_clip_joined_edges(rig.engine, rig.track, clip as i32))
}

/// One take with the middle of another comped into it.
fn comped() -> Rig {
    let rig = Rig::with_audio(RISING, (0..96_000).map(|i| (i as f32 * 0.01).sin() * 0.25));
    let path = rig.wav();
    let ids = [1, 2].map(|number| {
        let path = path.as_ptr();
        unsafe { nota_track_restore_take(rig.engine, rig.track, path, number, 1, 0.25, 0., 90_000) }
    });
    for (id, from, to) in [(ids[0], 0.25, 3.), (ids[1], 1.1, 1.9)] {
        let comped = nota_track_take_comp(rig.engine, rig.track, id, from, to);
        assert_eq!(comped, NotaResult::Ok);
    }
    rig
}

fn resize(rig: &Rig, clip: i32, start: f64, length: f64) {
    let resized = nota_clip_resize_audio(rig.engine, rig.track, clip, start, length);
    assert_eq!(resized, NotaResult::Ok);
}

#[test]
fn a_join_is_reported_while_the_sections_of_a_take_meet() {
    let rig = comped();
    assert_eq!(joins(&rig), [2, 1, 3, 0]);
    resize(&rig, 1, 1.3, 0.6);
    assert_eq!(joins(&rig), [2, 0, 1, 0]);
    assert_eq!(nota_engine_undo(rig.engine), NotaResult::Ok);
    assert_eq!(joins(&rig), [2, 1, 3, 0]);
}

#[test]
fn a_join_that_outlived_its_takes_ends_when_an_edge_moves_away() {
    let rig = comped();
    let ids: Vec<_> = rig.track()["takes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|take| take["id"].as_i64().unwrap() as i32)
        .collect();
    for id in ids {
        let deleted = nota_track_take_delete(rig.engine, rig.track, id);
        assert_eq!(deleted, NotaResult::Ok);
    }
    assert_eq!(joins(&rig), [2, 1, 3, 0]);
    let start = rig.clips()[1][0];
    resize(&rig, 1, start + 0.1, 1.);
    assert_eq!(joins(&rig), [2, 0, 1, 0]);
    // Nota settles the joins after every edit, so the edges stay faded when they meet again.
    resize(&rig, 1, start, 1.1);
    assert_eq!(joins(&rig), [2, 0, 1, 0]);
    for _ in 0..2 {
        assert_eq!(nota_engine_undo(rig.engine), NotaResult::Ok);
    }
    assert_eq!(joins(&rig), [2, 1, 3, 0]);
}
