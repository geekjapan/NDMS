// SPDX-License-Identifier: AGPL-3.0-only

use super::Twin;
use super::parameters::{Global, PartParam, SideParam, part_index, side_index};

enum Control {
    Pad(usize),
    Morph(usize),
    Side {
        part: usize,
        side: usize,
        offset: usize,
    },
}

fn control(index: usize) -> Option<Control> {
    use SideParam::*;

    let pad = index.wrapping_sub(Global::GPadX as usize);
    if pad < 3 {
        return Some(Control::Pad(pad));
    }
    for part in 0..2 {
        if index == part_index(part) + PartParam::Morph as usize {
            return Some(Control::Morph(part));
        }
        for side in 0..2 {
            let offset = index.wrapping_sub(side_index(part, side));
            if [
                O1Level, O2Level, NoiseLevel, O1Bal, O2Bal, NoiseBal, MmCut, MmRes, LdCut, LdRes,
            ]
            .into_iter()
            .any(|parameter| parameter.index() == offset)
            {
                return Some(Control::Side { part, side, offset });
            }
        }
    }
    None
}

/// These controls can change on an existing voice without preparing a device or graph.
pub fn twin_automation_parameter_supported(index: usize) -> bool {
    control(index).is_some()
}

impl Twin {
    pub(super) fn apply_automation(&mut self, index: usize, value: f32) {
        match control(index) {
            Some(Control::Pad(pad)) => self.pad[pad] = value,
            Some(Control::Morph(part)) => {
                self.parts[part].patch.fixed[PartParam::Morph as usize] = value
            }
            Some(Control::Side { part, side, offset }) => {
                self.parts[part].patch.sides[side][offset] = value
            }
            None => {}
        }
    }
}
