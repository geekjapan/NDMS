// SPDX-License-Identifier: AGPL-3.0-only

use super::parameters::{
    COUNT, DESTINATIONS, GLOBAL_KEYS, GLOBALS, Global, PART, PART_HEAD, PartParam, ROUTE_START,
    SIDE, SIDE_HEAD, SIDE_V1,
};
use super::{BEND_RANGES, Layout, Twin, steps};

enum Control {
    Global(Global),
    Part(usize, usize),
    Side(usize, usize, usize),
}

fn control(index: usize) -> Option<Control> {
    if index >= COUNT {
        return None;
    }
    if let Some(&key) = GLOBAL_KEYS.get(index) {
        return Some(Control::Global(key));
    }
    let part = (index - GLOBALS) / PART;
    let offset = (index - GLOBALS) % PART;
    if offset < PART_HEAD {
        Some(Control::Part(part, offset))
    } else {
        let offset = offset - PART_HEAD;
        Some(Control::Side(part, offset / SIDE, offset % SIDE))
    }
}

// Pattern motion overrides only the pad, part morph and modulation destinations.
pub(super) fn motion_target(index: usize) -> bool {
    match control(index) {
        Some(Control::Global(Global::GPadX | Global::GPadY | Global::GPadZ)) => true,
        Some(Control::Part(_, offset)) => offset == PartParam::Morph as usize,
        Some(Control::Side(_, _, offset)) => DESTINATIONS.iter().any(|p| p.index() == offset),
        _ => false,
    }
}

pub fn twin_automation_parameter_supported(index: usize) -> bool {
    use Global::*;
    match control(index) {
        Some(Control::Global(
            GMode | GSplitKey | GShare | GVoices | GBendRange | GPadX | GPadY | GPadZ | GSeqOn
            | GSeqLatch | GArpHold | GSeqPattern | GSeqRate,
        )) => true,
        Some(Control::Part(..)) => true,
        Some(Control::Side(..)) => true,
        _ => false,
    }
}

impl Twin {
    pub(super) fn apply_automation(&mut self, index: usize, value: f32) {
        use Global::*;
        if !value.is_finite() {
            return;
        }
        let value = value.clamp(0., 1.);
        self.quiet_frames = 0;
        match control(index) {
            Some(Control::Global(GMode)) => self.set_layout(Layout {
                mode: steps(value, 2.),
                ..self.layout
            }),
            Some(Control::Global(GShare)) => self.set_layout(Layout {
                share: 2 + 2 * steps(value, 4.),
                ..self.layout
            }),
            Some(Control::Global(GVoices)) => self.set_layout(Layout {
                cap: 4 + steps(value, 8.),
                ..self.layout
            }),
            Some(Control::Global(GSplitKey)) => self.split = steps(value, 127.) as u8,
            Some(Control::Global(GBendRange)) => self.bend_range = BEND_RANGES[steps(value, 3.)],
            Some(Control::Global(GSeqOn)) => self.sequence.set_enabled(value >= 0.5),
            Some(Control::Global(GArpHold | GSeqLatch)) => self
                .sequence
                .set_latch(index == GArpHold as usize, value >= 0.5),
            Some(Control::Global(GSeqPattern)) => self.sequence.select_pattern(value),
            Some(Control::Global(GSeqRate)) => self.sequence.set_rate(value),
            Some(Control::Global(GPadX | GPadY | GPadZ)) => {
                self.pad[index - GPadX as usize] = value
            }
            Some(Control::Part(part, offset)) => {
                if offset == PartParam::VoiceMode as usize {
                    let mode = steps(value, 3.);
                    if mode != self.parts[part].controls.mode {
                        self.release_part(part);
                        self.parts[part].controls.mode = mode;
                    }
                }
                let patch = &mut self.parts[part].patch;
                patch.routes_dirty |= offset >= ROUTE_START && patch.fixed[offset] != value;
                patch.fixed[offset] = value;
            }
            Some(Control::Side(part, side, offset)) => {
                let patch = &mut self.parts[part].patch;
                patch.routes_dirty |=
                    (SIDE_HEAD..SIDE_V1).contains(&offset) && patch.sides[side][offset] != value;
                patch.sides[side][offset] = value;
            }
            _ => {}
        }
    }
}
