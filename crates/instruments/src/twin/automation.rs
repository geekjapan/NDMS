// SPDX-License-Identifier: AGPL-3.0-only

use super::parameters::{
    COUNT, DESTINATIONS, GLOBAL_KEYS, GLOBALS, Global, PART, PART_HEAD, PartParam, ROUTE_START,
    SIDE, SIDE_HEAD, SIDE_V1,
};
use super::{BEND_RANGES, Twin, steps};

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

/// Nota exposes matrix endpoint names but no stepped host control for them.
pub fn twin_parameter_steps(index: usize) -> u16 {
    use super::parameters::{GLOBAL_LEVELS, PART_LEVELS, side_levels};
    match control(index) {
        Some(Control::Global(key)) => GLOBAL_LEVELS[key as usize],
        Some(Control::Part(_, offset)) => PART_LEVELS.get(offset).copied().unwrap_or(0),
        Some(Control::Side(_, _, offset)) => side_levels(offset),
        None => 0,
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
    index < COUNT && index != Global::GView as usize
}

// A replacement graph writes the saved controls before its lanes reassert
// their values. Only the final mode at this frame may release notes or reset
// the sequencer, including when several mappings share a target.
#[derive(Default)]
pub(super) struct Pending {
    globals: [Option<f32>; GLOBALS],
    dirty: bool,
    pattern_lane: bool,
}

impl Twin {
    pub(super) fn commit_controls(&mut self) {
        use Global::*;
        if !self.pending.dirty {
            return;
        }
        self.pending.dirty = false;
        let mut layout = self.layout;
        for (index, slot) in self.pending.globals.iter_mut().enumerate() {
            let Some(value) = slot.take() else { continue };
            match GLOBAL_KEYS[index] {
                GMode => layout.mode = steps(value, 2.),
                GShare => layout.share = 2 + 2 * steps(value, 4.),
                GVoices => layout.cap = 4 + steps(value, 8.),
                GSplitKey => self.split = steps(value, 127.) as u8,
                GBendRange => self.bend_range = BEND_RANGES[steps(value, 3.)],
                GPadX | GPadY | GPadZ => self.pad[index - GPadX as usize] = value,
                GSeqPattern => self
                    .sequence
                    .select_pattern(value, self.pending.pattern_lane),
                key => self.sequence.set_parameter(key, value),
            }
        }
        self.set_layout(layout);
        for part in 0..2 {
            let mode = steps(
                self.parts[part].patch.fixed[PartParam::VoiceMode as usize],
                3.,
            );
            // The interval's update takes the new mode over. Until then keys go up as before.
            if mode != self.parts[part].controls.mode {
                self.release_part(part);
            }
        }
    }

    pub(super) fn apply_control(&mut self, index: usize, value: f32, automated: bool) {
        if !value.is_finite() || !twin_automation_parameter_supported(index) {
            return;
        }
        let value = value.clamp(0., 1.);
        self.quiet_frames = 0;
        match control(index) {
            Some(Control::Global(key)) => {
                if matches!(key, Global::GSeqPattern) {
                    self.pending.pattern_lane = automated;
                }
                self.pending.globals[key as usize] = Some(value);
                self.pending.dirty = true;
            }
            Some(Control::Part(part, offset)) => {
                self.pending.dirty |= offset == PartParam::VoiceMode as usize;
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
