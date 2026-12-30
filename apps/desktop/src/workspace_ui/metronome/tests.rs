// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::Desktop;
use egui::{
    Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2,
    accesskit::{Action as AccessAction, ActionRequest},
};
use ndms_project::ProjectDocument;
use serde_json::json;

fn node<'a>(
    output: &'a FullOutput,
    label: &str,
) -> (egui::accesskit::NodeId, &'a egui::accesskit::Node) {
    let (id, node) = output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label))
        .unwrap_or_else(|| panic!("Missing {label}"));
    (*id, node)
}

fn rect(node: &egui::accesskit::Node) -> Rect {
    let bounds = node.bounds().unwrap();
    Rect::from_min_max(
        Pos2::new(bounds.x0 as f32, bounds.y0 as f32),
        Pos2::new(bounds.x1 as f32, bounds.y1 as f32),
    )
}

fn button(output: &FullOutput, label: &str) -> (egui::accesskit::NodeId, Pos2) {
    let (id, node) = node(output, label);
    (id, rect(node).center())
}

fn activate(output: &FullOutput, label: &str) -> Event {
    Event::AccessKitActionRequest(ActionRequest {
        action: AccessAction::Click,
        target: button(output, label).0,
        data: None,
    })
}

fn transport_frame(ctx: &Context, app: &mut Desktop, events: Vec<Event>) -> FullOutput {
    transport_at_width(ctx, app, 940.0, events)
}

fn transport_at_width(
    ctx: &Context,
    app: &mut Desktop,
    width: f32,
    events: Vec<Event>,
) -> FullOutput {
    ctx.run(
        RawInput {
            events,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 700.0))),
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
}

#[test]
fn f0148_metronome_options_set_the_recording_count_in() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let mut app = Desktop::empty(None, Vec::new());
    app.replace(ProjectDocument::new(), &ctx);
    let bar = transport_frame(&ctx, &mut app, vec![]);
    let open = transport_frame(&ctx, &mut app, vec![activate(&bar, "Metronome settings")]);
    let options = transport_frame(&ctx, &mut app, vec![activate(&open, "Options")]);
    transport_frame(&ctx, &mut app, vec![activate(&options, "2 bars")]);
    let output = transport_frame(&ctx, &mut app, vec![]);
    assert_eq!(
        node(&output, "2 bars").1.toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn transport_fit_preserves_click_sounds_tab_and_meter_target_when_resizing() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let mut app = Desktop::empty(None, Vec::new());
    app.replace(ProjectDocument::new(), &ctx);
    let bar = transport_frame(&ctx, &mut app, vec![]);
    let open = transport_frame(&ctx, &mut app, vec![activate(&bar, "Metronome settings")]);
    transport_frame(&ctx, &mut app, vec![activate(&open, "Sounds")]);
    app.dispatch(Action::Seek(8.5), &ctx);

    for width in [940.0, 470.0, 1400.0, 940.0] {
        let output = transport_at_width(&ctx, &mut app, width, vec![]);
        button(&output, "Choose…");
        assert_eq!(app.metronome.panel.target.unwrap().1.bar, 0);
    }
}

#[test]
fn transport_fit_leaves_a_live_click_preview_request_alone() {
    use super::super::{transport_overflow::Bar, transport_readouts::Clock};

    let ctx = Context::default();
    crate::theme::install_offscreen(&ctx, false);
    let mut app = Desktop::empty(None, Vec::new());
    app.replace(ProjectDocument::new(), &ctx);
    let workspace = app.workspace.as_ref().unwrap();
    app.playback
        .connect_recording_test_clock(&workspace.session);
    let generation = workspace.session.stamp().generation;
    let request = Some((
        generation,
        ClickPreview {
            beats_per_bar: 4.0,
            pulses: 4,
            accents: None,
            bpm: 120.0,
        },
    ));
    Editor::set_preview(&mut app.metronome.panel, &mut app.playback, request);
    assert!(app.playback.click_preview_requested());

    let _ = ctx.run(RawInput::default(), |ctx| {
        for width in [940.0, 470.0, 1400.0] {
            let clock = Clock::read(app.workspace.as_ref().unwrap(), &app.playback);
            Bar {
                app: &mut app,
                clock,
                blocked: false,
                transport_blocked: false,
                tempo_blocked: false,
                collapsed: false,
                overrides: 0,
                now: 0.0,
                mixer_fits: true,
                reveal_mixer: false,
                readout: None,
            }
            .fit(ctx, width);
            assert_eq!(app.metronome.panel.preview, request);
            assert!(app.playback.click_preview_requested());
        }
    });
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
    let first = transport_frame(&ctx, &mut app, vec![]);
    let (_, click) = button(&first, "Click");
    let press = |pressed| Event::PointerButton {
        pos: click,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    transport_frame(
        &ctx,
        &mut app,
        vec![Event::PointerMoved(click), press(true)],
    );
    transport_frame(&ctx, &mut app, vec![press(false)]);
    let opened = transport_frame(&ctx, &mut app, vec![]);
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

    let changed = transport_frame(&ctx, &mut app, vec![activate(&opened, "Click 1: Strong")]);
    transport_frame(&ctx, &mut app, vec![activate(&changed, "Close")]);
    let closed = transport_frame(&ctx, &mut app, vec![]);
    assert!(
        closed
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .iter()
            .all(|(_, node)| { node.label() != Some("Click 7: Normal") })
    );
    let anchor = transport_frame(&ctx, &mut app, vec![]);
    transport_frame(
        &ctx,
        &mut app,
        vec![activate(&anchor, "Metronome settings")],
    );
    let reopened = transport_frame(&ctx, &mut app, vec![]);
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
    let restored = transport_frame(&ctx, &mut app, vec![]);
    button(&restored, "Click 1: Strong");

    let (_, name) = button(&restored, "Preset name");
    let pointer = |pressed| Event::PointerButton {
        pos: name,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    transport_frame(
        &ctx,
        &mut app,
        vec![Event::PointerMoved(name), pointer(true)],
    );
    transport_frame(&ctx, &mut app, vec![pointer(false)]);
    let named = transport_frame(&ctx, &mut app, vec![Event::Text("My region".into())]);
    let saved = transport_frame(&ctx, &mut app, vec![activate(&named, "Save preset")]);
    // Enter in the name field saves too (ClickPatternEditor.cs 160).
    transport_frame(
        &ctx,
        &mut app,
        vec![Event::PointerMoved(name), pointer(true)],
    );
    transport_frame(&ctx, &mut app, vec![pointer(false)]);
    transport_frame(&ctx, &mut app, vec![Event::Text(" alpha ".into())]);
    transport_frame(
        &ctx,
        &mut app,
        vec![Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
    );
    assert_eq!(
        app.settings
            .current
            .metronome_patterns
            .keys()
            .collect::<Vec<_>>(),
        ["My region", "alpha"]
    );
    let shown = |output: &FullOutput| {
        let (id, _) = button(output, "Pattern presets");
        let nodes = &output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes;
        let (_, header) = nodes.iter().find(|(node, _)| *node == id).unwrap();
        header.value().map(str::to_owned)
    };
    let headed = transport_frame(&ctx, &mut app, vec![]);
    assert_eq!(shown(&headed).as_deref(), Some("alpha"));
    transport_frame(&ctx, &mut app, vec![activate(&saved, "Pattern presets")]);
    let expanded = transport_frame(&ctx, &mut app, vec![]);
    // Capitals do not decide the order (ClickPatternEditor.cs 246).
    let row = |label| button(&expanded, label).1.y;
    assert!(row("alpha") < row("My region"));
    transport_frame(&ctx, &mut app, vec![activate(&expanded, "5/4 · 3+2")]);
    let grouped = transport_frame(&ctx, &mut app, vec![]);
    button(&grouped, "Click 4: Strong");
    assert_eq!(shown(&grouped).as_deref(), Some("5/4 · 3+2"));
    let marker = app.workspace.as_ref().unwrap().song.meter.at_bar(2).marker;
    assert_eq!(
        (marker.numerator, marker.denominator, marker.click_count),
        (7, 8, 5)
    );

    transport_frame(&ctx, &mut app, vec![activate(&grouped, "My region")]);
    let custom = transport_frame(&ctx, &mut app, vec![]);
    button(&custom, "Click 7: Normal");
    assert_eq!(shown(&custom).as_deref(), Some("My region"));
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

    transport_frame(&ctx, &mut app, vec![activate(&custom, "Options")]);
    let options = transport_frame(&ctx, &mut app, vec![]);
    transport_frame(&ctx, &mut app, vec![activate(&options, "2")]);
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

#[test]
fn f0068_click_count_boundaries_pad_padding_and_playback_highlight() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let mut app = Desktop::empty(None, Vec::new());
    app.settings.current.language = Language::English;
    app.replace(ProjectDocument::new(), &ctx);
    let transport = transport_frame(&ctx, &mut app, vec![]);
    transport_frame(
        &ctx,
        &mut app,
        vec![activate(&transport, "Metronome settings")],
    );
    let mut open = transport_frame(&ctx, &mut app, vec![]);
    for _ in 0..3 {
        transport_frame(&ctx, &mut app, vec![activate(&open, "Remove a click")]);
        open = transport_frame(&ctx, &mut app, vec![]);
    }
    assert!(node(&open, "Remove a click").1.is_disabled());
    button(&open, "Click 1: Strong");
    let count = |app: &Desktop| {
        app.workspace
            .as_ref()
            .unwrap()
            .song
            .meter
            .at_bar(0)
            .marker
            .click_count
    };
    assert_eq!(count(&app), 1);
    for expected in 2..=32 {
        transport_frame(&ctx, &mut app, vec![activate(&open, "Add a click")]);
        open = transport_frame(&ctx, &mut app, vec![]);
        assert_eq!(count(&app), expected);
    }
    assert!(node(&open, "Add a click").1.is_disabled());

    let pad = rect(node(&open, "Click 32: Normal").1);
    let padded_edge = Pos2::new(pad.left() + 3.0, pad.center().y);
    let secondary = |pressed| Event::PointerButton {
        pos: padded_edge,
        button: PointerButton::Secondary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let stamp = app.workspace.as_ref().unwrap().session.stamp();
    transport_frame(
        &ctx,
        &mut app,
        vec![Event::PointerMoved(padded_edge), secondary(true)],
    );
    transport_frame(&ctx, &mut app, vec![secondary(false)]);
    let choices = transport_frame(&ctx, &mut app, vec![]);
    assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    transport_frame(&ctx, &mut app, vec![activate(&choices, "Strong")]);
    let edited = transport_frame(&ctx, &mut app, vec![]);
    let marker = app.workspace.as_ref().unwrap().song.meter.at_bar(0).marker;
    assert_eq!(marker.click_accent(31), ndms_transport::ClickAccent::Strong);
    assert_eq!(marker.click_accent(30), ndms_transport::ClickAccent::Normal);

    let selected = |output: &FullOutput, label| {
        node(output, label).1.toggled() == Some(egui::accesskit::Toggled::True)
    };
    assert!(!selected(&edited, "Click 32: Strong"));
    app.playback.playing = true;
    app.playback.beat = 3.9;
    let last = transport_frame(&ctx, &mut app, vec![Event::PointerGone]);
    let pad = rect(node(&last, "Click 32: Strong").1);
    let fill = ctx.style().visuals.selection.bg_fill;
    assert!(selected(&last, "Click 32: Strong"));
    assert!(last.shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::Shape::Rect(face) if face.fill == fill && face.rect.contains(pad.center()))
    }));
    app.playback.beat = 4.0;
    let next_bar = transport_frame(&ctx, &mut app, vec![]);
    assert!(selected(&next_bar, "Click 1: Strong"));
    assert!(!selected(&next_bar, "Click 32: Strong"));
}

/// MetronomeOptions.Build, Nota MetronomeOptions.cs 56-80 at ea4778c2.
#[test]
fn f2154_metronome_options_set_the_count_in_and_remember_it() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    let mut app = Desktop::empty(None, Vec::new());
    app.settings.current.language = Language::English;
    app.replace(ProjectDocument::new(), &ctx);
    let first = transport_frame(&ctx, &mut app, vec![]);
    let (_, click) = button(&first, "Click");
    for pressed in [true, false] {
        let press = Event::PointerButton {
            pos: click,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        transport_frame(&ctx, &mut app, vec![Event::PointerMoved(click), press]);
    }
    let opened = transport_frame(&ctx, &mut app, vec![]);
    transport_frame(&ctx, &mut app, vec![activate(&opened, "Options")]);
    for (label, bars) in [("2 bars", 2), ("4 bars", 4), ("1 bar", 1), ("Off", 0)] {
        let options = transport_frame(&ctx, &mut app, vec![]);
        transport_frame(&ctx, &mut app, vec![activate(&options, label)]);
        assert_eq!(app.recording.count_in_bars(), bars);
        assert_eq!(app.settings.current.count_in_bars, bars);
    }
    let options = transport_frame(&ctx, &mut app, vec![]);
    transport_frame(&ctx, &mut app, vec![activate(&options, "2 bars")]);
    assert!(!app.workspace.as_ref().unwrap().session.can_undo());

    let mut later = Desktop::empty(None, Vec::new());
    later.recording.restore_count_in(&app.settings.current);
    assert_eq!(later.recording.count_in_bars(), 2);
}
