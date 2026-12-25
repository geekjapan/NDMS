// SPDX-License-Identifier: AGPL-3.0-only

use super::{nota_rack_chain_midi_add, nota_rack_chain_midi_remove};
use crate::rack::observation::nota_rack_chain_instrument_held_notes;
use crate::{
    NotaEngine, NotaResult,
    live_midi::{nota_track_note_off, nota_track_note_on},
    nota_engine_create, nota_engine_destroy, nota_engine_render_offline,
    rack::{nota_engine_add_instrument_rack_track, nota_rack_add_chain, nota_rack_set_macro_name},
};

struct Handle(*mut NotaEngine);
impl Drop for Handle {
    fn drop(&mut self) {
        nota_engine_destroy(self.0);
    }
}

#[test]
fn immediate_release_and_last_midi_removal_do_not_retrigger_rack_notes() {
    let handle = Handle(nota_engine_create());
    let engine = handle.0;
    let track = nota_engine_add_instrument_rack_track(engine);
    let processed = nota_rack_add_chain(engine, track, 14);
    let plain = nota_rack_add_chain(engine, track, 14);
    let fx = nota_rack_chain_midi_add(engine, track, processed, 1);
    assert_eq!((processed, plain, fx), (0, 1, 0));
    let render = || {
        for _ in 0..4 {
            let mut output = [0.0; 1024];
            assert_eq!(
                unsafe { nota_engine_render_offline(engine, output.as_mut_ptr(), 512) },
                NotaResult::Ok
            );
        }
    };
    let hold = |chain| {
        let mut pitches = [0; 16];
        unsafe {
            nota_rack_chain_instrument_held_notes(engine, track, chain, pitches.as_mut_ptr(), 16)
        }
    };
    let note_on = |pitch| {
        assert_eq!(
            nota_track_note_on(engine, track, pitch, 0.8),
            NotaResult::Ok
        )
    };
    let note_off = |pitch| assert_eq!(nota_track_note_off(engine, track, pitch), NotaResult::Ok);

    note_on(61);
    note_off(61);
    render();
    assert_eq!((hold(processed), hold(plain)), (0, 0));

    note_on(62);
    render();
    assert_eq!(hold(plain), 1);
    unsafe { nota_rack_set_macro_name(engine, track, 0, c"Renamed".as_ptr()) };
    note_off(62);
    render();
    assert_eq!((hold(processed), hold(plain)), (0, 0));

    note_on(63);
    render();
    assert!(hold(processed) > 0);
    assert_eq!(nota_rack_chain_midi_remove(engine, track, processed, fx), 1);
    render();
    assert_eq!((hold(processed), hold(plain)), (0, 1));
    note_off(63);
    render();
    assert_eq!((hold(processed), hold(plain)), (0, 0));
}
