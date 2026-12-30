// SPDX-License-Identifier: AGPL-3.0-only

use super::parity_tests::{point, pointer_click};
use super::*;

fn named(output: &egui::FullOutput, name: &str) -> bool {
    named_node(output, name).is_some()
}

fn named_node<'a>(output: &'a egui::FullOutput, name: &str) -> Option<&'a accesskit::Node> {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .map(|(_, node)| node)
        .find(|node| node.label() == Some(name) || node.value() == Some(name))
}

#[test]
fn folding_nested_mixer_strips_preserves_selection_and_controls() {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([
        {"type": 3, "name": "Outer", "editLink": true},
        {"type": 3, "name": "Inner", "groupId": 0},
        {"type": 1, "name": "Lead", "groupId": 1},
        {"type": 0, "name": "Dry"},
        {"type": 2, "name": "Room", "returnIndex": 0}
    ]);
    let mut dock = Dock::new(
        project.with_manifest(manifest).unwrap(),
        vec2(1440.0, 720.0),
    );
    let stamp = dock.session().stamp();
    let lead = dock.session().track_id(2).unwrap();
    dock.app.settings.current.arm_on_select = false;
    let initial = dock.frame(vec![]);
    let lead_strip = control(&initial, "Mixer · Lead").0;
    let room_strip = control(&initial, "Mixer · Room").0;
    assert!(named(&initial, "MIDI from for Lead"));

    let selected = dock.frame(vec![click(&initial, "Mixer · Lead")]);
    dock.frame(vec![click(&selected, "Collapse Inner")]);
    let inner_folded = dock.frame(vec![]);
    assert!(!named(&inner_folded, "Mixer · Lead"));
    assert!(named(&inner_folded, "Mixer · Inner"));

    dock.frame(vec![click(&inner_folded, "Collapse Outer")]);
    let outer_folded = dock.frame(vec![]);
    assert!(!named(&outer_folded, "Mixer · Inner"));
    assert!(named(&outer_folded, "Mixer · Dry"));
    assert_eq!(control(&outer_folded, "Mixer · Room").0, room_strip);
    assert_eq!(
        dock.app.workspace.as_ref().unwrap().selected_track(),
        Some(lead)
    );

    dock.frame(vec![click(&outer_folded, "Pop out")]);
    let floating = dock.frame(vec![]);
    assert!(named(&floating, "Dock mixer"));
    assert!(named(&floating, "Expand Outer"));
    assert!(!named(&floating, "Mixer · Inner"));
    dock.frame(vec![click(&floating, "Dock mixer")]);
    let redocked = dock.frame(vec![]);
    dock.frame(vec![click(&redocked, "Expand Outer")]);
    let restored = dock.frame(vec![]);
    assert!(named(&restored, "Expand Inner"));
    assert!(!named(&restored, "Mixer · Lead"));
    dock.frame(vec![click(&restored, "Expand Inner")]);
    let expanded = dock.frame(vec![]);
    assert_eq!(control(&expanded, "Mixer · Lead").0, lead_strip);
    assert!(named(&expanded, "MIDI from for Lead"));
    assert!(named(&expanded, "Sends for Dry"));
    assert_eq!(dock.session().stamp(), stamp);
    assert!(!dock.session().can_undo());
}

#[test]
fn mixer_devices_open_the_current_card_without_editing_the_chain() {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([{
        "type": 1,
        "name": "Lead",
        "midiEffects": [{"kind": 1}],
        "instrument": {"kind": 0},
        "devices": [{"builtinKind": 3, "bypassed": true}, {"builtinKind": 1}]
    }]);
    let document = project.with_manifest(manifest).unwrap();
    for (compact, floating) in [(false, false), (true, false), (false, true)] {
        let width = if compact { 520.0 } else { 1000.0 };
        let mut dock = Dock::new(document.clone(), vec2(width, 900.0));
        dock.app.settings.current.arm_on_select = false;
        dock.app.settings.current.dock_sizes =
            serde_json::from_value(json!({"mixer": 350})).unwrap();
        let stamp = dock.session().stamp();
        let track = dock.session().track_id(0).unwrap();
        let initial = dock.frame(vec![]);
        if compact {
            dock.frame(vec![click(&initial, "Compact")]);
        }
        if floating {
            dock.frame(vec![click(&initial, "Pop out")]);
        }
        let mut frame = dock.frame(vec![]);
        if !named(&frame, "Delay on Lead · Bypassed") {
            dock.frame(vec![click(&frame, "Mixer Devices")]);
            frame = dock.frame(vec![]);
        }
        assert_eq!(named(&frame, "Dock mixer"), floating);
        let delay = "Delay on Lead · Bypassed";
        let synth = "Synth on Lead";
        assert!(named(&frame, "MIDI from for Lead"));
        if compact {
            assert!(!named(&frame, "Chord on Lead"));
            assert!(!named(&frame, synth));
            assert!(!named(&frame, "Compressor on Lead"));
            let midi = control(&frame, "MIDI from for Lead").1.bounds().unwrap();
            let device = control(&frame, delay).1.bounds().unwrap();
            assert!(midi.y1 < device.y0);
            assert!(device.x1 < f64::from(width));
        } else {
            let top = |label| control(&frame, label).1.bounds().unwrap().y0;
            assert!(top("Chord on Lead") < top(synth) && top(synth) < top(delay));
        }

        assert!(!named(&frame, "Enable Synth on Lead"));
        let bounds = |name| control(&frame, name).1.bounds().unwrap();
        let pan = bounds("Lead pan, left to right");
        let gain = bounds("Lead gain, linear multiplier");
        let first = bounds(if compact { delay } else { "Chord on Lead" });
        assert!(pan.y1 <= first.y0 && bounds(delay).y1 <= gain.y0);

        let at = point(&frame, delay);
        let single = pointer_click(&mut dock, at);
        assert!(!named(&single, "Close dock"));
        let opened = pointer_click(&mut dock, at);
        assert_eq!(
            dock.app.workspace.as_ref().unwrap().selected_track(),
            Some(track)
        );
        assert!(named(&opened, "Close dock"));
        assert!(named(&opened, "Feedback"));
        if !compact {
            let mut open_mixer = opened;
            if !named(&open_mixer, "Add device to Lead") {
                dock.frame(vec![click(&open_mixer, "Mixer Devices")]);
                open_mixer = dock.frame(vec![]);
            }
            dock.frame(vec![click(&open_mixer, "Add device to Lead")]);
            let ready = dock.frame(vec![]);
            assert!(named(&ready, "Delay"));
            // Every card of the row is open (DeviceChainView.cs:230), and none is chosen.
            assert_eq!(
                dock.app.device_editor.palette_anchor(dock.session(), track),
                None
            );
            let chord = control(&ready, "Chord on Lead").0;
            dock.frame(vec![action(chord, Action::Focus, None)]);
            dock.frame(vec![key(egui::Key::Enter)]);
            let keyboard = dock.frame(vec![]);
            assert_eq!(
                dock.app.device_editor.palette_anchor(dock.session(), track),
                dock.session()
                    .device_id(track, ndms_session::DeviceKind::Midi, 0)
            );
            assert!(named(&keyboard, "Close dock"));
        }
        assert_eq!(dock.session().stamp(), stamp);
        assert!(!dock.session().can_undo());
    }
}

#[test]
fn scrolling_devices_on_a_return_keeps_its_add_slot_and_fader_fixed() {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([{
        "type": 2,
        "name": "Room",
        "returnIndex": 0,
        "devices": [
            {"builtinKind": 3}, {"builtinKind": 0},
            {"builtinKind": 2}, {"builtinKind": 1}
        ]
    }]);
    let mut dock = Dock::new(project.with_manifest(manifest).unwrap(), vec2(900.0, 760.0));
    dock.app.settings.current.arm_on_select = false;
    let short = dock.frame(vec![]);
    assert!(!named(&short, "Add device to Room"));
    control(&short, "Reset Room meter peak hold");
    dock.app.settings.current.dock_sizes = serde_json::from_value(json!({"mixer": 360})).unwrap();
    let frame = dock.frame(vec![]);
    let slot = "Add device to Room";
    let gain = "Room gain, linear multiplier";
    let delay = "Delay on Room";
    let compressor_switch = "Enable Compressor on Room";
    let original_slot = point(&frame, slot);
    let original_gain = point(&frame, gain);
    let delay = point(&frame, delay);
    dock.frame(vec![egui::Event::PointerMoved(delay)]);
    let mut scrolled = dock.frame(vec![egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -96.0),
        modifiers: egui::Modifiers::NONE,
    }]);
    for _ in 0..24 {
        scrolled = dock.frame(vec![]);
    }
    assert_eq!(point(&scrolled, slot), original_slot);
    assert_eq!(point(&scrolled, gain), original_gain);
    let switch = point(&scrolled, compressor_switch);
    assert!(
        delay.y < switch.y && switch.y < original_slot.y,
        "{delay:?} {switch:?} {original_slot:?}"
    );
    let toggled = pointer_click(&mut dock, switch);
    assert_eq!(
        dock.session().document().manifest()["tracks"][0]["devices"][3]["bypassed"],
        true,
        "Compressor switch at {switch:?}"
    );
    assert_eq!(
        control(&toggled, compressor_switch).1.toggled(),
        Some(accesskit::Toggled::False)
    );
    assert_eq!(point(&toggled, gain), original_gain);
}

fn scattered() -> ProjectDocument {
    let project = ProjectDocument::new();
    let mut manifest = project.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1, "name":"Lead", "groupId":4},
        {"type":2, "name":"Echo", "returnIndex":1},
        {"type":3, "name":"Outer"},
        {"type":0, "name":"Dry"},
        {"type":3, "name":"Inner", "groupId":2},
        {"type":2, "name":"Room", "returnIndex":0},
        {"type":0, "name":"Perc", "groupId":2}
    ]);
    project.with_manifest(manifest).unwrap()
}

#[test]
fn f0383_scattered_tracks_keep_hierarchy_and_bus_targets() {
    let mut dock = Dock::new(scattered(), vec2(1780., 990.));
    let frame = dock.frame(vec![]);
    let x = ["Outer", "Inner", "Lead", "Perc", "Dry", "Echo", "Room"]
        .map(|name| point(&frame, &format!("Mixer · {name}")).x);
    assert!(x.windows(2).all(|pair| pair[0] < pair[1]), "{x:?}");
    assert!(x[6] < point(&frame, "Master gain").x);
    dock.frame(vec![click(&frame, "Sends for Lead")]);
    let popup = dock.frame(vec![]);
    let send = control(&popup, "Lead to Echo send gain").0;
    assert!(named(&popup, "Lead to Room send gain"));
    dock.frame(vec![action(
        send,
        Action::SetValue,
        Some(ActionData::NumericValue(0.75)),
    )]);
    let tracks = &dock.session().document().manifest()["tracks"];
    assert_eq!(tracks[0]["sends"][1], 0.75);
    assert_eq!(tracks[0]["sends"][0], 0.);
    assert_eq!(tracks[2]["sends"], Value::Null);
    assert!(!dock.session().can_undo());
    dock.frame(vec![key(egui::Key::Escape)]);
    let frame = dock.frame(vec![]);
    dock.frame(vec![click(&frame, "Arm Lead")]);
    assert_eq!(
        dock.session().document().manifest()["tracks"][0]["armed"],
        true
    );
    // Arming writes the live track, as a send does (EngineRecordingInputs.cpp:36-45).
    assert!(!dock.session().can_undo());
    dock.app.dispatch(crate::Action::Undo, &dock.ctx);
    assert_eq!(
        dock.session().document().manifest()["tracks"][0]["armed"],
        true
    );
    assert_eq!(
        dock.session().document().manifest()["tracks"][0]["sends"][1],
        0.75
    );
}

#[test]
fn f0383_folds_follow_the_project_in_both_views_without_editing_audio() {
    let mut dock = Dock::new(scattered(), vec2(1760., 1150.));
    let initial = dock.frame(vec![]);
    let lead = dock.session().track_id(0).unwrap();
    let stamp = dock.session().stamp();
    dock.frame(vec![click(&initial, "Mixer · Lead")]);
    let frame = dock.frame(vec![]);
    assert!(named(&frame, "Lead arrangement lane"));
    dock.frame(vec![click(&frame, "Collapse Inner")]);
    let frame = dock.frame(vec![]);
    assert!(!named(&frame, "Lead arrangement lane"));
    assert!(named(&frame, "Perc arrangement lane"));
    dock.frame(vec![click(&frame, "Collapse Outer in Arrangement")]);
    let frame = dock.frame(vec![]);
    for label in [
        "Inner arrangement lane",
        "Perc arrangement lane",
        "Mixer · Inner",
        "Mixer · Lead",
    ] {
        assert!(!named(&frame, label), "{label}");
    }
    assert!(named(&frame, "Expand Outer"));
    assert!(named(&frame, "Mixer · Room"));
    assert_eq!(
        dock.app.workspace.as_ref().unwrap().selected_track(),
        Some(lead)
    );
    assert_eq!(dock.session().stamp(), stamp);
    assert!(!dock.session().can_undo());
    let root = tempfile::tempdir().unwrap();
    let saved = root.path().join("Folds.nota");
    assert!(dock.app.save_to(&dock.ctx, &saved, false));
    let mut reopened = Dock::new(ProjectDocument::open(&saved).unwrap(), dock.screen.size());
    let frame = reopened.frame(vec![]);
    assert!(!named(&frame, "Mixer · Inner"));
    assert!(!named(&frame, "Perc arrangement lane"));
    reopened.frame(vec![click(&frame, "Expand Outer in Arrangement")]);
    let frame = reopened.frame(vec![]);
    assert!(named(&frame, "Expand Inner"));
    assert!(named(&frame, "Perc arrangement lane"));
    assert!(!named(&frame, "Lead arrangement lane"));
    reopened.frame(vec![click(&frame, "Expand Inner")]);
    let frame = reopened.frame(vec![]);
    assert!(named(&frame, "Lead arrangement lane"));
    assert!(named(&frame, "Mixer · Lead"));
    assert_eq!(
        reopened.session().document().manifest()["tracks"],
        scattered().manifest()["tracks"]
    );
    assert!(!reopened.session().can_undo());
}

#[test]
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn f0383_imports_only_valid_group_indices_and_remembers_explicit_expansion() {
    let root = tempfile::tempdir().unwrap();
    let saved = root.path().join("Legacy.nota");
    ndms_storage::save_as(&scattered(), &saved).unwrap();
    let legacy = br#"{"collapsedGroups":[-1,0,1,4,99],"headerWidth":225}"#;
    std::fs::write(saved.join("track-view.json"), legacy).unwrap();
    let open = |path: &std::path::Path| {
        Dock::new(ProjectDocument::open(path).unwrap(), vec2(1760., 1150.))
    };
    let mut dock = open(&saved);
    let frame = dock.frame(vec![]);
    assert!(named(&frame, "Expand Inner"));
    assert!(!named(&frame, "Lead arrangement lane"));
    assert!(named(&frame, "Mixer · Echo"));
    let copy = root.path().join("Copy.nota");
    assert!(dock.app.save_to(&dock.ctx, &copy, false));
    let frame = dock.frame(vec![]);
    dock.frame(vec![click(&frame, "Expand Inner")]);
    assert!(!dock.session().is_dirty());
    assert!(dock.app.save_working_copy(&dock.ctx));
    let frame = open(&copy).frame(vec![]);
    assert!(named(&frame, "Lead arrangement lane"));
    assert!(named(&frame, "Mixer · Lead"));
    assert_eq!(
        std::fs::read(saved.join("track-view.json")).unwrap(),
        legacy
    );
}

#[test]
fn f0383_nested_bands_span_visible_strips_and_report_hidden_tracks() {
    let mut dock = Dock::new(scattered(), vec2(1760., 1000.));
    for compact in [false, true] {
        let frame = dock.frame(vec![]);
        if compact {
            dock.frame(vec![click(&frame, "Compact")]);
        }
        let frame = dock.frame(vec![]);
        let outer = named_node(&frame, "Group · Outer")
            .unwrap()
            .bounds()
            .unwrap();
        let inner = named_node(&frame, "Group · Inner")
            .unwrap()
            .bounds()
            .unwrap();
        assert!(outer.y1 <= inner.y0);
        assert!(inner.y1 < point(&frame, "Mixer · Lead").y as f64);
        assert!(inner.x1 > point(&frame, "Mixer · Lead").x as f64);
        assert!(inner.x1 < point(&frame, "Mixer · Perc").x as f64);
        assert!(outer.x1 > point(&frame, "Mixer · Perc").x as f64);
        assert!(outer.x1 < point(&frame, "Mixer · Dry").x as f64);
        dock.frame(vec![click(&frame, "Collapse Inner")]);
        let frame = dock.frame(vec![]);
        assert!(named(&frame, "Group · Inner +1"));
        dock.frame(vec![click(&frame, "Collapse Outer")]);
        let frame = dock.frame(vec![]);
        assert!(named(&frame, "Group · Outer +3"));
        assert!(!named(&frame, "Group · Inner +1"));
        assert!(track_card(&frame).contains(point(&frame, "Mixer · Outer")));
        dock.frame(vec![click(&frame, "Expand Outer")]);
        let frame = dock.frame(vec![]);
        dock.frame(vec![click(&frame, "Expand Inner")]);
    }
}

#[test]
fn f0383_hidden_peaks_latch_per_group_and_clear_on_click_or_expansion() {
    let document = scattered();
    let mut data = document.manifest().clone();
    data["tracks"][0]["solo"] = json!(true);
    data["tracks"][6]["armed"] = json!(true);
    let session = ProjectSession::new(document.with_manifest(data).unwrap());
    let song = Song::read(&session, &crate::song::Assets::empty(false));
    let ctx = egui::Context::default();
    install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let inner = song.tracks[4].id;
    let outer = song.tracks[2].id;
    let frame = |folded_groups: &HashSet<TrackId>, peak, events| {
        let mut meters = vec![None; song.tracks.len()];
        meters[0] = Some(MixerLevel {
            peak: [0.25, peak],
            ..Default::default()
        });
        meters[1] = Some(MixerLevel {
            peak: [1.1, 0.],
            ..Default::default()
        });
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1700., 480.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let input = show_with_stereo(
                        ui,
                        &song,
                        &session,
                        None,
                        (&meters, None),
                        true,
                        None,
                        Some(Readback {
                            folded_groups,
                            beat: 0.,
                            master: None,
                            cue: Default::default(),
                            main: Default::default(),
                        }),
                        CueOutput::Disabled,
                    );
                    assert!(input.commands.is_empty());
                });
            },
        )
    };
    let both = HashSet::from([outer, inner]);
    let only_inner = HashSet::from([inner]);
    let clip = "Reset hidden clipping in Outer";
    let quiet = frame(&both, 0.99, vec![]);
    assert!(named(&quiet, "Hidden solo in Outer"));
    assert!(named(&quiet, "Hidden arm in Outer"));
    assert!(!named(&quiet, clip));
    assert!(named(&frame(&both, 1., vec![]), clip));
    let latched = frame(&both, 0., vec![]);
    frame(&both, 0., vec![click(&latched, clip)]);
    assert!(!named(&frame(&both, 0., vec![]), clip));
    let inner_only = frame(&only_inner, 0., vec![]);
    assert!(named(&inner_only, "Reset hidden clipping in Inner"));
    assert!(named(&inner_only, "Hidden solo in Inner"));
    assert!(!named(&inner_only, "Hidden arm in Inner"));
    let expanded = frame(&HashSet::new(), 0.5, vec![]);
    assert!(
        control(&expanded, "Reset Lead meter peak hold")
            .1
            .value()
            .unwrap()
            .starts_with("Peak L -12.0 / R -6.0 dBFS")
    );
    assert!(!named(
        &frame(&only_inner, 0., vec![]),
        "Reset hidden clipping in Inner"
    ));
}

#[test]
fn f0383_reveals_the_picked_strip_without_chasing_manual_scrolling() {
    let mut dock = Dock::new(scattered(), vec2(890., 880.));
    dock.app.browser_visible = false;
    dock.app.show_inspector = false;
    dock.frame(vec![]);
    let lead = dock.session().track_id(0).unwrap();
    let room = dock.session().track_id(5).unwrap();
    dock.app
        .dispatch(crate::Action::SelectTrack(room), &dock.ctx);
    dock.frame(vec![]);
    let frame = dock.frame(vec![]);
    assert!(track_card(&frame).contains(point(&frame, "Mixer · Room")));
    assert!(point(&frame, "Mixer · Room").x < point(&frame, "Master gain").x);
    let wheel = egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(1800., 0.),
        modifiers: egui::Modifiers::NONE,
    };
    dock.frame(vec![
        egui::Event::PointerMoved(point(&frame, "Mixer · Echo")),
        wheel,
    ]);
    for _ in 0..10 {
        dock.frame(vec![]);
    }
    let frame = dock.frame(vec![]);
    assert!(point(&frame, "Mixer · Outer").x > 0.);
    assert_eq!(
        dock.app.workspace.as_ref().unwrap().selected_track(),
        Some(room)
    );
    let at = point(&frame, "Mute Lead");
    pointer_click(&mut dock, at);
    assert_eq!(
        dock.app.workspace.as_ref().unwrap().selected_track(),
        Some(lead)
    );
    assert_eq!(
        dock.session().document().manifest()["tracks"][0]["mute"],
        true
    );
}

#[test]
fn f0383_sections_yield_in_order_and_can_be_pinned_without_an_edit() {
    let session = ProjectSession::new(scattered());
    let song = Song::read(&session, &crate::song::Assets::empty(false));
    let ctx = egui::Context::default();
    install_offscreen(&ctx, false);
    ctx.enable_accesskit();
    let frame = |height, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1780., height))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        let input = show(ui, &song, &session, None, (&[], None), false);
                        assert!(input.commands.is_empty());
                    });
            },
        )
    };
    let sections = |out: &egui::FullOutput| {
        ["Add device to Lead", "MIDI from for Lead", "Sends for Lead"]
            .map(|label| named(out, label))
    };
    let full = frame(430., vec![]);
    assert_eq!(sections(&full), [true, true, true]);
    assert!(named(&full, "Group in → Outer"));
    assert!(named(&full, "Return in → Master"));
    assert_eq!(sections(&frame(280., vec![])), [false, true, true]);
    let short = frame(225., vec![]);
    assert_eq!(sections(&short), [false, false, true]);
    let tiny = frame(204., vec![]);
    assert_eq!(sections(&tiny), [false, false, false]);
    for label in ["Mixer Sends", "Mixer I/O", "Mixer Devices"] {
        let out = frame(204., vec![]);
        frame(204., vec![click(&out, label)]);
    }
    let pinned = frame(204., vec![]);
    assert_eq!(sections(&pinned), [true, true, true]);
    for label in ["Mixer Sends", "Mixer I/O", "Mixer Devices"] {
        let out = frame(430., vec![]);
        frame(430., vec![click(&out, label)]);
    }
    let hidden = frame(430., vec![]);
    assert_eq!(sections(&hidden), [false, false, false]);
    assert!(named(&hidden, "Arm Lead"));
    assert!(!session.can_undo());
}

#[test]
fn f0383_inline_sends_follow_bus_order_after_folding() {
    let mut dock = Dock::new(scattered(), vec2(1680., 1080.));
    let frame = dock.frame(vec![]);
    dock.frame(vec![click(&frame, "Collapse Outer")]);
    for (compact, label, bus, level) in [
        (false, "Dry send A to Room", 0, 0.25),
        (true, "Dry send B to Echo", 1, 0.75),
    ] {
        let frame = dock.frame(vec![]);
        if compact {
            dock.frame(vec![click(&frame, "Compact")]);
        }
        let frame = dock.frame(vec![]);
        let slider = control(&frame, label).0;
        dock.frame(vec![action(
            slider,
            Action::SetValue,
            Some(ActionData::NumericValue(level)),
        )]);
        assert_eq!(
            dock.session().document().manifest()["tracks"][3]["sends"][bus],
            level
        );
        assert!(named(&dock.frame(vec![]), "Expand Outer"));
    }
    assert_eq!(
        dock.session().document().manifest()["tracks"][3]["sends"],
        json!([0.25, 0.75])
    );
    assert!(!dock.session().can_undo());
}

#[test]
fn f0383_group_folds_leave_rendered_audio_and_return_meters_intact() {
    use ndms_engine::{Renderer, StreamingPolicy};
    use ndms_media::Audio;
    use std::sync::Arc;

    let document = scattered();
    let mut data = document.manifest().clone();
    data["tracks"][6]["sends"] = json!([0., 0.5]);
    let mut dock = Dock::new(document.with_manifest(data).unwrap(), vec2(1720., 1040.));
    let render = |dock: &Dock| {
        let signal = Arc::new(Audio {
            sample_rate: 48_000,
            frames: vec![[0.5, -0.25]; 1024],
        });
        let mut renderer = Renderer::prepare_with_sources(
            dock.session().document(),
            48_000,
            [(6, signal, 0)],
            &Default::default(),
            StreamingPolicy::Memory,
            &Default::default(),
        )
        .unwrap();
        let mut reader = renderer.observe_mixer_levels().unwrap();
        reader.set_visible(true);
        let mut tracks = Vec::new();
        reader.poll(&mut tracks);
        let mut frames = [[0.; 2]; 512];
        renderer.process(&mut frames);
        let master = reader.poll(&mut tracks).unwrap();
        (frames, tracks, master)
    };
    let before = render(&dock);
    assert!(before.0.iter().any(|f| f[0] > 0.1 && f[1] < -0.05));
    let source = [0.5, 0.25].map(|level| level * std::f32::consts::FRAC_1_SQRT_2);
    assert_eq!(before.1[6].unwrap().peak, source);
    assert_eq!(
        before.1[1].unwrap().peak,
        source.map(|level| level * 0.5 * std::f32::consts::FRAC_1_SQRT_2)
    );
    assert_eq!(before.1[5].unwrap().peak, [0., 0.]);
    let frame = dock.frame(vec![]);
    let folded = pointer_click(&mut dock, point(&frame, "Collapse Outer"));
    assert!(named(&folded, "Group · Outer +3"));
    assert!(!named(&folded, "Mixer · Perc"));
    let after = render(&dock);
    assert!(before.0 == after.0);
    assert_eq!(before.1, after.1);
    assert_eq!(before.2, after.2);
    assert!(!dock.session().can_undo());
}

#[test]
fn f0383_keyboard_and_header_clicks_only_toggle_the_focused_group() {
    let mut dock = Dock::new(scattered(), vec2(1710., 1130.));
    let initial = dock.frame(vec![]);
    let stamp = dock.session().stamp();
    let lead = dock.session().track_id(0);
    assert_eq!(dock.app.workspace.as_ref().unwrap().selected_track(), lead);
    let frame = pointer_click(&mut dock, point(&initial, "Collapse Inner in Arrangement"));
    assert!(named(&frame, "Expand Inner"));
    assert!(!named(&frame, "Mixer · Lead"));
    for (label, pressed, other) in [
        (
            "Collapse Outer",
            egui::Key::Space,
            "Expand Outer in Arrangement",
        ),
        (
            "Expand Outer in Arrangement",
            egui::Key::Enter,
            "Collapse Outer",
        ),
        (
            "Expand Inner",
            egui::Key::Enter,
            "Collapse Inner in Arrangement",
        ),
    ] {
        let frame = dock.frame(vec![]);
        dock.frame(vec![action(control(&frame, label).0, Action::Focus, None)]);
        dock.frame(vec![key(pressed)]);
        let frame = dock.frame(vec![]);
        assert!(named(&frame, other), "{label} did not show {other}");
        assert_eq!(dock.app.workspace.as_ref().unwrap().selected_track(), lead);
    }
    assert!(named(&dock.frame(vec![]), "Mixer · Lead"));
    assert_eq!(dock.session().stamp(), stamp);
    assert!(!dock.session().can_undo());
}

#[test]
fn f0383_send_drag_is_relative_live_and_fine_without_an_undo_step() {
    for compact in [false, true] {
        let mut dock = Dock::new(scattered(), vec2(1720., 1080.));
        let frame = dock.frame(vec![]);
        if compact {
            dock.frame(vec![click(&frame, "Compact")]);
        }
        let frame = dock.frame(vec![]);
        let name = "Dry send B to Echo";
        let start = point(&frame, name);
        let stamp = dock.session().stamp();
        pointer_click(&mut dock, start);
        assert_eq!(
            dock.session().stamp(),
            stamp,
            "a click alone does not set a send"
        );
        let pointer = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        let level = |dock: &Dock| {
            dock.session().document().manifest()["tracks"][3]["sends"][1]
                .as_f64()
                .unwrap_or(0.)
        };
        dock.frame(vec![pointer(start, true)]);
        let raised = start - vec2(0., 35.);
        dock.frame(vec![egui::Event::PointerMoved(raised)]);
        assert!((level(&dock) - 0.25).abs() < 1e-6);
        let next = raised - vec2(0., 35.);
        dock.frame_with_modifiers(
            vec![egui::Event::PointerMoved(next)],
            egui::Modifiers::SHIFT,
        );
        assert!((level(&dock) - 0.275).abs() < 1e-6);
        dock.frame(vec![pointer(next, false)]);
        assert!((level(&dock) - 0.275).abs() < 1e-6);
        assert_eq!(
            dock.session().document().manifest()["tracks"][3]["sends"][0],
            0.
        );
        assert!(!dock.session().can_undo());
    }
}
