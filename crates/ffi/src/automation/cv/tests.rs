// SPDX-License-Identifier: AGPL-3.0-only

use super::{edits::*, *};
use crate::{
    automation::modulation::nota_track_add_modulator,
    live_midi::nota_track_note_on,
    midi_rack::nota_rack_chain_midi_add,
    nota_engine_create, nota_engine_destroy, nota_engine_render_device_block,
    rack::{nota_engine_add_instrument_rack_track, nota_rack_add_chain},
    track_instrument::nota_engine_add_volt_synth_track,
};

#[test]
fn nested_midi_cv_target_keeps_the_song_audible() {
    for linked in [false, true] {
        let engine = nota_engine_create();
        let other = nota_engine_add_volt_synth_track(engine);
        let track = nota_engine_add_instrument_rack_track(engine);
        assert_eq!(nota_rack_add_chain(engine, track, 0), 0);
        assert_eq!(nota_rack_chain_midi_add(engine, track, 0, 1), 0);
        let lfo = nota_track_add_modulator(engine, track, 0);
        if linked {
            assert_eq!(
                nota_track_add_nested_cv_link(
                    engine, track, 0, lfo, -1, -1, -1, -1, 2, track, -1, 0, -1000, 0,
                ),
                0
            );
        }
        let notes = [other, track].map(|id| nota_track_note_on(engine, id, 60, 0.9));
        let mut failed = 0;
        let mut peak = 0.0_f32;
        for _ in 0..40 {
            let mut pcm = [0.0; 1024];
            let result = unsafe { nota_engine_render_device_block(engine, pcm.as_mut_ptr(), 512) };
            failed += usize::from(result != NotaResult::Ok);
            peak = pcm.iter().fold(peak, |max, sample| max.max(sample.abs()));
        }
        nota_engine_destroy(engine);
        assert_eq!(failed, 0, "linked={linked}, peak={peak}");
        assert_eq!(notes, [NotaResult::Ok; 2]);
        assert!(peak > 0.0);
    }
}
