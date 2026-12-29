// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use ndms_effects::Effect;
use serde_json::json;

use super::{CHUNK, MACRO, Rhythm, Target, VoiceInsert, decay_coef, decay_seconds};
use crate::AutomationBounds;

fn include(bounds: &mut AutomationBounds, index: usize, [a, b]: [f32; 2]) {
    let range = bounds.entry(index).or_insert([a, b]);
    range[0] = range[0].min(a.min(b));
    range[1] = range[1].max(a.max(b));
}

impl Rhythm {
    pub(super) fn longest_tail(&self, bounds: &AutomationBounds) -> u64 {
        let mut controls = bounds.clone();
        let mut inserts = BTreeMap::new();
        for (index, routes) in self.macros.iter().enumerate() {
            let Some(range) = bounds.get(&(MACRO + index)) else {
                continue;
            };
            for &mapping in routes {
                let values = range.map(|v| mapping.value(v));
                match mapping.target {
                    Target::Parameter(index) => include(&mut controls, index, values),
                    Target::Effect {
                        pad,
                        insert,
                        parameter,
                    } => include(
                        inserts.entry((pad, insert)).or_default(),
                        parameter as usize,
                        values,
                    ),
                }
            }
        }

        // The snare's longest decay uses the lowest punch value. The other
        // models and one-shots only need the maximum decay.
        let value = |index, side| controls.get(&index).map_or(self.values[index], |v| v[side]);
        let mut longest = 0;
        for (index, pad) in self.pads.iter().enumerate() {
            let seconds = decay_seconds(
                index,
                pad.sample.is_some(),
                value(index * 7 + 1, 1),
                value(index * 7 + 2, 0),
            );
            let decay = decay_coef(seconds, self.rate);
            // The native synth can keep consuming noise after the envelope is
            // inaudible. Retain the -120 dB cutoff and the clap's two bursts.
            let mut tail = (1e-6_f64.ln() / f64::from(decay).ln()).ceil() as u64;
            tail = tail.saturating_add((0.024 * self.rate).ceil() as u64);
            for (slot, fx) in self.effects[index].iter().enumerate() {
                if !fx.bypassed {
                    let ranges = inserts.get(&(index, slot));
                    tail = tail.saturating_add(fx.tail(ranges, self.rate));
                    tail = tail.saturating_add(fx.effect.latency_frames() as u64);
                }
            }
            longest = longest.max(tail);
        }
        longest
    }
}

impl VoiceInsert {
    fn tail(&self, ranges: Option<&AutomationBounds>, rate: f64) -> u64 {
        let mut tail = self.effect.tail_frames();
        let Some(ranges) = ranges else { return tail };
        // On the graph preparation thread only. Evaluate both ends with the
        // insert's own tail model without touching its live delay lines.
        let state = self.opaque.then(|| self.effect.save_state()).flatten();
        let Ok(mut probe) = Effect::prepare_with_state(
            &json!({"builtinKind":self.kind, "params":self.params}),
            state.as_deref(),
            rate,
            CHUNK,
        ) else {
            return tail;
        };
        // A saved Freeze can be released by the lane at the first sample.
        // Unmapped freezes still report MAX at both ends of the probe.
        if tail == u64::MAX {
            tail = 0;
        }
        for side in [0, 1] {
            for (&parameter, range) in ranges {
                probe.set_parameter(parameter as u32, range[side]);
            }
            tail = tail.max(probe.tail_frames());
        }
        tail
    }
}
