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
        println!("linked={linked} notes={notes:?} failed={failed}/40 peak={peak}");
        assert_eq!(failed, 0, "linked={linked}, peak={peak}");
        assert_eq!(notes, [NotaResult::Ok; 2]);
        assert!(peak > 0.0);
    }
}

#[test]
fn audio_removal_follows_parameter_sources_and_destinations_across_tracks() {
    use crate::devices::{nota_track_add_builtin_device, nota_track_remove_device};

    let e = nota_engine_create();
    let track = crate::nota_engine_add_audio_track(e);
    let master = MASTER_TRACK_ID;
    assert_eq!(nota_track_add_builtin_device(e, track, 1), 0);
    assert_eq!(nota_track_add_builtin_device(e, track, 0), 1);
    assert_eq!(nota_track_add_builtin_device(e, master, 4), 0);
    let lfo = nota_track_add_modulator(e, track, 0);
    let other = nota_track_add_modulator(e, master, 0);
    assert_eq!(nota_track_add_cv_link(e, track, lfo, 1, 2), 0);
    assert_eq!(
        nota_track_add_cv_link_from_param(e, track, 1, 2, master, 0, 0),
        1
    );
    assert_eq!(nota_track_add_cv_link_to(e, master, other, track, 1, 2), 0);
    assert_eq!(nota_track_add_cv_link(e, master, other, 0, 1), 1);
    let id = nota_routing_cv_id(e, master, 0);
    assert_ne!(id, 0);
    assert_eq!(nota_track_remove_device(e, track, 0), NotaResult::Ok);
    assert_eq!(nota_track_cv_link_device(e, track, 0), 0);
    assert_eq!(nota_track_cv_link_source_device(e, track, 1), 0);
    assert_eq!(nota_track_cv_link_device(e, master, 0), 0);
    assert_eq!(nota_routing_cv_id(e, master, 0), id);
    assert_eq!(nota_track_remove_device(e, track, 0), NotaResult::Ok);
    assert_eq!(nota_track_cv_link_count(e, track), 0);
    assert_eq!(nota_track_cv_link_count(e, master), 1);
    assert_eq!(nota_track_cv_link_param(e, master, 0), 1);
    assert_eq!(crate::history::nota_engine_undo(e), NotaResult::Ok);
    assert_eq!(nota_routing_cv_id(e, master, 0), id);
    assert_eq!(crate::history::nota_engine_redo(e), NotaResult::Ok);
    assert_eq!(nota_track_cv_link_count(e, track), 0);
    nota_engine_destroy(e);
}

#[test]
fn midi_reorder_follows_the_host_and_leaves_instrument_rack_links_alone() {
    use crate::{
        devices::midi::{
            nota_track_add_midi_effect, nota_track_move_midi_effect, nota_track_remove_midi_effect,
        },
        history::{nota_engine_redo, nota_engine_undo},
        midi_rack::nota_midirack_chain_device_add,
    };
    let e = nota_engine_create();
    let owner = crate::nota_engine_add_audio_track(e);
    let track = nota_engine_add_instrument_rack_track(e);
    assert_eq!(nota_rack_add_chain(e, track, 0), 0);
    assert_eq!(nota_rack_chain_midi_add(e, track, 0, 1), 0);
    assert_eq!(nota_track_add_midi_effect(e, track, 2), 0);
    assert_eq!(nota_track_add_midi_effect(e, track, 6), 1);
    assert_eq!(nota_midirack_chain_device_add(e, track, 1, 0, 1), 0);
    let lfo = nota_track_add_modulator(e, owner, 0);
    assert_eq!(
        nota_track_add_cv_link_to_target(e, owner, lfo, 2, track, 0, 2),
        0
    );
    for (index, host) in [(1, -1001), (2, -1)] {
        assert_eq!(
            nota_track_add_nested_cv_link(
                e, owner, 0, lfo, -1, -1, -1, -1, 2, track, host, 0, -1000, 0
            ),
            index
        );
    }
    let routes = || [0, 1, 2].map(|index| nota_track_cv_link_device(e, owner, index));
    let ids = || [0, 1, 2].map(|index| nota_routing_cv_id(e, owner, index));
    let original = ids();
    assert!(original.iter().all(|id| *id != 0));
    assert_eq!(nota_track_move_midi_effect(e, track, 1, 0), NotaResult::Ok);
    assert_eq!(routes(), [1, -1000, -1]);
    assert_eq!(ids(), original);
    assert_eq!(nota_engine_undo(e), NotaResult::Ok);
    assert_eq!(routes(), [0, -1001, -1]);
    assert_eq!(nota_engine_redo(e), NotaResult::Ok);
    assert_eq!(routes(), [1, -1000, -1]);
    assert_eq!(nota_track_remove_midi_effect(e, track, 0), NotaResult::Ok);
    assert_eq!(nota_track_cv_link_count(e, owner), 2);
    assert_eq!(ids(), [original[0], original[2], 0]);
    assert_eq!(nota_track_cv_link_device(e, owner, 0), 0);
    assert_eq!(nota_track_remove_midi_effect(e, track, 0), NotaResult::Ok);
    assert_eq!(nota_track_cv_link_count(e, owner), 1);
    assert_eq!(nota_routing_cv_id(e, owner, 0), original[2]);
    nota_engine_destroy(e);
}

#[test]
fn rack_knobs_update_only_matching_cv_bases_across_tracks_and_save() {
    use crate::{
        devices::midi::{nota_midi_effect_set_param, nota_track_add_midi_effect},
        midi_rack::{nota_rack_chain_midi_param_get, nota_rack_chain_midi_param_set},
        rack::nota_rack_chain_instrument_param_set,
    };
    let e = nota_engine_create();
    let owner = crate::nota_engine_add_audio_track(e);
    let track = nota_engine_add_instrument_rack_track(e);
    assert_eq!(nota_rack_add_chain(e, track, 6), 0);
    assert_eq!(nota_rack_chain_midi_add(e, track, 0, 2), 0);
    assert_eq!(nota_track_add_midi_effect(e, track, 2), 0);
    let lfo = nota_track_add_modulator(e, owner, 0);
    let local = nota_track_add_modulator(e, track, 0);
    for (source, id) in [(owner, lfo), (track, local)] {
        assert_eq!(
            nota_track_add_nested_cv_link(
                e, source, 0, id, -1, -1, -1, -1, 2, track, -1, 0, -1000, 2
            ),
            0
        );
    }
    assert_eq!(
        nota_track_add_nested_cv_link(e, owner, 0, lfo, -1, -1, -1, -1, 1, track, -1, 0, -1, 16),
        1
    );
    assert_eq!(
        nota_track_add_cv_link_to_target(e, owner, lfo, 2, track, 0, 2),
        2
    );
    let bases = || [0, 1, 2].map(|index| nota_track_cv_link_base(e, owner, index));
    let initial = bases();
    nota_rack_chain_midi_param_set(e, track, 0, 0, 2, 30.0);
    assert_eq!(bases(), [24.0, initial[1], initial[2]]);
    assert_eq!(nota_track_cv_link_base(e, track, 0), 24.0);
    nota_rack_chain_instrument_param_set(e, track, 0, 16, 0.25);
    assert_eq!(
        nota_midi_effect_set_param(e, track, 0, 2, -5.0),
        NotaResult::Ok
    );
    assert_eq!(bases(), [24.0, 0.25, -5.0]);

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("rack.nota");
    assert!(access(e, false, false, |engine| ndms_storage::save_as(
        engine.document(),
        &path
    )
    .is_ok()));
    let reopened = ndms_project::ProjectDocument::open(&path).unwrap();
    let links = &reopened.manifest()["tracks"][0]["cvLinks"];
    assert_eq!(
        [0, 1, 2].map(|index| links[index]["base"].as_f64().unwrap() as f32),
        bases()
    );
    ndms_engine::Renderer::prepare(&reopened, 48_000).unwrap();
    assert_eq!(nota_track_remove_cv_link(e, owner, 0), NotaResult::Ok);
    assert_eq!(nota_rack_chain_midi_param_get(e, track, 0, 0, 2), 24.0);
    nota_engine_destroy(e);
}

#[test]
fn an_instrument_knob_moves_the_base_of_its_cables_and_keeps_the_note() {
    use crate::plugin_host::device::{nota_plugin_param_get, nota_plugin_param_set};

    // AutomationOps::pluginParamSet writes the base first, even when the control itself already
    // has that value (EngineAutomation.cpp:334).
    let peak = |e| {
        (0..8).fold(0.0_f32, |peak, _| {
            let mut pcm = [0.0; 1024];
            let result = unsafe { nota_engine_render_device_block(e, pcm.as_mut_ptr(), 512) };
            assert_eq!(result, NotaResult::Ok);
            pcm.iter().fold(peak, |peak, sample| peak.max(sample.abs()))
        })
    };
    let volume = 42;
    let e = nota_engine_create();
    let owner = crate::nota_engine_add_audio_track(e);
    let track = nota_engine_add_volt_synth_track(e);
    let far = nota_track_add_modulator(e, owner, 0);
    let near = nota_track_add_modulator(e, track, 0);
    for (source, id) in [(owner, far), (track, near)] {
        assert_eq!(
            nota_track_add_cv_link_to_target(e, source, id, 1, track, -1, volume),
            0
        );
        assert_eq!(
            nota_track_set_cv_link_depth(e, source, 0, 0.0),
            NotaResult::Ok
        );
    }
    assert_eq!(
        nota_track_add_cv_link_to_target(e, track, near, 1, track, -1, volume + 1),
        1
    );
    let bases = || {
        [(owner, 0), (track, 0), (track, 1)].map(|(id, link)| nota_track_cv_link_base(e, id, link))
    };
    let other = bases()[2];
    let set = |value| nota_plugin_param_set(e, track, -1, volume, value);
    assert_eq!(set(1.0), NotaResult::Ok);
    assert_eq!(bases(), [1.0, 1.0, other]);
    assert_eq!(nota_track_note_on(e, track, 60, 0.9), NotaResult::Ok);
    let loud = peak(e);
    assert_eq!(set(0.25), NotaResult::Ok);
    assert_eq!(bases(), [0.25, 0.25, other]);
    peak(e);
    let quiet = peak(e);
    assert!(quiet > 0.0 && quiet < loud * 0.5, "{quiet} {loud}");

    assert_eq!(
        nota_track_set_cv_link_base(e, track, 0, 0.75),
        NotaResult::Ok
    );
    assert_eq!(set(0.25), NotaResult::Ok);
    assert_eq!(bases(), [0.25, 0.25, other]);
    for source in [owner, track] {
        assert_eq!(nota_track_remove_cv_link(e, source, 0), NotaResult::Ok);
    }
    assert_eq!(nota_plugin_param_get(e, track, -1, volume), 0.25);
    nota_engine_destroy(e);
}

#[test]
fn a_card_size_change_keeps_the_note_and_the_sound() {
    use crate::{devices::nota_track_set_builtin_instrument, plugin_host::device};

    // The view belongs to the editor. The voices never read it.
    for registration in ndms_instruments::REGISTRATIONS {
        let kind = registration.kind;
        let mut parameters = registration.parameters.iter();
        let Some(view) = parameters.position(|parameter| parameter.id == "view") else {
            continue;
        };
        let [changed, plain] = [true, false].map(|change| {
            let e = nota_engine_create();
            let track = crate::track_instrument::nota_engine_add_empty_instrument_track(e);
            let set = nota_track_set_builtin_instrument(e, track, kind as i32);
            assert_eq!(set, NotaResult::Ok, "{kind}");
            assert_eq!(nota_track_note_on(e, track, 60, 0.9), NotaResult::Ok);
            let mut pcm = vec![0.0; 1024 * 16];
            for (block, frames) in pcm.chunks_exact_mut(1024).enumerate() {
                if change && block == 8 {
                    let set = device::nota_plugin_param_set(e, track, -1, view as i32, 1.0);
                    assert_eq!(set, NotaResult::Ok);
                }
                let result =
                    unsafe { nota_engine_render_device_block(e, frames.as_mut_ptr(), 512) };
                assert_eq!(result, NotaResult::Ok);
            }
            nota_engine_destroy(e);
            pcm
        });
        // Mosaic has no samples here.
        if kind != 17 {
            assert!(
                plain[1024 * 12..].iter().any(|sample| sample.abs() > 1e-4),
                "{kind}"
            );
        }
        assert_eq!(changed, plain, "{kind}");
    }
}

#[test]
fn midi_rack_macro_cv_reads_and_restores_rack_state() {
    use crate::{
        devices::midi::nota_track_add_midi_effect,
        history::{nota_engine_redo, nota_engine_undo},
        midi_rack::{
            nota_midirack_chain_device_add, nota_midirack_macro_get, nota_midirack_macro_set,
        },
    };
    let e = nota_engine_create();
    let track = nota_engine_add_volt_synth_track(e);
    assert_eq!(nota_track_add_midi_effect(e, track, 6), 0);
    assert_eq!(nota_midirack_chain_device_add(e, track, 0, 0, 1), 0);
    let lfo = nota_track_add_modulator(e, track, 0);
    nota_midirack_macro_set(e, track, 0, 0, 0.375);
    let connect = |index| nota_track_add_cv_link_to_target(e, track, lfo, 2, track, 0, index);
    assert_eq!(connect(8), -1);
    assert_eq!(connect(0), 0);
    assert_eq!(topology::first_target_ports(e, track), [1; 8]);
    assert_eq!(nota_track_cv_link_base(e, track, 0), 0.375);
    nota_midirack_macro_set(e, track, 0, 0, 0.625);
    assert_eq!(nota_track_cv_link_base(e, track, 0), 0.625);
    assert_eq!(nota_track_note_on(e, track, 60, 0.9), NotaResult::Ok);
    assert_eq!(
        nota_track_set_cv_link_base(e, track, 0, 0.25),
        NotaResult::Ok
    );
    assert_eq!(nota_track_remove_cv_link(e, track, 0), NotaResult::Ok);
    assert_eq!(nota_midirack_macro_get(e, track, 0, 0), 0.25);
    assert_eq!(nota_engine_undo(e), NotaResult::Ok);
    assert_eq!(nota_midirack_macro_get(e, track, 0, 0), 0.625);
    assert_eq!(nota_track_cv_link_count(e, track), 1);
    assert_eq!(nota_engine_redo(e), NotaResult::Ok);
    assert_eq!(nota_track_cv_link_count(e, track), 0);
    assert_eq!(nota_midirack_macro_get(e, track, 0, 0), 0.25);
    nota_engine_destroy(e);
}

/// AutomationOps::appendCvLink reads the control for the base, and restoreLinkTarget puts it back
/// (EngineModulation.cpp:459-477, 610-617).
#[test]
fn an_instrument_cable_starts_from_the_control_and_leaves_it_at_the_base() {
    use crate::{
        devices::nota_track_set_builtin_instrument,
        history::nota_engine_undo,
        plugin_host::device::{nota_plugin_param_count, nota_plugin_param_get},
    };

    let e = nota_engine_create();
    let track = nota_engine_add_volt_synth_track(e);
    let mut away_from_zero = 0;
    for instrument in ndms_instruments::REGISTRATIONS {
        assert_eq!(
            nota_track_set_builtin_instrument(e, track, instrument.kind),
            NotaResult::Ok
        );
        let count = nota_plugin_param_count(e, track, -1);
        assert_eq!(count as usize, instrument.parameters.len());
        for param in (0..count).step_by((count as usize / 12).max(1)) {
            let label = format!("{}/{param}", instrument.kind);
            let value = nota_plugin_param_get(e, track, -1, param);
            away_from_zero += usize::from(value != 0.0);
            let lfo = nota_track_add_modulator(e, track, 0);
            assert_eq!(
                nota_track_add_cv_link_to_target(e, track, lfo, 1, track, -1, param),
                0,
                "{label}"
            );
            assert_eq!(nota_track_cv_link_base(e, track, 0), value, "{label}");
            let base = if value < 0.5 { 0.75 } else { 0.25 };
            assert_eq!(
                nota_track_set_cv_link_base(e, track, 0, base),
                NotaResult::Ok
            );
            assert_eq!(nota_track_remove_cv_link(e, track, 0), NotaResult::Ok);
            let after = nota_plugin_param_get(e, track, -1, param);
            assert!((after - base).abs() < 1e-6, "{label}: {after}");
            assert_eq!(nota_engine_undo(e), NotaResult::Ok);
            assert_eq!(nota_track_cv_link_count(e, track), 1);
            assert_eq!(nota_plugin_param_get(e, track, -1, param), value, "{label}");
            assert_eq!(nota_track_remove_cv_link(e, track, 0), NotaResult::Ok);
        }
    }
    assert!(away_from_zero > 50);
    nota_engine_destroy(e);
}

/// Only the port list leaves out the editor view (EngineCvTopology.cpp:73-76). The call that adds
/// a cable takes it, and the cable changes no sound.
#[test]
fn a_cable_to_a_midi_editor_view_is_kept_and_changes_no_sound() {
    let render = |view: Option<i32>| {
        let e = nota_engine_create();
        let track = nota_engine_add_volt_synth_track(e);
        assert_eq!(
            crate::devices::midi::nota_track_add_midi_effect(e, track, 1),
            0
        );
        let lfo = nota_track_add_modulator(e, track, 0);
        if let Some(view) = view {
            assert_eq!(
                nota_track_add_cv_link_to_target(e, track, lfo, 2, track, 0, view),
                0
            );
        }
        assert_eq!(nota_track_note_on(e, track, 60, 0.9), NotaResult::Ok);
        let mut pcm = [0.0; 8192];
        let result = unsafe { nota_engine_render_device_block(e, pcm.as_mut_ptr(), 4096) };
        assert_eq!(result, NotaResult::Ok);
        nota_engine_destroy(e);
        pcm
    };
    let plain = render(None);
    assert!(plain.iter().any(|sample| sample.abs() > 0.01));
    assert!(render(Some(24)) == plain);
}

#[test]
fn invalid_midi_child_cv_is_rejected_before_the_next_note() {
    let e = nota_engine_create();
    let track = nota_engine_add_instrument_rack_track(e);
    assert_eq!(nota_rack_add_chain(e, track, 0), 0);
    assert_eq!(nota_rack_chain_midi_add(e, track, 0, 1), 0);
    let lfo = nota_track_add_modulator(e, track, 0);
    for (slot, param) in [
        (-1, 0),
        (-1001, 0),
        (i32::MIN, 0),
        // Chord has 25 controls (targetValid, ModulationInternal.h:71).
        (-1000, 25),
        (-1000, i32::MAX),
    ] {
        assert_eq!(
            nota_track_add_nested_cv_link(
                e, track, 0, lfo, -1, -1, -1, -1, 2, track, -1, 0, slot, param,
            ),
            -1,
            "slot={slot}, param={param}"
        );
    }
    assert_eq!(nota_track_cv_link_count(e, track), 0);
    assert_eq!(nota_track_note_on(e, track, 60, 0.9), NotaResult::Ok);
    nota_engine_destroy(e);
}

#[test]
fn approved_custom_cv_only_exposes_verified_slots_and_keeps_other_devices_running() {
    use crate::{
        custom::*,
        devices::{midi::nota_track_add_midi_effect, nota_track_add_builtin_device},
        track_instrument::nota_engine_add_custom_instrument_track,
    };
    let e = nota_engine_create();
    let track = nota_engine_add_custom_instrument_track(e);
    let other = nota_engine_add_volt_synth_track(e);
    assert_eq!(nota_track_add_builtin_device(e, track, 28), 0);
    assert_eq!(nota_track_add_midi_effect(e, track, 7), 0);
    let lfo = nota_track_add_modulator(e, track, 0);
    for (kind, chain, slot, source) in [
        (
            1,
            0,
            -1,
            r#"kind:"instrument", voices:2, voice:{ process(){return [gain, -gain];} }"#,
        ),
        (0, 0, 0, "process(l,r){return [l * gain, r * gain];}"),
        (
            2,
            1,
            0,
            r#"kind:"midi", onNote(n){send({...n, pitch: n.pitch + gain * 12});}"#,
        ),
    ] {
        let bytes = ndms_custom::compiler::compile(&format!(
            "export default device({{ params: {{ gain: percent(50) }}, {source} }});"
        ))
        .unwrap();
        let program = unsafe {
            nota_engine_custom_program_load(
                e,
                bytes.as_ptr(),
                bytes.len() as i32,
                std::ptr::null_mut(),
            )
        };
        assert!(!program.is_null());
        assert_eq!(
            nota_engine_custom_set(e, track, chain, slot, program, 1),
            NotaResult::Ok
        );
        let connect =
            |index| nota_track_add_cv_link_to_target(e, track, lfo, kind, track, slot, index);
        assert_eq!(connect(0), -1);
        nota_engine_custom_set_trusted(e, track, chain, slot, 1);
        assert_eq!(connect(1), -1);
        assert_eq!(connect(0), 0, "kind={kind}");
        assert_eq!(
            topology::first_target_ports(e, track),
            [if kind == 0 { 3 } else { 1 }]
        );
        assert_eq!(nota_track_cv_link_base(e, track, 0), 0.5);
        assert_eq!(nota_track_note_on(e, other, 60, 0.8), NotaResult::Ok);
        assert_eq!(
            nota_track_set_cv_link_base(e, track, 0, 0.25),
            NotaResult::Ok
        );
        assert_eq!(nota_track_remove_cv_link(e, track, 0), NotaResult::Ok);
        let mut display = 0.0;
        assert_eq!(
            unsafe { nota_engine_custom_param_display(e, track, chain, slot, 0, &mut display) },
            1
        );
        assert_eq!(display, 0.25);
        assert_eq!(connect(0), 0);
        assert_eq!(nota_track_cv_link_base(e, track, 0), 0.25);
        nota_engine_custom_set_trusted(e, track, chain, slot, 0);
        assert!(topology::first_target_ports(e, track).is_empty());
        assert_eq!(nota_track_note_on(e, other, 60, 0.8), NotaResult::Ok);
        assert_eq!(nota_track_cv_link_count(e, track), 1);
        assert_eq!(nota_track_remove_cv_link(e, track, 0), NotaResult::Ok);
    }
    nota_engine_destroy(e);
}

#[test]
fn nested_midi_moves_keep_the_surviving_cable_identity_on_undo() {
    use crate::midi_rack::{nota_rack_chain_midi_move, nota_rack_chain_midi_remove};
    let e = nota_engine_create();
    let track = nota_engine_add_instrument_rack_track(e);
    let owner = crate::nota_engine_add_audio_track(e);
    assert_eq!(nota_rack_add_chain(e, track, 6), 0);
    let lfo = nota_track_add_modulator(e, owner, 0);
    for index in 0..2 {
        assert_eq!(nota_rack_chain_midi_add(e, track, 0, 2), index);
        assert_eq!(
            nota_track_add_nested_cv_link(
                e,
                owner,
                0,
                lfo,
                -1,
                -1,
                -1,
                -1,
                2,
                track,
                -1,
                0,
                -1000 - index,
                2
            ),
            index
        );
    }
    let ids = || [0, 1].map(|index| nota_routing_cv_id(e, owner, index));
    let slots = || {
        [0, 1].map(|index| {
            let mut slot = -1;
            let null = std::ptr::null_mut();
            assert_eq!(
                unsafe { nota_track_cv_link_path(e, owner, index, null, null, null, &mut slot) },
                0
            );
            slot
        })
    };
    let before = ids();
    assert_eq!(nota_rack_chain_midi_move(e, track, 0, 1, 0), 1);
    assert_eq!(slots(), [-1001, -1000]);
    assert_eq!(ids(), before);
    assert_eq!(nota_rack_chain_midi_remove(e, track, 0, 0), 1);
    assert_eq!(nota_track_cv_link_count(e, owner), 1);
    assert_eq!(nota_routing_cv_id(e, owner, 0), before[0]);
    assert_eq!(crate::history::nota_engine_undo(e), NotaResult::Ok);
    assert_eq!(slots(), [-1001, -1000]);
    assert_eq!(ids(), before);
    assert_eq!(crate::history::nota_engine_redo(e), NotaResult::Ok);
    assert_eq!(nota_routing_cv_id(e, owner, 0), before[0]);
    nota_engine_destroy(e);
}

#[test]
fn rack_cv_rejects_the_volt_card_size_and_keeps_pad_macros_distinct() {
    use crate::rack::{nota_rack_chain_instrument_param_set, nota_rack_macro_set};
    let e = nota_engine_create();
    let track = nota_engine_add_instrument_rack_track(e);
    assert_eq!(nota_rack_add_chain(e, track, 6), 0);
    assert_eq!(nota_rack_add_chain(e, track, 4), 1);
    let lfo = nota_track_add_modulator(e, track, 0);
    let nested = |chain, param| {
        nota_track_add_nested_cv_link(
            e, track, 0, lfo, -1, -1, -1, -1, 1, track, -1, chain, -1, param,
        )
    };
    // EngineCvTopology.cpp:72 refuses only the card size.
    let view = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == 6)
        .and_then(|entry| entry.parameters.iter().position(|p| p.id == "view"))
        .unwrap();
    assert_eq!(nested(0, view as i32), -1);
    assert_eq!(nested(1, 8), -1);
    assert_eq!(nested(1, 2), 0);
    assert_eq!(
        nota_track_add_cv_link_to_target(e, track, lfo, 1, track, -1, 2),
        1
    );
    nota_rack_macro_set(e, track, 2, 0.25);
    nota_rack_chain_instrument_param_set(e, track, 1, 2, 0.75);
    assert_eq!(nota_track_cv_link_base(e, track, 0), 0.75);
    assert_eq!(nota_track_cv_link_base(e, track, 1), 0.25);
    assert_eq!(nota_track_note_on(e, track, 60, 0.8), NotaResult::Ok);
    nota_engine_destroy(e);
}

#[test]
fn malformed_legacy_routes_are_rejected_without_interrupting_playback() {
    let e = nota_engine_create();
    let track = nota_engine_add_volt_synth_track(e);
    assert_eq!(
        crate::devices::nota_track_add_builtin_device(e, track, 1),
        0
    );
    assert_eq!(
        nota_track_add_cv_link_from_param(e, track, 0, 0, track, 0, 0),
        -1
    );
    let lfo = nota_track_add_modulator(e, track, 0);
    assert_eq!(nota_track_add_cv_link(e, track, lfo, 0, 0), 0);
    assert_eq!(
        nota_track_set_cv_link_mode(e, track, 0, -1),
        NotaResult::InvalidArg
    );
    assert_eq!(nota_track_cv_link_mode(e, track, 0), 0);
    assert_eq!(nota_track_note_on(e, track, 60, 0.8), NotaResult::Ok);
    nota_engine_destroy(e);
}

#[test]
fn shutter_pattern_output_only_drives_other_inputs() {
    use crate::devices::{
        nota_device_get_param, nota_device_set_param, nota_track_add_builtin_device,
    };
    let e = nota_engine_create();
    let track = nota_engine_add_volt_synth_track(e);
    assert_eq!(nota_track_add_builtin_device(e, track, 19), 0);
    assert_eq!(nota_track_add_builtin_device(e, track, 4), 1);
    for (parameter, value) in [
        (6, 0.0),
        (16, 1.0),
        (17, 0.0),
        (22, 0.0),
        (28, 0.0),
        (29, 1.0),
    ] {
        assert_eq!(
            nota_device_set_param(e, track, 0, parameter, value),
            NotaResult::Ok
        );
    }
    let link = |from, output, to, input| {
        nota_track_add_cv_link_from_param(e, track, from, output, track, to, input)
    };
    assert_eq!(link(0, 27, 1, 7), 0);
    assert_eq!(link(1, 1, 0, 27), -1);
    assert_eq!(link(0, 27, 0, 28), -1);
    assert_eq!(link(1, 7, 0, 18), -1);
    assert_eq!(nota_track_cv_link_count(e, track), 1);
    assert_eq!(nota_track_note_on(e, track, 60, 0.9), NotaResult::Ok);
    let step = || {
        let mut pcm = [0.0; 1024];
        assert_eq!(
            unsafe { nota_engine_render_device_block(e, pcm.as_mut_ptr(), 512) },
            NotaResult::Ok
        );
        assert!(pcm.iter().any(|v| v.abs() > 0.0001));
        (
            nota_device_get_param(e, track, 0, 27),
            nota_device_get_param(e, track, 1, 7),
        )
    };
    let first = step();
    for _ in 0..6 {
        step();
    }
    let second = step();
    assert!(first.0 < 0.01 && first.1 < 0.01, "{first:?}");
    assert!(second.0 > 0.99 && second.1 > 0.99, "{second:?}");
    assert_eq!(nota_track_remove_cv_link(e, track, 0), NotaResult::Ok);
    assert_eq!(nota_device_get_param(e, track, 1, 7), 0.0);
    assert_eq!(crate::history::nota_engine_undo(e), NotaResult::Ok);
    assert_eq!(nota_track_cv_link_count(e, track), 1);
    nota_engine_destroy(e);
}

#[test]
fn shutter_output_cannot_feed_a_macro_mapped_to_its_pattern() {
    use crate::rack::{nota_rack_add_chain_device, nota_rack_add_macro_mapping};

    let e = nota_engine_create();
    let track = nota_engine_add_instrument_rack_track(e);
    assert_eq!(nota_rack_add_chain(e, track, 6), 0);
    assert_eq!(nota_rack_add_chain_device(e, track, 0, 19), 0);
    for (index, parameter) in [(0, 18), (1, 0)] {
        assert_eq!(
            nota_rack_add_macro_mapping(e, track, index, 0, 0, parameter, 0.0, 1.0),
            index
        );
    }
    let link = |control| {
        nota_track_add_nested_cv_link(e, track, 1, -1, -1, 0, 0, 27, 1, track, -1, -1, -1, control)
    };
    assert_eq!(link(0), -1);
    assert_eq!(link(1), 0);
    assert_eq!(
        nota_rack_add_macro_mapping(e, track, 1, 0, 0, 28, 0.0, 1.0),
        -1
    );
    assert_eq!(
        nota_rack_add_macro_mapping(e, track, 2, 0, 0, 27, 0.0, 1.0),
        -1
    );
    assert_eq!(crate::rack::nota_rack_mapping_count(e, track), 2);
    assert_eq!(nota_track_cv_link_count(e, track), 1);
    assert_eq!(nota_track_note_on(e, track, 60, 0.8), NotaResult::Ok);
    nota_engine_destroy(e);
}
