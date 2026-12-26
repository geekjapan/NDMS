// SPDX-License-Identifier: AGPL-3.0-only

use super::Twin;
use super::parameters::{Global, PartParam, SideParam, part_index, side_index};

enum Control {
    Enabled,
    Latch(bool),
    Pattern,
    Rate,
    Pad(usize),
    Part(usize, PartParam),
    Side {
        part: usize,
        side: usize,
        offset: usize,
    },
}

fn control(index: usize) -> Option<Control> {
    use SideParam::*;

    if index == Global::GSeqOn as usize {
        return Some(Control::Enabled);
    }
    if index == Global::GSeqLatch as usize || index == Global::GArpHold as usize {
        return Some(Control::Latch(index == Global::GArpHold as usize));
    }
    if index == Global::GSeqPattern as usize {
        return Some(Control::Pattern);
    }
    if index == Global::GSeqRate as usize {
        return Some(Control::Rate);
    }
    let pad = index.wrapping_sub(Global::GPadX as usize);
    if pad < 3 {
        return Some(Control::Pad(pad));
    }
    for part in 0..2 {
        for parameter in [PartParam::Morph, PartParam::Pan] {
            if index == part_index(part) + parameter as usize {
                return Some(Control::Part(part, parameter));
            }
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
            Some(Control::Enabled) => self.sequence.set_enabled(value >= 0.5),
            Some(Control::Latch(arp)) => self.sequence.set_latch(arp, value >= 0.5),
            Some(Control::Pattern) => self.sequence.select_pattern(value),
            Some(Control::Rate) => self.sequence.set_rate(value),
            Some(Control::Pad(pad)) => self.pad[pad] = value,
            Some(Control::Part(part, parameter)) => {
                self.parts[part].patch.fixed[parameter as usize] = value
            }
            Some(Control::Side { part, side, offset }) => {
                self.parts[part].patch.sides[side][offset] = value
            }
            None => {}
        }
    }
}
