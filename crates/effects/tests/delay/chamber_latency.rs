// SPDX-License-Identifier: AGPL-3.0-only

use super::{ALLOCATION_EVENTS, context, effect_with_state};
use ndms_effects::{Effect, encode_chamber_ir};
use std::time::Instant;

fn summarize(label: &str, times: &mut [u128], budget: u128) {
    times.sort_unstable();
    let percentile = |p: usize| times[(times.len() * p).div_ceil(100) - 1];
    println!(
        "{label} n={} ns p50={} p95={} p99={} max={} mean={} late={}",
        times.len(),
        percentile(50),
        percentile(95),
        percentile(99),
        times.last().unwrap(),
        times.iter().sum::<u128>() / times.len() as u128,
        times.iter().filter(|&&ns| ns > budget).count()
    );
}

#[test]
#[ignore = "release timing of long four-channel Chamber responses and IR changes"]
fn chamber_callback_latency() {
    let mut seed = 717_u32;
    let mut noise = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed as i32 as f32 / 8589934592.0
    };
    let samples: Vec<[f32; 4]> = (0..480_000)
        .map(|_| std::array::from_fn(|_| noise()))
        .collect();
    let ir = encode_chamber_ir("synthetic", &samples, 48_000, 4).unwrap();
    for (rate, block, seconds, quality) in [
        (96_000, 256, 6, 0.5),
        (48_000, 64, 10, 1.0),
        (96_000, 256, 10, 1.0),
    ] {
        let params = [
            (0, 0.0),
            (3, 0.0),
            (6, 1.0),
            (11, 0.0),
            (42, quality),
            (43, 1.0),
        ];
        let mut effect = effect_with_state(20, rate, &params, Some(&ir));
        let observer = effect.enable_observation().unwrap();
        let mut scope = [0.0; 22];
        let mut frames = vec![[0.0; 2]; block];
        let mut checksum = 0_u64;
        let mut run = |effect: &mut Effect, start: usize| {
            for frame in &mut frames {
                *frame = [noise(), noise()];
            }
            ALLOCATION_EVENTS.set(Some(0));
            let begin = Instant::now();
            for (i, part) in frames.chunks_mut(64).enumerate() {
                effect.process(part, context(start + i * 64, 120.0));
            }
            let ns = begin.elapsed().as_nanos();
            assert_eq!(ALLOCATION_EVENTS.replace(None), Some(0));
            for sample in frames.iter().flatten() {
                assert!(sample.is_finite());
                checksum = checksum.rotate_left(7) ^ u64::from(sample.to_bits());
            }
            ns
        };

        let budget = block as u128 * 1_000_000_000 / u128::from(rate);
        println!("Chamber {rate}Hz {block} frames {seconds}s 4ch budget={budget}ns");
        let mut start = 0;
        while start < 10 * rate as usize {
            run(&mut effect, start);
            start += block;
        }
        observer.read_scope(&mut scope);
        assert_eq!(scope[12], seconds as f32);
        assert!(scope[0] > 0.0);
        let hop = scope[15] as usize;
        let mut steady = Vec::new();
        let mut boundary = Vec::new();
        for _ in 0..4096 {
            let ns = run(&mut effect, start);
            start += block;
            steady.push(ns);
            if start.is_multiple_of(hop) {
                boundary.push(ns);
            }
        }
        summarize("steady", &mut steady, budget);
        summarize("hop", &mut boundary, budget);

        for resize in [false, true] {
            let mut install = Vec::new();
            let mut morph = Vec::new();
            for i in 0..16 {
                while start % hop != (i * block) % hop {
                    run(&mut effect, start);
                    start += block;
                }
                let generation = scope[21];
                let length = scope[12];
                if resize {
                    effect.set_parameter(
                        8,
                        if i % 2 == 0 {
                            (seconds - 1) as f32 / 10.0
                        } else {
                            1.0
                        },
                    );
                } else {
                    effect.set_parameter(9, 0.1 + i as f32 * 0.01);
                }
                // Build before timing so each run installs at the same point in the hop.
                let mut span = block;
                effect.prepare_offline_span(&mut span);
                assert_eq!(span, block);
                install.push(run(&mut effect, start));
                start += block;
                observer.read_scope(&mut scope);
                assert_eq!(scope[21], generation + 1.0);
                assert_eq!(scope[12] != length, resize);
                assert_eq!(scope[18], 2.0);
                for _ in 1..(2 * hop + 1536) / block {
                    morph.push(run(&mut effect, start));
                    start += block;
                }
                observer.read_scope(&mut scope);
                assert_eq!(scope[18], 1.0);
            }
            let change = if resize { "resize" } else { "install" };
            println!("{change} by_phase_ns={install:?}");
            summarize(change, &mut install, budget);
            summarize(
                if resize { "resize_morph" } else { "morph" },
                &mut morph,
                budget,
            );
        }
        println!("pcm={checksum:016x}");
    }
}
