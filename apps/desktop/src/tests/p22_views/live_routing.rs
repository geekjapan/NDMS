// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

const BLOCK: usize = 2048;

impl Harness {
    fn start_software_clock(&mut self, start_at: Option<f64>) -> egui::FullOutput {
        self.app
            .playback
            .prepare_test_output(
                &self.ctx,
                &self.app.workspace.as_ref().unwrap().session,
                start_at,
            )
            .unwrap();
        self.await_frame("the current audio graph", |ui| {
            ui.app.playback.studio_ready(ui.session())
        })
    }

    fn await_frame(&mut self, expected: &str, ready: impl Fn(&Self) -> bool) -> egui::FullOutput {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let (frame, _) = self.frame(None);
            assert_eq!(self.app.playback.error, None);
            if ready(self) {
                return frame;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {expected}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn capture_master(&mut self) -> [[f32; 2]; BLOCK] {
        let mut capture = self
            .app
            .playback
            .capture_test_master(&self.app.workspace.as_ref().unwrap().session);
        let deadline = Instant::now() + Duration::from_secs(3);
        while capture.available_frames() < BLOCK {
            assert_eq!(capture.fault(), None);
            assert!(
                Instant::now() < deadline,
                "timed out capturing the live master"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        capture.seal();
        assert_eq!(capture.fault(), None);
        let mut block = [[0.0; 2]; BLOCK];
        assert_eq!(capture.read(&mut block), BLOCK);
        block
    }

    fn choose(
        &mut self,
        frame: &egui::FullOutput,
        caption: &str,
        option: &str,
    ) -> egui::FullOutput {
        let picker = frame
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| {
                node.role() == accesskit::Role::ComboBox && node.value() == Some(caption)
            })
            .unwrap_or_else(|| panic!("combo box with value {caption:?}"));
        self.frame(Some(node_action(picker.0, None)));
        let (popup, _) = self.frame(None);
        let (option, _) = popup
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| {
                node.label() == Some(option)
                    && node.bounds().is_some_and(|bounds| bounds.y1 < 600.0)
            })
            .unwrap_or_else(|| {
                let choices: Vec<_> = popup
                    .platform_output
                    .accesskit_update
                    .as_ref()
                    .unwrap()
                    .nodes
                    .iter()
                    .filter_map(|(_, node)| Some((node.label()?, node.role(), node.bounds()?.y0)))
                    .filter(|(_, role, y)| {
                        *role == accesskit::Role::Button && *y > 175.0 && *y < 600.0
                    })
                    .collect();
                panic!("popup option {option:?}; visible buttons {choices:?}");
            });
        self.frame(Some(node_action(*option, None)));
        self.frame(None).0
    }

    fn select_mixer_track(
        &mut self,
        frame: &egui::FullOutput,
        title: &str,
        index: usize,
    ) -> egui::FullOutput {
        let label = format!("Mixer · {title}");
        let (control, _) = frame
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| {
                node.role() == accesskit::Role::Button && node.label() == Some(label.as_str())
            })
            .unwrap_or_else(|| panic!("Mixer track button {title:?}"));
        self.frame(Some(node_action(*control, None)));
        assert_eq!(
            self.app.workspace.as_ref().unwrap().selected_track(),
            self.session().track_id(index),
        );
        let (frame, _) = self.frame(None);
        assert!(
            combo_displays(&frame, title),
            "Modular selection should follow the Mixer"
        );
        frame
    }

    fn routed_mixer_frame(&mut self, channel: usize) -> egui::FullOutput {
        let frame = self.await_frame("the active scene and new return meter", |ui| {
            let (levels, main) = ui.app.playback.mixer_meters(ui.session());
            // A poll between two tracks of one block leaves the later track without a reading.
            levels.len() == 3
                && levels.iter().all(Option::is_some)
                && levels[1 + channel].is_some_and(|level| level.peak[channel] > 0.01)
                && main.is_some_and(|level| level.peak[channel] > 0.01)
                && ui
                    .app
                    .playback
                    .studio_runtime(ui.session(), false)
                    .launch
                    .is_ok_and(|launch| launch.active_scene == Some(0))
        });
        let (levels, main) = self.app.playback.mixer_meters(self.session());
        assert!(levels[1 + channel].unwrap().peak[channel] > 0.01);
        assert!(main.unwrap().peak[1 - channel] < 0.0001);
        assert_eq!(levels[2 - channel].unwrap().peak, [0.0; 2]);
        let well = theme::role_color("Well", theme::color(theme::WELL));
        let zones = [
            theme::role_color("MeterSafe", theme::GREEN),
            theme::role_color("MeterHot", theme::WARNING),
            theme::role_color("MeterOver", theme::DANGER),
        ];
        let rails = mixer_rects(&frame, &[well]);
        let fills = mixer_rects(&frame, &zones);
        assert_eq!(rails.len(), 6);
        for (rail, peak) in rails
            .iter()
            .zip(levels.iter().flat_map(|level| level.unwrap().peak))
        {
            let width: f32 = fills
                .iter()
                .filter(|fill| rail.contains_rect(**fill))
                .map(|fill| fill.width())
                .sum();
            let fraction = ((60.0 + 20.0 * peak.log10()) / 66.0).clamp(0.0, 1.0);
            assert!((width - rail.width() * fraction).abs() < 0.01);
        }
        let launch = self
            .app
            .playback
            .studio_runtime(self.session(), false)
            .launch
            .unwrap();
        assert_eq!(launch.active_scene, Some(0));
        frame
    }

    fn assert_mixer_sends(&mut self, frame: &egui::FullOutput, room: f64, echo: f64) {
        self.frame(Some(widget_action(frame, "Sends for Lead", None)));
        let (mixer, _) = self.frame(None);
        assert_mixer_send(&mixer, MIXER_SEND, room);
        assert_mixer_send(&mixer, "Lead to Echo send gain", echo);
        self.frame(Some(widget_action(&mixer, "Sends for Lead", None)));
    }
}

fn combo_displays(frame: &egui::FullOutput, value: &str) -> bool {
    frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .any(|(_, node)| node.role() == accesskit::Role::ComboBox && node.value() == Some(value))
}

fn mixer_rects(frame: &egui::FullOutput, colors: &[egui::Color32]) -> Vec<egui::Rect> {
    let mut rects: Vec<_> = frame
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Rect(bar)
                if bar.rect.height() == 5.0
                    && bar.rect.top() > 730.0
                    && colors.contains(&bar.fill)
                    && shape.clip_rect.contains_rect(bar.rect) =>
            {
                Some(bar.rect)
            }
            _ => None,
        })
        .collect();
    rects.sort_by(|a, b| {
        a.left()
            .total_cmp(&b.left())
            .then_with(|| a.top().total_cmp(&b.top()))
    });
    rects
}

#[test]
fn modular_send_moves_the_docked_mixer_meters_and_live_pcm_through_undo() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "sceneCount": 1,
            "transport": {"bpm": 120},
            "session": {"launchQuant": 0.0625},
            "tracks": [
                {"type": 1, "name": "Lead", "mainOutput": -1, "volume": 0.25,
                 "instrument": {"kind": 0}, "sends": [0.75, 0, 0, 0],
                 "sendPre": [true, false, false, false],
                 "sessionSlots": [{"scene": 0, "lengthBeats": 32, "launchMode": 1,
                                   "notes": [{"pitch": 60, "start": 0, "length": 30, "velocity": 0.8}]}]},
                {"type": 2, "name": "Room", "returnIndex": 0, "pan": -1},
                {"type": 2, "name": "Echo", "returnIndex": 1, "pan": 1}
            ]
        }))
        .unwrap();
    let mut ui = Harness::from_document(document);
    let initial = ui.session().stamp();
    let arrangement = ui.start_software_clock(None);
    ui.app.dispatch(
        Action::Studio(studio::StudioPlayback::LaunchScene(0)),
        &ui.ctx,
    );
    ui.frame(Some(widget_action(&arrangement, "Modular", None)));

    let frame = ui.routed_mixer_frame(0);
    assert!(combo_displays(&frame, "A · Room"));
    let before = ui.capture_master();
    assert!(before.iter().any(|sample| sample[0].abs() > 0.01));
    assert!(before.iter().all(|sample| sample[1].abs() < 0.0001));
    let frame = ui.select_mixer_track(&frame, "Echo", 2);
    let frame = ui.select_mixer_track(&frame, "Lead", 0);
    assert_eq!(ui.session().stamp(), initial);

    ui.choose(&frame, "A · Room", "Echo");
    assert_eq!(ui.session().stamp().revision, initial.revision + 1);
    let frame = ui.routed_mixer_frame(1);
    assert!(combo_displays(&frame, "B · Echo"));
    assert_number(&frame, MODULAR_SEND, 0.0, "0.00");
    assert_number(&frame, "Echo send gain", 0.75, "0.75");
    ui.assert_mixer_sends(&frame, 0.0, 0.75);
    let moved = ui.capture_master();
    assert!(moved.iter().all(|sample| sample[0].abs() < 0.0001));
    assert!(moved.iter().any(|sample| sample[1].abs() > 0.01));

    let (mixer, _) = ui.frame(None);
    ui.frame(Some(widget_action(&mixer, "Undo", None)));
    assert_eq!(ui.session().stamp().revision, initial.revision + 2);
    assert!(!ui.session().can_undo());
    let frame = ui.routed_mixer_frame(0);
    assert!(combo_displays(&frame, "A · Room"));
    assert_number(&frame, MODULAR_SEND, 0.75, "0.75");
    assert_number(&frame, "Echo send gain", 0.0, "0.00");
    ui.assert_mixer_sends(&frame, 0.75, 0.0);
    let restored = ui.capture_master();
    assert!(restored.iter().any(|sample| sample[0].abs() > 0.01));
    assert!(restored.iter().all(|sample| sample[1].abs() < 0.0001));
}

#[test]
fn modular_compressor_key_changes_live_pcm_through_detach_and_undo() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("sidechain.nota");
    std::fs::create_dir_all(root.join("samples")).unwrap();
    for (name, level) in [("program", 0.05), ("detector", 0.8)] {
        ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[level; 2]; 48_000 * 12],
        }
        .write_wav(&root.join(format!("samples/{name}.wav")))
        .unwrap();
    }
    std::fs::write(
        root.join("project.json"),
        json!({
            "formatVersion": 39,
            "tracks": [
                {"type": 0, "name": "Program",
                 "audioClips": [{"sample": "samples/program.wav", "startBeat": 0}],
                 "devices": [{"builtinKind": 1, "params": [-20, 8, 0.1, 20, 0, 0, 100, 1]}]},
                {"type": 0, "name": "Detector", "mainOutput": -1,
                 "audioClips": [{"sample": "samples/detector.wav", "startBeat": 0}]}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let mut ui = Harness::from_document(ProjectDocument::open(&root).unwrap());
    let initial = ui.session().stamp();
    let arrangement = ui.start_software_clock(Some(0.0));
    ui.frame(Some(widget_action(&arrangement, "Modular", None)));
    let internal = ui.capture_master();
    let peak = |block: &[[f32; 2]; BLOCK]| {
        block[BLOCK / 2..]
            .iter()
            .flatten()
            .map(|sample| sample.abs())
            .fold(0.0, f32::max)
    };
    let dry = peak(&internal);
    assert!(dry > 0.03);

    let ready = |ui: &Harness| ui.app.playback.studio_ready(ui.session());
    let (modular, _) = ui.frame(None);
    assert!(combo_displays(&modular, "Off"));
    ui.choose(&modular, "Off", "Detector");
    assert_eq!(ui.session().stamp().revision, initial.revision + 1);
    let keyed = ui.await_frame("the keyed compressor graph", ready);
    assert!(combo_displays(&keyed, "Detector"));
    let compressed = peak(&ui.capture_master());
    assert!(
        compressed > 0.0 && compressed < dry / 2.0,
        "{compressed} vs {dry}"
    );

    ui.choose(&keyed, "Detector", "Off");
    assert_eq!(ui.session().stamp().revision, initial.revision + 2);
    let detached = ui.await_frame("the unkeyed compressor graph", ready);
    assert!(combo_displays(&detached, "Off"));
    assert!((peak(&ui.capture_master()) - dry).abs() < 0.0001);

    ui.frame(Some(widget_action(&detached, "Undo", None)));
    let restored = ui.await_frame("the restored compressor key", ready);
    assert_eq!(ui.session().stamp().revision, initial.revision + 3);
    assert!(combo_displays(&restored, "Detector"));
    assert!((peak(&ui.capture_master()) - compressed).abs() < 0.0001);

    ui.frame(Some(widget_action(&restored, "Undo", None)));
    let restored = ui.await_frame("the restored internal detector", ready);
    assert_eq!(ui.session().stamp().revision, initial.revision + 4);
    assert!(combo_displays(&restored, "Off"));
    assert!((peak(&ui.capture_master()) - dry).abs() < 0.0001);
    assert!(!ui.session().can_undo());
}

#[test]
fn modular_exposes_a_sidechain_picker_for_a_builtin_eq() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39,
            "tracks": [
                {"type": 0, "name": "Program",
                 "devices": [{"builtinKind": 0, "name": "Detector EQ"}]},
                {"type": 0, "name": "Detector"}
            ]
        }))
        .unwrap();
    let mut ui = Harness::from_document(document);
    let (arrangement, _) = ui.frame(None);
    ui.frame(Some(widget_action(&arrangement, "Modular", None)));
    let (modular, _) = ui.frame(None);
    let nodes = &modular
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes;
    let (label, _) = nodes
        .iter()
        .find(|(_, node)| {
            node.role() == accesskit::Role::Label && node.value() == Some("1 · Detector EQ")
        })
        .expect("the EQ detector label");
    assert!(
        nodes
            .iter()
            .any(|(_, node)| node.role() == accesskit::Role::ComboBox
                && node.labelled_by().contains(label))
    );

    let keyed = ui.choose(&modular, "Off", "Detector");
    assert!(combo_displays(&keyed, "Detector"));
    ui.frame(Some(widget_action(&keyed, "Undo", None)));
    assert!(!ui.session().can_undo());
}
#[test]
fn folding_and_live_device_parameters_keep_the_playing_session_clip() {
    use ndms_session::{Command, DeviceKind};
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"sceneCount":1,"session":{"launchQuant":0.0625},
            "tracks":[{"type":1,"instrument":{"kind":0},"devices":[{"builtinKind":4}],
                "midiEffects":[{"kind":4}],
                "sessionSlots":[{"scene":0,"lengthBeats":32,"launchMode":1,
                "notes":[{"pitch":60,"start":0,"length":30,"velocity":0.8}]}]}]
        }))
        .unwrap();
    let mut ui = Harness::from_document(doc);
    let track = ui.session().track_id(0).unwrap();
    let audio = ui.session().device_id(track, DeviceKind::Audio, 0).unwrap();
    let midi = ui.session().device_id(track, DeviceKind::Midi, 0).unwrap();
    let instrument = ui
        .session()
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    ui.start_software_clock(None);
    ui.app.dispatch(
        Action::Studio(studio::StudioPlayback::LaunchScene(0)),
        &ui.ctx,
    );
    let playing = |ui: &Harness| {
        ui.app
            .playback
            .studio_runtime(ui.session(), false)
            .launch
            .is_ok_and(|x| x.active_scene == Some(0))
    };
    ui.await_frame("launched session", playing);
    let level = |ui: &mut Harness| {
        ui.capture_master()
            .iter()
            .map(|x| x[0].abs())
            .fold(0.0_f32, f32::max)
    };
    let before = level(&mut ui);
    assert!(before > 0.01);
    for action in [
        Action::Commands(
            [instrument, midi, audio]
                .map(|device| Command::SetDeviceFolded {
                    device,
                    folded: true,
                })
                .to_vec(),
        ),
        Action::Undo,
        Action::Redo,
        Action::Commands(vec![Command::SetDeviceParameter {
            device: midi,
            index: 0,
            value: 1.5,
        }]),
        Action::Commands(vec![Command::SetDeviceParameter {
            device: audio,
            index: 0,
            value: -18.,
        }]),
    ] {
        let old = ui.session().stamp();
        ui.app.dispatch(action, &ui.ctx);
        assert_ne!(ui.session().stamp(), old);
        ui.await_frame("new graph", |ui| ui.app.playback.studio_ready(ui.session()));
        assert!(playing(&ui));
    }
    let lowered = level(&mut ui);
    assert!(
        lowered > 0.0001 && lowered < before * 0.4,
        "{before} to {lowered}"
    );
    ui.app.dispatch(Action::Undo, &ui.ctx);
    ui.await_frame("restored session", playing);
    assert!(level(&mut ui) > lowered * 2.);
}

#[test]
fn launch_mapping_edits_and_history_keep_the_live_scene_and_next_boundary() {
    use ndms_session::{Command, LaunchMapping, LaunchSource, LaunchTarget};

    let doc = ProjectDocument::new().with_manifest(json!({
        "formatVersion":39,"sceneCount":2,"session":{"launchQuant":8},
        "tracks":[{"type":1,"instrument":{"kind":0},"sessionSlots":[
            {"scene":0,"lengthBeats":16,"notes":[{"pitch":60,"start":0,"length":15,"velocity":0.8}]},
            {"scene":1,"lengthBeats":16,"notes":[{"pitch":65,"start":0,"length":15,"velocity":0.8}]}
        ]}]
    })).unwrap();
    let mut ui = Harness::from_document(doc);
    ui.start_software_clock(None);
    let scene = |index| Action::Studio(studio::StudioPlayback::LaunchScene(index));
    ui.app.dispatch(scene(0), &ui.ctx);
    ui.await_frame("launched session", |ui| {
        ui.app
            .playback
            .studio_runtime(ui.session(), false)
            .launch
            .is_ok_and(|s| s.active_scene == Some(0))
    });
    ui.app.dispatch(scene(1), &ui.ctx);
    ui.await_frame("scheduled scene", |ui| {
        ui.app
            .playback
            .studio_runtime(ui.session(), false)
            .launch
            .is_ok_and(|s| s.pending_scene == Some(1))
    });
    let boundary = ui
        .app
        .playback
        .studio_runtime(ui.session(), false)
        .launch
        .unwrap()
        .pending_scene_frame
        .unwrap();
    let change = |mapping| {
        Action::Commands(vec![Command::SetSessionLaunchMapping {
            target: LaunchTarget::Scene(1),
            mapping,
        }])
    };
    let mapping = LaunchMapping::new(LaunchSource::Cc {
        channel: 1,
        number: 9,
    });
    for action in [
        change(Some(mapping)),
        change(Some(LaunchMapping {
            invert: true,
            ..mapping
        })),
        change(None),
        Action::Undo,
        Action::Redo,
    ] {
        let before = ui.session().stamp();
        ui.app.dispatch(action, &ui.ctx);
        assert_ne!(before, ui.session().stamp());
        ui.await_frame("mapped revision", |ui| {
            ui.app.playback.studio_ready(ui.session())
        });
        let s = ui
            .app
            .playback
            .studio_runtime(ui.session(), false)
            .launch
            .unwrap();
        assert_eq!(s.active_scene, Some(0));
        assert_eq!(s.pending_scene, Some(1));
        assert_eq!(s.pending_scene_frame, Some(boundary));
        assert!(
            ui.capture_master()
                .iter()
                .any(|frame| frame[0].abs() > 0.001)
        );
    }
}

#[test]
fn operator_gestures_preserve_the_running_session_and_follow_undo() {
    use ndms_session::{Command, DeviceKind};
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "sceneCount":1, "session":{"launchQuant":0.0625},
            "tracks":[{"type":1,"instrument":{"kind":9},
                "sessionSlots":[{"scene":0,"lengthBeats":32,"launchMode":1,
                "notes":[{"pitch":69,"start":0,"length":30,"velocity":1.0}]}]}]
        }))
        .unwrap();
    let mut ui = Harness::from_document(doc);
    let track = ui.session().track_id(0).unwrap();
    let device = ui
        .session()
        .device_id(track, DeviceKind::Instrument, 0)
        .unwrap();
    ui.start_software_clock(None);
    ui.app.dispatch(
        Action::Studio(studio::StudioPlayback::LaunchScene(0)),
        &ui.ctx,
    );
    let playing = |ui: &Harness| {
        ui.app
            .playback
            .studio_runtime(ui.session(), false)
            .launch
            .is_ok_and(|scene| scene.active_scene == Some(0))
    };
    ui.await_frame("Operator scene", playing);
    let level = |ui: &mut Harness| {
        ui.capture_master()
            .iter()
            .map(|x| x[0].abs())
            .fold(0.0_f32, f32::max)
    };
    let before = level(&mut ui);
    assert!(before > 0.01);
    let set = |index, value| Command::SetDeviceParameter {
        device,
        index,
        value,
    };
    for (action, closed) in [
        (Action::Commands(vec![set(35, 0.0), set(36, 0.4)]), true),
        (Action::Undo, false),
        (Action::Redo, true),
    ] {
        ui.app.dispatch(action, &ui.ctx);
        ui.await_frame("edited Operator", |ui| {
            ui.app.playback.studio_ready(ui.session())
        });
        assert!(playing(&ui));
        let _ = level(&mut ui);
        let peak = level(&mut ui);
        assert!(peak > 0.00001);
        assert_eq!(peak < before * 0.2, closed, "peak {peak}, initial {before}");
    }

    // Splicing a recorded gesture also changes the automation list. Keep the launch
    // through recording, takeover, resume, lane deletion and both history directions.
    ui.app.edit(&ui.ctx, |session| {
        let sample = |beat, value| ndms_session::AutomationBreakpoint {
            beat,
            value,
            curve: 0.,
        };
        let (stamp, _) = session.apply_recorded_parameters(
            session.stamp(),
            &[(set(35, 0.5), vec![sample(0., 0.2), sample(1., 0.5)])],
        )?;
        Ok(stamp)
    });
    let check = |ui: &mut Harness| {
        ui.await_frame("edited instrument lane", |ui| {
            ui.app.playback.studio_ready(ui.session())
        });
        assert!(playing(ui));
    };
    check(&mut ui);
    ui.app.edit(&ui.ctx, |session| {
        session.apply_manual(session.stamp(), &[set(35, 0.875)])
    });
    check(&mut ui);
    assert!(ui.session().has_automation_overrides());
    ui.app.edit(&ui.ctx, |session| {
        session.reenable_automation(session.stamp(), Some(track), Some(0))?;
        Ok(session.stamp())
    });
    check(&mut ui);
    assert!(!ui.session().has_automation_overrides());
    for action in [
        Action::Commands(vec![Command::RemoveAutomationLane {
            track: Some(track),
            index: 0,
        }]),
        Action::Undo,
        Action::Redo,
    ] {
        ui.app.dispatch(action, &ui.ctx);
        check(&mut ui);
    }
}
