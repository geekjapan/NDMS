// SPDX-License-Identifier: AGPL-3.0-only

//! No damage of a saved state may stop a song. Cut, flipped and random bytes of every device
//! must read as a state that the strict readers accept.

use ndms_effects::Effect;
use ndms_instruments::{REGISTRATIONS, parameter_values, recover_state, with_parameter_value};
use serde_json::json;

/// xorshift, so that a failure repeats.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit.max(1) as u64) as usize
    }
}

fn damage(random: &mut Random, whole: &[u8]) -> Vec<u8> {
    let mut bytes = whole.to_vec();
    for _ in 0..random.below(4) {
        // Most structure is at the start of a state.
        let reach = if random.below(2) == 0 {
            64
        } else {
            bytes.len()
        };
        let at = random.below(reach.min(bytes.len()));
        bytes[at] = [0, 1, 0x7f, 0xff, random.below(256) as u8][random.below(5)];
    }
    match random.below(4) {
        0 => bytes.truncate(random.below(whole.len())),
        1 => bytes.extend((0..random.below(40)).map(|_| random.below(256) as u8)),
        _ => {}
    }
    bytes
}

fn instrument_state(kind: i32) -> Vec<u8> {
    let last = parameter_values(kind, None).unwrap().len() - 1;
    let state = with_parameter_value(kind, None, last, 0.27).unwrap();
    if kind != 17 {
        return state;
    }
    let program = "mosaic 1\ngroup name=A\nfile samples:a.wav\nzone f=0 lo=20 hi=60\n";
    ndms_instruments::with_mosaic_program(Some(&state), program).unwrap()
}

#[test]
fn every_damaged_instrument_state_reads_as_a_valid_one() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let mut damaged = 0;
    for kind in REGISTRATIONS.iter().map(|registration| registration.kind) {
        let whole = instrument_state(kind);
        assert_eq!(recover_state(kind, &whole), None, "{kind}");
        for round in 0..400 {
            let bytes = damage(&mut random, &whole);
            let Some(readable) = recover_state(kind, &bytes) else {
                continue;
            };
            damaged += 1;
            assert_eq!(recover_state(kind, &readable), None, "{kind} {round}");
            let state = (!readable.is_empty()).then_some(readable.as_slice());
            let values = parameter_values(kind, state)
                .unwrap_or_else(|error| panic!("{kind} {round}: {error}"));
            assert!(values.iter().all(|value| (0.0..=1.0).contains(value)));
        }
    }
    assert!(damaged > 2_000, "{damaged}");
}

#[test]
fn every_damaged_recording_prepares() {
    let floats =
        |count: usize| (0..count).flat_map(|i| ((i as f32 * 0.1).sin() * 0.2).to_le_bytes());
    let mut chamber = b"CHMB".to_vec();
    for word in [1_u32, 1, 4] {
        chamber.extend(word.to_le_bytes());
    }
    chamber.extend(b"Room");
    chamber.extend(48_000_f32.to_le_bytes());
    for word in [2_u32, 64] {
        chamber.extend(word.to_le_bytes());
    }
    chamber.extend(floats(128));
    let mut strata: Vec<u8> = [1_i32, 48_000, 64, 1, 2, 0, 0, 1, 0, 1, 1]
        .into_iter()
        .flat_map(i32::to_le_bytes)
        .collect();
    strata.extend(floats(256));
    let mut random = Random(0x1234_5678_9abc_def1);
    for (kind, whole) in [(20_u32, chamber), (15, strata)] {
        assert_eq!(ndms_effects::recover_state(kind, &whole), None, "{kind}");
        let mut damaged = 0;
        for round in 0..150 {
            let bytes = damage(&mut random, &whole);
            damaged += usize::from(ndms_effects::recover_state(kind, &bytes).is_some());
            let device = json!({"builtinKind": kind, "state": "plugin-states/a.bin"});
            let effect = Effect::prepare_saved(&device, Some(&bytes), 48_000, 64);
            assert!(effect.is_ok(), "{kind} {round}: {:?}", effect.err());
        }
        assert!(damaged > 40, "{kind}: {damaged}");
    }
}
