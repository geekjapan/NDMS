// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use std::fs;
use std::io::Read;
use std::process::Stdio;

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn save_updates_only_the_chosen_copy_and_refuses_an_external_edit()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], Some(source.clone()), None, Default::default());
    assert!(app.workspace.as_ref().unwrap().working_copy.is_none());
    let copy = root.path().join("My copy.nota");
    assert!(app.save_to(&ctx, &copy, true));
    assert!(app.workspace.as_ref().unwrap().working_copy.is_some());
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    app.dispatch(
        Action::Commands(vec![Command::SetVolume { track, value: 0.25 }]),
        &ctx,
    );
    app.dispatch(Action::Save, &ctx);
    assert!(!app.dirty());
    assert_eq!(
        ProjectDocument::open(&copy)?.manifest()["tracks"][0]["volume"],
        0.25
    );
    assert_eq!(
        ProjectDocument::open(&source)?.manifest()["tracks"][0]["volume"],
        0.5
    );
    assert_eq!(ndms_history::read_history(&copy)?.versions.len(), 2);
    app.dispatch(Action::Undo, &ctx);
    assert!(app.dirty());
    fs::write(copy.join("other.json"), b"{}")?;
    assert!(!app.save_current(&ctx));
    assert!(app.dirty() && app.notice.as_ref().unwrap().error);
    assert_eq!(
        ProjectDocument::open(&copy)?.manifest()["tracks"][0]["volume"],
        0.25
    );
    assert_eq!(fs::read(copy.join("other.json"))?, b"{}");
    app.perform(Transition::Open(source), &ctx);
    assert!(app.workspace.as_ref().unwrap().working_copy.is_none());
    Ok(())
}

const TOOL_ID: &str = "0d683091-381c-444d-8f0c-b08a90bacf3a";

fn put_tool(source: &str) -> Action {
    use ndms_session::{ScriptAsset, ScriptAssetKind};
    Action::Commands(vec![Command::PutScript {
        asset: ScriptAsset {
            id: TOOL_ID.into(),
            kind: ScriptAssetKind::Tool,
            name: "Saved".into(),
            source: source.into(),
            version: 1,
            enabled: true,
            author: None,
            description: None,
        },
    }])
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn saving_again_after_undo_restores_the_prior_script_bytes() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("Tools.nota");
    let file = target.join(format!("scripting/{TOOL_ID}.js"));
    let ctx = Context::default();
    let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
    app.perform(Transition::New, &ctx);
    app.dispatch(put_tool("// original\r\n"), &ctx);
    assert!(app.save_to(&ctx, &target, false));
    app.dispatch(put_tool("// revised\n"), &ctx);
    assert!(app.save_current(&ctx));
    assert_eq!(fs::read(&file).unwrap(), b"// revised\n");
    app.dispatch(
        Action::Commands(vec![Command::RemoveScript { id: TOOL_ID.into() }]),
        &ctx,
    );
    assert!(app.save_current(&ctx));
    assert!(!file.exists());
    app.dispatch(Action::Undo, &ctx);
    app.dispatch(Action::Undo, &ctx);
    assert!(app.save_current(&ctx));
    assert_eq!(fs::read(&file).unwrap(), b"// original\r\n");
    app.dispatch(Action::Redo, &ctx);
    assert!(app.save_current(&ctx));
    assert_eq!(fs::read(&file).unwrap(), b"// revised\n");
    app.dispatch(Action::Redo, &ctx);
    assert!(app.save_current(&ctx));
    assert!(!file.exists());
}

#[test]
fn opening_a_corrupt_index_warns_without_touching_the_song() -> std::io::Result<()> {
    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let original = fs::read(source.join("project.json"))?;
    let index = source.join(".history/versions.json");
    fs::create_dir(index.parent().unwrap())?;
    fs::write(&index, b"{")?;
    fs::write(source.join("keep.wav"), b"unchanged")?;
    let ctx = Context::default();
    let app = Desktop::initialize(&ctx, vec![], Some(source.clone()), None, Default::default());
    assert_eq!(app.path(), Some(source.canonicalize()?.as_path()));
    let notice = app.notice.unwrap();
    assert!(
        notice.error && notice.message.contains("history"),
        "{}",
        notice.message
    );
    assert_eq!(fs::read(index)?, b"{");
    assert_eq!(fs::read(source.join("project.json"))?, original);
    assert_eq!(fs::read(source.join("keep.wav"))?, b"unchanged");
    Ok(())
}

#[test]
fn unchanged_save_as_moves_the_offer_and_clean_quit_retires_it()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let ctx = Context::default();
    let state = root.path().join("state");
    let restart =
        || Desktop::initialize(&ctx, vec![], None, Some(state.clone()), Default::default());
    let mut app = restart();
    app.perform(Transition::Open(source.clone()), &ctx);
    let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
    app.dispatch(
        Action::Commands(vec![Command::SetVolume { track, value: 0.25 }]),
        &ctx,
    );
    app.autosave_at = Some(Instant::now());
    app.tick(&ctx);
    let copy = root.path().join("New location.nota");
    assert!(app.save_to(&ctx, &copy, false));
    assert!(!app.dirty());
    drop(app);
    let mut reopened = restart();
    let offer = reopened
        .recovery_offer
        .as_ref()
        .expect("crash candidate for the copy");
    assert_eq!(
        offer.original_path.as_deref(),
        Some(copy.canonicalize()?.as_path())
    );
    assert_eq!(
        ProjectDocument::open(offer.bundle_path())?.manifest()["tracks"][0]["volume"],
        0.25
    );
    assert_eq!(
        ProjectDocument::open(&source)?.manifest()["tracks"][0]["volume"],
        0.5
    );
    assert!(reopened.dismiss_offer());
    reopened.perform(Transition::Quit, &ctx);
    eframe::App::on_exit(&mut reopened, None);
    drop(reopened);
    assert!(restart().recovery_offer.is_none());
    Ok(())
}

#[test]
#[ignore = "waits for the real 30-second autosave and terminates its own test child"]
fn periodic_autosave_survives_process_termination() -> Result<(), Box<dyn std::error::Error>> {
    const DIR: &str = "NDMS_TEST_PERIODIC_RECOVERY_CHILD";
    const SOURCE: &str = "throw new Error('not approved');\r\n";
    let ctx = Context::default();
    if let Some(path) = std::env::var_os(DIR) {
        let path = PathBuf::from(path);
        let mut app = Desktop::initialize(
            &ctx,
            vec![],
            Some(path.join("Current.nota")),
            Some(path.join("state")),
            Default::default(),
        );
        let track = app.workspace.as_ref().unwrap().session.track_id(0).unwrap();
        let start = Instant::now();
        app.dispatch(
            Action::Commands(vec![Command::SetVolume { track, value: 0.25 }]),
            &ctx,
        );
        app.dispatch(put_tool(SOURCE), &ctx);
        let due = app.autosave_at.expect("an edit schedules recovery");
        assert!(due.duration_since(start) >= Duration::from_secs(30));
        assert!(due.duration_since(start) < Duration::from_secs(35));
        while Instant::now() < due {
            app.tick(&ctx);
            std::thread::sleep(Duration::from_millis(100));
        }
        app.tick(&ctx);
        fs::write(
            path.join("elapsed"),
            start.elapsed().as_millis().to_string(),
        )?;
        fs::rename(path.join("elapsed"), path.join("captured"))?;
        std::io::stdin().read_exact(&mut [0u8])?;
        return Ok(());
    }

    let root = tempfile::tempdir()?;
    let source = project_at(root.path())?;
    let ready = root.path().join("captured");
    let mut child = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--ignored",
            "--exact",
            "tests::recovery::periodic_autosave_survives_process_termination",
        ])
        .env(DIR, root.path())
        .stdin(Stdio::piped())
        .spawn()?;
    let start = Instant::now();
    while !ready.exists() {
        assert!(child.try_wait()?.is_none(), "child exited before autosave");
        assert!(
            start.elapsed() < Duration::from_secs(75),
            "autosave timed out"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    child.kill()?;
    assert!(!child.wait()?.success());
    eprintln!("desktop autosave after {} ms", fs::read_to_string(ready)?);
    let state = root.path().join("state");
    let mut app = Desktop::initialize(&ctx, vec![], None, Some(state), Default::default());
    assert!(matches!(app.modal.take(), Some(Modal::Recovery)));
    let offer = app.recovery_offer.as_ref().unwrap();
    assert_eq!(
        offer.original_path.as_deref(),
        Some(source.canonicalize()?.as_path())
    );
    assert_eq!(
        ProjectDocument::open(offer.bundle_path())?.manifest()["tracks"][0]["volume"],
        0.25
    );
    assert_eq!(
        ProjectDocument::open(&source)?.manifest()["tracks"][0]["volume"],
        0.5
    );
    let restored = root.path().join("Restored.nota");
    app.dispatch(
        Action::Transition(Transition::Restore(restored.clone())),
        &ctx,
    );
    app.tick(&ctx);
    let tool = format!("scripting/{TOOL_ID}.js");
    assert_eq!(fs::read(restored.join(&tool))?, SOURCE.as_bytes());
    assert!(!source.join(&tool).exists());
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(
        session.document().manifest()["scripting"]["items"][0]["enabled"],
        true
    );
    assert!(!session.can_undo());
    assert!(app.scripts.mcp_publications().next().is_none());
    Ok(())
}
