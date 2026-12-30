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

    fn tab(&mut self, name: &str) -> FullOutput {
        let target = self
            .frame(vec![])
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find_map(|(id, node)| {
                (node.label() == Some(name) && node.supports_action(accesskit::Action::Click))
                    .then_some(id)
            })
            .unwrap_or_else(|| panic!("Missing browser tab {name}"));
        self.frame(vec![Event::AccessKitActionRequest(
            accesskit::ActionRequest {
                target,
                action: accesskit::Action::Click,
                data: None,
            },
        )]);
        self.frame(vec![])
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
    assert!(visible_text(&scanning, "Scanning folders…  1 sample").is_some());
    assert!(visible_text(&scanning, "1 sample").is_none());
    ui.app.browser.scans.clear();
    assert!(visible_text(&ui.frame(vec![]), "1 sample").is_some());
}

#[test]
fn large_file_search_previews_only_the_current_visible_selection() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("Probe");
    fs::create_dir(&root).unwrap();
    let mut ui = DesktopBrowser::new(ProjectDocument::new());
    ui.app.settings.current.dock_sizes =
        serde_json::from_value(json!({"browser":420., "mixer":120.})).unwrap();
    ui.app.browser.preferences.roots.push(root.clone());
    ui.app.browser.preferences.sample_player.auto = false;
    for index in 0..10_000 {
        let path = root.join(format!("Field{index:04}.wav"));
        if index == 9990 || index == 9991 {
            let mut frames = vec![[0.; 2]; if index == 9990 { 16_000 } else { 8_000 }];
            frames[10] = [0.5, -0.25];
            ndms_media::Audio {
                sample_rate: 8000,
                frames,
            }
            .write_wav(&path)
            .unwrap();
        }
        ui.app
            .browser
            .library
            .push(Entry::new(path, "Synthetic".into()));
    }
    ui.app.browser.rebuild_files();
    let results = ui.query("Search files and tags", "ＦＩＥＬＤ９９９");
    assert_count(
        &results,
        "ＦＩＥＬＤ９９９",
        "10",
        "Matching files and folders",
        "10 samples",
    );
    ui.app.show_mixer = false;
    ui.click("Field9990.wav");
    ui.app.browser.pump_previews(&ui.ctx, &mut ui.app.playback);
    ui.frame(vec![key(Key::ArrowDown, Modifiers::NONE)]);
    assert_eq!(
        ui.app.browser.selected.as_ref(),
        Some(&root.join("Field9991.wav"))
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        ui.app.browser.pump_previews(&ui.ctx, &mut ui.app.playback);
        let frame = ui.frame(vec![]);
        assert!(visible_text(&frame, "2.00 s · 8k · 32-bit float · S").is_none());
        if visible_text(&frame, "1.00 s · 8k · 32-bit float · S").is_some() {
            break;
        }
        assert!(Instant::now() < deadline, "missing second preview");
    }
    ui.click("ＦＩＥＬＤ９９９");
    let retained = ui.frame(vec![
        key(Key::End, Modifiers::NONE),
        Event::Text("1".into()),
    ]);
    assert!(visible_text(&retained, "1.00 s · 8k · 32-bit float · S").is_some());
    ui.frame(vec![
        key(Key::Backspace, Modifiers::NONE),
        Event::Text("8".into()),
    ]);
    assert!(
        ui.app.browser.selected.is_none(),
        "filtered row kept its preview"
    );
    assert!(visible_text(&ui.frame(vec![]), "Field9998.wav").is_some());
    assert!(!ui.app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f1767_the_tree_lists_only_folders_that_lead_to_a_file() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("Fixture");
    // Removing the last pack leaves its folder behind.
    let folders = ["Downloaded", "Kits", "Kits/Deep", "Kits/Hollow"].map(|name| root.join(name));
    for folder in &folders {
        fs::create_dir_all(folder).unwrap();
    }
    fs::create_dir(temp.path().join("Vacant")).unwrap();
    let mut ui = DesktopBrowser::new(ProjectDocument::new());
    ui.app.show_mixer = false;
    let browser = &mut ui.app.browser;
    browser.preferences.roots = vec![root.clone(), temp.path().join("Vacant")];
    let loops = Entry::new(folders[2].join("Loop.wav"), "Synthetic audio".into());
    browser.library.push(loops);
    browser
        .scanned_directories
        .insert(root.clone(), folders.to_vec());
    browser.files.expanded = [root.clone(), folders[1].clone(), folders[2].clone()].into();
    browser.rebuild_files();
    let output = ui.frame(vec![]);
    for (name, listed) in [
        ("Fixture", true),
        ("Vacant", true),
        ("Kits", true),
        ("Deep", true),
        ("Loop.wav", true),
        ("Downloaded", false),
        ("Hollow", false),
    ] {
        assert_eq!(visible_text(&output, name).is_some(), listed, "{name}");
    }
    // The two places, two folders, the file and the factory kits.
    assert!(visible_text(&output, "6 samples").is_some());
    let output = ui.query("Search files and tags", "Hollow");
    assert!(visible_text(&output, "0 samples").is_some());
    ui.clear_query();

    ui.click("Browse");
    ui.app.browser.files.go(Some(root));
    let output = ui.frame(vec![]);
    assert!(visible_text(&output, "▸ Downloaded").is_some());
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
        "1 sample",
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
        .preferences
        .roots
        .push(temp.path().join("Second"));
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
        "3",
        "Matching files and folders",
        "3 samples",
    );
    let output = ui.query("Search files and tags", "Loop");
    assert_count(
        &output,
        "Loop",
        "13",
        "Matching files and folders",
        "13 samples",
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
        "2 samples",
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
        "0 samples",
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
        "1 sample",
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
        "0 samples",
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
        .find(|(_, node)| node.label() == Some("Room fixture"))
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
fn browser_custom_rack_preset_saves_and_applies_through_the_browser() {
    const SOURCE: &str =
        "export default device({params:{gain:percent(50)},process(l,r){return [l*gain,r*gain];}});";
    let program = ndms_custom::compiler::compile(SOURCE).unwrap();
    custom_rack_preset_roundtrip(SOURCE, &program);
}

#[test]
fn browser_legacy_nota_rack_preset_keeps_the_original_program_identity() {
    let source = include_str!("../../../../crates/custom/tests/fixtures/nota-ea4778c2-gain.js");
    let golden = include_bytes!("../../../../crates/custom/tests/fixtures/nota-ea4778c2-gain.ncdp");
    custom_rack_preset_roundtrip(source, golden);
}

#[test]
fn browser_legacy_nota_expression_body_rack_preset_keeps_its_identity() {
    let source = include_str!("../../../../crates/custom/tests/fixtures/nota-ea4778c2-arrow.js");
    let golden =
        include_bytes!("../../../../crates/custom/tests/fixtures/nota-ea4778c2-arrow.ncdp");
    custom_rack_preset_roundtrip(source, golden);
}

fn custom_rack_preset_roundtrip(source: &str, program: &[u8]) {
    use ndms_custom::{ProgramDigest, SavedState};
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};

    let program = ndms_custom::inspect_bytes(program).unwrap();
    let fingerprint = ProgramDigest::from_bytes(program.source_fingerprint).to_string();
    let file = format!("custom/{fingerprint}.js");
    let state = SavedState::from_parts(
        program.source_fingerprint,
        program
            .parameters
            .iter()
            .map(|parameter| (parameter.id, 0.375))
            .collect(),
        None,
    )
    .unwrap();
    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains.push(Chain {
        name: "Portable effect chain".into(),
        effects: vec![Child {
            kind: 28,
            params: vec![0.375; program.parameters.len()],
            preview: b"/synthetic/source-only-preview".to_vec(),
            payload: Payload::Bytes(state.to_bytes()),
            ..Child::default()
        }],
        ..Chain::default()
    });
    let (document, reference) = ProjectDocument::new()
        .with_custom_source(&fingerprint, source)
        .unwrap()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = json!([{"type":0,"devices":[{"builtinKind":5,"state":reference}]}]);
    manifest["scripting"] = json!({"items":[],"devices":[{"fingerprint":fingerprint,"file":file}]});
    let mut ui = DesktopBrowser::new(document.with_manifest(manifest).unwrap());
    ui.app.show_mixer = false;
    let folder = tempfile::tempdir().unwrap();
    ui.app.browser.configure(Some(folder.path().into()));
    ui.tab("Presets");
    ui.query("Preset name", "Custom Rack fixture");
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
    let session = &ui.app.workspace.as_ref().unwrap().session;
    let original = session
        .device_id(session.track_id(0).unwrap(), DeviceKind::Audio, 0)
        .unwrap();
    assert_eq!(session.rack_state(original).unwrap(), rack);

    let destination = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [{"type":0,"name":"Destination"}]
        }))
        .unwrap();
    ui.app.workspace = Some(Workspace::new(destination, &ui.ctx, false));
    ui.app.browser = BrowserState::default();
    ui.app.browser.configure(Some(folder.path().into()));
    let output = ui.tab("Presets");
    let (target, _) = output
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| node.label() == Some("Custom Rack fixture"))
        .expect("saved Custom rack preset row");
    ui.frame(vec![Event::AccessKitActionRequest(
        accesskit::ActionRequest {
            action: accesskit::Action::Click,
            target,
            data: None,
        },
    )]);
    assert!(visible_text(&ui.frame(vec![]), "Audition preset").is_none());
    ui.click("Add rack to track");
    assert!(pump(&mut ui));
    ui.click("Add rack to track");
    assert!(pump(&mut ui));

    let workspace = ui.app.workspace.as_mut().unwrap();
    let session = &mut workspace.session;
    let track = session.track_id(0).unwrap();
    let first = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let second = session.device_id(track, DeviceKind::Audio, 1).unwrap();
    assert_ne!(first, second);
    rack.chains[0].effects[0].bypassed = true;
    rack.chains[0].effects[0].preview.clear();
    assert_eq!(session.rack_state(first).unwrap(), rack);
    assert_eq!(session.rack_state(second).unwrap(), rack);
    assert_eq!(
        session.document().manifest()["scripting"]["devices"],
        json!([{"fingerprint":fingerprint,"file":file}])
    );

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.device_id(track, DeviceKind::Audio, 1), None);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.device_id(track, DeviceKind::Audio, 0), None);
    assert!(
        session
            .document()
            .read_custom_source(&fingerprint)
            .unwrap()
            .is_none()
    );
    session.redo(session.stamp()).unwrap();
    assert_eq!(session.rack_state(first).unwrap(), rack);
    let path = folder.path().join("restored.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();

    let session = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let track = session.track_id(0).unwrap();
    let restored = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    assert_eq!(session.rack_state(restored).unwrap(), rack);
    let mut playback = crate::playback::Playback::default();
    let review = playback
        .custom_device_reviews(&session)
        .pending
        .pop()
        .unwrap();
    let saved = crate::custom_devices::Review::read(&session, review.location).unwrap();
    assert_eq!(saved.source, source);
    let restored = saved.validation.as_ref().unwrap();
    assert_eq!(restored.source_fingerprint, program.source_fingerprint);
    assert_eq!(restored.digest, program.digest);
    ndms_engine::Renderer::prepare(session.document(), 48_000)
        .unwrap()
        .render(64, 64)
        .unwrap();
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
                },
                &[]
            ),
            Ok(true)
        );
    }
    let output = ui.frame(vec![]);
    assert_count(
        &output,
        "Search presets",
        "4",
        "Matching presets",
        "4 presets",
    );
    let output = ui.query("Search presets", "ＢＲＩＧＨＴ");
    assert_count(
        &output,
        "ＢＲＩＧＨＴ",
        "3",
        "Matching presets",
        "3 presets",
    );
    if visible_text(&output, "Bright fixture").is_none() {
        let branch = visible_text(&output, "Audio Effects").expect("visible preset category");
        ui.frame(vec![Event::PointerMoved(branch), scroll(-56.0)]);
        for _ in 0..8 {
            if visible_text(&ui.frame(vec![]), "Bright fixture").is_some() {
                break;
            }
        }
    }
    let output = ui.click("Bright fixture");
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
fn f1788_search_known_projects_by_name_and_tempo_without_scanning_siblings() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut ui = DesktopBrowser::new(ProjectDocument::new());
    for (name, bpm, known) in [
        ("Test One", 112, true),
        ("Test Two", 124, true),
        ("Test Three", 124, false),
    ] {
        let path = root.join(format!("{name}.nota"));
        fs::create_dir(&path).unwrap();
        fs::write(
            path.join("project.json"),
            json!({"formatVersion": 39, "transport": {"bpm": bpm}}).to_string(),
        )
        .unwrap();
        if known {
            ui.app.recent.record(path);
        }
    }
    ui.tab("Projects");
    ui.wait_for("2 projects");
    let output = ui.query("Search projects", "ＴＥＳＴ 124");
    assert_count(
        &output,
        "ＴＥＳＴ 124",
        "1",
        "Matching projects",
        "1 project",
    );
    assert!(visible_text(&output, "Test Two").is_some());
    assert!(visible_text(&output, "Test Three").is_none());
    ui.app.recent = Default::default();
    let output = ui.frame(vec![]);
    assert!(visible_text(&output, "Test Two").is_none());
    assert!(ui.app.browser.preferences.projects_folder.is_none());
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

#[test]
fn f1839_saved_preset_and_folder_menus_reveal_storage_and_confirm_trash() {
    let state = tempfile::tempdir().unwrap();
    let root = state.path().canonicalize().unwrap();
    let path = root.join("browser/settings.json");
    let mut ui = DesktopBrowser::new(ProjectDocument::new());
    ui.app.show_mixer = false;
    ui.app.browser.configure(Some(root.clone()));
    ui.app.browser.preferences.presets = serde_json::from_value(json!([
        {"name":"Menu fixture","family":"Audio","kind":4,"params":[0.25]}
    ]))
    .unwrap();
    ui.app.browser.preferences.save(&path).unwrap();
    ui.tab("Presets");
    let initial = ui.frame(vec![]);
    let open_menu = |ui: &mut DesktopBrowser, output: &FullOutput, row: &str| {
        let pos = visible_text(output, row).unwrap_or_else(|| panic!("missing preset row {row}"));
        for pressed in [true, false] {
            ui.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }
        ui.frame(vec![])
    };
    let manager = crate::file_reveal::manager_name();
    let verb = if cfg!(target_os = "macos") {
        "Reveal"
    } else {
        "Show"
    };
    open_menu(&mut ui, &initial, "Menu fixture");
    ui.click(&format!("{verb} preset file in {manager}"));
    let browser = &mut ui.app.browser;
    let request = browser.presets.take_storage_action().unwrap();
    let (selected, folder) = request
        .reveal_target(&browser.preferences, &path)
        .unwrap()
        .unwrap();
    let active = path.parent().unwrap().join("presets");
    assert!(!folder);
    assert_eq!(selected.parent(), Some(active.as_path()));
    let json: serde_json::Value = serde_json::from_slice(&fs::read(&selected).unwrap()).unwrap();
    assert_eq!(json["name"], "Menu fixture");
    assert!(json.get("roots").is_none() && json.get("presets").is_none());

    let current = ui.frame(vec![]);
    open_menu(&mut ui, &current, "Utility");
    ui.click(&format!("{verb} presets folder in {manager}"));
    let browser = &mut ui.app.browser;
    let request = browser.presets.take_storage_action().unwrap();
    assert_eq!(
        request.reveal_target(&browser.preferences, &path).unwrap(),
        Some((active.clone(), true))
    );

    let current = ui.frame(vec![]);
    let menu = open_menu(&mut ui, &current, "Menu fixture");
    let kind = visible_text(&menu, "Preset").expect("the header names the kind of row");
    let delete = visible_text(&menu, "Delete preset…").unwrap();
    assert!(kind.y < delete.y);
    ui.click("Delete preset…");
    assert!(ui.app.browser.presets.take_storage_action().is_none());
    ui.click("Cancel");
    assert!(ui.app.browser.presets.take_storage_action().is_none());

    let current = ui.frame(vec![]);
    open_menu(&mut ui, &current, "Menu fixture");
    ui.click("Delete preset…");
    ui.click("Move to Preset Trash");
    let pump = |ui: &mut DesktopBrowser| {
        let workspace = ui.app.workspace.as_mut().unwrap();
        let stamp = workspace.session.stamp();
        assert!(
            !ui.app
                .browser
                .pump(&ui.ctx, &mut workspace.session, None, 0.)
                .unwrap()
        );
        assert_eq!(workspace.session.stamp(), stamp);
    };
    pump(&mut ui);
    assert!(ui.app.browser.preferences.presets.is_empty());
    assert!(!selected.exists());
    let local = path
        .parent()
        .unwrap()
        .join("preset-trash")
        .join(selected.file_name().unwrap());
    assert!(local.is_file());
    assert_eq!(
        Preferences::load(&path).unwrap().preset_trash[0].name(),
        "Menu fixture"
    );

    let mut same_name: Vec<presets::Preset> = serde_json::from_value(json!([
        {"name":"Menu fixture","family":"Instrument","kind":9,"params":[0.75]}
    ]))
    .unwrap();
    ui.app.browser.preferences.presets.append(&mut same_name);
    ui.app.browser.preferences.save(&path).unwrap();

    let mut restarted = BrowserState::default();
    restarted.configure(Some(root));
    ui.app.browser = restarted;
    ui.tab("Presets");
    ui.click("Preset Trash");
    ui.click("Restore Menu fixture");
    pump(&mut ui);
    let stored = Preferences::load(&path).unwrap();
    assert!(stored.preset_trash.is_empty());
    assert_eq!(stored.presets[0].name(), "Menu fixture (restored)");
    assert_eq!(stored.presets[1].name(), "Menu fixture");
    assert!(!local.exists());
    let updated: serde_json::Value = serde_json::from_slice(&fs::read(&selected).unwrap()).unwrap();
    assert_eq!(updated["name"], "Menu fixture (restored)");

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let other = fs::read_dir(&active)
            .unwrap()
            .map(|it| it.unwrap().path())
            .find(|path| path != &selected)
            .unwrap();
        let saved_bytes = fs::read(&other).unwrap();
        #[cfg(unix)]
        let original_id = std::os::unix::fs::MetadataExt::ino(&fs::metadata(&other).unwrap());
        let mock = state.path().join("mock-trash");
        fs::create_dir(&mock).unwrap();
        ui.app.browser.system_trash.mock = Some(mock.clone());
        let current = ui.frame(vec![]);
        open_menu(&mut ui, &current, "Menu fixture");
        ui.click("Delete preset…");
        ui.click("Move to System Trash");
        pump(&mut ui);
        let deadline = Instant::now() + Duration::from_secs(5);
        while ui.app.browser.system_trash.busy() {
            assert!(Instant::now() < deadline);
            pump(&mut ui);
            std::thread::yield_now();
        }
        let copied = fs::read_dir(&mock).unwrap().next().unwrap().unwrap().path();
        assert_eq!(copied.file_name(), other.file_name());
        assert_eq!(fs::read(&copied).unwrap(), saved_bytes);
        assert!(!other.exists());
        #[cfg(unix)]
        assert_eq!(
            std::os::unix::fs::MetadataExt::ino(&fs::metadata(&copied).unwrap()),
            original_id
        );
        assert_ne!(copied.file_name(), path.file_name());
        let data: serde_json::Value = serde_json::from_slice(&fs::read(copied).unwrap()).unwrap();
        assert_eq!(data["name"], "Menu fixture");
        assert_eq!(data["params"], json!([0.75]));
        assert!(data.get("roots").is_none() && data.get("presets").is_none());
        let saved = Preferences::load(&path).unwrap();
        assert_eq!(saved.presets.len(), 1);
        assert_eq!(saved.preset_trash.len(), 1);
        ui.click("Preset Trash");
        ui.click("Restore Menu fixture");
        pump(&mut ui);
        let restored = Preferences::load(&path).unwrap();
        assert_eq!(restored.presets.len(), 2);
        assert!(restored.preset_trash.is_empty());
        assert_eq!(fs::read(other).unwrap(), saved_bytes);
    }
}

#[test]
fn the_browser_follows_the_language_of_the_settings() {
    let mut ui = DesktopBrowser::new(ProjectDocument::new());
    ui.tab("Instruments");
    ui.app.settings.current.language = crate::settings::Language::Japanese;
    ui.frame(vec![]);
    let output = ui.frame(vec![]);
    for text in ["楽器", "シンセ", "機器を検索"] {
        assert!(visible_text(&output, text).is_some(), "{text}");
    }

    ui.app.settings.current.language = crate::settings::Language::English;
    ui.frame(vec![]);
    let output = ui.frame(vec![]);
    for text in ["Instruments", "Synths", "Search devices"] {
        assert!(visible_text(&output, text).is_some(), "{text}");
    }
}
