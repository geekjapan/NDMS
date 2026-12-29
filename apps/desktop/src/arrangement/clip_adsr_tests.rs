// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use audio_view::Handle;

/// Two linked clips of four beats at 120 BPM, with 250 ms for each stage.
fn shaped() -> (tempfile::TempDir, Harness) {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let audio = ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.25; 2]; 96_000],
    };
    let project = clip_sample_tests::project_with_file(&ctx, &audio, |data| {
        let clip = |name| {
            json!([{"name":name, "sample":"samples/input.wav", "startBeat":0.,
                "lengthFrames":96_000,
                "adsr":{"attack":0.5,"decay":0.5,"sustain":0.5,"release":0.5}}])
        };
        data["tracks"] = json!([
            {"type":0, "name":"Audio", "groupId":2, "audioClips":clip("Long")},
            {"type":0, "name":"Other", "groupId":2, "audioClips":clip("Match")},
            {"type":3, "name":"Linked", "editLink":true}
        ]);
    });
    audio_harness(ctx, project)
}

fn shape(ui: &Harness, track: usize) -> ndms_session::ClipAdsr {
    audio_view::read_adsr(&ui.manifest()["tracks"][track]["audioClips"][0])
}

fn point(ui: &mut Harness, handle: Handle) -> Pos2 {
    let clip = bounds(control(&ui.frame(vec![]), "Long").1);
    clip_adsr_frame(clip, 4.).handle_point(handle, shape(ui, 0))
}

fn open(ui: &mut Harness, handle: Handle) {
    let at = point(ui, handle);
    clip_press(ui, at, Modifiers::ALT);
    ui.frame_with_modifiers(vec![pointer(at, false)], Modifiers::ALT);
    ui.frame(vec![]);
    ui.frame(vec![]);
    assert!(ui.ctx.wants_keyboard_input(), "{handle:?} takes no typing");
}

fn put(ui: &mut Harness, text: &str) {
    ui.frame(vec![Event::Text(text.into())]);
}

fn offers(output: &FullOutput, label: &str) -> bool {
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    tree.nodes
        .iter()
        .any(|(_, node)| node.label() == Some(label))
}

/// ArrangementView.LaneControl.cs 35-69 and ClipAdsrKit.cs 255-290.
#[test]
fn f2014_an_option_click_types_the_stage_of_a_handle_for_the_linked_clips() {
    let (_dir, mut ui) = shaped();
    let before = ui.manifest().clone();
    for (handle, text, [attack, decay, sustain, release]) in [
        (Handle::Attack, "500 ms", [1., 0.5, 0.5, 0.5]),
        // The box showed milliseconds.
        (Handle::Attack, "125", [0.25, 0.5, 0.5, 0.5]),
        (Handle::Attack, "0.75 s", [1.5, 0.5, 0.5, 0.5]),
        // The other stages leave three beats.
        (Handle::Attack, "10 s", [3., 0.5, 0.5, 0.5]),
        (Handle::DecaySustain, "0 ms", [0.5, 0., 0.5, 0.5]),
        (Handle::Release, "1 s", [0.5, 0.5, 0.5, 2.]),
    ] {
        open(&mut ui, handle);
        assert!(ui.selected_titles().is_empty(), "typing does not select");
        put(&mut ui, text);
        assert_eq!(ui.manifest(), &before, "{text}");
        ui.chord(Modifiers::NONE, Key::Enter);
        ui.frame(vec![]);
        for track in [0, 1] {
            let shape = shape(&ui, track);
            assert_eq!(
                [shape.attack, shape.decay, shape.sustain, shape.release],
                [attack, decay, sustain, release],
                "{handle:?} {text}"
            );
        }
        assert!(!ui.ctx.wants_keyboard_input());
        ui.app.dispatch(Action::Undo, &ui.ctx);
        assert_eq!(ui.manifest(), &before, "{text} is one step");
    }
}

#[test]
fn f2014_tab_goes_from_decay_to_sustain_and_other_text_changes_nothing() {
    let (_dir, mut ui) = shaped();
    let before = ui.manifest().clone();
    open(&mut ui, Handle::DecaySustain);
    put(&mut ui, "500 ms");
    ui.chord(Modifiers::NONE, Key::Tab);
    ui.frame(vec![]);
    ui.frame(vec![]);
    assert_eq!(shape(&ui, 0).decay, 1.);
    assert!(ui.ctx.wants_keyboard_input());
    put(&mut ui, "-6 dB");
    // A click elsewhere takes the value.
    let away = bounds(control(&ui.frame(vec![]), "Long").1).center() + vec2(60., 20.);
    ui.frame(vec![Event::PointerMoved(away), pointer(away, true)]);
    ui.frame(vec![pointer(away, false)]);
    let sustain = 10_f64.powf(-6. / 20.);
    assert!((shape(&ui, 1).sustain - sustain).abs() < 1e-6);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.manifest(), &before);

    for (text, key) in [
        ("abc", Key::Enter),
        ("250 ms", Key::Enter),
        ("1 s", Key::Escape),
    ] {
        open(&mut ui, Handle::Release);
        put(&mut ui, text);
        ui.chord(Modifiers::NONE, key);
        ui.frame(vec![]);
        assert_eq!(ui.manifest(), &before, "{text}");
        assert!(!ui.ctx.wants_keyboard_input(), "{text}");
    }
}

/// ArrangementView.LaneControl.cs 283-287 and ValueEntry.cs 332-361.
#[test]
fn f2014_a_right_click_on_a_handle_opens_its_menu_and_not_the_clip_menu() {
    let (_dir, mut ui) = shaped();
    let before = ui.manifest().clone();
    let at = point(&mut ui, Handle::DecaySustain);
    let menu = context_menu(&mut ui, at);
    assert!(offers(&menu, "Type value…") && !offers(&menu, "Split here"));
    assert!(ui.selected_titles().is_empty());
    click_control(&mut ui, &menu, "Reset to default");
    for track in [0, 1] {
        let shape = shape(&ui, track);
        assert_eq!([shape.decay, shape.sustain], [0., 1.]);
        assert_eq!([shape.attack, shape.release], [0.5, 0.5]);
    }
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.manifest(), &before);

    let at = point(&mut ui, Handle::Attack);
    let menu = context_menu(&mut ui, at);
    click_control(&mut ui, &menu, "Type value…");
    ui.frame(vec![]);
    ui.frame(vec![]);
    put(&mut ui, "1 s");
    ui.chord(Modifiers::NONE, Key::Enter);
    assert_eq!(shape(&ui, 0).attack, 2.);

    let body = bounds(control(&ui.frame(vec![]), "Long").1).center() + vec2(60., 20.);
    let menu = context_menu(&mut ui, body);
    assert!(offers(&menu, "Split here") && !offers(&menu, "Type value…"));
}
