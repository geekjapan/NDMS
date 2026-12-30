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
use std::{path::Path, sync::Arc};

use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost, ScriptRun};
use ndms_session::{Command, ProjectSession};
use serde_json::{Value, json};

const THEME: &str = r#"{"id":"synthetic-theme"}"#;

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn prepare(host: &ScriptHost, session: &ProjectSession, source: &str) -> ScriptRun {
    host.approve(Fingerprint::of(source).unwrap());
    host.prepare(session, source, json!({})).unwrap()
}

#[test]
fn grants_expose_only_the_corresponding_theme_commands_and_schema() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let cancel = Cancellation::default();
    let lease = Arc::new(());
    const DISCOVER: &str = r#"
        tool({can:'read', run() {
            return ['set_look', 'apply_theme', 'try_on_theme', 'revert_try_on', 'save_theme', 'preview_theme']
                .map(name => {
                    const item = nota.list().find(tool => tool.name === name);
                    let schema;
                    try { schema = nota.describe(name); } catch {}
                    if (item && (!schema || !item.description.includes('Returns null') ||
                                 !item.description.includes('owner confirmation'))) throw Error(name);
                    if (!item && (schema || typeof nota[name] !== 'undefined')) throw Error(name);
                    return item ? [name, item.safety, schema.required] : null;
                }).filter(Boolean);
        }});
    "#;
    for (grant, expected) in [
        ([false, false, false], json!([])),
        (
            [true, false, false],
            json!([
                ["set_look", "change", ["look"]],
                ["apply_theme", "change", ["id"]],
                ["try_on_theme", "change", ["theme"]],
                ["revert_try_on", "change", []],
            ]),
        ),
        (
            [false, true, false],
            json!([["save_theme", "destroy", ["theme"]]]),
        ),
        (
            [false, false, true],
            json!([["preview_theme", "read", ["theme"]]]),
        ),
    ] {
        let [changes, save, render] = grant;
        let run = prepare(&host, &session, DISCOVER);
        let run = if grant == [false, false, false] {
            run
        } else {
            run.with_theme_actions(changes, save, render, Arc::downgrade(&lease))
                .unwrap()
        };
        let staged = host.execute(run, &cancel).unwrap();
        assert!(staged.theme_action().is_none());
        assert_eq!(
            host.commit(&mut session, staged, &cancel).unwrap().result,
            expected
        );
    }
}

#[test]
fn sandbox_stages_one_theme_request_for_explicit_owner_confirmation() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let cancel = Cancellation::default();
    let lease = Arc::new(());
    let stamp = session.stamp();
    for (op, mut args, can) in [
        ("set_look", json!({"look":"classic"}), None),
        (
            "apply_theme",
            json!({"id":"user:synthetic-theme"}),
            Some("change"),
        ),
        ("try_on_theme", json!({"theme":THEME}), None),
        ("revert_try_on", json!({}), Some("destroy")),
        ("save_theme", json!({"theme":THEME}), Some("destroy")),
        (
            "preview_theme",
            json!({"theme":THEME,"surfaces":["top-bar"],"accent":"theme","look":"new"}),
            Some("read"),
        ),
        ("preview_theme", json!({"theme":THEME}), None),
    ] {
        let call = if op == "revert_try_on" {
            "nota.revert_try_on()".to_owned()
        } else {
            format!("nota.{op}({args})")
        };
        let body = format!("if ({call} !== null) throw Error('expected pending result');");
        let source = match can {
            Some(can) => format!("tool({{can:{can:?},run(){{{body} return 'not a receipt';}}}});"),
            None => body,
        };
        if op == "save_theme" {
            args["overwrite"] = Value::Bool(false);
        }
        let run = || {
            prepare(&host, &session, &source)
                .with_theme_actions(true, true, true, Arc::downgrade(&lease))
                .unwrap()
        };
        let staged = host.execute(run(), &cancel).unwrap();
        let regular = host.execute(run(), &cancel).unwrap();
        assert_eq!(staged.theme_action(), Some((op, &args)));
        assert!(
            host.commit_with_destroy_confirmation(&mut session, regular, &cancel)
                .is_err()
        );
        let mut observed = Vec::new();
        let result = host
            .commit_theme_action(
                &mut session,
                staged,
                &cancel,
                &mut |current, name, value| {
                    assert_eq!(current.stamp(), stamp);
                    observed.push((name.to_owned(), value.clone()));
                    Ok(serde_json::json!({"confirmed": name}))
                },
            )
            .unwrap();
        assert_eq!(observed, [(op.to_owned(), args)]);
        assert_eq!(result.result, serde_json::json!({"confirmed": op}));
        assert_eq!(session.stamp(), stamp);
        assert!(!session.can_undo());
    }
}

#[test]
fn malformed_and_mixed_theme_requests_fail_even_when_the_script_catches_errors() {
    let host = host();
    let session = ProjectSession::new(ProjectDocument::new());
    let cancel = Cancellation::default();
    let lease = Arc::new(());
    for source in [
        r#"tool({can:'read',run(){try { nota.set_look({look:'new'}); } catch {} }});"#,
        r#"tool({can:'change',run(){nota.save_theme({theme:'{}'});}});"#,
        r#"nota.save_theme({theme:'{}'});"#,
        r#"tool({can:'destroy',run(){try { nota.save_theme({theme:'{}',overwrite:true}); } catch {} }});"#,
        r#"try { nota.set_look({look:'new',path:'/synthetic/file'}); } catch {}"#,
        r#"try { nota.set_look({look:7}); } catch {}"#,
        r#"try { nota.revert_try_on([]); } catch {}"#,
        r#"try { nota.preview_theme({theme:'{}',surfaces:Array(33).fill('menu')}); } catch {}"#,
        r#"try { nota.preview_theme({theme:'{}',surfaces:[NaN]}); } catch {}"#,
        r#"try { nota.try_on_theme({theme:'x'.repeat(262145)}); } catch {}"#,
        r#"nota.revert_try_on(); try { nota.revert_try_on(); } catch {}"#,
        r#"nota.revert_try_on(); nota.set_tempo({bpm:121});"#,
        r#"nota.set_tempo({bpm:121}); nota.revert_try_on();"#,
        r#"nota.revert_try_on(); nota.clear_midi_activity();"#,
        r#"tool({can:'change',run(){nota.revert_try_on(); nota.undo();}});"#,
        r#"tool({can:'change',run(){nota.revert_try_on(); nota.play();}});"#,
        r#"on('midiNote', () => {}); nota.revert_try_on();"#,
        r#"nota.revert_try_on(); tool({can:'change',run(){}});"#,
        r#"tool({can:'change',run(){}}); nota.revert_try_on();"#,
    ] {
        let stage = |source: &str| {
            let run = prepare(&host, &session, source)
                .with_theme_actions(true, true, true, Arc::downgrade(&lease))
                .unwrap()
                .with_history_actions(&session)
                .unwrap()
                .with_playback_controls(&session, 1)
                .unwrap()
                .with_midi_controller_controls(
                    session.stamp(),
                    "controller-0123456789abcdef".into(),
                    false,
                    None,
                    Arc::downgrade(&lease),
                )
                .unwrap();
            host.execute(run, &cancel)
        };
        if source.contains("try {") && !source.contains("can:'read'") {
            refused(source, stage);
            continue;
        }
        assert!(
            matches!(stage(source), Err(ScriptError::Rejected(_))),
            "{source}"
        );
    }
}

#[test]
fn owner_commit_rechecks_cancellation_approval_lease_and_project_revision() {
    let host = host();
    let mut session = ProjectSession::new(ProjectDocument::new());
    let source = "nota.revert_try_on();";
    let fingerprint = Fingerprint::of(source).unwrap();
    let prepare = |session: &ProjectSession, lease: &Arc<()>| {
        prepare(&host, session, source)
            .with_theme_actions(true, false, false, Arc::downgrade(lease))
            .unwrap()
    };
    let mut apply =
        |_: &ProjectSession, _: &str, _: &Value| panic!("rejected request reached owner");

    let lease = Arc::new(());
    let cancel = Cancellation::default();
    let run = prepare(&session, &lease);
    drop(lease);
    assert!(host.execute(run, &cancel).is_err());

    let lease = Arc::new(());
    let staged = host.execute(prepare(&session, &lease), &cancel).unwrap();
    drop(lease);
    assert!(
        host.commit_theme_action(&mut session, staged, &cancel, &mut apply)
            .is_err()
    );

    let lease = Arc::new(());
    let staged = host.execute(prepare(&session, &lease), &cancel).unwrap();
    let wrong = Cancellation::default();
    assert!(
        host.commit_theme_action(&mut session, staged, &wrong, &mut apply)
            .is_err()
    );

    let staged = host.execute(prepare(&session, &lease), &cancel).unwrap();
    cancel.cancel();
    assert!(matches!(
        host.commit_theme_action(&mut session, staged, &cancel, &mut apply),
        Err(ScriptError::Cancelled)
    ));

    let cancel = Cancellation::default();
    let staged = host.execute(prepare(&session, &lease), &cancel).unwrap();
    host.revoke(fingerprint);
    assert!(matches!(
        host.commit_theme_action(&mut session, staged, &cancel, &mut apply),
        Err(ScriptError::Revoked(_))
    ));
    assert!(!session.can_undo());

    let staged = host.execute(prepare(&session, &lease), &cancel).unwrap();
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 121.0 }])
        .unwrap();
    assert!(
        host.commit_theme_action(&mut session, staged, &cancel, &mut apply)
            .is_err()
    );
}
