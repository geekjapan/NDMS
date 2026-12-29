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
    assert!(
        panel
            .author(Intent::ReviewMcpDraft(panel.first_draft()), &mut session)
            .is_err()
    );
    assert_eq!(panel.draft.as_ref().unwrap().asset, manual);
    assert_eq!(session.stamp(), empty);
    assert!(entries(session.document()).is_empty());

    panel.author(Intent::DiscardDraft, &mut session).unwrap();
    panel
        .author(Intent::ReviewMcpDraft(panel.first_draft()), &mut session)
        .unwrap();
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
    panel
        .author(Intent::ReviewMcpDraft(panel.first_draft()), &mut session)
        .unwrap();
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
    panel
        .author(Intent::ReviewMcpDraft(panel.first_draft()), &mut session)
        .unwrap();
    panel.author(Intent::SaveDraft, &mut session).unwrap();
    let saved = review_session_script(&session, 0).unwrap();
    assert_eq!(saved.source(), REPLACEMENT);
    assert!(!host.is_approved(old));
    assert!(!host.is_approved(saved.fingerprint()));
    assert!(panel.mcp_publications().next().is_none());

    let patch = r#"{"format":"nota.patch","formatVersion":1,"kind":"tool","meta":{"name":"Patch"},"blocks":[{"id":"run","type":"event.run"}],"wires":[]}"#;
    let patch_id = panel.stage_mcp_patch(&session, None, patch, "").unwrap();
    panel
        .author(Intent::ReviewMcpDraft(panel.first_draft()), &mut session)
        .unwrap();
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

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2352_only_new_authored_bytes_can_be_saved_and_remembered_together() {
    use ndms_history::WorkingCopy;
    use std::time::{Duration, Instant};
    let root = tempfile::tempdir().unwrap();
    let state = root.path().canonicalize().unwrap().join("state");
    let path = root.path().join("Authored.nota");
    let doc = ndms_storage::save_as(&ProjectDocument::new(), &path).unwrap();
    let owner = WorkingCopy::from_saved(&doc).unwrap();
    let mut session = ProjectSession::new(doc);
    let mut panel = ScriptPanel::with_state_root(Some(&state));
    let ctx = Context::default();
    let wait = |panel: &mut ScriptPanel, session: &mut ProjectSession| {
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            panel.poll(session, &ctx);
            if !panel.busy() {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        if let Some(Err(error)) = &panel.feedback {
            panic!("{error}")
        }
    };
    let send = |panel: &mut ScriptPanel, session: &mut ProjectSession, intent| {
        panel.handle(intent, session, &ctx, ScriptTransport::default())
    };
    wait(&mut panel, &mut session);
    send(&mut panel, &mut session, Intent::New).unwrap();
    let asset = &mut panel.draft.as_mut().unwrap().asset;
    asset.name = "First local tool".into();
    asset.source = ORIGINAL.into();
    let choice = Intent::SaveAndRemember(Box::new(asset.clone()));
    asset.source = "// changed after click".into();
    assert!(send(&mut panel, &mut session, choice).is_err());
    assert!(!session.can_undo());
    let asset = &mut panel.draft.as_mut().unwrap().asset;
    asset.source = ORIGINAL.into();
    let choice = Intent::SaveAndRemember(Box::new(asset.clone()));
    send(&mut panel, &mut session, choice).unwrap();
    wait(&mut panel, &mut session);
    assert_eq!(panel.palette_tools(&session).len(), 1);
    assert!(panel.mcp_publications().next().is_none());
    session.undo(session.stamp()).unwrap();
    assert!(entries(session.document()).is_empty());
    assert!(!session.can_undo());
    session.redo(session.stamp()).unwrap();
    let (saved, _) = owner.save(session.document()).unwrap();
    let expected = saved.manifest().clone();
    let mut session = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let mut panel = ScriptPanel::with_state_root(Some(&state));
    wait(&mut panel, &mut session);
    assert_eq!(panel.palette_tools(&session).len(), 1);
    assert_eq!(session.document().manifest(), &expected);
    assert_eq!(
        review_session_script(&session, 0).unwrap().source(),
        ORIGINAL
    );

    send(&mut panel, &mut session, Intent::Edit(0)).unwrap();
    let asset = &mut panel.draft.as_mut().unwrap().asset;
    asset.source = REPLACEMENT.into();
    let choice = Intent::SaveAndRemember(Box::new(asset.clone()));
    assert!(send(&mut panel, &mut session, choice).is_err());
    send(&mut panel, &mut session, Intent::SaveDraft).unwrap();
    send(&mut panel, &mut session, Intent::Review(0)).unwrap();
    assert!(send(&mut panel, &mut session, Intent::Run).is_err());
    assert!(panel.palette_tools(&session).is_empty());
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        review_session_script(&session, 0).unwrap().source(),
        ORIGINAL
    );
    assert!(!session.can_undo());
}
