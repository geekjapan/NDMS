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
use ndms_scripts::{
    Cancellation, Fingerprint, ScriptHost, ScriptSessionSelection, ScriptTransport,
};
use ndms_session::ProjectSession;
use serde_json::json;

#[test]
fn session_selection_is_only_listed_and_read_with_a_local_owner_snapshot() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let host = ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap();
    let source = r#"
        tool({can:'read', run() {
            const name = 'get_session_selection';
            const listed = nota.list().find(tool => tool.name === name)?.safety;
            let fields;
            try { fields = Object.keys(nota.describe(name).properties); } catch {}
            return {listed, fields, selection: nota[name]?.()};
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let cancel = Cancellation::default();
    for (selection, expected) in [
        (None, json!({})),
        (
            Some(ScriptSessionSelection::None),
            json!({"listed":"read","fields":[],"selection":{"kind":"none","track":null,"scene":null}}),
        ),
        (
            Some(ScriptSessionSelection::Scene(2)),
            json!({"listed":"read","fields":[],"selection":{"kind":"scene","track":null,"scene":2}}),
        ),
    ] {
        let run = host
            .prepare(&session, source, json!({}))
            .unwrap()
            .with_transport(
                &session,
                ScriptTransport {
                    session_selection: selection,
                    ..Default::default()
                },
            )
            .unwrap();
        let staged = host.execute(run, &cancel).unwrap();
        assert_eq!(
            host.commit(&mut session, staged, &cancel).unwrap().result,
            expected
        );
        assert!(!session.can_undo());
    }
}
