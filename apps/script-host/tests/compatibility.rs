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

use std::fs;
use std::path::{Path, PathBuf};

use ndms_project::ProjectDocument;
use ndms_scripts::{
    BundleScript, BundleScriptKind, Cancellation, ScriptError, ScriptHost, ScriptInspection,
    ToolAccess, review_bundle_script,
};
use ndms_session::{Command, ProjectSession, TrackKind};
use serde_json::{Value, json};

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn bundle(kind: &str, source: &str) -> (tempfile::TempDir, PathBuf, ProjectSession) {
    let scratch = tempfile::tempdir().unwrap();
    let bundle = scratch.path().join("synthetic.nota");
    fs::create_dir_all(bundle.join("scripting")).unwrap();
    let file = if kind == "toolPatch" {
        "scripting/item.patch.json"
    } else {
        "scripting/item.js"
    };
    fs::write(bundle.join(file), source).unwrap();
    let manifest = json!({
        "formatVersion":38, "transport":{"bpm":120},
        "scripting":{"items":[{"kind":kind,"id":"synthetic","file":file,"name":"Synthetic",
            "enabled":true,"fingerprint":"untrusted manifest value","draft":{"source":"throw true"}}]}
    });
    fs::write(bundle.join("project.json"), manifest.to_string()).unwrap();
    let session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    (scratch, bundle, session)
}

fn inspect(host: &ScriptHost, session: &ProjectSession, review: &BundleScript) -> ScriptInspection {
    let cancel = Cancellation::default();
    let run = host.prepare_bundle_inspection(session, review).unwrap();
    host.finish_inspection(host.execute(run, &cancel).unwrap(), &cancel)
        .unwrap()
}

fn tempo(session: &ProjectSession) -> f64 {
    session.document().manifest()["transport"]["bpm"]
        .as_f64()
        .unwrap()
}

#[test]
fn declaration_inspection_exposes_no_operations() {
    let (_scratch, _bundle, session) = bundle(
        "script",
        r#"
        if (Object.keys(nota).length || Object.isExtensible(nota)) throw Error("not empty");
        tool({name:"Inspect only", can:"read", run() { return nota.get_transport(); }});
        "#,
    );
    let host = host();
    let review = review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let inspection = inspect(&host, &session, &review);
    assert_eq!(inspection.tool.unwrap().name, "Inspect only");
}

#[test]
fn inspection_runs_no_handler_and_published_tool_keeps_its_declared_contract() {
    let (_scratch, _bundle, mut session) = bundle(
        "script",
        r#"
// Synthetic script with a Nota-style exported declaration.
export  default  tool({
  name: " Set BPM! ",
  description: "Bounded tempo change",
  can: nota.get_transport && nota.get_transport().bpm > 130 ? "read" : "change",
  params: { target: number(80, 160, 111).describe("Tempo") },
  run({target}) { nota.set_tempo({bpm:target}); return target; }
});
"#,
    );
    let host = host();
    let review = review_bundle_script(session.document(), 0).unwrap();
    assert!(matches!(
        host.prepare_bundle_inspection(&session, &review),
        Err(ScriptError::Unapproved(_))
    ));
    host.approve(review.fingerprint());
    let inspection = inspect(&host, &session, &review);
    assert_eq!(tempo(&session), 120.);
    assert!(!session.can_undo());
    let declaration = inspection.tool.unwrap();
    assert_eq!(declaration.mcp_name(), "user_set_bpm");
    assert_eq!(declaration.can, ToolAccess::Change);
    assert_eq!(
        declaration.input_schema()["properties"]["target"]["default"],
        111
    );
    assert!(
        host.prepare_published_tool(&session, &review, &declaration, json!({"target":850}))
            .is_err()
    );
    assert!(
        host.prepare_published_tool(&session, &review, &declaration, json!({"newArg":111}))
            .is_err()
    );

    let cancel = Cancellation::default();
    let run = host
        .prepare_published_tool(&session, &review, &declaration, json!({}))
        .unwrap();
    let result = host
        .commit(&mut session, host.execute(run, &cancel).unwrap(), &cancel)
        .unwrap();
    assert_eq!(result.result, 111);
    assert_eq!(tempo(&session), 111.);
    session.undo(result.stamp).unwrap();
    assert_eq!(tempo(&session), 120.);
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 140. }])
        .unwrap();
    let run = host
        .prepare_published_tool(&session, &review, &declaration, json!({}))
        .unwrap();
    assert!(matches!(
        host.execute(run, &cancel),
        Err(ScriptError::Rejected(_))
    ));
    assert_eq!(tempo(&session), 140.);
}

#[test]
fn source_identity_is_rechecked_on_disk_before_apply_and_links_are_rejected() {
    let (scratch, bundle, mut session) = bundle("script", "nota.set_tempo({bpm: 105});");
    let host = host();
    let review = review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let cancel = Cancellation::default();
    let run = host.prepare_bundle(&session, &review, json!({})).unwrap();
    let result = host.execute(run, &cancel).unwrap();
    let path = bundle.join(review.reference());
    fs::write(&path, "nota.set_tempo({bpm: 102});").unwrap();
    assert!(matches!(
        host.commit(&mut session, result, &cancel),
        Err(ScriptError::Input(_))
    ));
    assert_eq!(tempo(&session), 120.);
    assert!(!session.can_undo());
    let changed = review_bundle_script(session.document(), 0).unwrap();
    assert!(!host.is_approved(changed.fingerprint()));
    fs::remove_file(&path).unwrap();
    let outside = scratch.path().join("sibling.js");
    fs::write(&outside, review.source()).unwrap();
    std::os::unix::fs::symlink(outside, path).unwrap();
    assert!(review_bundle_script(session.document(), 0).is_err());
}

fn tempo_patch() -> Value {
    json!({
        "format":"nota.patch", "formatVersion":1, "kind":"tool",
        "meta":{"name":"Tempo Patch"}, "layout":{"start":[20,40]},
        "blocks":[
            {"id":"start","type":"event.run"},
            {"id":"target","type":"value.param","params":{"name":"target","kind":"number","min":80,"max":160,"default":105}},
            {"id":"tempo","type":"op.set_tempo"}
        ],
        "wires":[{"from":"start.fired","to":"tempo.run"},{"from":"target.out","to":"tempo.bpm"}]
    })
}

#[test]
fn nota_tool_patch_lowers_into_same_transaction_and_refuses_invalid_graph() {
    let patch = tempo_patch();
    let (_scratch, project_path, mut session) = bundle("toolPatch", &patch.to_string());
    let host = host();
    let review = review_bundle_script(session.document(), 0).unwrap();
    assert_eq!(review.kind(), BundleScriptKind::ToolPatch);
    assert!(matches!(
        host.prepare_bundle(&session, &review, json!({})),
        Err(ScriptError::Unapproved(_))
    ));
    host.approve(review.fingerprint());
    let declaration = inspect(&host, &session, &review).tool.unwrap();
    assert_eq!(declaration.mcp_name(), "user_tempo_patch");
    let cancel = Cancellation::default();
    let run = host
        .prepare_bundle(&session, &review, json!({"target":145}))
        .unwrap();
    let result = host
        .commit(&mut session, host.execute(run, &cancel).unwrap(), &cancel)
        .unwrap();
    assert_eq!(tempo(&session), 145.);
    session.undo(result.stamp).unwrap();

    let mut cyclic = patch;
    let blocks = cyclic["blocks"].as_array_mut().unwrap();
    blocks.push(json!({"id":"again","type":"logic.print","params":{"value":"cycle"}}));
    cyclic["wires"].as_array_mut().unwrap().extend([
        json!({"from":"tempo.done","to":"again.run"}),
        json!({"from":"again.done","to":"tempo.run"}),
    ]);
    fs::write(project_path.join(review.reference()), cyclic.to_string()).unwrap();
    let review = review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    assert!(matches!(
        host.prepare_bundle(&session, &review, json!({})),
        Err(ScriptError::Rejected(_))
    ));
    assert_eq!(tempo(&session), 120.);
}

#[test]
fn listener_matches_filters_and_restores_on_stop_revoke_or_edit() {
    let (_scratch, _bundle, mut session) = bundle(
        "script",
        r#"
        on("beat", ({beat}) => nota.set_tempo({bpm:120 + beat}), {beat: 2});
        on("bar", ({bar}) => nota.set_tempo({bpm:130 + bar}), {onStop:"keep"});
    "#,
    );
    let host = host();
    let review = review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let inspection = inspect(&host, &session, &review);
    assert_eq!(inspection.listeners.len(), 2);
    assert!(inspection.tool.is_none());
    let mut listener = host
        .start_listeners(&session, &review, &inspection)
        .unwrap();
    assert!(
        listener
            .prepare_event(&host, &session, "beat", json!({"beat":1}))
            .unwrap()
            .is_none()
    );
    let staged = common::in_time(|| {
        let run = listener
            .prepare_event(&host, &session, "beat", json!({"beat":2}))
            .unwrap()
            .unwrap();
        assert!(
            listener
                .prepare_event(&host, &session, "beat", json!({"beat":2}))
                .unwrap()
                .is_none()
        );
        host.execute(run, listener.cancellation())
    })
    .unwrap();
    listener.apply_event(&host, &mut session, staged).unwrap();
    assert_eq!(tempo(&session), 120.);
    assert_eq!(
        listener.preview(&session).unwrap().manifest()["transport"]["bpm"],
        122.
    );
    assert!(!session.can_undo());
    let staged = common::in_time(|| {
        let run = listener
            .prepare_event(&host, &session, "bar", json!({"bar":3}))
            .unwrap()
            .unwrap();
        host.execute(run, listener.cancellation())
    })
    .unwrap();
    listener.apply_event(&host, &mut session, staged).unwrap();
    assert_eq!(tempo(&session), 133.);
    assert!(listener.preview(&session).is_none());

    let staged = common::in_time(|| {
        let run = listener
            .prepare_event(&host, &session, "beat", json!({"beat":2}))
            .unwrap()
            .unwrap();
        host.execute(run, listener.cancellation())
    })
    .unwrap();
    listener.apply_event(&host, &mut session, staged).unwrap();
    host.revoke(review.fingerprint());
    assert!(listener.preview(&session).is_none());
    host.approve(review.fingerprint());
    assert!(matches!(
        listener.prepare_event(&host, &session, "beat", json!({"beat":2})),
        Err(ScriptError::Revoked(_))
    ));
    listener.stop();
    assert_eq!(tempo(&session), 133.);
}

#[test]
fn listener_mixer_preview_restores_on_stop() {
    let (_scratch, _bundle, mut session) = bundle(
        "script",
        r#"
        on("transportStart", () => {
            const {id: trackId} = nota.get_overview().tracks[0];
            const [{bus}] = nota.list_returns();
            nota.set_send({trackId, returnBus: bus, level: 0.5});
            nota.set_track_color({trackId, colorIndex: 4});
            nota.rename_track({trackId, name: "Watching"});
            nota.set_track_mute({trackId, mute:true});
            nota.set_track_solo({trackId, solo:true});
        });
        on("bar", () => nota.set_tempo({bpm:135}));
        "#,
    );
    let stamp = session
        .apply(
            session.stamp(),
            &[
                Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Synthetic".into(),
                },
                Command::CreateTrack {
                    kind: TrackKind::Return,
                    name: "Room".into(),
                },
            ],
        )
        .unwrap();
    let host = host();
    let review = review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let mut listener = host
        .start_listeners(&session, &review, &inspect(&host, &session, &review))
        .unwrap();
    let staged = common::in_time(|| {
        let run = listener
            .prepare_event(&host, &session, "transportStart", json!({"beat": 0}))
            .unwrap()
            .unwrap();
        host.execute(run, listener.cancellation())
    })
    .unwrap();
    listener.apply_event(&host, &mut session, staged).unwrap();
    let preview = listener.preview(&session).unwrap().manifest();
    assert_eq!(preview["tracks"][0]["sends"][0], 0.5);
    assert_eq!(preview["tracks"][0]["colorIndex"], 4);
    let staged = common::in_time(|| {
        let run = listener
            .prepare_event(&host, &session, "bar", json!({"bar": 2}))
            .unwrap()
            .unwrap();
        host.execute(run, listener.cancellation())
    })
    .unwrap();
    listener.apply_event(&host, &mut session, staged).unwrap();
    let preview = listener.preview(&session).unwrap().manifest();
    assert_eq!(preview["transport"]["bpm"], 135.);
    assert_eq!(preview["tracks"][0]["sends"][0], 0.5);
    assert_eq!(preview["tracks"][0]["colorIndex"], 4);
    assert_eq!(preview["tracks"][0]["name"], "Watching");
    assert_eq!(preview["tracks"][0]["solo"], true);
    assert_eq!(preview["tracks"][0]["muteBeforeSolo"], true);
    assert_eq!(session.stamp(), stamp);

    let track = session.track_id(0).unwrap();
    let stamp = session
        .apply(
            stamp,
            &[Command::SetTrackColor {
                track,
                color_index: 9,
            }],
        )
        .unwrap();
    listener.refresh_preview(&session).unwrap();
    let preview = listener.preview(&session).unwrap().manifest();
    assert_eq!(preview["tracks"][0]["colorIndex"], 9);
    assert_eq!(preview["tracks"][0]["name"], "Watching");
    listener.stop();
    assert!(listener.preview(&session).is_none());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(
        session.document().manifest()["tracks"][0]["name"],
        "Synthetic"
    );
    assert_eq!(session.document().manifest()["tracks"][0]["colorIndex"], 9);
    assert_eq!(session.document().manifest()["tracks"][0]["sends"][0], 0);
    let stamp = session.undo(stamp).unwrap();
    assert_eq!(session.document().manifest()["tracks"][0]["colorIndex"], -1);
    session.redo(stamp).unwrap();
    assert_eq!(session.document().manifest()["tracks"][0]["colorIndex"], 9);
}

#[cfg(unix)]
#[test]
fn listener_execution_budget_excludes_process_startup() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let (scratch, _bundle, session) = bundle("script", "on('beat', () => nota.get_transport())");
    let wrapper = scratch.path().join("slow-launch");
    symlink(
        env!("CARGO_BIN_EXE_ndms-script-host"),
        scratch.path().join("worker"),
    )
    .unwrap();
    fs::write(
        &wrapper,
        "#!/bin/sh\n/bin/sleep 0.1 || exit 1\nexec ./worker\n",
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let host = ScriptHost::new(&wrapper).unwrap();
    let review = review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let listener = host
        .start_listeners(&session, &review, &inspect(&host, &session, &review))
        .unwrap();
    common::in_time(|| {
        let run = listener
            .prepare_event(&host, &session, "beat", json!({}))
            .unwrap()
            .unwrap();
        host.execute(run, listener.cancellation())
    })
    .unwrap();
}

#[test]
fn stopped_or_over_budget_listener_cannot_apply_edits() {
    let (_scratch, _bundle, mut session) = bundle(
        "script",
        r#"
        on("beat", () => nota.set_tempo({bpm:125}));
        on("bar", () => { nota.set_tempo({bpm:125}); for (;;) {} });
    "#,
    );
    let host = host();
    let review = review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let mut listener = host
        .start_listeners(&session, &review, &inspect(&host, &session, &review))
        .unwrap();
    let over_budget = listener
        .prepare_event(&host, &session, "bar", json!({}))
        .unwrap()
        .unwrap();
    assert!(matches!(
        host.execute(over_budget, listener.cancellation()),
        Err(ScriptError::Rejected(reason))
            if reason == "interpreter work limit reached" || reason == "time limit reached"
    ));
    let staged = common::in_time(|| {
        let run = listener
            .prepare_event(&host, &session, "beat", json!({}))
            .unwrap()
            .unwrap();
        host.execute(run, listener.cancellation())
    })
    .unwrap();
    listener.stop();
    assert!(matches!(
        listener.apply_event(&host, &mut session, staged),
        Err(ScriptError::Cancelled)
    ));
    assert!(listener.preview(&session).is_none());
    assert_eq!(tempo(&session), 120.);
    assert!(!session.can_undo());
}

#[test]
fn imported_legacy_exchange_needs_fresh_local_approval() {
    let (_scratch, _bundle, mut session) = bundle("script", "log('unused fixture');");
    let host = host();
    let text = json!({
        "format":"nota.tool", "formatVersion":1,
        "id":"e7b3519b-750d-46a4-9ea5-b2b40c7cbe34", "kind":"toolPatch",
        "name":"Portable tool", "author":"Synthetic fixture", "source":tempo_patch().to_string()
    });
    let imported = ndms_scripts::read_nota_tool(&text.to_string()).unwrap();
    assert_eq!(imported.name(), "Portable tool");
    assert_eq!(imported.kind(), BundleScriptKind::ToolPatch);
    assert!(matches!(
        host.prepare_imported(&session, &imported, json!({})),
        Err(ScriptError::Unapproved(_))
    ));
    host.approve(imported.fingerprint());
    let cancel = Cancellation::default();
    let run = host
        .prepare_imported(&session, &imported, json!({}))
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert!(matches!(
        host.commit(&mut session, staged, &Cancellation::default()),
        Err(ScriptError::Input(_))
    ));
    let run = host
        .prepare_imported(&session, &imported, json!({}))
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(tempo(&session), 105.);
}

#[test]
fn controller_patch_reads_its_staged_curve_through_the_allowlist() {
    let patch = json!({
        "format":"nota.patch", "formatVersion":1, "kind":"tool",
        "meta":{"name":"Controller Patch"},
        "blocks":[
            {"id":"start","type":"event.run"},
            {"id":"overview","type":"op.get_overview"},
            {"id":"track","type":"value.get","params":{"path":"tracks.0.id"}},
            {"id":"set","type":"op.set_clip_controller","params":{
                "clipIndex":0,"ctl":"aftertouch","points":[{"beat":0,"value":0.1}]
            }},
            {"id":"get","type":"op.get_clip_controllers","params":{"clipIndex":0}},
            {"id":"print","type":"logic.print"}
        ],
        "wires":[
            {"from":"start.fired","to":"overview.run"},
            {"from":"overview.done","to":"set.run"},
            {"from":"overview.result","to":"track.from"},
            {"from":"track.out","to":"set.trackId"},
            {"from":"set.done","to":"get.run"},
            {"from":"track.out","to":"get.trackId"},
            {"from":"get.done","to":"print.run"},
            {"from":"get.result","to":"print.value"}
        ]
    });
    let (_scratch, _bundle, session) = bundle("toolPatch", &patch.to_string());
    let doc = session.document();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([{"type":1,"midiClips":[{"startBeat":0,"lengthBeats":4}]}]);
    let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
    let before = session.document().manifest().clone();
    let host = host();
    let review = review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let cancel = Cancellation::default();
    let run = host.prepare_bundle(&session, &review, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);

    let outcome = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(outcome.log.len(), 1);
    assert_eq!(
        serde_json::from_str::<Value>(&outcome.log[0]).unwrap(),
        json!([{"ctl":129,"name":"Channel pressure","points":[{"beat":0,"value":0.1}]}])
    );
    assert_eq!(
        session.document().manifest()["tracks"][0]["midiClips"][0]["controllers"],
        json!([{"ctl":129,"beats":[0.0],"values":[f64::from(0.1_f32)]}])
    );
    session.undo(outcome.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);
}

#[test]
fn listeners_cannot_stage_track_creation_even_with_keep() {
    let (_scratch, _bundle, session) = bundle(
        "script",
        r#"on("bar", () => { try { nota.add_audio_track(); } catch (_) {} }, {onStop:"keep"});"#,
    );
    let host = host();
    let review = review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let declaration = inspect(&host, &session, &review);
    let listener = host
        .start_listeners(&session, &review, &declaration)
        .unwrap();
    let result = common::in_time(|| {
        let run = listener
            .prepare_event(&host, &session, "bar", json!({"beat": 4, "bar": 1}))
            .unwrap()
            .unwrap();
        host.execute(run, listener.cancellation())
    })
    .map(|_| ());
    assert!(
        matches!(result, Err(ScriptError::Rejected(_))),
        "{result:?}"
    );
    assert!(listener.preview(&session).is_none());
    assert!(!session.can_undo());
}

#[test]
fn track_creation_patch_can_feed_its_id_to_a_following_edit() {
    let mut patch = json!({
        "format":"nota.patch", "formatVersion":1, "kind":"tool",
        "meta":{"name":"Synthetic track"},
        "blocks":[
            {"id":"start","type":"event.run"},
            {"id":"add","type":"op.add_audio_track"},
            {"id":"rename","type":"op.rename_track","params":{"name":"Renamed"}}
        ],
        "wires":[
            {"from":"start.fired","to":"add.run"},
            {"from":"add.done","to":"rename.run"},
            {"from":"add.result","to":"rename.trackId"}
        ]
    });
    let (_scratch, _bundle, mut session) = bundle("toolPatch", &patch.to_string());
    let before = session.document().manifest().clone();
    let host = host();
    let review = review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let cancel = Cancellation::default();
    let declaration = inspect(&host, &session, &review).tool.unwrap();
    assert_eq!(declaration.can, ToolAccess::Change);
    let run = host
        .prepare_published_tool(&session, &review, &declaration, json!({}))
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &before);
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["name"],
        "Renamed"
    );
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest(), &before);

    patch["blocks"][0]["type"] = json!("event.bar");
    assert!(ndms_scripts::validate_tool_patch(&patch.to_string()).is_err());
}

#[test]
fn session_clip_patch_accepts_a_partial_update_in_a_published_run() {
    let mut patch = json!({
        "format":"nota.patch","formatVersion":1,"kind":"tool","meta":{"name":"Name scene clip"},
        "blocks":[
            {"id":"start","type":"event.run"},
            {"id":"track","type":"value.param","params":{"name":"target","kind":"track"}},
            {"id":"set","type":"op.set_session_clip","params":{"scene":0,"name":"Renamed"}}
        ],
        "wires":[{"from":"start.fired","to":"set.run"},{"from":"track.out","to":"set.trackId"}]
    });
    let (_scratch, project_path, _) = bundle("toolPatch", &patch.to_string());
    let project = project_path.join("project.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&project).unwrap()).unwrap();
    manifest["tracks"] = json!([{"type":1,"sessionSlots":[{
        "scene":0,"lengthBeats":2,"name":"Before","launchMode":2
    }]}]);
    fs::write(&project, manifest.to_string()).unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(&project_path).unwrap());
    let host = host();
    let review = review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let declaration = inspect(&host, &session, &review).tool.unwrap();
    let target = u64::from(session.track_id(0).unwrap());
    let cancel = Cancellation::default();
    let run = host
        .prepare_published_tool(&session, &review, &declaration, json!({"target":target}))
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    let slot = &session.document().manifest()["tracks"][0]["sessionSlots"][0];
    assert_eq!(slot["name"], "Renamed");
    assert_eq!(slot["launchMode"], 2);
    session.undo(result.stamp).unwrap();
    assert_eq!(session.document().manifest()["tracks"], manifest["tracks"]);

    patch["blocks"][0]["type"] = json!("event.bar");
    assert!(ndms_scripts::validate_tool_patch(&patch.to_string()).is_err());
}

#[test]
fn stopping_event_watch_preserves_full_history_and_rejects_late_events() {
    use std::time::{Duration, Instant};

    let (_scratch, _bundle, mut session) =
        bundle("script", r#"on("beat", () => nota.set_tempo({bpm: 200}));"#);
    let host = host();
    let review = review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let mut samples = Vec::new();
    for full_history in [false, true] {
        if full_history {
            for entry in 1..=128 {
                session
                    .apply(
                        session.stamp(),
                        &[Command::SetTempo {
                            bpm: 120.0 + f64::from(entry) / 2.0,
                        }],
                    )
                    .unwrap();
            }
            session.mark_saved();
            for _ in 0..32 {
                session.undo(session.stamp()).unwrap();
            }
        }
        let inspection = inspect(&host, &session, &review);
        let stamp = session.stamp();
        let before = session.document().manifest().clone();
        let dirty = session.is_dirty();
        samples.clear();
        for _ in 0..20 {
            let mut watch = host
                .start_listeners(&session, &review, &inspection)
                .unwrap();
            let staged = common::in_time(|| {
                let run = watch
                    .prepare_event(&host, &session, "beat", json!({"beat":2}))
                    .unwrap()
                    .unwrap();
                host.execute(run, watch.cancellation())
            })
            .unwrap();
            watch.apply_event(&host, &mut session, staged).unwrap();
            assert_eq!(
                watch.preview(&session).unwrap().manifest()["transport"]["bpm"],
                200.0
            );
            let late = common::in_time(|| {
                let next = watch
                    .prepare_event(&host, &session, "beat", json!({"beat":3}))
                    .unwrap()
                    .unwrap();
                host.execute(next, watch.cancellation())
            })
            .unwrap();

            let start = Instant::now();
            watch.stop();
            assert!(watch.preview(&session).is_none());
            assert!(matches!(
                watch.prepare_event(&host, &session, "beat", json!({"beat":4})),
                Err(ScriptError::Cancelled)
            ));
            assert!(matches!(
                watch.apply_event(&host, &mut session, late),
                Err(ScriptError::Cancelled)
            ));
            assert_eq!(session.stamp(), stamp);
            assert_eq!(session.document().manifest(), &before);
            assert_eq!(session.is_dirty(), dirty);
            let elapsed = start.elapsed();
            samples.push(elapsed);
            println!(
                "watch_stop full_history={full_history} elapsed_ms={:.3}",
                elapsed.as_secs_f64() * 1000.0
            );
        }
        samples.sort_unstable();
        let p95 = samples[(samples.len() * 95).div_ceil(100) - 1];
        let max = *samples.last().unwrap();
        println!(
            "watch_stop full_history={full_history} n={} p95_ms={:.3} max_ms={:.3}",
            samples.len(),
            p95.as_secs_f64() * 1000.0,
            max.as_secs_f64() * 1000.0
        );
        assert!(max <= Duration::from_millis(500));
    }

    for entry in (0..96).rev() {
        session.undo(session.stamp()).unwrap();
        assert_eq!(tempo(&session), 120.0 + f64::from(entry) / 2.0);
    }
    assert!(!session.can_undo());
    for entry in 1..=128 {
        session.redo(session.stamp()).unwrap();
        assert_eq!(tempo(&session), 120.0 + f64::from(entry) / 2.0);
    }
    assert!(!session.can_redo());
    assert!(!session.is_dirty());
}

#[test]
fn script_random_helpers_match_dotnet_seeded_jitter() {
    let (_scratch, _bundle, mut session) = bundle(
        "script",
        r#"
export default tool({
  name: "Sample jitter",
  can: "read",
  run() {
    const unseeded = jitter(4);
    const cases = [0, 42, "-42.75", 2147483647, -2147483648, 2000000000, NaN, Infinity];
    const samples = cases.map(value => {
      if (seed(value) !== undefined) throw new Error("seed should return undefined");
      const scaled = [String(jitter(1)), String(jitter("2.5")), String(jitter(-1.5))];
      let hash = 0;
      for (let i = 0; i < 1024; i++) {
        const sample = Math.round((jitter(1) + 1) * 0.5 * 2147483647);
        hash = (Math.imul(hash, 16777619) + sample) >>> 0;
      }
      return [...scaled, hash];
    });
    return { inRange: unseeded >= -4 && unseeded < 4, samples };
  }
});
"#,
    );
    let host = host();
    let review = review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let cancel = Cancellation::default();
    let run = host.prepare_bundle(&session, &review, json!({})).unwrap();
    let result = host
        .commit(&mut session, host.execute(run, &cancel).unwrap(), &cancel)
        .unwrap();

    // Expected first jitters and subsequent stream digests from .NET 10 System.Random.
    let zero = json!([
        "0.4524865399359197",
        "1.5866267979548438",
        "-0.8040680681839903",
        4077224539_u32
    ]);
    let signed = json!([
        "0.33621293182308465",
        "-1.7954635081325954",
        "1.1234451316406229",
        2919471487_u32
    ]);
    let boundary = json!([
        "0.4524865399359197",
        "1.5866267979548438",
        "-0.8040680765658935",
        3009629910_u32
    ]);
    assert_eq!(
        result.result,
        json!({
            "inRange": true,
            "samples": [
                zero, signed, signed, boundary, boundary,
                ["-0.7909818001980808", "2.4872249364793415", "-0.6695626886419777", 784585174],
                zero, boundary
            ]
        })
    );
}

#[test]
fn destructive_patch_is_local_and_needs_confirmation_for_each_batch() {
    let mut patch = json!({
        "format":"nota.patch", "formatVersion":1, "kind":"tool",
        "meta":{"name":"Temporary effect"},
        "blocks":[
            {"id":"start","type":"event.run"},
            {"id":"add","type":"op.add_audio_track"},
            {"id":"insert","type":"op.add_device","params":{"kind":4}},
            {"id":"remove","type":"op.remove_device","params":{"deviceIndex":0}}
        ],
        "wires":[
            {"from":"start.fired","to":"add.run"},
            {"from":"add.done","to":"insert.run"},
            {"from":"insert.done","to":"remove.run"},
            {"from":"add.result","to":"insert.trackId"},
            {"from":"add.result","to":"remove.trackId"}
        ]
    });
    let (_scratch, _, mut session) = bundle("toolPatch", &patch.to_string());
    let before = session.document().manifest().clone();
    let host = host();
    let review = review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let tool = inspect(&host, &session, &review).tool.unwrap();
    assert_eq!(tool.can, ToolAccess::Destroy);
    assert!(
        host.prepare_published_tool(&session, &review, &tool, json!({}))
            .is_err()
    );
    let stage = |session: &ProjectSession, cancel: &Cancellation| {
        let run = host.prepare_bundle(session, &review, json!({})).unwrap();
        host.execute(run, cancel).unwrap()
    };
    let cancel = Cancellation::default();
    let staged = stage(&session, &cancel);
    assert_eq!(staged.destructive_operations(), ["remove_device"]);
    let result = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    session.undo(result.stamp).unwrap();
    let staged = stage(&session, &cancel);
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    let staged = stage(&session, &cancel);
    cancel.cancel();
    assert!(matches!(
        host.commit_with_destroy_confirmation(&mut session, staged, &cancel),
        Err(ScriptError::Cancelled)
    ));
    let cancel = Cancellation::default();
    let staged = stage(&session, &cancel);
    host.revoke(review.fingerprint());
    assert!(
        host.commit_with_destroy_confirmation(&mut session, staged, &cancel)
            .is_err()
    );
    assert_eq!(session.document().manifest(), &before);
    assert!(session.can_redo());

    patch["blocks"] = json!([
        {"id":"start","type":"event.bar"},
        {"id":"remove","type":"op.remove_device","params":{"trackId":1,"deviceIndex":0}}
    ]);
    patch["wires"] = json!([{"from":"start.fired","to":"remove.run"}]);
    assert!(ndms_scripts::validate_tool_patch(&patch.to_string()).is_err());
}

#[test]
fn twin_patch_inputs_follow_the_script_defaults_and_listener_limits() {
    for (operation, params) in [
        ("get_twin_pattern", json!({})),
        ("set_twin_pattern", json!({"rows":"C4 | ."})),
        ("twin_pattern_to_clip", json!({})),
        (
            "set_twin_route",
            json!({"source":"Key","destination":"Pitch"}),
        ),
        ("set_twin_route", json!({"slot":2,"remove":true})),
        ("copy_twin_side", json!({"edit":"a_to_b"})),
        ("copy_twin_part", json!({"edit":"lower_to_upper"})),
        (
            "set_twin_morph_side",
            json!({"side":"a","values":"ldcut=.25"}),
        ),
    ] {
        let mut patch = json!({
            "format":"nota.patch", "formatVersion":1, "kind":"tool",
            "blocks":[
                {"id":"start","type":"event.run"},
                {"id":"twin","type":format!("op.{operation}"),"params":params}
            ],
            "wires":[{"from":"start.fired","to":"twin.run"}]
        });
        let check = |p: &Value| ndms_scripts::validate_tool_patch(&p.to_string());
        assert!(check(&patch).is_err(), "{operation} requires a track");
        patch["blocks"][1]["params"]["trackId"] = json!(1);
        check(&patch).unwrap_or_else(|err| panic!("{operation}: {err}"));
        patch["blocks"][0]["type"] = json!("event.bar");
        if operation != "get_twin_pattern" {
            assert!(
                matches!(check(&patch), Err(ScriptError::Rejected(reason)) if reason.contains("Twin edits require an On run block")),
                "{operation}"
            );
        }
    }
}

#[test]
fn tool_patches_reject_unrecognized_operation_arguments() {
    for (kind, params, extra) in [
        ("op.group_tracks", json!({"trackIds":[1]}), "groupId"),
        (
            "op.set_rack_volume",
            json!({"trackId":1,"value":0.5}),
            "deviceIndex",
        ),
        (
            "op.copy_session_slot",
            json!({"srcTrackId":1,"srcScene":0,"dstTrackId":1,"dstScene":1}),
            "overwrite",
        ),
    ] {
        let mut patch = json!({
            "format":"nota.patch","formatVersion":1,"kind":"tool",
            "blocks":[{"id":"go","type":"event.run"},{"id":"edit","type":kind,"params":params}],
            "wires":[{"from":"go.fired","to":"edit.run"}]
        });
        ndms_scripts::validate_tool_patch(&patch.to_string()).unwrap();
        patch["blocks"][1]["params"][extra] = json!(5);
        assert!(
            matches!(
                ndms_scripts::validate_tool_patch(&patch.to_string()),
                Err(ScriptError::Rejected(_))
            ),
            "{kind}"
        );
    }
}

#[test]
fn local_worker_lists_shared_versions_only_while_approved_and_current() {
    let (_scratch, _, mut session) = bundle(
        "script",
        r#"
tool({ name: "Versions", can: "read", run() {
    const listed = nota.list().find(item => item.name === "list_versions");
    for (const name of ["save_version", "switch_version", "annotate_version"]) {
        if (typeof nota[name] !== "undefined" || nota.list().some(item => item.name === name)) {
            throw Error("unexpected history mutation");
        }
    }
    if (!listed) {
        if (typeof nota.list_versions !== "undefined") throw Error("unexpected version reader");
        try { nota.describe("list_versions"); } catch (error) {
            if (error.tool === "list_versions") return "hidden";
        }
        throw Error("unexpected version help");
    }
    if (listed.safety !== "read" || Object.keys(nota.describe("list_versions").properties).length) {
        throw Error("unexpected version schema");
    }
    try { nota.list_versions({all:true}); throw Error("unexpected arguments accepted"); }
    catch (error) { if (error.tool !== "list_versions") throw error; }
    return nota.list_versions({});
}});
"#,
    );
    let host = host();
    let cancel = Cancellation::default();
    let stamp = session.stamp();
    let review = review_bundle_script(session.document(), 0).unwrap();
    let prepare = || host.prepare_bundle(&session, &review, json!({}));
    assert!(matches!(prepare(), Err(ScriptError::Unapproved(_))));
    host.approve(review.fingerprint());

    let versions = json!({
        "projectPath": null, "historyEnabled": true, "unsavedChanges": false,
        "versions": [
            { "id": "v1", "parent": null, "savedAt": "2026-01-01T00:00:00Z",
              "label": null, "note": null, "starred": false, "current": false,
              "canOpen": true, "changes": null },
            { "id": "v2", "parent": "v1", "savedAt": "2026-01-02T00:00:00Z",
              "label": null, "note": null, "starred": true, "current": true,
              "canOpen": true, "changes": null },
        ],
    });
    let mut stale = stamp;
    stale.revision += 1;
    assert!(
        prepare()
            .unwrap()
            .with_shared_versions(stale, versions.clone(), || true)
            .is_err()
    );
    stale = stamp;
    stale.generation += 1;
    assert!(
        prepare()
            .unwrap()
            .with_shared_versions(stale, versions.clone(), || true)
            .is_err()
    );
    assert!(
        prepare()
            .unwrap()
            .with_shared_versions(stamp, versions.clone(), || false)
            .is_err()
    );
    assert!(
        host.prepare_bundle_inspection(&session, &review)
            .unwrap()
            .with_shared_versions(stamp, versions.clone(), || true)
            .is_err()
    );

    let declaration = inspect(&host, &session, &review).tool.unwrap();
    let published = || host.prepare_published_tool(&session, &review, &declaration, json!({}));
    assert!(
        published()
            .unwrap()
            .with_shared_versions(stamp, versions.clone(), || true)
            .is_err()
    );
    assert!(
        prepare()
            .unwrap()
            .with_shared_versions(stamp, json!({"versions": ["a".repeat(128 * 1024)]}), || {
                true
            })
            .is_err()
    );
    let unshared = host.execute(prepare().unwrap(), &cancel).unwrap();
    let published = host.execute(published().unwrap(), &cancel).unwrap();
    let shared = prepare()
        .unwrap()
        .with_shared_versions(stamp, versions.clone(), || true)
        .unwrap();
    let shared = host.execute(shared, &cancel).unwrap();
    let lease = std::sync::Arc::new(());
    let capture = || {
        let lease = std::sync::Arc::downgrade(&lease);
        prepare()
            .unwrap()
            .with_shared_versions(stamp, versions.clone(), move || lease.strong_count() > 0)
            .unwrap()
    };
    let withdrawn_before_dispatch = capture();
    let withdrawn_before_commit = host.execute(capture(), &cancel).unwrap();
    drop(lease);
    assert!(matches!(
        host.execute(withdrawn_before_dispatch, &cancel),
        Err(ScriptError::Input(_))
    ));
    assert_eq!(
        host.commit(&mut session, unshared, &cancel).unwrap().result,
        "hidden"
    );
    assert_eq!(
        host.commit(&mut session, published, &cancel)
            .unwrap()
            .result,
        "hidden"
    );
    assert_eq!(
        host.commit(&mut session, shared, &cancel).unwrap().result,
        versions
    );
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
    assert!(matches!(
        host.commit(&mut session, withdrawn_before_commit, &cancel),
        Err(ScriptError::Input(_))
    ));
    let revoked = host
        .prepare_bundle(&session, &review, json!({}))
        .unwrap()
        .with_shared_versions(stamp, versions, || true)
        .unwrap();
    host.revoke(review.fingerprint());
    assert!(matches!(
        host.execute(revoked, &cancel),
        Err(ScriptError::Revoked(_))
    ));
}
