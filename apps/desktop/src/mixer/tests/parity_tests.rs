// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn document(tracks: Value) -> ProjectDocument {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = tracks;
    project.with_manifest(manifest).unwrap()
}

pub(super) fn point(frame: &egui::FullOutput, name: &str) -> egui::Pos2 {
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

pub(super) fn pointer_click(dock: &mut Dock, pos: egui::Pos2) -> egui::FullOutput {
    press(dock, pos);
    dock.frame(vec![pointer(pos, false)]);
    dock.frame(vec![])
}

#[test]
fn master_pan_waits_for_motion_and_double_click_resets_once() {
    for compact in [false, true] {
        let project = ProjectDocument::new();
        let mut manifest = project.manifest().clone();
        manifest["master"]["pan"] = json!(-0.3);
        let mut dock = Dock::new(project.with_manifest(manifest).unwrap(), vec2(940.0, 650.0));
        let frame = dock.frame(vec![]);
        if compact {
            dock.frame(vec![click(&frame, "Compact")]);
        }
        let frame = dock.frame(vec![]);
        let bounds = control(&frame, "Master pan, left to right")
            .1
            .bounds()
            .unwrap();
        let pos = pos2(
            bounds.x1 as f32 - 3.,
            ((bounds.y0 + bounds.y1) * 0.5) as f32,
        );
        let stamp = dock.session().stamp();
        press(&mut dock, pos);
        assert_eq!(take_master_pan_preview(&dock.ctx, stamp), None);
        dock.frame(vec![pointer(pos, false)]);
        assert_eq!(dock.session().stamp(), stamp);
        pointer_click(&mut dock, pos);
        assert_eq!(dock.session().document().manifest()["master"]["pan"], 0.);
        dock.app.dispatch(crate::Action::Undo, &dock.ctx);
        assert_eq!(dock.session().document().manifest()["master"]["pan"], -0.3);
        assert!(!dock.session().can_undo());
    }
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
fn f1898_compact_fader_uses_the_live_accent_only_during_hover_or_drag() {
    let mut dock = Dock::new(
        document(json!([{"type":0,"name":"Source","volume":0.1}])),
        vec2(660.0, 640.0),
    );
    dock.app.settings.current.appearance.color_mode = ColorMode::Light;
    dock.app.settings.current.appearance.accent = Accent::Violet;
    dock.app.settings.apply_stored_appearance(&dock.ctx);
    let frame = dock.frame(vec![]);
    dock.frame(vec![click(&frame, "Compact")]);
    let frame = dock.frame(vec![]);
    let start = point(&frame, "Source gain, linear multiplier");
    let accent = dock.ctx.style().visuals.selection.stroke.color;
    let bounds = control(&frame, "Source gain, linear multiplier")
        .1
        .bounds()
        .unwrap();
    let triangle = |out: &egui::FullOutput| {
        out.shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Path(p)
                    if p.points.len() == 3
                        && (bounds.x0..bounds.x1).contains(&f64::from(p.points[0].x))
                        && (bounds.y0..bounds.y1).contains(&f64::from(p.points[0].y)) =>
                {
                    Some(p.fill)
                }
                _ => None,
            })
            .expect("gain marker inside its slider")
    };
    assert_ne!(triangle(&frame), accent);
    assert_eq!(
        triangle(&dock.frame(vec![egui::Event::PointerMoved(start)])),
        accent
    );
    press(&mut dock, start);
    let end = start - vec2(0., 80.);
    assert_eq!(
        triangle(&dock.frame(vec![egui::Event::PointerMoved(end)])),
        accent
    );
    dock.frame(vec![pointer(end, false)]);
    assert_eq!(
        triangle(&dock.frame(vec![egui::Event::PointerGone])),
        triangle(&frame)
    );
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
    let overflow = pointer_click(&mut dock, point(&edited, "More transport controls"));
    assert!(egui::Popup::is_any_open(&dock.ctx));
    let shortcut = dock
        .app
        .settings
        .current
        .label(&dock.ctx, crate::settings::Shortcut::Undo);
    dock.frame(vec![click(&overflow, &format!("Undo {shortcut}"))]);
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
        let mut dock = Dock::new(project.clone(), vec2(940.0, 900.0));
        dock.app.settings.current.dock_sizes =
            serde_json::from_value(json!({"mixer": 350})).unwrap();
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

#[test]
fn midi_overview_filters_direct_and_role_routes_by_the_same_port() {
    let base = document(json!([
        {"type":1,"name":"Rack","instrument":{"kind":19,"externalMidi":{"roleId":"rack","channel":6}}},
        {"type":1,"name":"Direct","instrument":{"kind":19,"externalMidi":{"outputUid":"17","outputName":"DIN","channel":4}}},
        {"type":1,"name":"Other","instrument":{"kind":19,"externalMidi":{"outputUid":"22","outputName":"Elsewhere"}}},
    ]));
    let mut manifest = base.manifest().clone();
    manifest["midiOutputRoles"] =
        json!([{"id":"rack","name":"Rack synth","outputUid":"17","outputName":"DIN"}]);
    let mut dock = Dock::new(base.with_manifest(manifest).unwrap(), vec2(520.0, 720.0));
    let stamp = dock.session().stamp();
    let frame = dock.frame(vec![]);
    dock.frame(vec![click(&frame, "MIDI routes")]);
    let frame = dock.frame(vec![]);
    control(&frame, "MIDI route for Other");
    dock.frame(vec![click(&frame, "MIDI route destination")]);
    let menu = dock.frame(vec![]);
    control(&menu, "Out · Elsewhere · Ch 1 · Availability unknown");
    dock.frame(vec![click(
        &menu,
        "Out · DIN · Ch 4 · Availability unknown",
    )]);
    let filtered = dock.frame(vec![]);
    control(&filtered, "MIDI route for Direct");
    assert!(
        control(&filtered, "MIDI route for Rack")
            .1
            .bounds()
            .unwrap()
            .x1
            <= 520.0
    );
    assert!(
        !filtered
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("MIDI route for Other"))
    );
    assert_eq!(dock.session().stamp(), stamp);
}

#[test]
fn automation_focus_follows_mixer_edits_only_on_open_owner_lanes() {
    let mut dock = Dock::new(
        document(json!([
            {"type":0,"name":"First","pan":0.1,
                "automation":[{"target":0,"points":[{"beat":1,"value":0.7}]}]},
            {"type":0,"name":"Second","pan":-0.1,
                "automation":[{"target":0,"points":[{"beat":1,"value":0.8}]}]}
        ])),
        vec2(1400.0, 850.0),
    );
    let label = "First pan, left to right";
    let frame = dock.frame(vec![]);
    assert_eq!(
        control(&frame, "First gain, linear multiplier")
            .1
            .description(),
        Some("Automated")
    );
    let (id, pan) = control(&frame, label);
    assert_eq!(pan.description(), None);
    dock.frame(vec![action(id, Action::Increment, None)]);
    assert_ne!(
        dock.session().document().manifest()["tracks"][0]["pan"],
        0.1
    );

    dock.app
        .dispatch(crate::Action::ToggleAutomationMode, &dock.ctx);
    let frame = dock.frame(vec![]);
    control(&frame, "First automation · Volume");
    control(&frame, "Second automation · Volume");
    let (id, _) = control(&frame, label);
    dock.frame(vec![action(id, Action::Increment, None)]);
    let changed = dock.frame(vec![]);
    control(&changed, "First automation · Pan");
    control(&changed, "Second automation · Volume");
}

#[test]
fn automation_focus_follows_builtin_and_hosted_controls_without_writing_a_curve() {
    use ndms_session::{DeviceKind, PluginId};

    let plugin = PluginId::AppleLowPass;
    let mut dock = Dock::new(
        document(json!([{
            "type":0,"name":"First","devices":[
                {"builtinKind":19},
                {"builtinKind":-1,"pluginId":plugin,"bypassed":true}
            ], "automation":[{
                "target":3,"deviceIndex":1,"pluginParamId":plugin.automation_parameter_id(3),
                "points":[{"beat":1,"value":0.3}]
            }]
        }])),
        vec2(1400.0, 850.0),
    );
    let track = dock.session().track_id(0).unwrap();
    let effect = dock
        .session()
        .device_id(track, DeviceKind::Audio, 0)
        .unwrap();
    let hosted = dock
        .session()
        .device_id(track, DeviceKind::Audio, 1)
        .unwrap();
    dock.app
        .dispatch(crate::Action::ToggleAutomationMode, &dock.ctx);
    control(&dock.frame(vec![]), "First automation · Volume");

    let stale = dock.session().stamp();
    dock.app.dispatch(
        crate::Action::PanelCommands(
            stale,
            vec![Command::SetDeviceParameter {
                device: effect,
                index: 16,
                value: 0.73,
            }],
        ),
        &dock.ctx,
    );
    control(&dock.frame(vec![]), "First automation · Pattern Target");
    assert_ne!(dock.session().stamp(), stale);

    let focus = |stamp| crate::devices_editor::HostedFocus {
        stamp,
        track,
        device: hosted,
        plugin,
        parameter: 3,
        name: "Plugin cutoff".into(),
        normalized: 0.45,
    };
    let workspace = dock.app.workspace.as_mut().unwrap();
    assert!(
        !workspace
            .arrangement
            .follow_hosted_control(&workspace.session, focus(stale))
    );
    let stamp = workspace.session.stamp();
    assert!(
        workspace
            .arrangement
            .follow_hosted_control(&workspace.session, focus(stamp))
    );

    let frame = dock.frame(vec![]);
    let lane = point(&frame, "First automation · Plugin cutoff");
    pointer_click(&mut dock, lane);
    pointer_click(&mut dock, lane);
    assert_eq!(dock.session().stamp(), stamp);
    assert_eq!(
        dock.session().document().manifest()["tracks"][0]["automation"][0]["points"],
        json!([{"beat":1,"value":0.3}])
    );
}

#[test]
fn f2418_solo_over_mute_and_a_second_solo_leave_the_fader_as_the_only_step() {
    let mut dock = Dock::new(
        document(json!([
            {"type":1,"name":"Lead","mute":true,"volume":1.0},
            {"type":1,"name":"Second"}
        ])),
        vec2(1160., 760.),
    );
    let first = dock.frame(vec![]);
    let gain = control(&first, "Lead gain, linear multiplier value").0;
    dock.frame(vec![action(
        gain,
        Action::SetValue,
        Some(ActionData::NumericValue(0.5)),
    )]);
    let mut activate = |label: &str| {
        let frame = dock.frame(vec![]);
        dock.frame(vec![click(&frame, label)]);
        dock.frame(vec![])
    };
    activate("Solo Lead");
    activate("Solo Second");
    let undone = activate("Undo");
    assert_eq!(
        control(&undone, "Lead gain, linear multiplier value")
            .1
            .numeric_value(),
        Some(1.0)
    );
    for label in ["Solo Lead", "Solo Second"] {
        assert_eq!(
            control(&undone, label).1.toggled(),
            Some(accesskit::Toggled::True)
        );
    }
    let unsolo = activate("Solo Lead");
    assert_eq!(
        control(&unsolo, "Mute Lead").1.toggled(),
        Some(accesskit::Toggled::True)
    );
    activate("Mute Second");
    let redone = activate("Redo");
    assert_eq!(
        control(&redone, "Lead gain, linear multiplier value")
            .1
            .numeric_value(),
        Some(0.5)
    );
    for label in ["Mute Lead", "Mute Second"] {
        assert_eq!(
            control(&redone, label).1.toggled(),
            Some(accesskit::Toggled::True)
        );
    }
    for label in ["Solo Lead", "Solo Second"] {
        assert_eq!(
            control(&redone, label).1.toggled(),
            Some(accesskit::Toggled::False)
        );
    }
    assert!(!dock.session().can_redo());
}

#[test]
fn a_tall_mixer_dock_keeps_its_footer_on_screen() {
    let mut dock = Dock::new(
        document(json!([{"type":1,"name":"Lead"}])),
        vec2(1160., 760.),
    );
    dock.app.settings.current.dock_sizes = serde_json::from_value(json!({"mixer":310})).unwrap();
    dock.frame(vec![]);
    let frame = dock.frame(vec![]);
    for label in ["Compact", "Stereo", "Balance", "Devices", "MIDI routes"] {
        let visible = frame.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label
                && shape.clip_rect.contains_rect(text.galley.rect.translate(text.pos.to_vec2())))
        });
        assert!(visible, "{label} is outside the dock");
    }
}
