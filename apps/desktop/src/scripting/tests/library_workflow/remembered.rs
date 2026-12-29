// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

const REMEMBER: &str = "Approve and remember on this PC";
const TOOL: &str = "tool({name:'Local tempo',run(){nota.set_tempo({bpm:135});}});\r\n";

impl View {
    fn settle(&mut self, session: &mut ProjectSession) {
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            self.panel.poll(session, &self.ctx);
            if !self.panel.busy() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "verification or inspection did not finish"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        if let Some(Err(error)) = &self.panel.feedback {
            panic!("{error}");
        }
    }

    fn shows(&mut self, session: &mut ProjectSession, text: &str) -> bool {
        self.frame(session, None).iter().any(|(_, node)| {
            node.label() == Some(text) || node.value().is_some_and(|s| s.contains(text))
        })
    }
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2352_remember_is_explicit_exact_and_revocable_across_desktop_restarts() {
    let (root, file, mut session) = fixture(TOOL.as_bytes());
    let state = root.path().canonicalize().unwrap().join("state");
    let manifest = session.document().manifest().clone();
    let bundle = session.document().root().to_owned();
    let mut view = View::new(&state);
    view.click(&mut session, "Review Synthetic");
    view.click(&mut session, "Approve these bytes");
    view.settle(&mut session);
    assert!(!state.exists());
    let mut view = View::new(&state);
    view.settle(&mut session);
    view.click(&mut session, "Review Synthetic");
    assert!(view.send(&mut session, Intent::Run).is_err());
    view.click(&mut session, REMEMBER);
    view.settle(&mut session);
    assert_eq!(session.document().manifest(), &manifest);
    assert!(!session.can_undo());

    let mut session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let mut view = View::new(&state);
    view.settle(&mut session);
    view.click(&mut session, "Review Synthetic");
    assert!(view.shows(&mut session, "Revoke approval"));
    assert!(view.panel.mcp_publications().next().is_none());
    assert!(view.panel.mcp_source_share(&session).is_none());
    assert_eq!(session.document().manifest(), &manifest);
    view.click(&mut session, "Run script");
    view.settle(&mut session);
    assert_eq!(session.playback_tempo().unwrap().bpm_at(0.), 135.);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &manifest);
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.playback_tempo().unwrap().bpm_at(0.), 135.);
    session.undo(session.stamp()).unwrap();
    view.click(&mut session, "Revoke approval");
    assert!(view.send(&mut session, Intent::Run).is_err());
    let mut view = View::new(&state);
    view.settle(&mut session);
    view.click(&mut session, "Review Synthetic");
    assert!(view.send(&mut session, Intent::Run).is_err());
    assert_eq!(fs::read(file).unwrap(), TOOL.as_bytes());
    assert!(!session.can_undo());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2352_changed_source_shows_previous_local_diff_and_never_approves_a_copy() {
    let (root, file, mut session) = fixture(TOOL.as_bytes());
    let state = root.path().canonicalize().unwrap().join("state");
    let mut view = View::new(&state);
    view.click(&mut session, "Review Synthetic");
    view.click(&mut session, REMEMBER);
    view.settle(&mut session);
    let (_other, _, mut copy) = fixture(TOOL.as_bytes());
    let mut view = View::new(&state);
    view.settle(&mut copy);
    view.click(&mut copy, "Review Synthetic");
    assert!(view.send(&mut copy, Intent::Run).is_err());
    assert!(!view.shows(&mut copy, "Changes since last approval on this PC"));

    fs::write(&file, TOOL.replace("135", "176")).unwrap();
    view.settle(&mut session);
    view.click(&mut session, "Review project scripts");
    assert!(view.shows(&mut session, "Changes since last approval on this PC"));
    assert!(view.shows(&mut session, "-    1 tool("));
    assert!(view.shows(&mut session, "+    1 tool("));
    view.click(&mut session, "Keep off");
    view.click(&mut session, "Review Synthetic");
    assert!(view.shows(&mut session, "Changes since last approval on this PC"));
    assert!(view.send(&mut session, Intent::Run).is_err());
    view.click(&mut session, "Forget saved approval");
    fs::write(file, TOOL).unwrap();
    let mut view = View::new(&state);
    view.settle(&mut session);
    view.click(&mut session, "Review Synthetic");
    assert!(view.send(&mut session, Intent::Run).is_err());
    assert!(!session.can_undo());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2352_group_remembers_only_marked_sources_and_rechecks_while_panel_is_hidden() {
    let (root, _, _, mut session) = project_review_fixture();
    let state = root.path().canonicalize().unwrap().join("state");
    let mut manifest = session.document().manifest().clone();
    manifest["scripting"]["items"][1]["id"] = json!("11111111-0000-4000-8000-000000000002");
    session.replace(session.document().with_manifest(manifest.clone()).unwrap());
    let mut view = View::new(&state);
    view.click(&mut session, "Review project scripts");
    view.click(&mut session, "Next");
    view.click(&mut session, "Mark source reviewed");
    view.click(&mut session, "Remember selected sources on this PC");
    view.click(&mut session, "Approve selected scripts");
    view.settle(&mut session);
    let mut view = View::new(&state);
    view.panel.poll(&mut session, &view.ctx);
    view.panel.suspend_interaction();
    view.settle(&mut session);
    view.click(&mut session, "Review Second");
    assert!(view.send(&mut session, Intent::Run).is_err());
    view.click(&mut session, "Review Synthetic");
    assert!(view.shows(&mut session, "Revoke approval"));
    assert_eq!(session.document().manifest(), &manifest);
    assert!(!session.can_undo());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2352_library_and_project_do_not_share_approval_even_with_the_same_id_and_source() {
    let (root, _, mut session) = fixture(TOOL.as_bytes());
    let state = root.path().canonicalize().unwrap().join("state");
    let id = entries(session.document())[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let directory = legacy(&state, &id, "script", TOOL);
    let mut view = View::new(&state);
    view.click(&mut session, "Open script library");
    view.click(&mut session, "Review library tool");
    view.click(&mut session, REMEMBER);
    view.settle(&mut session);
    let mut view = View::new(&state);
    view.settle(&mut session);
    view.click(&mut session, "Review Synthetic");
    assert!(view.send(&mut session, Intent::Run).is_err());
    view.click(&mut session, "Open script library");
    view.click(&mut session, "Review library tool");
    assert!(view.shows(&mut session, "Revoke approval"));
    assert!(view.send(&mut session, Intent::Publish).is_err());
    let meta = directory.join(format!("{id}.tool.json"));
    let text = fs::read_to_string(&meta).unwrap();
    fs::write(&meta, text.replace("Library example", "Different name")).unwrap();
    let mut view = View::new(&state);
    view.settle(&mut session);
    view.click(&mut session, "Open script library");
    view.click(&mut session, "Review library tool");
    assert!(view.send(&mut session, Intent::Run).is_err());
    assert!(!session.can_undo());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2352_unreadable_store_cannot_grant_or_overwrite_approval() {
    let (root, _, mut session) = fixture(TOOL.as_bytes());
    let state = root.path().canonicalize().unwrap().join("state");
    let mut view = View::new(&state);
    view.click(&mut session, "Review Synthetic");
    view.click(&mut session, REMEMBER);
    view.settle(&mut session);
    let file = state.join("scripting/approvals/approvals-v1.json");
    fs::write(&file, "{broken").unwrap();
    let mut view = View::new(&state);
    view.panel.poll(&mut session, &view.ctx);
    assert!(matches!(view.panel.feedback, Some(Err(_))));
    view.click(&mut session, "Review Synthetic");
    assert!(view.send(&mut session, Intent::Run).is_err());
    view.click(&mut session, REMEMBER);
    wait_for_approval(&mut view.panel, &mut session, &view.ctx);
    assert!(matches!(view.panel.feedback, Some(Err(_))));
    assert!(view.send(&mut session, Intent::Run).is_err());
    assert_eq!(fs::read_to_string(file).unwrap(), "{broken");
}
