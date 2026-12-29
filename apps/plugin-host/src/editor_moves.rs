// SPDX-License-Identifier: AGPL-3.0-only
// Nota's hosted window belongs to the playing plug-in, so its knobs are heard at once
// (nota.engine/modules/pluginhost/src/hosting at ea4778c2). Here the window has a worker of its
// own, which reports each change for the playing one.

use ndms_plugins::{EditorMoves, wire::MAX_EDITOR_MOVES};

use crate::backend::PluginBackend;

/// The parameter values that the host knows. A difference is a change made by the plug-in.
#[derive(Default)]
pub(crate) struct Known(Option<Vec<f32>>);

fn read(unit: &mut dyn PluginBackend, id: u32) -> f32 {
    // A parameter can be unavailable for a while. NaN keeps it out of the report.
    unit.parameter(id).unwrap_or(f32::NAN)
}

fn ids(unit: &dyn PluginBackend) -> Vec<u32> {
    unit.info().parameters.iter().map(|info| info.id).collect()
}

impl Known {
    /// Start from the current values.
    pub(crate) fn settle(&mut self, unit: &mut dyn PluginBackend) {
        unit.take_editor_signals();
        self.0 = Some(ids(unit).into_iter().map(|id| read(unit, id)).collect());
    }

    /// A window opened. Later changes count from here, unless an earlier window started the count.
    pub(crate) fn start(&mut self, unit: &mut dyn PluginBackend) {
        if self.0.is_none() {
            self.settle(unit);
        }
    }

    /// The host set one parameter itself.
    pub(crate) fn set(&mut self, unit: &mut dyn PluginBackend, id: u32) {
        if let Some(known) = &mut self.0
            && let Some(index) = ids(unit).iter().position(|known| *known == id)
        {
            known[index] = read(unit, id);
        }
    }

    pub(crate) fn take(&mut self, unit: &mut dyn PluginBackend) -> EditorMoves {
        let Some(known) = &mut self.0 else {
            self.settle(unit);
            return EditorMoves::default();
        };
        let mut moves = unit.take_editor_signals();
        for (id, known) in ids(unit).into_iter().zip(known) {
            let value = read(unit, id);
            // A hand that only holds a knob still tells where the knob is.
            let touched = moves.gestures.iter().any(|(touched, _)| *touched == id);
            if !touched && value.to_bits() == known.to_bits() {
                continue;
            }
            if !value.is_nan() {
                // The next call reports the rest.
                if moves.values.len() == MAX_EDITOR_MOVES {
                    break;
                }
                moves.values.push((id, value));
            }
            *known = value;
        }
        moves
    }
}
