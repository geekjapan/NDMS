// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;
use std::time::Instant;

use eframe::egui::{Context, FullOutput, RawInput, Rect, pos2, vec2};
use ndms_history::RecoveryStore;
use ndms_project::ProjectDocument;
use ndms_session::Command;

use super::*;
use crate::settings::{Language, Page};
use crate::{Action, Desktop};

/// Leaves one autosave and one log entry in `root`, as an interrupted session would.
fn interrupted(root: &Path) -> (Desktop, Context) {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut app = Desktop::initialize(
        &ctx,
        vec![],
        None,
        Some(root.to_path_buf()),
        Default::default(),
    );
    let document = ProjectDocument::new()
        .with_manifest(serde_json::json!({"formatVersion": 39, "tracks": [{"type": 0}]}))
        .unwrap();
    app.replace(document, &ctx);
    let session = &app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    app.dispatch(
        Action::Commands(vec![Command::SetVolume { track, value: 0.25 }]),
        &ctx,
    );
    app.autosave_at = Some(Instant::now());
    app.tick(&ctx);
    app.shutdown.failed("synthetic worker");
    (app, ctx)
}

fn labels(output: &FullOutput) -> Vec<(String, bool)> {
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    tree.nodes
        .iter()
        .filter_map(|(_, node)| {
            Some((
                node.label().or(node.value())?.to_owned(),
                node.is_disabled(),
            ))
        })
        .collect()
}

#[test]
fn f2155_library_settings_list_every_storage_folder_in_both_languages() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("state");
    let (mut app, ctx) = interrupted(&root);
    for (language, titles) in [
        (
            Language::English,
            [
                "Settings",
                "Logs",
                "Autosaves and crash recovery",
                "Unfinished recordings",
            ],
        ),
        (
            Language::Japanese,
            ["設定", "ログ", "自動保存と復旧", "途中で終わった録音"],
        ),
    ] {
        app.settings.draft = None;
        app.settings.current.language = language;
        app.settings.open_page(Page::Library);
        let mut output = None;
        for _ in 0..2 {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(1200., 900.))),
                ..Default::default()
            };
            output = Some(ctx.run(input, |ctx| {
                app.settings.show(ctx, true, &[], &[], None, |_, _, _| {});
            }));
        }
        let labels = labels(&output.unwrap());
        let shown = |text: &str| labels.iter().any(|(label, _)| label == text);
        for title in titles {
            assert!(shown(title), "{title}");
        }
        for folder in [
            &root,
            &root.join("logs"),
            &root.join("recovery"),
            &root.join("recordings"),
        ] {
            assert!(shown(&folder.display().to_string()), "{}", folder.display());
        }
        assert!(labels.iter().any(|(label, _)| label.contains(OVERRIDE)));
        let mut disabled: Vec<_> = labels
            .iter()
            .filter(|(label, _)| label.contains(crate::file_reveal::manager_name()))
            .map(|(_, disabled)| *disabled)
            .collect();
        disabled.sort();
        assert_eq!(disabled, [false, false, false, true], "no recordings yet");
    }
}

#[test]
fn f2155_one_variable_moves_settings_logs_autosaves_and_recovery_together() {
    const CHILD: &str = "NDMS_TEST_STORAGE_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let root = override_root().expect("the variable is set");
        interrupted(&root);
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let state = temp.path().join("moved");
    fs::create_dir(&home).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "settings::storage::tests::f2155_one_variable_moves_settings_logs_autosaves_and_recovery_together",
        ])
        .env(CHILD, "1")
        .env(OVERRIDE, &state)
        .envs(
            [
                "HOME",
                "USERPROFILE",
                "APPDATA",
                "LOCALAPPDATA",
                "XDG_CONFIG_HOME",
                "XDG_DATA_HOME",
                "XDG_CACHE_HOME",
                "XDG_STATE_HOME",
            ]
            .map(|name| (name, &home)),
        )
        .status()
        .unwrap();
    assert!(status.success());
    assert!(
        fs::read_dir(&home).unwrap().next().is_none(),
        "nothing stays behind"
    );
    assert!(
        RecoveryStore::new(&state.join(RECOVERY))
            .discover()
            .unwrap()
            .is_some()
    );
    let logs: Vec<_> = fs::read_dir(state.join(LOGS)).unwrap().collect();
    assert_eq!(logs.len(), 1);
}
