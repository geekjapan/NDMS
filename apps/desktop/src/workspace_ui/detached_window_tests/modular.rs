// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn open(ui: &mut DesktopWindows, detach_first: bool) -> (ViewportId, ViewportId) {
    let track = ui.app.workspace.as_ref().unwrap().selected_track().unwrap();
    ui.app.edit(&ui.ctx, |session| {
        session.add_modulator(session.stamp(), track, 6)?;
        Ok(session.stamp())
    });
    ui.app.view = View::Modular;
    ui.idle(ROOT);
    ui.click(ROOT, "Track diagram");
    let detach = |ui: &mut DesktopWindows| {
        ui.click(ROOT, "Open Modular window");
        ui.root
            .viewport_output
            .iter()
            .find_map(|(id, out)| {
                (out.builder.title.as_deref() == Some("Modular · NDMS")).then_some(*id)
            })
            .unwrap()
    };
    let owner = if detach_first { detach(ui) } else { ROOT };
    ui.click(owner, "Scope 0 · Scope settings");
    ui.click(owner, "Open Scope window");
    let scope = *ui
        .children
        .borrow()
        .output
        .keys()
        .find(|id| **id != owner && **id != clip_id())
        .unwrap();
    let modular = if detach_first { owner } else { detach(ui) };
    (modular, scope)
}

fn transport_keys() -> Vec<Event> {
    vec![
        key(Key::Space, Modifiers::NONE),
        key(Key::Enter, Modifiers::NONE),
        key(Key::R, Modifiers::COMMAND),
        key(Key::A, Modifiers::COMMAND | Modifiers::SHIFT),
        key(Key::M, Modifiers::COMMAND),
    ]
}

fn observe(ui: &mut DesktopWindows, input: RawInput) -> Vec<&'static str> {
    let mut actions = Vec::new();
    ui.frame_with(input, |_, action, _| {
        actions.push(match action {
            Action::PlayStop => "Play",
            Action::Stop => "Stop",
            Action::Recording(crate::record::RecordingAction::Toggle) => "Record",
            Action::ToggleAutomationMode => "Automation",
            Action::ToggleMetronome => "Click",
            Action::Undo => "Undo",
            Action::ClipClipboard(_) => "Clipboard",
            _ => "Other",
        })
    });
    actions.sort_unstable();
    actions
}

#[test]
fn f0268_grid_keys_reach_modular_and_only_main_owned_scopes() {
    for detached in [false, true] {
        let mut ui = DesktopWindows::new();
        let (modular, scope) = open(&mut ui, detached);
        let before = ui.app.workspace.as_ref().unwrap().session.stamp();
        ui.shortcut(modular, Key::Num4, Modifiers::COMMAND);
        assert!(!ui.app.settings.current.arrangement_grid.snap);
        ui.shortcut(scope, Key::Num4, Modifiers::COMMAND);
        assert_eq!(ui.app.settings.current.arrangement_grid.snap, !detached);
        assert!(ui.app.settings.current.clip_grid.snap);
        assert_eq!(ui.app.workspace.as_ref().unwrap().session.stamp(), before);
    }
}

#[test]
fn f0157_modular_and_main_owned_scope_dispatch_each_transport_key_once() {
    let mut ui = DesktopWindows::new();
    let (modular, scope) = open(&mut ui, false);
    for id in [ROOT, modular, scope] {
        assert_eq!(
            observe(&mut ui, raw(id, true, transport_keys())),
            ["Automation", "Click", "Play", "Record", "Stop"],
            "{id:?}"
        );
        assert!(observe(&mut ui, raw(id, true, transport_keys())).is_empty());
    }
}

#[test]
fn f0157_modular_owned_scope_keeps_keys_local() {
    let mut ui = DesktopWindows::new();
    let (_, scope) = open(&mut ui, true);
    let mut events = transport_keys();
    events.extend([
        key(Key::Z, Modifiers::COMMAND),
        key(Key::S, Modifiers::NONE),
        Event::Copy,
    ]);
    assert!(observe(&mut ui, raw(scope, true, events)).is_empty());
    assert_eq!(ui.app.playback.keyboard_pitches(), 0);
}

#[test]
fn f0157_modular_scope_and_parent_transfer_and_release_typing_notes() {
    let mut ui = DesktopWindows::new();
    let (modular, scope) = open(&mut ui, false);
    for (id, button, pitch) in [
        (modular, Key::A, 60),
        (scope, Key::S, 62),
        (ROOT, Key::D, 64),
    ] {
        ui.frame(raw(id, true, vec![key(button, Modifiers::NONE)]));
        assert_eq!(ui.app.playback.keyboard_pitches(), 1 << pitch);
    }
    ui.idle(scope);
    assert_eq!(ui.app.playback.keyboard_pitches(), 0);
    for id in [scope, modular] {
        ui.frame(raw(id, true, vec![key(Key::F, Modifiers::NONE)]));
        assert_eq!(ui.app.playback.keyboard_pitches(), 1 << 65);
        let mut release = key(Key::F, Modifiers::SHIFT);
        if let Event::Key { pressed, .. } = &mut release {
            *pressed = false;
        }
        ui.frame(raw(id, true, vec![release]));
        assert_eq!(ui.app.playback.keyboard_pitches(), 0);
    }
}

#[test]
fn f0157_modular_and_scope_clipboard_and_history_use_one_parent_edit() {
    let mut ui = DesktopWindows::new();
    ui.idle(ROOT);
    ui.click(ROOT, "MIDI clip");
    let (modular, scope) = open(&mut ui, false);
    let count = |ui: &DesktopWindows| {
        ui.app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["midiClips"]
            .as_array()
            .unwrap()
            .len()
    };
    ui.frame(raw(
        modular,
        true,
        vec![Event::Copy, key(Key::C, Modifiers::COMMAND)],
    ));
    ui.frame(raw(
        scope,
        true,
        vec![Event::Paste(String::new()), key(Key::V, Modifiers::COMMAND)],
    ));
    assert_eq!(count(&ui), 2);
    ui.shortcut(modular, Key::Z, Modifiers::COMMAND);
    assert_eq!(count(&ui), 1);
    ui.shortcut(scope, Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
    assert_eq!(count(&ui), 2);
    ui.shortcut(ROOT, Key::Z, Modifiers::COMMAND);
    assert_eq!(count(&ui), 1);
}

#[test]
fn f0157_every_window_keeps_its_keys_during_a_take() {
    // Nota ea4778c2 forwards a separate window's keys to the main window in every state
    // (DetailWindow.cs 94-98, DeviceWindow.cs 121, ModularWindow.cs 34, ScopeWindow.cs 86).
    use crate::record::RecordingAction;
    use crate::settings::Shortcut;
    let root = tempfile::tempdir().unwrap();
    let mut ui = DesktopWindows::new();
    ui.app.recording.use_test_recording_input(root.path());
    ui.idle(ROOT);
    ui.click(ROOT, "MIDI clip");
    ui.click(ROOT, "Open clip editor");
    ui.click(ROOT, "Float");
    ui.click(clip_id(), "Synth: Open this device in a separate window");
    let device = ui
        .root
        .viewport_output
        .iter()
        .find_map(|(id, output)| {
            (output.builder.title.as_deref() == Some("Synth · Keys")).then_some(*id)
        })
        .expect("detached Synth viewport");
    let (modular, _) = open(&mut ui, false);
    let scope = ui
        .children
        .borrow()
        .output
        .keys()
        .copied()
        .find(|&id| id != clip_id() && id != device && id != modular)
        .unwrap();
    let session = &ui.app.workspace.as_ref().unwrap().session;
    let track = session.track_id(0).unwrap();
    // Put a harmless edit on top of Undo so Undo during the take keeps the Scope window open.
    let rename = ndms_session::Command::RenameTrack {
        track,
        name: "Lead".into(),
    };
    ui.app
        .dispatch(Action::Commands(vec![rename]), &ui.ctx.clone());
    let arm = ndms_session::Command::SetArmed { track, value: true };
    ui.app
        .dispatch(Action::Commands(vec![arm]), &ui.ctx.clone());
    let start = Action::Recording(RecordingAction::Toggle);
    ui.app.dispatch(start, &ui.ctx.clone());
    assert!(ui.app.recording.capturing());

    // A take that waits for another slot's input refuses every edit.
    let mut waiting = None;
    for locked in [false, true] {
        let stamp = ui.app.workspace.as_ref().unwrap().session.stamp();
        if locked {
            waiting = Some(ui.app.recording.test_pending_join(stamp, track, 0));
        }
        assert_eq!(ui.app.take_allows_edits(), !locked);
        for (name, id) in [
            ("clip", clip_id()),
            ("device", device),
            ("modular", modular),
            ("scope", scope),
        ] {
            ui.frame(raw(id, true, vec![key(Key::A, Modifiers::NONE)]));
            assert_eq!(ui.app.playback.keyboard_pitches(), 1 << 60, "{name} {id:?}");
            let mut release = key(Key::A, Modifiers::NONE);
            if let Event::Key { pressed, .. } = &mut release {
                *pressed = false;
            }
            ui.frame(raw(id, true, vec![release]));
            assert_eq!(ui.app.playback.keyboard_pitches(), 0);
            let mut events = vec![
                key(Key::Z, Modifiers::COMMAND),
                key(Key::M, Modifiers::COMMAND),
                Event::Copy,
            ];
            for command in [Shortcut::Loop, Shortcut::LoopRecordMode] {
                let binding = ui.app.settings.current.bindings(command)[0].unwrap();
                events.push(key(binding.logical_key, binding.modifiers));
            }
            let releases = events
                .iter()
                .filter_map(|event| {
                    let mut release = event.clone();
                    if let Event::Key { pressed, .. } = &mut release {
                        *pressed = false;
                        Some(release)
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>();
            let mut actions = Vec::new();
            ui.frame_with(raw(id, true, events), |_, action, _| {
                actions.push(match action {
                    Action::Undo => "Undo",
                    Action::ToggleMetronome => "Click",
                    Action::ClipClipboard(_) => "Copy",
                    Action::WindowCommand(Shortcut::Loop) => "Loop",
                    Action::WindowCommand(Shortcut::LoopRecordMode) => "Loop mode",
                    _ => "Other",
                });
            });
            ui.frame(raw(id, true, releases));
            actions.sort_unstable();
            assert_eq!(
                actions,
                ["Click", "Copy", "Loop", "Loop mode", "Undo"],
                "{id:?}"
            );
        }
        // Undo waits for the end of a take that refuses edits, and says so.
        let undo = Action::Undo;
        let before = ui.app.workspace.as_ref().unwrap().session.stamp();
        ui.app.notice = None;
        ui.app.dispatch(undo, &ui.ctx.clone());
        assert_eq!(
            ui.app.workspace.as_ref().unwrap().session.stamp() == before,
            locked
        );
        assert_eq!(
            ui.app.notice.as_ref().map(|notice| notice.message.as_str()),
            Some(if locked {
                crate::FINISH_RECORDING
            } else {
                "Undo"
            })
        );
        assert!(ui.app.recording.capturing());
    }
    drop(waiting);
}

#[test]
fn f0157_a_separate_window_switches_the_loop_and_its_recording_mode() {
    use crate::settings::Shortcut;
    let mut ui = DesktopWindows::new();
    let (modular, _) = open(&mut ui, false);
    let press = |ui: &mut DesktopWindows, command| {
        let binding = ui.app.settings.current.bindings(command)[0].unwrap();
        ui.shortcut(modular, binding.logical_key, binding.modifiers);
    };
    let replaces = ui.app.recording.loop_record_replace();
    press(&mut ui, Shortcut::LoopRecordMode);
    assert_eq!(ui.app.recording.loop_record_replace(), !replaces);
    press(&mut ui, Shortcut::Loop);
    let session = &ui.app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().manifest()["transport"]["loopOn"], true);
}

fn editing_keys() -> Vec<Event> {
    let mut events = transport_keys();
    events.extend([
        key(Key::Z, Modifiers::COMMAND),
        key(Key::S, Modifiers::NONE),
        Event::Paste("test".into()),
    ]);
    events
}

#[test]
fn f0157_modular_search_keeps_text_and_enter_local() {
    let mut ui = DesktopWindows::new();
    let (modular, _) = open(&mut ui, false);
    let target = ui.inspect(modular, |out| {
        let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
        nodes
            .iter()
            .filter(|(_, n)| n.role() == egui::accesskit::Role::TextInput)
            .filter_map(|(id, n)| Some((*id, n.bounds()?.y0)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .expect("graph search above the device cards")
            .0
    });
    ui.frame(raw(
        modular,
        true,
        vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Focus,
            target,
            data: None,
        })],
    ));
    ui.frame(raw(
        modular,
        true,
        vec![Event::Text("MissingDevice42".into())],
    ));
    ui.inspect(modular, |out| {
        assert_eq!(
            out.platform_output.accesskit_update.as_ref().unwrap().focus,
            target
        );
        let (_, field) = out
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(id, _)| *id == target)
            .unwrap();
        assert_eq!(field.value(), Some("MissingDevice42"));
        control(out, "No matching nodes");
    });
    let actions = observe(&mut ui, raw(modular, true, editing_keys()));
    assert!(actions.is_empty(), "{actions:?}");
    assert_eq!(ui.app.playback.keyboard_pitches(), 0);
}

#[test]
fn f0157_modular_and_scope_ignore_ime_focus_loss_minimize_and_settings() {
    let mut ui = DesktopWindows::new();
    let (modular, scope) = open(&mut ui, false);
    for id in [modular, scope] {
        for ime in [
            Some(egui::ImeEvent::Preedit("あ".into())),
            None,
            Some(egui::ImeEvent::Commit("あ".into())),
        ] {
            let events = ime
                .into_iter()
                .map(Event::Ime)
                .chain(editing_keys())
                .collect();
            assert!(observe(&mut ui, raw(id, true, events)).is_empty());
            assert_eq!(ui.app.playback.keyboard_pitches(), 0);
        }
        let mut minimized = raw(id, true, editing_keys());
        minimized.viewports.get_mut(&id).unwrap().minimized = Some(true);
        assert!(observe(&mut ui, minimized).is_empty());
        let mut blurred = raw(id, true, editing_keys());
        blurred.events.push(Event::WindowFocused(false));
        assert!(observe(&mut ui, blurred).is_empty());
        assert!(observe(&mut ui, raw(id, false, editing_keys())).is_empty());
    }
    ui.app.settings.open();
    for id in [modular, scope] {
        assert!(observe(&mut ui, raw(id, true, editing_keys())).is_empty());
    }
}

/// The opacity of each cable drawn between two named ports.
fn alphas<const N: usize>(
    ui: &DesktopWindows,
    id: ViewportId,
    cables: [(&str, &str); N],
) -> [u8; N] {
    ui.inspect(id, |out| {
        cables.map(|(a, b)| {
            let (from, to) = (center(out, a), center(out, b));
            out.shapes
                .iter()
                .find_map(|shape| {
                    let Shape::CubicBezier(curve) = &shape.shape else {
                        return None;
                    };
                    if curve.points[0] != from || curve.points[3] != to {
                        return None;
                    }
                    match curve.stroke.color {
                        egui::epaint::ColorMode::Solid(c) => Some(c.a()),
                        _ => None,
                    }
                })
                .unwrap_or_else(|| panic!("{a} to {b}"))
        })
    })
}

#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
fn f0317_global_cables_follow_actual_midi_audio_send_and_detector_activity() {
    let mut ui = DesktopWindows::new();
    let mut rack = ndms_racks::RackState::empty(ndms_racks::RackKind::Audio);
    for (name, mute) in [("Wet", false), ("Silent", true)] {
        rack.chains.push(ndms_racks::Chain {
            name: name.to_owned(),
            mute,
            ..Default::default()
        });
    }
    let (doc, path) = ndms_project::ProjectDocument::new()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let doc = doc.with_manifest(serde_json::json!({
        "formatVersion":39, "bpm":120.0, "tracks":[
            {"name":"Source","type":1,"instrument":{"kind":0,"name":"Voice"},
             "midiClips":[{"startBeat":0,"lengthBeats":8,"notes":[{"pitch":60,"velocity":0.9,"start":1,"length":4}]}],
             "devices":[{"name":"Split","builtinKind":5,"state":path}],
             "sends":[0.25,0,0,0]},
            {"name":"Sink","type":1,"instrument":{"kind":0,"name":"Receiver"},"midiFromTracks":[0],
             "devices":[{"builtinKind":1,"name":"Compressor","sidechainSource":0}]},
            {"name":"Room","type":2,"returnIndex":0}
        ]
    })).unwrap();
    ui.app.replace(doc, &ui.ctx);
    ui.app.view = View::Modular;
    ui.idle(ROOT);
    ui.click(ROOT, "Routing graph");
    ui.click(ROOT, "Open Modular window");
    let id = *ui.children.borrow().output.keys().next().unwrap();
    let wide_frame = |ui: &mut DesktopWindows, events| {
        let mut input = raw(id, true, events);
        input.screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1800., 1200.)));
        ui.frame(input);
    };
    wide_frame(&mut ui, vec![]);
    let cables = |ui: &DesktopWindows| {
        alphas(
            ui,
            id,
            [
                ("Source · Input · MIDI out", "Receiver · MIDI in"),
                ("Source · Output · Main out", "Master · Audio in"),
                ("Source · Output · Send out", "Room · Input · Audio in"),
                ("Source · Input · MIDI out", "Voice · MIDI in"),
                ("Voice · Audio out", "Split · Audio in"),
                ("Wet · Out · Audio out", "Split · Out · Audio in"),
                ("Split · Out · Audio out", "Source · Output · Audio in"),
                (
                    "Source · Output · Sidechain out",
                    "Compressor · Sidechain in",
                ),
                ("Silent · Out · Audio out", "Split · Out · Audio in"),
            ],
        )
    };
    let silent = cables(&ui);
    // A level lasts for 250 ms of transport after a frame asks for it, so both move together.
    let mut clock = crate::record::stepped::SteppedClock::connect(&mut ui.app);
    ui.app.playback.play_recording_test_clock();
    let mut peak = silent;
    let mut heard = false;
    for frames in 0.. {
        clock.step();
        wide_frame(&mut ui, vec![]);
        assert_eq!(ui.app.playback.error, None);
        let values = cables(&ui);
        for (max, value) in peak.iter_mut().zip(values) {
            *max = (*max).max(value);
        }
        heard |= ui.app.playback.peak[0] > 0.01;
        if ui.app.playback.beat > 2. {
            break;
        }
        assert!(frames < 200, "beat {}", ui.app.playback.beat);
    }
    assert!(heard);
    eprintln!(
        "MIDI, Main, Send, fixed MIDI, fixed audio, wet chain, rack out, detector, muted chain alpha {silent:?} -> {peak:?}"
    );
    assert_eq!(peak.last(), silent.last());
    assert!(
        peak[..peak.len() - 1]
            .iter()
            .zip(silent)
            .all(|(a, b)| *a > b)
    );
    assert!(peak[1] > peak[2]);
    wide_frame(&mut ui, vec![key(Key::Enter, Modifiers::NONE)]);
    for frames in 0.. {
        clock.step();
        wide_frame(&mut ui, vec![]);
        if !ui.app.playback.playing {
            break;
        }
        assert!(frames < 200);
    }
    wide_frame(&mut ui, vec![]);
    assert_eq!(cables(&ui), silent);
}

/// ModularView.Global.cs 41-68 at ea4778c2: a cable inside a rack follows the device it leaves.
#[cfg(any(
    target_os = "linux",
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
#[test]
fn f0317_cables_inside_racks_follow_the_device_they_leave() {
    use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
    use std::time::{Duration, Instant};

    let device = |kind| Child {
        kind,
        ..Child::default()
    };
    let chain = |name: &str, instrument, effects: Vec<Child>| Chain {
        name: name.into(),
        instrument,
        effects,
        ..Chain::default()
    };
    let mut kit = RackState::empty(RackKind::Drum);
    kit.chains = vec![Chain {
        trigger: 60,
        ..chain("Pad", device(7), vec![])
    }];
    let nested = Child {
        kind: 4,
        payload: Payload::Rack(Box::new(kit)),
        ..Child::default()
    };
    let mut lead = chain("Lead", device(0), vec![device(4)]);
    lead.midi = vec![device(4)];
    let mut hush = chain("Hush", device(2), vec![device(2)]);
    hush.mute = true;
    let mut keys = RackState::empty(RackKind::Instrument);
    keys.chains = vec![lead, hush, chain("Kit", nested, vec![])];
    let mut split = RackState::empty(RackKind::Audio);
    split.chains = vec![
        chain("Duck", Child::default(), vec![device(1)]),
        chain(
            "Off",
            Child::default(),
            vec![Child {
                bypassed: true,
                ..device(18)
            }],
        ),
    ];
    let doc = ndms_project::ProjectDocument::new();
    let (doc, keys) = doc.with_plugin_state(&keys.encode().unwrap()).unwrap();
    let (doc, split) = doc.with_plugin_state(&split.encode().unwrap()).unwrap();
    let notes = |pitch| {
        serde_json::json!([{"startBeat":0,"lengthBeats":8,"notes":[
            {"pitch":pitch,"velocity":0.9,"start":1,"length":4}]}])
    };
    let doc = doc
        .with_manifest(serde_json::json!({"formatVersion":39,"bpm":120.0,"tracks":[
            {"name":"Keys","type":1,"midiClips":notes(60),
             "instrument":{"kind":3,"name":"Stack","state":keys},
             "devices":[{"name":"Split","builtinKind":5,"state":split},
                        {"name":"Choir","builtinKind":27,"sidechainSource":1}],
             "nestedSidechains":[
                {"host":0,"chain":0,"slot":0,"source":1},
                {"host":0,"chain":1,"slot":0,"source":1}]},
            {"name":"Key","type":1,"midiClips":notes(48),
             "instrument":{"kind":0,"name":"Voice"}}
        ]}))
        .unwrap();
    let mut ui = DesktopWindows::new();
    ui.app.replace(doc, &ui.ctx);
    ui.app.view = View::Modular;
    ui.idle(ROOT);
    ui.click(ROOT, "Routing graph");
    ui.click(ROOT, "Open Modular window");
    let id = *ui.children.borrow().output.keys().next().unwrap();
    let wide_frame = |ui: &mut DesktopWindows| {
        let mut input = raw(id, true, vec![]);
        input.screen_rect = Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(3600., 2400.)));
        ui.frame(input);
    };
    wide_frame(&mut ui);
    let follows = |ui: &DesktopWindows| {
        alphas(
            ui,
            id,
            [
                ("Velocity · MIDI out", "Synth · MIDI in"),
                ("Synth · Audio out", "Utility · Audio in"),
                ("Utility · Audio out", "Lead · Out · Audio in"),
                ("Pad · Out · Audio out", "Drum Rack · Out · Audio in"),
                ("Drum Rack · Out · Audio out", "Kit · Out · Audio in"),
                ("Key · Output · Sidechain out", "Compressor · Sidechain in"),
                ("Key · Input · MIDI out", "Choir · MIDI key in"),
            ],
        )
    };
    let stays_dark = |ui: &DesktopWindows| {
        alphas(
            ui,
            id,
            [
                ("Reverb · Audio out", "Hush · Out · Audio in"),
                ("Key · Output · Sidechain out", "Auto Gain · Sidechain in"),
            ],
        )
    };
    let unmeasured = |ui: &DesktopWindows| {
        alphas(
            ui,
            id,
            [
                ("Stack · MIDI out", "Lead · MIDI in"),
                ("Lead · MIDI out", "Velocity · MIDI in"),
                ("Drum Rack · MIDI out", "Pad · MIDI in"),
            ],
        )
    };
    let (silent, dark) = (follows(&ui), stays_dark(&ui));
    assert_eq!(unmeasured(&ui), [255; 3]);
    ui.app
        .playback
        .prepare_test_output(
            &ui.ctx,
            &ui.app.workspace.as_ref().unwrap().session,
            Some(0.),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut peak = silent;
    let lit = |peak: &[u8; 7]| peak.iter().zip(silent).all(|(a, b)| *a > b);
    // The notes sound from beat 1 to 5. A slow window draws few frames of them.
    while ui.app.playback.beat < 2. || ui.app.playback.beat < 4. && !lit(&peak) {
        wide_frame(&mut ui);
        assert_eq!(ui.app.playback.error, None);
        for (max, value) in peak.iter_mut().zip(follows(&ui)) {
            *max = (*max).max(value);
        }
        assert_eq!(stays_dark(&ui), dark);
        assert_eq!(unmeasured(&ui), [255; 3]);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(lit(&peak), "{silent:?} -> {peak:?}");
}

fn track_diagram() -> DesktopWindows {
    let mut ui = DesktopWindows::new();
    let doc = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion":39,"bpm":120,"tracks":[
                {"type":0,"name":"Voltage","modulators":[{"id":3,"kind":4}]},
                {"type":3,"name":"Bus","devices":[{"name":"Group Gain","builtinKind":4}]},
                {"type":0,"name":"Target","groupId":1,"devices":[
                    {"name":"First Gain","builtinKind":4,"params":[-7.0,0.0]},
                    {"name":"Second Gain","builtinKind":4,"params":[-12.0,0.0]}
                ]}
            ]
        }))
        .unwrap();
    ui.app.replace(doc, &ui.ctx);
    let workspace = ui.app.workspace.as_mut().unwrap();
    workspace
        .arrangement
        .select(workspace.session.track_id(0).unwrap());
    ui.app.view = View::Modular;
    ui.idle(ROOT);
    ui.click(ROOT, "Track diagram");
    ui
}

fn center(out: &FullOutput, label: &str) -> egui::Pos2 {
    let b = control(out, label).1.bounds().unwrap();
    pos2(((b.x0 + b.x1) / 2.) as f32, ((b.y0 + b.y1) / 2.) as f32)
}

fn drag(ui: &mut DesktopWindows, from: egui::Pos2, to: egui::Pos2) {
    let pointer = |pos, pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    for events in [
        vec![Event::PointerMoved(from)],
        vec![pointer(from, true)],
        vec![Event::PointerMoved(from.lerp(to, 0.5))],
        vec![Event::PointerMoved(to)],
        vec![pointer(to, false)],
    ] {
        ui.frame(raw(ROOT, true, events));
    }
    ui.idle(ROOT);
}

#[test]
fn f0317_headers_follow_side_and_open_group_chain_in_docked_track_view_only() {
    let mut ui = track_diagram();
    assert!(center(&ui.root, "Bus").x < center(&ui.root, "Macro 3 · CV out").x);
    ui.app.settings.current.dock_placement.track_headers = dock::TrackHeadersSide::Right;
    ui.idle(ROOT);
    ui.idle(ROOT);
    assert!(center(&ui.root, "Bus").x > center(&ui.root, "Macro 3 · CV out").x);
    ui.click(ROOT, "Bus");
    control(&ui.root, "Bypass Group Gain");
    let has_target = |out: &FullOutput| {
        out.platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some("Target") && n.role() == egui::accesskit::Role::Button)
    };
    assert!(has_target(&ui.root));
    ui.click(ROOT, "Routing graph");
    assert!(!has_target(&ui.root));
    ui.click(ROOT, "Track diagram");
    ui.click(ROOT, "Open Modular window");
    let id = *ui.children.borrow().output.keys().next().unwrap();
    assert!(!ui.inspect(id, has_target));
    ui.control(id, "Dock Modular", AccessAction::Click, None);
    ui.idle(ROOT);
    assert!(has_target(&ui.root));
}

fn placed(out: &FullOutput, label: &str) -> Option<Rect> {
    let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
    nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label) && node.bounds().is_some())
        .map(|(_, node)| {
            let b = node.bounds().unwrap();
            Rect::from_min_max(
                pos2(b.x0 as f32, b.y0 as f32),
                pos2(b.x1 as f32, b.y1 as f32),
            )
        })
}

#[test]
fn f0317_returns_and_master_stay_under_the_scrolling_headers() {
    // Modular shows the Arrangement's own column, footer included
    // (ArrangementView.HeadersOnly.cs:6-10, 105-114 and ArrangementView.cs:479, 3332).
    let mut ui = DesktopWindows::new();
    let mut tracks: Vec<_> = (0..24)
        .map(|i| serde_json::json!({"type":0,"name":format!("Audio {i}")}))
        .collect();
    tracks[0]["modulators"] = serde_json::json!([{"id":3,"kind":4}]);
    tracks.extend((0..2).map(|i| {
        serde_json::json!({"type":2,"name":format!("Return {i}"),"returnIndex":i,
            "devices":[{"name":format!("Echo {i} Gain"),"builtinKind":4,"params":[-7.0,0.0]}]})
    }));
    let doc = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({"formatVersion":39,"bpm":120,"tracks":tracks}))
        .unwrap();
    ui.app.replace(doc, &ui.ctx);
    let workspace = ui.app.workspace.as_mut().unwrap();
    let first = workspace.session.track_id(0).unwrap();
    workspace.arrangement.select(first);
    let volume = |name: &str| format!("Arrangement volume {name}");
    let footer = ["Return 0", "Return 1", "Master"];
    ui.idle(ROOT);
    let arrangement = footer.map(|name| placed(&ui.root, &volume(name)).expect(name));
    ui.app.view = View::Modular;
    ui.idle(ROOT);
    ui.click(ROOT, "Track diagram");
    ui.idle(ROOT);

    let rows = footer.map(|name| placed(&ui.root, &volume(name)).expect(name));
    for (row, own) in rows.iter().zip(arrangement) {
        assert_eq!(
            row.size(),
            own.size(),
            "the same card as in the Arrangement"
        );
    }
    assert!(rows[0].bottom() < rows[1].top() && rows[1].bottom() < rows[2].top());
    let tracks = center(&ui.root, "Audio 1");
    assert!(placed(&ui.root, &volume("Audio 23")).is_none());
    for name in ["Audio 1", "Return 0", "Master"] {
        let meter = format!("Reset Arrangement {name} meter peak hold");
        assert!(placed(&ui.root, &meter).is_some(), "{meter}");
    }

    for _ in 0..40 {
        ui.frame(raw(
            ROOT,
            true,
            vec![
                Event::PointerMoved(tracks),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0., -120.),
                    modifiers: Modifiers::NONE,
                },
            ],
        ));
    }
    ui.idle(ROOT);
    let last = placed(&ui.root, &volume("Audio 23")).expect("the tracks scroll");
    assert!(last.bottom() < rows[0].top());
    assert_eq!(
        footer.map(|name| placed(&ui.root, &volume(name)).unwrap()),
        rows
    );

    // A CV cable reaches a Return's parameters (HeadersOnly.cs:105-114).
    let from = center(&ui.root, "Macro 3 · CV out");
    let to = center(&ui.root, "Return 1");
    drag(&mut ui, from, to);
    control(&ui.root, "Echo 1 Gain");
    ui.shortcut(ROOT, Key::Enter, Modifiers::NONE);
    let manifest = |ui: &DesktopWindows| {
        let session = &ui.app.workspace.as_ref().unwrap().session;
        session.document().manifest().clone()
    };
    assert_eq!(manifest(&ui)["tracks"][0]["cvLinks"][0]["targetTrack"], 25);

    let nodes = &ui
        .root
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes;
    let name = nodes
        .iter()
        .filter(|(_, node)| node.label() == Some("Master"))
        .filter_map(|(_, node)| node.bounds())
        .map(|b| pos2((b.x0 + b.x1) as f32 / 2., (b.y0 + b.y1) as f32 / 2.))
        .find(|at| at.x < rows[2].right() && at.y > rows[1].bottom())
        .expect("Master's name");
    drag(&mut ui, name, name);
    let arrangement = &ui.app.workspace.as_ref().unwrap().arrangement;
    assert!(arrangement.master_selected);
}

#[test]
fn f0317_header_mute_stays_on_the_clicked_track_across_undo_and_redo() {
    let mut ui = track_diagram();
    let track = ui.app.workspace.as_ref().unwrap().selected_track().unwrap();
    ui.app.edit(&ui.ctx, |session| {
        session.add_modulator(session.stamp(), track, 0)?;
        Ok(session.stamp())
    });
    ui.idle(ROOT);
    let row = center(&ui.root, "Target");
    let target = ui
        .root
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, n)| {
            n.label() == Some("M")
                && n.bounds().is_some_and(|b| {
                    (b.y0 - row.y as f64).abs() < 36.
                        && b.x0 > row.x as f64
                        && b.x0 < (row.x + 156.) as f64
                })
        })
        .unwrap()
        .0;
    let mutes = |ui: &DesktopWindows| {
        ui.app
            .workspace
            .as_ref()
            .unwrap()
            .song
            .tracks
            .iter()
            .map(|t| t.mute)
            .collect::<Vec<_>>()
    };
    ui.frame(raw(
        ROOT,
        true,
        vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Click,
            target,
            data: None,
        })],
    ));
    ui.idle(ROOT);
    assert_eq!(mutes(&ui), [false, false, true]);
    ui.shortcut(ROOT, Key::Z, Modifiers::COMMAND);
    assert_eq!(mutes(&ui), [false, false, true]);
    assert!(ui.app.workspace.as_ref().unwrap().session.can_redo());
    ui.shortcut(ROOT, Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
    assert_eq!(mutes(&ui), [false, false, true]);
}

#[test]
fn f0317_headers_accept_cv_and_group_parameter_results_by_device() {
    let mut ui = track_diagram();
    let manifest = |ui: &DesktopWindows| {
        ui.app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()
            .clone()
    };
    let before = manifest(&ui);
    let from = center(&ui.root, "Macro 3 · CV out");
    let to = center(&ui.root, "Target");
    drag(&mut ui, from, to);
    control(&ui.root, "First Gain");
    control(&ui.root, "Second Gain");
    ui.frame(raw(ROOT, true, vec![Event::Text("Gain".into())]));
    ui.shortcut(ROOT, Key::ArrowDown, Modifiers::NONE);
    ui.shortcut(ROOT, Key::Enter, Modifiers::NONE);
    // ParamPickerModel.cs:84-86 also matches the group, so every control of "First Gain" is listed.
    assert_eq!(
        manifest(&ui)["tracks"][0]["cvLinks"],
        serde_json::json!([
            {"source":3,"targetTrack":2,"device":0,"param":1,"base":0.0}
        ])
    );
    ui.shortcut(ROOT, Key::Z, Modifiers::COMMAND);
    assert_eq!(manifest(&ui), before);
    drag(&mut ui, from, to);
    ui.frame(raw(ROOT, true, vec![Event::Text("Second".into())]));
    ui.shortcut(ROOT, Key::Enter, Modifiers::NONE);
    let after = manifest(&ui);
    assert_eq!(
        after["tracks"][0]["cvLinks"],
        serde_json::json!([
            {"source":3,"targetTrack":2,"device":1,"param":0,"base":-12.0}
        ])
    );
    ui.shortcut(ROOT, Key::Z, Modifiers::COMMAND);
    assert_eq!(manifest(&ui), before);
    ui.shortcut(ROOT, Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
    assert_eq!(manifest(&ui), after);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Patched.nota");
    ndms_storage::save_as(ui.app.workspace.as_ref().unwrap().session.document(), &path).unwrap();
    let reopened = ndms_project::ProjectDocument::open(&path).unwrap();
    assert_eq!(reopened.manifest()["tracks"], after["tracks"]);
    ndms_engine::Renderer::prepare(&reopened, 48_000).unwrap();
}

#[test]
fn f0317_fitted_canvas_outlines_the_header_under_a_cv_cable_and_accepts_the_drop() {
    let mut ui = track_diagram();
    let hold = |ui: &mut DesktopWindows, from: egui::Pos2, to: egui::Pos2| {
        let press = Event::PointerButton {
            pos: from,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        };
        for event in [
            Event::PointerMoved(from),
            press,
            Event::PointerMoved(from.lerp(to, 0.5)),
            Event::PointerMoved(to),
        ] {
            ui.frame(raw(ROOT, true, vec![event]));
        }
        let outline: Vec<_> = ui
            .root
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(r)
                    if r.stroke.width > 0.
                        && r.fill == egui::Color32::TRANSPARENT
                        && r.rect.height() < 200.
                        && shape.clip_rect.intersect(r.rect).contains(to) =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .collect();
        ui.frame(raw(
            ROOT,
            true,
            vec![Event::PointerButton {
                pos: to,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        ));
        ui.idle(ROOT);
        outline
    };
    let from = center(&ui.root, "Macro 3 · CV out");
    let to = center(&ui.root, "Target");
    let plain = hold(&mut ui, from, to);
    control(&ui.root, "First Gain");
    ui.shortcut(ROOT, Key::Escape, Modifiers::NONE);
    ui.idle(ROOT);

    ui.click(ROOT, "Fit");
    ui.idle(ROOT);
    let layers: Vec<_> = ui.ctx.memory(|m| m.layer_ids().collect());
    let fitted = layers
        .into_iter()
        .filter_map(|id| ui.ctx.layer_transform_to_global(id))
        .find(|t| t.scaling != 1.)
        .expect("the fitted canvas scales its layer");
    let from = fitted * center(&ui.root, "Macro 3 · CV out");
    let outline = hold(&mut ui, from, to);
    assert_eq!(plain.len(), 1, "{plain:?}");
    assert_eq!(outline.len(), 1, "{outline:?}");
    let (plain, outline) = (plain[0], outline[0]);
    assert!(
        plain.min.distance(outline.min) < 1. && plain.max.distance(outline.max) < 1.,
        "{plain:?} {outline:?}"
    );
    control(&ui.root, "First Gain");
}

#[test]
fn f0317_modular_browser_drop_places_one_node_at_the_pointer_and_undo_redo_keeps_position() {
    let mut ui = track_diagram();
    ui.app.browser_visible = true;
    ui.idle(ROOT);
    ui.idle(ROOT);
    let from = center(&ui.root, "LFO · Modulator");
    let to = pos2(825., 455.);
    let count = |ui: &DesktopWindows| {
        ui.app
            .workspace
            .as_ref()
            .unwrap()
            .session
            .document()
            .manifest()["tracks"][0]["modulators"]
            .as_array()
            .unwrap()
            .len()
    };
    let check_position = |ui: &DesktopWindows| {
        let b = control(&ui.root, "LFO 4").1.bounds().unwrap();
        assert!(
            ((b.x0 + b.x1) * 0.5 - to.x as f64).abs() < 2. && (b.y0 + 60. - to.y as f64).abs() < 2.,
            "{b:?}"
        );
    };
    let header = center(&ui.root, "Bus");
    drag(&mut ui, from, header);
    assert_eq!(count(&ui), 1);
    drag(&mut ui, from, to);
    ui.idle(ROOT);
    assert_eq!(count(&ui), 2);
    check_position(&ui);
    ui.shortcut(ROOT, Key::Z, Modifiers::COMMAND);
    assert_eq!(count(&ui), 1);
    ui.shortcut(ROOT, Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
    assert_eq!(count(&ui), 2);
    check_position(&ui);
    // The scaled canvas takes a node too.
    ui.click(ROOT, "Fit");
    ui.idle(ROOT);
    drag(&mut ui, from, to);
    ui.idle(ROOT);
    assert_eq!(count(&ui), 3);
    ui.shortcut(ROOT, Key::Z, Modifiers::COMMAND);
    ui.click(ROOT, "Fit");
    ui.click(ROOT, "Routing graph");
    drag(&mut ui, from, to);
    assert_eq!(count(&ui), 2);
}

// Nota adds nodes to the Master as to a track (ModularView.cs:444, 1003-1015).
#[test]
fn f0317_the_browser_and_the_palette_add_nodes_to_the_master() {
    let mut ui = track_diagram();
    ui.app.browser_visible = true;
    ui.app
        .workspace
        .as_mut()
        .unwrap()
        .arrangement
        .select_master();
    ui.idle(ROOT);
    ui.idle(ROOT);
    let ids = |ui: &DesktopWindows| {
        let manifest = ui.app.workspace.as_ref().unwrap().session.document();
        let ids = |bus: &serde_json::Value| {
            bus["modulators"]
                .as_array()
                .map_or(0, |modulators| modulators.len())
        };
        (
            ids(&manifest.manifest()["master"]),
            ids(&manifest.manifest()["tracks"][0]),
        )
    };
    assert_eq!(ids(&ui), (0, 1));
    control(&ui.root, "Master · Output");
    let from = center(&ui.root, "LFO · Modulator");
    drag(&mut ui, from, pos2(825., 455.));
    ui.idle(ROOT);
    assert_eq!(ids(&ui), (1, 1));
    control(&ui.root, "LFO 0");

    ui.frame(raw(ROOT, true, super::palette_chord()));
    ui.idle(ROOT);
    ui.frame(raw(ROOT, true, vec![Event::Text("~adsr".into())]));
    ui.shortcut(ROOT, Key::Enter, Modifiers::NONE);
    ui.idle(ROOT);
    assert_eq!(ids(&ui), (2, 1));
    control(&ui.root, "ADSR 1");
    let arrangement = &ui.app.workspace.as_ref().unwrap().arrangement;
    assert!(arrangement.master_selected);
}

#[test]
fn f0157_rebound_keys_change_automation_once_and_never_steal_viewport_focus() {
    let mut ui = DesktopWindows::new();
    let (modular, scope) = open(&mut ui, false);
    ui.app.settings.current = serde_json::from_value(serde_json::json!({
        "shortcuts":{"view.automation":egui::KeyboardShortcut::new(Modifiers::NONE,Key::F4)},
        "alternate_shortcuts":{"view.automation":egui::KeyboardShortcut::new(Modifiers::NONE,Key::F6)},
    })).unwrap();
    let mode = |ui: &DesktopWindows| {
        ui.app
            .workspace
            .as_ref()
            .unwrap()
            .arrangement
            .automation_mode
    };
    for id in [ROOT, modular, scope] {
        ui.shortcut(id, Key::A, Modifiers::COMMAND | Modifiers::SHIFT);
        assert!(!mode(&ui));
        ui.frame(raw(id, true, vec![key(Key::F4, Modifiers::NONE)]));
        assert!(mode(&ui));
        if id != ROOT {
            assert!(
                !ui.root.viewport_output[&ROOT]
                    .commands
                    .iter()
                    .any(|cmd| matches!(cmd, egui::ViewportCommand::Focus))
            );
        }
        ui.shortcut(id, Key::F4, Modifiers::NONE);
        assert!(mode(&ui));
        ui.shortcut(id, Key::F6, Modifiers::NONE);
        assert!(!mode(&ui));
    }
}

#[test]
fn f0317_delete_on_a_clicked_cable_keeps_the_selected_clip() {
    let mut ui = DesktopWindows::new();
    let doc = ndms_project::ProjectDocument::new()
        .with_manifest(serde_json::json!({
            "formatVersion":39,"bpm":120,"tracks":[
                {"type":0,"name":"Source","mainOutput":1},
                {"type":3,"name":"Bus"},
                {"type":1,"name":"Keys","midiClips":[
                    {"name":"Riff","startBeat":0.0,"lengthBeats":4.0,"notes":[]}
                ]}
            ]
        }))
        .unwrap();
    ui.app.replace(doc, &ui.ctx);
    ui.app.view = View::Arrangement;
    ui.idle(ROOT);
    ui.click(ROOT, "Riff");
    ui.app.view = View::Modular;
    ui.idle(ROOT);
    ui.click(ROOT, "Routing graph");
    let tracks = |ui: &DesktopWindows| {
        let session = &ui.app.workspace.as_ref().unwrap().session;
        session.document().manifest()["tracks"].clone()
    };
    let before = tracks(&ui);
    let check =
        |ui: &mut DesktopWindows, id: ViewportId, scale: egui::emath::TSTransform, key: Key| {
            ui.idle(id);
            let (from, to) = ui.inspect(id, |out| {
                (
                    center(out, "Source · Output · Main out"),
                    center(out, "Bus · Input · Audio in"),
                )
            });
            let at = scale * from.lerp(to, 0.5);
            for events in [
                vec![Event::PointerMoved(at)],
                vec![primary(at, true)],
                vec![primary(at, false)],
            ] {
                ui.frame(raw(id, true, events));
            }
            ui.idle(id);
            ui.inspect(id, |out| {
                control(out, "Disconnect");
            });
            assert_eq!(tracks(ui), before);
            if key != Key::Delete {
                ui.shortcut(id, Key::Delete, Modifiers::NONE);
                assert_eq!(tracks(ui), before, "{id:?}");
            }
            ui.shortcut(id, key, Modifiers::NONE);
            let mut expected = before.clone();
            expected[0]["mainOutput"] = serde_json::json!(-1);
            assert_eq!(tracks(ui), expected, "{id:?} {key:?}");
            ui.shortcut(id, Key::Z, Modifiers::COMMAND);
            assert_eq!(tracks(ui), before, "{id:?}");
        };
    let plain = egui::emath::TSTransform::IDENTITY;
    check(&mut ui, ROOT, plain, Key::Delete);
    ui.click(ROOT, "Fit");
    ui.idle(ROOT);
    let layers: Vec<_> = ui.ctx.memory(|m| m.layer_ids().collect());
    let fitted = layers
        .into_iter()
        .filter_map(|id| ui.ctx.layer_transform_to_global(id))
        .find(|t| t.scaling != 1.)
        .expect("the fitted canvas scales its layer");
    check(&mut ui, ROOT, fitted, Key::Delete);
    ui.click(ROOT, "Fit");
    ui.click(ROOT, "Open Modular window");
    let modular = ui
        .root
        .viewport_output
        .iter()
        .find_map(|(id, out)| {
            (out.builder.title.as_deref() == Some("Modular · NDMS")).then_some(*id)
        })
        .unwrap();
    check(&mut ui, modular, plain, Key::Delete);
    // Nota reads the edit.delete binding here (ModularView.cs 2192).
    ui.app.settings.current = serde_json::from_value(serde_json::json!({
        "shortcuts":{"edit.delete":egui::KeyboardShortcut::new(Modifiers::NONE, Key::F6)},
        "alternate_shortcuts":{"edit.delete":egui::KeyboardShortcut::new(Modifiers::NONE, Key::F7)},
    }))
    .unwrap();
    check(&mut ui, modular, plain, Key::F6);
}

fn primary(pos: egui::Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}
