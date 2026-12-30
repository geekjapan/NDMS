// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::accesskit::{Action, ActionRequest, NodeId};
use ndms_scripts::ImportedTool;
use ndms_session::{ScriptAsset, ScriptAssetKind};

use super::*;
use crate::custom_devices::export::Destination;

const PROJECT: &str = "// project source\r\n";
const SAVED: &str = "// library source\r\n";
const PATCH: &str = r#"{
    "format": "nota.patch", "formatVersion": 1, "kind": "tool",
    "meta": {"name":"Example patch"},
    "blocks": [{"id":"start","type":"event.run"}], "wires": []
}"#;

fn legacy(state_root: &std::path::Path, id: &str, kind: &str, source: &str) -> PathBuf {
    let directory = state_root.join("scripting/library");
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.join(format!("{id}.tool.json")),
        json!({
            "id": id, "name": "Library example", "kind": kind, "version": 3,
            "enabled": true, "author": "Synthetic", "description": "Library draft",
            "origin": "library", "draft": {"source":"// do not import this"}
        })
        .to_string(),
    )
    .unwrap();
    let suffix = if kind == "script" { "js" } else { "patch.json" };
    fs::write(directory.join(format!("{id}.{suffix}")), source).unwrap();
    directory
}

struct View {
    ctx: Context,
    panel: ScriptPanel,
    analysis: crate::analysis::AnalysisPanel,
}

impl View {
    fn new(state_root: &std::path::Path) -> Self {
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        ctx.style_mut(|style| style.animation_time = 0.0);
        Self {
            ctx,
            panel: ScriptPanel::with_state_root(Some(state_root)),
            analysis: crate::analysis::AnalysisPanel::default(),
        }
    }

    fn frame(
        &mut self,
        session: &mut ProjectSession,
        click: Option<NodeId>,
    ) -> Vec<(NodeId, egui::accesskit::Node)> {
        let mut action = None;
        let output = self.ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(360.0, 1200.0),
                )),
                events: click
                    .map(|target| {
                        egui::Event::AccessKitActionRequest(ActionRequest {
                            action: Action::Click,
                            target,
                            data: None,
                        })
                    })
                    .into_iter()
                    .collect(),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = self
                        .panel
                        .show(ui, session, false, None, &self.analysis, None);
                });
            },
        );
        if let Some(action) = action {
            self.panel
                .dispatch(action, session, &self.ctx, ScriptTransport::default());
        }
        output.platform_output.accesskit_update.unwrap().nodes
    }

    fn click(&mut self, session: &mut ProjectSession, label: &str) {
        self.try_click(session, label).unwrap();
    }

    fn try_click(&mut self, session: &mut ProjectSession, label: &str) -> Result<(), String> {
        let (target, node) = self
            .frame(session, None)
            .into_iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap_or_else(|| panic!("missing control {label:?}"));
        let rect = node.bounds().unwrap();
        assert!(
            rect.x0 >= 0.0 && rect.x1 <= 360.0,
            "{label:?} is out of bounds: {rect:?}"
        );
        self.frame(session, Some(target));
        match &self.panel.feedback {
            Some(Err(message)) => Err(message.clone()),
            _ => Ok(()),
        }
    }

    fn send(&mut self, session: &mut ProjectSession, intent: Intent) -> Result<(), String> {
        self.panel
            .handle(intent, session, &self.ctx, ScriptTransport::default())
    }
}

#[test]
fn picks_a_split_patch_and_reopens_a_nota_library_copy_without_approval() {
    let (root, _, mut session) = fixture(PROJECT.as_bytes());
    let root = root.path().canonicalize().unwrap();
    let id = "ff3ed727-6ba5-4455-8c06-de82b85ec726";
    let directory = legacy(&root, id, "toolPatch", PATCH);
    let mut view = View::new(&root);
    let before = session.stamp();
    view.click(&mut session, "Open script library");
    view.click(&mut session, "Open library copy");
    assert_eq!(session.stamp(), before);
    assert!(view.panel.review.is_none());
    view.click(&mut session, "Save copy to library");
    assert_eq!(session.stamp(), before);
    assert_eq!(
        fs::read_to_string(directory.join(format!("{id}.patch.json"))).unwrap(),
        PATCH
    );
    let copy_id = fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .find_map(|name| {
            name.strip_suffix(".tool.json")
                .filter(|id_at_path| *id_at_path != id)
                .map(str::to_owned)
        })
        .unwrap();
    let (copy, _) = ImportedTool::open_library(&directory, &copy_id).unwrap();
    assert!(!directory.join(format!("{copy_id}.notatool")).exists());
    assert_eq!(
        fs::read_to_string(directory.join(format!("{copy_id}.patch.json"))).unwrap(),
        PATCH
    );
    assert_ne!(copy.id(), id);
    assert_eq!(copy.source(), PATCH);
    assert_eq!(copy.kind(), BundleScriptKind::ToolPatch);

    view.click(&mut session, "Save to project");
    assert_eq!(entries(session.document())[1]["id"], id);
    assert_eq!(review_session_script(&session, 1).unwrap().source(), PATCH);
    view.send(&mut session, Intent::Review(1)).unwrap();
    assert!(view.panel.review.as_ref().unwrap().approval.is_none());
    assert_eq!(
        view.send(&mut session, Intent::Run).unwrap_err(),
        "Approve these bytes first."
    );
    assert_eq!(session.playback_tempo().unwrap().bpm_at(0.0), 120.0);

    let reopened = View::new(&root);
    let (_, restored) = reopened.panel.library.find(copy.id()).unwrap().unwrap();
    assert_eq!(restored.source(), PATCH);
    assert_eq!(restored.description(), "Library draft");
}

#[test]
fn project_and_library_updates_have_distinct_destinations_and_recheck_captured_versions() {
    let (root, sidecar, mut session) = fixture(PROJECT.as_bytes());
    let root = root.path().canonicalize().unwrap();
    let id = entries(session.document())[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let directory = legacy(&root, &id, "script", SAVED);
    let source = directory.join(format!("{id}.js"));
    let metadata = directory.join(format!("{id}.tool.json"));
    let package = directory.join(format!("{id}.notatool"));
    let mut view = View::new(&root);
    view.send(&mut session, Intent::Edit(0)).unwrap();
    let before = session.stamp();
    fs::write(&source, "// external edit").unwrap();
    assert!(
        view.send(&mut session, Intent::UpdateLibrary)
            .unwrap_err()
            .contains("changed")
    );
    assert!(!package.exists());
    assert_eq!(fs::read_to_string(&source).unwrap(), "// external edit");
    assert_eq!(session.stamp(), before);
    assert!(view.panel.draft.is_some());

    view.send(&mut session, Intent::DiscardDraft).unwrap();
    view.send(&mut session, Intent::Edit(0)).unwrap();
    view.send(&mut session, Intent::UpdateLibrary).unwrap();
    assert_eq!(session.stamp(), before);
    assert_eq!(fs::read_to_string(&source).unwrap(), PROJECT);
    assert_eq!(fs::read_to_string(&sidecar).unwrap(), PROJECT);
    assert!(!package.exists());
    let (library_copy, _) = ImportedTool::open_library(&directory, &id).unwrap();
    assert_eq!(library_copy.source(), PROJECT);
    assert_eq!(library_copy.version(), 4);
    assert_eq!(library_copy.name(), "Library example");
    assert_eq!(library_copy.author(), "Synthetic");
    assert_eq!(library_copy.description(), "Library draft");
    let mut exchanged: Value =
        serde_json::from_str(&fs::read_to_string(&metadata).unwrap()).unwrap();
    assert_eq!(exchanged["draft"]["source"], "// do not import this");
    fs::write(&source, SAVED).unwrap();
    view.send(&mut session, Intent::DiscardDraft).unwrap();
    view.send(&mut session, Intent::Edit(0)).unwrap();
    view.send(&mut session, Intent::UseLibraryVersion).unwrap();
    assert_eq!(session.stamp(), before);

    exchanged["description"] = json!("Changed on disk after selection");
    let latest = exchanged.to_string();
    fs::write(&metadata, &latest).unwrap();
    assert!(
        view.send(&mut session, Intent::SaveDraft)
            .unwrap_err()
            .contains("changed")
    );
    assert_eq!(session.stamp(), before);
    assert_eq!(fs::read_to_string(&metadata).unwrap(), latest);

    view.send(&mut session, Intent::DiscardDraft).unwrap();
    view.send(&mut session, Intent::Edit(0)).unwrap();
    view.send(&mut session, Intent::UseLibraryVersion).unwrap();
    view.send(&mut session, Intent::SaveDraft).unwrap();
    assert_ne!(session.stamp(), before);
    assert_eq!(review_session_script(&session, 0).unwrap().source(), SAVED);
    let project = &entries(session.document())[0];
    assert_eq!(project["name"], "Synthetic");
    assert_eq!(project["author"], Value::Null);
    assert_eq!(project["description"], Value::Null);
    assert_eq!(project["version"], 5);
    assert_eq!(fs::read_to_string(&metadata).unwrap(), latest);
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        review_session_script(&session, 0).unwrap().source(),
        PROJECT
    );
}

#[test]
fn legacy_overlays_remain_reviewable_and_cannot_overwrite_a_split_copy() {
    let (root, _, mut session) = fixture(PROJECT.as_bytes());
    let root = root.path().canonicalize().unwrap();
    let id = entries(session.document())[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let directory = legacy(&root, &id, "script", SAVED);
    let package = directory.join(format!("{id}.notatool"));
    let exchanged = json!({
        "format": "nota.tool", "formatVersion": 1, "id": id,
        "kind": "script", "name": "Older exchange copy", "source": "// overlay",
        "version": 8
    })
    .to_string();
    fs::write(&package, &exchanged).unwrap();
    let mut view = View::new(&root);
    view.click(&mut session, "Open script library");
    let labels: Vec<_> = view
        .frame(&mut session, None)
        .into_iter()
        .filter_map(|(_, node)| node.label().or(node.value()).map(str::to_owned))
        .collect();
    assert!(labels.contains(&"Script · Library example".to_owned()));
    assert!(labels.contains(&"Legacy file · Script · Older exchange copy".to_owned()));
    view.click(&mut session, "Open legacy copy");
    assert!(view.panel.review.is_none());
    view.send(&mut session, Intent::DiscardDraft).unwrap();
    let (_, active) = view.panel.library.find(&id).unwrap().unwrap();
    assert_eq!(active.source(), SAVED);
    view.send(&mut session, Intent::Edit(0)).unwrap();
    view.send(&mut session, Intent::UpdateLibrary).unwrap();
    assert_eq!(fs::read_to_string(&package).unwrap(), exchanged);
    assert_eq!(
        ImportedTool::open_library(&directory, &id)
            .unwrap()
            .0
            .source(),
        PROJECT
    );
}

#[test]
fn updating_an_exchange_only_copy_publishes_split_files_and_keeps_the_exchange() {
    let (root, _, mut session) = fixture(PROJECT.as_bytes());
    let root = root.path().canonicalize().unwrap();
    let id = entries(session.document())[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let directory = root.join("scripting/library");
    fs::create_dir_all(&directory).unwrap();
    let package = directory.join(format!("{id}.notatool"));
    let exchanged = json!({
        "format": "nota.tool", "formatVersion": 1, "id": id,
        "kind": "script", "name": "Legacy edition", "source": "// overlay",
        "author": "Library author", "description": "Library description", "version": 8
    })
    .to_string();
    fs::write(&package, &exchanged).unwrap();
    let mut view = View::new(&root);
    view.send(&mut session, Intent::Edit(0)).unwrap();
    view.send(&mut session, Intent::UpdateLibrary).unwrap();
    assert_eq!(fs::read_to_string(&package).unwrap(), exchanged);
    let (active, _) = ImportedTool::open_library(&directory, &id).unwrap();
    assert_eq!(active.source(), PROJECT);
    assert_eq!(active.name(), "Legacy edition");
    assert_eq!(active.author(), "Library author");
    assert_eq!(active.description(), "Library description");
    assert_eq!(active.version(), 9);
}

#[test]
fn changing_the_split_kind_preserves_the_old_source_and_refuses_occupied_targets() {
    let (root, _, session) = fixture(PROJECT.as_bytes());
    let root = root.path().canonicalize().unwrap();
    let id = entries(session.document())[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let directory = legacy(&root, &id, "script", SAVED);
    let source = directory.join(format!("{id}.js"));
    let target = directory.join(format!("{id}.patch.json"));
    let view = View::new(&root);
    let (entry, _) = view.panel.library.find(&id).unwrap().unwrap();
    let patch = ScriptAsset {
        id: id.clone(),
        name: "Project edition".into(),
        kind: ScriptAssetKind::ToolPatch,
        source: PATCH.into(),
        version: 4,
        enabled: true,
        author: None,
        description: None,
    };

    fs::write(&target, "{}").unwrap();
    assert!(view.panel.library.write(&patch, Some(&entry)).is_err());
    assert_eq!(fs::read_to_string(&target).unwrap(), "{}");
    assert_eq!(
        ImportedTool::open_library(&directory, &id)
            .unwrap()
            .0
            .source(),
        SAVED
    );
    fs::remove_file(&target).unwrap();

    view.panel.library.write(&patch, Some(&entry)).unwrap();
    let (active, _) = ImportedTool::open_library(&directory, &id).unwrap();
    assert_eq!(active.kind(), BundleScriptKind::ToolPatch);
    assert_eq!(active.source(), PATCH);
    assert_eq!(active.version(), 4);
    assert_eq!(active.name(), "Library example");
    assert_eq!(fs::read_to_string(source).unwrap(), SAVED);
}

#[test]
fn interrupted_new_copy_recovers_only_the_same_source() {
    let (root, _, mut session) = fixture(PROJECT.as_bytes());
    let root = root.path().canonicalize().unwrap();
    let id = entries(session.document())[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let directory = root.join("scripting/library");
    fs::create_dir_all(&directory).unwrap();
    let source = directory.join(format!("{id}.js"));
    let mut view = View::new(&root);
    view.send(&mut session, Intent::Edit(0)).unwrap();
    assert!(view.panel.library.find(&id).unwrap().is_none());
    fs::write(&source, SAVED).unwrap();
    assert!(view.send(&mut session, Intent::SaveLibrary).is_err());
    assert_eq!(fs::read_to_string(&source).unwrap(), SAVED);
    assert!(!directory.join(format!("{id}.tool.json")).exists());
    fs::write(&source, PROJECT).unwrap();
    view.send(&mut session, Intent::SaveLibrary).unwrap();
    assert_eq!(
        ImportedTool::open_library(&directory, &id)
            .unwrap()
            .0
            .source(),
        PROJECT
    );
}

#[test]
fn saved_user_tool_blocks_can_be_reviewed_but_never_lowered() {
    let (root, _, mut session) = fixture(PROJECT.as_bytes());
    let root = root.path().canonicalize().unwrap();
    let id = "ff3ed727-6ba5-4455-8c06-de82b85ec726";
    let source = json!({
        "format": "nota.patch", "formatVersion": 1, "kind": "tool",
        "blocks": [{"id": "start", "type": "event.run"}, {"id": "user", "type": "user.example"}],
        "wires": [{"from": "start.fired", "to": "user.run"}]
    });
    let directory = legacy(&root, id, "toolPatch", &source.to_string());
    let mut view = View::new(&root);
    let (entry, tool) = view.panel.library.find(id).unwrap().unwrap();
    assert_eq!(tool.source(), source.to_string());
    assert!(tool.javascript().is_err());
    assert!(ndms_scripts::preview_tool_patch(tool.source()).is_err());
    view.send(&mut session, Intent::OpenLibrary(entry)).unwrap();
    assert!(view.panel.review.is_none());
    view.send(&mut session, Intent::SaveLibraryCopy).unwrap();
    assert_eq!(
        fs::read_dir(&directory)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|file| file.file_name().to_string_lossy().ends_with(".tool.json"))
            .count(),
        2
    );

    let mut malformed = source;
    malformed["wires"][0]["to"] = json!("user.invalid");
    fs::write(
        directory.join(format!("{id}.patch.json")),
        malformed.to_string(),
    )
    .unwrap();
    assert!(view.panel.library.find(id).is_err());
}

#[test]
fn export_preserves_nota_v1_bytes_and_rejects_unconfirmed_or_invalid_destinations() {
    let (root, _, mut session) = fixture(PROJECT.as_bytes());
    let root = root.path().canonicalize().unwrap();
    let mut view = View::new(&root);
    let output = root.join("Synthetic.notatool");
    let before = session.stamp();
    view.send(&mut session, Intent::Edit(0)).unwrap();
    view.send(&mut session, Intent::ExportTool(Destination::new(&output)))
        .unwrap();
    let bytes = fs::read(&output).unwrap();
    let tool = ImportedTool::open(&output).unwrap();
    assert_eq!(tool.source(), PROJECT);
    assert_eq!(tool.id(), entries(session.document())[0]["id"]);
    assert_eq!(tool.name(), "Synthetic");
    assert_eq!(tool.version(), 1);

    assert!(
        view.send(&mut session, Intent::ExportTool(Destination::new(&output)))
            .unwrap_err()
            .contains("already exists")
    );
    assert!(
        view.send(
            &mut session,
            Intent::ExportTool(Destination::new(root.join("invalid.txt")))
        )
        .is_err()
    );
    assert_eq!(session.stamp(), before);
    assert_eq!(fs::read(output).unwrap(), bytes);

    let invalid = ScriptAsset {
        id: ndms_scripts::new_script_id(),
        kind: ScriptAssetKind::ToolPatch,
        name: "Bad patch".into(),
        source: "{}".into(),
        version: 1,
        enabled: true,
        author: None,
        description: None,
    };
    let output = root.join("bad.notatool");
    assert!(library::export(&Destination::new(&output), &invalid).is_err());
    assert!(!output.exists());
}

#[cfg(unix)]
#[test]
fn refuses_linked_library_source_and_never_creates_files_through_a_linked_directory() {
    use std::os::unix::fs::symlink;

    let (root, _, mut session) = fixture(PROJECT.as_bytes());
    let root = root.path().canonicalize().unwrap();
    let id = entries(session.document())[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let directory = legacy(&root, &id, "script", SAVED);
    let external = root.join("outside.js");
    fs::write(&external, SAVED).unwrap();
    let source = directory.join(format!("{id}.js"));
    fs::remove_file(&source).unwrap();
    symlink(&external, &source).unwrap();
    let mut view = View::new(&root);
    assert!(view.panel.library.find(&id).is_err());
    assert_eq!(fs::read_to_string(&external).unwrap(), SAVED);

    let outside = root.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::rename(&directory, root.join("previous-library")).unwrap();
    symlink(&outside, &directory).unwrap();
    view.send(&mut session, Intent::Edit(0)).unwrap();
    assert!(view.send(&mut session, Intent::SaveLibrary).is_err());
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

#[test]
fn switching_project_kind_rechecks_the_new_sidecar_and_preserves_local_metadata() {
    let (root, original, mut session) = fixture(PROJECT.as_bytes());
    let root = root.path().canonicalize().unwrap();
    let id = entries(session.document())[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    legacy(&root, &id, "toolPatch", PATCH);
    let mut view = View::new(&root);
    let before = session.stamp();
    view.send(&mut session, Intent::Edit(0)).unwrap();
    view.send(&mut session, Intent::UseLibraryVersion).unwrap();
    let other = original.with_extension("patch.json");
    fs::write(&other, "// unrelated").unwrap();
    assert!(view.send(&mut session, Intent::SaveDraft).is_err());
    assert_eq!(session.stamp(), before);
    assert_eq!(fs::read_to_string(&other).unwrap(), "// unrelated");
    fs::remove_file(other).unwrap();
    view.send(&mut session, Intent::SaveDraft).unwrap();
    let script = review_session_script(&session, 0).unwrap();
    assert_eq!(script.name(), "Synthetic");
    assert_eq!(script.source(), PATCH);
    assert_eq!(script.kind(), BundleScriptKind::ToolPatch);
    assert_eq!(fs::read_to_string(original).unwrap(), PROJECT);
    session.undo(session.stamp()).unwrap();
    assert_eq!(
        review_session_script(&session, 0).unwrap().source(),
        PROJECT
    );
}

#[test]
fn importing_twice_keeps_project_and_existing_library_items_inert_and_distinct() {
    let (root, _, mut session) = fixture(PROJECT.as_bytes());
    let root = root.path().canonicalize().unwrap();
    let id = entries(session.document())[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let file = root.join("Input.notatool");
    fs::write(
        &file,
        json!({
            "format": "nota.tool", "formatVersion": 1, "id": id, "kind": "script",
            "name": "Synthetic", "version": 7, "source": SAVED
        })
        .to_string(),
    )
    .unwrap();
    let before = session.stamp();
    let mut view = View::new(&root);
    for _ in 0..2 {
        view.send(&mut session, Intent::Import(file.clone()))
            .unwrap();
        assert!(view.panel.review.is_none() && view.panel.draft.is_none());
        assert!(view.panel.kept.is_empty());
    }
    assert_eq!(session.stamp(), before);
    let directory = root.join("scripting/library");
    let mut names = Vec::new();
    for file in fs::read_dir(&directory).unwrap() {
        let path = file.unwrap().path();
        if let Some(item) = path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .strip_suffix(".tool.json")
        {
            assert_ne!(item, id);
            let (tool, _) = ImportedTool::open_library(&directory, item).unwrap();
            assert_eq!(tool.source(), SAVED);
            assert_eq!(tool.version(), 7);
            names.push(tool.name().to_owned());
        }
    }
    names.sort();
    assert_eq!(names, ["Synthetic 2", "Synthetic 3"]);
}

#[test]
fn direct_library_review_is_local_and_bound_to_exact_metadata_and_source() {
    let (root, _, mut session) = fixture(PROJECT.as_bytes());
    let root = root.path().canonicalize().unwrap();
    let id = entries(session.document())[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let directory = legacy(&root, &id, "script", SAVED);
    let before = session.stamp();
    let mut view = View::new(&root);
    view.click(&mut session, "Open script library");
    view.click(&mut session, "Review library tool");
    let review = &view.panel.review.as_ref().unwrap().bundle;
    assert_eq!(review.project_index(), None);
    assert_eq!(review.source(), SAVED);
    assert!(!review.same_item(&review_session_script(&session, 0).unwrap()));
    assert!(review.verified_relocation(&session).unwrap().is_none());
    assert_eq!(
        view.send(&mut session, Intent::Run).unwrap_err(),
        "Approve these bytes first."
    );
    let (selected, _) = view.panel.library.find(&id).unwrap().unwrap();
    let metadata = directory.join(format!("{id}.tool.json"));
    let mut item: Value = serde_json::from_str(&fs::read_to_string(&metadata).unwrap()).unwrap();
    item["enabled"] = json!(false);
    fs::write(&metadata, item.to_string()).unwrap();
    assert!(
        view.panel
            .review
            .as_ref()
            .unwrap()
            .verify(&session)
            .is_err()
    );
    assert!(
        view.send(&mut session, Intent::ReviewLibrary(selected))
            .is_err()
    );
    let (disabled, _) = view.panel.library.find(&id).unwrap().unwrap();
    view.send(&mut session, Intent::ReviewLibrary(disabled))
        .unwrap();
    let review = view.panel.review.as_ref().unwrap();
    assert!(!review.bundle.enabled());
    assert!(review.verify(&session).is_err());
    legacy(&root, &id, "script", SAVED);
    let (enabled, _) = view.panel.library.find(&id).unwrap().unwrap();
    view.send(&mut session, Intent::ReviewLibrary(enabled))
        .unwrap();
    fs::write(directory.join(format!("{id}.js")), PROJECT).unwrap();
    assert!(
        view.panel
            .review
            .as_ref()
            .unwrap()
            .verify(&session)
            .is_err()
    );
    assert_eq!(session.stamp(), before);
    assert_eq!(entries(session.document()).len(), 1);
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn approved_library_tool_runs_locally_without_embedding_or_publishing() {
    let (root, _, mut session) = fixture(PROJECT.as_bytes());
    let root = root.path().canonicalize().unwrap();
    let id = entries(session.document())[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let source = r#"tool({ name: "Local only", can: "read", run() { return "reviewed"; } });"#;
    let directory = legacy(&root, &id, "script", source);
    let mut view = View::new(&root);
    view.panel.sync_project(&session);
    let before = session.stamp();
    let (entry, _) = view.panel.library.find(&id).unwrap().unwrap();
    view.send(&mut session, Intent::ReviewLibrary(entry))
        .unwrap();
    view.send(&mut session, Intent::Approve).unwrap();
    wait_for_approval(&mut view.panel, &mut session, &view.ctx);
    for intent in [Intent::Inspect, Intent::Run] {
        view.send(&mut session, intent).unwrap();
        let end = Instant::now() + Duration::from_secs(4);
        while view.panel.pending.is_some() {
            assert!(Instant::now() < end);
            view.panel.poll(&mut session, &view.ctx);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    assert_eq!(
        view.panel
            .feedback
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap()
            .outcome
            .result,
        "reviewed"
    );
    assert_eq!(view.panel.palette_tools(&session).len(), 1);
    assert!(view.send(&mut session, Intent::ToggleSourceShare).is_err());
    assert!(view.send(&mut session, Intent::Publish).is_err());
    assert!(view.panel.mcp_source_share(&session).is_none());
    assert_eq!(view.panel.mcp_publications().count(), 0);
    fs::write(directory.join(format!("{id}.js")), "// after approval").unwrap();
    assert!(view.panel.palette_tools(&session).is_empty());
    fs::write(directory.join(format!("{id}.js")), source).unwrap();
    assert!(view.panel.palette_tools(&session).is_empty());
    view.panel.poll(&mut session, &view.ctx);
    assert!(view.panel.review.as_ref().unwrap().approval.is_none());
    assert!(view.send(&mut session, Intent::Run).is_err());

    view.send(&mut session, Intent::Approve).unwrap();
    wait_for_approval(&mut view.panel, &mut session, &view.ctx);
    fs::write(directory.join(format!("{id}.js")), "// changed again").unwrap();
    view.panel.review.as_mut().unwrap().library_checked = None;
    view.panel.poll(&mut session, &view.ctx);
    assert!(view.panel.review.as_ref().unwrap().approval.is_none());
    assert_eq!(session.stamp(), before);
    assert_eq!(
        review_session_script(&session, 0).unwrap().source(),
        PROJECT
    );
}

#[test]
fn an_unreadable_id_does_not_block_an_independent_import() {
    let (root, _, mut session) = fixture(PROJECT.as_bytes());
    let root = root.path().canonicalize().unwrap();
    let id = "ff3ed727-6ba5-4455-8c06-de82b85ec726";
    let directory = root.join("scripting/library");
    fs::create_dir_all(&directory).unwrap();
    let existing = directory.join(format!("{id}.tool.json"));
    fs::write(&existing, "unfinished").unwrap();
    let file = root.join("Input.notatool");
    fs::write(
        &file,
        json!({
            "format": "nota.tool", "formatVersion": 1, "id": id, "kind": "script",
            "name": "From file", "version": 7, "source": SAVED
        })
        .to_string(),
    )
    .unwrap();
    let mut view = View::new(&root);
    view.send(&mut session, Intent::Import(file)).unwrap();
    assert_eq!(fs::read_to_string(existing).unwrap(), "unfinished");
    assert!(!directory.join(format!("{id}.js")).exists());
    assert_eq!(view.panel.library.listed().count(), 1);
}

#[cfg(unix)]
#[test]
fn linked_state_ancestor_never_receives_library_files() {
    let (root, _, mut session) = fixture(PROJECT.as_bytes());
    let root = root.path().canonicalize().unwrap();
    let outside = root.join("outside");
    fs::create_dir(&outside).unwrap();
    let linked = root.join("linked");
    std::os::unix::fs::symlink(&outside, &linked).unwrap();
    let mut view = View::new(&linked.join("state"));
    view.send(&mut session, Intent::Edit(0)).unwrap();
    assert!(view.send(&mut session, Intent::SaveLibrary).is_err());
    assert_eq!(fs::read_dir(outside).unwrap().count(), 0);
}

#[test]
fn switching_back_to_the_identical_unowned_project_sidecar_is_undoable() {
    let (root, original, mut session) = fixture(PROJECT.as_bytes());
    let root = root.path().canonicalize().unwrap();
    let id = entries(session.document())[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut view = View::new(&root);
    for (kind, source) in [("toolPatch", PATCH), ("script", PROJECT)] {
        legacy(&root, &id, kind, source);
        view.send(&mut session, Intent::Edit(0)).unwrap();
        view.send(&mut session, Intent::UseLibraryVersion).unwrap();
        view.send(&mut session, Intent::SaveDraft).unwrap();
        assert_eq!(review_session_script(&session, 0).unwrap().source(), source);
    }
    assert_eq!(fs::read_to_string(original).unwrap(), PROJECT);
    session.undo(session.stamp()).unwrap();
    assert_eq!(review_session_script(&session, 0).unwrap().source(), PATCH);
}

#[test]
fn reopened_updates_bind_the_version_to_either_side_of_the_source_rename() {
    let (root, _, mut session) = fixture(PROJECT.as_bytes());
    let root = root.path().canonicalize().unwrap();
    let id = entries(session.document())[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let directory = legacy(&root, &id, "script", SAVED);
    let metadata = directory.join(format!("{id}.tool.json"));
    let source = directory.join(format!("{id}.js"));
    let (original, _, text) = ImportedTool::open_library_with_metadata(&directory, &id).unwrap();
    let incoming = "// pending update";
    let marker = original
        .pending_library_update(serde_json::from_str(&text).unwrap(), incoming, 4)
        .unwrap();
    fs::write(&metadata, &marker).unwrap();
    let load = || ImportedTool::open_library(&directory, &id).unwrap().0;
    assert_eq!((load().version(), load().source()), (3, SAVED));
    fs::write(&source, incoming).unwrap();
    assert_eq!((load().version(), load().source()), (4, incoming));
    fs::write(&source, "// somebody else's edit").unwrap();
    assert!(ImportedTool::open_library(&directory, &id).is_err());
    fs::write(&source, incoming).unwrap();
    let mut view = View::new(&root);
    view.send(&mut session, Intent::Edit(0)).unwrap();
    view.send(&mut session, Intent::UpdateLibrary).unwrap();
    assert_eq!((load().version(), load().source()), (5, PROJECT));
    let final_meta: Value = serde_json::from_str(&fs::read_to_string(metadata).unwrap()).unwrap();
    assert!(final_meta.get("ndmsPendingUpdate").is_none());
    assert_eq!(final_meta["draft"]["source"], "// do not import this");
}

fn project_review_fixture() -> (tempfile::TempDir, PathBuf, PathBuf, ProjectSession) {
    let source = "// synthetic\r\n".repeat(PAGE_BYTES / 12);
    let (root, first, mut session) = fixture(source.as_bytes());
    let second = first.with_file_name("second.js");
    fs::write(&second, source.as_bytes()).unwrap();
    let mut manifest = session.document().manifest().clone();
    manifest["scripting"]["items"]
        .as_array_mut()
        .unwrap()
        .extend([
            json!({"file": "scripting/second.js", "kind": "tool", "name": "Second"}),
            json!({"file": "scripting/disabled.js", "kind": "script", "enabled": false}),
        ]);
    session.replace(session.document().with_manifest(manifest).unwrap());
    (root, first, second, session)
}

fn grouped_approve_disabled(view: &mut View, session: &mut ProjectSession) -> bool {
    view.frame(session, None)
        .into_iter()
        .find_map(|(_, node)| {
            (node.label() == Some("Approve all reviewed scripts")).then(|| node.is_disabled())
        })
        .expect("grouped approval button")
}

fn review_group_sources(view: &mut View, session: &mut ProjectSession) {
    view.click(session, "Review project scripts");
    assert!(grouped_approve_disabled(view, session));
    assert!(
        view.frame(session, None).into_iter().any(|(_, node)| {
            node.label() == Some("Mark source reviewed") && node.is_disabled()
        }),
        "the first page cannot acknowledge a multi-page source"
    );
    view.click(session, "Next");
    view.click(session, "Mark source reviewed");
    assert!(view.frame(session, None).into_iter().any(|(_, node)| {
        node.label() == Some("Approve selected scripts") && !node.is_disabled()
    }));
    view.click(session, "Next script");
    view.click(session, "Next");
    view.click(session, "Mark source reviewed");
    assert!(!grouped_approve_disabled(view, session));
}

fn finish_group_verification(view: &mut View, session: &mut ProjectSession) {
    let deadline = Instant::now() + Duration::from_secs(4);
    while view.panel.project_trust.is_verifying() {
        assert!(Instant::now() < deadline);
        assert!(!view.panel.poll(session, &view.ctx));
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn f2352_grouped_review_approves_only_acknowledged_project_sources() {
    let (root, first, second, mut session) = project_review_fixture();
    let mut view = View::new(root.path());
    let fingerprint = review_session_script(&session, 0).unwrap().fingerprint();
    let stamp = session.stamp();
    let manifest = session.document().manifest().clone();

    view.click(&mut session, "Review project scripts");
    assert!(
        view.panel
            .begin_project_approval(&session, &view.ctx, |_| panic!("unreviewed source"))
            .is_err()
    );
    view.click(&mut session, "Keep off");
    view.send(&mut session, Intent::Review(0)).unwrap();
    assert!(view.panel.review.as_ref().unwrap().approval.is_none());

    review_group_sources(&mut view, &mut session);
    let first_host = ScriptHost::new(&first).unwrap();
    let second_host = ScriptHost::new(&second).unwrap();
    let hosts = vec![first_host.clone(), second_host.clone()];
    let (release, verified) = mpsc::channel();
    view.panel
        .begin_project_approval(&session, &view.ctx, move |count| {
            assert_eq!(count, hosts.len());
            verified.recv_timeout(Duration::from_secs(4)).unwrap();
            Ok(hosts)
        })
        .unwrap();
    assert!(!first_host.is_approved(fingerprint));
    assert!(!second_host.is_approved(fingerprint));
    release.send(()).unwrap();
    finish_group_verification(&mut view, &mut session);
    assert!(first_host.is_approved(fingerprint));
    assert!(second_host.is_approved(fingerprint));
    let review = view.panel.review.as_ref().unwrap();
    assert_eq!(review.bundle.project_index(), Some(0));
    assert!(review.approval.is_some());
    assert!(review.inspection.is_none());
    view.click(&mut session, "Revoke approval");
    assert!(!first_host.is_approved(fingerprint));
    assert!(
        second_host.is_approved(fingerprint),
        "identical bytes have separate grants"
    );
    view.click(&mut session, "Reload Synthetic");
    assert!(view.panel.review.as_ref().unwrap().approval.is_none());
    for index in [1, 0, 1] {
        view.send(&mut session, Intent::Review(index)).unwrap();
        let review = view.panel.review.as_ref().unwrap();
        assert_eq!(review.approval.is_some(), index == 1);
        assert!(review.inspection.is_none());
    }

    assert!(view.panel.mcp_publications().next().is_none());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &manifest);
    assert!(!session.can_undo());
    session.replace(session.document().clone());
    view.frame(&mut session, None);
    assert!(!second_host.is_approved(fingerprint));
    view.send(&mut session, Intent::Review(1)).unwrap();
    assert!(view.panel.review.as_ref().unwrap().approval.is_none());
}

#[test]
fn f2352_grouped_review_approves_only_the_selected_subset() {
    let (root, first, second, mut session) = project_review_fixture();
    let mut view = View::new(root.path());
    review_group_sources(&mut view, &mut session);
    view.click(&mut session, "Previous script");
    view.click(&mut session, "Remove from approval");
    assert!(view.frame(&mut session, None).into_iter().any(|(_, node)| {
        node.label() == Some("Approve selected scripts") && !node.is_disabled()
    }));

    fs::write(&first, b"// unselected source changed").unwrap();
    let second_host = ScriptHost::new(&second).unwrap();
    let verified = second_host.clone();
    view.panel
        .begin_project_approval(&session, &view.ctx, move |count| {
            assert_eq!(count, 1);
            Ok(vec![verified])
        })
        .unwrap();
    finish_group_verification(&mut view, &mut session);
    view.send(&mut session, Intent::Review(0)).unwrap();
    assert!(view.panel.review.as_ref().unwrap().approval.is_none());
    view.send(&mut session, Intent::Review(1)).unwrap();
    let review = view.panel.review.as_ref().unwrap();
    assert!(review.approval.is_some());
    assert!(second_host.is_approved(review.bundle.fingerprint()));
}

#[test]
fn f2352_grouped_review_keeps_existing_individual_approval_independent() {
    let (root, first, second, mut session) = project_review_fixture();
    let mut view = View::new(root.path());
    view.frame(&mut session, None);
    view.send(&mut session, Intent::Review(0)).unwrap();
    let reviewed = view.panel.review.as_ref().unwrap().bundle.fingerprint();
    let individual = ScriptHost::new(&first).unwrap();
    let verified = individual.clone();
    view.panel
        .begin_approval(&session, &view.ctx, move || Ok(verified))
        .unwrap();
    wait_for_approval(&mut view.panel, &mut session, &view.ctx);

    view.click(&mut session, "Review project scripts");
    view.click(&mut session, "Next");
    view.click(&mut session, "Mark source reviewed");
    assert!(!grouped_approve_disabled(&mut view, &mut session));
    let grouped = ScriptHost::new(&second).unwrap();
    let verified = grouped.clone();
    view.panel
        .begin_project_approval(&session, &view.ctx, move |count| {
            assert_eq!(count, 1);
            Ok(vec![verified])
        })
        .unwrap();
    finish_group_verification(&mut view, &mut session);
    assert!(individual.is_approved(reviewed));
    assert!(grouped.is_approved(reviewed));
    view.click(&mut session, "Revoke approval");
    view.click(&mut session, "Reload Synthetic");
    assert!(!individual.is_approved(reviewed));
    assert!(view.panel.review.as_ref().unwrap().approval.is_none());
    assert!(grouped.is_approved(reviewed));
}

#[test]
fn f2352_grouped_review_rejects_source_changes_and_io_without_partial_grants() {
    for missing in [false, true] {
        let (root, first, second, mut session) = project_review_fixture();
        let mut view = View::new(root.path());
        review_group_sources(&mut view, &mut session);
        let fingerprint = review_session_script(&session, 0).unwrap().fingerprint();
        let first_host = ScriptHost::new(&first).unwrap();
        let second_host = ScriptHost::new(&second).unwrap();
        if missing {
            fs::remove_file(&second).unwrap();
            assert!(
                view.panel
                    .begin_project_approval(&session, &view.ctx, |_| {
                        panic!("an unreadable source must fail before sandbox verification")
                    })
                    .is_err()
            );
        } else {
            let hosts = vec![first_host.clone(), second_host.clone()];
            let (release, verified) = mpsc::channel();
            view.panel
                .begin_project_approval(&session, &view.ctx, move |_| {
                    verified.recv_timeout(Duration::from_secs(4)).unwrap();
                    Ok(hosts)
                })
                .unwrap();
            fs::write(&second, b"// external change").unwrap();
            release.send(()).unwrap();
            finish_group_verification(&mut view, &mut session);
            assert!(matches!(view.panel.feedback, Some(Err(_))));
        }
        assert!(!first_host.is_approved(fingerprint));
        assert!(!second_host.is_approved(fingerprint));
        view.send(&mut session, Intent::Review(0)).unwrap();
        assert!(view.panel.review.as_ref().unwrap().approval.is_none());
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod remembered;
#[test]
fn f2402_tool_overwrite_requires_confirmation_and_reopens_without_approval() {
    let (root, _, mut session) = fixture(PROJECT.as_bytes());
    let root = root.path().canonicalize().unwrap();
    let output = root.join("共有 tool.notatool");
    fs::write(&output, b"previous").unwrap();
    let mut view = View::new(&root);
    let stamp = session.stamp();
    view.click(&mut session, "Edit");
    for choice in ["Cancel export", "Replace"] {
        crate::files::TEST_DESTINATION.with_borrow_mut(|path| *path = Some(output.clone()));
        view.click(&mut session, "Export .notatool…");
        assert_eq!(fs::read(&output).unwrap(), b"previous");
        view.click(&mut session, choice);
        assert_eq!(session.stamp(), stamp);
    }
    let exported = ImportedTool::open(&output).unwrap();
    assert_eq!(exported.source(), PROJECT);
    assert_eq!(exported.name(), "Synthetic");
    assert_eq!(exported.version(), 1);
    assert_eq!(exported.id(), entries(session.document())[0]["id"]);

    let mut recipient = ProjectSession::new(ndms_project::ProjectDocument::new());
    let destination = root.join("Receiver");
    let mut imported = View::new(&destination);
    imported
        .send(&mut recipient, Intent::Import(output))
        .unwrap();
    let mut reopened = View::new(&destination);
    let (entry, tool) = reopened.panel.library.find(exported.id()).unwrap().unwrap();
    assert_eq!(tool.source(), PROJECT);
    assert_eq!(tool.name(), exported.name());
    assert_eq!(tool.version(), exported.version());
    assert_eq!(tool.author(), exported.author());
    assert_eq!(tool.description(), exported.description());
    assert!(entries(recipient.document()).is_empty());
    assert!(reopened.panel.kept.is_empty());
    reopened
        .send(&mut recipient, Intent::ReviewLibrary(entry))
        .unwrap();
    assert_eq!(
        reopened.send(&mut recipient, Intent::Run).unwrap_err(),
        "Approve these bytes first."
    );
}

#[test]
fn f2402_library_row_exports_the_saved_tool_even_when_the_project_uses_its_id() {
    let (root, sidecar, mut session) = fixture(PROJECT.as_bytes());
    let root = root.path().canonicalize().unwrap();
    let id = entries(session.document())[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let dir = legacy(&root, &id, "script", SAVED);
    let source = dir.join(format!("{id}.js"));
    let output = root.join("Library.notatool");
    fs::write(&output, "old").unwrap();
    let mut view = View::new(&root);
    let stamp = session.stamp();
    view.click(&mut session, "Open script library");
    for (choice, change) in [
        ("Cancel export", false),
        ("Replace", true),
        ("Replace", false),
    ] {
        crate::files::TEST_DESTINATION.with_borrow_mut(|path| *path = Some(output.clone()));
        view.click(&mut session, "Export…");
        assert_eq!(fs::read(&output).unwrap(), b"old");
        if change {
            fs::write(&source, "// external edit").unwrap();
        }
        let result = view.try_click(&mut session, choice);
        if change {
            assert!(result.unwrap_err().contains("library copy changed"));
            assert_eq!(fs::read(&output).unwrap(), b"old");
            fs::write(&source, SAVED).unwrap();
            view.click(&mut session, "Refresh library");
        } else {
            result.unwrap();
        }
        assert_eq!(session.stamp(), stamp);
        assert!(view.panel.review.is_none() && view.panel.draft.is_none());
    }
    let tool = ImportedTool::open(&output).unwrap();
    assert_eq!(tool.id(), id);
    assert_eq!(tool.name(), "Library example");
    assert_eq!(tool.kind(), BundleScriptKind::JavaScript);
    assert_eq!(tool.author(), "Synthetic");
    assert_eq!(tool.description(), "Library draft");
    assert_eq!(tool.version(), 3);
    assert_eq!(tool.source(), SAVED);
    assert_eq!(fs::read_to_string(sidecar).unwrap(), PROJECT);
    assert_eq!(fs::read_to_string(source).unwrap(), SAVED);
}

#[test]
fn f2352_allow_all_lists_every_source_approves_valid_items_and_drops_on_content_change() {
    let (root, first, second, mut session) = project_review_fixture();
    let mut view = View::new(root.path());

    view.click(&mut session, "Review project scripts");
    let nodes = view.frame(&mut session, None);
    // Target list shows every pending project source on the same screen, and Allow all is enabled.
    assert!(nodes.iter().any(|(_, n)| {
        n.label()
            .is_some_and(|l| l.contains("Synthetic") && l.contains("Pending"))
    }));
    assert!(nodes.iter().any(|(_, n)| {
        n.label()
            .is_some_and(|l| l.contains("Second") && l.contains("Pending"))
    }));
    assert!(
        nodes
            .iter()
            .any(|(_, n)| n.label() == Some("Allow all") && !n.is_disabled()),
        "Allow all must be enabled when valid targets exist"
    );

    // Clicking an entry in the target list shows that source on the same screen.
    view.click(&mut session, "Second · Pending");
    let nodes = view.frame(&mut session, None);
    assert!(nodes.iter().any(|(_, n)| {
        n.label()
            .or(n.value())
            .is_some_and(|l| l.contains("2 of 2 · Second"))
    }));

    // Approve all valid sources in one confirmation (without marking each page).
    let first_host = ScriptHost::new(&first).unwrap();
    let second_host = ScriptHost::new(&second).unwrap();
    let hosts = vec![first_host.clone(), second_host.clone()];
    view.panel
        .begin_project_allow_all(&session, &view.ctx, move |count| {
            assert_eq!(count, 2);
            Ok(hosts)
        })
        .unwrap();
    finish_group_verification(&mut view, &mut session);
    assert!(view.panel.project_trust.approved(0));
    assert!(view.panel.project_trust.approved(1));

    // Changing a script's content immediately invalidates its approval on recheck
    // while leaving unmodified scripts approved.
    fs::write(&second, "// tampered after allow all\n").unwrap();
    view.panel.project_trust.recheck_all(&session);
    assert!(view.panel.project_trust.approved(0));
    assert!(!view.panel.project_trust.approved(1));
}
