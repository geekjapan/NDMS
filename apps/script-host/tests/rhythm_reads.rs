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
use ndms_scripts::{Cancellation, Fingerprint, ScriptHost, StagedRun};
use ndms_session::{Command, ProjectSession, RhythmEdit};
use serde_json::json;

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

fn run(
    host: &ScriptHost,
    session: &ProjectSession,
    source: &str,
    cancel: &Cancellation,
) -> StagedRun {
    host.approve(Fingerprint::of(source).unwrap());
    let request = host.prepare(session, source, json!({})).unwrap();
    host.execute(request, cancel).unwrap()
}

const READ: &str = r#"
    tool({can:'read', run() {
        const trackId = nota.get_overview().tracks[0].id;
        return {
            macros: nota.get_rhythm_macros({trackId}),
            fx: nota.get_rhythm_voice_fx({trackId, voice:'0'}),
        };
    }});
"#;

#[test]
fn rhythm_queries_reflect_pending_macro_and_fx_edits_and_match_committed_values() {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let mut session = session();
    let cancel = Cancellation::default();
    let initial = run(&host, &session, READ, &cancel);
    let initial = host.commit(&mut session, initial, &cancel).unwrap().result;
    assert_eq!(initial["fx"], json!([]));
    assert_eq!(initial["macros"].as_array().unwrap().len(), 8);
    assert_eq!(
        initial["macros"][7],
        json!({"index":7,"name":"Macro 8","value":0,"targets":[]})
    );
    assert!(!session.can_undo());

    let source = r#"
        tool({can:'destroy', run() {
            const trackId = nota.get_overview().tracks[0].id;
            const macros = () => nota.get_rhythm_macros({trackId});
            const fx = () => nota.get_rhythm_voice_fx({trackId, voice:' BD '});
            nota.add_rhythm_voice_fx({trackId, voice:'kick', kind:4});
            nota.add_rhythm_voice_fx({trackId, voice:'kick', kind:4});
            const added = fx();
            nota.set_rhythm_voice_fx({
                trackId, voice:'kick', index:1, values:{gain:9}, bypassed:true
            });
            const configured = fx();
            const kitMapping = Number(nota.map_rhythm_macro({
                trackId, macro:1, voice:'kit', param:'volume'
            }));
            nota.map_rhythm_macro({
                trackId, macro:0, voice:'kick', param:'tune'
            });
            nota.set_rhythm_macro({trackId, macro:0, value:0.75, name:'Punch'});
            nota.map_rhythm_macro({
                trackId, macro:0, voice:'kick', device:1, param:'Gain', rangeMin:-4, rangeMax:8
            });
            const mapped = {macros:macros(), fx:fx()};
            nota.remove_rhythm_voice_fx({trackId, voice:'kick', index:0});
            nota.unmap_rhythm_macro({trackId, index:kitMapping});
            nota.set_rhythm_macro({trackId, macro:0, value:0.5});
            return {added, configured, mapped, pending:{macros:macros(), fx:fx()}};
        }});
    "#;
    let track = session.track_id(0).unwrap();
    let staged = run(&host, &session, source, &cancel);
    assert!(session.rhythm_voice_fx(track, 0).unwrap().is_empty());
    assert_eq!(staged.destructive_operations(), &["remove_rhythm_voice_fx"]);
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    let output = result.result;
    assert_eq!(output["added"].as_array().unwrap().len(), 2);
    let added = &output["added"][1];
    assert_eq!(added["index"], 1);
    assert_eq!(added["kind"], 4);
    assert_eq!(added["name"], "Utility");
    assert_eq!(added["bypassed"], false);
    assert_eq!(
        added["params"][0],
        json!({"name":"Gain","value":0,"min":-24,"max":24})
    );
    assert_eq!(output["configured"][1]["params"][0]["value"], 9.);
    assert_eq!(output["configured"][1]["bypassed"], true);
    assert_eq!(output["mapped"]["fx"][1]["params"][0]["value"], 5.);
    assert_eq!(
        output["mapped"]["macros"][1]["targets"][0]["target"],
        "volume"
    );
    assert_eq!(output["mapped"]["macros"][1]["targets"][0]["voice"], "kit");
    let pending = &output["pending"];
    assert_eq!(
        pending["macros"][0],
        json!({
            "index":0,"name":"Punch","value":0.5,"targets":[
                {"mapping":0,"voice":"Kick","target":"v0_tune","device":-1,"param":0,"rangeMin":0,"rangeMax":1},
                {"mapping":1,"voice":"Kick","target":"Utility › Gain","device":0,"param":0,"rangeMin":-4,"rangeMax":8}
            ]
        })
    );
    assert_eq!(pending["macros"][1]["targets"], json!([]));
    assert_eq!(pending["fx"].as_array().unwrap().len(), 1);
    assert_eq!(pending["fx"][0]["index"], 0);
    assert_eq!(pending["fx"][0]["params"][0]["value"], 2.);
    assert_eq!(pending["fx"][0]["bypassed"], true);
    assert!(!output.to_string().contains("synthetic-missing"));
    let persisted = run(&host, &session, READ, &cancel);
    assert_eq!(
        &host
            .commit(&mut session, persisted, &cancel)
            .unwrap()
            .result,
        pending
    );
    session.undo(session.stamp()).unwrap();
    let undone = run(&host, &session, READ, &cancel);
    assert_eq!(
        host.commit(&mut session, undone, &cancel).unwrap().result,
        initial
    );
    assert!(!session.can_undo());
}

#[test]
fn rhythm_reads_keep_binding_and_projection_guards() {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let mut session = session();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change', run() {
            const [rhythm, hosted, audio] = nota.get_overview().tracks;
            const macro = trackId => nota.get_rhythm_macros({trackId});
            const fx = (trackId, voice) => nota.get_rhythm_voice_fx({trackId, voice});
            const rejected = (op, call) => {
                try { call(); } catch (error) {
                    if (error.tool === op) return true;
                    throw error;
                }
                return false;
            };
            const queries = nota.list().filter(row =>
                row.name === 'get_rhythm_macros' || row.name === 'get_rhythm_voice_fx'
            );
            const bad = [
                rejected('get_rhythm_macros', () => macro(0)),
                rejected('get_rhythm_macros', () => macro(hosted.id)),
                rejected('get_rhythm_voice_fx', () => fx(audio.id, 'kick')),
                rejected('get_rhythm_voice_fx', () => fx(rhythm.id, '8')),
                rejected('get_rhythm_voice_fx', () => fx(rhythm.id, 0)),
                rejected('get_rhythm_macros', () => nota.get_rhythm_macros({
                    trackId:rhythm.id, unexpected:true
                })),
            ];
            nota.set_device_params({
                device:{track:rhythm.id, chain:'instrument'}, raw:[{id:'bank', value:1}]
            });
            bad.push(rejected('get_rhythm_macros', () => macro(rhythm.id)));
            bad.push(rejected('get_rhythm_voice_fx', () => fx(rhythm.id, 'kick')));
            return {
                bad, safety:queries.map(row => row.safety),
                required:nota.describe('get_rhythm_voice_fx').required,
            };
        }});
    "#;
    let result = run(&host, &session, source, &cancel);
    let result = host.commit(&mut session, result, &cancel).unwrap();
    assert_eq!(result.result["bad"], json!(vec![true; 8]));
    assert_eq!(result.result["safety"], json!(["read", "read"]));
    assert_eq!(result.result["required"], json!(["trackId", "voice"]));
}

#[test]
fn oversized_fx_projection_keeps_macros_and_insert_edits_available() {
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let mut session = session();
    let cancel = Cancellation::default();
    let track = session.track_id(0).unwrap();
    let inserts = [0, 1]
        .into_iter()
        .flat_map(|voice| {
            std::iter::repeat_n(
                Command::EditRhythm {
                    track,
                    edit: RhythmEdit::AddVoiceFx { voice, kind: 13 },
                },
                8,
            )
        })
        .collect::<Vec<_>>();
    session.apply(session.stamp(), &inserts).unwrap();
    let source = r#"
        tool({can:'change', run() {
            const trackId = nota.get_overview().tracks[0].id;
            let limited = false;
            try {
                nota.get_rhythm_voice_fx({trackId, voice:'kick'});
            } catch (error) {
                limited = error.tool === 'get_rhythm_voice_fx' && error.message.includes('snapshot limit');
            }
            nota.set_rhythm_voice_fx({trackId, voice:'kick', index:0, bypassed:true});
            return {limited, macroCount:nota.get_rhythm_macros({trackId}).length};
        }});
    "#;
    let staged = run(&host, &session, source, &cancel);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.result, json!({"limited":true,"macroCount":8}));
    assert!(session.rhythm_voice_fx(track, 0).unwrap()[0].bypassed);
}
