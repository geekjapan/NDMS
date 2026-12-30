// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::Context;
use ndms_project::ProjectDocument;
use ndms_session::script_drafts;

use super::*;
use crate::{Desktop, Workspace};

fn patch(name: &str) -> String {
    serde_json::json!({
        "format":"nota.patch", "formatVersion":1, "kind":"tool", "meta":{"name":name},
        "blocks":[{"id":"run","type":"event.run"}], "wires":[]
    })
    .to_string()
}

fn saved_item(panel: &mut ScriptPanel, session: &mut ProjectSession, name: &str) -> String {
    let id = panel
        .stage_mcp_patch(session, None, &patch(name), "")
        .unwrap();
    panel
        .author(Intent::ReviewMcpDraft(id.clone()), session)
        .unwrap();
    panel.author(Intent::SaveDraft, session).unwrap();
    id
}

fn source(session: &ProjectSession, id: &str) -> String {
    let index = entries(session.document())
        .iter()
        .position(|entry| entry["id"] == id)
        .unwrap();
    review_session_script(session, index)
        .unwrap()
        .source()
        .into()
}

#[test]
fn f2331_each_script_keeps_its_own_draft_through_other_edits() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut panel = ScriptPanel::default();
    let first = saved_item(&mut panel, &mut session, "First");
    let second = saved_item(&mut panel, &mut session, "Second");
    for (id, name) in [(&first, "First v2"), (&second, "Second v2")] {
        panel
            .stage_mcp_patch(&session, Some(id), &patch(name), "Synthetic")
            .unwrap();
    }
    let third = panel
        .stage_mcp_patch(&session, None, &patch("Third"), "")
        .unwrap();
    // A later proposal for the same script replaces the earlier one.
    panel
        .stage_mcp_patch(&session, Some(&first), &patch("First v3"), "Again")
        .unwrap();
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 133. }])
        .unwrap();
    panel.sync_project(&session);
    assert_eq!(
        panel.proposal(&first),
        Some((patch("First v3").as_str(), "Again"))
    );
    for id in [&first, &second, &third] {
        assert!(panel.has_mcp_draft(id));
    }

    panel
        .author(Intent::ReviewMcpDraft(second.clone()), &mut session)
        .unwrap();
    panel.author(Intent::SaveDraft, &mut session).unwrap();
    assert_eq!(source(&session, &second), patch("Second v2"));
    assert_eq!(source(&session, &first), patch("First"));
    assert!(!panel.has_mcp_draft(&second));
    assert!(panel.has_mcp_draft(&first) && panel.has_mcp_draft(&third));

    // The draft goes with its script.
    session
        .apply(
            session.stamp(),
            &[Command::RemoveScript { id: first.clone() }],
        )
        .unwrap();
    panel.sync_project(&session);
    assert!(!panel.has_mcp_draft(&first));
    assert!(panel.has_mcp_draft(&third));
}

#[test]
fn f2331_a_held_review_keeps_the_owners_edits_and_can_be_saved_later() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let mut panel = ScriptPanel::default();
    let id = saved_item(&mut panel, &mut session, "Mine");
    panel
        .stage_mcp_patch(&session, Some(&id), &patch("Theirs"), "")
        .unwrap();
    panel
        .author(Intent::ReviewMcpDraft(id.clone()), &mut session)
        .unwrap();
    panel.draft.as_mut().unwrap().asset.source = patch("Edited");
    session
        .apply(session.stamp(), &[Command::SetTempo { bpm: 133. }])
        .unwrap();
    assert!(panel.author(Intent::SaveDraft, &mut session).is_err());
    panel.author(Intent::HoldMcpDraft, &mut session).unwrap();
    assert!(panel.draft.is_none());
    assert_eq!(panel.proposal(&id).unwrap().0, patch("Edited"));
    panel
        .author(Intent::ReviewMcpDraft(id.clone()), &mut session)
        .unwrap();
    panel.author(Intent::SaveDraft, &mut session).unwrap();
    assert_eq!(source(&session, &id), patch("Edited"));
    assert!(!panel.has_mcp_draft(&id));
}

struct Saved {
    _root: tempfile::TempDir,
    ctx: Context,
    app: Desktop,
    path: std::path::PathBuf,
}

impl Saved {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(Workspace::new(ProjectDocument::new(), &ctx, false));
        let path = root.path().join("Drafts.nota");
        Self {
            _root: root,
            ctx,
            app,
            path,
        }
    }

    fn session(&mut self) -> (&mut ScriptPanel, &mut ProjectSession) {
        (
            &mut self.app.scripts,
            &mut self.app.workspace.as_mut().unwrap().session,
        )
    }

    fn save(&mut self) {
        let saved = self.app.save_to(&self.ctx, &self.path.clone(), false);
        assert!(saved, "{:?}", self.app.notice.as_ref().map(|n| &n.message));
        self.path = self.app.path().unwrap().to_owned();
    }

    /// Save again under a new name, as every platform can.
    fn save_next(&mut self) {
        let name = format!("{}x.nota", self.path.file_stem().unwrap().to_string_lossy());
        self.path = self.path.with_file_name(name);
        self.save();
    }

    fn reopen(&mut self) {
        let document = ProjectDocument::open(&self.path).unwrap();
        self.app.replace(document, &self.ctx);
        let (scripts, session) = self.session();
        scripts.sync_project(session);
    }
}

#[test]
fn f2331_waiting_drafts_are_unsaved_work_until_saved_with_their_scripts() {
    let mut test = Saved::new();
    let (scripts, session) = test.session();
    let id = saved_item(scripts, session, "Mine");
    test.save();
    assert!(!test.app.dirty());

    let (scripts, session) = test.session();
    let stamp = session.stamp();
    scripts
        .stage_mcp_patch(session, Some(&id), &patch("Theirs"), "Reason")
        .unwrap();
    let new = scripts
        .stage_mcp_patch(session, None, &patch("Brand new"), "")
        .unwrap();
    // Proposing is not an edit of the project.
    assert_eq!(session.stamp(), stamp);
    assert!(!session.is_dirty());
    let recovery = scripts.document_with_drafts(session);
    assert_eq!(script_drafts(&recovery).len(), 2);
    assert!(script_drafts(session.document()).is_empty());
    assert!(test.app.dirty());

    test.save_next();
    assert!(!test.app.dirty());
    let (scripts, _) = test.session();
    assert!(scripts.has_mcp_draft(&id) && scripts.has_mcp_draft(&new));
    // A project draft outlives the MCP permission that delivered it.
    scripts.revoke_mcp_draft();
    test.reopen();
    assert!(!test.app.dirty());

    let (scripts, session) = test.session();
    assert_eq!(
        scripts.proposal(&id),
        Some((patch("Theirs").as_str(), "Reason"))
    );
    assert_eq!(source(session, &id), patch("Mine"));
    scripts
        .author(Intent::ReviewMcpDraft(new.clone()), session)
        .unwrap();
    scripts.author(Intent::SaveDraft, session).unwrap();
    assert_eq!(source(session, &new), patch("Brand new"));
    scripts
        .author(Intent::DiscardMcpDraft(id.clone()), session)
        .unwrap();
    test.save_next();
    test.reopen();
    let (scripts, session) = test.session();
    assert!(!scripts.has_mcp_draft(&id) && !scripts.has_mcp_draft(&new));
    assert_eq!(entries(session.document()).len(), 2);
    assert!(script_drafts(session.document()).is_empty());
}

#[test]
fn f2331_discarding_a_saved_new_script_leaves_no_empty_item() {
    let mut test = Saved::new();
    let (scripts, session) = test.session();
    let id = scripts
        .stage_mcp_patch(session, None, &patch("Unwanted"), "")
        .unwrap();
    test.save();
    let (scripts, session) = test.session();
    assert_eq!(entries(session.document()).len(), 1);
    scripts
        .author(Intent::DiscardMcpDraft(id), session)
        .unwrap();
    assert!(test.app.dirty());
    test.save_next();
    test.reopen();
    let (_, session) = test.session();
    assert!(entries(session.document()).is_empty());
}

#[test]
fn f2331_a_save_keeps_the_review_that_was_open() {
    let mut test = Saved::new();
    let (scripts, session) = test.session();
    let id = saved_item(scripts, session, "Mine");
    scripts
        .stage_mcp_patch(session, Some(&id), &patch("Theirs"), "")
        .unwrap();
    scripts
        .author(Intent::ReviewMcpDraft(id.clone()), session)
        .unwrap();
    scripts.draft.as_mut().unwrap().asset.source = patch("Edited");
    test.save();
    let (scripts, _) = test.session();
    assert_eq!(scripts.proposal(&id).unwrap().0, patch("Edited"));
    assert!(!test.app.dirty());
}

#[test]
fn f2331_revoking_mcp_restores_the_draft_that_the_project_holds() {
    let mut test = Saved::new();
    let (scripts, session) = test.session();
    let id = saved_item(scripts, session, "Mine");
    scripts
        .stage_mcp_patch(session, Some(&id), &patch("Saved draft"), "")
        .unwrap();
    test.save();
    let (scripts, session) = test.session();
    scripts
        .stage_mcp_patch(session, Some(&id), &patch("Unsaved draft"), "")
        .unwrap();
    scripts.revoke_mcp_draft();
    assert_eq!(scripts.proposal(&id).unwrap().0, patch("Saved draft"));
    assert!(!test.app.dirty());
}

fn put(session: &mut ProjectSession, name: &str, source: &str) -> usize {
    let asset = ndms_session::ScriptAsset {
        id: new_script_id(),
        kind: ndms_session::ScriptAssetKind::Script,
        name: name.into(),
        source: source.into(),
        version: 1,
        enabled: true,
        author: None,
        description: None,
    };
    session
        .apply(session.stamp(), &[Command::PutScript { asset }])
        .unwrap();
    entries(session.document()).len() - 1
}

/// MainWindow.Files.cs 361 calls SaveIfEdited before it writes the project.
#[test]
fn f2310_saving_the_project_stores_typed_text_and_keeps_the_editor() {
    let mut test = Saved::new();
    let (scripts, session) = test.session();
    scripts.sync_project(session);
    let index = put(session, "Mine", "// first");
    let id = entries(session.document())[index]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    test.save();
    let (scripts, session) = test.session();
    scripts.author(Intent::Edit(index), session).unwrap();
    assert!(!test.app.dirty());
    test.app.scripts.draft.as_mut().unwrap().asset.source = "// typed 日本語".into();
    assert!(test.app.dirty());
    let recovery = {
        let (scripts, session) = test.session();
        scripts.document_with_drafts(session).into_owned()
    };
    let recovered = ProjectSession::new(recovery);
    assert_eq!(source(&recovered, &id), "// typed 日本語");

    test.save_next();
    assert!(!test.app.dirty());
    let (scripts, session) = test.session();
    assert_eq!(source(session, &id), "// typed 日本語");
    // The same editor goes on, bound to the file that was just written.
    scripts.draft.as_mut().unwrap().asset.source = "// typed again".into();
    scripts.author(Intent::ContinueDraft, session).unwrap();
    assert_eq!(source(session, &id), "// typed again");
    // Storing the text approves nothing.
    assert!(scripts.review.as_ref().unwrap().approval.is_none());
    test.save_next();
    test.reopen();
    let (_, session) = test.session();
    assert_eq!(source(session, &id), "// typed again");
}

#[test]
fn f2310_a_new_script_and_an_unfinished_patch_are_saved_with_the_project() {
    let mut test = Saved::new();
    let (scripts, session) = test.session();
    scripts.sync_project(session);
    scripts.author(Intent::New, session).unwrap();
    assert!(!test.app.dirty(), "an empty editor is not work");
    test.app.scripts.draft.as_mut().unwrap().asset.source = "log(1)".into();
    test.save();
    let (scripts, session) = test.session();
    assert_eq!(entries(session.document())[0]["name"], "New script");
    let first = scripts.draft.as_ref().unwrap().asset.id.clone();
    assert_eq!(source(session, &first), "log(1)");
    scripts.author(Intent::DiscardDraft, session).unwrap();

    // A wire to a missing box does not compile, but it is the owner's work.
    let unfinished = serde_json::json!({
        "format":"nota.patch", "formatVersion":1, "kind":"tool", "meta":{"name":"Half"},
        "blocks":[{"id":"run","type":"event.run"},{"id":"x","type":"no.such.box"}], "wires":[]
    })
    .to_string();
    scripts.author(Intent::NewPatch, session).unwrap();
    let draft = scripts.draft.as_mut().unwrap();
    draft.asset.source = unfinished.clone();
    draft.patch_graph.edited = true;
    let patch = draft.asset.id.clone();
    assert!(scripts.author(Intent::SaveDraft, session).is_err());
    test.save_next();
    let (_, session) = test.session();
    assert_eq!(source(session, &patch), unfinished);
}

#[test]
fn f2310_text_that_cannot_be_saved_stays_open_and_stops_leaving() {
    let mut test = Saved::new();
    let (scripts, session) = test.session();
    scripts.sync_project(session);
    scripts.author(Intent::NewPatch, session).unwrap();
    test.app.scripts.draft.as_mut().unwrap().asset.source = "{ not JSON".into();
    let path = test.path.clone();
    let quit = crate::Transition::Quit;
    assert!(
        !test
            .app
            .write_copy(&test.ctx, &path, false, Some(&quit), None)
    );
    assert!(!path.exists());
    // A plain save still writes the song and says what it left out.
    assert!(test.app.write_copy(&test.ctx, &path, false, None, None));
    let notice = test.app.notice.as_ref().unwrap();
    assert!(notice.error && notice.message.contains("script editor"));
    assert!(test.app.dirty());
    assert_eq!(
        test.app.scripts.draft.as_ref().unwrap().asset.source,
        "{ not JSON"
    );
}

/// MainWindow.Scripts.cs 79 saves the text when the panel closes.
#[test]
fn f2310_closing_the_scripts_dock_stores_typed_text() {
    let mut test = Saved::new();
    let (scripts, session) = test.session();
    scripts.sync_project(session);
    let index = put(session, "Mine", "// first");
    scripts.author(Intent::Edit(index), session).unwrap();
    let id = scripts.draft.as_ref().unwrap().asset.id.clone();
    scripts.draft.as_mut().unwrap().asset.source = "// typed".into();
    test.app.scripts_visible = true;
    let ctx = test.ctx.clone();
    test.app.toggle_scripts_dock(&ctx);
    assert!(!test.app.scripts_visible);
    let (scripts, session) = test.session();
    assert_eq!(source(session, &id), "// typed");
    assert!(scripts.draft.is_some());
}
