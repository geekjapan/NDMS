// SPDX-License-Identifier: AGPL-3.0-only

use std::{collections::BTreeMap, sync::Arc};

use eframe::Storage;
use egui::accesskit::{ActionRequest, NodeId, TreeUpdate};
use ndms_session::ClipKind;
use serde_json::{Value, json};

use super::*;

const SPLIT_SETTING: &str = "Fade audio clips when splitting";
const SAMPLE: &str = "samples/split.wav";

#[derive(Default)]
struct Profile(BTreeMap<String, String>);

impl eframe::Storage for Profile {
    fn get_string(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        self.0.insert(key.to_owned(), value);
    }

    fn flush(&mut self) {}
}

fn frame(ctx: &Context, app: &mut Desktop, click: Option<NodeId>) -> TreeUpdate {
    ctx.run(
        egui::RawInput {
            events: click
                .map(|target| {
                    Event::AccessKitActionRequest(ActionRequest {
                        target,
                        action: egui::accesskit::Action::Click,
                        data: None,
                    })
                })
                .into_iter()
                .collect(),
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            ..Default::default()
        },
        |ctx| {
            let mut actions = Vec::new();
            app.draw(ctx, &mut actions);
            for action in actions {
                app.dispatch(action, ctx);
            }
        },
    )
    .platform_output
    .accesskit_update
    .unwrap()
}

fn control(tree: &TreeUpdate, label: &str) -> NodeId {
    tree.nodes
        .iter()
        .find_map(|(id, node)| (node.label() == Some(label)).then_some(*id))
        .unwrap_or_else(|| panic!("missing visible control {label}"))
}

fn render(app: &Desktop) -> Vec<[f32; 2]> {
    ndms_engine::Renderer::prepare(app.workspace.as_ref().unwrap().session.document(), 48_000)
        .unwrap()
        .render(4_800, 256)
        .unwrap()
        .frames
}

fn clips(app: &Desktop) -> &Value {
    &app.workspace
        .as_ref()
        .unwrap()
        .session
        .document()
        .manifest()["tracks"][0]["audioClips"]
}

fn assert_near(value: f64, expected: f64) {
    assert!(
        (value - expected).abs() < 1e-7,
        "got {value}, expected {expected}"
    );
}

#[test]
fn persisted_editing_setting_controls_rendered_split_fades() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    theme::install_offscreen(&ctx, false);
    let tmp = tempfile::tempdir().unwrap();
    let bundle = tmp.path().join("Split.nota");
    std::fs::create_dir_all(bundle.join("samples")).unwrap();
    let audio = ndms_media::Audio {
        sample_rate: 48_000,
        frames: (0..5_000)
            .map(|frame| [if frame < 2_500 { 0.25 } else { 0.5 }, 0.0])
            .collect(),
    };
    audio.write_wav(&bundle.join(SAMPLE)).unwrap();

    let mut profile = Profile::default();
    profile.set_string("preferences", "(classic:true)".into());
    for (enabled, reversed) in [(true, false), (false, true), (true, true)] {
        let mut manifest = ProjectDocument::new().manifest().clone();
        manifest["transport"]["bpm"] = json!(90.0);
        manifest["tracks"] = json!([{"type":0, "pan":-1, "audioClips":[{
            "sample":SAMPLE, "startBeat":0.0, "sourceOffsetFrames":100.0, "lengthFrames":4_800,
            "reversed":reversed, "adsr":{
                "attack":0.01, "attackCurve":0.2, "decay":0.01, "decayCurve":-0.2,
                "release":0.01, "releaseCurve":0.3
            }
        }]}]);
        std::fs::write(
            bundle.join("project.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let mut app = Desktop::empty(None, vec![]);
        app.settings.current = settings::Preferences::load(Some(&profile));
        assert!(app.settings.current.classic);
        assert_eq!(app.settings.current.fade_audio_on_split, enabled);
        let mut workspace = Workspace::new(ProjectDocument::open(&bundle).unwrap(), &ctx, false);
        workspace.assets.waveforms.insert(
            SAMPLE.into(),
            Ok(Arc::new(song::Waveform::from_audio(audio.clone()))),
        );
        workspace.arrangement.selection.as_mut().unwrap().clip = Some(0);
        let track = workspace.session.track_id(0).unwrap();
        let selected = workspace
            .session
            .clip_id(track, ClipKind::Audio, 0)
            .unwrap();
        app.workspace = Some(workspace);
        app.editor_visible = true;
        app.playback.beat = 0.075;

        let original = clips(&app).clone();
        let raw = render(&app);
        let tree = frame(&ctx, &mut app, None);
        frame(&ctx, &mut app, Some(control(&tree, "Split")));
        let halves = clips(&app).clone();
        assert_eq!(halves.as_array().unwrap().len(), 2);
        assert_eq!(
            halves[0]["sourceOffsetFrames"],
            if reversed { 2_500.0 } else { 100.0 }
        );
        assert_eq!(
            halves[1]["sourceOffsetFrames"],
            if reversed { 100.0 } else { 2_500.0 }
        );
        assert_eq!(halves[0]["lengthFrames"], 2_400);
        assert_eq!(halves[1]["lengthFrames"], 2_400);
        assert_eq!(halves[0]["startBeat"], 0.0);
        assert_near(halves[1]["startBeat"].as_f64().unwrap(), 0.075);
        for half in halves.as_array().unwrap() {
            assert_eq!(half["sample"], SAMPLE);
            assert_eq!(half["reversed"], reversed);
        }
        let workspace = app.workspace.as_ref().unwrap();
        assert_eq!(workspace.arrangement.selection.unwrap().clip, Some(0));
        assert_eq!(
            workspace.session.clip_id(track, ClipKind::Audio, 0),
            Some(selected)
        );
        assert_eq!(halves[0]["adsr"]["attackCurve"], 0.2);
        assert_eq!(halves[0]["adsr"]["decayCurve"], -0.2);
        assert_eq!(halves[1]["adsr"]["releaseCurve"], 0.3);
        assert_eq!(halves[1]["adsr"]["decay"], 0.0);
        let expected_beats = if enabled { 0.006 } else { 0.0 };
        assert_near(
            halves[0]["adsr"]["release"].as_f64().unwrap(),
            expected_beats,
        );
        assert_near(
            halves[1]["adsr"]["attack"].as_f64().unwrap(),
            expected_beats,
        );
        assert_eq!(halves[0]["adsr"]["releaseCurve"], 0.0);
        assert_eq!(halves[1]["adsr"]["attackCurve"], 0.0);
        let rendered = render(&app);
        if enabled {
            for (index, factor) in [
                (2_208, 1.0),
                (2_304, 0.5),
                (2_399, 1.0 / 192.0),
                (2_400, 0.0),
                (2_496, 0.5),
                (2_592, 1.0),
            ] {
                assert_near(
                    f64::from(rendered[index][0]),
                    f64::from(raw[index][0]) * factor,
                );
            }
        } else {
            assert_eq!(rendered, raw);
        }

        app.dispatch(Action::Undo, &ctx);
        assert_eq!(clips(&app), &original);
        assert_eq!(render(&app), raw);
        app.dispatch(Action::Redo, &ctx);
        assert_eq!(clips(&app), &halves);
        assert_eq!(render(&app), rendered);

        app.settings.open();
        let tree = frame(&ctx, &mut app, None);
        frame(&ctx, &mut app, Some(control(&tree, "Editing")));
        let tree = frame(&ctx, &mut app, None);
        frame(&ctx, &mut app, Some(control(&tree, SPLIT_SETTING)));
        let tree = frame(&ctx, &mut app, None);
        frame(&ctx, &mut app, Some(control(&tree, "Apply")));
        assert!(!app.settings.is_open());
        assert_ne!(app.settings.current.fade_audio_on_split, enabled);
        eframe::App::save(&mut app, &mut profile);
    }
}

#[test]
fn splitting_warped_audio_on_a_tempo_ramp_fades_at_the_project_tempo() {
    let ctx = Context::default();
    theme::install_offscreen(&ctx, false);
    let tmp = tempfile::tempdir().unwrap();
    let bundle = tmp.path().join("Ramp.nota");
    std::fs::create_dir_all(bundle.join("samples")).unwrap();
    let audio = ndms_media::Audio {
        sample_rate: 48_000,
        frames: (0..96_000)
            .map(|frame| [if frame % 700 < 350 { 0.25 } else { -0.5 }; 2])
            .collect(),
    };
    audio.write_wav(&bundle.join(SAMPLE)).unwrap();
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["transport"]["bpm"] = json!(120.0);
    manifest["master"]["automation"] = json!([{"target":6,"points":[
        {"beat":0.0,"value":90.0},{"beat":1.0,"value":90.0,"curve":-0.4},{"beat":5.0,"value":163.0}
    ]}]);
    manifest["tracks"] = json!([{"type":0,"audioClips":[{
        "sample":SAMPLE, "startBeat":0.25, "warpEnabled":1, "warpMode":5, "warpBeats":6.0,
        "warpMarkers":[{"beat":0.0,"src":0.0},{"beat":6.0,"src":96_000.0}]
    }]}]);
    std::fs::write(
        bundle.join("project.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let mut app = Desktop::empty(None, vec![]);
    assert!(app.settings.current.fade_audio_on_split);
    let mut workspace = Workspace::new(ProjectDocument::open(&bundle).unwrap(), &ctx, false);
    workspace.assets.waveforms.insert(
        SAMPLE.into(),
        Ok(Arc::new(song::Waveform::from_audio(audio))),
    );
    let track = workspace.session.track_id(0).unwrap();
    let clip = workspace
        .session
        .clip_id(track, ClipKind::Audio, 0)
        .unwrap();
    let stamp = workspace.session.stamp();
    app.workspace = Some(workspace);

    let original = clips(&app).clone();
    // The waveform's Split tool sends this; the preference decides the fade.
    let split = Command::SplitAudioClipAtBeat {
        clip,
        beat: 1.5,
        fade_at_cut: false,
    };
    app.dispatch(Action::PanelCommands(stamp, vec![split]), &ctx);
    let halves = clips(&app).clone();
    assert_eq!(halves.as_array().unwrap().len(), 2);
    assert_eq!(halves[1]["startBeat"], 1.5);
    assert_eq!(halves[0]["warpPlayEnd"], 1.25);
    assert_eq!(halves[1]["warpPlayStart"], 1.25);
    assert_near(halves[0]["adsr"]["release"].as_f64().unwrap(), 0.008);
    assert_near(halves[1]["adsr"]["attack"].as_f64().unwrap(), 0.008);
    let drawn = &app.workspace.as_ref().unwrap().song.tracks[0].clips;
    assert_near(drawn[0].end, drawn[1].start);
    app.dispatch(Action::Undo, &ctx);
    assert_eq!(clips(&app), &original);
    app.dispatch(Action::Redo, &ctx);
    assert_eq!(clips(&app), &halves);
}
