// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn has_text(output: &egui::FullOutput, text: &str) -> bool {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .any(|(_, node)| node.label() == Some(text) || node.value() == Some(text))
}

fn numeric_edit(output: &egui::FullOutput, control_name: &str, value: f64) -> egui::Event {
    action(
        control(output, control_name).0,
        Action::SetValue,
        Some(ActionData::NumericValue(value)),
    )
}

fn reopen(dock: &Dock) -> Dock {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("Mixer.nota");
    ndms_storage::save_as(dock.session().document(), &bundle).unwrap();
    Dock::new(ProjectDocument::open(&bundle).unwrap(), dock.screen.size())
}

impl Dock {
    fn midi_frame(&mut self, inputs: &[(i32, &str)], events: Vec<egui::Event>) -> egui::FullOutput {
        let mut actions = Vec::new();
        let output = self.ctx.run(
            egui::RawInput {
                events,
                time: Some(self.ctx.cumulative_frame_nr() as f64 * 1.1),
                screen_rect: Some(self.screen),
                ..Default::default()
            },
            |ctx| {
                actions.clear();
                let mut deferred = Vec::new();
                self.app.shortcuts(ctx, &mut deferred);
                assert!(
                    deferred.is_empty(),
                    "A MIDI dialog key reached a workspace shortcut"
                );
                actions.extend(crate::midi_monitor::ports::prepare(
                    ctx,
                    &mut self.app.settings,
                    self.app
                        .workspace
                        .as_ref()
                        .map(|workspace| &workspace.session),
                    || {
                        Ok(ndms_io::MidiInventory {
                            backend: Some("synthetic"),
                            error: None,
                            inputs: inputs
                                .iter()
                                .map(|&(id, name)| ndms_io::MidiPortInfo {
                                    id,
                                    name: name.into(),
                                })
                                .collect(),
                            outputs: vec![ndms_io::MidiPortInfo {
                                id: 11,
                                name: "Live DIN".into(),
                            }],
                        })
                    },
                ));
                self.app.draw(ctx, &mut actions);
                self.app.tool_keyboard_shortcuts(ctx, &mut deferred);
                assert!(deferred.is_empty());
            },
        );
        for action in actions {
            self.app.dispatch(action, &self.ctx);
        }
        output
    }

    fn open_ports(&mut self, inputs: &[(i32, &str)]) -> egui::FullOutput {
        let mut frame = self.midi_frame(inputs, vec![]);
        for label in ["MIDI from for Lead", "Ports and channels…"] {
            self.midi_frame(inputs, vec![click(&frame, label)]);
            frame = self.midi_frame(inputs, vec![]);
        }
        self.midi_frame(inputs, vec![])
    }
}

#[test]
fn f2269_port_picker_cancels_then_saves_disjoint_channels_as_one_edit() {
    let project = ProjectDocument::new().with_manifest(json!({"formatVersion":39,"tracks":[
        {"type":1,"name":"Lead","midiInputs":[{"uid":"gone","name":"Old keys","channels":1,"custom":42}]}
    ]})).unwrap();
    let mut dock = Dock::new(project, vec2(940.0, 680.0));
    let inputs = &[(42, "Pads"), (-7, "Keys"), (80, "Unselected")];
    for id in [42, -7] {
        dock.app
            .settings
            .current
            .set_performance_midi_input(id, true);
    }
    let stamp = dock.session().stamp();
    let frame = dock.open_ports(inputs);
    assert!(!has_text(&frame, "Unselected · Ch 1"));
    assert_eq!(
        control(&frame, "Old keys · Not connected · Ch 1")
            .1
            .toggled(),
        Some(accesskit::Toggled::True)
    );
    let frame = dock.midi_frame(inputs, vec![click(&frame, "All inputs")]);
    dock.midi_frame(inputs, vec![click(&frame, "Cancel")]);
    assert_eq!(dock.session().stamp(), stamp);
    let mut frame = dock.open_ports(inputs);
    for label in [
        "Old keys · Not connected · Ch 16",
        "Keys · Ch 2",
        "Pads · Ch 1",
        "Pads · Ch 16",
        "Apply MIDI inputs",
    ] {
        frame = dock.midi_frame(inputs, vec![click(&frame, label)]);
    }
    let expected = json!([
        {"uid":"gone","name":"Old keys","channels":32769,"custom":42},
        {"uid":crate::record::midi_source_uid(-7),"channels":2},
        {"uid":crate::record::midi_source_uid(42),"channels":32769}
    ]);
    assert_eq!(
        dock.session().document().manifest()["tracks"][0]["midiInputs"],
        expected
    );
    assert_eq!(
        reopen(&dock).session().document().manifest()["tracks"][0]["midiInputs"],
        expected
    );
    dock.app.dispatch(crate::Action::Undo, &dock.ctx);
    assert!(!dock.session().can_undo());
    assert_eq!(
        dock.session().document().manifest()["tracks"][0]["midiInputs"][0]["channels"],
        1
    );
    dock.app.dispatch(crate::Action::Redo, &dock.ctx);
    let frame = dock.open_ports(&[]);
    assert_eq!(
        control(&frame, "Pads · Not connected · Ch 16").1.toggled(),
        Some(accesskit::Toggled::True)
    );
    dock.midi_frame(&[], vec![key(egui::Key::Escape)]);
    assert_eq!(
        dock.session().document().manifest()["tracks"][0]["midiInputs"],
        expected
    );
}

#[test]
fn f2269_route_filter_refresh_follows_uid_without_selecting_or_editing() {
    let uid = crate::record::midi_source_uid(42);
    let project = ProjectDocument::new().with_manifest(json!({"formatVersion":39,"tracks":[
        {"type":1,"name":"Other"},
        {"type":1,"name":"Lead","midiInputs":[{"uid":uid,"name":"Saved keys","channels":2}],
         "instrument":{"kind":19,"externalMidi":{"outputUid":"11","outputName":"Old DIN","channel":4}}}
    ]})).unwrap();
    let mut dock = Dock::new(project, vec2(1000.0, 720.0));
    dock.app
        .settings
        .current
        .set_performance_midi_input(42, true);
    let stamp = dock.session().stamp();
    let selected = dock.app.workspace.as_ref().unwrap().selected_track();
    let inputs = &[(42, "Live keys")];
    let mut frame = dock.midi_frame(inputs, vec![]);
    for label in ["MIDI routes", "MIDI route source", "In · Live keys · Ch 2"] {
        dock.midi_frame(inputs, vec![click(&frame, label)]);
        frame = dock.midi_frame(inputs, vec![]);
    }
    for (devices, label) in [
        (vec![(42, "Renamed")], "Renamed · Ch 2"),
        (vec![(10, "Live keys")], "Saved keys · Ch 2 · Not connected"),
        (vec![(42, "X"), (42, "Y")], "Saved keys · Ch 2 · Ambiguous"),
        (vec![(42, "Back")], "Back · Ch 2"),
    ] {
        let frame = dock.midi_frame(&devices, vec![]);
        assert_eq!(
            control(&frame, "MIDI route source").1.value(),
            Some(format!("In · {label}").as_str())
        );
        assert!(!has_text(&frame, "MIDI route for Other"));
        let text = control(&frame, "MIDI route for Lead").1.value().unwrap();
        assert!(
            text.contains(label) && text.contains("Out · Live DIN · Ch 4"),
            "{text}"
        );
        assert_eq!(
            dock.app.workspace.as_ref().unwrap().selected_track(),
            selected
        );
        assert_eq!(dock.session().stamp(), stamp);
    }
    assert!(!dock.session().can_undo());
}

#[test]
fn cue_strip_follows_the_route_and_keeps_cue_gain_through_undo_and_reopen() {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([{ "type": 0, "name": "Guide" }]);
    let document = project.with_manifest(manifest).unwrap();
    for compact in [false, true] {
        let mut dock = Dock::new(document.clone(), vec2(940.0, 620.0));
        let mut frame = dock.frame(vec![]);
        if compact {
            dock.frame(vec![click(&frame, "Compact")]);
            frame = dock.frame(vec![]);
        }
        assert!(!has_text(&frame, "Cue gain value"));
        dock.frame(vec![click(&frame, "Cue Guide")]);
        let shown = dock.frame(vec![]);
        assert!(has_text(&shown, "No Cue output"));
        assert!(has_text(&shown, "Guide"));
        let gain = control(&shown, "Cue gain value").1;
        assert_eq!(gain.numeric_value(), Some(1.0));
        let master = control(&shown, "Master pan, left to right")
            .1
            .bounds()
            .unwrap();
        let gain = gain.bounds().unwrap();
        assert!(master.x1 < gain.x0 && gain.x1 < 940.0, "{gain:?}");

        dock.frame(vec![numeric_edit(&shown, "Cue gain value", 0.25)]);
        let edited = dock.frame(vec![]);
        assert_eq!(
            control(&edited, "Cue gain value").1.numeric_value(),
            Some(0.25)
        );
        assert_eq!(
            dock.session().document().manifest()["transport"]["masterVolume"],
            document.manifest()["transport"]["masterVolume"]
        );
        let before_undo = dock.session().document().manifest().clone();
        let mut reopened = reopen(&dock);
        let restored = reopened.frame(vec![]);
        assert_eq!(
            control(&restored, "Cue gain value").1.numeric_value(),
            Some(0.25)
        );
        assert_eq!(
            control(&restored, "Cue Guide").1.toggled(),
            Some(accesskit::Toggled::True)
        );

        dock.frame(vec![click(&edited, "Undo")]);
        let restored = dock.frame(vec![]);
        assert_eq!(
            control(&restored, "Cue gain value").1.numeric_value(),
            Some(1.0)
        );
        dock.frame(vec![click(&restored, "Undo")]);
        let undone = dock.frame(vec![]);
        assert!(!has_text(&undone, "Cue gain value"));
        assert!(!dock.session().can_undo());
        dock.frame(vec![click(&undone, "Redo")]);
        let cued = dock.frame(vec![]);
        assert!(has_text(&cued, "Reset Cue meter peak hold"));
        dock.frame(vec![click(&cued, "Redo")]);
        assert_eq!(
            control(&dock.frame(vec![]), "Cue gain value")
                .1
                .numeric_value(),
            Some(0.25)
        );
        assert_eq!(dock.session().document().manifest(), &before_undo);
    }
}

#[test]
fn return_solo_follows_the_saved_main_output_through_export_undo_and_redo() {
    check_return_export(true);
}

/// Nota keeps a fader step as one value (EngineHistory.cpp:464) and undoes only that value
/// (applyMix, 283-343). MixKind has no Mute or Solo, so a later Solo stays as it is.
#[test]
fn f2418_undo_of_a_return_fader_leaves_a_later_solo_alone() {
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39, "tracks":[
            {"type":0,"name":"Input"},
            {"type":2,"name":"Room","returnIndex":0,"mute":true,"volume":1.0}
        ]}))
        .unwrap();
    let mut dock = Dock::new(document, vec2(1400., 850.));
    let room = |dock: &Dock| {
        let row = &dock.session().document().manifest()["tracks"][1];
        let on = |key: &str| row[key] == true;
        (
            row["volume"].as_f64().unwrap(),
            on("solo"),
            on("mute"),
            on("muteBeforeSolo"),
        )
    };
    let frame = dock.frame(vec![]);
    dock.frame(vec![numeric_edit(
        &frame,
        "Room gain, linear multiplier value",
        0.5,
    )]);
    let frame = dock.frame(vec![]);
    dock.frame(vec![click(&frame, "Solo Room")]);
    assert_eq!(room(&dock), (0.5, true, false, true));
    dock.app.dispatch(crate::Action::Undo, &dock.ctx);
    assert_eq!(room(&dock), (1.0, true, false, true));
    assert!(!dock.session().can_undo());
    dock.app.dispatch(crate::Action::Redo, &dock.ctx);
    assert_eq!(room(&dock), (0.5, true, false, true));
}

#[test]
fn return_gain_preserves_ordinary_and_main_delays_through_export_undo_and_redo() {
    check_return_export(false);
}

fn check_return_export(solo: bool) {
    use crate::{ExportDraft, files};
    use ndms_media::Audio;
    use std::{
        fs,
        time::{Duration, Instant},
    };

    let latency = if solo { 0 } else { 16 };
    let render = |doc: &ProjectDocument| {
        let mut renderer = ndms_engine::Renderer::prepare(doc, 48_000).unwrap();
        renderer
            .render(renderer.duration_frames() as usize, 53)
            .unwrap()
            .frames
    };
    for explicit_master in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Pulse.nota");
        fs::create_dir(&bundle).unwrap();
        let mut pulse = Audio {
            sample_rate: 48_000,
            frames: vec![[0.0; 2]; 1024],
        };
        pulse.frames[257] = [0.25, 0.0];
        pulse.write_wav(&bundle.join("pulse.wav")).unwrap();
        let mut manifest = ProjectDocument::new().manifest().clone();
        manifest["tracks"] = json!([
            {"id":11,"type":0,"name":"Input","pan":-1,"sends":[0.5],
             "audioClips":[{"sample":"pulse.wav","lengthFrames":1024}]},
            {"id":12,"type":2,"name":"Room","returnIndex":0,"pan":-1,"mute":true}
        ]);
        if explicit_master {
            manifest["tracks"][0]["mainOutput"] = json!(-2);
        }
        if latency != 0 {
            manifest["tracks"].as_array_mut().unwrap().push(json!({
                "id":13, "type":0, "name":"Lookahead", "mute":true,
                "devices":[{"builtinKind":4,"params":[0,0,100,0,120,0,0,0,0,0,0,0,0,-14,0,1,-1]}]
            }));
        }
        let original = manifest.to_string();
        fs::write(bundle.join("project.json"), &original).unwrap();
        let mut dock = Dock::new(ProjectDocument::open(&bundle).unwrap(), vec2(1400.0, 850.0));
        let direct = 257 + latency;
        assert_eq!(render(dock.session().document())[direct], [0.25, 0.0]);
        if !solo {
            // Mute is live in Nota. The subsequent return fader edit owns the undo step.
            let frame = dock.frame(vec![]);
            dock.frame(vec![click(&frame, "Mute Room")]);
            assert!(!dock.session().can_undo());
        }
        let before = render(dock.session().document());
        let frame = dock.frame(vec![]);
        let edit = if solo {
            click(&frame, "Solo Room")
        } else {
            numeric_edit(&frame, "Room gain, linear multiplier value", 0.5)
        };
        dock.frame(vec![edit]);
        // Solo is live in Nota, like Mute. MixerView.cs:1188-1189 calls SetMute and SetSolo, and
        // TrackLifecycle.cpp:48-53 writes the value without a history step.
        assert_eq!(dock.session().can_undo(), !solo);
        let stamp = dock.session().stamp();
        let edited = dock.session().document().manifest().clone();
        if solo {
            assert_eq!(edited["tracks"][1]["muteBeforeSolo"], true);
        }
        let playback = render(dock.session().document());
        let last_delay = if explicit_master {
            latency
        } else {
            2 * latency
        };
        let mut expected = vec![[0.0; 2]; 1024 + last_delay];
        if solo && explicit_master {
            expected[direct] = [0.375, 0.0];
        } else if !solo {
            expected[direct] = [0.25, 0.0];
            expected[257 + last_delay][0] += 0.0625;
            assert_eq!(
                before[257 + last_delay][0],
                expected[257 + last_delay][0] + 0.0625
            );
        }
        assert_eq!(playback, expected);
        for (mode, name) in [
            (files::ExportMode::Mix, "mix.wav"),
            (files::ExportMode::Stems, "stems"),
        ] {
            let draft = ExportDraft {
                mode,
                options: Default::default(),
                beats: None,
                stems_folder: String::new(),
            };
            let target = dir.path().join(name);
            files::TEST_DESTINATION.set(Some(target.clone()));
            assert!(dock.app.begin_export(&draft, &dock.ctx, None).unwrap());
            let deadline = Instant::now() + Duration::from_secs(15);
            while dock.app.export.is_some() {
                assert!(Instant::now() < deadline);
                dock.app.tick_export(&dock.ctx);
                std::thread::sleep(Duration::from_millis(2));
            }
            let file = match mode {
                files::ExportMode::Mix => target,
                files::ExportMode::Stems => target.join("01 Audio 11.wav"),
            };
            assert_eq!(Audio::read(&file).unwrap().frames, playback);
        }
        assert_eq!(dock.session().stamp(), stamp);
        assert_eq!(dock.session().document().manifest(), &edited);
        // Only a second press takes Solo back.
        let mut toggle = |history| {
            if solo {
                let frame = dock.frame(vec![]);
                dock.frame(vec![click(&frame, "Solo Room")]);
            } else {
                dock.app.dispatch(history, &dock.ctx);
            }
            dock.session().document().clone()
        };
        let restored = toggle(crate::Action::Undo);
        assert_eq!(render(&restored), before);
        assert_eq!(restored.manifest()["tracks"][1]["mute"] == true, solo);
        let repeated = toggle(crate::Action::Redo);
        assert_eq!(repeated.manifest(), &edited);
        let copy = dir.path().join("Solo.nota");
        files::save_copy(dock.session().document(), &copy, false).unwrap();
        let reopened = ProjectDocument::open(&copy).unwrap();
        assert_eq!(render(&reopened), playback);
        let tracks = &reopened.manifest()["tracks"];
        assert_eq!(tracks[0]["mainOutput"], edited["tracks"][0]["mainOutput"]);
        assert_eq!(tracks[1], edited["tracks"][1]);
        assert_eq!(
            fs::read_to_string(bundle.join("project.json")).unwrap(),
            original
        );
    }
}

#[test]
fn f0383_the_master_strip_names_the_pair_main_plays_on() {
    use crate::playback::MainOutput;

    let session = ProjectSession::new(ProjectDocument::new());
    let song = Song::read(&session, &crate::song::Assets::empty(false));
    let pair = ndms_io::ChannelPair { left: 2, right: 3 };
    for compact in [false, true] {
        let ctx = egui::Context::default();
        install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        if compact {
            ctx.data_mut(|data| {
                data.insert_persisted(Id::new("mixer-strip-layout"), StripLayout::Compact)
            });
        }
        let frame = |main, height| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(440.0, height))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let readback = Readback {
                            folded_groups: &HashSet::new(),
                            beat: 0.0,
                            master: None,
                            cue: Default::default(),
                            main,
                        };
                        show_with_stereo(
                            ui,
                            &song,
                            &session,
                            None,
                            (&[], None),
                            false,
                            None,
                            Some(readback),
                            CueOutput::Disabled,
                        );
                    });
                },
            )
        };
        for (main, text) in [
            (MainOutput::First, "Output"),
            (MainOutput::Moved(pair), "→ Output 3/4"),
            (MainOutput::FellBack(pair), "3/4 unavailable"),
        ] {
            assert!(has_text(&frame(main, 400.0), text), "{text}");
            // The row belongs to the I/O section, which a short mixer hides.
            assert!(!has_text(&frame(main, 150.0), text), "{text}");
        }
    }
}

#[test]
fn configured_cue_pair_is_shown_without_a_cued_track() {
    let session = ProjectSession::new(ProjectDocument::new());
    let song = Song::read(&session, &crate::song::Assets::empty(false));
    let ctx = egui::Context::default();
    install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    ctx.data_mut(|data| data.insert_temp(Id::new(VIEW), MixerView::StereoMap));
    for (output, label) in [
        (
            CueOutput::Unavailable(ndms_io::ChannelPair { left: 2, right: 3 }),
            "3/4 unavailable",
        ),
        (
            CueOutput::Active("Interface · 3/4".to_owned()),
            "Interface · 3/4",
        ),
    ] {
        let mut output = Some(output);
        let frame = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(440.0, 300.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(output) = output.take() {
                        let input = show_with_stereo(
                            ui,
                            &song,
                            &session,
                            None,
                            (&[], None),
                            false,
                            None,
                            None,
                            output,
                        );
                        assert!(input.commands.is_empty());
                    }
                });
            },
        );
        assert!(has_text(&frame, label));
        assert!(has_text(&frame, "No cued tracks"));
        assert!(has_text(&frame, "Reset Cue meter peak hold"));
        let gain = control(&frame, "Cue gain value").1;
        assert_eq!(gain.numeric_value(), Some(1.0));
        let bounds = gain.bounds().unwrap();
        assert!(bounds.x1 < 440.0, "{bounds:?}");
    }
}

#[test]
fn mixer_midi_sources_keep_legacy_routes_and_reject_cycles() {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([
        { "type": 1, "name": "Keys" },
        { "type": 1, "name": "Arp" },
        { "type": 1, "name": "Lead", "midiFrom": 0 },
        { "type": 0, "name": "Audio" },
    ]);
    let document = project.with_manifest(manifest).unwrap();
    for compact in [false, true] {
        let mut dock = Dock::new(document.clone(), vec2(940.0, 620.0));
        let mut frame = dock.frame(vec![]);
        if compact {
            dock.frame(vec![click(&frame, "Compact")]);
            frame = dock.frame(vec![]);
        }
        let launch = "MIDI from for Lead";
        let source_picker = control(&frame, launch).1;
        assert_eq!(source_picker.value(), Some("Keys"));
        assert!(source_picker.bounds().unwrap().y1 < 620.0);

        dock.frame(vec![click(&frame, launch)]);
        let menu = dock.frame(vec![]);
        assert_eq!(
            control(&menu, "Keys as MIDI source for Lead").1.toggled(),
            Some(accesskit::Toggled::True)
        );
        assert!(!has_text(&menu, "Audio as MIDI source for Lead"));
        dock.frame(vec![click(&menu, "Arp as MIDI source for Lead")]);
        let combined = dock.frame(vec![]);
        assert_eq!(control(&combined, launch).1.value(), Some("2 MIDI sources"));
        assert_eq!(
            dock.session().document().manifest()["tracks"][2]["midiFromTracks"],
            json!([0, 1])
        );
        let stamp = dock.session().stamp();

        dock.frame(vec![click(&combined, "MIDI from for Arp")]);
        let cycle_menu = dock.frame(vec![]);
        dock.frame(vec![click(&cycle_menu, "Lead as MIDI source for Arp")]);
        assert!(
            dock.app
                .notice
                .as_ref()
                .is_some_and(|notice| { notice.error && notice.message.contains("cycle") })
        );
        assert_eq!(dock.session().stamp(), stamp);
        assert_eq!(
            dock.session().document().manifest()["tracks"][2]["midiFromTracks"],
            json!([0, 1])
        );

        let mut reopened = reopen(&dock);
        let restored = reopened.frame(vec![]);
        assert_eq!(control(&restored, launch).1.value(), Some("2 MIDI sources"));
        reopened.frame(vec![click(&restored, launch)]);
        let menu = reopened.frame(vec![]);
        reopened.frame(vec![click(&menu, "Keys as MIDI source for Lead")]);
        assert_eq!(
            control(&reopened.frame(vec![]), launch).1.value(),
            Some("Arp")
        );
        assert_eq!(
            reopened.session().document().manifest()["tracks"][2]["midiFromTracks"],
            json!([1])
        );

        let current = dock.frame(vec![]);
        dock.frame(vec![click(&current, "Undo")]);
        assert_eq!(control(&dock.frame(vec![]), launch).1.value(), Some("Keys"));
        assert!(!dock.session().can_undo());
    }
}

#[test]
fn missing_midi_source_stays_visible_until_the_user_clears_it() {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([{ "type": 1, "name": "Lead", "midiFromTracks": [6] }]);
    let mut dock = Dock::new(project.with_manifest(manifest).unwrap(), vec2(940.0, 620.0));
    let start = dock.frame(vec![]);
    let picker = "MIDI from for Lead";
    assert_eq!(
        control(&start, picker).1.value(),
        Some("Missing MIDI source")
    );
    assert_eq!(
        dock.session().document().manifest()["tracks"][0]["midiFromTracks"],
        json!([6])
    );
    dock.frame(vec![click(&start, picker)]);
    let menu = dock.frame(vec![]);
    dock.frame(vec![click(&menu, "Clear MIDI track sources")]);
    assert_eq!(
        control(&dock.frame(vec![]), picker).1.value(),
        Some("No MIDI source")
    );
}

#[test]
fn master_gain_edits_the_project_fader_and_undo_restores_the_default() {
    let mut dock = Dock::new(ProjectDocument::new(), vec2(940.0, 620.0));
    let frame = dock.frame(vec![]);
    dock.frame(vec![numeric_edit(&frame, "Master gain", 0.75)]);
    let edited = dock.frame(vec![]);
    assert_eq!(
        control(&edited, "Master gain").1.numeric_value(),
        Some(0.75)
    );
    assert_eq!(
        dock.session().document().manifest()["transport"]["masterVolume"],
        0.75
    );
    assert_eq!(
        control(&reopen(&dock).frame(vec![]), "Master gain")
            .1
            .numeric_value(),
        Some(0.75)
    );
    dock.frame(vec![click(&edited, "Undo")]);
    assert_eq!(
        control(&dock.frame(vec![]), "Master gain")
            .1
            .numeric_value(),
        Some(1.0)
    );
    assert!(!dock.session().can_undo());
}

#[test]
fn f2269_draft_requires_the_selected_uid_and_distinguishes_empty_from_all() {
    let project = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "tracks":[{"type":1, "name":"Lead"}]
        }))
        .unwrap();
    let mut dock = Dock::new(project, vec2(960.0, 680.0));
    for id in 1..=17 {
        dock.app
            .settings
            .current
            .set_performance_midi_input(id, true);
    }
    let live = &[(1, "Keys"), (17, "Spare")];
    let stamp = dock.session().stamp();
    dock.open_ports(live);
    let space = || {
        vec![
            key(egui::Key::Space),
            egui::Event::Key {
                key: egui::Key::Space,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    };
    let full = live
        .iter()
        .copied()
        .chain((2..=16).map(|id| (id, "Twin")))
        .collect::<Vec<_>>();
    let frame = dock.midi_frame(&full, space());
    assert!(
        control(&frame, "Spare · Input limit reached · Ch 1")
            .1
            .is_disabled()
    );
    assert!(!control(&frame, "Twin (2) · Ch 1").1.is_disabled());
    assert!(!control(&frame, "Twin (3) · Ch 1").1.is_disabled());
    let frame = dock.midi_frame(live, vec![]);
    assert!(!control(&frame, "Spare · Ch 1").1.is_disabled());
    dock.midi_frame(live, vec![click(&frame, "Keys · Ch 1")]);
    let frame = dock.midi_frame(&[(2, "Keys")], vec![]);
    assert!(control(&frame, "Apply MIDI inputs").1.is_disabled());
    let missing = format!(
        "{} · Not connected · Ch 1",
        crate::record::midi_source_uid(1)
    );
    assert_eq!(
        control(&frame, &missing).1.toggled(),
        Some(accesskit::Toggled::True)
    );
    assert_eq!(
        control(&frame, "Keys · Ch 1").1.toggled(),
        Some(accesskit::Toggled::False)
    );
    let frame = dock.midi_frame(&[(1, "A"), (1, "B")], vec![]);
    assert!(control(&frame, "Apply MIDI inputs").1.is_disabled());
    let frame = dock.midi_frame(live, vec![]);
    assert!(!control(&frame, "Apply MIDI inputs").1.is_disabled());
    assert_eq!(dock.session().stamp(), stamp);
    let frame = dock.midi_frame(live, vec![click(&frame, "Keys · Ch 1")]);
    dock.midi_frame(live, vec![click(&frame, "Apply MIDI inputs")]);
    let routes = |dock: &Dock| {
        ndms_session::MidiInputRouting::from_track(
            &dock.session().document().manifest()["tracks"][0],
        )
    };
    let none = ndms_session::MidiInputRouting::Ports(vec![]);
    let all = ndms_session::MidiInputRouting::All(u16::MAX);
    assert_eq!(routes(&reopen(&dock)), none);
    let frame = dock.open_ports(live);
    let frame = dock.midi_frame(live, vec![click(&frame, "All inputs")]);
    dock.midi_frame(live, vec![click(&frame, "Apply MIDI inputs")]);
    assert!(!crate::midi_monitor::ports::editing(&dock.ctx));
    dock.midi_frame(live, vec![]);
    let mut shortcuts = Vec::new();
    let _ = dock.ctx.run(
        egui::RawInput {
            events: space(),
            screen_rect: Some(dock.screen),
            ..Default::default()
        },
        |ctx| {
            shortcuts.clear();
            dock.app.shortcuts(ctx, &mut shortcuts);
        },
    );
    assert!(matches!(shortcuts.as_slice(), [crate::Action::PlayStop]));
    assert_eq!(routes(&reopen(&dock)), all);
    dock.app.dispatch(crate::Action::Undo, &dock.ctx);
    assert_eq!(routes(&dock), none);
    dock.app.dispatch(crate::Action::Redo, &dock.ctx);
    assert_eq!(routes(&dock), all);
}

#[test]
fn f1741_inspector_switches_external_port_to_no_input_then_all_channel_one() {
    let project = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[
            {"type":1,"name":"Lead","armed":true,"midiFromTracks":[1]},
            {"type":1,"name":"Source"}
        ]}))
        .unwrap();
    let mut dock = Dock::new(project, vec2(1600., 960.));
    dock.app.browser_visible = true;
    dock.app.show_mixer = false;
    dock.app.show_inspector = false;
    dock.app
        .settings
        .current
        .set_performance_midi_input(42, true);
    let inputs = &[(42, "Synthetic keys")];
    let mut frame = dock.midi_frame(inputs, vec![]);
    for label in ["Track inspector", "Lead"] {
        dock.midi_frame(inputs, vec![click(&frame, label)]);
        frame = dock.midi_frame(inputs, vec![]);
    }
    let before = dock.session().document().manifest().clone();
    let uid = crate::record::midi_source_uid(42);
    for (label, external, virtual_mask) in [
        ("Synthetic keys · Ch 2", 2, 0),
        ("No input", 0, 0),
        ("All input channels · Ch 1", 1, 1),
    ] {
        dock.midi_frame(inputs, vec![click(&frame, "Ports and channels…")]);
        dock.midi_frame(inputs, vec![]);
        frame = dock.midi_frame(inputs, vec![]);
        frame = dock.midi_frame(inputs, vec![click(&frame, label)]);
        dock.midi_frame(inputs, vec![click(&frame, "Apply MIDI inputs")]);
        frame = dock.midi_frame(inputs, vec![]);
        let check = |s: &ProjectSession| {
            let row = &s.document().manifest()["tracks"][0];
            let input = ndms_session::MidiInputRouting::from_track(row);
            assert_eq!(input.channels_for(Some(&uid)), external, "{label}");
            assert_eq!(input.channels_for(None), virtual_mask, "{label}");
            assert_eq!(row["midiFromTracks"], json!([1]));
            assert!(row["monitor"].is_null());
        };
        check(dock.session());
        check(reopen(&dock).session());
    }
    let saved = dock.session().document().manifest().clone();
    for _ in 0..3 {
        dock.app.dispatch(crate::Action::Undo, &dock.ctx);
    }
    assert_eq!(dock.session().document().manifest(), &before);
    for _ in 0..3 {
        dock.app.dispatch(crate::Action::Redo, &dock.ctx);
    }
    assert_eq!(dock.session().document().manifest(), &saved);
}

#[test]
fn f0418_cue_strip_shows_click_sources_and_its_own_stereo_peak_hold() {
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "tracks":[
                {"type":0,"name":"Guide","cue":true,"mute":true},
                {"type":0,"name":"Lead","cue":false},
                {"type":2,"name":"Room","cue":true,"returnIndex":0}
            ]
        }))
        .unwrap();
    let session = ProjectSession::new(doc);
    let song = Song::read(&session, &crate::song::Assets::empty(false));
    let cue = "Reset Cue meter peak hold";
    let main = "Reset Master meter peak hold";
    for compact in [false, true] {
        let ctx = egui::Context::default();
        install_offscreen(&ctx, false);
        ctx.enable_accesskit();
        if compact {
            ctx.data_mut(|data| {
                data.insert_persisted(Id::new("mixer-strip-layout"), StripLayout::Compact)
            });
        }
        let frame = |click, level, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(940.0, 250.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let active = CueOutput::Active("5 (mono) · Synthetic".into());
                        let master = MixerLevel {
                            peak: [0.75, 0.5],
                            ..Default::default()
                        };
                        let input = show_with_stereo(
                            ui,
                            &song,
                            &session,
                            None,
                            (&[], Some(master)),
                            true,
                            None,
                            Some(Readback {
                                folded_groups: &HashSet::new(),
                                beat: 0.0,
                                master: None,
                                cue: crate::playback::CueMonitor {
                                    click,
                                    level,
                                    playing: true,
                                },
                                main: Default::default(),
                            }),
                            active,
                        );
                        assert!(input.commands.is_empty());
                    });
                },
            )
        };
        let loud = MixerLevel {
            peak: [0.25, 0.125],
            rms: [0.125, 0.0625],
            true_peak: [0.25, 0.125],
        };
        let first = frame(true, Some(loud), vec![]);
        assert!(has_text(&first, "Click"));
        assert!(has_text(&first, "Guide, Room"));
        assert!(has_text(&first, "5 (mono) · Synthetic"));
        let meter = control(&first, cue).1;
        let details = meter.value().unwrap();
        assert!(details.contains("Peak L -12.0 / R -18.1 dBFS"));
        assert!(details.contains("RMS L -18.1 / R -24.1 dBFS"));
        let bounds = meter.bounds().unwrap();
        let master = control(&first, main).1.bounds().unwrap();
        assert!(
            bounds.x0 > master.x1 && bounds.x1 <= 940. && bounds.y1 <= 250. && bounds.height() > 8.,
            "{bounds:?}"
        );
        let silent = Some(MixerLevel::default());
        let second = frame(false, silent, vec![]);
        assert!(!has_text(&second, "Click"));
        assert!(
            control(&second, cue)
                .1
                .value()
                .unwrap()
                .ends_with("Hold L -12.0 / R -18.1 dBFS")
        );
        let reset = frame(false, silent, vec![click(&second, cue)]);
        assert!(
            control(&reset, cue)
                .1
                .value()
                .unwrap()
                .ends_with("Hold L −∞ / R −∞ dBFS")
        );
        assert!(
            control(&reset, main)
                .1
                .value()
                .unwrap()
                .ends_with("Hold L -2.5 / R -6.0 dBFS")
        );
    }
}

#[test]
fn f0418_private_guide_changes_only_cue_through_export_and_reopen() {
    use ndms_media::Audio;
    use std::sync::atomic::AtomicBool;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Original.nota");
    std::fs::create_dir(&root).unwrap();
    let mut manifest = ProjectDocument::new().manifest().clone();
    for (name, signal, mute) in [
        ("Guide", [0.5, -0.25], true),
        ("Program", [0.125, 0.25], false),
    ] {
        let sample = format!("{name}.wav");
        Audio {
            sample_rate: 48_000,
            frames: vec![signal; 1024],
        }
        .write_wav(&root.join(&sample))
        .unwrap();
        manifest["tracks"].as_array_mut().unwrap().push(json!({
            "type":0,"name":name,"mute":mute,
            "audioClips":[{"startBeat":0.0,"lengthFrames":1024,"sample":sample,"active":true}]
        }));
    }
    std::fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    let doc = ProjectDocument::open(&root).unwrap();
    let export = |doc: &ProjectDocument, filename: &str| {
        let path = temp.path().join(filename);
        ndms_export::export_mix(
            doc,
            &path,
            &ndms_export::ExportOptions {
                range: Some(0..1024),
                ..Default::default()
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        Audio::read(&path).unwrap().frames
    };
    let original = export(&doc, "before.wav");
    assert!(original.iter().any(|f| f[0] > 0.05 && f[1] > 0.1));
    let mut dock = Dock::new(doc, vec2(1060.0, 710.0));
    let initial = dock.frame(vec![]);
    dock.frame(vec![click(&initial, "Cue Guide")]);
    let cued = dock.frame(vec![]);
    dock.frame(vec![numeric_edit(&cued, "Cue gain value", 0.5)]);
    let saved = temp.path().join("Saved.nota");
    ndms_storage::save_as(dock.session().document(), &saved).unwrap();
    let restored = ProjectDocument::open(&saved).unwrap();
    let mut renderer = ndms_engine::Renderer::prepare(&restored, 48_000).unwrap();
    let mut main = [[0.; 2]; 1024];
    let mut cue = [[0.; 2]; 1024];
    renderer.process_with_cue(&mut main, &mut cue).unwrap();
    assert!(cue.contains(&[0.25, -0.125]));
    assert_eq!(main.as_slice(), original);
    assert_eq!(export(&restored, "after.wav"), original);
    assert_eq!(
        std::fs::read_to_string(root.join("project.json")).unwrap(),
        manifest.to_string()
    );
}
