// SPDX-License-Identifier: AGPL-3.0-only

use std::ops::RangeInclusive;

use super::{InstrumentRack, MacroTarget, Source, pad_fall};
use crate::RackControl;
use crate::midi::visit_devices;
use crate::preview::Write;

impl InstrumentRack {
    /// Enumerate the continuous controls an editor can hold on this rack.
    pub fn visit_controls(&self, mut visit: impl FnMut(RackControl, u32, RangeInclusive<f32>)) {
        for (index, bindings) in self.macros.iter().enumerate() {
            if bindings
                .as_ref()
                .is_some_and(|bindings| !bindings.is_empty())
            {
                visit(RackControl::Macro, index as u32, 0.0..=1.0);
            }
        }
        visit(RackControl::Volume, 0, 0.0..=4.0);
        if self.mono.is_some() {
            visit(RackControl::Glide, 0, 0.0..=1.0);
        }
        if self.drum_time.is_some() {
            visit(RackControl::Swing, 0, 0.0..=1.0);
            visit(RackControl::Humanize, 0, 0.0..=1.0);
        }
        for (chain, branch) in self.branches.iter().enumerate() {
            visit(RackControl::Gain(chain), 0, 0.0..=4.0);
            visit(RackControl::Pan(chain), 0, -1.0..=1.0);
            if branch.pad.is_some() {
                visit(RackControl::Tune(chain), 0, -48.0..=48.0);
                visit(RackControl::Decay(chain), 0, 0.0..=1.0);
            }
            if let Some(Source::Instrument(leaf)) = &branch.source {
                for index in leaf.preview_controls() {
                    visit(RackControl::Instrument(chain), index as u32, 0.0..=1.0);
                }
            }
            if let Some(midi) = &branch.midi {
                visit_devices(midi, chain, &mut visit);
            }
        }
    }

    /// Hold a control over playback, or return it to the latest played value.
    pub fn preview_control(&mut self, control: RackControl, parameter: u32, value: Option<f32>) {
        let write = Write::touch(value);
        let index = parameter as usize;
        match control {
            RackControl::Macro => self.write_macro(index, write),
            RackControl::Volume => self.volume.write(write),
            RackControl::Glide => {
                if let Some(mono) = &mut self.mono {
                    let rate = self.rate;
                    mono.glide
                        .write(write.map(|value| super::glide_frames(value, rate)));
                }
            }
            RackControl::Swing | RackControl::Humanize => {
                if let Some(time) = &mut self.drum_time {
                    let level = if control == RackControl::Swing {
                        &mut time.swing
                    } else {
                        &mut time.humanize
                    };
                    level.write(write);
                }
            }
            RackControl::Gain(chain) => self.write_target(MacroTarget::Gain(chain), write, 0.0),
            RackControl::Pan(chain) => self.write_target(MacroTarget::Pan(chain), write, 0.0),
            RackControl::Tune(chain) => self.write_target(MacroTarget::Tune(chain), write, 0.0),
            RackControl::Decay(chain) => self.write_target(MacroTarget::Decay(chain), write, 0.0),
            RackControl::Instrument(chain) => {
                self.write_target(MacroTarget::Leaf(chain, index), write, 0.0);
            }
            RackControl::Midi { chain, slot } => {
                if let Some(midi) = self
                    .branches
                    .get_mut(chain)
                    .and_then(|branch| branch.midi.as_mut())
                {
                    midi.preview_parameter(slot, index, value);
                }
            }
            RackControl::DryWet
            | RackControl::Selector
            | RackControl::Transpose(_)
            | RackControl::VelocityScale(_) => {}
        }
    }

    pub(super) fn write_macro(&mut self, index: usize, write: Write) {
        let Some(Some(bindings)) = self.macros.get_mut(index).map(Option::take) else {
            return;
        };
        self.knobs[index].write(write);
        // Plug-ins and Custom DSP keep no held value, so they follow the knob itself.
        let heard = self.knobs[index].get();
        for (mapping, target) in &bindings {
            self.write_target(
                *target,
                write.map(|value| mapping.value(value)),
                mapping.value(heard),
            );
        }
        self.macros[index] = Some(bindings);
    }

    fn write_target(&mut self, target: MacroTarget, write: Write, heard: f32) {
        let chain = match target {
            MacroTarget::Gain(chain)
            | MacroTarget::Pan(chain)
            | MacroTarget::Tune(chain)
            | MacroTarget::Decay(chain)
            | MacroTarget::Audio(chain, ..)
            | MacroTarget::Midi(chain, ..)
            | MacroTarget::Leaf(chain, _)
            | MacroTarget::Hosted(chain, _)
            | MacroTarget::Drum(chain, _) => chain,
        };
        let Some(branch) = self.branches.get_mut(chain) else {
            return;
        };
        match target {
            MacroTarget::Gain(_) => {
                branch.gain.write(write.map(|value| value.clamp(0.0, 4.0)));
                branch.update_gains();
            }
            MacroTarget::Pan(_) => {
                branch.pan.write(write.map(|value| value.clamp(-1.0, 1.0)));
                branch.update_gains();
            }
            MacroTarget::Tune(_) => {
                if let Some(pad) = &mut branch.pad {
                    pad.tune
                        .write(write.map(|value| value.round().clamp(-48.0, 48.0)));
                }
            }
            MacroTarget::Decay(_) => {
                if let Some(pad) = &mut branch.pad {
                    pad.fall
                        .write(write.map(|value| pad_fall(value, self.rate)));
                }
            }
            MacroTarget::Midi(_, slot, parameter, min, max) => {
                if let Some(midi) = &mut branch.midi {
                    write.map(|value| value.clamp(min, max)).send(
                        midi,
                        |midi, value| {
                            midi.set_parameter(slot, parameter, value);
                        },
                        |midi, value| midi.preview_parameter(slot, parameter, value),
                    );
                }
            }
            MacroTarget::Audio(_, slot, parameter) => {
                branch.effects[slot].write_macro(parameter, write, heard);
            }
            MacroTarget::Hosted(_, index) => {
                if let Some(Source::Hosted(host)) = &mut branch.source {
                    host.set_macro_parameter(index, heard);
                }
            }
            MacroTarget::Leaf(_, index) => {
                if let Some(Source::Instrument(leaf)) = &mut branch.source {
                    write.send(
                        leaf,
                        |leaf, value| leaf.set_automated_parameter(index, value),
                        |leaf, value| leaf.preview_parameter(index, value),
                    );
                }
            }
            MacroTarget::Drum(_, index) => {
                if let Some(Source::Drum(rack)) = &mut branch.source {
                    rack.write_macro(index, write);
                }
            }
        }
    }
}
