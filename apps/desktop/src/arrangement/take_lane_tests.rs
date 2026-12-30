// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs,
    time::{Duration, Instant},
};

use super::*;
use ndms_engine::Renderer;
use ndms_media::Audio;

fn fixture() -> (tempfile::TempDir, Harness) {
    let temp = tempfile::tempdir().unwrap();
    let bundle = temp.path().join("takes.nota");
    fs::create_dir_all(bundle.join("samples")).unwrap();
    for (name, frames, level) in [("first", 20_000, 0.125), ("second", 16_000, 0.5)] {
        Audio {
            sample_rate: 8000,
            frames: vec![[level, -level]; frames],
        }
        .write_wav(&bundle.join(format!("samples/{name}.wav")))
        .unwrap();
    }
    let first = "samples/first.wav";
    let second = "samples/second.wav";
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["bpm"] = json!(120);
    manifest["tracks"] = json!([
        {
            "type": 0, "name": "Loop recording", "volume": std::f32::consts::SQRT_2,
            "takes": [
                {"id":11,"group":1,"number":1,"sample":first,"originBeat":0,"sourceOffsetFrames":0,"lengthFrames":20000},
                {"id":12,"group":1,"number":2,"sample":second,"originBeat":1,"sourceOffsetFrames":0,"lengthFrames":16000}
            ],
            "audioClips": [
                {"takeId":11,"sample":first,"startBeat":0,"sourceOffsetFrames":0,"lengthFrames":4000},
                {"takeId":12,"sample":second,"startBeat":1,"sourceOffsetFrames":0,"lengthFrames":16000}
            ]
        },
        {"type":0, "name":"Below"}
    ]);
    fs::write(
        bundle.join("project.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let mut ui = Harness::new(48.);
    ui.app.browser_visible = false;
    ui.app.show_inspector = false;
    ui.app.show_mixer = false;
    let mut workspace = Workspace::new(ProjectDocument::open(&bundle).unwrap(), &ui.ctx, false);
    workspace.arrangement.pixels_per_beat = 48.;
    ui.app.workspace = Some(workspace);
    ui.app.settings.current.arrangement_grid =
        serde_json::from_value(json!({"auto":false,"fixed":3})).unwrap();
    wait_for_waveforms(&mut ui);
    (temp, ui)
}

fn wait_for_waveforms(ui: &mut Harness) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let workspace = ui.app.workspace.as_mut().unwrap();
        if workspace.assets.poll() {
            workspace.refresh();
        }
        if workspace.assets.validation.is_some() {
            assert!(workspace.assets.waveforms["samples/first.wav"].is_ok());
            assert!(workspace.assets.waveforms["samples/second.wav"].is_ok());
            break;
        }
        assert!(Instant::now() < deadline, "test waveform load timed out");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn project(ui: &Harness) -> Value {
    ui.workspace().session.document().manifest().clone()
}

fn pcm(ui: &Harness) -> Vec<[f32; 2]> {
    Renderer::prepare(ui.workspace().session.document(), 8000)
        .unwrap()
        .render(21_000, 257)
        .unwrap()
        .frames
}

fn click(ui: &mut Harness, pos: Pos2, button: PointerButton) {
    for pressed in [true, false] {
        ui.frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
}

fn menu(ui: &mut Harness, lane: &str, item: &str) {
    let open = ui.frame(vec![]);
    let pos = bounds(control(&open, lane).1).left_center() + vec2(12., 0.);
    click(ui, pos, PointerButton::Secondary);
    let menu = ui.frame(vec![]);
    click(
        ui,
        bounds(control(&menu, item).1).center(),
        PointerButton::Primary,
    );
}

fn swipe(ui: &mut Harness, lane: &str, a: f32, b: f32, alt: bool) {
    let open = ui.frame(vec![]);
    let x = bounds(control(&open, "Seek using time ruler").1).left();
    let y = bounds(control(&open, lane).1).center().y;
    let a = pos2(x + a * 48., y);
    let b = pos2(x + b * 48., y);
    let modifiers = Modifiers {
        alt,
        ..Modifiers::NONE
    };
    let gesture = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    };
    let stamp = ui.workspace().session.stamp();
    ui.frame_with_modifiers(vec![Event::PointerMoved(a), gesture(a, true)], modifiers);
    ui.frame_with_modifiers(vec![Event::PointerMoved(b)], modifiers);
    assert_eq!(ui.workspace().session.stamp(), stamp);
    ui.frame_with_modifiers(vec![gesture(b, false)], modifiers);
    assert_eq!(ui.workspace().session.stamp().revision, stamp.revision + 1);
}

#[test]
fn f0889_take_lanes_disclose_comp_snap_and_context_edits_in_one_undo_each() {
    let (temp, mut ui) = fixture();
    let initial = ui.frame(vec![]);
    let below = bounds(control(&initial, "Below").1).top();
    let disclosure = bounds(control(&initial, "Show 2 takes for Loop recording").1).center();
    let original = project(&ui);
    let original_pcm = pcm(&ui);
    click(&mut ui, disclosure, PointerButton::Primary);
    let expanded = ui.frame(vec![]);
    let first = bounds(control(&expanded, "Take 1").1);
    let second = bounds(control(&expanded, "Take 2").1);
    assert!(first.bottom() <= second.top());
    assert!(second.bottom() <= bounds(control(&expanded, "Below").1).top());
    assert_eq!(bounds(control(&expanded, "Below").1).top() - below, 72.);
    assert_eq!(project(&ui), original);
    assert!(!ui.workspace().session.can_undo());

    let x = bounds(control(&expanded, "Seek using time ruler").1).left();
    let color = track_color(ui.workspace().song.tracks[0].color).gamma_multiply(0.85);
    assert!(paints(&expanded, |shape, clip| {
        matches!(shape, Shape::Rect(rect) if rect.fill == color
            && rect.rect.y_range().contains(second.center().y)
            && (rect.rect.left() - (x + 48.)).abs() < 0.05
            && (rect.rect.right() - (x + 240.)).abs() < 0.05
            && clip.contains(rect.rect.center()))
    }));
    click(
        &mut ui,
        pos2(x + 72., first.center().y),
        PointerButton::Primary,
    );
    assert!(!ui.workspace().session.can_undo());

    swipe(&mut ui, "Take 1", 2.2, 3.6, false);
    let snapped = project(&ui);
    let selected = &snapped["tracks"][0]["audioClips"][3];
    assert_eq!(selected["takeId"], 11);
    assert_eq!(selected["startBeat"], 2.);
    assert_eq!(selected["lengthFrames"], 8000);
    let comp_pcm = pcm(&ui);
    let saved = ndms_storage::save_as(
        ui.workspace().session.document(),
        &temp.path().join("saved.nota"),
    )
    .unwrap();
    let reopened = ProjectDocument::open(saved.root()).unwrap();
    assert_eq!(
        reopened.manifest()["tracks"][0]["takes"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        Renderer::prepare(&reopened, 8000)
            .unwrap()
            .render(21_000, 257)
            .unwrap()
            .frames,
        comp_pcm
    );
    assert_ne!(comp_pcm, original_pcm);
    assert!((comp_pcm[9000][0] - 0.125).abs() < 1e-6);

    let open = ui.frame(vec![]);
    let pos = bounds(control(&open, "Take 2").1).left_center() + vec2(12., 0.);
    click(&mut ui, pos, PointerButton::Secondary);
    let shown = ui.frame(vec![]);
    let tree = shown.platform_output.accesskit_update.as_ref().unwrap();
    let named = |(_, node): &(_, egui::accesskit::Node)| node.value() == Some("Take 2");
    assert!(tree.nodes.iter().any(named), "the menu names its take");
    let row = |label: &str| bounds(control(&shown, label).1).center().y;
    assert!(row("Use whole take") < row("Flatten takes"));
    assert!(row("Flatten takes") < row("Delete take"));
    ui.frame(vec![Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);

    menu(&mut ui, "Take 2", "Flatten takes");
    let flat = project(&ui);
    assert_eq!(flat["tracks"][0]["takes"], json!([]));
    let merged = flat["tracks"][0]["audioClips"].as_array().unwrap();
    assert_eq!(merged.len(), 1);
    assert!(merged[0]["takeId"].is_null());
    assert_eq!(pcm(&ui), comp_pcm);
    let flattened = ui.frame(vec![]);
    assert_eq!(bounds(control(&flattened, "Below").1).top(), below);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(project(&ui), snapped);

    let collapsed = ui.frame(vec![]);
    let disclosure = bounds(control(&collapsed, "Show 2 takes for Loop recording").1).center();
    click(&mut ui, disclosure, PointerButton::Primary);
    menu(&mut ui, "Take 1", "Delete take");
    assert_eq!(
        project(&ui)["tracks"][0]["takes"].as_array().unwrap().len(),
        1
    );
    assert_eq!(pcm(&ui), comp_pcm);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(project(&ui), snapped);
    let expanded = ui.frame(vec![]);
    ui.frame(vec![Event::AccessKitActionRequest(
        egui::accesskit::ActionRequest {
            target: control(&expanded, "Take 2").0,
            action: egui::accesskit::Action::Focus,
            data: None,
        },
    )]);
    let shift = Modifiers::SHIFT;
    ui.frame_with_modifiers(
        vec![Event::Key {
            key: egui::Key::F10,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: shift,
        }],
        shift,
    );
    let keyboard_menu = ui.frame(vec![]);
    click(
        &mut ui,
        bounds(control(&keyboard_menu, "Use whole take").1).center(),
        PointerButton::Primary,
    );
    assert_eq!(pcm(&ui), original_pcm);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(project(&ui), snapped);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(project(&ui), original);

    wait_for_waveforms(&mut ui);
    swipe(&mut ui, "Take 1", 3.625, 2.12525, true);
    let free = project(&ui);
    let selected = &free["tracks"][0]["audioClips"][3];
    assert_eq!(selected["startBeat"], 2.12525);
    assert_eq!(selected["lengthFrames"], 5999);
    assert_eq!(free["tracks"][0]["audioClips"][1]["lengthFrames"], 4501);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(project(&ui), original);
    assert!(!ui.workspace().session.can_undo());
}
