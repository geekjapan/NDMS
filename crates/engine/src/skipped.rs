// SPDX-License-Identifier: AGPL-3.0-only
//! Saved links that cannot move their control. Playback leaves out each one alone.

use ndms_mixer::NodeId;

#[derive(Default)]
pub(crate) struct Skipped {
    pub(crate) notices: Vec<String>,
    /// Lanes the mixer must not play, by owner and row.
    lanes: Vec<(NodeId, usize)>,
}

impl Skipped {
    /// Leaves out one lane. A lane without a control to name belongs to a device that is gone.
    pub(crate) fn lane(&mut self, node: NodeId, row: usize, location: &str, control: Option<&str>) {
        self.lanes.push((node, row));
        if let Some(control) = control {
            self.notices.push(fixed(location, control, "automation"));
        }
    }

    pub(crate) fn has_lane(&self, node: NodeId, row: usize) -> bool {
        self.lanes.contains(&(node, row))
    }
}

/// The notice for a control that keeps its value while the song plays.
pub(crate) fn fixed(location: &str, control: &str, link: &str) -> String {
    format!("{location}: {control} does not move during playback. Its {link} was skipped.")
}

/// The notice for a link whose source or target is no longer in the song.
pub(crate) fn missing(location: &str, link: &str) -> String {
    format!("{location}: a {link} was skipped because its device is missing.")
}

pub(crate) fn macros(
    location: &str,
    skipped: &[ndms_racks::SkippedMacro],
) -> impl Iterator<Item = String> {
    skipped.iter().map(move |link| {
        fixed(
            location,
            &link.control,
            &format!("Macro {} link", link.index + 1),
        )
    })
}

pub(crate) fn effect_control(kind: i64, parameter: u32) -> String {
    u32::try_from(kind)
        .ok()
        .and_then(ndms_effects::builtin_parameters)
        .and_then(|parameters| parameters.get(parameter as usize))
        .map_or_else(
            || format!("Parameter {}", u64::from(parameter) + 1),
            |info| info.name.to_string(),
        )
}

pub(crate) fn midi_control(kind: ndms_midi_effects::MidiEffectKind, parameter: usize) -> String {
    kind.param(parameter).map_or_else(
        || format!("Parameter {}", parameter + 1),
        |info| info.name.to_string(),
    )
}
