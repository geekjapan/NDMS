// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use eframe::egui::{Event, FullOutput, Modifiers, Pos2, RawInput, Vec2, accesskit, pos2, vec2};

use super::super::{Action, Context, Desktop, Rect, View, Workspace, install_offscreen};
use super::{BrowserSide, DetailPlacement, PointerButton};
use crate::settings::{Language, Preferences};

const BROWSER: &str = "Reset browser width";
const MIXER: &str = "Reset mixer height";
const CLIP: &str = "Reset clip editor height";

struct Harness {
    app: Desktop,
    context: Context,
    size: Vec2,
    time: f64,
}

impl Harness {
    fn new(preferences: Preferences) -> Self {
        let context = Context::default();
        context.enable_accesskit();
        install_offscreen(&context, false);
        let document = ndms_project::ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39, "tracks": [{"type": 1, "name": "Keys",
                    "midiClips": [{"startBeat": 0, "lengthBeats": 4, "notes": []}]}]
            }))
            .unwrap();
        let mut workspace = Workspace::new(document, &context, false);
        workspace.arrangement.selection.as_mut().unwrap().clip = Some(0);
        let mut app = Desktop::empty(None, Vec::new());
        app.workspace = Some(workspace);
        app.browser_visible = true;
        app.settings.current = preferences;
        app.settings.current.language = Language::English;
        Self {
            app,
            context,
            size: vec2(1440.0, 900.0),
            time: 0.0,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.frame_with_actions(events, &mut Vec::new())
    }

    fn frame_with_actions(&mut self, events: Vec<Event>, actions: &mut Vec<Action>) -> FullOutput {
        self.time += 0.05;
        self.context.run(
            RawInput {
                events,
                time: Some(self.time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                ..Default::default()
            },
            |ctx| self.app.draw(ctx, actions),
        )
    }

    fn manifest(&self) -> &serde_json::Value {
        self.app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()
    }

    fn click_at(&mut self, pos: Pos2) {
        for pressed in [true, false] {
            let mut actions = vec![];
            self.frame_with_actions(
                vec![Event::PointerMoved(pos), pointer(pos, pressed)],
                &mut actions,
            );
            for action in actions {
                self.app.dispatch(action, &self.context);
            }
        }
    }

    /// Writes the browser's settings, as the app does after a frame.
    fn save_browser(&mut self) {
        let workspace = self.app.workspace.as_mut().unwrap();
        self.app
            .browser
            .pump(&self.context, &mut workspace.session, None, 0.0)
            .unwrap();
    }

    fn edge(&mut self, edge: &str) -> Rect {
        rect(&self.frame(Vec::new()), edge).unwrap_or_else(|| panic!("missing {edge}"))
    }

    fn drag(&mut self, edge: &str, delta: Vec2, inset: Vec2) {
        let start = self.edge(edge).center() + inset;
        self.frame(vec![Event::PointerMoved(start), pointer(start, true)]);
        let end = start + delta;
        self.frame(vec![Event::PointerMoved(end)]);
        self.frame(vec![pointer(end, false)]);
    }

    fn activate(&mut self, label: &str) {
        self.activate_with_actions(label, &mut Vec::new());
    }

    fn activate_with_actions(&mut self, label: &str, actions: &mut Vec<Action>) {
        let output = self.frame(Vec::new());
        let target = output
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find_map(|(id, node)| {
                (node.label().map(|name| name.trim_end_matches([' ', '⏵'])) == Some(label)
                    && node.bounds().is_some())
                .then_some(id)
            })
            .unwrap_or_else(|| panic!("missing {label}"));
        self.frame_with_actions(
            vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target,
                data: None,
            })],
            actions,
        );
    }

    fn reset(&mut self, edge: &str, inset: Vec2) {
        self.time += 1.0;
        let point = self.edge(edge).center() + inset;
        self.frame(vec![Event::PointerMoved(point)]);
        for _ in 0..2 {
            self.frame(vec![pointer(point, true)]);
            self.frame(vec![pointer(point, false)]);
        }
    }
}

fn pointer(point: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos: point,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::NONE,
    }
}

fn rect(output: &FullOutput, label: &str) -> Option<Rect> {
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    let bounds = tree.nodes.iter().find_map(|(_, node)| {
        (node.label() == Some(label))
            .then(|| node.bounds())
            .flatten()
    })?;
    Some(Rect::from_min_max(
        pos2(bounds.x0 as f32, bounds.y0 as f32),
        pos2(bounds.x1 as f32, bounds.y1 as f32),
    ))
}

#[derive(Default)]
struct Storage(BTreeMap<String, String>);

impl eframe::Storage for Storage {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.into(), value);
    }

    fn flush(&mut self) {}
}

#[test]
fn f2011_dock_edges_drag_reset_and_restore_after_the_window_grows() {
    let mut view = Harness::new(Preferences::default());
    let default_browser = view.edge(BROWSER).center();
    let default_mixer = view.edge(MIXER).center();
    view.drag(BROWSER, vec2(140.0, 0.0), vec2(-1.0, 0.0));
    view.drag(MIXER, vec2(0.0, -160.0), vec2(0.0, 1.0));
    let browser = view.edge(BROWSER).center();
    let mixer = view.edge(MIXER).center();
    assert!(browser.x > default_browser.x + 130.0);
    assert!(mixer.y < default_mixer.y - 150.0);

    // Make room for the measured mixer minimum and all 160 points of the drag.
    view.size.y = 1230.0;
    view.app.editor_visible = true;
    let default_clip = view.edge(CLIP).center();
    assert!(view.edge(MIXER).bottom() < default_clip.y);
    view.drag(CLIP, vec2(0.0, -160.0), vec2(0.0, 1.0));
    let clip = view.edge(CLIP).center();
    assert!(clip.y < default_clip.y - 150.0);

    let mut storage = Storage::default();
    eframe::App::save(&mut view.app, &mut storage);
    let mut reopened = Harness::new(Preferences::load(Some(&storage)));
    reopened.app.editor_visible = true;
    reopened.size = vec2(940.0, 620.0);
    assert!(reopened.edge(BROWSER).center().x < browser.x);
    let fitted = reopened.edge(CLIP).center().y;
    assert!(reopened.size.y - fitted < view.size.y - clip.y - 220.);
    assert!(rect(&reopened.frame(vec![]), MIXER).is_none());
    reopened.app.editor_visible = false;
    assert!(reopened.edge(MIXER).center().y > mixer.y - 280.0);
    reopened.size = vec2(1440.0, 900.0);
    assert_eq!(reopened.edge(BROWSER).center().x, browser.x);
    assert_eq!(reopened.edge(MIXER).center().y, mixer.y);
    reopened.size.y = 1120.0;
    reopened.app.editor_visible = true;
    let limited = reopened.edge(CLIP).center().y;
    assert!(reopened.size.y - limited < view.size.y - clip.y);
    assert!(reopened.edge(MIXER).bottom() < limited);
    reopened.size.y = view.size.y;
    assert_eq!(reopened.edge(CLIP).center().y, clip.y);

    reopened.reset(CLIP, vec2(0.0, 1.0));
    assert_eq!(reopened.edge(CLIP).center().y, default_clip.y);
    reopened.size.y = 900.0;
    reopened.app.editor_visible = false;
    reopened.reset(MIXER, vec2(0.0, 1.0));
    assert_eq!(reopened.edge(MIXER).center().y, default_mixer.y);
    reopened.reset(BROWSER, vec2(-1.0, 0.0));
    assert_eq!(reopened.edge(BROWSER).center().x, default_browser.x);
}

#[test]
fn f2112_right_browser_and_bottom_stack_preserve_working_edges() {
    let mut view = Harness::new(Preferences::default());
    view.app.editor_visible = true;
    assert_eq!(view.edge(CLIP).x_range(), 0.0..=view.size.x);
    view.app.settings.current.dock_placement.detail = DetailPlacement::Center;
    let center_clip = view.edge(CLIP);
    assert!(center_clip.left() > 250.0);
    assert_eq!(view.edge(MIXER).x_range(), center_clip.x_range());
    assert!(view.edge(BROWSER).bottom() > center_clip.top());
    let left_rail = rect(&view.frame(Vec::new()), "Track inspector").unwrap();
    assert!(left_rail.right() < 80.0);
    view.app.settings.current.dock_placement.browser = BrowserSide::Right;
    view.app.settings.current.dock_placement.detail = DetailPlacement::Bottom;

    let clip = view.edge(CLIP);
    let browser = view.edge(BROWSER);
    let mixer = view.edge(MIXER);
    assert_eq!(clip.left(), 0.0);
    assert_eq!(clip.right(), view.size.x);
    assert_eq!(mixer.x_range(), clip.x_range());
    // The browser opens at 344 (BodyLayout.cs 25).
    assert!(browser.center().x > view.size.x - 350.0);
    let right_rail = rect(&view.frame(Vec::new()), "Track inspector").unwrap();
    assert!(right_rail.left() > view.size.x - 80.0);
    assert!(browser.bottom() <= mixer.center().y);
    assert!(mixer.bottom() < clip.top());
    view.drag(BROWSER, vec2(-85.0, 0.0), vec2(1.0, 0.0));
    assert!(view.edge(BROWSER).center().x < browser.center().x - 75.0);

    let frame = view.frame(Vec::new());
    let target = frame
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| node.label() == Some(BROWSER))
        .unwrap()
        .0;
    view.frame(vec![Event::AccessKitActionRequest(
        accesskit::ActionRequest {
            target,
            action: accesskit::Action::Click,
            data: None,
        },
    )]);
    assert_eq!(view.edge(BROWSER).center().x, browser.center().x);
    let mut storage = Storage::default();
    eframe::App::save(&mut view.app, &mut storage);
    let mut reopened = Harness::new(Preferences::load(Some(&storage)));
    reopened.app.editor_visible = true;
    assert_eq!(reopened.edge(BROWSER), browser);
    assert_eq!(reopened.edge(CLIP), clip);
    assert_eq!(reopened.edge(MIXER), mixer);
}

/// BrowserView.cs:444 and BodyLayout.cs:46: only the rail stays, on either side.
#[test]
fn f2112_the_browser_folds_to_its_rail_and_stays_folded_after_a_restart() {
    for side in [BrowserSide::Left, BrowserSide::Right] {
        let mut view = Harness::new(Preferences::default());
        view.app.settings.current.dock_placement.browser = side;
        let folder = tempfile::tempdir().unwrap();
        view.app.browser.configure(Some(folder.path().into()));
        let wide = view.edge(BROWSER);
        let rail = |frame: &FullOutput| rect(frame, "Files").unwrap();
        let open = rail(&view.frame(Vec::new()));
        view.activate("Collapse browser");
        let folded = view.frame(Vec::new());
        assert!(rect(&folded, BROWSER).is_none());
        assert!(rect(&folded, "Collapse browser").is_none());
        assert!((rail(&folded).center().x - open.center().x).abs() < 10.0);
        let edge = rect(&folded, "Keys").map(|track| track.left());
        assert!(edge.is_some());
        view.save_browser();

        let mut again = Harness::new(Preferences::default());
        again.app.settings.current.dock_placement.browser = side;
        again.app.browser.configure(Some(folder.path().into()));
        assert!(again.app.browser.folded());
        // A guide only shows it. The next start is folded again.
        assert!(again.app.browser.reveal_manual_tab("ui:browser.tab.files"));
        assert!(!again.app.browser.folded());
        again.save_browser();
        again.app.browser.configure(Some(folder.path().into()));
        assert!(again.app.browser.folded());
        // A click on the rail opens that tab.
        again.activate("Presets");
        assert!(!again.app.browser.folded());
        assert_eq!(again.edge(BROWSER), wide);
        again.save_browser();
        again.app.browser.configure(Some(folder.path().into()));
        assert!(!again.app.browser.folded());
        // The key after the last device needs the search (BrowserView.cs:426-432).
        again.app.browser.set_folded(true, true);
        again.app.browser.find_audio_effect();
        assert_eq!(again.edge(BROWSER), wide);
    }
}

fn paints_tab_text(frame: &FullOutput, label: &str, bounds: Rect) -> bool {
    frame.shapes.iter().any(|shape| {
        matches!(&shape.shape, eframe::egui::Shape::Text(text)
            if text.galley.text() == label && bounds.contains(text.pos))
    })
}

#[test]
fn f2138_detail_dock_renders_external_tab_label_and_english_fallback() {
    let folder = tempfile::tempdir().unwrap();
    let source = folder.path().join("test.json");
    std::fs::write(
        &source,
        r#"{
            "formatVersion": 2,
            "code": "fr",
            "name": "Français de test",
            "plural": "one_is_0_1",
            "strings": {"common.clip": "Clip de test"}
        }"#,
    )
    .unwrap();
    let mut preferences = Preferences::default();
    preferences.detail_tab_text = true;
    preferences.import_test_translation(&source);
    let mut app = Harness::new(preferences);
    app.app.settings.current.language = Language::Japanese;
    app.app.editor_visible = true;

    let frame = app.frame(Vec::new());
    let clip = rect(&frame, "Clip de test").expect("accessible name of translated clip tab");
    assert!(paints_tab_text(&frame, "Clip de test", clip));
    let pattern = rect(&frame, "Pattern").expect("accessible name of untranslated pattern tab");
    assert!(paints_tab_text(&frame, "Pattern", pattern));
    app.activate("Pattern");
    app.activate("Clip de test");
}

#[test]
fn f1992_detail_tabs_switch_views_and_share_the_saved_editor_height() {
    let mut app = Harness::new(Preferences::default());
    app.size.y = 960.0;
    app.app.editor_visible = true;
    let fitted = app.edge(CLIP);
    app.size.y = 1100.0;
    let clip = app.edge(CLIP);
    assert!(960. - fitted.top() < app.size.y - clip.top());
    let frame = app.frame(Vec::new());
    let pattern_tab = rect(&frame, "Pattern").unwrap();
    assert!(pattern_tab.width() >= 32.0 && pattern_tab.height() >= 24.0);
    assert!(!paints_tab_text(&frame, "Pattern", pattern_tab));

    app.activate("Pattern");
    let pattern = app.edge(CLIP);
    assert_eq!(pattern.top() - clip.top(), 120.0);
    app.drag(CLIP, vec2(0.0, -72.0), vec2(0.0, 1.0));
    let dragged = app.edge(CLIP);
    assert!(dragged.top() < pattern.top() - 60.0);
    app.activate("Clip");
    assert_eq!(app.edge(CLIP), dragged);

    app.app.settings.open();
    app.activate("Text");
    app.activate("Apply");
    let frame = app.frame(Vec::new());
    assert!(paints_tab_text(
        &frame,
        "Pattern",
        rect(&frame, "Pattern").unwrap()
    ));

    let mut storage = Storage::default();
    eframe::App::save(&mut app.app, &mut storage);
    let mut reopened = Harness::new(Preferences::load(Some(&storage)));
    reopened.app.editor_visible = true;
    reopened.size = app.size;
    let frame = reopened.frame(Vec::new());
    assert!(paints_tab_text(
        &frame,
        "Pattern",
        rect(&frame, "Pattern").unwrap()
    ));
    assert_eq!(reopened.edge(CLIP), dragged);
    reopened.activate("Pattern");
    assert_eq!(reopened.edge(CLIP), dragged);
    reopened.reset(CLIP, vec2(0.0, 1.0));
    assert_eq!(reopened.edge(CLIP), pattern);
    reopened.activate("Clip");
    assert_eq!(reopened.edge(CLIP), clip);
}

fn highlighted_detail(app: &mut Harness) -> Rect {
    let frame = app.frame(Vec::new());
    let preview = rect(&frame, "Layout preview").unwrap();
    let highlight = app.context.style().visuals.selection.stroke;
    frame
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            eframe::egui::Shape::Rect(tile)
                if preview.contains_rect(tile.rect) && tile.stroke == highlight =>
            {
                Some(tile.rect)
            }
            _ => None,
        })
        .expect("highlighted detail block in the layout schematic")
}

fn layout_card(frame: &FullOutput, group: &str, title: &str) -> accesskit::NodeId {
    let tree = frame.platform_output.accesskit_update.as_ref().unwrap();
    let label = tree
        .nodes
        .iter()
        .find(|(_, node)| node.role() == accesskit::Role::Label && node.value() == Some(group))
        .unwrap()
        .0;
    tree.nodes
        .iter()
        .find(|(_, node)| node.label() == Some(title) && node.labelled_by().contains(&label))
        .unwrap_or_else(|| panic!("missing {group} {title}"))
        .0
}

#[test]
fn f2112_tab_and_arrows_move_the_highlight_and_commit_the_four_choices() {
    use eframe::egui::Key;
    let mut app = Harness::new(Preferences::default());
    app.app.settings.open();
    app.activate("Layout");
    let page = app.frame(vec![]);
    let preview = rect(&page, "Layout preview").unwrap();
    let first = layout_card(&page, "Browser", "Left");
    let parked = rect(&page, "Bottom").unwrap().center();
    app.frame(vec![Event::PointerMoved(parked)]);
    app.frame(vec![Event::AccessKitActionRequest(
        accesskit::ActionRequest {
            action: accesskit::Action::Focus,
            target: first,
            data: None,
        },
    )]);
    let press = |key| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    for (row, before, after) in [
        ("Browser", "Left", "Right"),
        ("Detail panel", "Bottom", "Center"),
        ("Track headers", "Left", "Right"),
        ("Clip editor panel", "Left", "Right"),
    ] {
        let frame = app.frame(vec![]);
        let tree = frame.platform_output.accesskit_update.as_ref().unwrap();
        assert_eq!(tree.focus, layout_card(&frame, row, before), "{row}");
        let lit = highlighted_detail(&mut app);
        match row {
            "Browser" => assert!(
                lit.right() < preview.center().x
                    && lit.contains(pos2(preview.left() + 12., preview.top() + 12.)),
                "{lit:?}"
            ),
            "Track headers" => {
                assert!(lit.top() < preview.center().y && lit.left() < preview.center().x)
            }
            _ => assert!(lit.top() > preview.center().y && lit.width() > preview.width() * 0.5),
        }
        app.frame(vec![press(Key::ArrowRight)]);
        let frame = app.frame(vec![]);
        let tree = frame.platform_output.accesskit_update.as_ref().unwrap();
        let picked = layout_card(&frame, row, after);
        assert_eq!(tree.focus, picked, "{row}");
        let card = &tree.nodes.iter().find(|(id, _)| *id == picked).unwrap().1;
        assert_eq!(card.toggled(), Some(accesskit::Toggled::True), "{row}");
        assert_eq!(card.role(), accesskit::Role::RadioButton);
        if row == "Browser" {
            assert!(highlighted_detail(&mut app).left() > preview.center().x);
        }
        app.frame(vec![press(Key::Tab)]);
    }
    app.activate("Apply");
    let mut storage = Storage::default();
    eframe::App::save(&mut app.app, &mut storage);
    let placement = Preferences::load(Some(&storage)).dock_placement;
    assert!(placement.browser == BrowserSide::Right);
    assert!(placement.detail == DetailPlacement::Center);
    assert!(placement.track_headers == super::TrackHeadersSide::Right);
    assert!(placement.clip_panel == crate::editor::ClipPanelSide::Right);
}

#[test]
fn f2112_settings_preview_and_apply_restore_an_explicit_legacy_center_layout() {
    let mut storage = Storage::default();
    eframe::Storage::set_string(
        &mut storage,
        "preferences",
        "(dock_placement:(browser:Right,clip_panel:Right,detail:Center))".into(),
    );
    let mut app = Harness::new(Preferences::load(Some(&storage)));
    app.app.editor_visible = true;
    let center = app.edge(CLIP);
    let right_browser = app.edge(BROWSER);
    assert!(center.right() < right_browser.right());
    app.app.settings.open();
    app.activate("Layout");
    let center_preview = highlighted_detail(&mut app);
    app.activate("Bottom");
    let bottom_preview = highlighted_detail(&mut app);
    assert!(bottom_preview.width() > center_preview.width());
    assert_eq!(bottom_preview.left(), center_preview.left());
    assert_eq!(app.edge(CLIP).right(), app.size.x);
    app.activate("Cancel");
    assert_eq!(app.edge(CLIP), center);

    app.app.settings.open();
    app.activate("Layout");
    app.activate("Bottom");
    app.activate("Apply");
    eframe::App::save(&mut app.app, &mut storage);
    let mut reopened = Harness::new(Preferences::load(Some(&storage)));
    reopened.app.editor_visible = true;
    assert_eq!(reopened.edge(CLIP).x_range(), 0.0..=app.size.x);
    assert_eq!(reopened.edge(BROWSER).center().x, right_browser.center().x);
    assert!(
        reopened.app.settings.current.dock_placement.clip_panel
            == crate::editor::ClipPanelSide::Right
    );
}

#[test]
fn f1992_show_devices_uses_the_bottom_dock_and_keeps_the_inspector_independent() {
    let mut app = Harness::new(Preferences::default());
    app.context
        .data_mut(|d| d.insert_temp(eframe::egui::Id::new("app-menu-test-platform"), true));
    app.activate("Menu");
    app.activate("View");
    app.activate("Show devices");
    let frame = app.frame(Vec::new());
    let mixer = rect(&frame, MIXER).unwrap();
    let close = rect(&frame, "Close dock").unwrap();
    let clip = rect(&frame, "Clip").unwrap();
    assert!(rect(&frame, "Inspector").is_some());
    assert!(mixer.bottom() < close.top());
    assert!(clip.left() < 200.0);
    assert!(rect(&frame, CLIP).is_none());
    app.activate("Clip");
    assert!(rect(&app.frame(Vec::new()), CLIP).is_some());

    app.size = vec2(650.0, 620.0);
    let frame = app.frame(Vec::new());
    let window = Rect::from_min_size(Pos2::ZERO, app.size);
    for control in ["Clip", "Pattern", "Close dock"] {
        assert!(
            window.contains_rect(rect(&frame, control).unwrap()),
            "{control}"
        );
    }
    assert!(rect(&frame, MIXER).is_none());
    app.size = vec2(1440.0, 900.0);
    assert!(rect(&app.frame(Vec::new()), MIXER).is_some());

    app.size = vec2(940.0, 620.0);
    assert!(rect(&app.frame(Vec::new()), MIXER).is_none());
    app.activate("Mixer");
    let frame = app.frame(Vec::new());
    assert!(rect(&frame, MIXER).is_some());
    assert!(rect(&frame, "Pop out").is_some());
    assert!(rect(&frame, CLIP).is_none());
}

#[test]
fn f1376_xl_dock_resizes_without_using_the_clip_height() {
    check_xl_dock(false);
}

#[test]
fn f1376_the_master_xl_dock_resizes_like_a_track() {
    check_xl_dock(true);
}

fn check_xl_dock(master: bool) {
    use ndms_session::{Command, DeviceKind, TrackId};

    const XL: &str = "Reset XL editor height";
    let mut view = Harness::new(Preferences::default());
    // The XL panel keeps at least 180 of its 460 points (DeviceChainView.Xl.cs 29).
    view.size.y = 1340.0;
    view.app.settings.current.dock_sizes.clip = Some(280.0);
    view.app.show_devices_detail();
    if master {
        let arrangement = &mut view.app.workspace.as_mut().unwrap().arrangement;
        arrangement.select_master();
    }
    let large_top = view.edge("Close dock").top();
    assert!(rect(&view.frame(Vec::new()), XL).is_none());

    let session = &mut view.app.workspace.as_mut().unwrap().session;
    let (track, insert) = if master {
        let insert = Command::AppendMasterBuiltinEffect {
            kind: 7,
            preset: None,
        };
        (TrackId::MASTER, insert)
    } else {
        let track = session.track_id(0).unwrap();
        let insert = Command::InsertDevice {
            track,
            kind: DeviceKind::Audio,
            builtin_kind: 7,
            index: 0,
        };
        (track, insert)
    };
    session.apply_manual(session.stamp(), &[insert]).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: 26,
                value: 2.0,
            }],
        )
        .unwrap();

    assert!(view.edge("Close dock").top() < large_top - 100.0);
    let default = view.edge(XL).center();
    view.drag(XL, vec2(0.0, 80.0), vec2(0.0, 1.0));
    let resized = view.edge(XL).center();
    assert!(resized.y > default.y + 70.0, "{default} {resized}");
    view.size.y = 510.0;
    let short = view.edge(XL);
    assert!(short.top() > 0.0 && short.bottom() < view.size.y);
    assert!(view.edge("Close dock").bottom() < view.size.y);
    view.size.y = 1340.0;
    assert_eq!(view.edge(XL).center(), resized);
    assert_eq!(view.app.settings.current.dock_sizes.clip, Some(280.0));

    let workspace = view.app.workspace.as_mut().unwrap();
    workspace.session.undo(workspace.session.stamp()).unwrap();
    let frame = view.frame(Vec::new());
    assert!(rect(&frame, XL).is_none());
    assert_eq!(rect(&frame, "Close dock").unwrap().top(), large_top);
}

fn choose_track_header_side(app: &mut Harness, side: &str) -> Rect {
    let frame = app.frame(Vec::new());
    let tree = frame.platform_output.accesskit_update.unwrap();
    let group = tree
        .nodes
        .iter()
        .find(|(_, node)| {
            node.role() == accesskit::Role::Label && node.value() == Some("Track headers")
        })
        .expect("Track headers row in Layout")
        .0;
    let bounds = tree
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(side) && node.labelled_by().contains(&group))
        .and_then(|(_, node)| node.bounds())
        .expect("side choice labelled by the Track headers row");
    let pointer_at = pos2(
        ((bounds.x0 + bounds.x1) * 0.5) as f32,
        ((bounds.y0 + bounds.y1) * 0.5) as f32,
    );
    app.frame(vec![
        Event::PointerMoved(pointer_at),
        pointer(pointer_at, true),
    ]);
    app.frame(vec![pointer(pointer_at, false)]);
    highlighted_detail(app)
}

#[test]
fn f2112_track_header_draft_moves_both_views_and_only_apply_persists() {
    let mut storage = Storage::default();
    eframe::Storage::set_string(
        &mut storage,
        "preferences",
        "(dock_placement:(browser:Right,clip_panel:Right,detail:Center))".into(),
    );
    let mut app = Harness::new(Preferences::load(Some(&storage)));
    app.app.settings.current.session_grid = crate::settings::SessionGridOrientation::Across;
    let lane = "Keys arrangement lane";
    let slot = "Edit slot on Keys in scene 1";
    assert!(app.edge("Keys").right() <= app.edge(lane).left());
    app.app.view = crate::View::Session;
    assert!(app.edge("Keys").right() <= app.edge(slot).left());
    app.app.view = crate::View::Arrangement;

    app.app.settings.open();
    app.activate("Layout");
    let left_preview = choose_track_header_side(&mut app, "Left");
    let right_preview = choose_track_header_side(&mut app, "Right");
    assert!((left_preview.size() - right_preview.size()).length() < 0.01);
    assert_eq!(left_preview.top(), right_preview.top());
    assert!(left_preview.right() < right_preview.left());
    assert!(app.edge(lane).right() <= app.edge("Keys").left());
    app.app.view = crate::View::Session;
    assert!(app.edge(slot).right() <= app.edge("Keys").left());
    app.activate("Cancel");
    assert!(app.edge("Keys").right() <= app.edge(slot).left());

    app.app.settings.open();
    app.activate("Layout");
    choose_track_header_side(&mut app, "Right");
    eframe::App::save(&mut app.app, &mut storage);
    let mut saved_during_draft = Harness::new(Preferences::load(Some(&storage)));
    assert!(saved_during_draft.edge("Keys").right() <= saved_during_draft.edge(lane).left());

    app.activate("Apply");
    eframe::App::save(&mut app.app, &mut storage);
    let mut reopened = Harness::new(Preferences::load(Some(&storage)));
    assert!(reopened.edge(lane).right() <= reopened.edge("Keys").left());
    reopened.app.view = crate::View::Session;
    assert!(reopened.edge(slot).right() <= reopened.edge("Keys").left());
}

#[test]
fn f0170_view_menu_changes_the_same_preference_as_layout_settings() {
    let mut app = Harness::new(Preferences::default());
    app.app.settings.current.show_menu_bar = true;
    app.app.settings.current.session_grid = crate::settings::SessionGridOrientation::Across;
    app.size = vec2(940.0, 620.0);
    let lane = "Keys arrangement lane";
    let toggle = "Track headers on the right";
    assert!(app.edge("Keys").right() <= app.edge(lane).left());

    app.activate("View");
    app.activate(toggle);
    assert!(app.edge(lane).right() <= app.edge("Keys").left());

    let mut storage = Storage::default();
    eframe::App::save(&mut app.app, &mut storage);
    let mut reopened = Harness::new(Preferences::load(Some(&storage)));
    reopened.app.view = crate::View::Session;
    let slot = "Edit slot on Keys in scene 1";
    assert!(reopened.edge(slot).right() <= reopened.edge("Keys").left());

    reopened.app.settings.open();
    reopened.activate("Layout");
    let tree = reopened
        .frame(Vec::new())
        .platform_output
        .accesskit_update
        .unwrap();
    let (label, _) = tree
        .nodes
        .iter()
        .find(|(_, node)| {
            node.role() == accesskit::Role::Label && node.value() == Some("Track headers")
        })
        .unwrap();
    assert!(tree.nodes.iter().any(|(_, node)| {
        node.label() == Some("Right")
            && node.labelled_by().contains(label)
            && node.toggled() == Some(accesskit::Toggled::True)
    }));

    choose_track_header_side(&mut reopened, "Left");
    reopened.activate("Apply");
    assert!(reopened.edge("Keys").right() <= reopened.edge(slot).left());
    reopened.activate("View");
    let tree = reopened
        .frame(Vec::new())
        .platform_output
        .accesskit_update
        .unwrap();
    let (_, checkbox) = tree
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(toggle))
        .unwrap();
    assert_eq!(checkbox.toggled(), Some(accesskit::Toggled::False));
}

#[test]
fn f1992_session_double_click_opens_clip_detail_and_slot_edits_are_undoable() {
    let mut app = Harness::new(Preferences::default());
    app.app.show_mixer = false;
    app.size.y = 1040.0;
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion": 39,
            "sceneCount": 2,
            "tracks": [{"type": 1, "name": "Keys",
                "midiClips": [{"startBeat": 0, "lengthBeats": 4, "notes": []}],
                "sessionSlots": [
                    {"scene": 0, "name": "Lead", "lengthBeats": 4, "notes": [], "loop": true},
                    {"scene": 1, "name": "Pad", "lengthBeats": 8, "notes": [], "loop": true}
                ]}]
        }))
        .unwrap();
    app.app.workspace = Some(Workspace::new(document, &app.context, false));
    app.app.view = View::Session;
    let mut actions = Vec::new();
    let frame = app.frame(Vec::new());
    let lead = rect(&frame, "Lead · Keys · Scene 1").unwrap().center();
    app.frame_with_actions(
        vec![Event::PointerMoved(lead), pointer(lead, true)],
        &mut actions,
    );
    app.frame_with_actions(vec![pointer(lead, false)], &mut actions);
    assert!(rect(&app.frame(Vec::new()), "Close dock").is_none());
    app.frame_with_actions(vec![pointer(lead, true)], &mut actions);
    app.frame_with_actions(vec![pointer(lead, false)], &mut actions);
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, Action::Studio(_)))
    );
    let frame = app.frame(Vec::new());
    assert!(rect(&frame, "Clip").is_some());
    assert!(paints_tab_text(&frame, "Keys / Lead", Rect::EVERYTHING));
    assert!(rect(&frame, "Piano roll").is_some());

    actions.clear();
    app.activate_with_actions("Add note", &mut actions);
    let edit = actions
        .drain(..)
        .find(|action| matches!(action, Action::PanelCommands(..)))
        .unwrap();
    app.app.dispatch(edit, &app.context);
    let workspace = app.app.workspace.as_ref().unwrap();
    let track = &workspace.session.document().manifest()["tracks"][0];
    assert_eq!(
        track["sessionSlots"][0]["notes"].as_array().unwrap().len(),
        1
    );
    assert_eq!(track["sessionSlots"][1]["notes"], serde_json::json!([]));
    assert_eq!(track["midiClips"][0]["notes"], serde_json::json!([]));
    let frame = app.frame(Vec::new());
    assert!(paints_tab_text(&frame, "Keys / Lead", Rect::EVERYTHING));
    app.app.dispatch(Action::Undo, &app.context);
    assert!(rect(&app.frame(Vec::new()), "Piano roll").is_some());
    let frame = app.frame(Vec::new());
    app.time += 1.0;
    let pad = rect(&frame, "Pad · Keys · Scene 2").unwrap().center();
    app.frame(vec![Event::PointerMoved(pad)]);
    app.frame(vec![pointer(pad, true)]);
    app.frame(vec![pointer(pad, false)]);
    let frame = app.frame(Vec::new());
    assert!(paints_tab_text(&frame, "Keys / Pad", Rect::EVERYTHING));
    assert!(!paints_tab_text(&frame, "Keys / Lead", Rect::EVERYTHING));

    app.activate("Slot settings");
    let frame = app.frame(Vec::new());
    assert!(paints_tab_text(&frame, "Keys · Scene 2", Rect::EVERYTHING));
    assert!(rect(&frame, "Save slot").is_some());
    actions.clear();
    app.activate("Loop clip");
    app.activate_with_actions("Save slot", &mut actions);
    let action = actions
        .into_iter()
        .find(|action| matches!(action, Action::PanelCommands(..)))
        .unwrap();
    app.app.dispatch(action, &app.context);
    let slots = |app: &Harness| {
        app.app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["sessionSlots"]
            .clone()
    };
    assert_eq!(slots(&app)[0]["loop"], true);
    assert_eq!(slots(&app)[1]["loop"], false);
    app.app.dispatch(Action::Undo, &app.context);
    assert_eq!(slots(&app)[1]["loop"], true);
}

#[test]
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
fn f0666_pattern_lights_only_the_playing_slot_at_its_loop_position() {
    use std::time::{Duration, Instant};
    let mut app = Harness::new(Preferences::default());
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion":39,"sceneCount":2,"session":{"launchQuant":0},
            "tracks":[{"type":1,"name":"Keys","instrument":{"kind":0},
                "midiClips":[{"startBeat":0,"lengthBeats":128,"notes":[]}],
                "sessionSlots":[
                    {"scene":1,"lengthBeats":1,"loop":true,"notes":[]},
                    {"scene":0,"lengthBeats":1,"loop":true,"notes":[]}
                ]}]
        }))
        .unwrap();
    app.app.workspace = Some(Workspace::new(document, &app.context, false));
    app.app.view = View::Session;
    app.app.editor_visible = true;
    app.app.devices_detail_visible = false;
    app.app.show_mixer = false;
    app.size.y = 1040.;
    let workspace = app.app.workspace.as_mut().unwrap();
    workspace.editor.select_detail_tab(true);
    let session = &workspace.session;
    let track = session.track_id(0).unwrap();
    let tempo = session.playback_tempo().unwrap();
    let select = |app: &mut Harness, scene| {
        let session = &app.app.workspace.as_ref().unwrap().session;
        app.app.studio.set_session_selection(
            session,
            crate::studio::SessionSelection::Slot { track, scene },
        );
    };
    app.app
        .playback
        .prepare_test_output(&app.context, session, Some(8.))
        .unwrap();
    let wait = |app: &mut Harness, active: bool| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let session = &mut app.app.workspace.as_mut().unwrap().session;
            let p = &mut app.app.playback;
            p.tick(
                &app.context,
                session,
                &tempo,
                128.,
                Default::default(),
                |_| {},
            );
            assert!(p.error.is_none(), "{:?}", p.error);
            if p.studio_ready(session) && p.playing {
                if !active {
                    return 0;
                }
                if let Some(&beat) = p.remote_slot_positions(session).get(&track)
                    && (300..450).contains(&beat)
                    && p.beat > 9.2
                {
                    return beat;
                }
            }
            assert!(
                Instant::now() < deadline,
                "Session launch did not reach the second step"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    select(&mut app, 1);
    let playing = |frame: &FullOutput| {
        let at = rect(frame, "C2 · Source beat 1.250")
            .expect("second step")
            .center();
        frame.shapes.iter().any(|s| matches!(&s.shape, eframe::egui::Shape::Rect(r)
            if r.stroke.color == crate::theme::AMBER && r.stroke.width == 1.5 && r.rect.contains(at)))
    };
    wait(&mut app, false);
    assert!(!playing(&app.frame(vec![])));
    app.app
        .playback
        .studio_action(
            &app.app.workspace.as_ref().unwrap().session,
            crate::studio::StudioPlayback::LaunchSlot { track, scene: 1 },
        )
        .unwrap();
    let beat = wait(&mut app, true);
    assert!(playing(&app.frame(vec![])), "slot at {beat} millibeats");
    select(&mut app, 0);
    assert!(!playing(&app.frame(vec![])));
    select(&mut app, 1);
    assert!(playing(&app.frame(vec![])));
    let cell = rect(&app.frame(vec![]), "C2 · Source beat 1.500")
        .unwrap()
        .center();
    app.click_at(cell);
    for (action, count) in [(None, 1), (Some(Action::Undo), 0), (Some(Action::Redo), 1)] {
        if let Some(action) = action {
            app.app.dispatch(action, &app.context);
        }
        let row = &app.manifest()["tracks"][0];
        assert_eq!(
            row["sessionSlots"][0]["notes"].as_array().unwrap().len(),
            count
        );
        assert_eq!(row["sessionSlots"][1]["notes"], serde_json::json!([]));
        assert_eq!(row["midiClips"][0]["notes"], serde_json::json!([]));
        wait(&mut app, true);
        assert!(playing(&app.frame(vec![])));
    }
    let scale = rect(&app.frame(vec![]), "Scale").unwrap().center();
    app.click_at(scale);
    for (action, enabled) in [
        (None, true),
        (Some(Action::Undo), false),
        (Some(Action::Redo), true),
    ] {
        if let Some(action) = action {
            app.app.dispatch(action, &app.context);
        }
        let session = &app.app.workspace.as_ref().unwrap().session;
        assert_eq!(
            session.pattern_rows(track).unwrap().scale.is_some(),
            enabled
        );
        assert!(
            app.app.playback.studio_ready(session),
            "changing the grid must not rebuild audio"
        );
        wait(&mut app, true);
        assert!(playing(&app.frame(vec![])));
    }
    app.app.playback.stop();
    assert!(!playing(&app.frame(vec![])));
}

#[test]
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
fn f0666_pattern_drag_plays_before_release_and_escape_restores_silence() {
    use std::time::{Duration, Instant};
    for slot in [false, true] {
        let mut app = Harness::new(Preferences::default());
        let document = ndms_project::ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion":39,"sceneCount":2,"session":{"launchQuant":0},
                "tracks":[{"type":1,"name":"Keys","instrument":{"kind":0},
                    "midiClips":[{"startBeat":0,"lengthBeats":128,"notes":[],
                        "loop":{"begin":0,"end":1,"offset":0,"duration":128}}],
                    "sessionSlots":[{"scene":1,"lengthBeats":1,"loop":true,"notes":[]}]
                }]
            }))
            .unwrap();
        app.app.workspace = Some(Workspace::new(document, &app.context, false));
        app.app.editor_visible = true;
        app.app.devices_detail_visible = false;
        app.app.show_mixer = false;
        app.size.y = 1040.;
        let workspace = app.app.workspace.as_mut().unwrap();
        workspace.arrangement.selection.as_mut().unwrap().clip = Some(0);
        workspace.editor.select_detail_tab(true);
        let session = &workspace.session;
        let track = session.track_id(0).unwrap();
        let tempo = session.playback_tempo().unwrap();
        if slot {
            app.app.view = View::Session;
            app.app.studio.set_session_selection(
                session,
                crate::studio::SessionSelection::Slot { track, scene: 1 },
            );
        }
        app.app
            .playback
            .prepare_test_output(&app.context, session, Some(0.))
            .unwrap();
        let tick = |app: &mut Harness| {
            let session = &mut app.app.workspace.as_mut().unwrap().session;
            let p = &mut app.app.playback;
            p.tick(
                &app.context,
                session,
                &tempo,
                128.,
                Default::default(),
                |_| {},
            );
            assert!(p.error.is_none(), "{:?}", p.error);
            p.studio_ready(session) && p.playing
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while !tick(&mut app) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        let session = &app.app.workspace.as_ref().unwrap().session;
        if slot {
            app.app
                .playback
                .studio_action(
                    session,
                    crate::studio::StudioPlayback::LaunchSlot { track, scene: 1 },
                )
                .unwrap();
        }
        let mut capture = app.app.playback.capture_test_master(session);
        let frame = app.frame(vec![]);
        let a = rect(&frame, "C2 · Source beat 1.000").unwrap().center();
        let b = rect(&frame, "C2 · Source beat 1.750").unwrap().center();
        app.frame(vec![Event::PointerMoved(a), pointer(a, true)]);
        app.frame(vec![Event::PointerMoved(b)]);
        let mut read = |app: &mut Harness| {
            assert!(tick(app), "playback stopped during the stroke");
            app.app.typing_input(&app.context);
            assert_eq!(capture.fault(), None);
            let mut frames = [[0.; 2]; 2048];
            let count = capture.read(&mut frames);
            std::thread::sleep(Duration::from_millis(2));
            (
                count,
                frames[..count].iter().flatten().any(|x| x.abs() > 1e-4),
            )
        };
        let deadline = Instant::now() + Duration::from_secs(3);
        while !read(&mut app).1 {
            assert!(
                Instant::now() < deadline,
                "no audio from held stroke, Session = {slot}"
            );
        }
        app.frame(vec![Event::Key {
            key: eframe::egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        app.frame(vec![pointer(b, false)]);
        let w = app.app.workspace.as_ref().unwrap();
        assert!(w.editor.piano_preview(w.session.stamp()).is_none());
        let mut silent = 0;
        let deadline = Instant::now() + Duration::from_secs(4);
        while silent < 32_000 {
            let (count, sounded) = read(&mut app);
            silent = if sounded { 0 } else { silent + count };
            assert!(
                Instant::now() < deadline,
                "preview kept sounding, Session = {slot}"
            );
        }
        assert_eq!(capture.dropped_frames(), 0);
        capture.seal();
        assert!(!app.app.workspace.as_ref().unwrap().session.can_undo());
        app.app.playback.stop();
    }
}

#[test]
fn f0666_session_muted_hits_stay_silent_through_history_and_reopen() {
    use ndms_midi::{MidiEventKind, MidiTimeline};
    use serde_json::json;

    let mut app = Harness::new(Preferences::default());
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"sceneCount":2,"session":{"launchQuant":0},
            "tracks":[{"type":1,"name":"Keys","instrument":{"kind":0},
                "sessionSlots":[{"scene":1,"lengthBeats":4,"loop":true,"notes":[
                    {"pitch":36,"start":0,"length":0.5,"velocity":0.5,"muted":true,
                        "mpe":{"pressure":[0.0,0.5,0.125,0.7]}},
                    {"pitch":40,"start":0,"length":0.5,"velocity":0.8}
                ]}]}]
        }))
        .unwrap();
    app.app.workspace = Some(Workspace::new(document, &app.context, false));
    app.app.view = View::Session;
    app.app.editor_visible = true;
    app.app.devices_detail_visible = false;
    app.app.show_mixer = false;
    app.size.y = 1040.;
    let workspace = app.app.workspace.as_mut().unwrap();
    workspace.editor.select_detail_tab(true);
    let session = &workspace.session;
    let track = session.track_id(0).unwrap();
    let tempo = session.playback_tempo().unwrap();
    app.app.studio.set_session_selection(
        session,
        crate::studio::SessionSelection::Slot { track, scene: 1 },
    );
    let notes = |app: &Harness| app.manifest()["tracks"][0]["sessionSlots"][0]["notes"].clone();
    let before = notes(&app);
    for label in ["C2 · Source beat 2.000", "D2 · Source beat 1.250"] {
        let frame = app.frame(vec![]);
        let cell = rect(&frame, label)
            .unwrap_or_else(|| panic!("missing {label}"))
            .center();
        app.click_at(cell);
    }
    let painted = notes(&app);
    assert_eq!(painted[0], before[0]);
    assert_eq!(painted[1], before[1]);
    for (index, pitch) in [(2, 36), (3, 38)] {
        assert_eq!(painted[index]["pitch"], pitch);
        assert_eq!(painted[index]["muted"], true);
        assert!(painted[index].get("mpe").is_none());
    }
    app.app.dispatch(Action::Undo, &app.context);
    app.app.dispatch(Action::Undo, &app.context);
    assert_eq!(notes(&app), before);
    app.app.dispatch(Action::Redo, &app.context);
    app.app.dispatch(Action::Redo, &app.context);
    assert_eq!(notes(&app), painted);
    let root = tempfile::tempdir().unwrap();
    let saved = ndms_storage::save_as(
        app.app.workspace.as_ref().unwrap().session.document(),
        &root.path().join("pattern-slot.nota"),
    )
    .unwrap();
    let document = ndms_project::ProjectDocument::open(saved.root()).unwrap();
    assert_eq!(
        document.manifest()["tracks"][0]["sessionSlots"][0]["notes"],
        painted
    );
    let timeline = MidiTimeline::prepare(&document, &tempo, 1000.).unwrap();
    let mut player = timeline.new_player();
    player.queue_slot(&timeline, 0, 1).unwrap();
    let mut pitches = Vec::new();
    player
        .process(&timeline, 1800, |event| {
            if let MidiEventKind::NoteOn { pitch, .. } = event.kind {
                pitches.push(pitch);
            }
        })
        .unwrap();
    assert_eq!(pitches, [40]);
}

#[test]
fn f1992_session_clip_detail_has_keyboard_access() {
    let mut app = Harness::new(Preferences::default());
    let workspace = app.app.workspace.as_mut().unwrap();
    let track = workspace.session.track_id(0).unwrap();
    workspace
        .session
        .apply(
            workspace.session.stamp(),
            &[ndms_session::Command::CreateSessionMidiClip {
                track,
                scene: 0,
                length_beats: 4.0,
            }],
        )
        .unwrap();
    app.app.view = View::Session;

    app.activate("MIDI clip · Keys · Scene 1");
    let frame = app.frame(Vec::new());
    assert!(rect(&frame, "Piano roll").is_some());
}

#[test]
fn f1992_session_audio_clip_opens_waveform_and_edits_the_slot() {
    let mut app = Harness::new(Preferences::default());
    app.app.show_mixer = false;
    app.app.view = View::Session;
    let reference = "samples/synthetic.wav";
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion": 39,
            "tracks": [{"type": 0, "name": "Audio",
                "sessionSlots": [{"scene": 0, "name": "Pulse", "lengthBeats": 4,
                    "audio": {"sample": reference, "lengthFrames": 1024, "gain": 1.0}}],
                "audioClips": [{"startBeat": 0, "sample": reference, "lengthFrames": 1024}]}]
        }))
        .unwrap();
    let mut workspace = Workspace::new(document, &app.context, false);
    workspace.assets.waveforms.insert(
        reference.into(),
        Ok(std::sync::Arc::new(crate::song::Waveform::from_audio(
            ndms_media::Audio {
                sample_rate: 48_000,
                frames: vec![[0.25, -0.25]; 1024],
            },
        ))),
    );
    app.app.workspace = Some(workspace);
    app.activate("Pulse · Audio · Scene 1");
    let frame = app.frame(Vec::new());
    assert!(rect(&frame, "Audio waveform").is_some());
    assert!(paints_tab_text(&frame, "Audio / Pulse", Rect::EVERYTHING));
    assert!(rect(&frame, "Pattern").is_none());
    let mut actions = Vec::new();
    if rect(&frame, "Reverse").is_none() {
        app.activate("Playback");
    }
    app.activate_with_actions("Reverse", &mut actions);
    let edit = actions
        .into_iter()
        .find(|action| matches!(action, Action::PanelCommands(..)))
        .unwrap();
    app.app.dispatch(edit, &app.context);
    let workspace = app.app.workspace.as_ref().unwrap();
    let track = &workspace.session.document().manifest()["tracks"][0];
    assert_eq!(track["sessionSlots"][0]["audio"]["reversed"], true);
    assert!(track["audioClips"][0]["reversed"].is_null());
}

fn session_track_selection_fixture() -> Harness {
    let mut app = Harness::new(Preferences::default());
    app.app.view = View::Session;
    app.app.show_mixer = false;
    app.size.y = 1040.0;
    let document = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion": 39,
            "sceneCount": 2,
            "tracks": [
                {"type": 1, "name": "Lead", "sessionSlots": [
                    {"scene": 0, "name": "Verse", "lengthBeats": 4, "notes": []}
                ]},
                {"type": 1, "name": "Bass", "sessionSlots": [
                    {"scene": 0, "name": "Chorus", "lengthBeats": 4, "notes": []}
                ]}
            ]
        }))
        .unwrap();
    app.app.workspace = Some(Workspace::new(document, &app.context, false));
    app
}

#[test]
fn f1992_selecting_another_session_track_clears_the_previous_slot_editor() {
    let mut app = session_track_selection_fixture();
    for control in ["Bass", "Mixer · Bass"] {
        app.app.show_mixer = control.starts_with("Mixer");
        app.activate("Verse · Lead · Scene 1");
        let frame = app.frame(Vec::new());
        assert!(paints_tab_text(&frame, "Lead / Verse", Rect::EVERYTHING));
        let mut actions = Vec::new();
        app.activate_with_actions(control, &mut actions);
        assert!(
            actions
                .iter()
                .any(|action| matches!(action, Action::SelectTrack(_)))
        );
        for action in actions {
            app.app.dispatch(action, &app.context);
        }
        let frame = app.frame(Vec::new());
        assert!(rect(&frame, "Close dock").is_some());
        assert!(rect(&frame, "Add note").is_none());
        assert!(!paints_tab_text(&frame, "Lead / Verse", Rect::EVERYTHING));
    }
}

#[test]
fn f1992_opening_a_session_clip_survives_arming_its_track_before_the_dock_draws() {
    let mut app = session_track_selection_fixture();
    app.app.settings.current.arm_on_select = true;
    app.app.follow_arm_selection(&app.context);
    let mut actions = Vec::new();
    app.activate_with_actions("Chorus · Bass · Scene 1", &mut actions);
    for action in actions {
        app.app.dispatch(action, &app.context);
    }
    app.app.follow_arm_selection(&app.context);
    let workspace = app.app.workspace.as_ref().unwrap();
    let tracks = &workspace.session.document().manifest()["tracks"];
    assert_ne!(tracks[0]["armed"], true);
    assert_eq!(tracks[1]["armed"], true);
    let frame = app.frame(Vec::new());
    assert!(paints_tab_text(&frame, "Bass / Chorus", Rect::EVERYTHING));
    assert!(rect(&frame, "Piano roll").is_some());
}

#[test]
fn f1992_undo_keeps_the_session_clip_selected_with_slot_settings_reopened() {
    let mut app = session_track_selection_fixture();
    app.activate("Verse · Lead · Scene 1");
    app.activate("Slot settings");
    assert!(rect(&app.frame(Vec::new()), "Save slot").is_some());
    app.activate("Close dock");
    assert!(rect(&app.frame(Vec::new()), "Close dock").is_none());
    app.activate("Verse · Lead · Scene 1");
    assert!(rect(&app.frame(Vec::new()), "Save slot").is_some());

    app.activate("Loop clip");
    let mut actions = Vec::new();
    app.activate_with_actions("Save slot", &mut actions);
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, Action::PanelCommands(..)))
    );
    for action in actions {
        app.app.dispatch(action, &app.context);
    }
    let workspace = app.app.workspace.as_ref().unwrap();
    let slot = &workspace.session.document().manifest()["tracks"][0]["sessionSlots"][0];
    assert_eq!(slot["loop"], false);

    app.app.dispatch(Action::Undo, &app.context);
    let frame = app.frame(Vec::new());
    assert!(paints_tab_text(&frame, "Lead · Scene 1", Rect::EVERYTHING));
    assert!(rect(&frame, "Save slot").is_some());
    let workspace = app.app.workspace.as_ref().unwrap();
    let slot = &workspace.session.document().manifest()["tracks"][0]["sessionSlots"][0];
    assert_ne!(slot["loop"], false);
}

#[test]
fn f1992_slot_properties_stay_editable_after_their_track_is_auto_armed() {
    let mut app = session_track_selection_fixture();
    app.app.settings.current.arm_on_select = true;
    app.app.follow_arm_selection(&app.context);
    let mut actions = Vec::new();
    app.activate_with_actions("Edit slot on Bass in scene 1", &mut actions);
    for action in actions {
        app.app.dispatch(action, &app.context);
    }
    app.app.follow_arm_selection(&app.context);
    let workspace = app.app.workspace.as_ref().unwrap();
    assert_eq!(
        workspace.session.document().manifest()["tracks"][1]["armed"],
        true
    );
    let track = workspace.session.track_id(1).unwrap();
    let stamp = workspace.session.stamp();
    let save_is_enabled = |app: &mut Harness| {
        !app.frame(Vec::new())
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find(|(_, node)| node.label() == Some("Save slot"))
            .unwrap()
            .1
            .is_disabled()
    };
    assert!(save_is_enabled(&mut app));
    app.app.dispatch(
        Action::PanelCommands(
            stamp,
            vec![ndms_session::Command::SetSessionSlotLength {
                track,
                scene: 0,
                length_beats: 8.0,
            }],
        ),
        &app.context,
    );
    assert!(!save_is_enabled(&mut app));
}

#[test]
fn mixer_toolbar_closes_and_restores_the_same_dock_without_a_project_edit() {
    let mut view = Harness::new(Preferences::default());
    view.app.settings.current.dock_sizes.mixer = Some(331.);
    view.size.x = 465.;
    view.app.browser_visible = false;
    let frame = view.frame(vec![]);
    let close = rect(&frame, "Hide mixer").unwrap();
    let pop = rect(&frame, "Pop out").unwrap();
    let edge = view.edge(MIXER);
    assert!(pop.right() < close.left() && close.right() < view.size.x);
    assert!(frame.shapes.iter().any(|s| matches!(s.shape,
        eframe::egui::Shape::LineSegment { points: [a, b], stroke }
        if a.y == b.y && a.y > close.bottom() && a.y < close.bottom() + 12.
        && b.x - a.x >= view.size.x - 30. && stroke.width == 1.)));
    let pos = close.center();
    view.frame(vec![Event::PointerMoved(pos), pointer(pos, true)]);
    view.frame(vec![pointer(pos, false)]);
    assert!(rect(&view.frame(vec![]), MIXER).is_none());
    let mut storage = Storage::default();
    eframe::App::save(&mut view.app, &mut storage);
    let restored = Desktop::initialize_preferences(
        &view.context,
        None,
        Preferences::load(Some(&storage)),
        Some(&storage),
    );
    assert!(!restored.show_mixer && !restored.detached);
    view.size.x = 1440.;
    view.activate("Mixer");
    assert_eq!(view.edge(MIXER).center().y, edge.center().y);
    assert!(!view.app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn a_hidden_floating_mixer_reopens_floating_after_preferences_are_reloaded() {
    let mut view = Harness::new(Preferences::default());
    view.activate("Pop out");
    let mut storage = Storage::default();
    for shown in [true, false, true] {
        if view.app.show_mixer != shown {
            view.activate("Mixer");
        }
        eframe::App::save(&mut view.app, &mut storage);
        let mut restored = Desktop::initialize_preferences(
            &view.context,
            None,
            Preferences::load(Some(&storage)),
            Some(&storage),
        );
        restored.workspace = view.app.workspace.take();
        view.app = restored;
        let output = view.frame(vec![]);
        assert!(rect(&output, MIXER).is_none());
        assert_eq!(rect(&output, "Dock mixer").is_some(), shown);
    }
    view.activate("Dock mixer");
    assert!(rect(&view.frame(vec![]), MIXER).is_some());
}

#[test]
fn mixer_refits_to_the_visible_strips_and_preserves_the_saved_size_across_zoom() {
    let mut view = Harness::new(Preferences::default());
    view.app.browser_visible = false;
    view.app.show_inspector = false;
    view.app.settings.current.dock_sizes.mixer = Some(70.);
    let top = |view: &mut Harness| {
        view.frame(vec![]);
        view.edge(MIXER).center().y
    };
    let regular = top(&mut view);
    let frame = view.frame(vec![]);
    let bottom = view.size.y - 31.;
    for label in ["Mute Keys", "Compact", "MIDI routes"] {
        let bounds = rect(&frame, label).unwrap();
        assert!(
            bounds.bottom() <= bottom && bounds.top() > regular,
            "{label} at {bounds:?}, {regular}..{bottom}"
        );
    }
    view.activate("Stereo Map");
    let map = top(&mut view);
    assert!((regular - map - 16.).abs() < 1., "{map} vs {regular}");
    view.activate("Strips");
    assert_eq!(top(&mut view), regular);
    view.activate("Mixer Devices");
    let pinned = top(&mut view);
    assert_eq!(
        pinned, regular,
        "pinned devices scroll within the strip row"
    );
    assert!(rect(&view.frame(vec![]), "Add device to Keys").is_some());
    view.activate("Mixer Devices");
    assert_eq!(top(&mut view), regular);
    view.app.settings.current.dock_sizes.mixer = None;
    view.activate("Mixer Devices");
    let full = top(&mut view);
    view.activate("Compact");
    let compact = top(&mut view);
    assert!(compact > full);
    view.app.settings.current.dock_sizes.mixer = Some(70.);
    view.context.set_zoom_factor(1.25);
    let _ = top(&mut view);
    let zoomed = view.frame(vec![]);
    let routes = rect(&zoomed, "MIDI routes").unwrap();
    assert!(routes.bottom() <= (view.size.y - 31.) * zoomed.pixels_per_point);
    assert_eq!(view.app.settings.current.dock_sizes.mixer, Some(70.));
    assert!(!view.app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn oversized_mixer_height_is_fitted_temporarily_and_reset_restores_the_natural_height() {
    let mut view = Harness::new(Preferences::default());
    view.app.browser_visible = false;
    let natural = view.edge(MIXER);
    view.app.settings.current.dock_sizes.mixer = Some(680.);
    let capped = view.edge(MIXER);
    assert!(capped.top() > 300. && capped.bottom() < natural.top());
    view.size = vec2(670., 460.);
    let frame = view.frame(vec![]);
    assert!(rect(&frame, "Hide mixer").is_some());
    assert_eq!(view.app.settings.current.dock_sizes.mixer, Some(680.));
    view.size = vec2(1440., 1300.);
    assert!((view.size.y - 31. - view.edge(MIXER).center().y - 680.).abs() < 1.);
    view.size.y = 900.;
    view.reset(MIXER, Vec2::ZERO);
    assert_eq!(view.edge(MIXER), natural);
    assert_eq!(view.app.settings.current.dock_sizes.mixer, None);
}

#[test]
fn mixer_window_limit_includes_the_visible_detail_and_resets_on_close() {
    use eframe::egui::{ViewportCommand, ViewportId};
    let mut view = Harness::new(Preferences::default());
    view.app.editor_visible = true;
    let limit = |frame: &FullOutput| {
        frame.viewport_output[&ViewportId::ROOT]
            .commands
            .iter()
            .rev()
            .find_map(|command| {
                if let ViewportCommand::MinInnerSize(size) = command {
                    Some(*size)
                } else {
                    None
                }
            })
    };
    let expanded = limit(&view.frame(vec![])).unwrap();
    assert_eq!(expanded.x, 940.);
    assert!(expanded.y > 620.);
    assert!(limit(&view.frame(vec![])).is_none());
    view.size.y = 780.;
    let small = view.frame(vec![]);
    let clip = rect(&small, CLIP).unwrap().center().y;
    let mixer = rect(&small, MIXER).unwrap().center().y;
    // The piano roll keeps its 300 points (MainWindow.Detail.cs 148 and 1742-1769).
    assert!(clip > mixer && view.size.y - 31. - clip >= 300.);
    assert_eq!(view.app.settings.current.dock_sizes.clip, None);
    view.context.set_zoom_factor(1.25);
    let zoomed = view.frame(vec![]);
    assert!(limit(&zoomed).is_some_and(|size| size.y > 620.));
    view.activate("Hide mixer");
    assert_eq!(limit(&view.frame(vec![])), Some(vec2(940., 620.)));
}

#[test]
fn footer_wraps_inside_a_narrow_mixer_and_invalid_saved_heights_use_the_default() {
    let mut view = Harness::new(Preferences::default());
    view.app.browser_visible = false;
    let natural = view.edge(MIXER);
    for height in [-20., 0., f32::INFINITY, f32::NAN] {
        view.app.settings.current.dock_sizes.mixer = Some(height);
        assert_eq!(view.edge(MIXER), natural);
        assert!(view.app.settings.current.dock_sizes.mixer.is_none());
    }
    view.app.settings.current.dock_sizes.mixer = Some(80.);
    let wide = view.edge(MIXER);
    view.size.x = 410.;
    let narrow = view.edge(MIXER);
    assert!(narrow.top() < wide.top());
    let frame = view.frame(vec![]);
    let compact = rect(&frame, "Compact").unwrap();
    let routes = rect(&frame, "MIDI routes").unwrap();
    assert!(routes.top() > compact.bottom());
    assert!(routes.bottom() <= view.size.y - 31. && routes.right() <= view.size.x);
    assert!(rect(&frame, "Hide mixer").unwrap().right() <= view.size.x);
    view.size.x = 1440.;
    assert_eq!(view.edge(MIXER), wide);
    assert_eq!(view.app.settings.current.dock_sizes.mixer, Some(80.));
}

#[test]
fn a_short_window_can_shrink_the_mixer_scroll_to_the_last_track_and_close_the_dock() {
    use crate::settings::SessionGridOrientation;
    use crate::studio::SessionSelection;
    use eframe::egui::MouseWheelUnit;
    use serde_json::json;

    for page in [View::Arrangement, View::Session] {
        let mut view = Harness::new(Preferences::default());
        view.size = vec2(1280., 810.);
        view.app.browser_visible = false;
        view.app.view = page;
        view.app.settings.current.session_grid = SessionGridOrientation::Across;
        view.app.settings.current.dock_sizes.mixer = Some(370.);
        let tracks: Vec<_> = (1..=10)
            .map(|n| {
                json!({
                    "type":1, "name":format!("Channel {n}"),
                    "midiClips":[{"startBeat":1, "lengthBeats":4, "name":format!("Phrase {n}")}]
                })
            })
            .collect();
        let doc = ndms_project::ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39, "tracks":tracks}))
            .unwrap();
        let workspace = Workspace::new(doc, &view.context, false);
        let last_track = workspace.session.track_id(9).unwrap();
        let original = workspace.session.document().manifest().clone();
        view.app.workspace = Some(workspace);
        let tall = view.edge(MIXER);
        view.drag(MIXER, vec2(0., 140.), vec2(0., 1.));
        let short = view.edge(MIXER);
        assert!(short.top() > tall.bottom());
        let (first, last) = if page == View::Arrangement {
            ("Phrase 1", "Phrase 10")
        } else {
            (
                "Edit slot on Channel 1 in scene 2",
                "Edit slot on Channel 10 in scene 2",
            )
        };
        let initial = view.frame(vec![]);
        assert!(rect(&initial, last).is_none_or(|row| row.top() >= short.top()));
        let at = rect(&initial, first).unwrap().center();
        assert!(at.y < short.top(), "{first} at {at:?}, mixer {short:?}");
        view.frame(vec![
            Event::PointerMoved(at),
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: vec2(0., -2400.),
                modifiers: Modifiers::NONE,
            },
        ]);
        for _ in 0..10 {
            view.frame(vec![]);
        }
        let target =
            rect(&view.frame(vec![]), last).unwrap_or_else(|| panic!("could not scroll to {last}"));
        assert!(
            target.bottom() <= short.top(),
            "{last} at {target:?}, mixer {short:?}"
        );
        let at = target.center();
        for pressed in [true, false] {
            let mut actions = vec![];
            view.frame_with_actions(
                vec![Event::PointerMoved(at), pointer(at, pressed)],
                &mut actions,
            );
            for action in actions {
                view.app.dispatch(action, &view.context);
            }
        }
        let workspace = view.app.workspace.as_ref().unwrap();
        if page == View::Arrangement {
            let selected = workspace.arrangement.selection.unwrap();
            assert_eq!(selected.track, last_track);
            assert_eq!(selected.clip, Some(0));
        } else {
            assert!(matches!(
                view.app.studio.session_selection(&workspace.session),
                Some(SessionSelection::Slot { track, scene: 1 }) if track == last_track
            ));
        }
        assert_eq!(workspace.session.document().manifest(), &original);
        assert!(!workspace.session.can_undo());
        view.activate("Hide mixer");
        assert!(rect(&view.frame(vec![]), MIXER).is_none());
    }
}

#[test]
fn embedded_mixer_keeps_its_footer_inside_the_resized_window() {
    let mut view = Harness::new(Preferences::default());
    assert!(view.context.embed_viewports());
    view.activate("Pop out");
    let window = |view: &Harness| {
        view.context
            .memory(|memory| memory.area_rect(eframe::egui::Id::new("Mixer")).unwrap())
    };
    for _ in 0..4 {
        view.frame(vec![]);
    }
    let resize = |view: &mut Harness, dy| {
        let start = window(view).center_bottom() - vec2(0., 1.);
        view.frame(vec![Event::PointerMoved(start), pointer(start, true)]);
        let end = start + vec2(0., dy);
        view.frame(vec![Event::PointerMoved(end)]);
        view.frame(vec![pointer(end, false)]);
    };
    resize(&mut view, 120.);
    let expanded = window(&view);
    resize(&mut view, -240.);
    assert!(window(&view).height() < expanded.height());
    for mode in ["Stereo Map", "Strips"] {
        view.activate(mode);
        view.frame(vec![]);
        let output = view.frame(vec![]);
        let bounds = window(&view);
        for label in ["Dock mixer", "Compact", "MIDI routes"] {
            let control = rect(&output, label).unwrap();
            assert!(
                bounds.contains_rect(control),
                "{label} {control:?} in {bounds:?}"
            );
        }
    }
    view.activate("Dock mixer");
    assert!(rect(&view.frame(vec![]), MIXER).is_some());
}

/// Nota never makes the Mixer shorter than its strips and footer: MainWindow.Mixer.cs:196, 210
/// for the dock and FitHeightLimits for the window.
#[test]
fn every_short_mixer_height_keeps_the_whole_footer_painted() {
    let footer = ["Compact", "Stereo", "Balance", "Devices", "MIDI routes"];
    let mut view = Harness::new(Preferences::default());
    for height in [
        None,
        Some(220.),
        Some(250.),
        Some(270.),
        Some(280.),
        Some(310.),
    ] {
        view.app.settings.current.dock_sizes.mixer = height;
        // Each frame applies the heights that the frame before it measured.
        for _ in 0..4 {
            view.frame(vec![]);
        }
        let below = Rect::everything_below(view.edge(MIXER).bottom());
        let output = view.frame(vec![]);
        for label in footer {
            painted_in(&output, below, label);
        }
    }

    view.activate("Pop out");
    for _ in 0..4 {
        view.frame(vec![]);
    }
    let window = |view: &Harness| {
        let area = eframe::egui::Id::new("Mixer");
        view.context
            .memory(|memory| memory.area_rect(area).unwrap())
    };
    let start = window(&view).center_bottom() - vec2(0., 1.);
    let end = pos2(start.x, window(&view).top() + 252.);
    view.frame(vec![Event::PointerMoved(start), pointer(start, true)]);
    view.frame(vec![Event::PointerMoved(end)]);
    view.frame(vec![pointer(end, false)]);
    view.frame(vec![]);
    let output = view.frame(vec![]);
    for label in footer {
        painted_in(&output, window(&view), label);
    }
}

#[track_caller]
fn painted_text(output: &FullOutput, label: &str) -> Rect {
    painted_in(output, Rect::EVERYTHING, label)
}

#[track_caller]
fn painted_in(output: &FullOutput, area: Rect, label: &str) -> Rect {
    let mut hidden = Vec::new();
    for shape in &output.shapes {
        if let eframe::egui::Shape::Text(text) = &shape.shape
            && text.galley.text() == label
        {
            let bounds = text.visual_bounding_rect();
            let visible = shape.clip_rect.intersect(area);
            if !text.galley.elided && visible.contains_rect(bounds) {
                return bounds;
            }
            hidden.push((bounds, visible, text.galley.elided));
        }
    }
    panic!("missing or clipped {label}: {hidden:?}");
}

#[test]
fn short_dock_keeps_files_instruments_and_record_input_above_the_mixer() {
    for size in [
        vec2(940., 640.),
        vec2(1100., 650.),
        vec2(1280., 720.),
        vec2(1280., 810.),
    ] {
        let mut view = Harness::new(Preferences::default());
        view.size = size;
        view.app.show_inspector = false;
        view.app.browser = crate::browser::BrowserState::synthetic_preview();
        let doc = ndms_project::ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion":39,"tracks":[{"type":0,"name":"Mic"}]
            }))
            .unwrap();
        view.app.workspace = Some(Workspace::new(doc, &view.context, false));
        let files = view.frame(vec![]);
        let edge = rect(&files, MIXER).unwrap();
        assert!(painted_text(&files, "Kick.wav").bottom() < edge.top());
        view.activate("Instruments");
        let instruments = view.frame(vec![]);
        assert!(painted_text(&instruments, "Aurora").bottom() < edge.top());
        let search = painted_text(&instruments, "Search devices").center();
        view.frame(vec![Event::PointerMoved(search), pointer(search, true)]);
        view.frame(vec![pointer(search, false)]);
        let filtered = view.frame(vec![Event::Text("bass".into())]);
        assert!(painted_text(&filtered, "Bass").bottom() < edge.top());
        view.activate("Track inspector");
        let inspector = view.frame(vec![]);
        assert!(painted_text(&inspector, "Record input").bottom() < edge.top());
        assert_eq!(rect(&inspector, MIXER), Some(edge));
        assert_eq!(view.app.settings.current.dock_sizes.mixer, None);
    }
}

/// The rows keep 58 points above the mixer and scroll as far as the last scene
/// (SessionView.cs:40, SessionView.Axis.cs:99, 111).
#[test]
fn short_dock_scrolls_to_the_eighth_scene_and_leaves_it_editable() {
    use crate::studio::SessionSelection;
    for size in [vec2(1280., 810.), vec2(1366., 900.), vec2(1440., 1000.)] {
        let mut view = Harness::new(Preferences::default());
        view.size = size;
        view.app.browser_visible = false;
        view.app.view = View::Session;
        let frame = view.frame(vec![]);
        let edge = rect(&frame, MIXER).unwrap();
        let row = rect(&frame, "Edit slot on Keys in scene 1").unwrap();
        for scene in 1..=8 {
            let frame = view.frame(vec![]);
            assert!(painted_text(&frame, &format!("Scene {scene}")).bottom() < edge.top());
            view.frame(vec![
                Event::PointerMoved(row.center()),
                Event::MouseWheel {
                    unit: eframe::egui::MouseWheelUnit::Point,
                    delta: vec2(0., -61.),
                    modifiers: Modifiers::NONE,
                },
            ]);
            for _ in 0..15 {
                view.frame(vec![]);
            }
        }
        // The tooltip of the resting pointer closes, as it does while a pointer moves on.
        view.frame(vec![Event::PointerGone]);
        let frame = view.frame(vec![]);
        let edit = rect(&frame, "Edit slot on Keys in scene 8").unwrap();
        assert!(edit.bottom() <= edge.top(), "{size:?} {edit:?} {edge:?}");
        if size.y == 1000. {
            let footer = painted_text(&frame, "MIDI routes");
            assert!(footer.top() > edge.bottom() && footer.bottom() < size.y - 31.);
        }
        view.click_at(edit.center());
        let session = &view.app.workspace.as_ref().unwrap().session;
        assert!(matches!(
            view.app.studio.session_selection(session),
            Some(SessionSelection::Slot { scene: 7, .. })
        ));
        assert!(!session.can_undo());
    }
}

#[test]
fn short_dock_drag_follows_the_pointer_and_reset_restores_automatic_sizing() {
    let mut view = Harness::new(Preferences::default());
    view.size = vec2(1280., 650.);
    view.app.show_inspector = false;
    let automatic = view.edge(MIXER);
    view.drag(MIXER, vec2(0., -48.), Vec2::ZERO);
    let dragged = view.edge(MIXER);
    assert!((automatic.top() - dragged.top() - 48.).abs() < 1.);
    let mut storage = Storage::default();
    eframe::App::save(&mut view.app, &mut storage);
    let mut reopened = Harness::new(Preferences::load(Some(&storage)));
    reopened.app.show_inspector = false;
    reopened.size = view.size;
    assert_eq!(reopened.edge(MIXER), dragged);
    reopened.activate("Hide mixer");
    assert!(rect(&reopened.frame(vec![]), MIXER).is_none());
    reopened.activate("Mixer");
    assert_eq!(reopened.edge(MIXER), dragged);
    reopened.reset(MIXER, Vec2::ZERO);
    assert_eq!(reopened.edge(MIXER), automatic);
    assert!(reopened.app.settings.current.dock_sizes.mixer.is_none());
}

#[test]
fn short_dock_scroll_reaches_the_pan_law_and_resizing_preserves_undo_and_redo() {
    use eframe::egui::MouseWheelUnit;

    let mut view = Harness::new(Preferences::default());
    view.size = vec2(940., 640.);
    let original = view.manifest().clone();
    let frame = view.frame(vec![]);
    let edge = rect(&frame, MIXER).unwrap();
    let header = rect(&frame, "Hide mixer").unwrap();
    let at = pos2(edge.center().x, header.bottom() + 24.);
    view.frame(vec![
        Event::PointerMoved(at),
        Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: vec2(0., -600.),
            modifiers: Modifiers::NONE,
        },
    ]);
    for _ in 0..10 {
        view.frame(vec![]);
    }
    let frame = view.frame(vec![]);
    assert_eq!(rect(&frame, "Hide mixer"), Some(header));
    let stereo = painted_text(&frame, "Stereo");
    assert!(stereo.top() > header.bottom() && stereo.bottom() < view.size.y - 31.);
    view.click_at(stereo.center());
    let edited = view.manifest().clone();
    assert_eq!(edited["mixer"]["panLaw"], "stereo");
    view.activate("Hide mixer");
    view.app.dispatch(Action::Undo, &view.context);
    assert_eq!(view.manifest(), &original);
    view.activate("Mixer");
    assert_eq!(view.edge(MIXER), edge);
    view.drag(MIXER, vec2(0., -36.), vec2(0., -3.));
    assert!(view.edge(MIXER).bottom() < edge.top());
    view.app.dispatch(Action::Redo, &view.context);
    assert_eq!(view.manifest(), &edited);
}

#[test]
fn every_saved_dock_height_paints_the_mixer_footer() {
    let mut view = Harness::new(Preferences::default());
    view.app.browser_visible = false;
    view.app.show_inspector = false;
    view.frame(vec![]);
    for mode in ["Strips", "Stereo Map"] {
        view.activate(mode);
        for height in (200..=320).step_by(10) {
            view.app.settings.current.dock_sizes.mixer = Some(height as f32);
            for _ in 0..3 {
                view.frame(vec![]);
            }
            let frame = view.frame(vec![]);
            let edge = rect(&frame, MIXER).unwrap();
            let dock = Rect::from_min_max(edge.left_bottom(), pos2(view.size.x, view.size.y - 31.));
            for label in ["Compact", "Stereo", "Devices", "MIDI routes"] {
                let painted = frame.shapes.iter().any(|shape| {
                    matches!(&shape.shape, eframe::egui::Shape::Text(text)
                        if text.galley.text() == label
                            && shape.clip_rect.intersect(dock)
                                .contains_rect(text.visual_bounding_rect()))
                });
                assert!(painted, "{mode} {height}px: {label} is not inside {dock:?}");
            }
        }
    }
}

#[test]
fn f0383_map_compact_and_routes_restore_from_egui_memory() {
    let mut view = Harness::new(Preferences::default());
    view.activate("Compact");
    view.activate("Stereo Map");
    view.activate("MIDI routes");
    let mut storage = Storage::default();
    view.context
        .memory(|memory| eframe::set_value(&mut storage, "egui", memory));
    let mut restored = Harness::new(Preferences::default());
    let saved: eframe::egui::Memory = eframe::get_value(&storage, "egui").unwrap();
    restored.context.data_mut(|data| *data = saved.data);
    restored.frame(vec![]);
    let frame = restored.frame(vec![]);
    for name in ["Stereo Map · Keys", "MIDI route for Keys"] {
        assert!(rect(&frame, name).is_some(), "{name}");
    }
    let compact = frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Compact"))
        .unwrap();
    assert_eq!(compact.1.toggled(), Some(accesskit::Toggled::True));
}

#[test]
fn f2011_the_browser_opens_at_the_pinned_width_and_narrows_to_its_minimum() {
    // BodyLayout.cs 25-26 and 146.
    let mut view = Harness::new(Preferences::default());
    assert_eq!(view.edge(BROWSER).center().x, 344.);
    view.drag(BROWSER, vec2(-300., 0.), vec2(-1., 0.));
    assert_eq!(view.edge(BROWSER).center().x, 160.);
    view.reset(BROWSER, vec2(-1., 0.));
    assert_eq!(view.edge(BROWSER).center().x, 344.);
    view.app.settings.current.dock_placement.browser = BrowserSide::Right;
    assert_eq!(view.edge(BROWSER).center().x, view.size.x - 344.);
    view.drag(BROWSER, vec2(300., 0.), vec2(1., 0.));
    assert_eq!(view.edge(BROWSER).center().x, view.size.x - 160.);
}

#[test]
fn f2011_the_midi_editor_keeps_more_room_than_the_other_tabs() {
    // MainWindow.Detail.cs 148: 300 for the piano roll and 120 for every other content.
    let mut view = Harness::new(Preferences::default());
    view.app.show_mixer = false;
    view.app.editor_visible = true;
    let height = |view: &mut Harness| view.size.y - 31. - view.edge(CLIP).center().y;
    view.activate("Pattern");
    view.drag(CLIP, vec2(0., 600.), vec2(0., 1.));
    assert_eq!(height(&mut view), 120.);
    view.activate("Clip");
    assert_eq!(height(&mut view), 300.);
    view.activate("Pattern");
    assert_eq!(height(&mut view), 120., "the chosen height is kept");
    view.activate("Clip");
    view.drag(CLIP, vec2(0., 600.), vec2(0., 1.));
    assert_eq!(height(&mut view), 300.);
}
