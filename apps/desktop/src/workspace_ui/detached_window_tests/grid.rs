// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::edit_grid::{EditGrid, GridSettings};

fn press(ui: &mut DesktopWindows, host: ViewportId, button: Key, modifiers: Modifiers) {
    let mut release = key(button, modifiers);
    if let Event::Key { pressed, .. } = &mut release {
        *pressed = false;
    }
    ui.frame(raw(host, true, vec![key(button, modifiers), release]));
    ui.idle(host);
}

fn step(settings: GridSettings) -> f64 {
    EditGrid {
        meter: &ndms_transport::MeterMap::default(),
        settings,
        zoom: 32.,
        bar: 4.,
    }
    .step()
}

#[test]
fn f0268_default_grid_steps_follow_the_focused_editor_without_project_edits() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    for (host, fixed) in [(ROOT, 1.), (clip_id(), 0.25)] {
        let grids = |ui: &DesktopWindows| {
            let prefs = &ui.app.settings.current;
            if host == ROOT {
                (prefs.arrangement_grid, prefs.clip_grid)
            } else {
                (prefs.clip_grid, prefs.arrangement_grid)
            }
        };
        let (initial, other) = grids(&ui);
        assert_eq!(step(initial), 0.5);
        for (key, expected) in [
            (Key::Num1, 0.25),
            (Key::Num2, 0.5),
            (Key::Num5, fixed),
            (Key::Num2, fixed * 2.),
            (Key::Num1, fixed),
            (Key::Num3, fixed * 2. / 3.),
        ] {
            press(&mut ui, host, key, Modifiers::COMMAND);
            let (current, untouched) = grids(&ui);
            assert!(
                (step(current) - expected).abs() < 1e-9,
                "{host:?} {key:?} {current:?}"
            );
            assert_eq!(untouched, other);
        }
        press(&mut ui, host, Key::Num4, Modifiers::COMMAND);
        assert!(!grids(&ui).0.snap);
        assert_eq!(grids(&ui).1, other);
    }
    assert!(!ui.app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f0268_grid_keys_in_device_windows_follow_the_owner_and_mixer_keys_stay_local() {
    let mut ui = DesktopWindows::new();
    ui.idle(ROOT);
    ui.click(ROOT, "Devices");
    ui.click(ROOT, "Synth: Open this device in a separate window");
    let device = *ui.children.borrow().output.keys().next().unwrap();
    press(&mut ui, device, Key::Num4, Modifiers::COMMAND);
    assert!(!ui.app.settings.current.arrangement_grid.snap);
    assert!(ui.app.settings.current.clip_grid.snap);
    ui.click(ROOT, "Pop out");
    press(&mut ui, mixer_id(), Key::Num4, Modifiers::COMMAND);
    assert!(!ui.app.settings.current.arrangement_grid.snap);
    assert!(ui.app.settings.current.clip_grid.snap);
    assert!(!ui.app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f0268_rebound_grid_keys_replace_the_defaults_in_both_windows() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    ui.app.settings.current = serde_json::from_value(serde_json::json!({
        "shortcuts": {"grid.snap": egui::KeyboardShortcut::new(Modifiers::NONE, Key::F6)},
        "alternate_shortcuts": {"grid.snap": egui::KeyboardShortcut::new(Modifiers::NONE, Key::F7)},
        "cleared_shortcuts": ["grid.adaptive"]
    }))
    .unwrap();
    for host in [ROOT, clip_id()] {
        let snap = |ui: &DesktopWindows| {
            let prefs = &ui.app.settings.current;
            (prefs.arrangement_grid.snap, prefs.clip_grid.snap)
        };
        press(&mut ui, host, Key::Num4, Modifiers::COMMAND);
        press(&mut ui, host, Key::Num5, Modifiers::COMMAND);
        ui.frame(raw(
            host,
            false,
            vec![key(Key::F6, Modifiers::NONE), Event::WindowFocused(false)],
        ));
        assert_eq!(snap(&ui), (true, true));
        assert_eq!(step(ui.app.settings.current.arrangement_grid), 0.5);
        assert_eq!(step(ui.app.settings.current.clip_grid), 0.5);
        press(&mut ui, host, Key::F6, Modifiers::NONE);
        assert_eq!(snap(&ui), (host != ROOT, host == ROOT));
        press(&mut ui, host, Key::F7, Modifiers::NONE);
        assert_eq!(snap(&ui), (true, true));
    }
}

/// Presses a key, repeats it while held, then releases it. Returns the snap state per frame.
fn hold(ui: &mut DesktopWindows, host: ViewportId, button: Key, modifiers: Modifiers) -> [bool; 3] {
    let snap = |ui: &DesktopWindows| {
        let prefs = &ui.app.settings.current;
        if host == ROOT {
            prefs.arrangement_grid.snap
        } else {
            prefs.clip_grid.snap
        }
    };
    let states = [false, true, true].map(|again| {
        let mut down = key(button, modifiers);
        if let Event::Key { repeat, .. } = &mut down {
            *repeat = again;
        }
        ui.frame(raw(host, true, vec![down]));
        snap(ui)
    });
    let mut up = key(button, modifiers);
    if let Event::Key { pressed, .. } = &mut up {
        *pressed = false;
    }
    ui.frame(raw(host, true, vec![up]));
    states
}

#[test]
fn f0268_held_grid_keys_repeat_like_the_menu_and_bare_keys_run_once_in_the_main_window() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    let toggles = [false, true, false];
    let once = [false; 3];
    for host in [ROOT, clip_id()] {
        assert_eq!(hold(&mut ui, host, Key::Num4, Modifiers::COMMAND), toggles);
        press(&mut ui, host, Key::Num4, Modifiers::COMMAND);
    }
    for (primary, alternative, held, repeats_in_main) in [
        (
            (Modifiers::NONE, Key::F6),
            None,
            (Modifiers::NONE, Key::F6),
            true,
        ),
        (
            (Modifiers::NONE, Key::B),
            None,
            (Modifiers::NONE, Key::B),
            false,
        ),
        (
            (Modifiers::COMMAND, Key::Num4),
            Some((Modifiers::ALT, Key::F7)),
            (Modifiers::ALT, Key::F7),
            false,
        ),
    ] {
        let binding = |(modifiers, key)| egui::KeyboardShortcut::new(modifiers, key);
        let mut prefs = serde_json::json!({"shortcuts": {"grid.snap": binding(primary)}});
        if let Some(alternative) = alternative {
            prefs["alternate_shortcuts"] = serde_json::json!({"grid.snap": binding(alternative)});
        }
        ui.app.settings.current = serde_json::from_value(prefs).unwrap();
        ui.idle(ROOT);
        for host in [ROOT, clip_id()] {
            assert_eq!(
                hold(&mut ui, host, held.1, held.0),
                if host != ROOT || repeats_in_main {
                    toggles
                } else {
                    once
                },
                "{held:?} {host:?}"
            );
        }
    }
    // The same rule for the two density commands: bare B moves one step or two.
    ui.app.settings.current = serde_json::from_value(serde_json::json!({
        "shortcuts": {"grid.wider": egui::KeyboardShortcut::new(Modifiers::NONE, Key::B)}
    }))
    .unwrap();
    ui.idle(ROOT);
    for (host, label) in [(ROOT, "Arrangement"), (clip_id(), "Clip")] {
        press(&mut ui, host, Key::Num1, Modifiers::COMMAND);
        let narrow = ui.app.notice.as_ref().unwrap().message.clone();
        press(&mut ui, host, Key::B, Modifiers::NONE);
        let one = ui.app.notice.as_ref().unwrap().message.clone();
        press(&mut ui, host, Key::Num1, Modifiers::COMMAND);
        assert_eq!(ui.app.notice.as_ref().unwrap().message, narrow);
        hold(&mut ui, host, Key::B, Modifiers::NONE);
        let held = &ui.app.notice.as_ref().unwrap().message;
        assert!(held.starts_with(label) && *held != narrow, "{held}");
        assert_eq!(*held == one, host == ROOT, "{held} {one}");
    }
    assert!(!ui.app.workspace.as_ref().unwrap().session.can_undo());
}

#[test]
fn f0268_the_arrangement_grid_label_follows_the_meter_at_the_playhead() {
    let mut ui = DesktopWindows::new();
    let ctx = ui.ctx.clone();
    ui.app.edit(&ctx, |session| {
        session.apply(
            session.stamp(),
            &[
                Command::SetMeterMarker {
                    from_bar: Some(0),
                    bar: 0,
                    numerator: 2,
                    denominator: 4,
                },
                Command::SetMeterMarker {
                    from_bar: None,
                    bar: 4,
                    numerator: 1,
                    denominator: 4,
                },
            ],
        )
    });
    ui.app
        .workspace
        .as_mut()
        .unwrap()
        .arrangement
        .pixels_per_beat = 8.;
    let stamp = ui.app.workspace.as_ref().unwrap().session.stamp();
    // A 2/4 bar is 16 px, a 1/4 bar 8 px. The view itself stays at the start.
    for (beat, medium, wide) in [(0., "1 bar", "2 bars"), (8., "2 bars", "4 bars")] {
        ui.app.playback.beat = beat;
        ui.idle(ROOT);
        ui.idle(ROOT);
        let medium = format!("Auto · {medium}");
        assert!(
            ui.inspect(ROOT, |out| text_is_painted(out, &medium)),
            "{beat}"
        );
        press(&mut ui, ROOT, Key::Num2, Modifiers::COMMAND);
        assert_eq!(
            ui.app.notice.as_ref().unwrap().message,
            format!("Arrangement grid · Auto · {wide}")
        );
        press(&mut ui, ROOT, Key::Num1, Modifiers::COMMAND);
    }
    assert_eq!(ui.app.workspace.as_ref().unwrap().session.stamp(), stamp);
}

fn click_text(ui: &mut DesktopWindows, host: ViewportId, label: &str) {
    click_painted(ui, host, label, |texts| texts.next());
}

fn click_painted(
    ui: &mut DesktopWindows,
    host: ViewportId,
    label: &str,
    pick: impl FnOnce(&mut dyn DoubleEndedIterator<Item = egui::Pos2>) -> Option<egui::Pos2>,
) {
    let pos = ui.inspect(host, |output| {
        let mut texts = output.shapes.iter().filter_map(|entry| match &entry.shape {
            Shape::Text(text) if text.galley.text() == label => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        });
        pick(&mut texts).unwrap_or_else(|| panic!("missing {label}"))
    });
    for pressed in [true, false] {
        ui.frame(raw(
            host,
            true,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
        ));
    }
    ui.idle(host);
}

#[test]
fn f0268_audio_keys_and_palette_target_envelopes_or_warp_but_skip_adsr() {
    for warped in [false, true] {
        for host in [ROOT, clip_id()] {
            let mut ui = audio_window(warped);
            if host != ROOT {
                ui.click(ROOT, "Float");
                ui.idle(host);
            }
            let snap = |ui: &DesktopWindows| {
                let prefs = &ui.app.settings.current;
                (prefs.arrangement_grid.snap, prefs.clip_grid.snap)
            };
            click_text(&mut ui, host, "Sample");
            press(&mut ui, host, Key::Num4, Modifiers::COMMAND);
            assert_eq!(
                snap(&ui),
                (warped, !warped),
                "Sample {host:?}, warp {warped}"
            );
            press(&mut ui, host, Key::Num4, Modifiers::COMMAND);
            ui.click(host, "ADSR");
            press(&mut ui, host, Key::Num4, Modifiers::COMMAND);
            assert_eq!(snap(&ui), (false, true), "ADSR {host:?}, warp {warped}");
            assert_eq!(
                ui.app.notice.as_ref().unwrap().message,
                "Arrangement grid · Snap off"
            );
            // The envelope picker paints after the side panel, and its menu after the lanes.
            for label in ["ADSR", "Volume"] {
                click_painted(&mut ui, host, label, |texts| texts.next_back());
            }
            press(&mut ui, host, Key::Num5, Modifiers::COMMAND);
            assert_eq!(step(ui.app.settings.current.clip_grid), 0.25);
            assert_eq!(
                ui.app.notice.as_ref().unwrap().message,
                "Clip editor grid · 1/16"
            );
            assert!(ui.inspect(host, |out| text_is_painted(out, "1/16")));
            ui.frame(raw(host, true, palette_chord()));
            ui.idle(host);
            ui.frame(raw(host, true, vec![Event::Text(">grid.snap".into())]));
            press(&mut ui, host, Key::Enter, Modifiers::NONE);
            assert!(!palette_drawn(&ui, host));
            assert_eq!(
                snap(&ui),
                (false, false),
                "Envelope {host:?}, warp {warped}"
            );
            assert!(!ui.app.workspace.as_ref().unwrap().session.can_undo());
            assert_eq!(
                ui.app.notice.as_ref().unwrap().message,
                "Clip editor grid · Snap off"
            );
        }
    }
}

#[test]
fn f0268_grid_texts_follow_the_interface_language() {
    let texts = |ui: &DesktopWindows, host| {
        ui.inspect(host, |out| {
            out.shapes
                .iter()
                .filter_map(|entry| match &entry.shape {
                    Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        })
    };
    for host in [ROOT, clip_id()] {
        let mut ui = audio_window(false);
        if host != ROOT {
            ui.click(ROOT, "Float");
            ui.idle(host);
        }
        click_text(&mut ui, host, "Sample");
        ui.app.settings.current.language = crate::settings::Language::Japanese;
        ui.idle(ROOT);
        ui.idle(host);
        let shown = texts(&ui, host);
        assert!(
            shown.contains(&"サンプルをスナップするには、ワープを有効にしてください。".to_owned()),
            "{host:?} {shown:?}"
        );
        let grid = shown
            .iter()
            .find(|text| text.starts_with("自動 · "))
            .unwrap_or_else(|| panic!("{host:?} {shown:?}"))
            .clone();
        // The docked clip editor paints before the arrangement.
        click_text(&mut ui, host, &grid);
        ui.idle(host);
        let menu = texts(&ui, host);
        // Nota keeps the density and bar names in English.
        for label in [
            "自動 · Narrow",
            "4 bars",
            "三連符",
            "付点",
            "グリッドにスナップ",
        ] {
            assert!(
                menu.contains(&label.to_owned()),
                "{label} {host:?} {menu:?}"
            );
        }
        press(&mut ui, host, Key::Escape, Modifiers::NONE);
        press(&mut ui, ROOT, Key::Num1, Modifiers::COMMAND);
        let notice = &ui.app.notice.as_ref().unwrap().message;
        assert!(
            notice.starts_with("アレンジのグリッド · 自動 · "),
            "{notice}"
        );
    }
}

#[test]
fn f0268_grid_keys_work_in_both_windows_during_a_take() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    let session = &ui.app.workspace.as_ref().unwrap().session;
    let (stamp, track) = (session.stamp(), session.track_id(0).unwrap());
    let pending = ui.app.recording.test_pending_slot(stamp, track, 0);
    assert!(ui.app.recording.capturing());
    for host in [ROOT, clip_id()] {
        let snap = |ui: &DesktopWindows| {
            let prefs = &ui.app.settings.current;
            [prefs.arrangement_grid.snap, prefs.clip_grid.snap]
        };
        let [arrangement, clip] = snap(&ui);
        press(&mut ui, host, Key::Num4, Modifiers::COMMAND);
        assert_eq!(
            snap(&ui),
            [arrangement ^ (host == ROOT), clip ^ (host != ROOT)],
            "{host:?}"
        );
        press(&mut ui, host, Key::Num1, Modifiers::COMMAND);
        let area = if host == ROOT {
            "Arrangement grid"
        } else {
            "Clip editor grid"
        };
        let notice = &ui.app.notice.as_ref().unwrap().message;
        assert!(notice.starts_with(area), "{notice}");
        // Project edits still wait for the take in the clip window.
        press(&mut ui, host, Key::Z, Modifiers::COMMAND);
        assert_eq!(ui.app.workspace.as_ref().unwrap().session.stamp(), stamp);
    }
    assert!(ui.app.recording.capturing());
    drop(pending);
}

#[test]
fn f1880_the_command_list_opens_from_each_window_during_a_take() {
    let mut ui = DesktopWindows::new();
    ui.open_clip_and_mixer();
    toggle_snap_from_the_list_during_a_take(&mut ui, &[ROOT, clip_id()]);

    let mut ui = DesktopWindows::new();
    ui.idle(ROOT);
    ui.click(ROOT, "Devices");
    ui.click(ROOT, "Synth: Open this device in a separate window");
    let device = *ui.children.borrow().output.keys().next().unwrap();
    toggle_snap_from_the_list_during_a_take(&mut ui, &[device]);
}

fn toggle_snap_from_the_list_during_a_take(ui: &mut DesktopWindows, hosts: &[ViewportId]) {
    let session = &ui.app.workspace.as_ref().unwrap().session;
    let (stamp, track) = (session.stamp(), session.track_id(0).unwrap());
    let pending = ui.app.recording.test_pending_slot(stamp, track, 0);
    for &host in hosts {
        let snap = |ui: &DesktopWindows| {
            let prefs = &ui.app.settings.current;
            [prefs.arrangement_grid.snap, prefs.clip_grid.snap]
        };
        let [arrangement, clip] = snap(ui);
        ui.frame(raw(host, true, palette_chord()));
        ui.idle(host);
        ui.idle(host);
        assert!(palette_drawn(ui, host), "{host:?}");
        ui.frame(raw(host, true, vec![Event::Text(">grid.snap".into())]));
        press(ui, host, Key::Enter, Modifiers::NONE);
        assert!(!palette_drawn(ui, host), "{host:?}");
        let from_clip = host == clip_id();
        assert_eq!(
            snap(ui),
            [arrangement ^ !from_clip, clip ^ from_clip],
            "{host:?}"
        );
    }
    assert_eq!(ui.app.workspace.as_ref().unwrap().session.stamp(), stamp);
    assert!(ui.app.recording.capturing());
    drop(pending);
}
