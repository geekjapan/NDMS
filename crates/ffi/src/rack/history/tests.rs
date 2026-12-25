// SPDX-License-Identifier: AGPL-3.0-only

use crate::history::{nota_engine_redo, nota_engine_undo};
use crate::rack::{
    nota_engine_add_drum_rack_track, nota_rack_add_chain, nota_rack_add_macro_mapping,
    nota_rack_chain_instrument_param_get, nota_rack_chain_instrument_param_set,
    nota_rack_macro_set, nota_rack_set_mapping_range,
};
use crate::rack_dev::{nota_rackdev_chain_name, nota_rackdev_set_chain_name};
use crate::{NotaEngine, NotaResult, nota_engine_create, nota_engine_destroy};

struct TestEngine(*mut NotaEngine);

impl Drop for TestEngine {
    fn drop(&mut self) {
        nota_engine_destroy(self.0);
    }
}

#[test]
fn rack_macro_history_keeps_live_edits_and_restores_authored_drive() {
    let engine = TestEngine(nota_engine_create());
    let e = engine.0;
    assert!(!e.is_null());
    let track = nota_engine_add_drum_rack_track(e);
    assert!(track > 0);
    let chain = nota_rack_add_chain(e, track, 1);
    assert_eq!(chain, 0);

    let first = 3;
    let second = 1;
    let read = |parameter| nota_rack_chain_instrument_param_get(e, track, chain, parameter);
    let expect = |parameter, expected: f32| {
        let value = read(parameter);
        assert!((value - expected).abs() < 1e-6, "{value} != {expected}");
    };

    nota_rack_macro_set(e, track, 0, 0.5);
    nota_rack_macro_set(e, track, 1, 0.5);
    let mapping = nota_rack_add_macro_mapping(e, track, 0, chain, -1, first, 0., 0.4);
    assert_eq!(mapping, 0);
    assert_eq!(
        nota_rack_add_macro_mapping(e, track, 1, chain, -1, second, 0., 0.4),
        1
    );
    expect(first, 0.2);

    nota_rack_chain_instrument_param_set(e, track, chain, second, 0.63);
    assert_eq!(nota_rack_set_mapping_range(e, track, mapping, 0., 0.9), 1);
    expect(first, 0.45);
    expect(second, 0.63);
    assert_eq!(nota_engine_undo(e), NotaResult::Ok);
    expect(first, 0.2);
    expect(second, 0.63);
    assert_eq!(nota_engine_redo(e), NotaResult::Ok);
    expect(first, 0.45);

    unsafe { nota_rackdev_set_chain_name(e, track, -1, chain, c"Renamed pad".as_ptr()) };
    nota_rack_chain_instrument_param_set(e, track, chain, first, 0.77);
    assert_eq!(nota_engine_undo(e), NotaResult::Ok);
    let name = unsafe { std::ffi::CStr::from_ptr(nota_rackdev_chain_name(e, track, -1, chain)) };
    assert_ne!(name, c"Renamed pad");
    expect(first, 0.77);
    assert_eq!(nota_engine_redo(e), NotaResult::Ok);
    expect(first, 0.77);
}
