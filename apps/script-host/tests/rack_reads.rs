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

use std::path::Path;

use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, Fingerprint, RunResult, ScriptHost};
use ndms_session::{Command, DeviceKind, ProjectSession, RackEdit};
use serde_json::{Value, json};

fn seed(tracks: Value) -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = tracks;
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn run(session: &mut ProjectSession, source: &str, arguments: Value) -> RunResult {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    let stamp = session.stamp();
    let prepared = host.prepare(session, source, arguments).unwrap();
    let staged = host.execute(prepared, &cancel).unwrap();
    assert_eq!(stamp, session.stamp());
    if staged.destructive_operations().is_empty() {
        host.commit(session, staged, &cancel).unwrap()
    } else {
        host.commit_with_destroy_confirmation(session, staged, &cancel)
            .unwrap()
    }
}

#[test]
fn staged_instrument_and_drum_layouts_follow_the_current_chains() {
    let mut session = seed(json!([{"type":1,"instrument":{"kind":3}}]));
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[
                Command::EditRack {
                    rack,
                    edit: RackEdit::AddChain {
                        instrument_kind: Some(4),
                    },
                },
                Command::EditNestedDrumRack {
                    rack,
                    outer_chain: 0,
                    edit: RackEdit::AddChain {
                        instrument_kind: Some(1),
                    },
                },
                Command::EditNestedDrumRack {
                    rack,
                    outer_chain: 0,
                    edit: RackEdit::SetChainTrigger { chain: 0, note: 36 },
                },
                Command::EditNestedDrumRack {
                    rack,
                    outer_chain: 0,
                    edit: RackEdit::SetChainName {
                        chain: 0,
                        name: "Kick".into(),
                    },
                },
                Command::EditNestedDrumRack {
                    rack,
                    outer_chain: 0,
                    edit: RackEdit::AddChild {
                        chain: 0,
                        kind: DeviceKind::Audio,
                        builtin_kind: 0,
                    },
                },
            ],
        )
        .unwrap();
    let mut session = ProjectSession::new(session.document().clone());
    let track = session.track_id(0).unwrap();
    let original = session.document().manifest().clone();
    let output = run(
        &mut session,
        r#"
        tool({can:'destroy', run({trackId}) {
            nota.duplicate_rack_chain({trackId, chain:0});
            nota.remove_rack_chain({trackId, chain:0});
            nota.set_chain_name({trackId, chain:0, name:'Drums'});
            nota.set_chain_mix({trackId, chain:0, field:'gain', value:0.75});
            nota.set_chain_mix({trackId, chain:0, field:'pan', value:-0.5});
            nota.set_chain_mix({trackId, chain:0, field:'mute', value:1});
            nota.set_chain_mix({trackId, chain:0, field:'solo', value:1});
            nota.set_rack_volume({trackId, value:0.5});
            nota.set_rack_mono({trackId, on:true});
            nota.set_rack_glide({trackId, value:0.125});
            const top = nota.get_rack({trackId});
            const nested = nota.get_rack({trackId, nestedChain:0});
            const alias = nota.get_effect_rack({trackId, deviceIndex:-100000});
            const fresh = nota.add_instrument_track({kind:4});
            const empty = nota.get_rack({trackId:fresh});
            nota.move_track({trackId:fresh, toIndex:0});
            const chain = nota.add_rack_chain({trackId:fresh, instrumentKind:6});
            nota.set_chain_trigger_note({trackId:fresh, chain, note:42});
            return {top, nested, alias, empty, fresh:nota.get_rack({trackId:fresh})};
        }});
    "#,
        json!({"trackId": track}),
    );
    assert_eq!(
        output.result["top"],
        json!({
            "volume":0.5,"mono":true,"glide":0.125,
            "chains":[{"index":0,"instrumentKind":4,"instrumentName":"Nota Drum Rack",
                "triggerNote":-1,"gain":0.75,"pan":-0.5,"mute":true,"solo":true,"deviceCount":0,"name":"Drums"}]
        })
    );
    let pad = json!({"index":0,"instrumentKind":1,"instrumentName":"Nota Sampler",
        "triggerNote":36,"gain":1,"pan":0,"mute":false,"solo":false,"deviceCount":1,"name":"Kick"});
    assert_eq!(
        output.result["nested"],
        json!({"volume":1,"mono":false,"glide":0,"chains":[pad]})
    );
    let mut unnamed_pad = pad;
    unnamed_pad.as_object_mut().unwrap().remove("name");
    assert_eq!(
        output.result["alias"],
        json!({"mode":0,"modeName":"parallel","dryWet":1,"volume":1,
        "chainSelect":0.5,"chains":[unnamed_pad]})
    );
    assert_eq!(
        output.result["empty"],
        json!({"volume":1,"mono":false,"glide":0,"chains":[]})
    );
    assert_eq!(output.result["fresh"]["chains"][0]["triggerNote"], 42);
    assert_eq!(
        output.result["fresh"]["chains"][0]["instrumentName"],
        "Nota Volt"
    );

    let persisted = run(
        &mut session,
        r#"
        tool({can:'read', run({trackId}) {
            return {top:nota.get_rack({trackId}), nested:nota.get_rack({trackId,nestedChain:0})};
        }});
    "#,
        json!({"trackId": track}),
    );
    assert_eq!(persisted.stamp, output.stamp);
    assert_eq!(persisted.result["top"], output.result["top"]);
    assert_eq!(persisted.result["nested"], output.result["nested"]);
    session.undo(output.stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
}

#[test]
fn effect_layout_follows_new_insert_reorder_and_replacement() {
    let mut session = seed(json!([]));
    let output = run(
        &mut session,
        r#"
        tool({can:'destroy', run() {
            const trackId = nota.add_audio_track({});
            nota.add_device({trackId,kind:0});
            const deviceIndex = nota.add_device({trackId,kind:5});
            const created = nota.get_effect_rack({trackId,deviceIndex});
            const address = {trackId,deviceIndex:0};
            nota.move_device({trackId,fromIndex:deviceIndex,toIndex:0});
            const chain = nota.add_effect_rack_chain(address);
            const row = {...address,chain};
            nota.set_effect_rack_chain_instrument({...row,instrumentKind:2});
            nota.set_effect_rack_chain_mix({...row,field:'pan',value:-0.5});
            nota.duplicate_effect_rack_chain(row);
            nota.remove_effect_rack_chain(row);
            nota.set_effect_rack_mode({...address,mode:1});
            nota.set_effect_rack_drywet({...address,value:0.75});
            nota.set_effect_rack_volume({...address,value:0.5});
            nota.set_effect_rack_chain_select({...address,value:0.25});
            return {created, layout:nota.get_effect_rack(address), trackId};
        }});
    "#,
        json!({}),
    );
    assert_eq!(
        output.result["created"],
        json!({
            "mode":0,"modeName":"parallel","volume":1,"dryWet":1,"chainSelect":0.5,"chains":[]
        })
    );
    assert_eq!(
        output.result["layout"],
        json!({
            "mode":1,"modeName":"series","volume":0.5,"dryWet":0.75,"chainSelect":0.25,
            "chains":[{"index":0,"instrumentKind":2,"instrumentName":"Nota Physical",
                "triggerNote":-1,"gain":1,"pan":-0.5,"mute":false,"solo":false,"deviceCount":0}]
        })
    );
    let persisted = run(
        &mut session,
        r#"
        tool({can:'read', run({trackId}) {
            return nota.get_effect_rack({trackId,deviceIndex:0});
        }});
    "#,
        json!({"trackId":output.result["trackId"]}),
    );
    assert_eq!(persisted.result, output.result["layout"]);
    session.undo(output.stamp).unwrap();
    assert!(session.track_id(0).is_none());
}

#[test]
fn midi_layout_keeps_zones_and_devices_in_staged_order() {
    let mut session = seed(json!([]));
    let output = run(
        &mut session,
        r#"
        tool({can:'destroy', run() {
            const trackId = nota.add_instrument_track({kind:6});
            nota.add_midi_fx({trackId,kind:0});
            const midiIndex = nota.add_midi_fx({trackId,kind:6});
            const initial = nota.get_midi_rack({trackId,midiIndex});
            nota.remove_midi_fx({trackId,index:0});
            const address = {trackId,midiIndex:0};
            const chain = nota.add_midi_rack_chain({...address,name:'Staged'});
            const row = {...address,chain};
            nota.set_midi_rack_chain_mix({...row,mute:true,solo:true,transpose:12,velScale:1.5});
            nota.set_midi_rack_chain_zone({...row,keyLo:'C3',keyHi:'C4',velLo:20,velHi:100,selLo:40,selHi:90});
            nota.set_midi_rack_chain_zone({...row,keyLo:'C5'});
            const first = nota.add_midi_rack_chain_device({...row,kind:0});
            const second = nota.add_midi_rack_chain_device({...row,kind:2});
            nota.set_midi_rack_chain_bypass({...row,device:second,bypassed:true});
            nota.move_midi_rack_chain_device({...row,from:second,to:first});
            const moved = nota.get_midi_rack(address).chains[chain].devices;
            const duplicate = nota.duplicate_midi_rack_chain(row);
            nota.remove_midi_rack_chain_device({...address,chain:duplicate,device:1});
            nota.remove_midi_rack_chain(row);
            nota.remove_midi_rack_chain({...address,chain:0});
            nota.set_midi_rack_mode({...address,mode:'select'});
            nota.set_midi_rack_output({...address,merge:false,thru:false});
            nota.set_midi_rack_selector({...address,value:79});
            return {initial, moved, layout:nota.get_midi_rack(address), trackId};
        }});
    "#,
        json!({}),
    );
    assert_eq!(
        output.result["initial"],
        json!({
            "mode":"parallel","selector":64,"merge":true,"thru":true,
            "chains":[{"index":0,"name":"","mute":false,"solo":false,"keyLo":0,"keyHi":127,
                "velLo":0,"velHi":127,"selLo":0,"selHi":127,"transpose":0,"velScale":1,"devices":[]}]
        })
    );
    let remaining = json!({"index":0,"kind":2,"name":"Nota Scale","bypassed":true});
    assert_eq!(
        output.result["moved"],
        json!([
            remaining, {"index":1,"kind":0,"name":"Nota Arp","bypassed":false}
        ])
    );
    assert_eq!(
        output.result["layout"],
        json!({
            "mode":"select","selector":79,"merge":false,"thru":false,
            "chains":[{"index":0,"name":"Staged","mute":true,"solo":true,"keyLo":60,"keyHi":60,
                "velLo":20,"velHi":100,"selLo":40,"selHi":90,"transpose":12,"velScale":1.5,"devices":[remaining]}]
        })
    );
    let persisted = run(
        &mut session,
        r#"
        tool({can:'read', run({trackId}) {
            return nota.get_midi_rack({trackId,midiIndex:0});
        }});
    "#,
        json!({"trackId":output.result["trackId"]}),
    );
    assert_eq!(persisted.result, output.result["layout"]);
    session.undo(output.stamp).unwrap();
    assert!(session.track_id(0).is_none());
}

#[test]
fn rack_reads_report_catalog_names_validate_arguments_and_return_missing_defaults() {
    let mut session = seed(json!([{"type":0}]));
    let track_id = session.track_id(0).unwrap();
    let original = session.stamp();
    let result = run(
        &mut session,
        r#"
        tool({can:'read', run({trackId}) {
            const names = ['get_rack', 'get_effect_rack', 'get_midi_rack'];
            const catalog = names.map(name => [
                nota.list().find(tool => tool.name === name).safety,
                nota.describe(name).required
            ]);
            const invalid = names.map(name => {
                try { nota[name]({trackId, extra:1}); }
                catch (error) { return [error.name, error.tool]; }
            });
            const empty = [
                nota.get_rack({trackId}), nota.get_effect_rack({trackId,deviceIndex:6}),
                nota.get_midi_rack({trackId,midiIndex:0})
            ];
            return {catalog,invalid,empty};
        }});
    "#,
        json!({"trackId":track_id}),
    );
    assert_eq!(result.stamp, original);
    assert_eq!(
        result.result,
        json!({
            "catalog":[["read",["trackId"]],["read",["trackId","deviceIndex"]],["read",["trackId","midiIndex"]]],
            "invalid":[["NotaError","get_rack"],["NotaError","get_effect_rack"],["NotaError","get_midi_rack"]],
            "empty":[
                {"volume":1,"mono":false,"glide":0,"chains":[]},
                {"mode":0,"modeName":"parallel","volume":1,"dryWet":1,"chainSelect":0,"chains":[]},
                {"mode":"parallel","selector":0,"merge":false,"thru":false,"chains":[]}
            ]
        })
    );
}

#[test]
fn macros_update_all_three_rack_layouts_before_commit_and_restore_in_one_undo() {
    let mut session = seed(json!([]));
    let original = session.document().manifest().clone();
    let edited = run(
        &mut session,
        r#"
        tool({can:'change',run(){
            const trackId = nota.add_instrument_track({kind:3});
            const chain = nota.add_rack_chain({trackId,instrumentKind:6});
            nota.add_macro_mapping({trackId,macro:0,chain,deviceIndex:-2,paramIndex:0,rangeMin:0,rangeMax:2});
            nota.set_macro({trackId,macro:0,value:0.25});
            const deviceIndex = nota.add_device({trackId,kind:5});
            const fx = {trackId,deviceIndex};
            const insert = nota.add_effect_rack_chain(fx);
            nota.add_effect_rack_mapping({...fx,macro:1,chain:insert,targetDevice:-2,paramIndex:1,rangeMin:-1,rangeMax:1});
            nota.set_effect_rack_macro({...fx,macro:1,value:0.75});
            const midiIndex = nota.add_midi_fx({trackId,kind:6});
            const midi = {trackId,midiIndex};
            nota.add_midi_rack_mapping({...midi,macro:2,chain:0,device:-3,param:0});
            nota.set_midi_rack_macro({...midi,macro:2,value:0.25});
            return [nota.get_rack({trackId}).chains[0].gain,
                    nota.get_effect_rack(fx).chains[0].pan, nota.get_midi_rack(midi).selector];
        }});
    "#,
        json!({}),
    );
    assert_eq!(edited.result, json!([0.5, 0.5, 32]));
    let saved = run(
        &mut session,
        r#"
        tool({can:'read',run(){
            const trackId = nota.get_overview().tracks[0].id;
            return [nota.get_rack({trackId}).chains[0].gain,
                    nota.get_effect_rack({trackId,deviceIndex:0}).chains[0].pan,
                    nota.get_midi_rack({trackId,midiIndex:0}).selector];
        }});
    "#,
        json!({}),
    );
    assert_eq!(saved.result, edited.result);
    session.undo(edited.stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
}

#[test]
fn effect_curves_and_ranges_follow_the_current_rack_address() {
    let mut session = seed(json!([]));
    let edited = run(
        &mut session,
        r#"
        tool({can:'change',run(){
            const trackId = nota.add_audio_track();
            const deviceIndex = nota.add_device({trackId,kind:5});
            const fx = {trackId,deviceIndex};
            const chain = nota.add_effect_rack_chain(fx);
            const index = nota.add_effect_rack_mapping({...fx,macro:1,chain,targetDevice:-2,paramIndex:0});
            const count = nota.set_macro_curve({...fx,macro:1,curve:"exp"});
            const ok = nota.set_mapping_range({...fx,index,rangeMin:0,rangeMax:2});
            nota.set_effect_rack_macro({...fx,macro:1,value:0.5});
            return [count,ok,nota.get_effect_rack(fx).chains[0].gain];
        }});
    "#,
        json!({}),
    );
    assert_eq!(edited.result, json!([1, true, 0.5]));
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    assert_eq!(session.rack_state(rack).unwrap().chains[0].gain, 0.5);
}

#[test]
fn reapplying_the_same_macro_value_realigns_manually_adjusted_targets() {
    let mut session = seed(json!([]));
    let edited = run(
        &mut session,
        r#"
        tool({can:'change',run(){
            const trackId = nota.add_instrument_track({kind:3});
            const chain = nota.add_rack_chain({trackId,instrumentKind:6});
            nota.add_macro_mapping({trackId,macro:0,chain,deviceIndex:-2,paramIndex:0});
            const knob = {trackId,macro:0,value:0.5};
            nota.set_macro(knob);
            nota.set_chain_mix({trackId,chain,field:'gain',value:0.25});
            nota.set_macro(knob);
            const deviceIndex = nota.add_device({trackId,kind:5});
            const fx = {trackId,deviceIndex};
            const insert = nota.add_effect_rack_chain(fx);
            nota.add_effect_rack_mapping({...fx,macro:0,chain:insert,targetDevice:-2,paramIndex:0});
            nota.set_effect_rack_macro({...fx,...knob});
            nota.set_effect_rack_chain_mix({...fx,chain:insert,field:'gain',value:0.25});
            nota.set_effect_rack_macro({...fx,...knob});
            return [nota.get_rack({trackId}).chains[0].gain,nota.get_effect_rack(fx).chains[0].gain];
        }});
    "#,
        json!({}),
    );
    assert_eq!(edited.result, json!([0.5, 0.5]));
    let track = session.track_id(0).unwrap();
    for family in [DeviceKind::Instrument, DeviceKind::Audio] {
        let rack = session.device_id(track, family, 0).unwrap();
        assert_eq!(session.rack_state(rack).unwrap().chains[0].gain, 0.5);
    }
}
