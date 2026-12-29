// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::settings::SessionGridOrientation;
use crate::studio::SessionSelection::{self, Scene, Slot};

fn grid(ctx: &Context) -> Desktop {
    let mut app = desktop(ctx);
    let document=ndms_project::ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,"sceneCount":3,
        "tracks":[{"type":1,"name":"First"},{"type":0,"name":"Second"},{"type":2,"name":"Reverb","returnIndex":0}]
    })).unwrap();
    app.workspace = Some(Workspace::new(document, ctx, false));
    app.view = View::Session;
    frame(&mut app, ctx, vec![]);
    app
}

fn command(app: &mut Desktop, ctx: &Context, query: &str) {
    open(app, ctx);
    frame(app, ctx, vec![egui::Event::Text(format!(">{query}"))]);
    let (_, actions) = frame(app, ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert_eq!(actions.len(), 1, "{query}");
    for action in actions {
        app.dispatch(action, ctx);
    }
}

fn selected(app: &Desktop) -> Option<SessionSelection> {
    app.studio
        .session_selection(&app.workspace.as_ref().unwrap().session)
}

#[test]
fn session_commands_follow_tracks_and_scenes_in_both_orientations_without_launching() {
    for orientation in [SessionGridOrientation::Down, SessionGridOrientation::Across] {
        let ctx = Context::default();
        let mut app = grid(&ctx);
        app.settings.current.session_grid = orientation;
        let workspace = app.workspace.as_ref().unwrap();
        let before = workspace.session.stamp();
        let first = workspace.session.track_id(0).unwrap();
        let second = workspace.session.track_id(1).unwrap();
        let bus = workspace.session.track_id(2).unwrap();
        for (query, expected) in [
            (
                "session.selectDown",
                Slot {
                    track: first,
                    scene: 1,
                },
            ),
            ("session.selectLeft", Scene(1)),
            ("Select previous scene", Scene(0)),
            ("session.selectUp", Scene(0)),
            ("Select next scene", Scene(1)),
            (
                "Select next track",
                Slot {
                    track: first,
                    scene: 1,
                },
            ),
            (
                "session.selectRight",
                Slot {
                    track: second,
                    scene: 1,
                },
            ),
        ] {
            command(&mut app, &ctx, query);
            assert_eq!(selected(&app), Some(expected), "{query}");
        }
        for (query, expected) in [
            ("session.selectRight", Some(bus)),
            ("session.selectDown", Some(bus)),
            ("session.selectRight", None),
            ("session.selectRight", None),
            ("session.selectLeft", Some(bus)),
        ] {
            command(&mut app, &ctx, query);
            let workspace = app.workspace.as_ref().unwrap();
            assert_eq!(workspace.selected_track(), expected, "{query}");
            assert_eq!(workspace.arrangement.master_selected, expected.is_none());
            assert_eq!(selected(&app), None);
        }
        command(&mut app, &ctx, "session.selectLeft");
        assert_eq!(
            selected(&app),
            Some(Slot {
                track: second,
                scene: 1
            })
        );
        command(&mut app, &ctx, "Select previous track");
        assert_eq!(
            selected(&app),
            Some(Slot {
                track: first,
                scene: 1
            })
        );
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), before);
        assert!(!app.playback.playing);
    }
}

#[test]
fn session_steps_require_session_view_at_search_and_dispatch() {
    let ctx = Context::default();
    let mut app = grid(&ctx);
    open(&mut app, &ctx);
    let (nodes, _) = frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text(">session.selectRight".into())],
    );
    assert!(!node(&nodes, "Select next track   ·   Session").is_disabled());
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
    assert_eq!(actions.len(), 1);
    app.view = View::Arrangement;
    for action in actions {
        app.dispatch(action, &ctx);
    }
    assert_eq!(selected(&app), None);
    open(&mut app, &ctx);
    let (nodes, _) = frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text(">session.selectRight".into())],
    );
    assert!(node(&nodes, "Select next track   ·   Session").is_disabled());
    node(&nodes, "Open the Session view first.");
    assert!(
        frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)])
            .1
            .is_empty()
    );
}

#[test]
fn remapped_session_steps_use_primary_and_alternative_and_yield_to_palette_and_ime() {
    let ctx = Context::default();
    let mut app = grid(&ctx);
    let modifiers = Modifiers::COMMAND | Modifiers::ALT;
    let chord = |key| egui::KeyboardShortcut::new(modifiers, key);
    app.settings.current = serde_json::from_value(json!({
        "shortcuts":{"session.selectDown":chord(Key::K),"session.selectRight":chord(Key::L),
            "session.selectUp":chord(Key::I)},
        "alternate_shortcuts":{"session.selectLeft":chord(Key::J)}
    }))
    .unwrap();
    let workspace = app.workspace.as_ref().unwrap();
    let first = workspace.session.track_id(0).unwrap();
    let second = workspace.session.track_id(1).unwrap();
    for (letter, track, scene) in [
        (Key::L, second, 0),
        (Key::K, second, 1),
        (Key::J, first, 1),
        (Key::I, first, 0),
    ] {
        let (_, actions) = frame(&mut app, &ctx, vec![key(letter, modifiers)]);
        assert_eq!(actions.len(), 1, "{letter:?}");
        for action in actions {
            app.dispatch(action, &ctx);
        }
        assert_eq!(selected(&app), Some(Slot { track, scene }));
    }
    app.ime_active = true;
    assert!(
        frame(&mut app, &ctx, vec![key(Key::L, modifiers)])
            .1
            .is_empty()
    );
    app.ime_active = false;
    open(&mut app, &ctx);
    let (nodes, _) = frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text(">session.selectLeft".into())],
    );
    node(
        &nodes,
        &format!(
            "Select previous track   ·   Session {}",
            ctx.format_shortcut(&chord(Key::J))
        ),
    );
    assert!(
        frame(&mut app, &ctx, vec![key(Key::L, modifiers)])
            .1
            .is_empty()
    );
    frame(&mut app, &ctx, vec![key(Key::Escape, Modifiers::NONE)]);
    app.view = View::Arrangement;
    assert!(
        frame(&mut app, &ctx, vec![key(Key::L, modifiers)])
            .1
            .is_empty()
    );
}

#[test]
fn f2154_session_launch_and_rename_follow_selection_and_ignore_ime_and_old_keys() {
    let ctx = Context::default();
    let mut app = grid(&ctx);
    app.settings.current=serde_json::from_value(json!({
        "shortcuts":{"session.launchSelection":egui::KeyboardShortcut::new(Modifiers::NONE,Key::F6)},
        "alternate_shortcuts":{"session.rename":egui::KeyboardShortcut::new(Modifiers::NONE,Key::F7)}
    })).unwrap();
    let session = &app.workspace.as_ref().unwrap().session;
    app.studio.set_session_selection(session, Scene(1));
    assert!(matches!(
        &frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]).1[..],
        [Action::Stop]
    ));
    app.ime_active = true;
    assert!(
        frame(&mut app, &ctx, vec![key(Key::F6, Modifiers::NONE)])
            .1
            .is_empty()
    );
    app.ime_active = false;
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::F6, Modifiers::NONE)]);
    assert!(matches!(
        &actions[..],
        [Action::Studio(crate::studio::StudioPlayback::LaunchScene(
            1
        ))]
    ));
    let (_, actions) = frame(&mut app, &ctx, vec![key(Key::F7, Modifiers::NONE)]);
    for action in actions {
        app.dispatch(action, &ctx);
    }
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    node(&nodes, "Scene name");
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f2154_session_selection_yields_to_focus_outside_the_grid() {
    let ctx = Context::default();
    let mut app = grid(&ctx);
    app.settings.current = serde_json::from_value(json!({
        "shortcuts":{"session.launchSelection":egui::KeyboardShortcut::new(Modifiers::NONE,Key::F6),
                     "session.rename":egui::KeyboardShortcut::new(Modifiers::NONE,Key::F7)}
    }))
    .unwrap();
    let session = &app.workspace.as_ref().unwrap().session;
    app.studio.set_session_selection(session, Scene(1));
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    let focus = |label: &str| {
        let target = nodes
            .iter()
            .find(|(_, node)| node.label().or(node.value()) == Some(label))
            .unwrap()
            .0;
        egui::Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Focus,
            target,
            data: None,
        })
    };
    frame(&mut app, &ctx, vec![focus("Arrangement")]);
    assert!(ctx.memory(|m| m.focused().is_some()));
    for k in [Key::F6, Key::F7] {
        assert!(
            frame(&mut app, &ctx, vec![key(k, Modifiers::NONE)])
                .1
                .is_empty()
        );
        assert!(!app.studio.editing_selection());
    }
    frame(&mut app, &ctx, vec![focus("Edit scene 2")]);
    assert!(matches!(
        &frame(&mut app, &ctx, vec![key(Key::F6, Modifiers::NONE)]).1[..],
        [Action::Studio(crate::studio::StudioPlayback::LaunchScene(
            1
        ))]
    ));
}

// MainWindow.Palette.cs 225-233: a track is selected where the user is, and Master shows its
// devices. The words that find them come from PaletteProviders.cs 41-66.
#[test]
fn f1880_picking_a_track_keeps_the_session_view_and_master_opens_its_devices() {
    let ctx = Context::default();
    let mut app = grid(&ctx);
    app.show_mixer = false;
    app.devices_detail_visible = false;
    let session = &app.workspace.as_ref().unwrap().session;
    let [second, bus] = [1, 2].map(|index| session.track_id(index));
    for (query, row, track) in [
        ("@second", "Second   ·   Audio", second),
        ("@aux", "Reverb   ·   Return", bus),
        ("@bus", "Reverb   ·   Return", bus),
        ("@send", "Reverb   ·   Return", bus),
        ("@output", "Master   ·   Track", None),
        ("@main", "Master   ·   Track", None),
    ] {
        open(&mut app, &ctx);
        let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text(query.into())]);
        node(&nodes, row);
        let (_, actions) = frame(&mut app, &ctx, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(actions.len(), 1, "{query}");
        for action in actions {
            app.dispatch(action, &ctx);
        }
        let workspace = app.workspace.as_ref().unwrap();
        assert_eq!(workspace.selected_track(), track, "{query}");
        assert_eq!(workspace.arrangement.master_selected, track.is_none());
        assert_eq!(app.devices_detail_visible, track.is_none(), "{query}");
        assert!(app.view == View::Session, "{query}");
        assert!(!app.show_mixer, "{query}");
    }
}

// PaletteTargets.cs 97.
#[test]
fn f1880_an_empty_search_in_the_arrangement_suggests_freezing_the_track() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    open(&mut app, &ctx);
    let palette = app.palette.as_ref().unwrap();
    let group = |id| {
        let command = super::super::PaletteCommand::Standard(id);
        let item = super::super::ResultItem::Command {
            command,
            name: "",
            category: "",
            aliases: "",
            enabled: true,
            disabled_reason: None,
            shortcut: String::new(),
        };
        let key = item.usage_key(palette.generation);
        palette.initial_group(&item, key.as_ref(), &Default::default())
    };
    use crate::settings::Shortcut::*;
    for (index, id) in [EditDuplicate, EditSplit, Consolidate, FreezeTrack]
        .into_iter()
        .enumerate()
    {
        assert!(group(id) == Some(super::super::search::Group::Suggested(index)));
    }
}

/// The labels on screen from top to bottom.
fn labels(nodes: &[(NodeId, Node)]) -> Vec<&str> {
    let mut found: Vec<_> = nodes
        .iter()
        .filter_map(|(_, node)| Some((node.bounds()?.y0, node.label().or(node.value())?)))
        .collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found.into_iter().map(|(_, label)| label).collect()
}

fn rows<'a>(nodes: &'a [(NodeId, Node)], ending: &str) -> Vec<&'a str> {
    let ending = format!("   ·   {ending}");
    let mut found = labels(nodes);
    found.retain(|label| label.contains(&ending));
    found
}

// PaletteSearch.cs 365-390: an empty query shows Recent and what suits the context, nothing more.
#[test]
fn f1880_an_empty_search_lists_only_recent_and_suggested_items() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    let workspace = app.workspace.as_mut().unwrap();
    workspace.arrangement.selection = Some(crate::arrangement::Selection {
        track: workspace.session.track_id(0).unwrap(),
        clip: Some(0),
    });
    open(&mut app, &ctx);
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    let shown = labels(&nodes);
    assert!(shown.contains(&"Suggested · Arrangement"), "{shown:?}");
    let found = |name: &str| shown.iter().any(|label| label.starts_with(name));
    assert!(found("Duplicate clips   ·   "), "{shown:?}");
    for other in ["Undo   ·   ", "Tap tempo   ·   ", "Randomize   ·   "] {
        assert!(!found(other), "{other}");
    }

    // A type filter alone still lists that type.
    let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text(">".into())]);
    assert!(
        labels(&nodes)
            .iter()
            .any(|label| label.starts_with("Tap tempo   ·   "))
    );
    assert!(
        !labels(&nodes)
            .iter()
            .any(|label| label.starts_with("Suggested"))
    );
}

// PaletteSearch.cs 33-34 and 262-291: groups by kind, the best first, five rows in each.
#[test]
fn f1880_a_search_groups_its_results_by_kind_with_five_in_each() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    open(&mut app, &ctx);
    let (nodes, _) = frame(&mut app, &ctx, vec![egui::Event::Text("reverb".into())]);
    let heading = |name: &str| {
        nodes
            .iter()
            .find(|(_, node)| {
                node.label().or(node.value()) == Some(name)
                    && node.role() == egui::accesskit::Role::Label
            })
            .and_then(|(_, node)| node.bounds())
            .unwrap_or_else(|| panic!("Missing heading {name}"))
            .y0
    };
    assert_eq!(rows(&nodes, "Factory preset").len(), 5);
    assert!(rows(&nodes, "Audio effect").len() <= 5);
    let device = nodes
        .iter()
        .find(|(_, node)| {
            node.label()
                .is_some_and(|label| label.starts_with("Chamber   ·   "))
        })
        .and_then(|(_, node)| node.bounds())
        .unwrap();
    assert!(heading("Devices") < device.y0 && device.y0 < heading("Presets"));

    // One kind stays one list.
    app.palette.as_mut().unwrap().query = "#reverb".into();
    let (nodes, _) = frame(&mut app, &ctx, vec![]);
    assert!(rows(&nodes, "Factory preset").len() > 5);
    assert!(!labels(&nodes).contains(&"Presets"));
}

// PaletteSearch.cs 239 adds 0.2 for a favorite, PaletteItem.cs 105 the meaning of a user tag.
#[test]
fn f1880_favorites_come_first_and_a_user_tag_finds_its_devices() {
    let ctx = Context::default();
    let mut app = desktop(&ctx);
    open(&mut app, &ctx);
    let first = |app: &mut Desktop, query: &str| {
        app.palette.as_mut().unwrap().query = query.into();
        let (nodes, _) = frame(app, &ctx, vec![]);
        rows(&nodes, "Audio effect")
            .iter()
            .map(|row| row.to_string())
            .collect::<Vec<_>>()
    };
    let before = first(&mut app, "+auto");
    let last = before.last().unwrap().clone();
    assert!(before.len() > 1 && before[0] != last, "{before:?}");
    assert!(
        !first(&mut app, "+lofi")
            .iter()
            .any(|row| row.starts_with("Utility"))
    );

    app.browser
        .palette_mark_fixture("audio:auto-shift", "audio:utility", "Lofi");
    assert!(
        first(&mut app, "+auto")[0].starts_with("Auto Shift"),
        "{before:?}"
    );
    assert!(
        first(&mut app, "+lofi")
            .iter()
            .any(|row| row.starts_with("Utility"))
    );
}
