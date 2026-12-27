// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{Action, Desktop, Modal, PendingProjectSave, SaveDestination, Transition};
use eframe::egui::{
    Event, FullOutput, RawInput, Rect,
    accesskit::{Action as AxAction, ActionRequest, Node, NodeId},
    pos2, vec2,
};
use ndms_session::Command;
use serde_json::json;
use std::time::UNIX_EPOCH;

fn bundle(root: &Path, name: &str, bpm: u64, modified: u64) -> PathBuf {
    let path = root.join(format!("{name}.nota"));
    fs::create_dir(&path).unwrap();
    let manifest = path.join("project.json");
    fs::write(
        &manifest,
        json!({
            "formatVersion": 39,
            "transport": {"bpm": bpm, "key": "Am"},
            "tracks": [
                {"type": 1, "midiClips": [{"startBeat": 16, "lengthBeats": 16, "notes": []}]},
                {"type": 2, "returnIndex": 0}
            ]
        })
        .to_string(),
    )
    .unwrap();
    File::open(manifest)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(modified))
        .unwrap();
    path
}

fn frame(app: &mut Desktop, ctx: &Context, click: Option<NodeId>) -> FullOutput {
    ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1440.0, 900.0))),
            events: click
                .into_iter()
                .map(|target| {
                    Event::AccessKitActionRequest(ActionRequest {
                        target,
                        action: AxAction::Click,
                        data: None,
                    })
                })
                .collect(),
            ..Default::default()
        },
        |ctx| {
            let mut actions = Vec::new();
            app.draw(ctx, &mut actions);
            for action in actions {
                app.dispatch(action, ctx);
            }
            app.poll_panels(ctx);
        },
    )
}

fn node<'a>(frame: &'a FullOutput, text: &str) -> Option<(NodeId, &'a Node)> {
    frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| node.label().or(node.value()).map(str::trim_end) == Some(text))
        .map(|(id, node)| (*id, node))
}

fn current_project<'a>(frame: &'a FullOutput, title: &str) -> &'a Node {
    frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .map(|(_, node)| node)
        .find(|node| {
            node.label() == Some(title)
                && node
                    .description()
                    .is_some_and(|d| d.starts_with("Current project · "))
        })
        .expect("current project button in the Projects tab")
}

fn click(app: &mut Desktop, ctx: &Context, output: &FullOutput, label: &str) -> FullOutput {
    frame(
        app,
        ctx,
        Some(
            node(output, label)
                .unwrap_or_else(|| panic!("Missing {label}"))
                .0,
        ),
    )
}

fn wait(app: &mut Desktop, ctx: &Context, label: &str) -> FullOutput {
    let limit = Instant::now() + Duration::from_secs(5);
    loop {
        let output = frame(app, ctx, None);
        if node(&output, label).is_some() {
            return output;
        }
        assert!(Instant::now() < limit, "Missing {label}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn top(output: &FullOutput, label: &str) -> f32 {
    fn find(shape: &egui::Shape, label: &str) -> Option<f32> {
        match shape {
            egui::Shape::Text(text) if !text.galley.elided && text.galley.text() == label => {
                let rect = text.visual_bounding_rect();
                (rect.left() < 210.0 && rect.top() > 90.0).then_some(rect.top())
            }
            egui::Shape::Vec(group) => group.iter().find_map(|shape| find(shape, label)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|shape| find(&shape.shape, label))
        .unwrap_or_else(|| panic!("Missing painted project {label}"))
}

fn desktop(ctx: &Context, state: &Path, current: &Path, recent: Vec<PathBuf>) -> Desktop {
    crate::theme::install_offscreen(ctx, false);
    ctx.enable_accesskit();
    let mut app = Desktop::empty(None, recent);
    app.browser.configure(Some(state.to_path_buf()));
    app.perform(Transition::Open(current.to_path_buf()), ctx);
    app.browser_visible = true;
    frame(&mut app, ctx, None);
    app
}

#[test]
fn project_tab_renders_and_remembers_sort_and_preserves_unsaved_switches() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let folder = root.join("Selected");
    fs::create_dir(&folder).unwrap();
    let state = root.join("Desktop state");
    let current = bundle(&root, "Alpha", 120, 1_000_000_000);
    let target = bundle(&folder, "Zulu", 128, 1_100_000_000);
    bundle(&root, "Unapproved sibling", 140, 1_100_000_001);
    let ctx = Context::default();
    let mut app = desktop(&ctx, &state, &current, vec![]);
    app.browser.set_projects_folder(&folder).unwrap();
    let files = frame(&mut app, &ctx, None);
    click(&mut app, &ctx, &files, "Projects");
    let date = wait(&mut app, &ctx, "Zulu");
    assert!(top(&date, "Zulu") < top(&date, "Alpha"));
    assert!(node(&date, "●").is_some());
    let alpha = current_project(&date, "Alpha").description().unwrap();
    assert!(
        alpha.starts_with("Current project") && alpha.ends_with("120 BPM · Am · 0:16 · 1 track")
    );
    assert!(node(&date, "Unapproved sibling").is_none());

    let name = click(&mut app, &ctx, &date, "Name");
    assert!(top(&name, "Alpha") < top(&name, "Zulu"));

    let reopened = Context::default();
    let mut app = desktop(&reopened, &state, &current, vec![]);
    let files = frame(&mut app, &reopened, None);
    click(&mut app, &reopened, &files, "Projects");
    let name = wait(&mut app, &reopened, "Zulu");
    assert!(top(&name, "Alpha") < top(&name, "Zulu"));

    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    app.dispatch(
        Action::Commands(vec![Command::SetVolume { track, value: 0.25 }]),
        &reopened,
    );
    assert!(app.dirty());
    click(&mut app, &reopened, &name, "Zulu");
    assert_eq!(app.path(), Some(current.as_path()));
    let modal = wait(&mut app, &reopened, "Cancel");
    assert!(matches!(
        app.modal,
        Some(Modal::Changes(Transition::BrowserOpen { .. }))
    ));

    let blocked = click(&mut app, &reopened, &modal, "Zulu");
    assert!(matches!(
        app.modal,
        Some(Modal::Changes(Transition::BrowserOpen { .. }))
    ));
    click(&mut app, &reopened, &blocked, "Cancel");
    assert!(app.dirty());
    assert_eq!(app.path(), Some(current.as_path()));
    assert!(app.modal.is_none());

    let copy = root.join("Saved copy.nota");
    app.pending_project_save = Some(PendingProjectSave {
        generation: app.workspace.as_ref().unwrap().session.stamp().generation,
        source: current.clone(),
        cancelled: false,
        destination: SaveDestination::Copy {
            path: copy.clone(),
            version: false,
        },
        transition: None,
    });
    let pending = frame(&mut app, &reopened, None);
    click(&mut app, &reopened, &pending, "Zulu");
    assert!(app.modal.is_none() && app.pending_project_save.is_some());
    assert_eq!(app.path(), Some(current.as_path()));

    app.pending_project_save = None;
    let name = frame(&mut app, &reopened, None);
    click(&mut app, &reopened, &name, "Zulu");
    let Some(Modal::Changes(transition)) = app.modal.take() else {
        panic!("project switch must wait for approval to save unsaved changes");
    };
    assert!(app.save_as_destination(&reopened, Some(copy.clone()), false, Some(transition)));
    assert_eq!(app.path(), Some(target.as_path()));
    assert_eq!(
        ProjectDocument::open(&copy).unwrap().manifest()["tracks"][0]["volume"],
        0.25
    );
    assert!(ProjectDocument::open(&current).unwrap().manifest()["tracks"][0]["volume"] != 0.25);
    let switched = wait(&mut app, &reopened, "Zulu");
    assert!(node(&switched, "●").is_some());
    assert!(current_project(&switched, "Zulu").is_disabled());
}

#[test]
fn summaries_survive_restart_and_invalidate_on_changed_or_invalid_manifests() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let path = bundle(&root, "Synthetic", 120, 1_000_000_000);
    let manifest = path.join("project.json");
    let sources = Sources {
        folder: Some(root.clone()),
        ..Default::default()
    };
    let first = read_projects(&sources, &Cache::new(), &AtomicBool::default());
    let detail = first[&path].detail();
    assert!(detail.contains("/2001"));
    assert!(detail.ends_with("120 BPM · Am · 0:16 · 1 track"));
    let cache = root.join("cache.json");
    save_cache(&cache, &first).unwrap();
    assert_eq!(load_cache(&cache).unwrap()[&path].detail(), detail);

    let edited = fs::read_to_string(&manifest).unwrap().replace("120", "160");
    fs::write(&manifest, edited).unwrap();
    let changed = read_projects(
        &sources,
        &load_cache(&cache).unwrap(),
        &AtomicBool::default(),
    );
    assert!(
        changed[&path]
            .detail()
            .ends_with("160 BPM · Am · 0:12 · 1 track")
    );

    fs::write(&manifest, b"{invalid").unwrap();
    let invalid = read_projects(&sources, &changed, &AtomicBool::default());
    assert!(
        invalid[&path]
            .detail()
            .ends_with("Project metadata unavailable")
    );
    assert!(invalid[&path].summary.is_none());
}

#[cfg(unix)]
#[test]
fn projects_discovery_ignores_symlinked_bundles_and_manifest_targets() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let folder = root.join("Approved");
    fs::create_dir(&folder).unwrap();
    let external = bundle(&root, "External", 140, 1_100_000_000);
    let present = bundle(&folder, "Present", 120, 1_000_000_000);
    let alias = folder.join("Bundle alias.nota");
    std::os::unix::fs::symlink(&external, &alias).unwrap();
    let linked_manifest = folder.join("Manifest alias.nota");
    fs::create_dir(&linked_manifest).unwrap();
    std::os::unix::fs::symlink(
        external.join("project.json"),
        linked_manifest.join("project.json"),
    )
    .unwrap();

    let sources = Sources {
        folder: Some(folder.clone()),
        ..Default::default()
    };
    let projects = read_projects(&sources, &Cache::new(), &AtomicBool::default());
    assert_eq!(projects.into_keys().collect::<Vec<_>>(), [present]);
    let mut browser = BrowserState::default();
    browser.set_projects_folder(&folder).unwrap();
    assert!(!browser.can_open_project(&alias, false));
    assert!(!browser.can_open_project(&linked_manifest, false));
    assert!(!browser.can_open_project(&external, false));
}

#[test]
fn audio_length_reloads_when_bundle_wav_changes_and_ignores_external_samples() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let path = bundle(&root, "Audio summary", 120, 1_000_000_000);
    fs::create_dir(path.join("samples")).unwrap();
    let waveform = |path: &Path, seconds: usize| {
        ndms_media::Audio {
            sample_rate: 8000,
            frames: vec![[0.0; 2]; 8000 * seconds],
        }
        .write_wav(path)
        .unwrap();
    };
    let sample = path.join("samples/take.wav");
    waveform(&sample, 2);
    waveform(&root.join("external.wav"), 10);
    fs::write(
        path.join("project.json"),
        json!({
            "formatVersion": 39,
            "transport": {"bpm": 120},
            "tracks": [{
                "type": 0,
                "audioClips": [
                    {"startBeat": 0, "sample": "samples/take.wav"},
                    {"startBeat": 20, "sample": "../external.wav"}
                ]
            }]
        })
        .to_string(),
    )
    .unwrap();

    let sources = Sources {
        folder: Some(root),
        ..Default::default()
    };
    let cancel = AtomicBool::default();
    let first = read_projects(&sources, &Cache::new(), &cancel);
    assert!(first[&path].detail().ends_with("0:02 · 1 track"));
    let replacement = path.join("samples/replacement.wav");
    waveform(&replacement, 3);
    fs::rename(replacement, sample).unwrap();
    let edited = read_projects(&sources, &first, &cancel);
    assert!(edited[&path].detail().ends_with("0:03 · 1 track"));
}
