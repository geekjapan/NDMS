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
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use ndms_project::ProjectDocument;
use ndms_scripts::{
    Cancellation, Fingerprint, ScriptError, ScriptHost, SharedCustomDeviceSource,
    SharedCustomDeviceState, SharedUserToolDeclaration, SharedUserToolDraft, SharedUserToolSource,
    ToolAccess, review_session_script,
};
use ndms_session::{DeviceKind, ProjectSession, Stamp};
use serde_json::{Value, json};

const ID: &str = "abcdefab-cdef-4000-8000-abcdefabcdef";
const PROBE: &str = r#"
tool({can:"read", run() {
    const ops = ["list_user_tools", "read_user_tool", "read_custom_device"];
    const trackId = nota.get_overview().tracks[0].id;
    const errors = function(f) {
        try { f(); return null; } catch (e) { return [e.name, e.tool]; }
    };
    const described = {};
    for (const name of ops) {
        try { described[name] = nota.describe(name).required; }
        catch (error) {
            if (typeof nota[name] !== "undefined") described[name] = error.message;
        }
    }
    return {
        operations: nota.list().filter(x => ops.includes(x.name)).map(x => [x.name, x.safety]),
        missing: ops.filter(name => typeof nota[name] === "undefined"),
        described,
        listed: nota.list_user_tools?.(),
        selected: nota.read_user_tool?.(),
        byId: nota.read_user_tool?.({id:"ABCDEFAB-CDEF-4000-8000-ABCDEFABCDEF"}),
        invalidTools: nota.read_user_tool && [
            errors(() => nota.list_user_tools({path:"/synthetic/private"})),
            errors(() => nota.read_user_tool({id:"00000000-0000-4000-8000-000000000001"})),
            errors(() => nota.read_user_tool({id:8})),
            errors(() => nota.read_user_tool({path:"/synthetic/private"})),
        ],
        effect: nota.read_custom_device?.({trackId, deviceIndex:1}),
        invalidDevices: nota.read_custom_device && [
            errors(() => nota.read_custom_device({trackId, deviceIndex:0})),
            errors(() => nota.read_custom_device({trackId, deviceIndex:2})),
            errors(() => nota.read_custom_device({trackId, deviceIndex:1, path:"/synthetic/private"})),
            errors(() => nota.read_custom_device({trackId, deviceIndex:-1})),
        ],
        forbidden: ["draft_user_tool", "draft_custom_device", "draft_tool_patch", "user_example"]
            .filter(name => name in nota || !errors(() => nota.describe(name)))
    };
}})
"#;

fn fixture() -> (ScriptHost, ProjectSession) {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"devices":[
        {"builtinKind":4}, {"builtinKind":28}, {"builtinKind":28}
    ]}]);
    (
        ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap(),
        ProjectSession::new(document.with_manifest(manifest).unwrap()),
    )
}

fn tool() -> SharedUserToolSource {
    SharedUserToolSource {
        id: ID.into(),
        name: "Example".into(),
        patch: false,
        draft: Some(SharedUserToolDraft {
            source: "log('proposed');".into(),
            request: "Synthetic".into(),
        }),
        source: "log('reviewed');".into(),
        declaration: Some(SharedUserToolDeclaration {
            slug: "example".into(),
            can: ToolAccess::Read,
            json: r#"{"name":"Example","can":"read"}"#.into(),
        }),
    }
}

fn effect(session: &ProjectSession, slot: usize) -> SharedCustomDeviceSource {
    SharedCustomDeviceSource {
        device: session
            .device_id(session.track_id(0).unwrap(), DeviceKind::Audio, slot)
            .unwrap(),
        source: Some("export default device({name:'Reviewed', process(l,r){return [l,r]}})".into()),
        state: SharedCustomDeviceState::Faulted,
        params: vec!["Gain".into(), "Mix".into()],
    }
}

#[test]
fn real_worker_exposes_only_the_owner_shared_sources_in_mcp_shapes() {
    let (host, mut session) = fixture();
    let cancel = Cancellation::default();
    let prepare = |session: &ProjectSession| host.prepare(session, PROBE, json!({}));
    assert!(matches!(prepare(&session), Err(ScriptError::Unapproved(_))));
    host.approve(Fingerprint::of(PROBE).unwrap());
    let staged = host.execute(prepare(&session).unwrap(), &cancel).unwrap();
    let closed = host.commit(&mut session, staged, &cancel).unwrap().result;
    assert_eq!(
        closed,
        json!({
            "operations":[], "described":{}, "forbidden":[],
            "missing":["list_user_tools","read_user_tool","read_custom_device"]
        })
    );

    let run = prepare(&session)
        .unwrap()
        .with_shared_sources(
            session.stamp(),
            Some(tool()),
            vec![effect(&session, 1)],
            || true,
        )
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let read = host.commit(&mut session, staged, &cancel).unwrap().result;
    assert_eq!(
        read["operations"],
        json!([
            ["list_user_tools", "read"],
            ["read_user_tool", "read"],
            ["read_custom_device", "read"]
        ])
    );
    assert_eq!(
        read["described"],
        json!({"list_user_tools":[],"read_user_tool":[],"read_custom_device":["trackId","deviceIndex"]})
    );
    assert_eq!(read["missing"], json!([]));
    assert_eq!(read["forbidden"], json!([]));
    assert_eq!(
        read["listed"],
        json!([{
            "id":ID,"name":"Example","slug":"example","kind":"script","can":"read",
            "enabled":true,"trust":"allowed","hasDraft":true
        }])
    );
    let selected = json!({
        "id": ID, "name": "Example", "source": "log('reviewed');",
        "draftSource": "log('proposed');", "draftRequest": "Synthetic",
        "declarationJson": r#"{"name":"Example","can":"read"}"#
    });
    assert_eq!(read["selected"], selected);
    assert_eq!(read["byId"], selected);
    assert_eq!(
        read["effect"],
        json!({
            "trackId":session.track_id(0).unwrap(),"deviceIndex":1,
            "source":"export default device({name:'Reviewed', process(l,r){return [l,r]}})",
            "draft":null,"state":"stopped by a fault","params":["Gain","Mix"]
        })
    );
    assert_eq!(
        read["invalidTools"],
        json!([
            ["NotaError", "list_user_tools"],
            ["NotaError", "read_user_tool"],
            ["NotaError", "read_user_tool"],
            ["NotaError", "read_user_tool"]
        ])
    );
    assert_eq!(
        read["invalidDevices"],
        Value::Array(vec![json!(["NotaError", "read_custom_device"]); 4])
    );
    assert!(!session.can_undo());
}

#[test]
fn revoked_stale_and_unreviewed_source_shares_are_rejected() {
    let (host, mut session) = fixture();
    let cancel = Cancellation::default();
    host.approve(Fingerprint::of(PROBE).unwrap());
    let stamp = session.stamp();
    let prepare = |session: &ProjectSession| host.prepare(session, PROBE, json!({})).unwrap();
    let current = Arc::new(AtomicBool::new(true));
    let attach = |session: &ProjectSession| {
        let current = current.clone();
        prepare(session).with_shared_sources(stamp, Some(tool()), vec![], move || {
            current.load(Ordering::Acquire)
        })
    };
    assert!(attach(&session).is_ok());
    let stale = Stamp {
        revision: stamp.revision + 1,
        ..stamp
    };
    assert!(
        prepare(&session)
            .with_shared_sources(stale, Some(tool()), vec![], || true)
            .is_err()
    );
    assert!(
        prepare(&session)
            .with_shared_sources(stamp, None, vec![effect(&session, 0)], || true)
            .is_err()
    );
    let mut unreviewed = effect(&session, 1);
    unreviewed.state = SharedCustomDeviceState::Untrusted;
    assert!(
        prepare(&session)
            .with_shared_sources(stamp, None, vec![unreviewed], || true)
            .is_err()
    );

    let run = attach(&session).unwrap();
    current.store(false, Ordering::Release);
    assert!(matches!(
        host.execute(run, &cancel),
        Err(ScriptError::Input(_))
    ));
    current.store(true, Ordering::Release);
    let staged = host.execute(attach(&session).unwrap(), &cancel).unwrap();
    current.store(false, Ordering::Release);
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Input(_))
    ));
    assert_eq!(session.stamp(), stamp);
}

#[test]
fn draft_grant_is_scoped_to_one_checked_tool_and_expires_before_commit() {
    let (host, mut session) = fixture();
    let stamp = session.stamp();
    let cancel = Cancellation::default();
    let source = r#"tool({name:"Propose",can:"change",run() {
        const id = nota.list_user_tools()[0].id;
        return nota.draft_user_tool({id,source:"throw new Error('proposal was run');"});
    }})"#;
    host.approve(Fingerprint::of(source).unwrap());
    let current = Arc::new(AtomicBool::new(true));
    let prepare = |session: &ProjectSession, has_draft: bool| {
        let lease = current.clone();
        let mut selected = tool();
        selected.draft = selected.draft.filter(|_| has_draft);
        host.prepare(session, source, json!({}))
            .unwrap()
            .with_tool_drafts()
            .unwrap()
            .with_shared_sources(stamp, Some(selected), vec![], move || {
                lease.load(Ordering::Acquire)
            })
            .unwrap()
    };
    assert!(host.execute(prepare(&session, true), &cancel).is_err());
    let staged = host.execute(prepare(&session, false), &cancel).unwrap();
    current.store(false, Ordering::Release);
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    current.store(true, Ordering::Release);
    let staged = host.execute(prepare(&session, false), &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(result.result, ID);
    let Some(ndms_scripts::EditorDraft::Tool(draft)) = result.draft else {
        panic!("missing tool draft")
    };
    assert_eq!(draft.id, ID);
    assert!(!draft.new);
    assert!(matches!(
        draft.content,
        ndms_scripts::DraftContent::JavaScript(_)
    ));
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

#[test]
fn caught_draft_errors_still_discard_edits_and_read_only_proposals() {
    let (host, session) = fixture();
    let cancel = Cancellation::default();
    for (can, body) in [
        ("read", "nota.draft_user_tool({source:'0'})"),
        (
            "change",
            "nota.set_tempo({bpm:144}); nota.draft_user_tool({source:'0'})",
        ),
        (
            "change",
            "nota.draft_user_tool({source:'0'}); nota.set_tempo({bpm:144})",
        ),
        (
            "change",
            "nota.draft_user_tool({source:'0',request:'a'.repeat(513)})",
        ),
        ("change", "nota.draft_user_tool({source:'0',patch:'{}'})"),
        ("change", "nota.draft_tool_patch({patch:'{}',extra:1})"),
    ] {
        let source =
            format!("tool({{name:'Propose',can:'{can}',run(){{try{{{body}}}catch(_){{}}}}}})");
        let stage = |source: &str| {
            host.approve(Fingerprint::of(source).unwrap());
            let run = host
                .prepare(&session, source, json!({}))
                .unwrap()
                .with_tool_drafts()
                .unwrap();
            host.execute(run, &cancel)
        };
        if can == "read" {
            assert!(stage(&source).is_err(), "{can}: {body}");
        } else {
            refused(&source, stage);
        }
    }
    assert!(!session.can_undo());
}

#[test]
fn reviewed_sources_cannot_be_attached_to_inspect_event_or_published_execution() {
    let (host, _) = fixture();
    let root = tempfile::tempdir().unwrap();
    let bundle = root.path().join("synthetic.nota");
    std::fs::create_dir_all(bundle.join("scripting")).unwrap();
    std::fs::write(
        bundle.join("project.json"),
        json!({
            "formatVersion":38, "transport":{"bpm":120},
            "scripting":{"items":[{"kind":"script","id":ID,"file":"scripting/item.js",
                "name":"Synthetic","enabled":true}]}
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        bundle.join("scripting/item.js"),
        r#"
        on("beat", () => {});
        tool({name:"Probe", can:"read", run() { return typeof nota.read_user_tool; }})
    "#,
    )
    .unwrap();
    let session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let reviewed = review_session_script(&session, 0).unwrap();
    host.approve(reviewed.fingerprint());
    let stamp = session.stamp();
    let cancel = Cancellation::default();
    let attach = |run: ndms_scripts::ScriptRun| {
        run.with_shared_sources(stamp, Some(tool()), vec![], || true)
    };
    let inspect = || host.prepare_bundle_inspection(&session, &reviewed).unwrap();
    let direct = || host.prepare_bundle(&session, &reviewed, json!({})).unwrap();
    assert!(
        direct()
            .with_tool_drafts()
            .unwrap()
            .with_version_annotations(stamp, json!([]), || true)
            .is_err()
    );
    assert!(
        direct()
            .with_version_annotations(stamp, json!([]), || true)
            .unwrap()
            .with_tool_drafts()
            .is_err()
    );
    assert!(inspect().with_tool_drafts().is_err());
    assert!(matches!(attach(inspect()), Err(ScriptError::Input(_))));
    let staged = host.execute(inspect(), &cancel).unwrap();
    let inspection = host.finish_inspection(staged, &cancel).unwrap();
    let published = host
        .prepare_published_tool(
            &session,
            &reviewed,
            inspection.tool.as_ref().unwrap(),
            json!({}),
        )
        .unwrap();
    let check = host
        .prepare_published_tool(
            &session,
            &reviewed,
            inspection.tool.as_ref().unwrap(),
            json!({}),
        )
        .unwrap();
    assert!(check.with_tool_drafts().is_err());
    assert!(matches!(attach(published), Err(ScriptError::Input(_))));
    let watch = host
        .start_listeners(&session, &reviewed, &inspection)
        .unwrap();
    let event = watch
        .prepare_event(&host, &session, "beat", json!({"beat":1}))
        .unwrap()
        .unwrap();
    assert!(matches!(attach(event), Err(ScriptError::Input(_))));
}

#[test]
fn custom_draft_is_limited_to_the_shared_insert_and_owner_review() {
    let (host, mut session) = fixture();
    let cancel = Cancellation::default();
    let stamp = session.stamp();
    let source = r#"tool({name:"Suggest an insert",can:"change",run() {
        const op = "draft_custom_device";
        if (typeof nota[op] === "undefined") {
            try { nota.describe(op); } catch (_) { return "hidden"; }
            throw Error("leaked draft schema");
        }
        const trackId = nota.get_overview().tracks[0].id;
        if (!nota.describe(op).properties.deviceIndex) throw Error("missing draft schema");
        return nota.draft_custom_device({trackId, deviceIndex:1, request:"Quiet",
            source:"export default device({process(l,r){return [l*0.5,r*0.5]}});"});
    }})"#;
    host.approve(Fingerprint::of(source).unwrap());
    let current = Arc::new(AtomicBool::new(true));
    let run = |session: &ProjectSession, slot: Option<usize>| {
        let lease = current.clone();
        let run = host
            .prepare(session, source, json!({}))
            .unwrap()
            .with_tool_drafts()
            .unwrap();
        if let Some(slot) = slot {
            run.with_shared_sources(stamp, None, vec![effect(session, slot)], move || {
                lease.load(Ordering::Acquire)
            })
            .unwrap()
        } else {
            run
        }
    };
    let closed = host.execute(run(&session, None), &cancel).unwrap();
    let closed = host.commit(&mut session, closed, &cancel).unwrap();
    assert_eq!(closed.result, "hidden");
    assert!(closed.draft.is_none());
    assert!(host.execute(run(&session, Some(2)), &cancel).is_err());
    let revoked = host.execute(run(&session, Some(1)), &cancel).unwrap();
    current.store(false, Ordering::Release);
    assert!(host.commit(&mut session, revoked, &cancel).is_err());
    current.store(true, Ordering::Release);
    let staged = host.execute(run(&session, Some(1)), &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let Some(ndms_scripts::EditorDraft::CustomDevice {
        track,
        slot,
        source,
        request,
    }) = result.draft
    else {
        panic!("missing device draft");
    };
    assert_eq!(Some(track), session.track_id(0));
    assert_eq!(slot, 1);
    assert!(source.contains("l*0.5"));
    assert_eq!(request, "Quiet");
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}
