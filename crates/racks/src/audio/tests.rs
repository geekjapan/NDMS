// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::{Chain, Child, RackKind, RackState};

const SPEC: PrepareSpec = PrepareSpec {
    sample_rate: 48_000,
    max_block: 128,
};

fn play(rack: &mut AudioRack, start_frame: u64, level: f32) -> Vec<Frame> {
    let mut frames = vec![[level, -level]; 50];
    rack.process(
        &mut frames,
        ProcessContext {
            start_frame,
            beat: start_frame as f64 / 24_000.0,
            bpm: 120.0,
            playing: true,
            beats_per_bar: 4.0,
            sidechain: None,
        },
    );
    frames
}

/// Nota's Strata takes the tempo from the transport and nothing else (Strata.cpp:61-63).
#[test]
fn a_looper_in_a_rack_records_and_plays_on_while_the_playhead_moves() {
    let mut state = RackState::empty(RackKind::Audio);
    state.chains = vec![Chain {
        effects: vec![Child {
            kind: 15,
            params: vec![100.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ..Child::default()
        }],
        ..Chain::default()
    }];
    let mut rack = AudioRack::prepare(&state, SPEC).unwrap();
    let press = |rack: &mut AudioRack, id| {
        let AudioChild::Effect(effect) = &mut rack.chains[0].devices[0] else {
            panic!("the looper is not prepared");
        };
        assert!(effect.device_action(id, 0, 0.0));
    };
    press(&mut rack, 0);
    play(&mut rack, 1_000, 0.25);
    // A seek starts the rack over.
    rack.reset();
    play(&mut rack, 200, 0.5);
    press(&mut rack, 2);
    rack.reset();
    let looped = [play(&mut rack, 9_000, 0.0), play(&mut rack, 9_050, 0.0)];
    for (frames, level) in looped.iter().zip([0.25, 0.5]) {
        assert!(
            frames[1..49]
                .iter()
                .all(|frame| (frame[0] - level).abs() < 1e-3),
            "{level}: {frames:?}"
        );
    }
}
