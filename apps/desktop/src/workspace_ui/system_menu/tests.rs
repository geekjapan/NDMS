// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use Shortcut::*;

fn items(rows: &[Row]) -> Vec<&Item> {
    rows.iter()
        .flat_map(|row| match row {
            Row::Line => Vec::new(),
            Row::Item(item) => vec![item],
            Row::Menu(_, rows) => items(rows),
        })
        .collect()
}

fn commands(rows: &[Row]) -> Vec<Shortcut> {
    items(rows)
        .into_iter()
        .filter_map(|item| match item.entry {
            Entry::Command(id) => Some(id),
            _ => None,
        })
        .collect()
}

fn find(menus: &[(String, Vec<Row>)], entry: Entry) -> Item {
    menus
        .iter()
        .flat_map(|(_, rows)| items(rows))
        .find(|item| item.entry == entry)
        .unwrap_or_else(|| panic!("missing {entry:?}"))
        .clone()
}

/// A window with an open project that has drawn once.
fn project() -> (Context, Desktop) {
    let ctx = Context::default();
    let mut app = Desktop::empty(None, Vec::new());
    let song = serde_json::json!({"formatVersion": 39, "tracks": [{"type": 0}]});
    app.workspace = Some(Workspace::new(
        ndms_project::ProjectDocument::new()
            .with_manifest(song)
            .unwrap(),
        &ctx,
        false,
    ));
    let _ = ctx.run(egui::RawInput::default(), |_| {});
    (ctx, app)
}

/// The commands of MainWindow.axaml:19 to 131 on macOS, which moves Settings, Exit and About to
/// the application menu and drops Show menu bar (MainWindow.MenuKeys.cs:49).
const PINNED: [(&str, &[Shortcut]); 5] = [
    (
        "File",
        &[
            New,
            Open,
            Save,
            SaveAs,
            SaveVersionWithNote,
            ImportAudio,
            Export,
        ],
    ),
    (
        "Edit",
        &[
            Undo,
            Redo,
            EditDuplicate,
            InsertScene,
            EditSplit,
            Consolidate,
            EditDuplicateTime,
            EditInsertSilence,
            LockEnvelopes,
            EditCut,
            EditCopy,
            EditPaste,
            PasteBounced,
            EditCopyAcross,
            EditDelete,
            GridNarrower,
            GridWider,
            GridTriplets,
            GridSnap,
            GridAdaptive,
        ],
    ),
    (
        "View",
        &[
            ShowMixer,
            ShowScripts,
            ToggleAssistant,
            FloatMixer,
            MidiRoutes,
            ConnectPhone,
            ArticulationMaps,
            ToggleBrowser,
            ToggleDetail,
            MaximizeClip,
            ToggleOverview,
            ToggleSections,
            ToggleMeterTrack,
            Fullscreen,
            Follow,
            ShowPlayhead,
            ClipNames,
            HeadersRight,
        ],
    ),
    (
        "Transport",
        &[
            Play,
            PlayPause,
            Record,
            RetryTake,
            ArmOnSelect,
            Loop,
            LoopRecordMode,
            Metronome,
        ],
    ),
    ("Help", &[Documentation, WhatsNew, CheckUpdates]),
];

#[test]
fn f1946_the_system_menu_bar_keeps_the_pinned_menus_in_order() {
    let (ctx, app) = project();
    let menus = app.system_menus(&ctx);
    let names: Vec<_> = menus.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        ["File", "Edit", "View", "Transport", "Tools", "Help"]
    );
    for (name, pinned) in PINNED {
        let (_, rows) = menus.iter().find(|(menu, _)| menu == name).unwrap();
        let mut shown = commands(rows);
        shown.retain(|id| pinned.contains(id));
        assert_eq!(shown, pinned, "{name}");
    }
    let Row::Item(first) = &menus[2].1[0] else {
        panic!("View starts with the palette");
    };
    assert_eq!(first.entry, Entry::Palette);
    for (_, rows) in &menus {
        assert!(!commands(rows).contains(&MenuBar));
        assert!(!commands(rows).contains(&Quit));
    }
}

#[test]
fn f1946_a_system_menu_row_shows_its_key_and_runs_its_command() {
    let (ctx, mut app) = project();
    let save = find(&app.system_menus(&ctx), Entry::Command(Save));
    assert!(save.enabled);
    assert_eq!(
        save.key,
        Some(KeyboardShortcut::new(Modifiers::COMMAND, Key::S))
    );
    app.settings
        .current
        .set_test_shortcut(Metronome, KeyboardShortcut::new(Modifiers::ALT, Key::K));
    let before = find(&app.system_menus(&ctx), Entry::Command(ToggleOverview));
    let metronome = find(&app.system_menus(&ctx), Entry::Command(Metronome));
    assert_eq!(
        metronome.key,
        Some(KeyboardShortcut::new(Modifiers::ALT, Key::K))
    );
    app.run_system_entry(Entry::Command(ToggleOverview), &ctx);
    let after = find(&app.system_menus(&ctx), Entry::Command(ToggleOverview));
    assert_eq!(after.checked, !before.checked);
}

#[test]
fn f1946_the_system_menus_stay_grey_behind_a_dialog_and_without_a_project() {
    let (ctx, mut app) = project();
    app.settings.open();
    assert!(
        app.system_menus(&ctx)
            .iter()
            .flat_map(|(_, rows)| items(rows))
            .all(|item| !item.enabled)
    );
    let overview = app.settings.current.arrangement_show_overview;
    app.run_system_entry(Entry::Command(ToggleOverview), &ctx);
    assert_eq!(
        app.settings.current.arrangement_show_overview, overview,
        "a row chosen before the dialog opened does nothing"
    );

    let app = Desktop::empty(None, Vec::new());
    let menus = app.system_menus(&ctx);
    for id in [New, Open, Documentation, WhatsNew, CheckUpdates] {
        assert!(find(&menus, Entry::Command(id)).enabled, "{id:?}");
    }
    for id in [Save, EditCut, ShowMixer, Play] {
        assert!(!find(&menus, Entry::Command(id)).enabled, "{id:?}");
    }
}

#[test]
fn f1946_a_key_becomes_an_appkit_key_equivalent() {
    let key =
        |key| key_equivalent(KeyboardShortcut::new(Modifiers::COMMAND, key)).map(|(text, _)| text);
    assert_eq!(key(Key::S).as_deref(), Some("s"));
    assert_eq!(key(Key::Num1).as_deref(), Some("1"));
    assert_eq!(key(Key::Comma).as_deref(), Some(","));
    assert_eq!(key(Key::F).as_deref(), Some("f"));
    assert_eq!(key(Key::F1).as_deref(), Some("\u{f704}"));
    assert_eq!(key(Key::F12).as_deref(), Some("\u{f70f}"));
    assert_eq!(key(Key::Delete).as_deref(), Some("\u{f728}"));
}

#[test]
fn f1946_only_a_changed_list_rebuilds_the_system_menu() {
    let (ctx, mut app) = project();
    let rows = |app: &Desktop| app.system_menus(&ctx).remove(4).1;
    let before = rows(&app);
    app.settings.open();
    let grey = rows(&app);
    assert_ne!(before, grey);
    assert!(same_rows(&before, &grey));
    let mut longer = grey.clone();
    longer.push(Row::Line);
    assert!(!same_rows(&grey, &longer));
    assert!(!same_rows(
        &[Row::Menu("Open recent".into(), Vec::new())],
        &[Row::Menu("Open recent".into(), vec![Row::Line])],
    ));
}
