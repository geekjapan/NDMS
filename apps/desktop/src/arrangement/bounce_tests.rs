// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

pub(super) fn select_range(ui: &mut Harness, name: &str, from: f32, to: f32) {
    let output = ui.frame(vec![]);
    let lane = row(&output, &format!("{name} arrangement lane"));
    let beat = ui.workspace().arrangement.pixels_per_beat as f32;
    let at = |time: f32| pos2(lane.left() + beat * time, lane.center().y);
    let (start, end) = (at(from), at(to));
    shift_drag(ui, start, end);
    let range = ui
        .workspace()
        .arrangement
        .bounce_source
        .as_ref()
        .expect("range gesture");
    assert_eq!(
        range.beats,
        [f64::from(from.min(to)), f64::from(from.max(to))]
    );
    assert_eq!(
        range.tracks,
        vec![
            ui.workspace()
                .song
                .tracks
                .iter()
                .find(|track| track.title == name)
                .unwrap()
                .id
        ]
    );
    let output = ui.frame(vec![]);
    click(ui, title(row(&output, "Print")), Modifiers::NONE);
    assert!(ui.workspace().arrangement.time_range.is_none());
}

fn shift_drag(ui: &mut Harness, start: Pos2, end: Pos2) {
    let shift = Modifiers::SHIFT;
    ui.frame_with_modifiers(
        vec![Event::PointerMoved(start), pointer_with(start, true, shift)],
        shift,
    );
    ui.frame_with_modifiers(vec![Event::PointerMoved(end)], shift);
    ui.frame_with_modifiers(vec![pointer_with(end, false, shift)], shift);
}

fn selected() -> Harness {
    let mut ui = project(json!([
        {"type":1,"name":"Source","instrument":{"kind":0},"midiClips":[
            {"name":"Pulse","startBeat":1,"lengthBeats":4,"notes":[
                {"pitch":60,"start":0.5,"length":2,"velocity":1.0}]}]},
        {"type":0,"name":"Print"}
    ]));
    ready(&mut ui);
    ui.app.settings.current.show_menu_bar = true;
    ui.app
        .workspace
        .as_mut()
        .unwrap()
        .arrangement
        .pixels_per_beat = 64.;
    select_range(&mut ui, "Source", 3., 2.);
    assert!(!ui.workspace().session.can_undo());
    ui.app.playback.beat = 5.;
    ui
}

pub(super) fn shortcut(ui: &mut Harness) {
    let modifiers = Modifiers {
        shift: true,
        ..command()
    };
    ui.frame_with_modifiers(vec![key(egui::Key::V, modifiers, false)], modifiers);
    assert!(
        ui.app.freeze.is_some(),
        "{:?}",
        ui.app.notice.as_ref().map(|n| &n.message)
    );
}

pub(super) fn print_pcm(ui: &Harness) -> &[[f32; 2]] {
    let clip = &manifest(ui)["tracks"][1]["audioClips"][0];
    let path = std::path::Path::new(clip["sample"].as_str().unwrap());
    &ui.workspace()
        .session
        .document()
        .prepared_audio(path)
        .unwrap()
        .audio()
        .frames
}

#[test]
fn f1858_shift_drag_clip_and_paste_at_playhead_chases_a_held_note() {
    let mut ui = selected();
    let before = manifest(&ui).clone();
    shortcut(&mut ui);
    finish(&mut ui);
    let after = manifest(&ui).clone();
    let clip = &after["tracks"][1]["audioClips"][0];
    assert_eq!(
        clip["startBeat"],
        5.,
        "{:?}",
        ui.app.notice.as_ref().map(|n| &n.message)
    );
    assert_eq!(clip["name"], "Source");
    assert_eq!(ui.app.playback.beat, 5.);
    assert_eq!(ui.workspace().arrangement.selection.unwrap().clip, Some(0));
    let pcm = print_pcm(&ui).to_vec();
    assert_eq!(pcm.len(), 24000);
    assert!(pcm.iter().any(|sample| sample[0].abs() > 0.001));
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(manifest(&ui), &before);
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert_eq!(manifest(&ui), &after);
    assert_eq!(print_pcm(&ui), pcm);
}

#[test]
fn f1858_edit_and_lane_and_clip_menus_use_the_correct_insert_position() {
    let mut ui = selected();
    let frame = ui.frame(vec![]);
    click_control(&mut ui, &frame, "Edit");
    let menu = ui.frame(vec![]);
    let label = format!(
        "Paste bounced audio {}",
        ui.app
            .settings
            .current
            .label(&ui.ctx, crate::settings::Shortcut::PasteBounced)
    );
    choose(&mut ui, &menu, &label);
    assert!(ui.app.freeze.is_some());
    finish(&mut ui);
    assert_eq!(manifest(&ui)["tracks"][1]["audioClips"][0]["startBeat"], 5.);
    for at in [7., 7.5] {
        ready(&mut ui);
        let frame = ui.frame(vec![]);
        let lane = row(&frame, "Print arrangement lane");
        let pos = pos2(lane.left() + at * 64., lane.center().y);
        for pressed in [true, false] {
            ui.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Secondary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }
        let menu = ui.frame(vec![]);
        choose(&mut ui, &menu, "Paste bounced audio");
        assert!(ui.app.freeze.is_some());
        finish(&mut ui);
        let clips = manifest(&ui)["tracks"][1]["audioClips"].as_array().unwrap();
        assert_eq!(clips.last().unwrap()["startBeat"], f64::from(at));
        assert_eq!(
            ui.workspace().arrangement.selection.unwrap().clip,
            Some(clips.len() - 1)
        );
    }
}

#[test]
fn f1858_the_lane_menu_says_why_bounced_audio_cannot_be_pasted() {
    let mut ui = selected();
    ui.ctx.style_mut(|style| {
        style.interaction.tooltip_delay = 0.0;
        style.interaction.show_tooltips_only_when_still = false;
    });
    let stamp = ui.workspace().session.stamp();
    let track = ui.workspace().session.track_id(0).unwrap();
    for (recording, expected) in [
        (false, "Stop playback before rendering tracks."),
        (true, crate::FINISH_RECORDING),
    ] {
        let _pending = recording.then(|| ui.app.recording.test_pending_slot(stamp, track, 0));
        ui.app.playback.playing = !recording;
        let frame = ui.frame(vec![]);
        let lane = row(&frame, "Print arrangement lane");
        let menu = right_click(&mut ui, pos2(lane.left() + 7. * 64., lane.center().y));
        let entry = row(&menu, "Paste bounced audio").center();
        // egui shows no tooltip in the first 0.1 seconds after a click.
        for _ in 0..8 {
            ui.frame(vec![]);
        }
        ui.frame(vec![Event::PointerMoved(entry)]);
        let shown = ui.frame(vec![]);
        let nodes = shown.platform_output.accesskit_update.unwrap().nodes;
        assert!(
            nodes
                .iter()
                .any(|(_, node)| [node.label(), node.value()].contains(&Some(expected))),
            "{expected}"
        );
        ui.frame(vec![key(egui::Key::Escape, Modifiers::NONE, false)]);
        assert!(ui.app.freeze.is_none());
    }
}

#[test]
fn f1858_native_paste_release_cancel_and_changed_project_discard_the_result() {
    let mut ui = selected();
    let before = manifest(&ui).clone();
    let modifiers = Modifiers {
        shift: true,
        ..command()
    };
    ui.frame_with_modifiers(vec![Event::Paste("synthetic".into())], modifiers);
    assert!(ui.app.freeze.is_some());
    release_v(&mut ui, modifiers);
    assert!(ui.app.freeze.is_some());
    ui.app.dispatch(Action::CancelFreeze, &ui.ctx);
    finish(&mut ui);
    assert_eq!(manifest(&ui), &before);
    assert!(!ui.workspace().session.can_undo());
    shortcut(&mut ui);
    let session = &mut ui.app.workspace.as_mut().unwrap().session;
    session
        .apply(
            session.stamp(),
            &[Command::RenameTrack {
                track: session.track_id(1).unwrap(),
                name: "Updated".into(),
            }],
        )
        .unwrap();
    let changed = manifest(&ui).clone();
    finish(&mut ui);
    assert_eq!(manifest(&ui), &changed);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(manifest(&ui), &before);
}

fn release_v(ui: &mut Harness, modifiers: Modifiers) {
    ui.frame_with_modifiers(
        vec![Event::Key {
            key: egui::Key::V,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers,
        }],
        modifiers,
    );
}

#[test]
fn f1858_one_paste_per_key_and_empty_clipboard_can_bounce_audio_in_place() {
    let mut ui = selected();
    let modifiers = Modifiers {
        shift: true,
        ..command()
    };
    ui.frame_with_modifiers(vec![Event::Paste("synthetic".into())], modifiers);
    finish(&mut ui);
    ready(&mut ui);
    let before = manifest(&ui).clone();
    let original = print_pcm(&ui).to_vec();
    release_v(&mut ui, modifiers);
    assert!(ui.app.freeze.is_none(), "key release repeated the paste");
    select_range(&mut ui, "Print", 5., 6.);
    release_v(&mut ui, modifiers);
    assert!(ui.app.freeze.is_some());
    finish(&mut ui);
    let clips = manifest(&ui)["tracks"][1]["audioClips"].as_array().unwrap();
    assert_eq!(clips.len(), 1);
    assert_eq!(clips[0]["name"], "Print");
    assert_eq!(print_pcm(&ui).len(), original.len());
    assert!(print_pcm(&ui).iter().any(|frame| frame[0].abs() > 0.001));
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(manifest(&ui), &before);
    assert_eq!(print_pcm(&ui), original);
}

#[test]
fn f1858_a_new_multitrack_selection_replaces_the_last_single_source() {
    let mut ui = selected();
    let frame = ui.frame(vec![]);
    let source = row(&frame, "Source arrangement lane");
    let print = row(&frame, "Print arrangement lane");
    shift_drag(
        &mut ui,
        pos2(source.left() + 128., source.center().y),
        pos2(print.left() + 192., print.center().y),
    );
    let workspace = ui.workspace();
    let track = workspace.session.track_id(1).unwrap();
    assert!(
        !workspace
            .arrangement
            .can_paste_bounced(&workspace.session, track)
    );
    let stamp = workspace.session.stamp();
    ui.app
        .dispatch(Action::PasteBounced(stamp, Some((track, 3.))), &ui.ctx);
    assert!(ui.app.freeze.is_none());
    assert_eq!(ui.workspace().session.stamp(), stamp);
    assert!(
        ui.app
            .notice
            .as_ref()
            .unwrap()
            .message
            .contains("just one track")
    );
}
