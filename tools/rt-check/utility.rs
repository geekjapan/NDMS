// SPDX-License-Identifier: AGPL-3.0-only

use std::{path::Path, time::Instant};

use ndms_effects::{Effect, ProcessContext};
use ndms_project::ProjectDocument;

pub fn measure(path: &Path) {
    const BLOCKS: usize = 2048;
    let project = ProjectDocument::open(path).unwrap();
    let mut effect =
        Effect::prepare(&project.manifest()["tracks"][0]["devices"][0], 48_000, 128).unwrap();
    assert_eq!(effect.id(), Some("utility"));
    assert_eq!(effect.latency_frames(), 0);
    let mut timings = [0; BLOCKS];
    for draw in 0..=BLOCKS {
        let input = std::array::from_fn::<_, 128, _>(|frame| {
            let signal = (1 + ((frame + draw) % 31)) as f32 / 256.0;
            [signal, -signal * 0.5]
        });
        let mut pcm = input;
        let context = ProcessContext {
            start_frame: (draw * 128) as u64,
            beat: (draw * 128) as f64 / 24_000.0,
            bpm: 120.0,
            playing: true,
            beats_per_bar: 4.0,
            sidechain: None,
        };
        let before = Instant::now();
        effect.process(&mut pcm, context);
        let elapsed = before.elapsed().as_nanos();
        for (wet, dry) in pcm.iter().zip(input) {
            assert_eq!(*wet, [-dry[0], dry[1]]);
        }
        if draw > 0 {
            timings[draw - 1] = elapsed;
        }
    }
    timings.sort_unstable();
    println!(
        "{{\"blocks\":{BLOCKS},\"samples_per_block\":256,\"latency_frames\":0,\"process_p99_ns\":{},\"process_max_ns\":{}}}",
        timings[(BLOCKS * 99).div_ceil(100) - 1],
        timings[BLOCKS - 1]
    );
}
