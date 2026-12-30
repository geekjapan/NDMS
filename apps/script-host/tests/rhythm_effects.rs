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

mod common;
mod refused;

use refused::refused;
use std::path::Path;

use ndms_project::ProjectDocument;
use ndms_scripts::{
    Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun, read_nota_tool,
    review_session_script, validate_tool_patch,
};
use ndms_session::ProjectSession;
use serde_json::json;

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn session() -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"instrument":{"kind":12,"voiceSamples":[
            {"voice":0,"sample":"samples/synthetic-missing.wav","synth":false}
        ]}},
        {"type":1,"instrument":{"kind":12,"pluginId":"synthetic.hosted"}},
        {"type":0}
    ]);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

fn execute(
    host: &ScriptHost,
    session: &ProjectSession,
    source: &str,
    cancel: &Cancellation,
) -> Result<StagedRun, ScriptError> {
    host.approve(Fingerprint::of(source).unwrap());
    let run = host.prepare(session, source, json!({})).unwrap();
    host.execute(run, cancel)
}

/// RhythmMachine.cpp:310-324 removes the mappings that target the removed effect.
#[test]
fn removing_a_mapped_effect_takes_its_mapping_and_undoes_in_one_step() {
    let host = host();
    let mut session = session();
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'destroy', run() {
            const trackId = nota.get_overview().tracks[0].id;
            nota.add_rhythm_voice_fx({trackId, voice:'kick', kind:4});
            nota.add_rhythm_voice_fx({trackId, voice:'kick', kind:4});
            for (const device of [0, 1])
                nota.map_rhythm_macro({trackId, macro:0, voice:'kick', param:'Gain', device});
            return nota.remove_rhythm_voice_fx({trackId, voice:'kick', index:0});
        }});
    "#;
    let staged = execute(&host, &session, source, &cancel).unwrap();
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(result.result, true);
    assert_eq!(session.rhythm_voice_fx(track, 0).unwrap().len(), 1);
    let targets = &session.rhythm_macros(track).unwrap()[0].targets;
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].device, 0);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn controls_and_pattern_replay_in_one_undo_with_shifted_fx_and_mapping_indices() {
    let host = host();
    let mut session = session();
    let track = session.track_id(0).unwrap();
    let before = session.document().manifest().clone();
    let before_state = session.rhythm_state(track).unwrap();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'destroy', run() {
            const trackId = nota.get_overview().tracks[0].id;
            nota.move_track({trackId, toIndex:2});
            nota.select_rhythm_bank({trackId, bank:2});
            nota.set_rhythm_step({trackId, voice:0, step:1, on:true});
            const fx = nota.add_rhythm_voice_fx({trackId, voice:'kick', kind:4});
            const second = nota.add_rhythm_voice_fx({trackId, voice:'bd', kind:4});
            const firstMap = nota.map_rhythm_macro({trackId, macro:1, voice:'kit', param:'volume'});
            const effectMap = nota.map_rhythm_macro({
                trackId, macro:0, voice:'kick', device:second, param:'Gain', rangeMin:0, rangeMax:8
            });
            const removed = nota.remove_rhythm_voice_fx({trackId, voice:'kick', index:fx});
            const remaining = nota.set_rhythm_voice_fx({
                trackId, voice:'kick', index:0, values:{gain:9}, bypassed:true
            });
            const unmap = nota.unmap_rhythm_macro({trackId, index:Number(firstMap)});
            const mapped = nota.set_rhythm_macro({trackId, macro:0, value:0.5, name:'Punch'});
            const sampleVoice = nota.set_rhythm_voice({trackId, voice:'kick', reverse:true, tune:null});
            nota.set_rhythm_voice_source({trackId, voice:0, source:'synth'});
            const perform = nota.set_rhythm_perform({trackId, swing:0.25, bankSwitch:'pattern'});
            const voice = nota.set_rhythm_voice({trackId, voice:'kick', tune:0.3, semitones:6});
            return {fx, second, firstMap, effectMap, removed, remaining, unmap, mapped, sampleVoice, perform, voice};
        }});
    "#;
    let staged = execute(&host, &session, source, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(staged.destructive_operations(), &["remove_rhythm_voice_fx"]);
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Input(_))
    ));
    let staged = execute(&host, &session, source, &cancel).unwrap();
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(result.result["fx"], 0);
    assert_eq!(result.result["second"], 1);
    assert_eq!(result.result["firstMap"], "0");
    assert_eq!(result.result["effectMap"], "1");
    assert_eq!(result.result["removed"], true);
    assert_eq!(result.result["remaining"], "Utility: gain = 9 · bypassed");
    assert_eq!(result.result["unmap"], 1);
    assert_eq!(result.result["mapped"], "Punch");
    let sample_voice = result.result["sampleVoice"].as_str().unwrap();
    assert!(sample_voice.contains("sample —") && sample_voice.contains("reversed"));
    assert!(!sample_voice.contains("synthetic-missing"));
    let performance = result.result["perform"].as_str().unwrap();
    assert!(performance.contains("swing 25%") && performance.ends_with("bank switch pattern"));
    assert!(performance.contains("volume 0%"));
    let voice = result.result["voice"].as_str().unwrap();
    assert!(voice.contains("tune 75%") && voice.ends_with("steps 2"));
    assert_eq!(session.track_id(2), Some(track));
    let fx = session.rhythm_voice_fx(track, 0).unwrap();
    assert_eq!(fx.len(), 1);
    assert!(fx[0].bypassed);
    assert_eq!(fx[0].parameters[0], 4.);
    let macros = session.rhythm_macros(track).unwrap();
    assert!(macros[1].targets.is_empty());
    assert_eq!(macros[0].name, "Punch");
    assert_eq!(macros[0].value, 0.5);
    assert_eq!(macros[0].targets[0].mapping, 0);
    assert_eq!(macros[0].targets[0].device, 0);
    let state = session.rhythm_state(track).unwrap();
    assert_eq!(state.current_bank, 2);
    assert!(state.banks[2][0][1].on);
    assert!(before_state.sample_sources[0]);
    assert!(!state.sample_sources[0]);
    assert_eq!(state.parameters[59], 0.);
    assert_eq!(state.parameters[0], 0.75);
    assert_eq!(state.parameters[56], 0.25);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.rhythm_state(track).unwrap(), before_state);
    assert!(session.rhythm_voice_fx(track, 0).unwrap().is_empty());
    assert!(!session.can_undo());
}

#[test]
fn invalid_controls_reject_the_entire_batch() {
    let host = host();
    let session = session();
    let cancel = Cancellation::default();
    let stamp = session.stamp();
    for (can, call) in [
        (
            "read",
            "nota.set_rhythm_macro({trackId, macro:0, value:0.75})",
        ),
        (
            "change",
            "nota.remove_rhythm_voice_fx({trackId, voice:'kick', index:0})",
        ),
        (
            "change",
            "nota.set_rhythm_voice_source({trackId, voice:0, source:'sample'})",
        ),
        (
            "change",
            "nota.set_rhythm_voice_source({trackId, voice:0, source:'synth', path:'unused'})",
        ),
        (
            "change",
            "nota.set_rhythm_voice({trackId, voice:'kick', tune:Infinity, reverse:true})",
        ),
        (
            "change",
            "nota.set_rhythm_voice({trackId, voice:null, tune:0.1})",
        ),
        (
            "change",
            "nota.set_rhythm_macro({trackId, macro:0, value:NaN})",
        ),
        ("change", "nota.set_rhythm_macro({trackId, macro:8})"),
        (
            "change",
            "nota.set_rhythm_macro({trackId, macro:0, name:'123456789012345678901234567890123'})",
        ),
        (
            "change",
            "nota.set_rhythm_voice({trackId, voice:0, level:0.5})",
        ),
        (
            "change",
            "nota.set_rhythm_perform({trackId, swing:0.5, bankSwitch:'later'})",
        ),
        (
            "change",
            "nota.set_rhythm_perform({trackId:tracks[1].id, swing:0.5})",
        ),
        (
            "change",
            "nota.set_rhythm_perform({trackId:tracks[2].id, swing:0.5})",
        ),
        (
            "change",
            "nota.add_rhythm_voice_fx({trackId, voice:'kick', kind:12345})",
        ),
        (
            "change",
            "nota.set_rhythm_voice_fx({trackId, voice:'kick', index:0, values:{Gain:1,gain:2}})",
        ),
        (
            "change",
            "nota.set_rhythm_voice_fx({trackId, voice:'kick', index:0, values:{Gain:'2'}})",
        ),
        (
            "change",
            "nota.map_rhythm_macro({trackId, macro:0, voice:'kick', param:'decay', rangeMax:2})",
        ),
        (
            "change",
            "nota.map_rhythm_macro({trackId, macro:0, voice:'kick', param:'decay', device:-2})",
        ),
        (
            "destroy",
            "nota.map_rhythm_macro({trackId, macro:0, voice:'kick', param:'Gain', device:0}); nota.remove_rhythm_voice_fx({trackId, voice:'kick', index:1})",
        ),
    ] {
        let setup = if can == "read" {
            ""
        } else {
            "nota.set_rhythm_step({trackId, voice:0, step:1, on:true}); nota.add_rhythm_voice_fx({trackId, voice:'kick', kind:4});"
        };
        let source = format!(
            r#"
            tool({{can:'{can}', run() {{
                const tracks = nota.get_overview().tracks, trackId = tracks[0].id;
                {setup}
                try {{ {call}; }} catch (error) {{ if (error.name !== 'NotaError') throw error; }}
                return 'caught';
            }}}});
            "#
        );
        refused(&source, |source| execute(&host, &session, source, &cancel));
        assert_eq!(session.stamp(), stamp, "{call}");
        assert!(!session.can_undo());
    }
}

#[test]
fn imported_patch_uses_optional_inputs_and_blocks_timed_rhythm_controls() {
    let mut patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[
            {"id":"event","type":"event.run"},
            {"id":"rhythm","type":"op.add_instrument_track","params":{"kind":12}},
            {"id":"perform","type":"op.set_rhythm_perform","params":{"swing":0.375}}
        ],
        "wires":[
            {"from":"event.fired","to":"rhythm.run"},
            {"from":"rhythm.done","to":"perform.run"},
            {"from":"rhythm.result","to":"perform.trackId"}
        ]
    });
    let imported = read_nota_tool(
        &json!({
            "format":"nota.tool","formatVersion":1,"kind":"toolPatch",
            "id":"00000000-0000-4000-8000-000000000001","source":patch.to_string()
        })
        .to_string(),
    )
    .unwrap();
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let cancel = Cancellation::default();
    host.approve(imported.fingerprint());
    let run = host
        .prepare_imported(&session, &imported, json!({}))
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let track = session.track_id(0).unwrap();
    assert_eq!(session.rhythm_state(track).unwrap().parameters[56], 0.375);
    session.undo(result.stamp).unwrap();
    assert!(session.track_id(0).is_none());

    patch["blocks"] = json!([
        {"id":"event","type":"event.beat"},
        {"id":"perform","type":"op.set_rhythm_perform","params":{"trackId":1,"swing":0.375}}
    ]);
    patch["wires"] = json!([{"from":"event.fired","to":"perform.run"}]);
    assert!(matches!(
        validate_tool_patch(&patch.to_string()),
        Err(ScriptError::Rejected(reason)) if reason.contains("Rhythm edits require an On run block")
    ));
}

#[test]
fn listener_cannot_edit_rhythm_controls_even_when_it_catches_the_error() {
    let host = host();
    let original = session();
    let id = "00000000-0000-4000-8000-000000000001";
    let filename = format!("scripting/{id}.js");
    let source = br#"
        on('beat', () => {
            try {
                nota.set_rhythm_macro({trackId:nota.get_overview().tracks[0].id, macro:0, value:1});
            } catch (error) {
                if (error.tool !== 'set_rhythm_macro') throw error;
            }
        });
    "#;
    let mut manifest = original.document().manifest().clone();
    manifest["scripting"] = json!({"items":[
        {"kind":"script","id":id,"file":filename,"name":"Synthetic","enabled":true}
    ]});
    let document = original
        .document()
        .with_manifest(manifest)
        .unwrap()
        .with_script_sidecar(&filename, source)
        .unwrap();
    let session = ProjectSession::new(document);
    let review = review_session_script(&session, 0).unwrap();
    host.approve(review.fingerprint());
    let cancel = Cancellation::default();
    let inspect = host.prepare_bundle_inspection(&session, &review).unwrap();
    let inspection = host
        .finish_inspection(host.execute(inspect, &cancel).unwrap(), &cancel)
        .unwrap();
    let listener = host
        .start_listeners(&session, &review, &inspection)
        .unwrap();
    assert!(matches!(
        common::in_time(|| {
            let beat = listener
                .prepare_event(&host, &session, "beat", json!({"beat":1}))
                .unwrap()
                .unwrap();
            host.execute(beat, listener.cancellation())
        }),
        Err(ScriptError::Rejected(_))
    ));
    assert_eq!(
        session.rhythm_macros(session.track_id(0).unwrap()).unwrap()[0].value,
        0.
    );
    assert!(!session.can_undo());
}
