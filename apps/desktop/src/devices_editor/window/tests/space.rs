// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{
    devices_editor::tests::{find_text_position, text_position},
    playback::DeviceMeters,
};
use ndms_engine::Renderer;
use ndms_project::PreparedAudio;
use ndms_racks::{Chain, Child, RackKind, RackState};

fn open(kind: u32) -> DesktopTest {
    let mut rack = RackState::empty(RackKind::Audio);
    let mut params: Vec<_> = ndms_effects::builtin_parameters(kind)
        .unwrap()
        .iter()
        .map(|p| p.default)
        .collect();
    if kind == 2 {
        params[19] = 1.;
    } else {
        params[6] = 0.;
        params[45] = 0.;
    }
    rack.chains.push(Chain {
        name: "Room FX".into(),
        effects: vec![
            Child {
                kind: 4,
                ..Default::default()
            },
            Child {
                kind: kind as _,
                params,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    let mut frames = vec![[0.; 2]; 48_000];
    frames[2048] = [0.75, -0.5];
    let pulse = PreparedAudio::stage(
        std::sync::Arc::new(ndms_media::Audio {
            sample_rate: 48_000,
            frames,
        }),
        2,
    )
    .unwrap();
    let (doc, state) = project()
        .with_prepared_audio_asset(pulse.clone())
        .unwrap()
        .with_plugin_state(&rack.encode().unwrap())
        .unwrap();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"][0]["devices"][0]["state"] = json!(state);
    manifest["tracks"][0]["audioClips"] =
        json!([{"sample":pulse.path(),"startBeat":0,"lengthFrames":48000}]);
    let mut test = DesktopTest::with_project(doc.with_manifest(manifest).unwrap());
    test.app.settings.current.language = Language::English;
    test.open_control("Audio Effect Rack");
    test.open_control("Room FX");
    test.open_control(if kind == 2 {
        "Reverb: Dedicated device editor"
    } else {
        "Chamber: Dedicated device editor"
    });
    test
}

fn live(kind: u32) {
    let mut test = open(kind);
    let stamp = test.session().stamp();
    let mut renderer = Renderer::prepare(test.session().document(), 48_000).unwrap();
    test.app.device_editor.device_meters = DeviceMeters::observe(
        &mut renderer,
        ndms_realtime::GraphStamp {
            generation: stamp.generation,
            revision: stamp.revision,
        },
    )
    .unwrap();
    let mut output = vec![[0.; 2]; 16384];
    renderer.process(&mut output);
    let mut draw = |events| {
        let mut commands = vec![];
        let out = test.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280., 850.),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                test.app.device_editor.show_window(
                    ctx,
                    &test.app.workspace.as_ref().unwrap().session,
                    Language::English,
                    false,
                    &mut commands,
                    |_, _| {},
                );
            },
        );
        assert!(commands.is_empty());
        out.shapes
    };
    draw(vec![]);
    let shapes = draw(vec![]);
    if kind == 2 {
        assert!(
            output[12000..]
                .as_flattened()
                .iter()
                .any(|v| v.abs() > 1e-6)
        );
        let pos = text_position(&shapes, "Kill tail");
        let button = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        draw(vec![Event::PointerMoved(pos), button(true), button(false)]);
        renderer.process(&mut output);
        assert!(output[128..].as_flattened().iter().all(|v| v.abs() < 1e-8));
    } else {
        text_position(&shapes, "IR 2.600 s");
        assert!(find_text_position(&shapes, "IR waveform unavailable").is_none());
    }
    assert_eq!(stamp, test.session().stamp());
    assert!(!test.session().can_undo());
}

#[test]
fn rack_reverb_kill_tail_clears_only_live_audio() {
    live(2);
}

#[test]
fn rack_chamber_builtin_ir_uses_the_live_observer() {
    live(20);
}

#[test]
fn rack_chamber_accepts_project_clip_and_synthesized_factory_pad_drops() {
    use crate::browser::{ClipSample, kit_samples};
    let mut test = open(20);
    let initial = test.session().rack_state(test.rack).unwrap();
    let clip = test
        .session()
        .clip_id(test.track, ndms_session::ClipKind::Audio, 0)
        .unwrap();
    let sound = kit_samples::Sound::find(std::path::Path::new("Nota Kits/Volta/Kick.wav")).unwrap();
    for factory in [false, true] {
        let (tree, _) = test.until_visible("Load IR…");
        let bounds = tree
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.label() == Some("Impulse response · Drag to trim · Double-click to reset"))
                    .then(|| node.bounds())
                    .flatten()
            })
            .unwrap();
        let pos = egui::pos2(
            ((bounds.x0 + bounds.x1) / 2.) as f32,
            ((bounds.y0 + bounds.y1) / 2.) as f32,
        );
        let button = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        let stamp = test.session().stamp();
        test.frame(vec![Event::PointerMoved(pos), button(true)]);
        if factory {
            egui::DragAndDrop::set_payload(&test.ctx, kit_samples::Drag { sound, stamp });
        } else {
            egui::DragAndDrop::set_payload(&test.ctx, ClipSample { clip, stamp });
        }
        test.frame(vec![Event::PointerMoved(pos)]);
        assert!(test.frame(vec![button(false)]).1.is_empty());
        test.app.tick_card_job(&test.ctx);
        let deadline = Instant::now() + Duration::from_secs(10);
        while test.app.card_job.is_some() {
            assert!(Instant::now() < deadline);
            test.app.tick_card_job(&test.ctx);
            std::thread::sleep(Duration::from_millis(2));
        }
        let notice = test.app.notice.take().unwrap();
        assert!(!notice.error, "{}", notice.message);
        assert_eq!(test.session().stamp().revision, stamp.revision + 1);
        let loaded = test.session().rack_state(test.rack).unwrap();
        assert_eq!(loaded.chains[0].effects[0], initial.chains[0].effects[0]);
        let ir = &loaded.chains[0].effects[1];
        assert_eq!(ir.params[6], 1.);
        let bytes = ir.payload.bytes().unwrap();
        let preview = ndms_effects::ChamberIrPreview::from_state(bytes)
            .unwrap()
            .unwrap();
        assert!(preview.peaks.contains(&1.));
        let expected = if factory {
            let (audio, channels) = sound.render();
            ndms_effects::encode_chamber_ir(
                &preview.name,
                &audio.frames,
                audio.sample_rate,
                channels,
            )
            .unwrap()
        } else {
            let mut frames = vec![[0.; 2]; 48_000];
            frames[2048] = [0.75, -0.5];
            ndms_effects::encode_chamber_ir(&preview.name, &frames, 48000, 2).unwrap()
        };
        assert!(
            bytes == expected,
            "factory={factory}, byte lengths {} and {}",
            bytes.len(),
            expected.len()
        );
        test.dispatch(vec![Action::Undo]);
        assert_eq!(test.session().rack_state(test.rack).unwrap(), initial);
        test.dispatch(vec![Action::Redo]);
        assert_eq!(test.session().rack_state(test.rack).unwrap(), loaded);
        test.dispatch(vec![Action::Undo]);
    }
}
