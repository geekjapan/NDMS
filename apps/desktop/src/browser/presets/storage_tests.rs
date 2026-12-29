// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use std::fs;

fn fixture() -> (tempfile::TempDir, std::path::PathBuf, Preferences) {
    named_fixture("Twin")
}

fn named_fixture(name: &str) -> (tempfile::TempDir, std::path::PathBuf, Preferences) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp
        .path()
        .canonicalize()
        .unwrap()
        .join("browser/settings.json");
    let mut preferences = Preferences::default();
    preferences.presets = serde_json::from_value(serde_json::json!([
        {"name": name, "family": "Audio", "kind": 4, "params": [0.25]},
        {"name": name, "family": "Audio", "kind": 4, "params": [0.75]},
    ]))
    .unwrap();
    preferences.save(&path).unwrap();
    (temp, path, preferences)
}

#[test]
fn f1839_trash_selects_exact_duplicate_and_restores_both_without_overwrite() {
    let (_temp, path, mut preferences) = fixture();
    let first = preferences.presets[0].identity.clone();
    let second = preferences.presets[1].identity.clone();
    StorageAction::Trash(second.clone())
        .move_preset(&mut preferences, &path)
        .unwrap();
    assert_eq!(preferences.presets[0].params, [0.25]);
    assert_eq!(preferences.preset_trash[0].params, [0.75]);
    assert!(
        StorageAction::Trash(second)
            .move_preset(&mut preferences, &path)
            .is_err()
    );

    let mut reopened = Preferences::load(&path).unwrap();
    assert_eq!(reopened.presets[0].params, [0.25]);
    assert_eq!(reopened.preset_trash[0].params, [0.75]);
    let entry = reopened.preset_trash[0].identity.clone();
    assert!(
        StorageAction::Trash(first)
            .move_preset(&mut reopened, &path)
            .is_err()
    );

    let mut suffix_collision = reopened.presets[0].clone();
    suffix_collision.identity = Arc::new(());
    suffix_collision.name = "Ｔｗｉｎ (ＲＥＳＴＯＲＥＤ)".into();
    reopened.presets.push(suffix_collision);
    let notice = StorageAction::Restore(entry.clone())
        .move_preset(&mut reopened, &path)
        .unwrap();
    assert!(notice.contains("Twin (restored 2)"));
    assert!(
        StorageAction::Restore(entry)
            .move_preset(&mut reopened, &path)
            .is_err()
    );
    let restored = Preferences::load(&path).unwrap();
    assert_eq!(restored.presets[0].params, [0.25]);
    assert_eq!(restored.presets[0].name(), "Twin");
    assert_eq!(restored.presets[1].params, [0.75]);
    assert_eq!(restored.presets[1].name(), "Twin (restored 2)");
    assert_eq!(restored.presets[2].name(), "Ｔｗｉｎ (ＲＥＳＴＯＲＥＤ)");
    assert!(restored.preset_trash.is_empty());
}

#[test]
fn f1839_restored_name_keeps_local_only_and_long_unicode_presets_in_their_name_domains() {
    let names = [" ", "./Local only", &"龍".repeat(40)];
    for name in names {
        let (_temp, path, mut preferences) = named_fixture(name);
        let first = preferences.presets[0].identity.clone();
        StorageAction::Trash(first)
            .move_preset(&mut preferences, &path)
            .unwrap();
        let entry = preferences.preset_trash[0].identity.clone();
        StorageAction::Restore(entry)
            .move_preset(&mut preferences, &path)
            .unwrap();
        let restored = &preferences.presets[0].name;
        assert_ne!(normalize(restored), normalize(name));
        assert_eq!(
            preset::valid_preset_name(restored),
            preset::valid_preset_name(name)
        );
    }
}

#[test]
fn f1839_restoring_multiple_presets_keeps_original_mcp_eligibility_and_order() {
    let state = tempfile::tempdir().unwrap();
    let root = state.path().canonicalize().unwrap();
    let path = root.join("browser/settings.json");
    let mut browser = super::super::BrowserState::default();
    browser.configure(Some(root.clone()));
    let mut session = ProjectSession::new(ndms_project::ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateInstrumentTrack { kind: 9 }],
        )
        .unwrap();
    for index in 0..=ndms_mcp::USER_PRESET_LIMIT {
        let request = ndms_mcp::PresetSave {
            track: session.track_id(0).unwrap(),
            kind: DeviceKind::Instrument,
            index: 0,
            display_name: format!("Synthetic preset {index}"),
        };
        browser
            .preferences
            .presets
            .push(Preset::mcp_capture(&session, &request, &[]).unwrap());
    }
    browser.preferences.save(&path).unwrap();
    let expected = browser.mcp_user_presets();
    let entries = [0, 2, 1].map(|index| browser.preferences.presets[index].identity.clone());
    for entry in entries {
        browser
            .pump_preset_storage(StorageAction::Trash(entry))
            .unwrap();
    }
    assert_ne!(browser.mcp_user_presets(), expected);

    let mut reopened = super::super::BrowserState::default();
    reopened.configure(Some(root));
    let restores = [2, 1, 0].map(|index| reopened.preferences.preset_trash[index].identity.clone());
    for entry in restores {
        reopened
            .pump_preset_storage(StorageAction::Restore(entry))
            .unwrap();
    }
    assert_eq!(reopened.mcp_user_presets(), expected);
    assert_eq!(
        reopened.preferences.presets.len(),
        ndms_mcp::USER_PRESET_LIMIT + 1
    );
    assert!(reopened.preferences.preset_trash.is_empty());
}

#[test]
fn f1839_concurrent_preferences_keep_trash_and_reject_stale_settings() {
    let (_temp, path, mut preferences) = fixture();
    let mut other = Preferences::load(&path).unwrap();
    let second = other.presets[1].identity.clone();
    StorageAction::Trash(second)
        .move_preset(&mut other, &path)
        .unwrap();

    let unrelated_change = fs::read(&path).unwrap();
    let first = preferences.presets[0].identity.clone();
    assert!(
        StorageAction::Trash(first.clone())
            .move_preset(&mut preferences, &path)
            .is_err()
    );
    assert_eq!(preferences.presets.len(), 2);
    assert!(preferences.preset_trash.is_empty());
    assert!(
        StorageAction::RevealPreset(first)
            .reveal_target(&preferences, &path)
            .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), unrelated_change);
}

#[test]
#[cfg(unix)]
fn f1839_symlinked_settings_or_folder_cannot_reveal_or_move_presets() {
    use std::os::unix::fs::symlink;

    let (temp, path, mut preferences) = fixture();
    let outside = temp.path().join("outside.json");
    fs::rename(&path, &outside).unwrap();
    symlink(&outside, &path).unwrap();
    let before = fs::read(&outside).unwrap();
    let first = preferences.presets[0].identity.clone();
    assert!(
        StorageAction::RevealPreset(first.clone())
            .reveal_target(&preferences, &path)
            .is_err()
    );
    assert!(
        StorageAction::Trash(first.clone())
            .move_preset(&mut preferences, &path)
            .is_err()
    );
    assert!(path.is_symlink());
    assert_eq!(fs::read(&outside).unwrap(), before);

    let folder = path.parent().unwrap();
    let displaced = temp.path().join("displaced");
    fs::rename(folder, &displaced).unwrap();
    symlink(displaced, folder).unwrap();
    assert!(
        StorageAction::RevealFolder
            .reveal_target(&preferences, &path)
            .is_err()
    );
    assert!(
        StorageAction::Trash(first)
            .move_preset(&mut preferences, &path)
            .is_err()
    );
    assert_eq!(fs::read(&outside).unwrap(), before);
    assert_eq!(preferences.presets.len(), 2);
    assert!(preferences.preset_trash.is_empty());
}

#[test]
fn f1839_edits_to_the_same_settings_file_are_kept() {
    let (_temp, path, mut preferences) = fixture();
    let original = fs::read_to_string(&path).unwrap();
    let changed = original.replacen("Twin", "Edit", 1);
    assert_eq!(original.len(), changed.len());
    fs::write(&path, &changed).unwrap();

    let selected = preferences.presets[0].identity.clone();
    assert!(
        StorageAction::Trash(selected)
            .move_preset(&mut preferences, &path)
            .is_err()
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), changed);
    assert_eq!(preferences.presets[0].name(), "Twin");
    assert!(preferences.preset_trash.is_empty());
}

#[test]
#[cfg(unix)]
fn f1839_relative_settings_paths_can_save_restore_and_reveal() {
    let (temp, absolute, _) = fixture();
    let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
    let relative: std::path::PathBuf =
        std::iter::repeat_n("..", cwd.components().count() - 1).collect();
    let path = relative.join(absolute.strip_prefix("/").unwrap());
    let mut settings = Preferences::load(&path).unwrap();
    let identity = settings.presets[0].identity.clone();
    let target = StorageAction::RevealPreset(identity.clone())
        .reveal_target(&settings, &path)
        .unwrap();
    let (selected, folder) = target.unwrap();
    assert!(!folder && selected.is_file());
    assert_eq!(
        selected.parent().unwrap(),
        absolute.parent().unwrap().join("presets")
    );
    StorageAction::Trash(identity)
        .move_preset(&mut settings, &path)
        .unwrap();
    let relative_parent = path.parent().unwrap().parent().unwrap();
    assert_eq!(
        relative_parent.canonicalize().unwrap(),
        temp.path().canonicalize().unwrap()
    );
    let persisted = Preferences::load(&absolute).unwrap();
    assert_eq!(persisted.preset_trash[0].params, [0.25]);
}

#[test]
#[cfg(unix)]
fn f1839_parent_aliases_are_allowed_and_cannot_redirect_a_bound_settings_store() {
    use std::os::unix::fs::symlink;

    let (temp, absolute, _) = fixture();
    let root = temp.path().canonicalize().unwrap();
    let alias = root.join("state-alias");
    let actual = root.join("actual");
    let other = root.join("other");
    fs::create_dir(&actual).unwrap();
    fs::create_dir(&other).unwrap();
    symlink(&actual, &alias).unwrap();
    let empty_path = alias.join("nested/browser/settings.json");
    let pending = Preferences::load(&empty_path).unwrap();

    let moved = root.join("original-alias");
    fs::rename(&alias, &moved).unwrap();
    symlink(&other, &alias).unwrap();
    assert!(pending.save(&empty_path).is_err());
    assert!(!other.join("nested").exists());
    fs::rename(&alias, root.join("other-alias")).unwrap();
    fs::rename(&moved, &alias).unwrap();
    pending.save(&empty_path).unwrap();
    assert!(actual.join("nested/browser/settings.json").is_file());

    let loaded_path = alias.join("browser/settings.json");
    fs::rename(absolute.parent().unwrap(), actual.join("browser")).unwrap();
    let mut loaded = Preferences::load(&loaded_path).unwrap();
    let expected = actual.join("browser/settings.json");
    let first = loaded.presets[0].identity.clone();
    assert_eq!(loaded.revealable_path(&loaded_path).unwrap(), expected);
    StorageAction::Trash(first)
        .move_preset(&mut loaded, &loaded_path)
        .unwrap();

    let original = fs::read(&expected).unwrap();
    fs::create_dir(other.join("browser")).unwrap();
    let other_path = other.join("browser/settings.json");
    fs::write(&other_path, &original).unwrap();
    fs::rename(&alias, &moved).unwrap();
    symlink(&other, &alias).unwrap();
    assert!(loaded.revealable_path(&loaded_path).is_err());
    let entry = loaded.preset_trash[0].identity.clone();
    assert!(
        StorageAction::Restore(entry)
            .move_preset(&mut loaded, &loaded_path)
            .is_err()
    );
    assert_eq!(fs::read(&expected).unwrap(), original);
    assert_eq!(fs::read(other_path).unwrap(), original);
}

#[test]
fn f1839_saved_files_exist_before_reveal_and_preserve_independent_changes() {
    let (_temp, path, mut preferences) = fixture();
    let folder = path.parent().unwrap().join("presets");
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
    let [first, second] = [0, 1].map(|i| {
        StorageAction::RevealPreset(preferences.presets[i].identity.clone())
            .reveal_target(&preferences, &path)
            .unwrap()
            .unwrap()
            .0
    });
    assert_ne!(first, second);
    let settings = fs::read(&path).unwrap();
    let original = fs::read(&first).unwrap();
    fs::write(&second, "outside edit").unwrap();
    let entry = preferences.presets[1].identity.clone();
    assert!(
        StorageAction::Trash(entry)
            .move_preset(&mut preferences, &path)
            .is_err()
    );
    assert_eq!(fs::read(&first).unwrap(), original);
    assert_eq!(fs::read(&path).unwrap(), settings);
    assert_eq!(fs::read(&second).unwrap(), b"outside edit");
    assert_eq!(preferences.presets.len(), 2);
    assert!(preferences.preset_trash.is_empty());
}

#[test]
fn f1839_existing_settings_can_reveal_just_the_selected_preset() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings.json");
    let legacy = serde_json::json!({"roots":["private"],"presets":[
        {"name":"./Local only","family":"Audio","kind":4,"params":[0.01234567890123456]},
        {"name":"More","family":"Audio","kind":4,"params":[0.5]}
    ]});
    fs::write(&path, legacy.to_string()).unwrap();
    let settings = Preferences::load(&path).unwrap();
    let reveal = StorageAction::RevealPreset(settings.presets[0].identity.clone());
    let (file, folder) = reveal.reveal_target(&settings, &path).unwrap().unwrap();
    assert!(!folder && file.is_file());
    assert_eq!(
        file.parent().unwrap(),
        temp.path().canonicalize().unwrap().join("presets")
    );
    let data: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(data["name"], "./Local only");
    assert!(data.get("roots").is_none());
    let (folder, _) = StorageAction::RevealFolder
        .reveal_target(&settings, &path)
        .unwrap()
        .unwrap();
    assert_eq!(fs::read_dir(folder).unwrap().count(), 2);
    assert_eq!(fs::read_to_string(&path).unwrap(), legacy.to_string());
}

#[test]
#[cfg(unix)]
fn f1839_linked_files_and_conflicting_trash_entries_are_not_moved() {
    use std::os::unix::fs::symlink;
    let (temp, path, mut preferences) = fixture();
    let id = preferences.presets[0].identity.clone();
    let reveal = StorageAction::RevealPreset(id.clone());
    let (file, _) = reveal.reveal_target(&preferences, &path).unwrap().unwrap();
    let outside = temp.path().join("outside");
    let snapshot = fs::read(&path).unwrap();
    fs::rename(&file, &outside).unwrap();
    symlink(&outside, &file).unwrap();
    assert!(reveal.reveal_target(&preferences, &path).is_err());
    assert!(
        StorageAction::Trash(id.clone())
            .move_preset(&mut preferences, &path)
            .is_err()
    );
    assert!(file.is_symlink() && outside.is_file());
    fs::remove_file(&file).unwrap();
    fs::rename(&outside, &file).unwrap();
    let trash = path.parent().unwrap().join("preset-trash");
    fs::create_dir_all(&trash).unwrap();
    let conflict = trash.join(file.file_name().unwrap());
    fs::write(&conflict, b"keep").unwrap();
    assert!(
        StorageAction::Trash(id.clone())
            .move_preset(&mut preferences, &path)
            .is_err()
    );
    assert_eq!(fs::read(&conflict).unwrap(), b"keep");
    fs::rename(&trash, &outside).unwrap();
    symlink(&outside, &trash).unwrap();
    assert!(
        StorageAction::Trash(id)
            .move_preset(&mut preferences, &path)
            .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), snapshot);
    assert!(file.is_file());
    assert_eq!(preferences.presets.len(), 2);
    assert!(preferences.preset_trash.is_empty());
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn f1839_failed_system_handoff_keeps_a_restorable_preset_file() {
    let (temp, path, _) = fixture();
    let mut browser = super::super::BrowserState::default();
    browser.configure(Some(temp.path().canonicalize().unwrap()));
    let first = browser.preferences.presets[0].identity.clone();
    let (file, _) = StorageAction::RevealPreset(first.clone())
        .reveal_target(&browser.preferences, &path)
        .unwrap()
        .unwrap();
    let bytes = fs::read(&file).unwrap();
    browser
        .pump_preset_storage(StorageAction::SystemTrash(first))
        .unwrap();
    let ctx = egui::Context::default();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let result = loop {
        if let Some((result, project)) = browser.system_trash.poll(&ctx) {
            assert!(!project);
            break result;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    };
    assert!(result.unwrap_err().contains("Restore from Preset Trash"));
    let trash = path
        .parent()
        .unwrap()
        .join("preset-trash")
        .join(file.file_name().unwrap());
    assert_eq!(fs::read(&trash).unwrap(), bytes);
    assert!(!file.exists());
    let mut reopened = Preferences::load(&path).unwrap();
    let identity = reopened.preset_trash[0].identity.clone();
    StorageAction::Restore(identity)
        .move_preset(&mut reopened, &path)
        .unwrap();
    assert!(!trash.exists());
    assert_eq!(reopened.presets[0].name(), "Twin (restored)");
    assert_eq!(reopened.presets[0].params, [0.25]);
    assert!(file.is_file());
}
