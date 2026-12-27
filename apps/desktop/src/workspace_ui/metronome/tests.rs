// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::Desktop;
use egui::{
    Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2,
    accesskit::{Action as AccessAction, ActionRequest},
};
use ndms_project::ProjectDocument;
use serde_json::json;

fn button(output: &FullOutput, label: &str) -> (egui::accesskit::NodeId, Pos2) {
    let (id, node) = output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label))
        .unwrap_or_else(|| panic!("Missing {label}"));
    let bounds = node.bounds().unwrap();
    (
        *id,
        Pos2::new(
            (bounds.x0 + bounds.x1) as f32 / 2.0,
            (bounds.y0 + bounds.y1) as f32 / 2.0,
        ),
    )
}

fn activate(output: &FullOutput, label: &str) -> Event {
    Event::AccessKitActionRequest(ActionRequest {
        action: AccessAction::Click,
        target: button(output, label).0,
        data: None,
    })
}

#[test]
fn f0068_right_click_opens_meter_pattern_and_the_pads_edit_the_project() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["transport"]["meterMarkers"] = json!([
        {"bar":0,"numerator":4,"denominator":4},
        {"bar":2,"numerator":7,"denominator":8}
    ]);
    let mut app = Desktop::empty(None, Vec::new());
    app.settings.current.language = Language::English;
    app.replace(project.with_manifest(manifest).unwrap(), &ctx);
    app.dispatch(Action::Seek(8.5), &ctx);
    let frame = |app: &mut Desktop, events| {
        ctx.run(
            RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1230.0, 700.0))),
                ..Default::default()
            },
            |ctx| {
                let mut actions = Vec::new();
                app.transport(ctx, &mut actions);
                for action in actions {
                    app.dispatch(action, ctx);
                }
            },
        )
    };
    let first = frame(&mut app, vec![]);
    let (_, click) = button(&first, "Click");
    let press = |pressed| Event::PointerButton {
        pos: click,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(&mut app, vec![Event::PointerMoved(click), press(true)]);
    frame(&mut app, vec![press(false)]);
    let opened = frame(&mut app, vec![]);
    button(&opened, "Click 7: Normal");
    button(&opened, "Preview");
    assert_ne!(
        app.workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["transport"]["metronomeOn"],
        true,
    );

    let changed = frame(&mut app, vec![activate(&opened, "Click 1: Strong")]);
    frame(&mut app, vec![activate(&changed, "Close")]);
    let closed = frame(&mut app, vec![]);
    assert!(
        closed
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .all(|(_, node)| { node.label() != Some("Click 7: Normal") })
    );
    let anchor = frame(&mut app, vec![]);
    frame(&mut app, vec![activate(&anchor, "Metronome settings")]);
    let reopened = frame(&mut app, vec![]);
    button(&reopened, "Click 1: Normal");

    let session = &app.workspace.as_ref().unwrap().session;
    let transport = &session.document().manifest()["transport"];
    assert!(transport["meterMarkers"][0]["clickCount"].is_null());
    assert_eq!(transport["meterMarkers"][1]["clickCount"], 7);
    assert_eq!(
        transport["meterMarkers"][1]["clickAccents"]
            .as_u64()
            .unwrap()
            & 3,
        1
    );
    app.dispatch(Action::Undo, &ctx);
    let restored = frame(&mut app, vec![]);
    button(&restored, "Click 1: Strong");

    let (_, name) = button(&restored, "Preset name");
    let pointer = |pressed| Event::PointerButton {
        pos: name,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    frame(&mut app, vec![Event::PointerMoved(name), pointer(true)]);
    frame(&mut app, vec![pointer(false)]);
    let named = frame(&mut app, vec![Event::Text("My region".into())]);
    let saved = frame(&mut app, vec![activate(&named, "Save preset")]);
    frame(&mut app, vec![activate(&saved, "Pattern presets")]);
    let expanded = frame(&mut app, vec![]);
    frame(&mut app, vec![activate(&expanded, "5/4 · 3+2")]);
    let grouped = frame(&mut app, vec![]);
    button(&grouped, "Click 4: Strong");
    let marker = app.workspace.as_ref().unwrap().song.meter.at_bar(2).marker;
    assert_eq!(
        (marker.numerator, marker.denominator, marker.click_count),
        (7, 8, 5)
    );

    frame(&mut app, vec![activate(&grouped, "My region")]);
    let custom = frame(&mut app, vec![]);
    button(&custom, "Click 7: Normal");
    assert_eq!(
        app.workspace
            .as_ref()
            .unwrap()
            .song
            .meter
            .at_bar(2)
            .marker
            .click_count,
        7
    );

    frame(&mut app, vec![activate(&custom, "Options")]);
    let options = frame(&mut app, vec![]);
    frame(&mut app, vec![activate(&options, "2")]);
    let marker = app.workspace.as_ref().unwrap().song.meter.at_bar(2).marker;
    assert_eq!((marker.grid_count, marker.grid_accents), (7, 2));
    assert_eq!(
        (marker.click_count, marker.click_accent(0)),
        (7, ndms_transport::ClickAccent::Strong)
    );
}

#[test]
fn f0068_preset_keeps_both_copied_tones_after_sources_are_removed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("metronome");
    let normal = dir.path().join("normal.wav");
    let strong = dir.path().join("strong.wav");
    let make = |path: &Path, sample| {
        Audio {
            sample_rate: 8_000,
            frames: vec![sample; 80],
        }
        .write_wav(path)
        .unwrap()
    };
    make(&normal, [0.25, -0.125]);
    make(&strong, [0.5, 0.125]);
    let (normal_sound, _) = store_sound(&root, &normal).unwrap();
    let (strong_sound, _) = store_sound(&root, &strong).unwrap();
    fs::remove_file(normal).unwrap();
    fs::remove_file(strong).unwrap();
    let mut preferences = Preferences::default();
    let mut preset = Preset::grouped(&[3, 2]);
    preset.sounds = Some([Some(normal_sound), Some(strong_sound)]);
    preferences
        .metronome_patterns
        .insert("My pattern".into(), preset);
    #[derive(Default)]
    struct Store(Option<String>);
    impl eframe::Storage for Store {
        fn get_string(&self, _: &str) -> Option<String> {
            self.0.clone()
        }
        fn set_string(&mut self, _: &str, value: String) {
            self.0 = Some(value);
        }
        fn flush(&mut self) {}
    }
    let mut saved = Store::default();
    eframe::set_value(&mut saved, "preferences", &preferences);
    let mut current = Preferences::load(Some(&saved));
    let preset = current.metronome_patterns["My pattern"].clone();
    assert_eq!((preset.count, preset.accents), (5, 0x196));
    let [normal, strong] = preset.sounds.as_ref().unwrap();
    let load = |sound: &SoundFile| read_sound(&root.join(&sound.asset)).unwrap().frames[0];
    assert_eq!(load(normal.as_ref().unwrap()), [0.25, -0.125]);
    assert_eq!(load(strong.as_ref().unwrap()), [0.5, 0.125]);

    let mut editor = Editor::new(Some(dir.path()));
    let mut playback = Playback::default();
    let ctx = Context::default();
    editor.load_preset_sounds(&ctx, preset);
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while current.metronome_sounds.iter().any(Option::is_none)
        && std::time::Instant::now() < deadline
    {
        editor.poll_sounds(&ctx, &mut current, &mut playback);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        load(current.metronome_sounds[0].as_ref().unwrap()),
        [0.25, -0.125]
    );
    assert_eq!(
        load(current.metronome_sounds[1].as_ref().unwrap()),
        [0.5, 0.125]
    );

    let too_long = dir.path().join("too-long.wav");
    Audio {
        sample_rate: 8_000,
        frames: vec![[0.25; 2]; 16_001],
    }
    .write_wav(&too_long)
    .unwrap();
    assert!(store_sound(&root, &too_long).is_err());
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
}
