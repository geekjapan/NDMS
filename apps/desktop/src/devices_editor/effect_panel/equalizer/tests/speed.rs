// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::devices_editor::effect_panel::tests::reopen;
use std::time::{Duration, Instant};

#[test]
fn f1433_speed_menu_persists_and_undoes_for_both_equalizers() {
    for (kind, index) in [(0, 68), (13, 136)] {
        let ctx = editor::test_context();
        let mut song = session(kind);
        let original = song.document().manifest().clone();
        let menu_click = |song: &ProjectSession, title| {
            let output = frame(&ctx, song, vec![]).0;
            frame(
                &ctx,
                song,
                click(editor::text_position(&output.shapes, title)),
            )
            .1
        };
        menu_click(&song, "Analyzer");
        menu_click(&song, "Medium ▾");
        let edits = menu_click(&song, "Fast");
        assert_eq!(changed(&edits, index), 2.);
        song.apply(song.stamp(), &edits).unwrap();
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), original);
        song.redo(song.stamp()).unwrap();
        assert_eq!(
            reopen(&song).document().manifest()["tracks"][0]["devices"][0]["params"][index],
            2.
        );
    }
}

#[test]
fn f1433_dynamic_eq_speed_controls_the_decay_of_the_rendered_spectrum() {
    for (speed, factor) in [(0, 0.35), (1, 1.), (2, 2.8)] {
        let mut effect =
            Effect::prepare(&serde_json::json!({"builtinKind":13}), 48000, 256).unwrap();
        let observer = effect.enable_observation().unwrap();
        effect.set_parameter(136, speed as f32);
        let peak = || {
            let mut scope = [0.; 1056];
            assert_eq!(observer.read_desktop_scope(&mut scope), scope.len());
            scope[32..288]
                .iter()
                .copied()
                .fold(f32::NEG_INFINITY, f32::max)
        };
        let mut render = |start: u64, amplitude: f32| {
            for block in 0u64..32 {
                let mut samples = std::array::from_fn::<_, 256, _>(|i| {
                    [(std::f32::consts::TAU * i as f32 / 32.).sin() * amplitude; 2]
                });
                effect.process(
                    &mut samples,
                    ProcessContext {
                        start_frame: start + block * 256,
                        beat: 0.,
                        bpm: 120.,
                        playing: true,
                        beats_per_bar: 4.,
                        sidechain: None,
                    },
                );
            }
        };
        render(0, 0.5);
        let first = Instant::now();
        let before = peak();
        assert!((-8.0..-4.0).contains(&before));
        let sampled = Instant::now();
        render(8192, 0.0);
        // The observer throttles FFT reads to 30 Hz. Bound the elapsed time on both sides of each read.
        std::thread::sleep(Duration::from_millis(40));
        let min = sampled.elapsed().as_secs_f64();
        let drop = f64::from(before - peak());
        let max = first.elapsed().as_secs_f64();
        let fall = |dt: f64| {
            if dt * factor > 1.2 {
                f64::from(before + 150.)
            } else {
                dt * factor * 20. / 0.3
            }
        };
        eprintln!("speed {speed} drop {drop:.4} dB, interval {min:.5}..{max:.5} s");
        assert!((fall(min) - 0.001..=fall(max) + 0.001).contains(&drop));
    }
}
