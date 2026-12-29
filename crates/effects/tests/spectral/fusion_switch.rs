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
        compare(&audio[frame..=frame], &[expected], 1.0e-6);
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
            // Only x86-64 shares the FFT and the rounding of a Linux reference build.
            ok &= if aux && !cfg!(target_arch = "x86_64") {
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

struct Case {
    rate: u32,
    block: usize,
    frames: usize,
    aux: bool,
    // Frame, parameter and value. Events split blocks, as in fusion_oracle.cpp.
    events: Vec<(usize, u32, f32)>,
}

impl Case {
    fn algorithm(rate: u32, algorithm: u8, resolution: u8, frames: usize) -> Self {
        let events = [
            (0, 4, f32::from(algorithm) / 14.0),
            (0, 5, f32::from(resolution) / 2.0),
            (0, 12, 1.0),
        ];
        Self {
            rate,
            block: 128,
            frames,
            aux: true,
            events: events.into(),
        }
    }

    fn voice(frame: usize, salt: u32, period: u32) -> f32 {
        let frame = frame as u32;
        let noise = frame
            .wrapping_mul(1_664_525)
            .wrapping_add(salt.wrapping_mul(1_013_904_223))
            >> 24;
        let cycle = frame % 9000;
        if cycle >= 7500 {
            return 0.0;
        }
        let tone = ((frame * salt % period) as f32 - (period / 2) as f32) / 256.0;
        if cycle < 400 {
            tone + (noise as f32 - 127.5) / 512.0
        } else {
            tone
        }
    }

    fn render(&self) -> Vec<[f32; 2]> {
        let mut effect = processor(29, self.rate);
        let mut audio: Vec<_> = (0..self.frames)
            .map(|i| [Self::voice(i, 17, 73), Self::voice(i, 13, 51)])
            .collect();
        let key: Vec<_> = (3000..self.frames + 3000)
            .map(|i| [Self::voice(i, 15, 61), Self::voice(i, 9, 47)])
            .collect();
        let mut events = self.events.iter().peekable();
        let mut start = 0;
        while start < self.frames {
            while let Some((_, index, value)) = events.next_if(|(frame, ..)| *frame <= start) {
                effect.set_parameter(*index, *value);
            }
            let mut end = self.frames.min(start + self.block);
            if let Some((frame, ..)) = events.peek() {
                end = end.min(*frame);
            }
            effect.process(
                &mut audio[start..end],
                ProcessContext {
                    start_frame: start as u64,
                    beat: start as f64 * 2.0 / f64::from(self.rate),
                    sidechain: self.aux.then_some(Sidechain {
                        frames: &key[start..end],
                        gain_db: -3.0,
                        mix: 1.0,
                    }),
                    ..context()
                },
            );
            start = end;
        }
        audio
    }

    fn reference(&self, oracle: &std::ffi::OsStr) -> Vec<[f32; 2]> {
        let mut command = std::process::Command::new(oracle);
        command.args([
            self.rate.to_string(),
            self.block.to_string(),
            self.frames.to_string(),
            u8::from(self.aux).to_string(),
        ]);
        for (frame, index, value) in &self.events {
            command.args([frame.to_string(), index.to_string(), value.to_string()]);
        }
        let output = command.output().unwrap();
        assert!(output.status.success());
        let words = output.stdout.as_chunks::<4>().0;
        words
            .as_chunks::<2>()
            .0
            .iter()
            .map(|frame| frame.map(f32::from_le_bytes))
            .collect()
    }
}

/// Every algorithm and quality at each window scale, then random settings with
/// changes while the audio runs. Discrete choices of the two configurations
/// are also drawn at random, so transitions overlap.
fn cases() -> Vec<(String, Case)> {
    let mut result = Vec::new();
    for rate in [44_100, 48_000, 96_000, 192_000] {
        for algorithm in 0..15_u8 {
            for resolution in 0..3_u8 {
                result.push((
                    format!("{rate} algorithm {algorithm}/{resolution}"),
                    Case::algorithm(
                        rate,
                        algorithm,
                        resolution,
                        20_480 * (rate as usize / 48_000).max(1),
                    ),
                ));
            }
        }
    }
    let mut state = 0x9E37_79B9_u32;
    let mut random = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    for number in 0..120 {
        let rate = [44_100, 48_000, 96_000, 192_000][number % 4];
        let frames = 40_960;
        let mut events: Vec<_> = (0..38)
            .map(|index| (0, index, (random() % 1001) as f32 / 1000.0))
            .collect();
        let mut changes: Vec<_> = (0..12)
            .map(|_| {
                (
                    random() as usize % frames,
                    random() % 38,
                    (random() % 1001) as f32 / 1000.0,
                )
            })
            .collect();
        changes.sort_by_key(|(frame, ..)| *frame);
        events.extend(changes);
        // Keep the output audible and the gains off the clamp of the final limiter.
        events.retain(|(_, index, _)| !matches!(index, 1 | 2));
        result.push((
            format!("{rate} random {number}"),
            Case {
                rate,
                block: [64, 128, 227, 512][number / 4 % 4],
                frames,
                aux: number % 8 != 7,
                events,
            },
        ));
    }
    result
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn fusion_with_aux_keeps_the_pinned_fft_order_and_rounding() {
    // fusion_oracle.cpp at ea4778c2, built with g++ -O2 on x86-64 Linux. A power-of-two
    // FFT with another operation order, or a fused multiply-add, moves these frames by
    // 6e-4 to 6e-2.
    for (rate, algorithm, resolution, frame, expected) in [
        (96_000, 0, 0, 13_536, [-0.019_221_948, 6.556_365e-5]),
        (48_000, 8, 0, 14_428, [0.067_629_5, 0.040_805_142]),
        (44_100, 1, 0, 9_387, [-0.011_291_956, 0.002_582_664_1]),
        (48_000, 9, 1, 10_097, [0.088_528_92, 0.051_673_982]),
    ] {
        let audio = Case::algorithm(rate, algorithm, resolution, frame + 1).render();
        compare(&audio[frame..], &[expected], 1.0e-6);
    }
}

#[test]
#[ignore = "compile fusion_oracle.cpp against the pinned sources and set NDMS_FUSION_ORACLE"]
fn fusion_is_bit_identical_to_the_pinned_sources() {
    let oracle = std::env::var_os("NDMS_FUSION_ORACLE").unwrap();
    let cases = cases();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut rows = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some((label, case)) =
                    cases.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                {
                    let (actual, expected) = (case.render(), case.reference(&oracle));
                    assert_eq!(actual.len(), expected.len());
                    let pairs = || actual.iter().flatten().zip(expected.iter().flatten());
                    let peak = pairs().map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
                    let first = pairs().position(|(a, b)| a.to_bits() != b.to_bits());
                    let level = expected
                        .iter()
                        .flatten()
                        .fold(0.0_f32, |m, x| m.max(x.abs()));
                    rows.lock().unwrap().push((label, peak, first, level));
                }
            });
        }
    });
    let rows = rows.get_mut().unwrap();
    rows.sort_by_key(|(label, ..)| *label);
    let mut different = 0;
    for (label, peak, first, level) in rows {
        assert!(*level > 1e-3, "{label}: silent reference");
        if let Some(first) = first {
            different += 1;
            eprintln!("{label}: peak {peak:e} from sample {first}, reference peak {level}");
        }
    }
    assert_eq!(different, 0, "of {} cases", cases.len());
}
