// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{Event, FullOutput, Key, Modifiers, Pos2, RawInput, accesskit};
use ndms_project::ProjectDocument;
use ndms_session::TrackKind;
use serde_json::json;
use std::time::Instant;

use super::*;
use crate::{Desktop, Workspace};

struct DesktopBrowser {
    ctx: Context,
    app: Desktop,
    time: f64,
}

impl DesktopBrowser {
    fn new(document: ProjectDocument) -> Self {
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        let mut app = Desktop::empty(None, Vec::new());
        app.browser_visible = true;
        app.show_mixer = true;
        app.show_inspector = false;
        app.settings.current.dock_sizes = serde_json::from_value(json!({"mixer": 500.0})).unwrap();
        app.workspace = Some(Workspace::new(document, &ctx, false));
        Self {
            ctx,
            app,
            time: 0.0,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.time += 0.25;
        self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(940.0, 620.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            },
            |ctx| {
                let mut actions = Vec::new();
                self.app.shortcuts(ctx, &mut actions);
                self.app.draw(ctx, &mut actions);
                for action in actions {
                    self.app.dispatch(action, ctx);
                }
            },
        )
    }

    fn click(&mut self, text: &str) -> FullOutput {
        let output = self.frame(vec![]);
        let pos = visible_text(&output, text).unwrap_or_else(|| panic!("Missing visible {text}"));
        self.frame(vec![Event::PointerMoved(pos), pointer(pos, true)]);
        self.frame(vec![pointer(pos, false)]);
        self.frame(vec![])
    }

    fn tab(&mut self, text: &str) -> FullOutput {
        let mut output = self.frame(vec![]);
        if visible_text(&output, text).is_none() {
            let rail = visible_text(&output, "Files").expect("visible Files rail tab");
            for _ in 0..16 {
                output = self.frame(vec![Event::PointerMoved(rail), scroll(-24.0)]);
                if visible_text(&output, text).is_some() {
                    break;
                }
            }
        }
        self.click(text)
    }

    fn query(&mut self, field: &str, text: &str) -> FullOutput {
        self.click(field);
        self.frame(vec![Event::Text(text.into())])
    }

    fn clear_query(&mut self) -> FullOutput {
        self.frame(vec![
            key(Key::A, Modifiers::COMMAND),
            key(Key::Backspace, Modifiers::NONE),
        ])
    }

    fn wait_for(&mut self, text: &str) -> FullOutput {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let output = self.frame(vec![]);
            if visible_text(&output, text).is_some() {
                return output;
            }
            assert!(Instant::now() < deadline, "Missing visible {text}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

fn visible_text(output: &FullOutput, text: &str) -> Option<Pos2> {
    visible_text_where(output, text, |_| true)
}

fn visible_text_where(
    output: &FullOutput,
    text: &str,
    matches: impl Fn(Pos2) -> bool,
) -> Option<Pos2> {
    fn find(
        shape: &egui::Shape,
        clip: Rect,
        text: &str,
        matches: &impl Fn(Pos2) -> bool,
    ) -> Option<Pos2> {
        match shape {
            egui::Shape::Text(shape) if shape.galley.text() == text && !shape.galley.elided => {
                let center = shape.visual_bounding_rect().center();
                (clip.contains(center) && matches(center)).then_some(center)
            }
            egui::Shape::Vec(group) => group
                .iter()
                .find_map(|shape| find(shape, clip, text, matches)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|shape| find(&shape.shape, shape.clip_rect, text, &matches))
}

fn node_description(output: &FullOutput, value: &str, description: &str) -> bool {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .any(|(_, node)| node.value() == Some(value) && node.description() == Some(description))
}

fn assert_count(output: &FullOutput, query: &str, count: &str, description: &str, status: &str) {
    let field =
        visible_text(output, query).unwrap_or_else(|| panic!("Missing search text {query}"));
    let badge = visible_text_where(output, count, |badge| {
        badge.x > field.x && (badge.y - field.y).abs() < 3.0
    })
    .unwrap_or_else(|| panic!("Missing count {count} beside {query} at {field:?}"));
    assert!(node_description(output, count, description));
    let line = visible_text(output, status).unwrap_or_else(|| panic!("Missing status {status}"));
    assert!(line.y > badge.y);
    let mixer_edge = output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Reset mixer height"))
        .and_then(|(_, node)| node.bounds())
        .expect("full-width mixer resize edge");
    assert!(mixer_edge.x1 - mixer_edge.x0 > 900.0);
    assert!(
        line.y < mixer_edge.y0 as f32,
        "{line:?} overlaps {mixer_edge:?}"
    );
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn scroll(y: f32) -> Event {
    Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, y),
        modifiers: Modifiers::NONE,
    }
}

fn pointer(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn pending_scan_cannot_be_mistaken_for_a_finished_empty_library() {
    let mut ui = DesktopBrowser::new(ProjectDocument::new());
    let (_pending, scan) = mpsc::channel();
    ui.app
        .browser
        .scans
        .push((PathBuf::from("synthetic"), scan));
    let scanning = ui.frame(vec![]);
    assert!(visible_text(&scanning, "Scanning folders…  0 files").is_some());
    assert!(visible_text(&scanning, "0 files").is_none());
    ui.app.browser.scans.clear();
    assert!(visible_text(&ui.frame(vec![]), "0 files").is_some());
}

#[test]
fn files_count_visible_tree_rows_and_keep_keyboard_and_pointer_results_reachable() {
    let mut ui = DesktopBrowser::new(ProjectDocument::new());
    let output = ui.frame(vec![]);
    assert_count(
        &output,
        "Search files and tags",
        "1",
        "Matching files and folders",
        "0 files",
    );
    assert!(visible_text(&output, "Nota Kits").is_some());
    assert!(node_description(
        &output,
        "No local folders",
        "Choose Add folder to browse a local folder containing audio or MIDI files."
    ));

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("Fixture");
    let empty = root.join("Empty");
    fs::create_dir_all(&empty).unwrap();
    ui.app.browser.preferences.roots.push(root.clone());
    ui.app
        .browser
        .scanned_directories
        .insert(root.clone(), vec![empty]);
    ui.app.browser.preferences.sample_player.auto = false;
    for index in 0..12 {
        ui.app.browser.library.push(Entry::new(
            root.join(format!("Loop {index:02}.wav")),
            "Synthetic audio".into(),
        ));
    }
    ui.app.browser.rebuild_files();
    let output = ui.frame(vec![]);
    assert_count(
        &output,
        "Search files and tags",
        "2",
        "Matching files and folders",
        "0 files",
    );
    let output = ui.query("Search files and tags", "Loop");
    assert_count(
        &output,
        "Loop",
        "13",
        "Matching files and folders",
        "12 files",
    );
    assert!(visible_text(&output, "Loop 00.wav").is_some());
    let list = visible_text(&output, "Loop 00.wav").unwrap();
    ui.frame(vec![Event::PointerMoved(list), scroll(-1000.0)]);
    for _ in 0..8 {
        ui.frame(vec![]);
    }
    let scrolled = ui.frame(vec![]);
    assert!(visible_text(&scrolled, "Loop 00.wav").is_none());
    assert!(visible_text(&scrolled, "Loop 11.wav").is_some());
    ui.click("Loop");
    ui.clear_query();
    let output = ui.frame(vec![Event::Text("Loop 02".into())]);
    assert_count(
        &output,
        "Loop 02",
        "2",
        "Matching files and folders",
        "1 file",
    );
    assert!(visible_text(&output, "Loop 02.wav").is_some());
    assert!(!ui.app.browser.files_have_focus(&ui.ctx));
    let output = ui.click("Loop 02.wav");
    assert!(
        ui.app.browser.files_have_focus(&ui.ctx),
        "file focus {:?}, selected {:?}, cursor {:?}",
        ui.ctx.memory(|memory| memory.focused()),
        ui.app.browser.selected.as_deref().and_then(Path::file_name),
        ui.app
            .browser
            .files
            .cursor
            .as_deref()
            .and_then(Path::file_name),
    );
    assert!(visible_text(&output, "Loop 02.wav").is_some());
    ui.frame(vec![key(Key::ArrowUp, Modifiers::NONE)]);
    assert!(ui.app.browser.files_have_focus(&ui.ctx));
    assert_eq!(ui.app.browser.files.cursor.as_deref(), Some(root.as_path()));
    let output = ui.click("Favorites only");
    assert_count(
        &output,
        "Loop 02",
        "0",
        "Matching files and folders",
        "0 files",
    );
    assert!(node_description(
        &output,
        results::NO_MATCHES.0,
        results::NO_MATCHES.1
    ));
    let message = visible_text(&output, "No matches").unwrap();
    assert!(visible_text(&output, results::NO_MATCHES.1).is_none());
    ui.frame(vec![Event::PointerMoved(message)]);
    ui.wait_for(results::NO_MATCHES.1);
    let output = ui.click("Browse");
    assert_count(
        &output,
        "Loop 02",
        "1",
        "Matching files and folders",
        "1 file",
    );
    assert!(visible_text(&output, "Loop 02.wav").is_some());
    ui.click("Loop 02");
    ui.clear_query();
    let output = ui.click("▸ Empty");
    assert_count(
        &output,
        "Search files and tags",
        "0",
        "Matching files and folders",
        "0 files",
    );
    assert!(node_description(
        &output,
        "No audio or MIDI files here",
        "Browse another folder or add audio or MIDI files to this folder."
    ));
}

#[test]
fn browser_rack_preset_pointer_save_and_restore() {
    use ndms_racks::{Chain, RackKind, RackState};
    use ndms_session::RackEdit;

    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains.push(Chain {
        name: "Width".into(),
        ..Chain::default()
    });
    rack.macro_names[0] = "Room".into();
    rack.macro_values[0] = 0.75;
    let (document, reference) = ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type": 0, "devices": [{"builtinKind": 5, "state": reference}]}]);
    let mut ui = DesktopBrowser::new(document.with_manifest(manifest).unwrap());
    ui.app.show_mixer = false;
    let state = tempfile::tempdir().unwrap();
    ui.app.browser.configure(Some(state.path().into()));
    ui.tab("Presets");
    ui.query("Preset name", "Room fixture");
    ui.click("Save preset");

    let pump = |ui: &mut DesktopBrowser| {
        let workspace = ui.app.workspace.as_mut().unwrap();
        let selected = workspace.selected_track();
        ui.app
            .browser
            .pump(&ui.ctx, &mut workspace.session, selected, 0.)
            .unwrap()
    };
    assert!(!pump(&mut ui));
    let workspace = ui.app.workspace.as_mut().unwrap();
    let track = workspace.selected_track().unwrap();
    let device = workspace
        .session
        .device_id(track, DeviceKind::Audio, 0)
        .unwrap();
    workspace
        .session
        .apply(
            workspace.session.stamp(),
            &[Command::EditRack {
                rack: device,
                edit: RackEdit::SetMacro {
                    index: 0,
                    name: Some("Edited".into()),
                    value: Some(0.25),
                },
            }],
        )
        .unwrap();

    let mut restarted = BrowserState::default();
    restarted.configure(Some(state.path().into()));
    assert_eq!(restarted.preferences.presets.len(), 1);
    ui.app.browser = restarted;
    let output = ui.tab("Presets");
    let row = output
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| node.label() == Some("Room fixture  ·  Audio Effect Rack"))
        .expect("saved rack preset row");
    assert!(row.1.supports_action(accesskit::Action::Click));
    ui.frame(vec![Event::AccessKitActionRequest(
        accesskit::ActionRequest {
            action: accesskit::Action::Click,
            target: row.0,
            data: None,
        },
    )]);
    ui.click("Apply preset");
    assert!(pump(&mut ui));
    let workspace = ui.app.workspace.as_mut().unwrap();
    assert_eq!(workspace.session.rack_state(device).unwrap(), rack);
    workspace.session.undo(workspace.session.stamp()).unwrap();
    assert_eq!(
        workspace.session.rack_state(device).unwrap().macro_names[0],
        "Edited"
    );
}

#[test]
fn presets_count_and_filter_saved_rows_in_short_dock() {
    let mut session = ProjectSession::new(ProjectDocument::new());
    session
        .apply(
            session.stamp(),
            &[Command::CreateTrack {
                kind: TrackKind::Audio,
                name: "Synthetic track".into(),
            }],
        )
        .unwrap();
    let track = session.track_id(0).unwrap();
    session
        .apply(
            session.stamp(),
            &[Command::InsertDevice {
                track,
                kind: DeviceKind::Audio,
                builtin_kind: 4,
                index: 0,
            }],
        )
        .unwrap();
    let mut ui = DesktopBrowser::new(session.document().clone());
    let state = tempfile::tempdir().unwrap();
    ui.app.browser.configure(Some(state.path().into()));
    let output = ui.tab("Presets");
    assert_count(
        &output,
        "Search presets",
        "0",
        "Matching presets",
        "0 presets",
    );
    assert!(node_description(
        &output,
        "No presets yet",
        "Select a supported device, enter a preset name, then choose Save preset."
    ));
    for name in ["First fixture", "Bright fixture"] {
        assert_eq!(
            ui.app.browser.mcp_save_preset(
                &session,
                &ndms_mcp::PresetSave {
                    track,
                    kind: DeviceKind::Audio,
                    index: 0,
                    display_name: name.into(),
                }
            ),
            Ok(true)
        );
    }
    let output = ui.frame(vec![]);
    assert_count(
        &output,
        "Search presets",
        "2",
        "Matching presets",
        "2 presets",
    );
    let output = ui.query("Search presets", "ＢＲＩＧＨＴ");
    assert_count(&output, "ＢＲＩＧＨＴ", "1", "Matching presets", "1 preset");
    let output = ui.click("Bright fixture  ·  Audio effect");
    assert!(
        output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| {
                node.label() == Some("Remove preset")
                    && node.supports_action(accesskit::Action::Click)
            })
    );
    ui.click("ＢＲＩＧＨＴ");
    ui.clear_query();
    let output = ui.frame(vec![Event::Text("missing".into())]);
    assert_count(&output, "missing", "0", "Matching presets", "0 presets");
    assert!(node_description(
        &output,
        results::NO_MATCHES.0,
        results::NO_MATCHES.1
    ));
}

#[test]
fn projects_count_authorized_matches_by_title_and_summary_in_short_dock() {
    let mut ui = DesktopBrowser::new(ProjectDocument::new());
    ui.tab("Projects");
    let output = ui.wait_for("No projects yet");
    assert_count(
        &output,
        "Search projects",
        "0",
        "Matching projects",
        "0 projects",
    );
    assert!(node_description(
        &output,
        "No projects yet",
        "Choose a Projects folder and save a project there to see it here."
    ));
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let folder = root.join("Approved");
    fs::create_dir(&folder).unwrap();
    for (parent, name, bpm) in [
        (&folder, "Alpha", 112),
        (&folder, "Beta", 125),
        (&root, "Outside", 125),
    ] {
        let bundle = parent.join(format!("{name}.nota"));
        fs::create_dir(&bundle).unwrap();
        fs::write(
            bundle.join("project.json"),
            json!({"formatVersion": 39, "transport": {"bpm": bpm}}).to_string(),
        )
        .unwrap();
    }
    ui.app.browser.set_projects_folder(&folder).unwrap();
    let output = ui.wait_for("2 projects");
    assert_count(
        &output,
        "Search projects",
        "2",
        "Matching projects",
        "2 projects",
    );
    let output = ui.query("Search projects", "125 BPM");
    assert_count(&output, "125 BPM", "1", "Matching projects", "1 project");
    assert!(visible_text(&output, "Beta").is_some());
    ui.clear_query();
    let output = ui.frame(vec![Event::Text("ALPHA".into())]);
    assert_count(&output, "ALPHA", "1", "Matching projects", "1 project");
    assert!(visible_text(&output, "Alpha").is_some());
    ui.clear_query();
    let output = ui.frame(vec![Event::Text("Outside".into())]);
    assert_count(&output, "Outside", "0", "Matching projects", "0 projects");
    assert!(node_description(
        &output,
        results::NO_MATCHES.0,
        results::NO_MATCHES.1
    ));
}
