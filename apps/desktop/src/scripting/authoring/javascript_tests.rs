// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::Context;
use ndms_project::ProjectDocument;
use ndms_scripts::{Cancellation, ScriptHost, ScriptTransport};

use super::*;
use crate::scripting::{ScriptAction, installed_worker};

const ORIGINAL: &str =
    "// owner review\r\nexport default tool({name:'Read', run(){ return 4; }});\r\n";
const REPLACEMENT: &str = "throw Error('must remain inert');";

#[test]
#[ignore = "requires sibling ndms-script-host"]
fn javascript_draft_enters_editor_and_saves_only_on_owner_action() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut panel = ScriptPanel::default();
    let ctx = Context::default();
    let host = ScriptHost::new(&installed_worker().unwrap()).unwrap();
    let checked = |source: &str| {
        host.check_javascript(source.into(), &Cancellation::default())
            .unwrap()
    };

    assert!(!panel.dispatch(
        ScriptAction {
            stamp: session.stamp(),
            intent: Intent::New
        },
        &mut session,
        &ctx,
        ScriptTransport::default(),
    ));
    let manual = &mut panel.draft.as_mut().unwrap().asset;
    manual.name = "Unsaved owner script".into();
    manual.source = "// owner work in progress".into();
    let manual = manual.clone();
    let empty = session.stamp();
    let id = panel
        .stage_mcp_javascript(&session, None, checked(ORIGINAL), "Create a tool")
        .unwrap();
    assert!(panel.has_mcp_draft(&id));
    assert!(panel.author(Intent::ReviewMcpDraft, &mut session).is_err());
    assert_eq!(panel.draft.as_ref().unwrap().asset, manual);
    assert_eq!(session.stamp(), empty);
    assert!(entries(session.document()).is_empty());

    panel.author(Intent::DiscardDraft, &mut session).unwrap();
    panel.author(Intent::ReviewMcpDraft, &mut session).unwrap();
    assert!(panel.has_mcp_draft(&id));
    assert!(panel.author(Intent::RemoveDraft, &mut session).is_err());
    assert_eq!(panel.draft.as_ref().unwrap().asset.source, ORIGINAL);
    assert_eq!(session.stamp(), empty);
    panel.author(Intent::SaveDraft, &mut session).unwrap();
    assert_eq!(entries(session.document())[0]["id"], id);
    assert_eq!(
        review_session_script(&session, 0).unwrap().source(),
        ORIGINAL
    );
    assert!(panel.mcp_publications().next().is_none());
    assert!(!panel.has_mcp_draft(&id));

    for intent in [Intent::Review(0), Intent::Run] {
        assert!(!panel.dispatch(
            ScriptAction {
                stamp: session.stamp(),
                intent
            },
            &mut session,
            &ctx,
            ScriptTransport::default(),
        ));
    }
    assert!(panel.feedback.as_ref().unwrap().is_err());
    assert!(panel.pending.is_none());
    let old = panel.review.as_ref().unwrap().bundle.fingerprint();
    host.approve(old);
    panel.review.as_mut().unwrap().approval = Some(host.clone());

    let revision = session.stamp();
    let staged = panel
        .stage_mcp_javascript(&session, Some(&id), checked(REPLACEMENT), "")
        .unwrap();
    assert_eq!(staged, id);
    panel.author(Intent::ReviewMcpDraft, &mut session).unwrap();
    assert!(host.is_approved(old));
    assert_eq!(session.stamp(), revision);
    assert_eq!(
        review_session_script(&session, 0).unwrap().source(),
        ORIGINAL
    );
    assert!(
        panel
            .stage_mcp_javascript(&session, Some(&id), checked(REPLACEMENT), "")
            .is_err()
    );

    session
        .apply(revision, &[Command::SetTempo { bpm: 123. }])
        .unwrap();
    assert!(panel.author(Intent::SaveDraft, &mut session).is_err());
    assert_eq!(panel.draft.as_ref().unwrap().asset.source, REPLACEMENT);
    assert_eq!(
        review_session_script(&session, 0).unwrap().source(),
        ORIGINAL
    );
    panel.author(Intent::DiscardDraft, &mut session).unwrap();
    panel
        .stage_mcp_javascript(&session, Some(&id), checked(REPLACEMENT), "")
        .unwrap();
    panel.author(Intent::ReviewMcpDraft, &mut session).unwrap();
    panel.author(Intent::SaveDraft, &mut session).unwrap();
    let saved = review_session_script(&session, 0).unwrap();
    assert_eq!(saved.source(), REPLACEMENT);
    assert!(!host.is_approved(old));
    assert!(!host.is_approved(saved.fingerprint()));
    assert!(panel.mcp_publications().next().is_none());

    let patch = r#"{"format":"nota.patch","formatVersion":1,"kind":"tool","meta":{"name":"Patch"},"blocks":[{"id":"run","type":"event.run"}],"wires":[]}"#;
    let patch_id = panel.stage_mcp_patch(&session, None, patch, "").unwrap();
    panel.author(Intent::ReviewMcpDraft, &mut session).unwrap();
    panel.author(Intent::SaveDraft, &mut session).unwrap();
    let revision = session.stamp();
    assert!(
        panel
            .stage_mcp_javascript(&session, Some(&patch_id), checked(ORIGINAL), "")
            .is_err()
    );
    assert_eq!(session.stamp(), revision);
    assert_eq!(review_session_script(&session, 1).unwrap().source(), patch);
}
