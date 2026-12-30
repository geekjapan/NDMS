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
use std::sync::Arc;

use common::in_time;
use ndms_project::ProjectDocument;
use ndms_scripts::{
    BundleScript, CallableTool, Cancellation, ScriptError, ScriptHost, preview_tool_patch,
    preview_tool_patch_with_tools, review_session_script, validate_reviewable_tool_patch,
};
use ndms_session::{Command, ProjectSession, ScriptAsset, ScriptAssetKind};
use serde_json::json;

const SET_TEMPO: &str = r#"export default tool({
    name: "Set Tempo",
    params: { bpm: int(20, 200, 125) },
    run({ bpm }) {
        if (typeof callerSecret !== "undefined" || nota.read_user_tool || nota.list_versions ||
            nota.draft_user_tool || nota.draft_tool_patch || nota.undo || nota.redo ||
            nota.play || nota.stop || nota.seek ||
            nota.list().some(t => t.name === "draft_user_tool" || t.name === "draft_tool_patch")) {
            throw new Error("ambient caller state");
        }
        const before = nota.get_transport().bpm;
        nota.set_tempo({ bpm });
        return { before, after: nota.get_transport().bpm };
    }
});"#;

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn put(
    session: &mut ProjectSession,
    n: usize,
    kind: ScriptAssetKind,
    source: &str,
) -> BundleScript {
    session
        .apply(
            session.stamp(),
            &[Command::PutScript {
                asset: ScriptAsset {
                    id: format!("00000000-0000-4000-8000-{n:012}"),
                    kind,
                    name: format!("Synthetic tool {n}"),
                    source: source.into(),
                    version: 1,
                    enabled: true,
                    author: None,
                    description: None,
                },
            }],
        )
        .unwrap();
    review_session_script(session, n - 1).unwrap()
}

fn grant(host: &ScriptHost, session: &ProjectSession, bundle: &BundleScript) -> Arc<CallableTool> {
    host.approve(bundle.fingerprint());
    let cancel = Cancellation::default();
    let run = host.prepare_bundle_inspection(session, bundle).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let inspection = host.finish_inspection(staged, &cancel).unwrap();
    host.callable_tool(session, bundle, inspection.tool.as_ref().unwrap())
        .unwrap()
}

#[test]
fn published_tool_catalog_describes_units_and_returns_ok_for_no_result() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let host = host();
    let tool = put(
        &mut session,
        1,
        ScriptAssetKind::Tool,
        r#"
        tool({name:"Wait", description:"Wait time...", can:"read",
              params:{delay:ms(0,100), wet:percent(), gain:percent().describe("Mix")}, run(){}});
    "#,
    );
    let caller = put(
        &mut session,
        2,
        ScriptAssetKind::Tool,
        r#"
        tool({can:"read", run(){
            const p = nota.describe("user_wait").properties;
            return [nota.list().find(t=>t.name==="user_wait"),p.delay.description,
                    p.wet.description,p.gain.description,nota.user_wait()];
        }});
    "#,
    );
    let tools = [grant(&host, &session, &tool)];
    host.approve(caller.fingerprint());
    let cancel = Cancellation::default();
    let run = host
        .prepare_bundle_with_tools(&session, &caller, json!({}), &tools)
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!([
            {"name":"user_wait","description":"Wait time. (User tool)","safety":"read"},
            "Milliseconds","Percent","Mix","ok"
        ])
    );
}

#[test]
fn callable_budget_counts_json_escaping_and_leaves_a_working_catalog() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let host = host();
    let mut tools = Vec::new();
    let mut rejected = false;
    for n in 1..=8 {
        let source = format!(
            "/*{}*/{}",
            "\\".repeat(240 * 1024),
            SET_TEMPO.replace("Set Tempo", &format!("Tempo {n}"))
        );
        let bundle = put(&mut session, n, ScriptAssetKind::Tool, &source);
        let mut proposed = tools.clone();
        proposed.push(grant(&host, &session, &bundle));
        match host.check_callable_tools(&session, &bundle, &proposed) {
            Ok(()) => tools = proposed,
            Err(ScriptError::Input(reason)) if reason.contains("request budget") => {
                rejected = true;
                break;
            }
            Err(error) => panic!("{error}"),
        }
    }
    assert!(rejected && !tools.is_empty());
    let index = tools.len() + 2;
    let source = format!("/*{}*/{SET_TEMPO}", "\x01".repeat(252 * 1024));
    let caller = put(&mut session, index, ScriptAssetKind::Tool, &source);
    host.approve(caller.fingerprint());
    let run = host
        .prepare_bundle_with_tools(&session, &caller, json!({}), &tools)
        .unwrap();
    host.execute(run, &Cancellation::default()).unwrap();
}

fn bpm(session: &ProjectSession) -> f64 {
    session.document().manifest()["transport"]["bpm"]
        .as_f64()
        .unwrap_or(120.0)
}

#[test]
fn javascript_calls_share_staged_edits_and_one_undo_step() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let target = put(&mut session, 1, ScriptAssetKind::Tool, SET_TEMPO);
    let caller = put(
        &mut session,
        2,
        ScriptAssetKind::Tool,
        r#"globalThis.callerSecret = true;
        tool({ name: "Caller", run() {
            const schema = nota.describe("user_set_tempo");
            if (schema.properties.bpm.maximum !== 200 ||
                !nota.list().some(item => item.name === "user_set_tempo" && item.safety === "change")) {
                throw new Error("missing tool metadata");
            }
            nota.set_tempo({bpm: 130});
            const first = nota.user_set_tempo({bpm: 141});
            const second = nota.user_set_tempo();
            return [first, second, nota.user_read_tempo()];
        }});"#,
    );
    let reader = put(
        &mut session,
        3,
        ScriptAssetKind::Tool,
        "tool({name:'Read Tempo',can:'read',run(){return nota.get_transport().bpm;}});",
    );
    let caller_host = host();
    let target_host = host();
    let tools = [
        grant(&target_host, &session, &target),
        grant(&target_host, &session, &reader),
    ];
    let caller_grant = grant(&caller_host, &session, &caller);
    let cancel = Cancellation::default();
    let initial = bpm(&session);
    for published in [false, true] {
        let run = if published {
            caller_host.prepare_published_tool_with_tools(
                &session,
                &caller,
                caller_grant.declaration(),
                json!({}),
                &tools,
            )
        } else {
            caller_host.prepare_bundle_with_tools(&session, &caller, json!({}), &tools)
        }
        .unwrap();
        let run = if published {
            run
        } else {
            run.with_tool_drafts()
                .unwrap()
                .with_history_actions(&session)
                .unwrap()
        };
        let staged = caller_host.execute(run, &cancel).unwrap();
        assert_eq!(bpm(&session), initial);
        let result = caller_host.commit(&mut session, staged, &cancel).unwrap();
        assert_eq!(
            result.result,
            json!([{"before":130,"after":141}, {"before":141,"after":125}, 125])
        );
        assert_eq!(bpm(&session), 125.0);
        session.undo(session.stamp()).unwrap();
        assert_eq!(bpm(&session), initial);
    }
}

#[test]
fn patch_calls_use_wired_arguments_and_produce_a_result() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let target = put(&mut session, 1, ScriptAssetKind::Tool, SET_TEMPO);
    let patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "meta":{"name":"  Wired tempo  "},
        "blocks":[
            {"id":"start","type":"event.run"},
            {"id":"tempo","type":"value.number","params":{"value":147}},
            {"id":"call","type":"user.set_tempo"},
            {"id":"result","type":"value.get","params":{"path":"after"}},
            {"id":"log","type":"logic.print"}
        ],
        "wires":[
            {"from":"start.fired","to":"call.run"},
            {"from":"tempo.out","to":"call.bpm"},
            {"from":"call.done","to":"log.run"},
            {"from":"call.result","to":"result.from"},
            {"from":"result.out","to":"log.value"}
        ]
    });
    let source = patch.to_string();
    let caller_host = host();
    let target_host = host();
    let tool = grant(&target_host, &session, &target);
    let tools = std::slice::from_ref(&tool);
    let caller = put(&mut session, 2, ScriptAssetKind::ToolPatch, &source);
    caller_host.approve(caller.fingerprint());
    assert!(
        caller_host
            .prepare_bundle(&session, &caller, json!({}))
            .is_err()
    );
    assert_eq!(
        validate_reviewable_tool_patch(&source).unwrap(),
        "Wired tempo"
    );

    let mut invalid = patch.clone();
    invalid["wires"][1]["to"] = json!("call.unknown");
    assert!(preview_tool_patch_with_tools(&invalid.to_string(), tools).is_err());

    let mut wrong_type = patch.clone();
    wrong_type["blocks"][1]["type"] = json!("value.text");
    wrong_type["blocks"][1]["params"]["value"] = json!("147");
    let error = preview_tool_patch_with_tools(&wrong_type.to_string(), tools).unwrap_err();
    assert!(error.to_string().contains("this input needs a number"));

    let mut too_early = patch;
    too_early["wires"][2]["from"] = json!("start.fired");
    too_early["wires"].as_array_mut().unwrap().swap(0, 2);
    let error = preview_tool_patch_with_tools(&too_early.to_string(), tools).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("result is used before this block runs")
    );

    let cancel = Cancellation::default();
    let run = caller_host
        .prepare_bundle_with_tools(&session, &caller, json!({}), tools)
        .unwrap();
    let staged = caller_host.execute(run, &cancel).unwrap();
    let result = caller_host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.log, ["147"]);
    assert_eq!(bpm(&session), 147.0);
}

#[test]
fn mixed_patch_watches_and_runs_with_revocable_user_tool_grant() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let host = host();
    let target = put(&mut session, 1, ScriptAssetKind::Tool, SET_TEMPO);
    let tool = grant(&host, &session, &target);
    let tools = std::slice::from_ref(&tool);
    let patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[
            {"id":"start","type":"event.run"},
            {"id":"beat","type":"event.beat"},
            {"id":"call","type":"user.set_tempo","params":{"bpm":147}},
            {"id":"tempo","type":"user.set_tempo","params":{"bpm":132}}
        ],
        "wires":[
            {"from":"start.fired","to":"call.run"},
            {"from":"beat.fired","to":"tempo.run"}
        ]
    });
    let review = put(
        &mut session,
        2,
        ScriptAssetKind::ToolPatch,
        &patch.to_string(),
    );
    assert!(preview_tool_patch(&patch.to_string()).is_err());

    host.approve(review.fingerprint());
    let cancel = Cancellation::default();
    let run = host
        .prepare_bundle_with_tools(&session, &review, json!({}), tools)
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(bpm(&session), 147.0);

    let run = host
        .prepare_bundle_inspection_with_tools(&session, &review, tools)
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let inspection = host.finish_inspection(staged, &cancel).unwrap();
    let mut watch = host
        .start_listeners(&session, &review, &inspection)
        .unwrap();
    let staged = in_time(|| {
        let run = watch
            .prepare_event(&host, &session, "beat", json!({"beat":1}))
            .unwrap()
            .unwrap();
        host.execute(run, watch.cancellation())
    })
    .unwrap();
    watch.apply_event(&host, &mut session, staged).unwrap();
    assert_eq!(
        watch.preview(&session).unwrap().manifest()["transport"]["bpm"],
        132.0
    );
    watch.stop();
    assert!(watch.preview(&session).is_none());
    assert_eq!(bpm(&session), 147.0);
    assert!(matches!(
        watch.prepare_event(&host, &session, "beat", json!({"beat":2})),
        Err(ScriptError::Cancelled)
    ));

    let mut watch = host
        .start_listeners(&session, &review, &inspection)
        .unwrap();
    let staged = in_time(|| {
        let run = watch
            .prepare_event(&host, &session, "beat", json!({"beat":3}))
            .unwrap()
            .unwrap();
        host.execute(run, watch.cancellation())
    })
    .unwrap();
    host.revoke(target.fingerprint());
    assert!(matches!(
        watch.apply_event(&host, &mut session, staged),
        Err(ScriptError::Revoked(fingerprint)) if fingerprint == target.fingerprint()
    ));
    assert!(matches!(
        host.prepare_bundle_with_tools(&session, &review, json!({}), tools),
        Err(ScriptError::Revoked(fingerprint)) if fingerprint == target.fingerprint()
    ));
    assert_eq!(bpm(&session), 147.0);
}

fn watch_with_tools(
    host: &ScriptHost,
    session: &ProjectSession,
    review: &BundleScript,
    tools: &[Arc<CallableTool>],
) -> ndms_scripts::ListenerSession {
    host.approve(review.fingerprint());
    let cancel = Cancellation::default();
    let run = host
        .prepare_bundle_inspection_with_tools(session, review, tools)
        .unwrap();
    let inspection = host
        .finish_inspection(host.execute(run, &cancel).unwrap(), &cancel)
        .unwrap();
    host.start_listeners(session, review, &inspection).unwrap()
}

#[test]
fn listener_uses_only_inspected_grants_and_withdrawal_cancels_pending_edits() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let host = host();
    let writer = put(&mut session, 1, ScriptAssetKind::Tool, SET_TEMPO);
    let reader = put(
        &mut session,
        2,
        ScriptAssetKind::Tool,
        "tool({name:'Read Tempo',can:'read',run(){return nota.get_transport().bpm;}});",
    );
    let caller = put(
        &mut session,
        3,
        ScriptAssetKind::Script,
        r#"
        on('beat', ({beat}) => {
            if (!nota.user_set_tempo) return log("private");
            log(nota.describe('user_set_tempo').properties.bpm.maximum);
            nota.user_set_tempo({bpm:120+beat});
            log(nota.user_read_tempo());
        });
    "#,
    );
    let mut watch = watch_with_tools(&host, &session, &caller, &[]);
    let tools = [
        grant(&host, &session, &writer),
        grant(&host, &session, &reader),
    ];
    let run = |watch: &ndms_scripts::ListenerSession, session: &ProjectSession| {
        in_time(|| {
            let run = watch
                .prepare_listener(&host, session, 0, json!({"beat":3}))
                .unwrap()
                .unwrap();
            assert!(
                watch
                    .prepare_listener(&host, session, 0, json!({"beat":4}))
                    .unwrap()
                    .is_none()
            );
            host.execute(run, watch.cancellation())
        })
        .unwrap()
    };
    let staged = run(&watch, &session);
    assert_eq!(
        watch.apply_event(&host, &mut session, staged).unwrap().log,
        ["private"]
    );
    let stamp = session.stamp();
    let mut watch = watch_with_tools(&host, &session, &caller, &tools);
    let staged = run(&watch, &session);
    assert_eq!(
        watch.apply_event(&host, &mut session, staged).unwrap().log,
        ["200", "123"]
    );
    assert_eq!(
        watch.preview(&session).unwrap().manifest()["transport"]["bpm"],
        123.
    );
    let staged = run(&watch, &session);
    drop(tools);
    assert!(watch.preview(&session).is_none());
    assert!(watch.apply_event(&host, &mut session, staged).is_err());
    assert!(
        watch
            .prepare_listener(&host, &session, 0, json!({"beat":1}))
            .is_err()
    );
    assert_eq!(session.stamp(), stamp);
    assert_eq!(bpm(&session), 120.);
}

#[test]
fn listener_user_tools_cannot_reenter_raise_access_or_commit_partial_edits() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let host = host();
    let writer = put(&mut session, 1, ScriptAssetKind::Tool, SET_TEMPO);
    let target = put(
        &mut session,
        2,
        ScriptAssetKind::Tool,
        r#"
        tool({name:"Nested", params:{mode:int(0,4)}, run({mode}){
            nota.user_set_tempo({bpm:145});
            if (mode===1) nota.user_nested();
            if (mode===2) nota.remove_track({trackId:1});
            if (mode===3) nota.add_audio_track();
            if (mode===4) throw Error("abort");
        }});
    "#,
    );
    let caller = put(
        &mut session,
        3,
        ScriptAssetKind::Tool,
        r#"
        tool({name:'Root',run(){}});
        on('beat', ({beat}) => {
            nota.set_tempo({bpm:130});
            try {
                if (beat===5) nota.user_root();
                else if (beat===6) nota.user_nested({get mode(){nota.user_nested();return 0;}});
                else if (beat===7) nota.user_nested({get mode(){nota.user_set_tempo();return 0;}});
                else nota.user_nested({mode:beat});
            } catch {}
        },{onStop:"keep"});
    "#,
    );
    let read = put(
        &mut session,
        4,
        ScriptAssetKind::Tool,
        r#"
        tool({name:'Reader', can:'read',run(){}});
        on('beat', () => {try {nota.user_nested();} catch {}});
    "#,
    );
    let tools = [
        grant(&host, &session, &writer),
        grant(&host, &session, &target),
        grant(&host, &session, &caller),
    ];
    let mut watch = watch_with_tools(&host, &session, &caller, &tools);
    let run = |watch: &ndms_scripts::ListenerSession, session: &ProjectSession, beat| {
        in_time(|| {
            let run = watch
                .prepare_event(&host, session, "beat", json!({"beat":beat}))
                .unwrap()
                .unwrap();
            host.execute(run, watch.cancellation())
        })
    };
    let stamp = session.stamp();
    for beat in [1, 2, 3, 5, 6, 7] {
        assert!(
            matches!(run(&watch, &session, beat), Err(ScriptError::Rejected(_))),
            "{beat}"
        );
    }
    // A tool that fails gives the script an error to handle and leaves nothing
    // (Nota.Scripting/Runtime/ScriptHost.cs 136-181, Tools/UserToolRegistry.cs 46-52).
    let staged = run(&watch, &session, 4).unwrap();
    assert_eq!(staged.commands(), [Command::SetTempo { bpm: 130. }]);
    drop(staged);
    let reader = watch_with_tools(&host, &session, &read, &tools);
    assert!(matches!(
        run(&reader, &session, 0),
        Err(ScriptError::Rejected(_))
    ));
    assert_eq!(session.stamp(), stamp);
    let staged = run(&watch, &session, 0).unwrap();
    watch.apply_event(&host, &mut session, staged).unwrap();
    assert_eq!(bpm(&session), 145.);
}

#[test]
fn patch_user_tool_converts_known_boolean_and_validates_dynamic_result_at_runtime() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let target = put(
        &mut session,
        1,
        ScriptAssetKind::Tool,
        "tool({name:'Measure',can:'read',params:{amount:int(0,1,0)},run({amount}){return amount;}});",
    );
    let host = host();
    let tool = grant(&host, &session, &target);
    let tools = std::slice::from_ref(&tool);
    let mut patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[
            {"id":"start","type":"event.run"},
            {"id":"flag","type":"value.yesNo","params":{"value":true}},
            {"id":"read","type":"op.get_transport"},
            {"id":"call","type":"user.measure"},
            {"id":"print","type":"logic.print"}
        ],
        "wires":[
            {"from":"start.fired","to":"call.run"},
            {"from":"flag.out","to":"call.amount"},
            {"from":"call.done","to":"print.run"},
            {"from":"call.result","to":"print.value"}
        ]
    });
    let caller = put(
        &mut session,
        2,
        ScriptAssetKind::ToolPatch,
        &patch.to_string(),
    );
    host.approve(caller.fingerprint());
    let run = host
        .prepare_bundle_with_tools(&session, &caller, json!({}), tools)
        .unwrap();
    let cancel = Cancellation::default();
    let staged = host.execute(run, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.log, ["1"]);

    patch["wires"][0]["to"] = json!("read.run");
    patch["wires"][1]["from"] = json!("read.result");
    patch["wires"]
        .as_array_mut()
        .unwrap()
        .push(json!({"from":"read.done","to":"call.run"}));
    let caller = put(
        &mut session,
        3,
        ScriptAssetKind::ToolPatch,
        &patch.to_string(),
    );
    host.approve(caller.fingerprint());
    let run = host
        .prepare_bundle_with_tools(&session, &caller, json!({}), tools)
        .unwrap();
    assert!(
        host.execute(run, &cancel)
            .err()
            .unwrap()
            .to_string()
            .contains("unknown tool argument or invalid value")
    );
}

#[test]
fn patch_builtin_results_follow_order_and_conditional_scope() {
    let mut patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool",
        "blocks":[
            {"id":"start","type":"event.run"},
            {"id":"read","type":"op.get_transport"},
            {"id":"branch","type":"logic.if","params":{"value":true}},
            {"id":"result","type":"value.get","params":{"path":"bpm"}},
            {"id":"print","type":"logic.print"}
        ],
        "wires":[
            {"from":"start.fired","to":"branch.run"},
            {"from":"start.fired","to":"print.run"},
            {"from":"branch.yes","to":"read.run"},
            {"from":"read.result","to":"result.from"},
            {"from":"result.out","to":"print.value"}
        ]
    });
    let error = preview_tool_patch(&patch.to_string()).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("result is used before this block runs")
    );

    patch["blocks"][2]["type"] = json!("logic.print");
    patch["blocks"][2]["params"]["value"] = json!("between");
    patch["wires"][0]["to"] = json!("read.run");
    patch["wires"][1]["to"] = json!("branch.run");
    patch["wires"][2]["from"] = json!("branch.done");
    patch["wires"]
        .as_array_mut()
        .unwrap()
        .push(json!({"from":"read.done","to":"print.run"}));
    let mut session = ProjectSession::new(ProjectDocument::new());
    let caller = put(
        &mut session,
        1,
        ScriptAssetKind::ToolPatch,
        &patch.to_string(),
    );
    let host = host();
    host.approve(caller.fingerprint());
    let run = host.prepare_bundle(&session, &caller, json!({})).unwrap();
    let cancel = Cancellation::default();
    let staged = host.execute(run, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.log, ["120", "between", "120"]);
}

#[test]
fn nested_failures_discard_all_edits_even_when_javascript_catches_them() {
    for (body, access, expected) in [
        (
            "nota.user_set_tempo({bpm: 999});",
            "change",
            "unknown tool argument",
        ),
        (
            "try { nota.user_set_tempo({bpm: 140}); } catch {}",
            "read",
            "run capability",
        ),
        (
            "nota.user_set_tempo({bpm: 140});",
            "change",
            "child failure",
        ),
        (
            "for (let i = 0; i < 65; i++) nota.user_set_tempo();",
            "change",
            "limit reached",
        ),
    ] {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let target_source = if expected == "child failure" {
            SET_TEMPO.replace(
                "return { before, after: nota.get_transport().bpm };",
                "throw new Error('child failure');",
            )
        } else if expected == "limit reached" {
            SET_TEMPO.replace("nota.set_tempo({ bpm });", "")
        } else {
            SET_TEMPO.into()
        };
        let target = put(&mut session, 1, ScriptAssetKind::Tool, &target_source);
        let before = if access == "change" {
            "nota.set_tempo({bpm: 130});"
        } else {
            ""
        };
        let caller = put(
            &mut session,
            2,
            ScriptAssetKind::Tool,
            &format!("tool({{name:'Caller',can:'{access}',run(){{{before}{body}}}}});"),
        );
        let host = host();
        let tool = grant(&host, &session, &target);
        host.approve(caller.fingerprint());
        let initial = session.stamp();
        let cancel = Cancellation::default();
        let tools = std::slice::from_ref(&tool);
        let error = in_time(|| {
            let run = host
                .prepare_bundle_with_tools(&session, &caller, json!({}), tools)
                .unwrap();
            host.execute(run, &cancel)
        })
        .err()
        .expect("run must fail");
        assert!(error.to_string().contains(expected), "{error}");
        assert_eq!(session.stamp(), initial);
        if access == "read" || expected == "limit reached" {
            continue;
        }
        // The caller handles the error and goes on (CatalogBridge.cs 176-186).
        let handled = format!(
            "tool({{name:'Caller',can:'change',run(){{{before}try{{{body}}}catch{{}}}}}});"
        );
        let caller = put(&mut session, 2, ScriptAssetKind::Tool, &handled);
        host.approve(caller.fingerprint());
        let tool = grant(&host, &session, &target);
        let run = host
            .prepare_bundle_with_tools(&session, &caller, json!({}), std::slice::from_ref(&tool))
            .unwrap();
        let staged = host.execute(run, &cancel).unwrap();
        assert_eq!(staged.commands(), [Command::SetTempo { bpm: 130. }]);
    }
}

#[test]
fn unavailable_ambiguous_and_stale_grants_fail_closed() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let target = put(&mut session, 1, ScriptAssetKind::Tool, SET_TEMPO);
    let caller = put(
        &mut session,
        2,
        ScriptAssetKind::Tool,
        "tool({name:'Caller',run(){return nota.user_set_tempo({bpm:144});}});",
    );
    let initial_bpm = bpm(&session);
    let host = host();
    let tool = grant(&host, &session, &target);
    host.approve(caller.fingerprint());
    let cancel = Cancellation::default();

    let run = host.prepare_bundle(&session, &caller, json!({})).unwrap();
    assert!(host.execute(run, &cancel).is_err());
    assert!(
        host.prepare_bundle_with_tools(&session, &caller, json!({}), &[tool.clone(), tool.clone()])
            .is_err()
    );

    let run = host
        .prepare_bundle_with_tools(&session, &caller, json!({}), std::slice::from_ref(&tool))
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    host.revoke(target.fingerprint());
    host.approve(target.fingerprint());
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Revoked(_))
    ));
    assert_eq!(bpm(&session), initial_bpm);

    let tool = grant(&host, &session, &target);
    let run = host
        .prepare_bundle_with_tools(&session, &caller, json!({}), std::slice::from_ref(&tool))
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    drop(tool);
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert_eq!(bpm(&session), initial_bpm);

    let tool = grant(&host, &session, &target);
    let run = host
        .prepare_bundle_with_tools(&session, &caller, json!({}), std::slice::from_ref(&tool))
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let replacement = put(
        &mut session,
        1,
        ScriptAssetKind::Tool,
        &SET_TEMPO.replace("125", "126"),
    );
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert_eq!(bpm(&session), initial_bpm);

    let replacement = grant(&host, &session, &replacement);
    let run = host
        .prepare_bundle_with_tools(
            &session,
            &caller,
            json!({}),
            std::slice::from_ref(&replacement),
        )
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    session.replace(session.document().clone());
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert_eq!(bpm(&session), initial_bpm);
}

#[test]
fn local_tool_with_the_same_title_as_a_granted_tool_is_not_recursion() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let target = put(&mut session, 1, ScriptAssetKind::Tool, SET_TEMPO);
    let caller = put(
        &mut session,
        2,
        ScriptAssetKind::Tool,
        "tool({name:'Set Tempo',run(){return nota.user_set_tempo({bpm:146});}});",
    );
    let host = host();
    let grants = [grant(&host, &session, &target)];
    host.approve(caller.fingerprint());
    let run = host
        .prepare_bundle_with_tools(&session, &caller, json!({}), &grants)
        .unwrap();
    let cancel = Cancellation::default();
    let staged = host.execute(run, &cancel).unwrap();
    host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(bpm(&session), 146.0);
}

#[test]
fn published_tools_can_call_another_tool_but_cycles_fail_atomically() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let first = put(
        &mut session,
        1,
        ScriptAssetKind::Tool,
        "tool({name:'First',run(){nota.set_tempo({bpm:146}); return nota.user_second();}});",
    );
    let second = put(
        &mut session,
        2,
        ScriptAssetKind::Tool,
        "tool({name:'Second',run(){return nota.user_first();}});",
    );
    let first_host = host();
    let second_host = host();
    let grants = [
        grant(&first_host, &session, &first),
        grant(&second_host, &session, &second),
    ];
    let cancel = Cancellation::default();
    let stamp = session.stamp();
    let run = first_host
        .prepare_published_tool_with_tools(
            &session,
            &first,
            grants[0].declaration(),
            json!({}),
            &grants,
        )
        .unwrap();
    let error = first_host
        .execute(run, &cancel)
        .err()
        .expect("cycles must fail");
    assert!(
        error.to_string().contains("recursive user tool call"),
        "{error}"
    );
    assert_eq!(session.stamp(), stamp);
}

const MAKE_CLIP: &str = r#"tool({
    name: 'Make Clip', can: 'change',
    params: {trackId: int(1, 2147483647), scene: int(0, 3, 0)},
    run({trackId, scene}) {
        nota.add_session_midi_clip({trackId, scene});
    }
});"#;

fn clip_session() -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":1}]);
    manifest["sceneCount"] = json!(4);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

#[test]
fn destructive_confirmation_revalidates_only_its_tool_dependencies() {
    let mut session = clip_session();
    let edit = put(&mut session, 1, ScriptAssetKind::Tool, MAKE_CLIP);
    let wrapper = put(
        &mut session,
        2,
        ScriptAssetKind::Tool,
        "tool({name:'Wrap Read',can:'read',run(){return nota.user_read_tempo();}});",
    );
    let reader = put(
        &mut session,
        3,
        ScriptAssetKind::Tool,
        "tool({name:'Read Tempo',can:'read',run(){return 146;}});",
    );
    let unused = put(
        &mut session,
        4,
        ScriptAssetKind::Tool,
        "tool({name:'Unused',can:'read',run(){return 99;}});",
    );
    let caller = put(
        &mut session,
        5,
        ScriptAssetKind::Tool,
        r#"tool({name:'Replace Clip',can:'destroy',params:{metadata:int(0,2,0)},run({metadata}){
            if (metadata === 1) nota.list();
            if (metadata === 2) nota.describe('user_unused');
            const {id:trackId} = nota.get_overview().tracks[0];
            nota.user_make_clip({trackId});
            nota.clear_session_slot({trackId,scene:0});
            nota.set_tempo({bpm:nota.user_wrap_read()});
        }});"#,
    );
    let host = host();
    host.approve(caller.fingerprint());
    let before = session.document().manifest().clone();
    let stamp = session.stamp();
    let dependencies = [&edit, &wrapper, &reader, &unused];
    for (withdrawn, metadata, ends_publication) in [
        (0, 0, false),
        (1, 0, true),
        (2, 0, false),
        (3, 1, true),
        (3, 2, true),
        (3, 0, true),
    ] {
        let mut grants: Vec<_> = dependencies
            .iter()
            .map(|bundle| grant(&host, &session, bundle))
            .collect();
        let cancel = Cancellation::default();
        let run = host
            .prepare_bundle_with_tools(&session, &caller, json!({"metadata":metadata}), &grants)
            .unwrap();
        let staged = host.execute(run, &cancel).unwrap();
        assert_eq!(staged.destructive_operations(), ["clear_session_slot"]);
        assert_eq!(session.stamp(), stamp);

        let fingerprint = dependencies[withdrawn].fingerprint();
        if ends_publication {
            drop(grants.remove(withdrawn));
        } else {
            host.revoke(fingerprint);
            host.approve(fingerprint);
        }
        let result = host.commit_with_destroy_confirmation(&mut session, staged, &cancel);
        if withdrawn == 3 && metadata == 0 {
            result.unwrap();
            assert_eq!(bpm(&session), 146.0);
        } else {
            if ends_publication {
                assert!(matches!(
                    result,
                    Err(ScriptError::Input("a user tool publication ended"))
                ));
            } else {
                assert!(matches!(result, Err(ScriptError::Revoked(id)) if id == fingerprint));
            }
            assert_eq!(session.stamp(), stamp);
            assert_eq!(session.document().manifest(), &before);
        }
    }
}

#[test]
fn plain_javascript_can_commit_granted_clip_edits_with_one_undo() {
    let mut session = clip_session();
    let target = put(&mut session, 1, ScriptAssetKind::Tool, MAKE_CLIP);
    let caller = put(
        &mut session,
        2,
        ScriptAssetKind::Script,
        r#"const {id:trackId} = nota.get_overview().tracks[0];
        nota.user_make_clip({trackId});
        nota.set_tempo({bpm:137});
        nota.user_make_clip({trackId, scene:2});"#,
    );
    let host = host();
    host.approve(caller.fingerprint());
    let grants = [grant(&host, &session, &target)];
    let run = |session: &ProjectSession| {
        host.prepare_bundle_with_tools(session, &caller, json!({}), &grants)
            .unwrap()
    };
    let before = session.document().manifest().clone();
    let stamp = session.stamp();

    let cancel = Cancellation::default();
    let staged = host.execute(run(&session), &cancel).unwrap();
    assert_eq!(session.stamp(), stamp);
    cancel.cancel();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Cancelled)
    ));
    assert_eq!(session.document().manifest(), &before);
    assert_eq!(session.stamp(), stamp);

    let cancel = Cancellation::default();
    let staged = host.execute(run(&session), &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let slots = session.document().manifest()["tracks"][0]["sessionSlots"]
        .as_array()
        .unwrap();
    assert_eq!(slots.len(), 2);
    assert_eq!(slots[0]["scene"], 0);
    assert_eq!(slots[1]["scene"], 2);
    assert_eq!(bpm(&session), 137.0);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn a_granted_clip_call_cannot_authorize_raw_or_destructive_edits() {
    for (target_source, body) in [
        (
            MAKE_CLIP.to_owned(),
            "nota.user_make_clip({trackId}); nota.add_session_midi_clip({trackId, scene:2});",
        ),
        (
            MAKE_CLIP.to_owned(),
            "nota.user_make_clip({get trackId() {
                nota.add_session_midi_clip({trackId, scene:2}); return trackId;
            }});",
        ),
        (
            MAKE_CLIP.replace(
                "nota.add_session_midi_clip({trackId, scene});",
                "nota.add_session_midi_clip({trackId, scene});
                 try { nota.clear_session_slot({trackId, scene}); } catch {}",
            ),
            "nota.user_make_clip({trackId});",
        ),
    ] {
        let mut session = clip_session();
        let target = put(&mut session, 1, ScriptAssetKind::Tool, &target_source);
        let caller = put(
            &mut session,
            2,
            ScriptAssetKind::Script,
            &format!("const {{id:trackId}} = nota.get_overview().tracks[0]; {body}"),
        );
        let host = host();
        host.approve(caller.fingerprint());
        let grants = [grant(&host, &session, &target)];
        let run = host
            .prepare_bundle_with_tools(&session, &caller, json!({}), &grants)
            .unwrap();
        let before = session.document().manifest().clone();
        let stamp = session.stamp();
        assert!(matches!(
            host.execute(run, &Cancellation::default()),
            Err(ScriptError::Rejected(_))
        ));
        assert_eq!(session.stamp(), stamp);
        assert_eq!(session.document().manifest(), &before);
    }
}

#[test]
fn script_history_is_a_single_confirmed_step_or_a_no_op() {
    use ndms_scripts::HistoryAction::{Redo, Undo};
    let mut session = ProjectSession::new(ProjectDocument::new());
    let undo = put(
        &mut session,
        1,
        ScriptAssetKind::Tool,
        "tool({name:'Go back',can:'change',run(){return nota.undo();}});",
    );
    let redo = put(
        &mut session,
        2,
        ScriptAssetKind::Tool,
        "tool({name:'Go forward',can:'change',run(){return nota.redo({});}});",
    );
    let host = host();
    for tool in [&undo, &redo] {
        host.approve(tool.fingerprint());
    }
    let before = bpm(&session);
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 142.0 }])
        .unwrap();
    let stamp = session.stamp();
    let token = Cancellation::default();
    let stage = |session: &ProjectSession, tool: &BundleScript| {
        let run = host.prepare_bundle(session, tool, json!({})).unwrap();
        host.execute(run.with_history_actions(session).unwrap(), &token)
            .unwrap()
    };
    let staged = stage(&session, &redo);
    assert_eq!(staged.history_action(), Some((Redo, false)));
    let reply = host
        .commit_history_action(&mut session, staged, &token)
        .unwrap();
    assert_eq!(reply.result, false);
    assert_eq!(stamp, session.stamp());

    let staged = stage(&session, &undo);
    assert_eq!(staged.history_action(), Some((Undo, true)));
    assert!(host.commit(&mut session, staged, &token).is_err());
    assert_eq!(session.stamp(), stamp);
    for (tool, expected) in [(&undo, before), (&redo, 142.0)] {
        let staged = stage(&session, tool);
        let reply = host
            .commit_history_action(&mut session, staged, &token)
            .unwrap();
        assert_eq!(reply.result, true);
        assert_eq!(bpm(&session), expected);
    }
    let stale = stage(&session, &undo);
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 146.0 }])
        .unwrap();
    assert!(
        host.commit_history_action(&mut session, stale, &token)
            .is_err()
    );
    let revoked = stage(&session, &undo);
    host.revoke(undo.fingerprint());
    assert!(matches!(
        host.commit_history_action(&mut session, revoked, &token),
        Err(ScriptError::Revoked(_))
    ));
    assert_eq!(bpm(&session), 146.0);
}

#[test]
fn script_history_rejects_mixed_runs_and_requires_owner_and_change_access() {
    for (access, body) in [
        ("change", "nota.set_tempo({bpm:136}); nota.undo()"),
        ("change", "nota.undo(); nota.set_tempo({bpm:136})"),
        ("change", "nota.redo(); try {nota.undo()} catch(e) {}"),
        ("change", "nota.redo({count:2})"),
        ("read", "nota.undo()"),
    ] {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let tool = put(
            &mut session,
            1,
            ScriptAssetKind::Tool,
            &format!("tool({{name:'History',can:'{access}',run(){{{body}}}}});"),
        );
        let host = host();
        host.approve(tool.fingerprint());
        let run = host.prepare_bundle(&session, &tool, json!({})).unwrap();
        let run = run.with_history_actions(&session).unwrap();
        assert!(
            host.execute(run, &Cancellation::default()).is_err(),
            "{body}"
        );
    }
    let mut session = ProjectSession::new(ProjectDocument::new());
    let tool = put(
        &mut session,
        1,
        ScriptAssetKind::Tool,
        "tool({name:'History',can:'change',run(){return [typeof nota.undo,typeof nota.redo]}});",
    );
    let host = host();
    host.approve(tool.fingerprint());
    let run = host.prepare_bundle(&session, &tool, json!({})).unwrap();
    let token = Cancellation::default();
    let staged = host.execute(run, &token).unwrap();
    assert_eq!(
        host.commit(&mut session, staged, &token).unwrap().result,
        json!(["undefined", "undefined"])
    );
}

#[test]
fn script_history_can_discover_other_tools_but_not_invoke_them() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let reader = put(
        &mut session,
        1,
        ScriptAssetKind::Tool,
        "tool({name:'Read Tempo',can:'read',run(){return nota.get_transport().bpm;}});",
    );
    let discover = put(
        &mut session,
        2,
        ScriptAssetKind::Tool,
        r#"tool({name:'Step',can:'change',run(){
        const names = nota.list().map(op=>op.name);
        if (!names.includes('user_read_tempo') || !names.includes('undo')) throw new Error('missing operation');
        nota.describe('user_read_tempo');
        return nota.undo();
    }});"#,
    );
    let invoke = put(
        &mut session,
        3,
        ScriptAssetKind::Tool,
        "tool({name:'Mixed',can:'change',run(){nota.list(); nota.user_read_tempo(); return nota.undo();}});",
    );
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 138.0 }])
        .unwrap();
    let caller = host();
    let target = host();
    let tools = [grant(&target, &session, &reader)];
    let cancel = Cancellation::default();
    let stage = |tool: &BundleScript| {
        caller.approve(tool.fingerprint());
        let run = caller
            .prepare_bundle_with_tools(&session, tool, json!({}), &tools)
            .unwrap();
        caller.execute(run.with_history_actions(&session).unwrap(), &cancel)
    };
    assert!(stage(&invoke).is_err());
    let staged = stage(&discover).unwrap();
    assert_eq!(
        staged.history_action(),
        Some((ndms_scripts::HistoryAction::Undo, true))
    );
    target.revoke(reader.fingerprint());
    assert!(
        caller
            .commit_history_action(&mut session, staged, &cancel)
            .is_err()
    );
    assert_eq!(bpm(&session), 138.0);
}

#[test]
fn script_device_commands_are_staged_for_a_single_reviewed_builtin() {
    use ndms_scripts::{PlaybackAction, ScriptTransport};
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "master":{"devices":[{"builtinKind":14}]},
                "tracks":[{"type":1, "instrument":{"kind":0},
                    "devices":[{"builtinKind":3},{"builtinKind":3,"bypassed":true},
                        {"builtinKind":18},{"builtinKind":3, "pluginId":"fixture.hosted"},
                        {"builtinKind":15},{"builtinKind":10}],
                    "midiEffects":[{"kind":0}]},
                    {"type":1, "instrument":{"kind":19},"midiEffects":[{"kind":0}]},
                    {"type":1, "instrument":{"kind":3},"midiEffects":[{"kind":0}]},
                    {"type":1, "instrument":{"kind":4},"midiEffects":[{"kind":0}]},
                    {"type":1, "instrument":{"kind":0,"pluginId":"fixture.hosted"},"midiEffects":[{"kind":0}]},
                    {"type":1, "instrument":{},"midiEffects":[{"kind":0}]},
                    {"type":1, "instrument":{"kind":null},"midiEffects":[{"kind":0}]}]
            }))
            .unwrap(),
    );
    let host = host();
    let token = Cancellation::default();
    for (can, args, other, accepted) in [
        ("change", "device:{track,chain:'audio'},id:0", "", true),
        ("change", "device:{track:0,chain:'audio'},id:1", "", true),
        (
            "change",
            "device:{track,chain:'midi'},action:'Restart'",
            "",
            true,
        ),
        (
            "change",
            "device:{track,chain:'audio',index:5},id:1,intArg:2",
            "",
            true,
        ),
        ("read", "device:{track,chain:'audio'},id:0", "", false),
        (
            "change",
            "device:{track,chain:' Audio ',rack:null},id:1",
            "",
            true,
        ),
        (
            "change",
            "device:{track:tracks[5].id,chain:'Midi'},action:'restart'",
            "",
            true,
        ),
        (
            "change",
            "device:{track:tracks[6].id,chain:'midi'},action:'restart'",
            "",
            true,
        ),
        (
            "change",
            "device:{track:tracks[2].id,chain:'midi'},action:'restart'",
            "",
            false,
        ),
        (
            "change",
            "device:{track:tracks[3].id,chain:'midi'},action:'restart'",
            "",
            false,
        ),
        (
            "change",
            "device:{track:tracks[4].id,chain:'midi'},action:'restart'",
            "",
            false,
        ),
        (
            "change",
            "device:{track:other,chain:'midi'},action:'restart'",
            "",
            false,
        ),
        (
            "change",
            "device:{track,chain:'audio',index:1},id:0",
            "",
            false,
        ),
        (
            "change",
            "device:{track,chain:'audio',index:2},id:1",
            "",
            false,
        ),
        (
            "change",
            "device:{track,chain:'audio',index:2},action:'match'",
            "",
            false,
        ),
        (
            "change",
            "device:{track,chain:'audio',index:3},id:0",
            "",
            false,
        ),
        (
            "change",
            "device:{track,chain:'audio',index:4},id:0",
            "",
            false,
        ),
        (
            "change",
            "device:{track,chain:'audio',index:5},id:1",
            "",
            true,
        ),
        (
            "change",
            "device:{track,chain:'audio',index:5},id:2",
            "",
            false,
        ),
        (
            "change",
            "device:{track,chain:'audio',rack:{}},id:0",
            "",
            false,
        ),
        (
            "change",
            "device:{track,chain:'midi'},id:0,action:'restart'",
            "",
            false,
        ),
        (
            "change",
            "device:{track,chain:'audio'},id:0,action:false",
            "",
            false,
        ),
        (
            "change",
            "device:{track,chain:'audio'},id:0,floatArg:'0'",
            "",
            false,
        ),
        (
            "change",
            "device:{track,chain:'audio'},id:0,floatArg:1e50",
            "",
            false,
        ),
        (
            "change",
            "device:{track,chain:'audio'},id:0",
            "nota.play();",
            false,
        ),
        (
            "change",
            "device:{track,chain:'audio'},id:0",
            "nota.set_tempo({bpm:99});",
            false,
        ),
        (
            "change",
            "device:{track,chain:'audio'},id:0",
            "nota.run_device_action({device:{track,chain:'audio'},id:0});",
            false,
        ),
    ] {
        let source = format!(
            r#"tool({{can:'{can}',run(){{
            const tracks=nota.get_overview().tracks,track=tracks[0].id,other=tracks[1].id;
            if (!nota.describe('run_device_action')) throw new Error('not offered');
            {other}
            return nota.run_device_action({{{args}}});
        }}}});"#
        );
        let tool = put(&mut session, 1, ScriptAssetKind::Tool, &source);
        host.approve(tool.fingerprint());
        let stamp = session.stamp();
        let stage = |session: &ProjectSession| {
            let run = host
                .prepare_bundle(session, &tool, json!({}))
                .unwrap()
                .with_playback_controls(session, 7)
                .unwrap();
            host.execute(run, &token)
        };
        if !accepted {
            assert!(stage(&session).is_err(), "{source}");
            continue;
        }
        let plain = host.prepare_bundle(&session, &tool, json!({})).unwrap();
        assert!(host.execute(plain, &token).is_err());
        let pending = stage(&session).unwrap();
        assert!(host.commit(&mut session, pending, &token).is_err());
        for epoch in [8, 7] {
            let pending = stage(&session).unwrap();
            let expected = pending.transport_action().unwrap();
            assert!(!matches!(expected, PlaybackAction::Transport(_)));
            let mut seen = vec![];
            let result = host.commit_transport_action(
                &mut session,
                pending,
                &token,
                epoch,
                ScriptTransport::default(),
                &mut |_, request| {
                    seen.push(request);
                    Ok(())
                },
            );
            if epoch == 7 {
                assert_eq!(result.unwrap().result, json!(null));
                assert_eq!(seen, [expected]);
            } else {
                assert!(result.is_err() && seen.is_empty());
            }
        }
        assert_eq!(session.stamp(), stamp);
    }
}

#[test]
fn script_rhythm_voice_preview_requires_a_direct_review_and_current_transport() {
    use ndms_scripts::{PlaybackAction, ScriptTransport};
    let mut tracks = vec![json!({"type":1,"instrument":{"kind":12,"bypassed":true}}); 8];
    tracks.push(json!({"type":1,"instrument":{"kind":12,"pluginId":""}}));
    tracks.push(json!({"type":1,"instrument":{"kind":12,"pluginId":"fixture.instrument"}}));
    tracks.push(json!({"type":1,"instrument":{"kind":0}}));
    let doc = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":tracks}))
        .unwrap();
    let mut session = ProjectSession::new(doc);
    // Preview needs the instrument, not one of the eight shared pattern snapshots.
    let track = session.track_id(8).unwrap();
    let host = host();
    let token = Cancellation::default();
    for (args, voice, velocity, name) in [
        ("voice:'hh'", 4, 0.8, "Closed Hat"),
        ("voice:'1',velocity:2", 1, 1.0, "Snare"),
    ] {
        let source = format!(
            r#"tool({{can:'change',run(){{
            const trackId=nota.get_overview().tracks[8].id;
            if (!nota.describe('audition_rhythm_voice')) throw new Error('missing audition');
            return nota.audition_rhythm_voice({{trackId,{args}}});
        }}}});"#
        );
        let tool = put(&mut session, 1, ScriptAssetKind::Tool, &source);
        host.approve(tool.fingerprint());
        let stamp = session.stamp();
        let stage = |session: &ProjectSession| {
            let run = host
                .prepare_bundle(session, &tool, json!({}))
                .unwrap()
                .with_playback_controls(session, 7)
                .unwrap();
            host.execute(run, &token).unwrap()
        };
        let plain = host.prepare_bundle(&session, &tool, json!({})).unwrap();
        assert!(host.execute(plain, &token).is_err());
        let unconfirmed = stage(&session);
        assert!(host.commit(&mut session, unconfirmed, &token).is_err());
        for epoch in [8, 7] {
            let staged = stage(&session);
            let expected = PlaybackAction::AuditionRhythmVoice {
                track,
                voice,
                velocity,
            };
            assert_eq!(staged.transport_action(), Some(expected));
            let mut requested = vec![];
            let result = host.commit_transport_action(
                &mut session,
                staged,
                &token,
                epoch,
                ScriptTransport::default(),
                &mut |_, request| {
                    requested.push(request);
                    Ok(())
                },
            );
            if epoch == 7 {
                assert_eq!(result.unwrap().result, json!(format!("played {name}")));
                assert_eq!(requested, [expected]);
            } else {
                assert!(result.is_err() && requested.is_empty());
            }
        }
        assert_eq!(session.stamp(), stamp);
    }
    for (can, index, params, other) in [
        ("read", 8, "voice:'bd'", ""),
        ("change", 1, "voice:'bd'", ""),
        ("change", 9, "voice:'bd'", ""),
        ("change", 10, "voice:'bd'", ""),
        ("change", 8, "voice:'8'", ""),
        ("change", 8, "voice:'bd',velocity:'loud'", ""),
        ("change", 8, "voice:'bd',path:'outside.wav'", ""),
        ("change", 8, "voice:'bd'", "nota.play({});"),
    ] {
        let source = format!(
            "tool({{can:'{can}',run(){{const trackId=nota.get_overview().tracks[{index}].id;{other}return nota.audition_rhythm_voice({{trackId,{params}}});}}}});"
        );
        let tool = put(&mut session, 1, ScriptAssetKind::Tool, &source);
        host.approve(tool.fingerprint());
        let run = host
            .prepare_bundle(&session, &tool, json!({}))
            .unwrap()
            .with_playback_controls(&session, 3)
            .unwrap();
        assert!(
            host.execute(run, &token).is_err(),
            "{can} {index} {params} {other}"
        );
    }
}

#[test]
fn script_loop_record_mode_waits_for_confirmation_and_rejects_stale_preferences() {
    use ndms_scripts::ScriptTransport;
    for replace in [false, true] {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let tool = put(
            &mut session,
            1,
            ScriptAssetKind::Tool,
            &format!(
                "tool({{name:'RecordMode',can:'change',run(){{return nota.set_loop_record_mode({{replace:{replace}}});}}}});"
            ),
        );
        let host = host();
        host.approve(tool.fingerprint());
        let stamp = session.stamp();
        let token = Cancellation::default();
        let live = ScriptTransport {
            loop_record_replace: !replace,
            ..Default::default()
        };
        let stage = |s: &ProjectSession| {
            let run = host
                .prepare_bundle(s, &tool, json!({}))
                .unwrap()
                .with_transport(s, live)
                .unwrap()
                .with_playback_controls(s, 1)
                .unwrap();
            host.execute(run, &token).unwrap()
        };
        let unconfirmed = stage(&session);
        assert!(host.commit(&mut session, unconfirmed, &token).is_err());
        let stale = stage(&session);
        let mut called = 0;
        let mut apply = |_: &ProjectSession, action| {
            assert_eq!(
                serde_json::to_value(action).unwrap(),
                json!({"set_loop_record_mode":{"replace":replace}})
            );
            called += 1;
            Ok(())
        };
        assert!(
            host.commit_transport_action(
                &mut session,
                stale,
                &token,
                1,
                ScriptTransport {
                    loop_record_replace: replace,
                    ..live
                },
                &mut apply
            )
            .is_err()
        );
        let ready = stage(&session);
        let outcome = host
            .commit_transport_action(&mut session, ready, &token, 1, live, &mut apply)
            .unwrap();
        assert_eq!(outcome.result, serde_json::Value::Null);
        assert_eq!(session.stamp(), stamp);
        assert_eq!(called, 1);
    }
}

#[test]
fn script_transport_is_a_single_confirmed_owner_request() {
    use ndms_scripts::{PlaybackAction, ScriptTransport};
    use ndms_session::TransportCommand::{Play, Seek, Stop};
    for (call, expected) in [
        ("play()", Play),
        ("stop({})", Stop),
        ("seek({beat:2.5})", Seek { beat: 2.5 }),
        ("seek({beat:-1})", Seek { beat: 0.0 }),
    ] {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let tool = put(
            &mut session,
            1,
            ScriptAssetKind::Tool,
            &format!("tool({{name:'Transport',can:'change',run(){{return nota.{call};}}}});"),
        );
        let host = host();
        host.approve(tool.fingerprint());
        let stamp = session.stamp();
        let token = Cancellation::default();
        let stage = |session: &ProjectSession| {
            let run = host
                .prepare_bundle(session, &tool, json!({}))
                .unwrap()
                .with_playback_controls(session, 7)
                .unwrap();
            host.execute(run, &token).unwrap()
        };
        let plain = host.prepare_bundle(&session, &tool, json!({})).unwrap();
        assert!(host.execute(plain, &token).is_err());
        let staged = stage(&session);
        assert_eq!(
            staged.transport_action(),
            Some(PlaybackAction::Transport(expected))
        );
        assert!(host.commit(&mut session, staged, &token).is_err());
        let mut applied = Vec::new();
        let mut apply = |session: &ProjectSession, command| {
            assert_eq!(session.stamp(), stamp);
            applied.push(command);
            Ok(())
        };
        let live = ScriptTransport::default();
        for (epoch, now) in [
            (8, live),
            (
                7,
                ScriptTransport {
                    playing: true,
                    ..live
                },
            ),
            (
                7,
                ScriptTransport {
                    position_beats: 1.0,
                    ..live
                },
            ),
        ] {
            let staged = stage(&session);
            assert!(
                host.commit_transport_action(&mut session, staged, &token, epoch, now, &mut apply)
                    .is_err()
            );
        }
        let staged = stage(&session);
        let reply = host
            .commit_transport_action(&mut session, staged, &token, 7, live, &mut apply)
            .unwrap();
        assert!(reply.result.is_null());
        assert_eq!(session.stamp(), stamp);
        let revoked = stage(&session);
        host.revoke(tool.fingerprint());
        assert!(matches!(
            host.commit_transport_action(&mut session, revoked, &token, 7, live, &mut apply),
            Err(ScriptError::Revoked(_))
        ));
        assert_eq!(applied, [PlaybackAction::Transport(expected)]);
    }
}

#[test]
fn script_transport_rejects_mixed_or_invalid_actions_even_if_caught() {
    for (access, body) in [
        ("read", "nota.play()"),
        ("read", "nota.set_loop_record_mode({replace:true})"),
        ("change", "nota.set_loop_record_mode({})"),
        ("change", "nota.set_loop_record_mode({replace:1})"),
        ("change", "nota.set_loop_record_mode([true])"),
        (
            "change",
            "nota.set_loop_record_mode({toJSON(){return [true]}})",
        ),
        (
            "change",
            "nota.set_loop_record_mode({replace:true,extra:false})",
        ),
        (
            "change",
            "nota.set_loop_record_mode({replace:false});nota.play()",
        ),
        ("change", "nota.play(); nota.stop()"),
        ("change", "nota.play({anything:0})"),
        ("change", "nota.seek({})"),
        ("change", "nota.seek({beat:2,extra:1})"),
        ("change", "nota.seek({beat:NaN})"),
        ("change", "nota.seek({beat:'5'})"),
        ("change", "nota.seek({beat:100000001})"),
        ("change", "nota.seek({beat:2}); nota.set_tempo({bpm:133})"),
        ("change", "nota.undo(); nota.stop()"),
        ("destroy", "nota.play(); nota.redo()"),
        ("change", "nota.seek({get beat(){nota.stop();return 1;}})"),
    ] {
        let stage = |source: &str| {
            let mut session = ProjectSession::new(ProjectDocument::new());
            let tool = put(&mut session, 1, ScriptAssetKind::Tool, source);
            let host = host();
            host.approve(tool.fingerprint());
            let run = host
                .prepare_bundle(&session, &tool, json!({}))
                .unwrap()
                .with_history_actions(&session)
                .unwrap()
                .with_playback_controls(&session, 3)
                .unwrap();
            host.execute(run, &Cancellation::default())
        };
        let source =
            format!("tool({{name:'Invalid',can:'{access}',run(){{try{{{body}}}catch(e){{}}}}}});");
        if access == "read" {
            assert!(stage(&source).is_err(), "{body}");
        } else {
            refused(&source, stage);
        }
    }
}

fn session_playback_project() -> ProjectSession {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["sceneCount"] = json!(2);
    manifest["tracks"] = json!([
        {"type":3,"name":"Group"},
        {"type":1,"name":"Instrument","groupId":0,"instrument":{"kind":0}},
        {"type":0,"name":"Audio"},
        {"type":2,"name":"Return","returnIndex":0}
    ]);
    ProjectSession::new(document.with_manifest(manifest).unwrap())
}

#[test]
fn script_session_playback_stages_one_confirmed_action() {
    use ndms_scripts::{PlaybackAction, ScriptTransport};
    use ndms_session::SessionAction::*;

    let mut session = session_playback_project();
    let instrument = session.track_id(1).unwrap();
    let audio = session.track_id(2).unwrap();
    let host = host();
    let token = Cancellation::default();
    for (call, expected) in [
        ("launch_scene({scene:1})", LaunchScene { scene: 1 }),
        (
            "launch_slot({trackId:nota.get_overview().tracks[1].id,scene:1})",
            LaunchSlot {
                track: instrument,
                scene: 1,
                velocity: 1.0,
            },
        ),
        (
            "launch_slot({trackId:nota.get_overview().tracks[2].id,scene:0,velocity:0.25})",
            LaunchSlot {
                track: audio,
                scene: 0,
                velocity: 0.25,
            },
        ),
        (
            "launch_slot({trackId:nota.get_overview().tracks[2].id,scene:0,velocity:-5})",
            LaunchSlot {
                track: audio,
                scene: 0,
                velocity: 0.0,
            },
        ),
        (
            "launch_slot({trackId:nota.get_overview().tracks[2].id,scene:0,velocity:1e100})",
            LaunchSlot {
                track: audio,
                scene: 0,
                velocity: 1.0,
            },
        ),
        (
            "release_slot({trackId:nota.get_overview().tracks[1].id,scene:1})",
            ReleaseSlot {
                track: instrument,
                scene: 1,
            },
        ),
        ("stop_scene({scene:0})", StopScene { scene: 0 }),
        (
            "stop_slot({trackId:nota.get_overview().tracks[2].id})",
            StopSlot { track: audio },
        ),
        ("stop_all_session()", StopAll),
        ("back_to_arrangement()", BackToArrangement { track: None }),
        ("back_to_arrangement({})", BackToArrangement { track: None }),
        (
            "back_to_arrangement({trackId:null})",
            BackToArrangement { track: None },
        ),
        (
            "back_to_arrangement({trackId:nota.get_overview().tracks[1].id})",
            BackToArrangement {
                track: Some(instrument),
            },
        ),
    ] {
        let operation = call.split_once('(').unwrap().0;
        let tool = put(
            &mut session,
            1,
            ScriptAssetKind::Tool,
            &format!(
                "tool({{name:'Session',can:'change',run(){{
                    if (!nota.list().some(op => op.name === '{operation}' && op.safety === 'change')
                        || !nota.cancel_scene_launch || !nota.cancel_slot_launch)
                        throw new Error('invalid playback catalogue');
                    nota.describe('{operation}');
                    return nota.{call};
                }}}});"
            ),
        );
        host.approve(tool.fingerprint());
        let stamp = session.stamp();
        let run = host.prepare_bundle(&session, &tool, json!({})).unwrap();
        let staged = host
            .execute(run.with_playback_controls(&session, 7).unwrap(), &token)
            .unwrap();
        let expected = PlaybackAction::Session(expected);
        assert_eq!(staged.transport_action(), Some(expected), "{call}");
        let mut applied = Vec::new();
        let result = host
            .commit_transport_action(
                &mut session,
                staged,
                &token,
                7,
                ScriptTransport::default(),
                &mut |_, action| {
                    applied.push(action);
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(applied, [expected], "{call}");
        assert!(result.result.is_null(), "{call}");
        assert_eq!(session.stamp(), stamp, "{call}");
    }
}

#[test]
fn script_session_playback_cancels_only_a_captured_launch_or_group_descendant() {
    use ndms_scripts::{PlaybackAction, ScriptTransport};
    use ndms_session::SessionAction::{CancelScene, CancelSlot};

    let mut session = session_playback_project();
    let child = session.track_id(1).unwrap();
    let group = session.track_id(0).unwrap();
    let host = host();
    let token = Cancellation::default();
    for (call, expected) in [
        ("cancel_scene_launch({scene:1})", CancelScene { scene: 1 }),
        (
            "cancel_slot_launch({trackId:tracks[1].id,scene:0})",
            CancelSlot {
                track: child,
                scene: 0,
            },
        ),
        (
            "cancel_slot_launch({trackId:tracks[0].id,scene:0})",
            CancelSlot {
                track: group,
                scene: 0,
            },
        ),
    ] {
        let tool = put(&mut session, 1, ScriptAssetKind::Tool, &format!(
            "tool({{name:'Cancel',can:'change',run(){{
                const tracks=nota.get_overview().tracks;
                if (!nota.describe('cancel_slot_launch') || !nota.list().some(op=>op.name==='cancel_scene_launch'&&op.safety==='change')) throw new Error('missing queue operation');
                return nota.{call};
            }}}});"
        ));
        host.approve(tool.fingerprint());
        let stamp = session.stamp();
        let run = |s: &ProjectSession| {
            host.prepare_bundle(s, &tool, json!({}))
                .unwrap()
                .with_playback_controls(s, 7)
                .unwrap()
        };
        assert!(host.execute(run(&session), &token).is_err());
        let no_match = host
            .execute(
                run(&session)
                    .with_queued_launches(stamp, 40, Some(0), vec![(child, 1, false)])
                    .unwrap(),
                &token,
            )
            .unwrap();
        assert!(no_match.transport_action().is_none());
        assert_eq!(
            host.commit(&mut session, no_match, &token).unwrap().result,
            json!(false)
        );
        for epoch in [8, 7] {
            let staged = host
                .execute(
                    run(&session)
                        .with_queued_launches(stamp, 41, Some(1), vec![(child, 0, true)])
                        .unwrap(),
                    &token,
                )
                .unwrap();
            assert_eq!(staged.queue_revision(), Some(41));
            assert_eq!(
                staged.transport_action(),
                Some(PlaybackAction::Session(expected))
            );
            let mut applied = Vec::new();
            let result = host.commit_transport_action(
                &mut session,
                staged,
                &token,
                epoch,
                ScriptTransport::default(),
                &mut |_, action| {
                    applied.push(action);
                    Ok(())
                },
            );
            if epoch == 7 {
                assert_eq!(result.unwrap().result, json!(true));
                assert_eq!(applied, [PlaybackAction::Session(expected)]);
            } else {
                assert!(result.is_err());
                assert!(applied.is_empty());
            }
        }
        assert_eq!(stamp, session.stamp());
    }
}

#[test]
fn script_session_playback_rejects_invalid_or_mixed_actions() {
    let mut session = session_playback_project();
    let host = host();
    let token = Cancellation::default();
    for (access, body) in [
        ("read", "nota.launch_scene({scene:0})"),
        ("read", "nota.cancel_scene_launch({scene:0})"),
        ("change", "nota.cancel_scene_launch({scene:0,unexpected:1})"),
        ("change", "nota.cancel_scene_launch({scene:0.5})"),
        (
            "change",
            "nota.cancel_slot_launch({trackId:tracks[3].id,scene:0})",
        ),
        (
            "change",
            "nota.cancel_slot_launch({trackId:tracks[1].id,scene:0,extra:false})",
        ),
        ("change", "nota.launch_scene({scene:2})"),
        ("change", "nota.launch_scene({scene:-1})"),
        ("change", "nota.launch_scene({scene:0.5})"),
        ("change", "nota.launch_scene([{scene:0}])"),
        ("change", "nota.launch_scene({scene:0,extra:true})"),
        ("change", "nota.stop_all_session({scene:0})"),
        (
            "change",
            "nota.launch_slot({trackId:tracks[1].id,scene:1,velocity:Infinity})",
        ),
        (
            "change",
            "nota.launch_slot({trackId:tracks[1].id,scene:1,velocity:null})",
        ),
        (
            "change",
            "nota.release_slot({trackId:tracks[1].id,scene:2})",
        ),
        ("change", "nota.stop_slot({trackId:tracks[0].id})"),
        ("change", "nota.stop_slot({trackId:tracks[3].id})"),
        ("change", "nota.stop_slot({trackId:0})"),
        ("change", "nota.stop_slot({trackId:4294967296})"),
        ("change", "nota.stop_slot({trackId:String(tracks[1].id)})"),
        ("change", "nota.back_to_arrangement({trackId:tracks[0].id})"),
        ("change", "nota.back_to_arrangement({trackId:NaN})"),
        (
            "change",
            "nota.stop_all_session(); nota.launch_scene({scene:0})",
        ),
        ("change", "nota.stop_all_session(); nota.play()"),
        ("change", "nota.undo(); nota.stop_all_session()"),
        (
            "destroy",
            "nota.set_tempo({bpm:133}); nota.stop_all_session()",
        ),
        (
            "destroy",
            "nota.launch_scene({get scene(){nota.stop_all_session();return 0;}})",
        ),
    ] {
        let mut stage = |source: &str| {
            let tool = put(&mut session, 1, ScriptAssetKind::Tool, source);
            host.approve(tool.fingerprint());
            let run = host.prepare_bundle(&session, &tool, json!({})).unwrap();
            host.execute(
                run.with_history_actions(&session)
                    .unwrap()
                    .with_playback_controls(&session, 3)
                    .unwrap(),
                &token,
            )
        };
        let source = format!(
            "tool({{name:'Invalid',can:'{access}',run(){{
                const tracks=nota.get_overview().tracks;
                try {{{body}}} catch(e) {{}}
            }}}});"
        );
        if access == "read" {
            assert!(stage(&source).is_err(), "{body}");
        } else {
            refused(&source, stage);
        }
    }

    let probe = put(
        &mut session,
        1,
        ScriptAssetKind::Tool,
        r#"tool({name:'Probe',can:'change',run(){
            try { nota.describe('launch_scene'); } catch (e) {
                return typeof nota.launch_scene;
            }
            throw new Error('playback is discoverable without its grant');
        }});"#,
    );
    host.approve(probe.fingerprint());
    let run = host.prepare_bundle(&session, &probe, json!({})).unwrap();
    let staged = host.execute(run, &token).unwrap();
    let reply = host.commit(&mut session, staged, &token).unwrap();
    assert_eq!(reply.result, json!("undefined"));
}

#[test]
fn script_session_playback_grant_stays_with_the_direct_tool() {
    let mut session = session_playback_project();
    let nested = put(
        &mut session,
        1,
        ScriptAssetKind::Tool,
        "tool({name:'Nested',can:'change',run(){return typeof nota.launch_scene;}});",
    );
    let direct = put(
        &mut session,
        2,
        ScriptAssetKind::Tool,
        "tool({name:'Direct',can:'change',run(){return [typeof nota.launch_scene,nota.user_nested()];}});",
    );
    let caller = host();
    let target = host();
    caller.approve(direct.fingerprint());
    let grants = [grant(&target, &session, &nested)];
    let token = Cancellation::default();
    let run = caller
        .prepare_bundle_with_tools(&session, &direct, json!({}), &grants)
        .unwrap()
        .with_playback_controls(&session, 7)
        .unwrap();
    let result = caller.execute(run, &token).unwrap();
    let result = caller.commit(&mut session, result, &token).unwrap();
    assert_eq!(result.result, json!(["function", "undefined"]));
}

#[test]
fn script_session_playback_can_discover_granted_tools_but_cannot_invoke_them() {
    use ndms_scripts::PlaybackAction;
    use ndms_session::SessionAction;

    let mut session = session_playback_project();
    let reader = put(
        &mut session,
        1,
        ScriptAssetKind::Tool,
        "tool({name:'Readout',can:'read',run(){return 42;}});",
    );
    let caller = host();
    let target = host();
    let grants = [grant(&target, &session, &reader)];
    let token = Cancellation::default();
    let mut stage = |body| {
        let direct = put(
            &mut session,
            2,
            ScriptAssetKind::Tool,
            &format!("tool({{name:'Direct',can:'change',run(){{{body}}}}});"),
        );
        caller.approve(direct.fingerprint());
        let run = caller
            .prepare_bundle_with_tools(&session, &direct, json!({}), &grants)
            .unwrap()
            .with_playback_controls(&session, 7)
            .unwrap();
        caller.execute(run, &token)
    };
    for body in [
        "nota.describe('user_readout'); return nota.stop_all_session();",
        "if (!nota.list().some(op => op.name === 'user_readout')) throw new Error('missing readout'); return nota.stop_all_session();",
    ] {
        assert_eq!(
            stage(body).unwrap().transport_action(),
            Some(PlaybackAction::Session(SessionAction::StopAll)),
            "{body}"
        );
    }
    for body in [
        "nota.user_readout(); return nota.stop_all_session();",
        "nota.stop_all_session(); return nota.user_readout();",
        "nota.user_readout(); nota.list(); return nota.stop_all_session();",
        "nota.stop_all_session(); nota.list(); return nota.user_readout();",
    ] {
        assert!(
            matches!(
                stage(body),
                Err(ScriptError::Rejected(message))
                    if message == "history or playback must be the only action in a run"
            ),
            "{body}"
        );
    }
}

#[test]
fn theme_actions_are_direct_only_and_cannot_be_combined_with_user_tool_calls() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let host = host();
    let lease = Arc::new(());
    let reader = put(
        &mut session,
        1,
        ScriptAssetKind::Tool,
        r#"tool({name:'Inspect theme commands', can:'read', run() {
            if (typeof nota.preview_theme !== 'undefined' || typeof nota.revert_try_on !== 'undefined') {
                throw Error('nested scope inherited theme permission');
            }
            return 'theme commands hidden';
        }});"#,
    );
    let caller = put(
        &mut session,
        2,
        ScriptAssetKind::Tool,
        r#"tool({name:'Theme caller', run() {
            const scope = nota.user_inspect_theme_commands();
            if (scope !== 'theme commands hidden') throw Error('wrong nested scope');
            nota.revert_try_on();
        }});"#,
    );
    let reader_grant = grant(&host, &session, &reader);
    host.approve(caller.fingerprint());
    let inspect = host.prepare_bundle_inspection(&session, &caller).unwrap();
    assert!(
        inspect
            .with_theme_actions(true, true, true, Arc::downgrade(&lease))
            .is_err()
    );

    let cancel = Cancellation::default();
    let inspect = host.prepare_bundle_inspection(&session, &caller).unwrap();
    let staged = host.execute(inspect, &cancel).unwrap();
    let declaration = host
        .finish_inspection(staged, &cancel)
        .unwrap()
        .tool
        .unwrap();
    let published = host
        .prepare_published_tool(&session, &caller, &declaration, json!({}))
        .unwrap();
    assert!(
        published
            .with_theme_actions(true, true, true, Arc::downgrade(&lease))
            .is_err()
    );

    let run = host
        .prepare_bundle_with_tools(
            &session,
            &caller,
            json!({}),
            std::slice::from_ref(&reader_grant),
        )
        .unwrap()
        .with_theme_actions(true, false, true, Arc::downgrade(&lease))
        .unwrap();
    match host.execute(run, &cancel) {
        Err(ScriptError::Rejected(reason)) => assert!(
            reason.contains("theme request must be the only action"),
            "{reason}"
        ),
        Err(error) => panic!("unexpected error for mixed theme request: {error}"),
        Ok(_) => panic!("theme request mixed with user tool invocation was not rejected"),
    }
}

#[test]
fn script_recorder_operations_are_isolated_single_owner_requests() {
    use ndms_scripts::{PlaybackAction, RecorderCommand, ScriptTransport};

    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "sceneCount":2,
                "tracks":[{"type":1,"armed":true,"instrument":{"kind":0}}]
            }))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let host = host();
    let cases = [
        (
            "record_session_slot",
            json!({"trackId":track,"scene":1}),
            RecorderCommand::RecordSlot { track, scene: 1 },
        ),
        (
            "record_session_scene",
            json!({"scene":1}),
            RecorderCommand::RecordScene { scene: 1 },
        ),
        (
            "stop_session_record_slot",
            json!({"trackId":track}),
            RecorderCommand::StopSlot { track },
        ),
        ("stop_session_record", json!({}), RecorderCommand::Stop {}),
        ("retry_take", json!({}), RecorderCommand::RetryTake {}),
    ];
    for (i, (name, args, action)) in cases.into_iter().enumerate() {
        let source = format!(
            "tool({{can:'change',run(){{if(nota.play || !nota.list().some(t=>t.name==='{name}')) throw Error('wrong scope');return nota.{name}({args});}}}});"
        );
        let bundle = put(&mut session, i + 1, ScriptAssetKind::Tool, &source);
        host.approve(bundle.fingerprint());
        let cancel = Cancellation::default();
        let prepare =
            |session: &ProjectSession| host.prepare_bundle(session, &bundle, json!({})).unwrap();
        assert!(host.execute(prepare(&session), &cancel).is_err());
        let stage = |session: &ProjectSession| {
            host.execute(
                prepare(session)
                    .with_recorder_controls(session, 10)
                    .unwrap(),
                &cancel,
            )
            .unwrap()
        };
        let staged = stage(&session);
        assert_eq!(
            staged.transport_action(),
            Some(PlaybackAction::Recorder(action))
        );
        assert!(host.commit(&mut session, staged, &cancel).is_err());
        let staged = stage(&session);
        let mut dispatched = false;
        host.commit_transport_action(
            &mut session,
            staged,
            &cancel,
            10,
            ScriptTransport::default(),
            &mut |_, request| {
                assert_eq!(request, PlaybackAction::Recorder(action));
                dispatched = true;
                Ok(())
            },
        )
        .unwrap();
        assert!(dispatched);
    }

    for (i, (access, script)) in [
        ("read", "nota.retry_take({})".to_owned()),
        (
            "change",
            "nota.stop_session_record({unexpected:1})".to_owned(),
        ),
        ("change", "nota.record_session_scene({scene:2})".to_owned()),
        (
            "change",
            "nota.record_session_slot({trackId:0,scene:0})".to_owned(),
        ),
        ("change", "nota.retry_take([])".to_owned()),
        (
            "change",
            "nota.retry_take({toJSON(){return []}})".to_owned(),
        ),
        (
            "change",
            "nota.retry_take({});nota.set_tempo({bpm:140})".to_owned(),
        ),
        (
            "change",
            "nota.stop_session_record({});nota.retry_take({})".to_owned(),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let bundle = put(
            &mut session,
            i + 6,
            ScriptAssetKind::Tool,
            &format!("tool({{can:'{access}',run(){{{script}}}}});"),
        );
        host.approve(bundle.fingerprint());
        let run = host
            .prepare_bundle(&session, &bundle, json!({}))
            .unwrap()
            .with_recorder_controls(&session, 10)
            .unwrap();
        assert!(
            host.execute(run, &Cancellation::default()).is_err(),
            "{script}"
        );
    }
}

#[test]
fn published_batches_share_the_callers_edit_budget_and_grants() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let target = put(
        &mut session,
        1,
        ScriptAssetKind::Tool,
        r#"
        tool({name:"Fill",can:"change",params:{count:int(1,4096),tag:text()},run({count,tag}){
            const trackId = nota.get_overview().tracks[0].id;
            const clipIndex = nota.add_midi_clip({trackId,startBeat:0,lengthBeats:512});
            const notes = Array.from({length:count},(_,i)=>({
                pitch:60,start:i/8,length:0.125,velocity:0.5,articulation:0
            }));
            nota.add_notes({trackId,clipIndex,notes});
            for (let n = 0; count === 4096 && n < 70; n++) {
                nota.rename_track({trackId,name:'x'.repeat(64000)});
            }
            return [clipIndex,nota.get_clip_notes({trackId,clipIndex}).length,tag.length];
        }});
    "#,
    );
    let caller = put(
        &mut session,
        2,
        ScriptAssetKind::Tool,
        r#"
        tool({name:"Caller",can:"change",params:{count:int(1,4096),size:int(1,20000)},run({count,size}){
            nota.add_instrument_track({kind:6});
            const tag = 'x'.repeat(size);
            const first = nota.user_fill({count,tag});
            try {return [first,nota.user_fill({count,tag})];} catch {}
        }});
    "#,
    );
    let host = host();
    let grants = [grant(&host, &session, &target)];
    let published = grant(&host, &session, &caller);
    let cancel = Cancellation::default();
    let run = |session: &ProjectSession, count, size| {
        let run = host.prepare_published_tool_with_tools(
            session,
            &caller,
            published.declaration(),
            json!({"count":count,"size":size}),
            &grants,
        )?;
        host.execute(run, &cancel)
    };
    let stamp = session.stamp();
    let before = session.document().manifest().clone();
    for (count, size, reason) in [
        (4096, 1024, "total edit argument size limit"),
        (1024, 16384, "user tool arguments exceed their size limit"),
    ] {
        assert!(
            matches!(run(&session,count,size),Err(ScriptError::Rejected(e)) if e.contains(reason)),
            "{reason}"
        );
        assert_eq!(session.stamp(), stamp);
    }
    let staged = run(&session, 1024, 1024).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.result, json!([[0, 1024, 1024], [1, 1024, 1024]]));
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let staged = run(&session, 1024, 1024).unwrap();
    host.revoke(target.fingerprint());
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Revoked(_))
    ));
    assert_eq!(session.document().manifest(), &before);
    assert!(session.can_redo());
}

#[test]
fn bulk_calls_preserve_the_eight_tool_depth_limit() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut layers = Vec::new();
    for n in 1..=9 {
        let body = if n == 9 {
            r#"
                const trackId = nota.get_overview().tracks[0].id;
                const clipIndex = nota.add_midi_clip({trackId,startBeat:0,lengthBeats:16});
                const notes = Array.from({length:64},(_,i)=>({pitch:60,start:i/4,length:0.125,velocity:0.5}));
                nota.add_notes({trackId,clipIndex,notes});
                return nota.get_clip_notes({trackId,clipIndex}).length;
            "#.to_owned()
        } else {
            format!("return nota.user_layer_{}();", n + 1)
        };
        layers.push(put(
            &mut session,
            n,
            ScriptAssetKind::Tool,
            &format!("tool({{name:'Layer {n}',run(){{{body}}}}});"),
        ));
    }
    let caller = put(
        &mut session,
        10,
        ScriptAssetKind::Tool,
        r#"
        tool({name:"Caller",params:{deep:yesNo()},run({deep}){
            nota.add_instrument_track({kind:6});
            return deep ? nota.user_layer_1() : nota.user_layer_2();
        }});
    "#,
    );
    let grants = layers
        .iter()
        .map(|layer| grant(&host, &session, layer))
        .collect::<Vec<_>>();
    host.approve(caller.fingerprint());
    let cancel = Cancellation::default();
    let run = |deep| {
        let run = host
            .prepare_bundle_with_tools(&session, &caller, json!({"deep":deep}), &grants)
            .unwrap();
        host.execute(run, &cancel)
    };
    let stamp = session.stamp();
    assert!(
        matches!(run(true),Err(ScriptError::Rejected(reason)) if reason.contains("depth limit"))
    );
    assert_eq!(session.stamp(), stamp);
    let staged = run(false).unwrap();
    assert_eq!(
        host.commit(&mut session, staged, &cancel).unwrap().result,
        64
    );
}
