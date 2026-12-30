// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{Action, Desktop, Modal, PendingProjectSave, SaveDestination, Transition};
use eframe::egui::{
    Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, Rect,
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
    run_frame(
        app,
        ctx,
        click.into_iter().map(click_event).collect(),
        |app, action, ctx| {
            app.dispatch(action, ctx);
        },
    )
}

fn click_event(target: NodeId) -> Event {
    Event::AccessKitActionRequest(ActionRequest {
        target,
        action: AxAction::Click,
        data: None,
    })
}

fn run_frame(
    app: &mut Desktop,
    ctx: &Context,
    events: Vec<Event>,
    mut dispatch: impl FnMut(&mut Desktop, Action, &Context),
) -> FullOutput {
    ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1440.0, 900.0))),
            events,
            ..Default::default()
        },
        |ctx| {
            let mut actions = Vec::new();
            app.draw(ctx, &mut actions);
            for action in actions {
                dispatch(app, action, ctx);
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
    row_rect(output, label).top()
}

fn row_rect(output: &FullOutput, label: &str) -> Rect {
    fn find(shape: &egui::Shape, label: &str) -> Option<Rect> {
        match shape {
            egui::Shape::Text(text) if !text.galley.elided && text.galley.text() == label => {
                let rect = text.visual_bounding_rect();
                (rect.left() < 210.0 && rect.top() > 90.0).then_some(rect)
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
        capturing: false,
        cancelled: false,
        note: None,
        destination: SaveDestination::Copy {
            path: copy.clone(),
            version: false,
        },
        transition: None,
    });
    assert!(!app.can_open_updates());
    let pending = frame(&mut app, &reopened, None);
    click(&mut app, &reopened, &pending, "Zulu");
    assert!(app.modal.is_none() && app.pending_project_save.is_some());
    assert_eq!(app.path(), Some(current.as_path()));

    app.pending_project_save = None;
    assert!(app.can_open_updates());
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
    let detail = first[&path].detail(&Translation::default());
    assert!(detail.contains("/2001"));
    assert!(detail.ends_with("120 BPM · Am · 0:16 · 1 track"));
    let cache = root.join("cache.json");
    save_cache(&cache, &first).unwrap();
    assert_eq!(
        load_cache(&cache).unwrap()[&path].detail(&Translation::default()),
        detail
    );

    let edited = fs::read_to_string(&manifest).unwrap().replace("120", "160");
    fs::write(&manifest, edited).unwrap();
    let changed = read_projects(
        &sources,
        &load_cache(&cache).unwrap(),
        &AtomicBool::default(),
    );
    assert!(
        changed[&path]
            .detail(&Translation::default())
            .ends_with("160 BPM · Am · 0:12 · 1 track")
    );

    fs::write(&manifest, b"{invalid").unwrap();
    let invalid = read_projects(&sources, &changed, &AtomicBool::default());
    assert!(
        invalid[&path]
            .detail(&Translation::default())
            .ends_with("Project metadata unavailable")
    );
    assert!(invalid[&path].summary.is_none());
}

#[test]
fn f1788_lengths_use_the_project_tempo_and_empty_projects_show_none() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let write = |name: &str, manifest: serde_json::Value| {
        let path = bundle(&root, name, 120, 1_000_000_000);
        fs::write(path.join("project.json"), manifest.to_string()).unwrap();
        path
    };
    // The lane halves the tempo from beat 8; Nota still counts 32 beats at the project's 120 BPM.
    let lane = json!({"automation": [{"target": 6, "points": [
        {"beat": 0, "value": 120}, {"beat": 8, "value": 120}, {"beat": 8, "value": 60}
    ]}]});
    let midi = |length: f64| json!({"startBeat": 0, "lengthBeats": length, "notes": []});
    let varied = write(
        "Varied tempo",
        json!({"formatVersion": 39, "transport": {"bpm": 120}, "master": lane,
            "tracks": [{"type": 1, "midiClips": [midi(32.)]}]}),
    );
    let audio = write(
        "Audio after the tempo change",
        json!({"formatVersion": 39, "transport": {"bpm": 120}, "master": lane,
            "tracks": [{"type": 0, "audioClips": [{"startBeat": 16, "sample": "samples/take.wav"}]}]}),
    );
    fs::create_dir(audio.join("samples")).unwrap();
    ndms_media::Audio {
        sample_rate: 8000,
        frames: vec![[0.0; 2]; 8000 * 4],
    }
    .write_wav(&audio.join("samples/take.wav"))
    .unwrap();
    let half = write(
        "Half second",
        json!({"formatVersion": 39, "transport": {"bpm": 120},
            "tracks": [{"type": 1, "midiClips": [midi(5.)]}]}),
    );
    let empty = write(
        "Empty",
        json!({"formatVersion": 39, "transport": {"bpm": 120}, "tracks": [{"type": 1}]}),
    );

    let sources = Sources {
        folder: Some(root.clone()),
        ..Default::default()
    };
    let projects = read_projects(&sources, &Cache::new(), &AtomicBool::default());
    let shown = |path: &Path| {
        let detail = projects[path].detail(&Translation::default());
        detail.split_once("120 BPM").unwrap().1.to_owned()
    };
    assert_eq!(shown(&varied), " · 0:16 · 1 track");
    assert_eq!(shown(&audio), " · 0:12 · 1 track");
    assert_eq!(shown(&half), " · 0:02 · 1 track");
    assert_eq!(shown(&empty), " · 1 track");

    // Summaries written before this rule held seconds along the tempo lane.
    let cache = root.join("cache.json");
    save_cache(&cache, &projects).unwrap();
    let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&cache).unwrap()).unwrap();
    let summary = &mut old[varied.to_str().unwrap()]["summary"];
    summary.as_object_mut().unwrap().remove("length_beats");
    summary["seconds"] = json!(28.);
    fs::write(&cache, old.to_string()).unwrap();
    let reread = read_projects(
        &sources,
        &load_cache(&cache).unwrap_or_default(),
        &AtomicBool::default(),
    );
    assert!(
        reread[&varied]
            .detail(&Translation::default())
            .ends_with(" · 0:16 · 1 track")
    );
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
    assert!(
        first[&path]
            .detail(&Translation::default())
            .ends_with("0:02 · 1 track")
    );
    let replacement = path.join("samples/replacement.wav");
    waveform(&replacement, 3);
    fs::rename(replacement, sample).unwrap();
    let edited = read_projects(&sources, &first, &cancel);
    assert!(
        edited[&path]
            .detail(&Translation::default())
            .ends_with("0:03 · 1 track")
    );
}

fn right_click(app: &mut Desktop, ctx: &Context, pos: Pos2) -> FullOutput {
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let mut run = |events| {
        run_frame(app, ctx, events, |app, action, ctx| {
            app.dispatch(action, ctx);
        })
    };
    run(vec![Event::PointerMoved(pos), button(true)]);
    run(vec![button(false)]);
    run(vec![])
}

#[test]
fn f1839_project_menu_routes_open_reveal_and_confirmed_recoverable_trash() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let folder = root.join("Selected");
    fs::create_dir(&folder).unwrap();
    let current = bundle(&root, "Active", 120, 1_000_000_000);
    let target = bundle(&folder, "Proof ' $(literal)", 128, 1_100_000_000);
    let open = bundle(&folder, "Open fixture", 96, 1_110_000_000);
    let saved_version = target.join(".history/version-fixture");
    fs::create_dir_all(saved_version.parent().unwrap()).unwrap();
    fs::write(&saved_version, b"recoverable synthetic version").unwrap();

    let ctx = Context::default();
    let mut app = desktop(&ctx, &root.join("State"), &current, vec![target.clone()]);
    app.browser.set_projects_folder(&folder).unwrap();
    let files = frame(&mut app, &ctx, None);
    click(&mut app, &ctx, &files, "Projects");

    let rows = wait(&mut app, &ctx, "Open fixture");
    let menu = right_click(&mut app, &ctx, row_rect(&rows, "Active").center());
    let tree = menu.platform_output.accesskit_update.as_ref().unwrap();
    // The kind stands apart at the right edge (BrowserView.cs 1677, 1689).
    let header = Some("Active · Project");
    assert!(tree.nodes.iter().any(|(_, node)| node.value() == header));
    assert!(node(&menu, "Open").unwrap().1.is_disabled());
    assert!(
        node(&menu, "Move to Project Trash…")
            .unwrap()
            .1
            .is_disabled()
    );
    let reveal = format!("Show in {}", crate::file_reveal::manager_name());
    let reveal_id = node(&menu, &reveal).unwrap().0;
    let mut revealed = None;
    run_frame(
        &mut app,
        &ctx,
        vec![click_event(reveal_id)],
        |app, action, ctx| match action {
            Action::BrowserProject(ProjectAction::Reveal(target)) => {
                assert!(app.browser_project_target(&target).is_ok());
                revealed = Some(target.path);
            }
            other => app.dispatch(other, ctx),
        },
    );
    assert_eq!(revealed.as_deref(), Some(current.as_path()));

    let rows = wait(&mut app, &ctx, "Open fixture");
    let menu = right_click(&mut app, &ctx, row_rect(&rows, "Open fixture").center());
    click(&mut app, &ctx, &menu, "Open");
    assert_eq!(app.path(), Some(open.as_path()));

    let title = files::title(&target);
    let rows = wait(&mut app, &ctx, &title);
    let menu = right_click(&mut app, &ctx, row_rect(&rows, &title).center());
    click(&mut app, &ctx, &menu, "Move to Project Trash…");
    let modal = wait(&mut app, &ctx, "Move project to Trash?");
    assert!(node(&modal, &target.display().to_string()).is_some());
    click(&mut app, &ctx, &modal, "Cancel");
    assert!(app.modal.is_none());
    assert!(target.exists());

    let rows = wait(&mut app, &ctx, &title);
    let menu = right_click(&mut app, &ctx, row_rect(&rows, &title).center());
    click(&mut app, &ctx, &menu, "Move to Project Trash…");
    let modal = wait(&mut app, &ctx, "Move project to Trash?");
    let trashed = trash::stored_path(&target).unwrap();
    click(&mut app, &ctx, &modal, "Move to Trash");
    assert!(!app.recent.contains(&target));
    let after = frame(&mut app, &ctx, None);
    assert!(node(&after, &title).is_none());
    assert!(current.exists() && open.exists() && !target.exists());
    assert_eq!(
        fs::read(trashed.join(".history/version-fixture")).unwrap(),
        b"recoverable synthetic version"
    );
    click(&mut app, &ctx, &after, "Project Trash");
    let rows = wait(&mut app, &ctx, &title);
    let menu = right_click(&mut app, &ctx, row_rect(&rows, &title).center());
    click(&mut app, &ctx, &menu, "Restore to original location");
    assert!(!trashed.exists());
    assert!(ProjectDocument::open(&target).is_ok());
}

#[test]
fn f1839_project_trash_refuses_changed_active_and_unowned_targets() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let folder = root.join("Selected");
    fs::create_dir(&folder).unwrap();
    let current = bundle(&root, "Active", 120, 1_000_000_000);
    let target = bundle(&folder, "Reviewed", 128, 1_100_000_000);
    let ctx = Context::default();
    let mut app = desktop(&ctx, &root.join("State"), &current, vec![]);
    app.browser.set_projects_folder(&folder).unwrap();
    app.trash_browser_project(snapshot(&current));
    assert!(current.exists());

    let outside = bundle(&root, "Outside", 119, 1_100_000_001);
    app.trash_browser_project(snapshot(&outside));
    assert!(outside.exists());

    let prior = snapshot(&target);
    fs::write(target.join("project.json"), b"changed while confirming").unwrap();
    app.trash_browser_project(prior);
    assert!(target.exists());

    let prior = snapshot(&target);
    let saved = root.join("Retained.nota");
    fs::rename(&target, &saved).unwrap();
    app.trash_browser_project(prior);
    assert!(saved.exists());

    #[cfg(unix)]
    {
        let prior = snapshot(&saved);
        std::os::unix::fs::symlink(&saved, &target).unwrap();
        app.trash_browser_project(ProjectTarget {
            path: target.clone(),
            ..prior
        });
        assert!(target.is_symlink() && saved.exists());
    }
}

fn snapshot(path: &Path) -> ProjectTarget {
    let (manifest, bundle) = manifest_file(path).unwrap();
    let revision = ProjectRevision::read(&bundle, &manifest).unwrap();
    ProjectTarget {
        path: path.to_owned(),
        revision,
        trashed: trash::original_path(path).is_some()
            && trash::recovery(path, &bundle, Some(revision)).is_some(),
    }
}

#[test]
fn f1839_system_trash_requires_an_unchanged_project_and_recovery_receipt() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let original = bundle(&root, "Saved", 100, 1_100_000_000);
    assert!(snapshot(&original).lock_for_system_trash().is_err());
    trash::store(&snapshot(&original)).unwrap();
    let local = trash::stored_path(&original).unwrap();
    let target = snapshot(&local);
    let lock = target.lock_for_system_trash().unwrap();
    assert!(target.lock_for_system_trash().is_err());
    let receipt = trash::folder(&root).join(ProjectRevision::receipt_name(&lock).unwrap());
    drop(lock);
    fs::write(receipt, b"Wrong.nota").unwrap();
    assert!(target.lock_for_system_trash().is_err());
    assert!(local.join("project.json").is_file());
    assert!(!original.exists());
}

#[cfg(target_os = "linux")]
#[test]
fn f1839_a_finished_move_releases_the_project_while_another_process_inherits_it() {
    use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let target = bundle(&root, "Inherited", 100, 1_100_000_000);
    let stored = trash::stored_path(&target).unwrap();
    // A process launched during the move shares every open file until exec.
    let inherit = |path: &Path| -> Vec<OwnedFd> {
        fs::read_dir("/proc/self/fd")
            .unwrap()
            .flatten()
            .filter(|entry| fs::read_link(entry.path()).is_ok_and(|open| open == path))
            .map(|entry| {
                let fd = entry.file_name().to_str().unwrap().parse().unwrap();
                // SAFETY: Only this test opens the bundle, and it stays open during the call.
                let open = unsafe { BorrowedFd::borrow_raw(fd) };
                open.as_fd().try_clone_to_owned().unwrap()
            })
            .collect()
    };
    let mut inherited = Vec::new();
    let refused = trash::relocate_unix(&snapshot(&target), &stored, true, |_, _, _| {
        inherited = inherit(&target);
        Err(io::ErrorKind::PermissionDenied.into())
    });
    assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    assert!(!inherited.is_empty());
    trash::store(&snapshot(&target)).unwrap();

    let trashed = snapshot(&stored);
    let lock = trashed.lock_for_system_trash().unwrap();
    inherited.push(lock.try_clone().unwrap().into());
    assert!(trashed.lock_for_system_trash().is_err());
    drop(lock);
    trashed.lock_for_system_trash().unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn f1839_system_trash_is_opt_in_and_restores_via_project_trash() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let folder = root.join("Selected");
    let system = root.join("Mock Trash");
    fs::create_dir(&folder).unwrap();
    fs::create_dir(&system).unwrap();
    let current = bundle(&root, "Active", 120, 1_000_000_000);
    let original = bundle(&folder, "Proof ' $(literal)", 100, 1_100_000_000);
    let retained = b"synthetic recovery data";
    fs::create_dir(original.join(".history")).unwrap();
    fs::write(original.join(".history/retained.dat"), retained).unwrap();
    let local = trash::stored_path(&original).unwrap();
    let os = system.join(original.file_name().unwrap());
    trash::store(&snapshot(&original)).unwrap();

    let ctx = Context::default();
    let mut app = desktop(&ctx, &root.join("State"), &current, vec![]);
    app.browser.set_projects_folder(&folder).unwrap();
    let files = frame(&mut app, &ctx, None);
    click(&mut app, &ctx, &files, "Projects");
    let rows = wait(&mut app, &ctx, "Project Trash");
    click(&mut app, &ctx, &rows, "Project Trash");
    let title = files::title(&original);
    let review = |app: &mut Desktop| {
        let rows = wait(app, &ctx, &title);
        let menu = right_click(app, &ctx, row_rect(&rows, &title).center());
        click(app, &ctx, &menu, "Move to System Trash…");
        wait(app, &ctx, "Move project to System Trash?")
    };
    let modal = review(&mut app);
    click(&mut app, &ctx, &modal, "Cancel");
    assert!(local.is_dir() && !os.exists());
    let modal = review(&mut app);
    click(&mut app, &ctx, &modal, "Move to System Trash");
    wait(
        &mut app,
        &ctx,
        "System Trash unavailable. The project is still in Project Trash.",
    );
    assert!(local.is_dir() && !os.exists());
    app.browser.system_trash.mock = Some(system);
    let modal = review(&mut app);
    click(&mut app, &ctx, &modal, "Move to System Trash");
    wait(&mut app, &ctx, "Project Trash is empty");
    assert!(os.is_dir() && !local.exists() && !original.exists());
    assert_eq!(
        fs::read(os.join(".history/retained.dat")).unwrap(),
        retained
    );
    fs::rename(&os, &local).unwrap();
    app.browser.refresh_projects();
    let rows = wait(&mut app, &ctx, &title);
    let menu = right_click(&mut app, &ctx, row_rect(&rows, &title).center());
    click(&mut app, &ctx, &menu, "Restore to original location");
    assert!(ProjectDocument::open(&original).is_ok());
    assert_eq!(
        fs::read(original.join(".history/retained.dat")).unwrap(),
        retained
    );
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f1839_local_project_trash_restores_the_original_path_without_overwriting() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let folder = root.join("Selected");
    fs::create_dir(&folder).unwrap();
    let current = bundle(&root, "Active", 120, 1_000_000_000);
    let original = bundle(&folder, "Keep all", 100, 1_100_000_000);
    let retained = b"synthetic recovery data";
    fs::create_dir(original.join(".history")).unwrap();
    fs::write(original.join(".history/retained.dat"), retained).unwrap();
    let trashed = trash::stored_path(&original).unwrap();

    trash::store(&snapshot(&original)).unwrap();
    assert!(!original.exists());
    assert_eq!(
        fs::read(trashed.join(".history/retained.dat")).unwrap(),
        retained
    );

    bundle(&folder, "Keep all", 160, 1_200_000_000);
    let replacement = fs::read(original.join("project.json")).unwrap();
    assert!(trash::store(&snapshot(&original)).is_err());
    assert!(snapshot(&trashed).restore().is_err());
    assert_eq!(
        fs::read(original.join("project.json")).unwrap(),
        replacement
    );
    assert_eq!(
        fs::read(trashed.join(".history/retained.dat")).unwrap(),
        retained
    );

    let stale = snapshot(&trashed);
    fs::write(trashed.join("project.json"), &replacement).unwrap();
    assert!(stale.restore().is_err());
    let reviewed = snapshot(&trashed);
    let aside = root.join("Replacement.nota");
    fs::rename(&original, &aside).unwrap();
    assert_eq!(fs::read(aside.join("project.json")).unwrap(), replacement);

    let ctx = Context::default();
    let mut app = desktop(&ctx, &root.join("State"), &current, vec![]);
    app.browser.set_projects_folder(&folder).unwrap();
    let initial = frame(&mut app, &ctx, None);
    click(&mut app, &ctx, &initial, "Projects");
    let rows = wait(&mut app, &ctx, "Project Trash");
    click(&mut app, &ctx, &rows, "Project Trash");
    let rows = wait(&mut app, &ctx, "Keep all");
    let menu = right_click(&mut app, &ctx, row_rect(&rows, "Keep all").center());
    assert!(node(&menu, "Move to Project Trash…").is_none());
    click(&mut app, &ctx, &menu, "Restore to original location");
    assert!(!trashed.exists());
    assert_eq!(
        fs::read(original.join(".history/retained.dat")).unwrap(),
        retained
    );
    assert_eq!(fs::read(aside.join("project.json")).unwrap(), replacement);
    assert!(app.browser_project_target(&reviewed).is_err());
}

#[cfg(unix)]
#[test]
fn f1839_project_trash_handoff_rolls_back_leaf_and_parent_replacements() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let folder = root.join("Projects");
    fs::create_dir(&folder).unwrap();
    let target = bundle(&folder, "Retry", 128, 1_100_000_000);
    let replacement = bundle(&root, "Replacement", 76, 1_100_000_001);
    let replacement_bytes = fs::read(replacement.join("project.json")).unwrap();
    let original_bytes = fs::read(target.join("project.json")).unwrap();
    let saved = root.join("Saved.nota");
    let stored = trash::stored_path(&target).unwrap();

    let result = trash::relocate_unix(&snapshot(&target), &stored, true, |from, name, to| {
        fs::rename(&target, &saved)?;
        fs::rename(&replacement, &target)?;
        trash::rename_bundle(from, name, to)
    });
    assert!(result.is_err());
    assert!(!stored.exists());
    assert_eq!(
        fs::read(saved.join("project.json")).unwrap(),
        original_bytes
    );
    assert_eq!(
        fs::read(target.join("project.json")).unwrap(),
        replacement_bytes
    );

    let aside = root.join("Detached Projects");
    let result = trash::relocate_unix(&snapshot(&target), &stored, true, |from, name, to| {
        fs::rename(&folder, &aside)?;
        fs::create_dir(&folder)?;
        bundle(&folder, "Retry", 91, 1_100_000_002);
        trash::rename_bundle(from, name, to)
    });
    assert!(result.is_err());
    assert!(!stored.exists());
    assert_eq!(
        fs::read(aside.join("Retry.nota/project.json")).unwrap(),
        replacement_bytes
    );
    assert!(target.exists());
}

#[cfg(unix)]
#[test]
fn f1839_project_trash_handoff_retains_a_late_destination_and_a_blocked_rollback() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let target = bundle(&root, "Collision", 95, 1_100_000_000);
    let stored = trash::stored_path(&target).unwrap();
    let result = trash::relocate_unix(&snapshot(&target), &stored, true, |from, name, to| {
        bundle(stored.parent().unwrap(), "Collision", 137, 1_100_000_001);
        trash::rename_bundle(from, name, to)
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    assert!(target.exists() && stored.exists());

    let target = bundle(&root, "Rollback", 95, 1_100_000_000);
    let retained = root.join("Retained.nota");
    let stored = trash::stored_path(&target).unwrap();
    let result = trash::relocate_unix(&snapshot(&target), &stored, true, |from, name, to| {
        fs::rename(&target, &retained)?;
        bundle(&root, "Rollback", 78, 1_100_000_001);
        trash::rename_bundle(from, name, to)?;
        bundle(&root, "Rollback", 137, 1_100_000_002);
        Ok(())
    });
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("Could not put the moved data back")
    );
    let bpm = |path: &Path| {
        ProjectDocument::open(path).unwrap().manifest()["transport"]["bpm"]
            .as_u64()
            .unwrap()
    };
    assert_eq!((bpm(&target), bpm(&stored), bpm(&retained)), (137, 78, 95));
    assert!(!snapshot(&stored).trashed);
}

#[test]
fn f1839_unrecorded_bundle_inside_trash_named_folder_remains_an_ordinary_project() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let folder = trash::folder(&root);
    fs::create_dir(&folder).unwrap();
    let original = bundle(&folder, "Opened normally", 128, 1_100_000_000);
    let sources = Sources {
        known: vec![original.clone()],
        folder: Some(root),
    };
    let rows = read_projects(&sources, &Cache::new(), &AtomicBool::default());
    assert!(!rows[&original].trashed);
    assert!(snapshot(&original).original_path().is_none());
    assert!(snapshot(&original).restore().is_err());
    assert!(original.exists());
}

#[test]
fn f1839_project_menu_dismisses_when_the_reviewed_revision_changes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let folder = root.join("Selected");
    fs::create_dir(&folder).unwrap();
    let current = bundle(&root, "Active", 120, 1_000_000_000);
    let target = bundle(&folder, "Reviewed", 128, 1_100_000_000);
    let ctx = Context::default();
    let mut app = desktop(&ctx, &root.join("State"), &current, vec![]);
    app.browser.set_projects_folder(&folder).unwrap();
    let files = frame(&mut app, &ctx, None);
    click(&mut app, &ctx, &files, "Projects");
    let rows = wait(&mut app, &ctx, "Reviewed");
    let menu = right_click(&mut app, &ctx, row_rect(&rows, "Reviewed").center());
    let old_action = node(&menu, "Move to Project Trash…").unwrap().0;
    let retained = root.join("Retained.nota");
    fs::rename(&target, &retained).unwrap();
    bundle(&folder, "Reviewed", 171, 1_200_000_000);
    app.browser.refresh_projects();
    let revision = snapshot(&target).revision;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let frame = frame(&mut app, &ctx, None);
        if app
            .browser
            .projects
            .rows
            .get(&target)
            .and_then(|row| row.revision)
            == Some(revision)
        {
            assert!(node(&frame, "Move to Project Trash…").is_none());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "replacement revision was not refreshed"
        );
    }
    frame(&mut app, &ctx, Some(old_action));
    assert!(app.modal.is_none());
    assert!(target.exists() && retained.exists());
}

#[test]
fn f1839_project_trash_ignores_incomplete_staging_and_publishes_only_the_basename() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let project = bundle(&root, "Recover me", 95, 1_100_000_000);
    let trash_dir = trash::folder(&root);
    ndms_storage::private::create_dir(&trash_dir).unwrap();
    let mut partial =
        ndms_storage::private::create_file(&trash_dir.join(".ndms-stage-interrupted")).unwrap();
    std::io::Write::write_all(&mut partial, b"Recover").unwrap();
    drop(partial);

    let (_manifest, handle) = manifest_file(&project).unwrap();
    let receipt = trash_dir.join(ProjectRevision::receipt_name(&handle).unwrap());
    drop(handle);
    assert!(!receipt.exists());
    trash::store(&snapshot(&project)).unwrap();
    let stored = trash::stored_path(&project).unwrap();
    assert_eq!(fs::read(receipt).unwrap(), b"Recover me.nota");
    assert_eq!(
        fs::read(trash_dir.join(".ndms-stage-interrupted")).unwrap(),
        b"Recover"
    );
    snapshot(&stored).restore().unwrap();
    assert!(project.exists() && !stored.exists());
}

#[test]
fn f1839_project_trash_survives_parent_rename_and_manifest_replacement() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let folder = root.join("Projects");
    fs::create_dir(&folder).unwrap();
    let target = bundle(&folder, "Keep all", 100, 1_100_000_000);
    trash::store(&snapshot(&target)).unwrap();

    let renamed = root.join("Renamed projects");
    fs::rename(&folder, &renamed).unwrap();
    let target = renamed.join("Keep all.nota");
    let stored = trash::stored_path(&target).unwrap();
    let manifest = stored.join("project.json");
    let old_manifest = stored.join("retained.json");
    fs::rename(&manifest, &old_manifest).unwrap();
    let sources = Sources {
        folder: Some(renamed),
        ..Default::default()
    };
    let rows = read_projects(&sources, &Cache::new(), &AtomicBool::default());
    assert!(rows[&stored].trashed && rows[&stored].recovery_issue);
    assert!(
        rows[&stored]
            .detail(&Translation::default())
            .contains("Recover the bundle manually")
    );

    fs::write(&manifest, b"invalid manifest").unwrap();
    let rows = read_projects(&sources, &rows, &AtomicBool::default());
    assert!(rows[&stored].trashed && rows[&stored].recovery_issue);
    assert!(snapshot(&stored).restore().is_err());
    assert!(stored.exists() && !target.exists());

    fs::write(&manifest, fs::read(old_manifest).unwrap()).unwrap();
    let rows = read_projects(&sources, &rows, &AtomicBool::default());
    assert!(rows[&stored].trashed && !rows[&stored].recovery_issue);
    snapshot(&stored).restore().unwrap();
    assert!(target.exists() && !stored.exists());
}

#[cfg(unix)]
#[test]
fn f1839_project_trash_rejects_existing_shared_directory() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let target = bundle(&root, "Private fixture", 100, 1_100_000_000);
    let trash_dir = trash::folder(&root);
    fs::create_dir(&trash_dir).unwrap();
    fs::set_permissions(&trash_dir, fs::Permissions::from_mode(0o777)).unwrap();
    let result = trash::store(&snapshot(&target));
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    assert!(target.exists());
    assert!(fs::read_dir(trash_dir).unwrap().next().is_none());
}
