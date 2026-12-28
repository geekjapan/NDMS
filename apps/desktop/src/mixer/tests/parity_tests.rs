// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn document(tracks: Value) -> ProjectDocument {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = tracks;
    project.with_manifest(manifest).unwrap()
}

fn point(frame: &egui::FullOutput, name: &str) -> egui::Pos2 {
    let rect = control(frame, name).1.bounds().unwrap();
    pos2(
        ((rect.x0 + rect.x1) * 0.5) as f32,
        ((rect.y0 + rect.y1) * 0.5) as f32,
    )
}

fn pointer(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    }
}

fn press(dock: &mut Dock, pos: egui::Pos2) {
    dock.frame(vec![egui::Event::PointerMoved(pos), pointer(pos, true)]);
}

fn pointer_click(dock: &mut Dock, pos: egui::Pos2) -> egui::FullOutput {
    press(dock, pos);
    dock.frame(vec![pointer(pos, false)]);
    dock.frame(vec![])
}

#[test]
fn track_double_click_resets_gain_and_pan_with_one_undo_each() {
    for compact in [false, true] {
        for (name, key, original, default) in [
            ("Keys gain, linear multiplier", "volume", 0.57, 1.0),
            ("Keys pan, left to right", "pan", -0.71, 0.0),
        ] {
            let mut dock = Dock::new(
                document(json!([{"type":1,"name":"Keys","volume":0.57,"pan":-0.71}])),
                vec2(940.0, 650.0),
            );
            let frame = dock.frame(vec![]);
            if compact {
                dock.frame(vec![click(&frame, "Compact")]);
            }
            let frame = dock.frame(vec![]);
            let stamp = dock.session().stamp();
            let pos = point(&frame, name);
            pointer_click(&mut dock, pos);
            assert_eq!(dock.session().stamp(), stamp, "{compact} {name}");
            let reset = pointer_click(&mut dock, pos);
            assert_eq!(
                dock.session().document().manifest()["tracks"][0][key],
                default,
                "{compact} {name}"
            );
            dock.frame(vec![click(&reset, "Undo")]);
            assert_eq!(
                dock.session().document().manifest()["tracks"][0][key],
                original
            );
            assert!(!dock.session().can_undo(), "{compact} {name}");
        }
    }
}

#[test]
fn compact_meter_is_the_fader_and_cancels_a_stale_drag() {
    let mut dock = Dock::new(
        document(json!([{"type":0,"name":"Source","volume":0.1}])),
        vec2(660.0, 640.0),
    );
    let frame = dock.frame(vec![]);
    dock.frame(vec![click(&frame, "Compact")]);
    let frame = dock.frame(vec![]);
    let name = "Source gain, linear multiplier";
    assert!(
        control(&frame, name)
            .1
            .value()
            .unwrap()
            .contains("Waiting for audio")
    );
    let start = point(&frame, name);
    let end = start - vec2(0.0, 7.0);
    let stamp = dock.session().stamp();
    press(&mut dock, start);
    dock.frame(vec![egui::Event::PointerMoved(end)]);
    assert_eq!(dock.session().stamp(), stamp);
    dock.frame(vec![pointer(end, false)]);
    let edited = dock.frame(vec![]);
    let gain = dock.session().document().manifest()["tracks"][0]["volume"]
        .as_f64()
        .unwrap();
    assert!(gain > 0.1 && gain < 1.5, "{gain}");
    dock.frame(vec![click(&edited, "Undo")]);
    assert_eq!(
        dock.session().document().manifest()["tracks"][0]["volume"],
        0.1
    );
    assert!(!dock.session().can_undo());

    press(&mut dock, start);
    dock.frame(vec![egui::Event::PointerMoved(end)]);
    let track = dock.session().track_id(0).unwrap();
    let workspace = dock.app.workspace.as_mut().unwrap();
    let current = workspace.session.stamp();
    let new_stamp = workspace
        .session
        .apply(current, &[Command::SetVolume { track, value: 0.24 }])
        .unwrap();
    dock.frame(vec![pointer(end, false)]);
    assert_eq!(dock.session().stamp(), new_stamp);
    assert_eq!(
        dock.session().document().manifest()["tracks"][0]["volume"],
        0.24
    );

    let frame = dock.frame(vec![]);
    let (id, fader) = control(&frame, name);
    assert!(fader.supports_action(Action::SetValue));
    dock.frame(vec![action(
        id,
        Action::SetValue,
        Some(ActionData::NumericValue(0.4)),
    )]);
    assert_eq!(
        dock.session().document().manifest()["tracks"][0]["volume"],
        0.4
    );
}

#[test]
fn device_switch_targets_the_current_row_and_is_undoable() {
    let project = document(json!([{
        "type":1,"name":"Lead","midiEffects":[{"kind":1}],
        "instrument":{"kind":0}, "devices":[{"builtinKind":3},{"builtinKind":3}]
    }]));
    for (compact, stage, label, key) in [
        (
            false,
            ndms_session::DeviceKind::Midi,
            "Enable Chord on Lead",
            "midiEffects",
        ),
        (
            true,
            ndms_session::DeviceKind::Audio,
            "Enable Delay on Lead",
            "devices",
        ),
    ] {
        let mut dock = Dock::new(project.clone(), vec2(940.0, 680.0));
        dock.app.settings.current.dock_sizes =
            serde_json::from_value(json!({"mixer": 310})).unwrap();
        let frame = dock.frame(vec![]);
        if compact {
            dock.frame(vec![click(&frame, "Compact")]);
        }
        let frame = dock.frame(vec![]);
        let stale = click(&frame, label);
        let bypassed = pointer_click(&mut dock, point(&frame, label));
        assert_eq!(
            dock.session().document().manifest()["tracks"][0][key][0]["bypassed"],
            true
        );
        assert_eq!(
            control(&bypassed, label).1.toggled(),
            Some(accesskit::Toggled::False)
        );
        assert!(
            dock.session().document().manifest()["tracks"][0]["instrument"]["bypassed"].is_null()
        );
        dock.frame(vec![click(&bypassed, "Undo")]);
        let frame = dock.frame(vec![]);
        assert_eq!(
            control(&frame, label).1.toggled(),
            Some(accesskit::Toggled::True)
        );
        assert!(!dock.session().can_undo());

        let track = dock.session().track_id(0).unwrap();
        let stamp = dock.session().stamp();
        let device = dock.session().device_id(track, stage, 0).unwrap();
        let workspace = dock.app.workspace.as_mut().unwrap();
        let new_stamp = workspace
            .session
            .apply(stamp, &[Command::RemoveDevice { device }])
            .unwrap();
        dock.frame(vec![stale]);
        assert_eq!(dock.session().stamp(), new_stamp);
        assert!(
            dock.session().document().manifest()["tracks"][0]["devices"][0]["bypassed"].is_null()
        );
    }
}

#[test]
fn midi_overview_selects_and_filters_tracks_without_editing_routes() {
    let base = document(json!([
        {"type":1,"name":"Keys","instrument":{"kind":0}},
        {"type":1,"name":"Rack","midiFromTracks":[0,99],
         "midiInputs":[{"uid":"saved-controller","channels":32769}],
         "instrument":{"kind":19,"externalMidi":{"roleId":"rack","channel":6}}},
        {"type":1,"name":"Absent","instrument":{"kind":19,"externalMidi":{"roleId":"gone"}}},
    ]));
    let mut manifest = base.manifest().clone();
    manifest["midiOutputRoles"] =
        json!([{"id":"rack","name":"Rack synth","outputUid":"17","outputName":"DIN"}]);
    let mut dock = Dock::new(base.with_manifest(manifest).unwrap(), vec2(1000.0, 720.0));
    dock.app.settings.current.arm_on_select = false;
    dock.app.settings.current.dock_sizes = serde_json::from_value(json!({"mixer": 330})).unwrap();
    let stamp = dock.session().stamp();
    let frame = dock.frame(vec![]);
    dock.frame(vec![click(&frame, "MIDI routes")]);
    let frame = dock.frame(vec![]);
    let (rack, row) = control(&frame, "MIDI route for Rack");
    let text = row.value().unwrap();
    assert!(text.contains("saved-controller · Ch 1, 16"));
    assert!(text.contains("From · Keys") && text.contains("Missing MIDI source track"));
    assert!(text.contains("Rack synth · DIN") && text.contains("Ch 6"));
    assert!(
        control(&frame, "MIDI route for Absent")
            .1
            .value()
            .unwrap()
            .contains("Missing output role gone")
    );
    assert!(control(&frame, "Mixer · Keys").1.bounds().unwrap().x1 < row.bounds().unwrap().x0);
    let chosen = pointer_click(&mut dock, point(&frame, "MIDI route for Rack"));
    assert_eq!(
        dock.app.workspace.as_ref().unwrap().selected_track(),
        dock.session().track_id(1)
    );
    assert_eq!(control(&chosen, "MIDI route for Rack").0, rack);
    dock.frame(vec![click(&chosen, "MIDI route source")]);
    let menu = dock.frame(vec![]);
    dock.frame(vec![click(&menu, "From · Keys")]);
    let filtered = dock.frame(vec![]);
    assert_eq!(control(&filtered, "MIDI route for Rack").0, rack);
    assert!(
        !filtered
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("MIDI route for Absent"))
    );
    dock.frame(vec![click(&filtered, "MIDI route destination")]);
    let menu = dock.frame(vec![]);
    dock.frame(vec![click(
        &menu,
        "Out · Rack synth · DIN · Availability unknown · Ch 6",
    )]);
    let filtered = dock.frame(vec![]);
    assert_eq!(control(&filtered, "MIDI route for Rack").0, rack);
    assert_eq!(
        control(&filtered, "MIDI route destination").1.value(),
        Some("Out · Rack synth · DIN · Availability unknown · Ch 6")
    );
    dock.frame(vec![click(&filtered, "Pop out")]);
    let floated = dock.frame(vec![]);
    assert!(
        control(&floated, "MIDI route for Rack")
            .1
            .bounds()
            .unwrap()
            .x1
            <= 1000.0
    );
    dock.frame(vec![click(&floated, "Dock mixer")]);
    let redocked = dock.frame(vec![]);
    dock.frame(vec![click(&redocked, "Compact")]);

    #[derive(Default)]
    struct MemoryStorage(Option<String>);

    impl eframe::Storage for MemoryStorage {
        fn get_string(&self, _: &str) -> Option<String> {
            self.0.clone()
        }

        fn set_string(&mut self, _: &str, value: String) {
            self.0 = Some(value);
        }

        fn flush(&mut self) {}
    }

    let mut storage = MemoryStorage::default();
    dock.ctx
        .memory(|memory| eframe::set_value(&mut storage, "egui", memory));
    let memory = eframe::get_value(&storage, "egui").unwrap();
    let mut restored = Dock::new(dock.session().document().clone(), vec2(590.0, 690.0));
    restored.ctx.memory_mut(|state| *state = memory);
    install_offscreen(&restored.ctx, false);
    let narrow = restored.frame(vec![]);
    assert_eq!(
        control(&narrow, "Compact").1.toggled(),
        Some(accesskit::Toggled::True)
    );
    assert!(
        control(&narrow, "MIDI route for Rack")
            .1
            .bounds()
            .unwrap()
            .x1
            <= 590.0
    );
    assert_eq!(dock.session().stamp(), stamp);
    assert!(!dock.session().can_undo());
}
