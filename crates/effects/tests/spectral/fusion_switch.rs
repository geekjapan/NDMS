// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

// Algorithm, resolution and elapsed 64-frame blocks in fusion_switch.cpp.
const STEPS: [(u8, u8, usize); 15] = [
    (4, 1, 100),
    (3, 0, 56),
    (3, 2, 80),
    (1, 2, 195),
    (0, 2, 8),
    (1, 2, 6),
    (8, 2, 110),
    (4, 0, 215),
    (5, 2, 32),
    (7, 1, 96),
    (13, 0, 100),
    (0, 0, 96),
    // Change target again 65 frames into the 384-frame crossfade.
    (10, 0, 12),
    (0, 0, 32),
    (14, 0, 32),
];

fn switches(aux: bool, block: usize, asymmetric: bool) -> Vec<[f32; 2]> {
    let mut effect = processor(29, 48_000);
    effect.set_parameter(12, 1.0);
    let length = STEPS.iter().map(|(_, _, n)| 64 * n).sum();
    let mut audio = signal(length);
    for sample in audio.iter_mut().flatten() {
        *sample *= 0.5;
    }
    if asymmetric {
        // A second period breaks the odd symmetry of the first Spectral window.
        for (k, frame) in audio.iter_mut().enumerate() {
            frame[0] += ((k * 11 % 67) as f32 - 33.0) / 4096.0;
        }
    }
    let key: Vec<_> = (0..length)
        .map(|k| {
            [
                ((k * 15 % 61) as f32 - 30.0) / 256.0,
                ((k * 9 % 47) as f32 - 23.0) / 256.0,
            ]
        })
        .collect();
    let mut cursor = 0;
    HEAP_OPS.set(0);
    PROCESSING.set(true);
    for (algorithm, resolution, count) in STEPS {
        effect.set_parameter(4, f32::from(algorithm) / 14.0);
        effect.set_parameter(5, f32::from(resolution) / 2.0);
        let end = cursor + count * 64;
        while cursor < end {
            let next = end.min(cursor + block);
            effect.process(
                &mut audio[cursor..next],
                ProcessContext {
                    start_frame: cursor as u64,
                    beat: cursor as f64 / 24_000.0,
                    sidechain: aux.then_some(Sidechain {
                        frames: &key[cursor..next],
                        gain_db: 0.0,
                        mix: 1.0,
                    }),
                    ..context()
                },
            );
            cursor = next;
        }
    }
    PROCESSING.set(false);
    assert_eq!(HEAP_OPS.get(), 0);
    assert!(!effect.has_pending_update());
    assert_eq!(effect.latency_frames(), 512);
    assert!(audio.iter().flatten().all(|s| s.is_finite()));
    for (i, chunk) in audio.chunks_exact(64).enumerate() {
        assert!(
            chunk.iter().flatten().any(|x| x.abs() > 1e-4),
            "silent block {i}, aux {aux}"
        );
    }
    audio
}

#[test]
fn sustained_switches_survive_retargeting_and_irregular_blocks() {
    for aux in [false, true] {
        for asymmetric in [false, true] {
            let a = switches(aux, 64, asymmetric);
            let b = switches(aux, 227, asymmetric);
            compare(&a, &b, 0.0);
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn symmetric_mosaic_to_spectral_tracks_the_pinned_phase_through_retargeting() {
    // Fourth stream of fusion_switch.cpp, built with the Linux reference FFT.
    let audio = switches(true, 64, false);
    for (frame, expected) in [
        (66_560, [-0.026_738_258, -0.045_190_252]),
        (68_608, [0.000_278_820_66, -0.005_136_845_6]),
        (70_400, [-0.108_344_94, -0.000_873_672_95]),
        (71_040, [0.100_037_69, -0.038_347_133]),
    ] {
        compare(&audio[frame..=frame], &[expected], 2.0e-3);
    }
}

#[test]
fn fusion_graph_edit_after_idle_preserves_the_hop_clock() {
    let prepare = |algorithm| {
        let mut effect = processor(29, 48_000);
        effect.set_parameter(4, algorithm as f32 / 14.0);
        effect.set_parameter(5, 0.0);
        effect
    };
    let mut direct = prepare(4);
    let mut prior = prepare(4);
    for effect in [&mut direct, &mut prior] {
        for chunk in vec![[0.0; 2]; 24_317].chunks_mut(128) {
            effect.process(chunk, context());
        }
        assert!(effect.is_idle());
    }
    let mut edited = prepare(8);
    HEAP_OPS.set(0);
    PROCESSING.set(true);
    direct.set_parameter(4, 8.0 / 14.0);
    assert!(edited.continue_morph_from(&mut prior));
    PROCESSING.set(false);
    assert_eq!(HEAP_OPS.get(), 0);
    let mut expected = signal(4096);
    let mut actual = expected.clone();
    render_fusion(&mut direct, &mut expected, 128);
    render_fusion(&mut edited, &mut actual, 128);
    compare(&expected, &actual, 0.0);
}

#[test]
fn fusion_reset_during_warmup_uses_only_the_saved_destination() {
    for (rate, window) in [(44_100, 4096), (96_000, 8192), (192_000, 16_384)] {
        let mut live = processor(29, rate);
        let mut fresh = processor(29, rate);
        live.set_parameter(4, 4.0 / 14.0);
        live.process(&mut signal(987), context());
        for effect in [&mut live, &mut fresh] {
            effect.set_parameter(4, 1.0 / 14.0);
            effect.set_parameter(5, 1.0);
            assert_eq!(effect.latency_frames(), window);
        }
        live.process(&mut signal(1000), context());
        assert!(live.has_pending_update());
        HEAP_OPS.set(0);
        PROCESSING.set(true);
        live.reset();
        PROCESSING.set(false);
        assert_eq!(HEAP_OPS.get(), 0);
        assert!(!live.has_pending_update());
        let mut a = signal(window + 513);
        let mut b = a.clone();
        render_fusion(&mut live, &mut a, 97);
        render_fusion(&mut fresh, &mut b, 256);
        compare(&a, &b, 0.0);
        assert!(a[window..].iter().flatten().any(|s| s.abs() > 1e-5));
    }
}

#[test]
#[ignore = "compile fusion_switch.cpp against the pinned sources and set NDMS_FUSION_SWITCH_PCM"]
fn compare_pinned_fusion_switches() {
    let bytes = std::fs::read(std::env::var_os("NDMS_FUSION_SWITCH_PCM").unwrap()).unwrap();
    assert!(bytes.len().is_multiple_of(4));
    let mut expected = bytes
        .chunks_exact(4)
        .map(|word| f32::from_le_bytes(word.try_into().unwrap()));
    let mut ok = true;
    for (aux, asymmetric) in [(false, true), (true, true), (false, false), (true, false)] {
        let actual = switches(aux, 64, asymmetric);
        let mut start = 0;
        for (algorithm, resolution, blocks) in STEPS {
            let end = start + blocks * 64;
            let mut peak = 0.0_f32;
            let mut energy = 0.0_f64;
            for &sample in actual[start..end].as_flattened() {
                let delta = sample - expected.next().unwrap();
                peak = peak.max(delta.abs());
                energy += f64::from(delta).powi(2);
            }
            let rms = (energy / (2 * (end - start)) as f64).sqrt();
            eprintln!(
                "asymmetric={asymmetric} aux={aux} mode={algorithm}/{resolution} [{start},{end}) peak={peak:e} rms={rms:e}"
            );
            ok &= if aux {
                peak < 2.0e-3 && rms < 4.0e-4
            } else {
                peak < 1e-6
            };
            start = end;
        }
    }
    assert!(expected.next().is_none());
    assert!(ok, "native switch comparison failed");
}

#[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
#[test]
#[ignore = "compile fusion_switch.cpp against the pinned sources and set NDMS_FUSION_SWITCH_PCM"]
fn portable_switch_pcm_matches_native_sample_for_sample() {
    let bytes = std::fs::read(std::env::var_os("NDMS_FUSION_SWITCH_PCM").unwrap()).unwrap();
    let mut expected = bytes.chunks_exact(4);
    for (aux, asymmetric) in [(false, true), (true, true), (false, false), (true, false)] {
        let rendered = switches(aux, 64, asymmetric);
        for (i, &sample) in rendered.as_flattened().iter().enumerate() {
            let native = f32::from_le_bytes(expected.next().unwrap().try_into().unwrap());
            assert_eq!(
                sample,
                native,
                "frame {} aux={aux} asymmetric={asymmetric}",
                i / 2
            );
        }
    }
    assert!(expected.next().is_none());
}
