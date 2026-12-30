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

use std::path::Path;

use ndms_project::ProjectDocument;
use ndms_scripts::{
    Cancellation, Fingerprint, ScriptError, ScriptHost, StagedRun, read_nota_tool,
    review_session_script, validate_tool_patch,
};
use ndms_session::{Command, ProjectSession, RhythmEdit, SessionError};
use serde_json::json;

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn session() -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"instrument":{"kind":12}},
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

#[test]
fn read_program_copy_and_read_again_commit_the_same_steps_in_one_undo() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = session();
    let track = session.track_id(0).unwrap();
    let original = session.document().manifest().clone();
    let original_rhythm = session.rhythm_state(track).unwrap();
    let staged = execute(&host, &session, r#"
        tool({can:'change', run() {
            const trackId = nota.get_overview().tracks[0].id;
            const original = nota.get_rhythm({trackId, bank:-1});
            const catalog = nota.list().filter(tool => tool.name.includes('rhythm'));
            if (catalog.length !== 21 ||
                catalog.find(tool => tool.name === 'add_rhythm_kit_track').safety !== 'change' ||
                catalog.find(tool => tool.name === 'clear_rhythm_bank').safety !== 'destroy') {
                throw Error('unexpected Rhythm catalog');
            }
            if (Object.keys(original).sort().join() !== 'bank,currentBank,selectedVoice,voices' ||
                Object.keys(original.voices[0]).sort().join() !== 'index,name,pattern,steps') {
                throw Error('unexpected Rhythm snapshot fields');
            }
            nota.move_track({trackId, toIndex:2});
            nota.select_rhythm_bank({trackId, bank:1});
            const pattern = nota.set_rhythm_pattern({trackId, rows:{kick:'X...|x...|o...|....', ch:'--x- --x- --x- --x-'}});
            nota.set_rhythm_step({trackId, voice:0, step:12, on:true});
            nota.set_rhythm_step({trackId, voice:0, step:4, on:false});
            const dense = Array.from({length:16}, (_, index) => ({index, velocity:0.55, accent:false}));
            nota.set_rhythm_row({trackId, voice:7, onSteps:dense});
            const copy = nota.copy_rhythm_bank({trackId, from:1, to:3});
            nota.select_rhythm_bank({trackId, bank:3});
            nota.select_rhythm_voice({trackId, voice:7});
            nota.set_rhythm_step({trackId, voice:7, step:15, on:true, velocity:0.3, accent:true});
            return {pattern, copy, original, source:nota.get_rhythm({trackId, bank:1}), end:nota.get_rhythm({trackId})};
        }});
    "#, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert_eq!(session.rhythm_state(track).unwrap(), original_rhythm);

    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result["pattern"],
        "Closed Hat ..x...x...x...x. · Kick X...x...o......."
    );
    assert_eq!(result.result["copy"], "copied bank B to D");
    assert_eq!(
        result.result["original"]["voices"][0]["pattern"],
        "x...x...x...x..."
    );
    assert_eq!(result.result["end"]["currentBank"], 3);
    assert_eq!(result.result["end"]["selectedVoice"], 7);
    assert_eq!(result.result["source"]["bank"], 1);
    assert_eq!(
        result.result["end"]["voices"][0],
        json!({"index":0,"name":"Kick","pattern":"X.......o...x...","steps":[
            {"index":0,"velocity":0.902,"accent":true},
            {"index":8,"velocity":0.302,"accent":false},
            {"index":12,"velocity":0.702,"accent":false}
        ]})
    );
    assert_eq!(
        result.result["end"]["voices"][7]["steps"][15],
        json!({
            "index": 15, "velocity":0.302,"accent":true
        })
    );
    assert_eq!(
        result.result["source"]["voices"][7]["pattern"],
        "xxxxxxxxxxxxxxxx"
    );
    assert_eq!(
        result.result["end"]["voices"][7]["pattern"],
        "xxxxxxxxxxxxxxxX"
    );
    assert_eq!(session.track_id(2), Some(track));
    let state = session.rhythm_state(track).unwrap();
    assert_eq!(state.selected_voice, 7);
    assert_eq!(state.current_bank, 3);
    assert_eq!(state.banks[0], original_rhythm.banks[0]);
    assert_eq!(state.banks[1][0], state.banks[3][0]);
    assert_eq!(state.banks[1][4], state.banks[3][4]);
    assert!(state.banks[3][7][15].accent);
    assert!(!state.banks[1][7][15].accent);
    let next = execute(
        &host,
        &session,
        r#"
        tool({can:'read', run() {
            return nota.get_rhythm({trackId:nota.get_overview().tracks[2].id});
        }});
    "#,
        &cancel,
    )
    .unwrap();
    let reread = host.commit(&mut session, next, &cancel).unwrap();
    assert_eq!(reread.result, result.result["end"]);
    session.undo(reread.stamp).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert_eq!(session.rhythm_state(track).unwrap(), original_rhythm);
    assert!(!session.can_undo());
}

#[test]
fn invalid_or_unauthorized_edits_poison_the_batch_even_when_caught() {
    let host = host();
    let cancel = Cancellation::default();
    let session = session();
    let start = session.stamp();
    for (access, call) in [
        ("read", "nota.select_rhythm_bank({trackId, bank:1})"),
        ("change", "nota.clear_rhythm_bank({trackId, bank:0})"),
        (
            "change",
            "nota.set_rhythm_step({trackId, voice:0, step:16, on:true})",
        ),
        (
            "change",
            "nota.set_rhythm_step({trackId, voice:0, step:4, on:true, velocity:NaN})",
        ),
        (
            "change",
            "nota.set_rhythm_step({trackId, voice:0, step:4, on:1})",
        ),
        (
            "change",
            "nota.set_rhythm_step({trackId, voice:0, step:4, on:true, extra:0})",
        ),
        ("change", "nota.select_rhythm_voice({trackId, voice:8})"),
        ("change", "nota.copy_rhythm_bank({trackId, from:2, to:2})"),
        (
            "change",
            "nota.set_rhythm_pattern({trackId, rows:{kick:'X...............', bd:'x...............'}})",
        ),
        (
            "change",
            "nota.set_rhythm_pattern({trackId, rows:{kick:'X...............', tom:'q'}})",
        ),
        (
            "change",
            "nota.set_rhythm_row({trackId, voice:5, onSteps:[{index:1,velocity:0.5,accent:false},{index:1,velocity:0.5,accent:true}]})",
        ),
        (
            "change",
            "nota.set_rhythm_row({trackId, voice:5, onSteps:[{index:1,velocity:0.5,accent:false,extra:1}]})",
        ),
        (
            "change",
            "nota.select_rhythm_bank({trackId:tracks[1].id, bank:0})",
        ),
        (
            "change",
            "nota.select_rhythm_bank({trackId:tracks[2].id, bank:0})",
        ),
    ] {
        let first = if access == "read" {
            ""
        } else {
            "nota.select_rhythm_voice({trackId, voice:3});"
        };
        let source = format!(
            r#"
            tool({{can:'{access}', run() {{
                const tracks = nota.get_overview().tracks, trackId = tracks[0].id;
                {first}
                try {{ {call}; }} catch (error) {{ if (error.name !== 'NotaError') throw error; }}
                return 'caught';
            }}}});
        "#
        );
        assert!(
            matches!(
                execute(&host, &session, &source, &cancel),
                Err(ScriptError::Rejected(_))
            ),
            "{call}"
        );
        assert_eq!(session.stamp(), start);
        assert!(!session.can_undo());
    }
}

#[test]
fn clear_requires_confirmation_and_is_atomic_under_cancel_or_stale_stamp() {
    let host = host();
    let mut session = session();
    let track = session.track_id(0).unwrap();
    let original = session.rhythm_state(track).unwrap();
    let source = r#"
        tool({can:'destroy', run() {
            const trackId = nota.get_overview().tracks[0].id;
            nota.copy_rhythm_bank({trackId, from:0, to:1});
            nota.clear_rhythm_bank({trackId, bank:0});
            nota.select_rhythm_bank({trackId, bank:1});
            nota.clear_rhythm_voice({trackId, voice:0});
            return nota.get_rhythm({trackId});
        }});
    "#;
    let cancel = Cancellation::default();
    let staged = execute(&host, &session, source, &cancel).unwrap();
    assert_eq!(
        staged.destructive_operations(),
        &["clear_rhythm_bank", "clear_rhythm_voice"]
    );
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Input(_))
    ));
    let staged = execute(&host, &session, source, &cancel).unwrap();
    cancel.cancel();
    assert!(matches!(
        host.commit_with_destroy_confirmation(&mut session, staged, &cancel),
        Err(ScriptError::Cancelled)
    ));
    assert_eq!(session.rhythm_state(track).unwrap(), original);
    assert!(!session.can_undo());

    let cancel = Cancellation::default();
    let staged = execute(&host, &session, source, &cancel).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::EditRhythm {
                track,
                edit: RhythmEdit::SelectVoice { voice: 1 },
            }],
        )
        .unwrap();
    let intervening = session.rhythm_state(track).unwrap();
    assert!(matches!(
        host.commit_with_destroy_confirmation(&mut session, staged, &cancel),
        Err(ScriptError::Session(SessionError::Stale { .. }))
    ));
    assert_eq!(session.rhythm_state(track).unwrap(), intervening);
    session.undo(session.stamp()).unwrap();

    let staged = execute(&host, &session, source, &cancel).unwrap();
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    let cleared = session.rhythm_state(track).unwrap();
    assert!(
        cleared.banks[0]
            .iter()
            .flatten()
            .all(|step| !step.on && !step.accent)
    );
    assert!(
        cleared.banks[1][0]
            .iter()
            .all(|step| !step.on && !step.accent)
    );
    assert_eq!(cleared.banks[1][4], original.banks[0][4]);
    assert_eq!(
        cleared.banks[0][0][0].velocity,
        original.banks[0][0][0].velocity
    );
    assert_eq!(result.result["voices"][0]["pattern"], "................");
    session.undo(result.stamp).unwrap();
    assert_eq!(session.rhythm_state(track).unwrap(), original);
    assert!(!session.can_undo());
}

#[test]
fn patch_uses_the_same_defaults_and_rejects_listener_edits() {
    let mut patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[
            {"id":"event","type":"event.run"},
            {"id":"rhythm","type":"op.add_instrument_track","params":{"kind":12}},
            {"id":"step","type":"op.set_rhythm_step","params":{"voice":0,"step":1,"on":true}},
            {"id":"read","type":"op.get_rhythm"}
        ],
        "wires":[
            {"from":"event.fired","to":"rhythm.run"},
            {"from":"rhythm.done","to":"step.run"},
            {"from":"rhythm.result","to":"step.trackId"},
            {"from":"step.done","to":"read.run"},
            {"from":"rhythm.result","to":"read.trackId"}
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
    assert!(matches!(
        host.prepare_imported(&session, &imported, json!({})),
        Err(ScriptError::Unapproved(_))
    ));
    host.approve(imported.fingerprint());
    let run = host
        .prepare_imported(&session, &imported, json!({}))
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let track = session.track_id(0).unwrap();
    let state = session.rhythm_state(track).unwrap();
    assert!(state.banks[0][0][0].on && state.banks[0][0][1].on);
    assert_eq!(state.banks[0][0][1].velocity, 179. / 255.);
    assert!(!state.banks[0][0][1].accent);
    session.undo(result.stamp).unwrap();
    assert!(session.track_id(0).is_none());

    patch["blocks"][2]["params"]["unexpected"] = json!(0);
    assert!(matches!(
        validate_tool_patch(&patch.to_string()),
        Err(ScriptError::Rejected(_))
    ));
    patch["blocks"] = json!([
        {"id":"event","type":"event.beat"},
        {"id":"step","type":"op.set_rhythm_step","params":{"trackId":1,"voice":0,"step":1,"on":true}}
    ]);
    patch["wires"] = json!([{"from":"event.fired","to":"step.run"}]);
    assert!(matches!(validate_tool_patch(&patch.to_string()),
        Err(ScriptError::Rejected(reason)) if reason.contains("Rhythm edits require an On run block")));
}

#[test]
fn listener_reads_but_cannot_stage_rhythm_edits() {
    let host = host();
    let original = session();
    let id = "00000000-0000-4000-8000-000000000001";
    let filename = format!("scripting/{id}.js");
    let source = br#"
        on('beat', () => log(nota.get_rhythm({trackId:nota.get_overview().tracks[0].id}).currentBank));
        on('bar', () => {
            try {
                nota.select_rhythm_bank({trackId:nota.get_overview().tracks[0].id, bank:3});
            } catch (error) {
                if (error.tool !== 'select_rhythm_bank') throw error;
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
    let mut session = ProjectSession::new(document);
    let track = session.track_id(0).unwrap();
    let review = review_session_script(&session, 0).unwrap();
    host.approve(review.fingerprint());
    let cancel = Cancellation::default();
    let inspect = host.prepare_bundle_inspection(&session, &review).unwrap();
    let inspection = host
        .finish_inspection(host.execute(inspect, &cancel).unwrap(), &cancel)
        .unwrap();
    let mut listener = host
        .start_listeners(&session, &review, &inspection)
        .unwrap();
    let output = common::in_time(|| {
        let beat = listener
            .prepare_event(&host, &session, "beat", json!({"beat":1}))
            .unwrap()
            .unwrap();
        host.execute(beat, listener.cancellation())
    })
    .unwrap();
    let result = listener.apply_event(&host, &mut session, output).unwrap();
    assert_eq!(result.log, ["0"]);

    assert!(matches!(
        common::in_time(|| {
            let bar = listener
                .prepare_event(&host, &session, "bar", json!({"bar":1}))
                .unwrap()
                .unwrap();
            host.execute(bar, listener.cancellation())
        }),
        Err(ScriptError::Rejected(_))
    ));
    assert_eq!(session.rhythm_state(track).unwrap().current_bank, 0);
    assert!(!session.can_undo());
    listener.stop();
    assert!(listener.preview(&session).is_none());
}

#[test]
fn mixing_raw_bank_parameters_and_pattern_edits_cannot_target_a_stale_bank() {
    let host = host();
    let cancel = Cancellation::default();
    let session = session();
    let start = session.stamp();
    for (edits, expected) in [
        (
            "raw(); nota.set_rhythm_step({trackId, voice:0, step:0, on:true});",
            "Rhythm pattern access needs a new script run after instrument parameter edits",
        ),
        (
            "nota.select_rhythm_bank({trackId, bank:2}); raw();",
            "invalid built-in device parameter edit",
        ),
    ] {
        let source = format!(
            r#"
            tool({{can:'change', run() {{
                const trackId = nota.get_overview().tracks[0].id;
                const raw = () => nota.set_device_params({{
                    device:{{track:trackId, chain:'instrument'}}, raw:[{{id:'bank', value:1}}]
                }});
                {edits}
            }}}});
        "#
        );
        assert!(
            matches!(
                execute(&host, &session, &source, &cancel),
                Err(ScriptError::Rejected(reason)) if reason == expected
            ),
            "{edits}"
        );
        assert_eq!(session.stamp(), start);
        assert!(!session.can_undo());
    }
}
