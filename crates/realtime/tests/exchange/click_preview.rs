// SPDX-License-Identifier: AGPL-3.0-only

use super::{FIRST, RATE, connect, json, memory_operations, silent};
use ndms_engine::{ClickDestination, Renderer};
use ndms_project::ProjectDocument;
use ndms_realtime::{ClickPreview, GraphStamp};

fn pattern() -> ClickPreview {
    ClickPreview {
        beats_per_bar: 0.5,
        pulses: 2,
        accents: Some(2),
        bpm: 240.0,
    }
}

#[test]
fn stopped_click_loops_at_project_tempo_mutes_the_second_step_and_never_moves_playhead() {
    let (mut control, mut callback) = connect(silent(), FIRST);
    control.seek(13_500);
    assert!(control.set_click_sounds(Default::default()));
    assert!(control.preview_click(FIRST.generation, Some(pattern())));
    let mut frames = [[0.0; 2]; 3_000];
    assert_eq!(memory_operations(|| callback.process(&mut frames)), (0, 0));
    let downbeat = frames;
    assert!(downbeat.iter().any(|&frame| frame != [0.0; 2]));
    assert_eq!(control.click_preview_step(), Some(0));
    assert_eq!(memory_operations(|| callback.process(&mut frames)), (0, 0));
    assert_eq!(frames, [[0.0; 2]; 3_000]);
    assert_eq!(control.click_preview_step(), Some(1));
    callback.process(&mut frames);
    assert_eq!(frames, downbeat);
    assert_eq!(control.snapshot().position, 13_500);
    assert!(!control.snapshot().playing);

    assert!(control.preview_click(FIRST.generation, None));
    callback.process(&mut frames);
    assert_eq!(frames, [[0.0; 2]; 3_000]);
    assert_eq!(control.click_preview_step(), None);
}

#[test]
fn f0068_an_edited_preview_keeps_its_place_in_the_bar() {
    let start = || {
        let (mut control, mut callback) = connect(silent(), FIRST);
        assert!(control.preview_click(FIRST.generation, Some(pattern())));
        callback.process(&mut [[0.0; 2]; 1_000]);
        (control, callback)
    };
    let (_control, mut callback) = start();
    let mut plain = [[0.0; 2]; 440];
    callback.process(&mut plain);
    assert!(plain.iter().any(|&frame| frame != [0.0; 2]));

    // A sixth of the bar has passed. At half the tempo the second click is 4,000 frames away.
    let (mut control, mut callback) = start();
    let edited = ClickPreview {
        accents: Some(6),
        bpm: 120.0,
        ..pattern()
    };
    assert!(control.preview_click(FIRST.generation, Some(edited)));
    let mut frames = [[0.0; 2]; 440];
    callback.process(&mut frames);
    assert_eq!(frames, plain);
    let mut rest = [[0.0; 2]; 3_560];
    callback.process(&mut rest);
    assert_eq!(rest, [[0.0; 2]; 3_560]);
    assert_eq!(control.click_preview_step(), Some(0));
    callback.process(&mut frames);
    assert!(frames.iter().any(|&frame| frame != [0.0; 2]));
    assert_eq!(control.click_preview_step(), Some(1));

    // Stopping it starts the next one at the first click.
    assert!(control.preview_click(FIRST.generation, None));
    callback.process(&mut frames);
    assert!(control.preview_click(FIRST.generation, Some(edited)));
    callback.process(&mut frames);
    assert_eq!(control.click_preview_step(), Some(0));
}

#[test]
fn f2062_stopped_click_uses_live_output_with_metronome_off() {
    let (mut control, mut callback) = connect(silent(), FIRST);
    control.set_click_output(ClickDestination::Cue, 0.5);
    assert!(control.preview_click(FIRST.generation, Some(pattern())));
    let mut device = [f32::NAN; 4 * 128];
    assert_eq!(
        memory_operations(|| {
            callback.process_interleaved_with_cue(
                &mut device,
                4,
                [0, 1, 2, 3],
                |sample| sample,
                |_, _, _, _| {},
            );
        }),
        (0, 0)
    );
    let expected = (std::f64::consts::TAU * 1500.0 / f64::from(RATE)).sin() as f32
        * (1439.0 / 1440.0)
        * 0.5
        * 0.5;
    assert_eq!(&device[4..8], &[0.0, 0.0, expected, expected]);
    assert_eq!(control.snapshot().position, 0);
}

#[test]
fn stopped_click_obeys_cue_route_and_count_in_and_project_changes_cancel_it() {
    let original = ProjectDocument::new();
    let mut manifest = original.manifest().clone();
    manifest["transport"]["metronomeOn"] = true.into();
    let mut renderer = Renderer::prepare(&original.with_manifest(manifest).unwrap(), RATE).unwrap();
    assert!(renderer.set_click_output(ClickDestination::Cue, 0.4));
    let (mut control, mut callback) = connect(renderer, FIRST);
    let mut device = [0.0; 4 * 128];
    let mut run = || {
        callback.process_interleaved_with_cue(
            &mut device,
            4,
            [1, 0, 2, 3],
            |sample| sample,
            |_, _, _, _| {},
        );
        device
    };
    assert!(control.preview_click(FIRST.generation, Some(pattern())));
    let frame = run();
    assert_eq!(&frame[4..6], &[0.0; 2]);
    let expected = (std::f64::consts::TAU * 1500.0 / f64::from(RATE)).sin() as f32
        * (1439.0 / 1440.0)
        * 0.5
        * 0.4;
    assert_eq!(&frame[6..8], &[expected; 2]);

    control
        .play_after_count_in(
            256,
            Box::new(|main, cue| {
                main.fill([0.0; 2]);
                if let Some(cue) = cue {
                    cue.fill([0.0; 2]);
                }
            }),
        )
        .unwrap();
    assert!(!control.preview_click(FIRST.generation, Some(pattern())));
    assert_eq!(run(), [0.0; 4 * 128]);
    assert_eq!(control.click_preview_step(), None);

    control.stop();
    assert!(control.preview_click(FIRST.generation, Some(pattern())));
    assert_ne!(run(), [0.0; 4 * 128]);
    let next = GraphStamp {
        generation: FIRST.generation + 1,
        revision: 0,
    };
    control.publish(next, silent()).unwrap();
    assert!(!control.preview_click(FIRST.generation, Some(pattern())));
    assert_eq!(run(), [0.0; 4 * 128]);
    assert_eq!(control.click_preview_step(), None);
}

#[test]
fn f0418_mono_cue_meter_keeps_callback_heap_free_and_rejects_invalid_outputs() {
    let mut renderer = silent();
    let mut meter = renderer.observe_mixer_levels().unwrap();
    let mut tracks = Vec::new();
    meter.set_visible(true);
    meter.poll(&mut tracks);
    let (mut control, mut callback) = connect(renderer, FIRST);
    control.set_click_output(ClickDestination::Cue, 0.5);
    assert!(control.preview_click(FIRST.generation, Some(pattern())));
    let mut pcm = [f32::NAN; 5 * 257];
    for routes in [[0, 1, 1, 1], [0, 1, 5, 5], [0, 1, 4, 4]] {
        assert_eq!(
            memory_operations(|| {
                callback.process_interleaved_with_cue(
                    &mut pcm,
                    5,
                    routes,
                    std::convert::identity,
                    |_, _, _, _| {},
                );
            }),
            (0, 0)
        );
        meter.poll(&mut tracks);
        if routes[2] != 4 {
            assert_eq!(pcm, [0.0; 5 * 257]);
            assert_eq!(meter.cue_level(), None);
            continue;
        }
        assert!(pcm.chunks_exact(5).all(|frame| frame[..4] == [0.0; 4]));
        let peak = pcm
            .chunks_exact(5)
            .map(|frame| frame[4].abs())
            .fold(0.0, f32::max);
        assert!(peak > 0.2);
        assert_eq!(meter.cue_level().unwrap().peak, [peak; 2]);
        assert_eq!(control.snapshot().position, 0);
    }
}

// RenderBlockLoop.cpp 645-649 and 676-740: both clicks run ahead of the Main devices and fader.
#[test]
fn stopped_clicks_run_through_the_main_devices_and_fader() {
    let project = |devices: serde_json::Value, volume: f64| {
        let mut manifest = ProjectDocument::new().manifest().clone();
        manifest["master"]["devices"] = devices;
        manifest["transport"]["masterVolume"] = json!(volume);
        Renderer::prepare(
            &ProjectDocument::new().with_manifest(manifest).unwrap(),
            RATE,
        )
        .unwrap()
    };
    // Utility with Invert L.
    let utility = [0.0, 0.0, 100.0, 0.0, 120.0, 0.0, 0.0, 1.0];
    let main = (json!([{"builtinKind":4, "params":utility}]), 0.5);
    let run = |(devices, volume): &(serde_json::Value, f64),
               start: &dyn Fn(&mut ndms_realtime::Control)| {
        let (mut control, mut callback) = connect(project(devices.clone(), *volume), FIRST);
        control.set_click_output(ClickDestination::Both, 0.8);
        start(&mut control);
        let mut device = [f32::NAN; 4 * 512];
        assert_eq!(
            memory_operations(|| {
                callback.process_interleaved_with_cue(
                    &mut device,
                    4,
                    [0, 1, 2, 3],
                    |sample| sample,
                    |_, _, _, _| {},
                );
            }),
            (0, 0)
        );
        assert_eq!(control.snapshot().position, 0);
        device
    };
    let preview = |control: &mut ndms_realtime::Control| {
        assert!(control.preview_click(FIRST.generation, Some(pattern())));
    };
    let count_in = |control: &mut ndms_realtime::Control| {
        let mix = Box::new(|main: &mut [[f32; 2]], _: Option<&mut [[f32; 2]]>| {
            main.fill([0.5, -0.25]);
        });
        control
            .play_after_arrangement_count_in(FIRST, 0, 1024, mix)
            .unwrap();
    };
    for start in [&preview as &dyn Fn(&mut _), &count_in] {
        let plain = run(&(json!([]), 1.0), start);
        assert!(plain.iter().any(|sample| sample.abs() > 0.1));
        for (plain, played) in plain.chunks_exact(4).zip(run(&main, start).chunks_exact(4)) {
            for (played, expected) in
                played
                    .iter()
                    .zip([-0.5 * plain[0], 0.5 * plain[1], plain[2], plain[3]])
            {
                assert!((played - expected).abs() < 1e-6, "{played} vs {expected}");
            }
        }
    }
}
