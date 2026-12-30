// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        target_pointer_width = "64",
        target_endian = "little",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )
))]

mod refused;

use refused::refused;
use std::path::Path;

use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, Fingerprint, ScriptHost, validate_tool_patch};
use ndms_session::{
    Command, DeviceId, DeviceKind, ProjectSession, RackEdit, RackMappingTarget, TrackId,
};
use serde_json::json;

fn host(source: &str) -> ScriptHost {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    host.approve(Fingerprint::of(source).unwrap());
    host
}

fn seed() -> (ProjectSession, TrackId, DeviceId) {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":0},
        {"type":1,"instrument":{"kind":6},"devices":[{"builtinKind":5},{"builtinKind":4}],"midiEffects":[{"kind":0}]},
        {"type":0,"devices":[{"builtinKind":5,"pluginId":"synthetic.hosted"}]}
    ]);
    let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
    let track = session.track_id(1).unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let edits = [
        RackEdit::AddChain {
            instrument_kind: None,
        },
        RackEdit::AddChild {
            chain: 0,
            kind: DeviceKind::Audio,
            builtin_kind: 0,
        },
        RackEdit::AddMapping {
            macro_index: 3,
            target: RackMappingTarget::Selector,
            min: 0.25,
            max: 0.75,
        },
    ];
    session
        .apply(
            session.stamp(),
            &edits.map(|edit| Command::EditRack { rack, edit }),
        )
        .unwrap();
    let session = ProjectSession::new(session.document().clone());
    let track = session.track_id(1).unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    (session, track, rack)
}

#[test]
fn insert_rack_controls_follow_reorders_and_commit_as_one_undo() {
    let (mut session, track, rack) = seed();
    let original = session.document().manifest().clone();
    let source = r#"
        tool({can:'destroy', run({trackId}) {
            nota.move_track({trackId, toIndex:0});
            nota.move_device({trackId, fromIndex:0, toIndex:1});
            const audio = {trackId, deviceIndex:1};
            const initial = nota.list_effect_rack_mappings(audio);
            const chain = nota.add_effect_rack_chain(audio);
            nota.set_effect_rack_chain_instrument({...audio, chain, instrumentKind:6});
            const sourceMap = nota.add_effect_rack_mapping({...audio, macro:1, chain, targetDevice:-1, paramIndex:0});
            const gain = nota.add_effect_rack_mapping({...audio, macro:2, chain, targetDevice:-2, paramIndex:0, rangeMin:1, rangeMax:0});
            const copy = nota.duplicate_effect_rack_chain({...audio, chain});
            const duplicate = nota.list_effect_rack_mappings(audio).map(row => row.chain);
            nota.remove_effect_rack_chain({...audio, chain});
            const audioMap = nota.list_effect_rack_mappings(audio);
            const audioSet = nota.set_effect_rack_macro({...audio, macro:2, value:0.75});
            const knob = nota.get_effect_rack_macros(audio)[2];
            const audioRemove = nota.remove_effect_rack_mapping({...audio, index:1});

            const fresh = nota.add_device({trackId, kind:5});
            const freshAudio = {trackId, deviceIndex:fresh};
            nota.add_effect_rack_mapping({...freshAudio, macro:0, chain:96, targetDevice:-3, paramIndex:0});
            nota.set_effect_rack_macro({...freshAudio, macro:0, value:0.375});

            const midiIndex = nota.add_midi_fx({trackId, kind:6});
            nota.remove_midi_fx({trackId, index:0});
            const midi = {trackId, midiIndex:midiIndex-1};
            const row = {...midi, chain:0};
            const first = nota.add_midi_rack_chain_device({...row, kind:0});
            const second = nota.add_midi_rack_chain_device({...row, kind:1});
            const mapping = nota.add_midi_rack_mapping({...row, macro:2, device:first, param:0, min:-1, max:1});
            const selector = nota.add_midi_rack_mapping({...row, macro:2, device:-3, param:0});
            const mappingSet = nota.set_midi_rack_mapping({...midi, index:mapping, curve:' EXP ', max:2});
            const midiSet = nota.set_midi_rack_macro({...midi, macro:2, value:0.5, name:'Blend'});
            const midiMacro = nota.get_midi_rack_macros(midi)[2];
            nota.move_midi_rack_chain_device({...row, from:first, to:second});
            const moved = nota.list_midi_rack_mappings(midi)[mapping];
            nota.duplicate_midi_rack_chain(row);
            nota.remove_midi_rack_chain_device({...row, device:second});
            const retargeted = nota.list_midi_rack_mappings(midi);
            const midiRemove = nota.remove_midi_rack_mapping({...midi, index:1});
            const reassigned = nota.add_midi_rack_mapping({...midi, macro:3, chain:-42, device:-3, param:0, min:1, max:0});
            nota.set_midi_rack_macro({...midi, macro:3, value:2});
            return {initial, sourceMap, gain, copy, duplicate, audioMap, audioSet, knob, audioRemove, fresh,
                    mapping, selector, mappingSet, midiSet, midiMacro, moved, retargeted, midiRemove, reassigned,
                    midiFinal:nota.list_midi_rack_mappings(midi)};
        }});
    "#;
    let host = host(source);
    let cancel = Cancellation::default();
    let stage = |session: &ProjectSession| {
        host.execute(
            host.prepare(session, source, json!({"trackId":track}))
                .unwrap(),
            &cancel,
        )
        .unwrap()
    };
    let staged = stage(&session);
    assert!(
        staged
            .destructive_operations()
            .contains(&"remove_effect_rack_mapping")
    );
    assert!(
        staged
            .destructive_operations()
            .contains(&"remove_midi_rack_mapping")
    );
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert_eq!(session.document().manifest(), &original);

    let staged = stage(&session);
    let outcome = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    let result = &outcome.result;
    assert_eq!(
        result["initial"],
        json!([
            {"index":0,"macro":3,"chain":-1,"deviceIndex":-3,"paramIndex":0,"rangeMin":0.25,"rangeMax":0.75,"curve":"lin"}
        ])
    );
    assert_eq!(result["sourceMap"], 1);
    assert_eq!(result["gain"], 2);
    assert_eq!(result["copy"], 2);
    assert_eq!(result["duplicate"], json!([-1, 1, 1, 2, 2]));
    assert_eq!(
        result["audioMap"][2],
        json!({
            "index":2,"macro":2,"chain":1,"deviceIndex":-2,"paramIndex":0,"rangeMin":1,"rangeMax":0,"curve":"lin"
        })
    );
    assert!(result["audioSet"].is_null());
    assert_eq!(
        result["knob"],
        json!({"index":2,"name":"","value":0.75,"curve":"lin","targets":1})
    );
    assert_eq!(result["audioRemove"], true);
    assert_eq!(result["fresh"], 2);
    assert_eq!(result["mapping"], 0);
    assert_eq!(result["selector"], 1);
    assert!(result["mappingSet"].is_null());
    assert!(result["midiSet"].is_null());
    assert_eq!(
        result["midiMacro"],
        json!({"index":2,"name":"Blend","value":0.5,"curve":"mixed","targets":2})
    );
    assert_eq!(
        result["moved"],
        json!({"index":0,"macro":2,"chain":0,"device":1,"param":0,"min":-1,"max":2,"curve":"exp"})
    );
    assert_eq!(
        result["retargeted"][1],
        json!({"index":1,"macro":2,"chain":1,"device":1,"param":0,"min":-1,"max":2,"curve":"exp"})
    );
    assert_eq!(result["midiRemove"], true);
    assert_eq!(result["reassigned"], 0);
    assert_eq!(
        result["midiFinal"],
        json!([{"index":0,"macro":3,"chain":-1,"device":-3,"param":0,"min":0,"max":1,"curve":"lin"}])
    );

    assert_eq!(session.track_id(0), Some(track));
    assert_eq!(session.device_id(track, DeviceKind::Audio, 1), Some(rack));
    let audio = session.rack_state(rack).unwrap();
    assert_eq!(audio.macro_values[2], 0.75);
    assert_eq!(audio.chains[1].gain, 0.25);
    assert_eq!(audio.mappings.len(), 2);
    let fresh = session.device_id(track, DeviceKind::Audio, 2).unwrap();
    assert_eq!(session.rack_state(fresh).unwrap().selector, 0.375);
    let midi = session.device_id(track, DeviceKind::Midi, 0).unwrap();
    let midi_state = session.rack_state(midi).unwrap();
    assert_eq!(midi_state.macro_names[2], "Blend");
    assert_eq!(midi_state.macro_values[3], 1.);
    assert_eq!(midi_state.selector, 1.);
    assert_eq!(midi_state.mappings.len(), 1);
    assert_eq!(midi_state.chains[0].midi.len(), 1);
    assert_eq!(midi_state.chains[1].midi.len(), 2);

    let stamp = session.undo(outcome.stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert_eq!(session.device_id(track, DeviceKind::Audio, 0), Some(rack));
    assert!(!session.can_undo());
    session.redo(stamp).unwrap();
    assert_eq!(session.rack_state(rack).unwrap(), audio);
    assert_eq!(session.rack_state(midi).unwrap(), midi_state);
}

#[test]
fn rejects_invalid_macro_edits_even_if_the_script_catches_the_error() {
    let (session, track, _) = seed();
    let hosted = session.track_id(2).unwrap();
    let source = r#"
        tool({can:'change', run({trackId, operation, args}) {
            nota.set_effect_rack_macro({trackId, deviceIndex:0, macro:0, value:0.25});
            try { nota[operation](args); } catch {}
        }});
    "#;
    let host = host(source);
    let cancel = Cancellation::default();
    for (operation, args) in [
        (
            "set_effect_rack_macro",
            json!({"trackId":track,"deviceIndex":0,"macro":8,"value":1}),
        ),
        (
            "set_effect_rack_macro",
            json!({"trackId":hosted,"deviceIndex":0,"macro":0,"value":1}),
        ),
        (
            "set_effect_rack_macro",
            json!({"trackId":track,"deviceIndex":1,"macro":0,"value":1}),
        ),
        (
            "set_midi_rack_macro",
            json!({"trackId":track,"midiIndex":0,"macro":0,"value":1}),
        ),
        (
            "add_effect_rack_mapping",
            json!({"trackId":track,"deviceIndex":0,"macro":0,"chain":0,"targetDevice":0,"paramIndex":64}),
        ),
        (
            "add_effect_rack_mapping",
            json!({"trackId":track,"deviceIndex":0,"macro":0,"chain":0,"targetDevice":0,"paramIndex":999}),
        ),
        (
            "add_effect_rack_mapping",
            json!({"trackId":track,"deviceIndex":0,"macro":0,"chain":0,"targetDevice":-2,"paramIndex":0,"rangeMin":-3e38,"rangeMax":3e38}),
        ),
        (
            "remove_effect_rack_mapping",
            json!({"trackId":track,"deviceIndex":0,"index":0}),
        ),
    ] {
        refused(source, |source| {
            host.approve(Fingerprint::of(source).unwrap());
            let run = host
                .prepare(
                    &session,
                    source,
                    json!({"trackId":track,"operation":operation,"args":args}),
                )
                .unwrap();
            host.execute(run, &cancel)
        });
    }
    assert!(!session.can_undo());
}

#[test]
fn patch_allows_optional_mapping_ranges_and_restricts_listener_edits() {
    let track = json!(1);
    let patch = |event, op, params| {
        json!({
            "format":"nota.patch","formatVersion":1,"kind":"tool",
            "blocks":[
                {"id":"event","type":event},
                {"id":"mapping","type":op,"params":params}
            ],
            "wires":[{"from":"event.fired","to":"mapping.run"}]
        })
        .to_string()
    };
    for (op, args) in [
        ("op.get_rack", json!({"trackId":track})),
        (
            "op.add_macro_mapping",
            json!({"trackId":track,"macro":0,"chain":0,"deviceIndex":-2,"paramIndex":0}),
        ),
        (
            "op.set_macro_curve",
            json!({"trackId":track,"macro":0,"curve":"lin"}),
        ),
        (
            "op.set_mapping_range",
            json!({"trackId":track,"index":0,"rangeMin":0,"rangeMax":1}),
        ),
    ] {
        validate_tool_patch(&patch("event.run", op, args)).unwrap();
    }
    for op in ["op.set_sampler_root", "op.set_grain_root"] {
        let args = json!({"trackId":track,"rootNote":60});
        validate_tool_patch(&patch("event.run", op, args.clone())).unwrap();
        assert!(validate_tool_patch(&patch("event.bar", op, args)).is_err());
    }
    let add = json!({"trackId":track,"midiIndex":0,"macro":0,"chain":0,"device":-3,"param":0});
    assert!(
        validate_tool_patch(&patch("event.run", "op.add_midi_rack_mapping", add.clone())).is_ok()
    );
    assert!(validate_tool_patch(&patch("event.bar", "op.add_midi_rack_mapping", add)).is_err());
    let address = json!({"trackId":track,"midiIndex":0});
    assert!(validate_tool_patch(&patch("event.bar", "op.get_midi_rack_macros", address)).is_ok());
}

#[test]
fn nonfinite_optional_values_cannot_become_omitted_arguments() {
    let (session, track, _) = seed();
    let template = r#"tool({can:'change',run({trackId}){
        nota.rename_track({trackId,name:'First'});
        const midiIndex = nota.add_midi_fx({trackId,kind:6});
        try { nota.set_midi_rack_macro({trackId,midiIndex,macro:0,value:NaN,name:'After'}); } catch {}
    }});"#;
    for number in ["NaN", "Infinity"] {
        let source = template.replace("NaN", number);
        let host = host(&source);
        refused(&source, |source| {
            host.approve(Fingerprint::of(source).unwrap());
            let run = host
                .prepare(&session, source, json!({"trackId":track}))
                .unwrap();
            host.execute(run, &Cancellation::default())
        });
        assert!(!session.can_undo());
    }
}
