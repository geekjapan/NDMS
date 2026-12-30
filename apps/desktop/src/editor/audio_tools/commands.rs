// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota's EnvelopeCommands and CommandCatalog.
// Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui;
use ndms_session::{ClipEnvelopeLane, ClipId, Stamp};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum EnvelopeCommand {
    SelectAll,
    InvertSelection,
    ClearSelection,
    PasteBetween,
    ReverseTime,
    FlipValues,
    InsertShape,
    CleanUp,
    Reset,
    ResetRange,
    ResetAll,
    /// The Edit commands of the window, while the envelope has the keyboard (EnvelopeKeys.Run).
    Cut,
    Copy,
    Paste,
    Duplicate,
    Delete,
}

impl EnvelopeCommand {
    /// The commands of envelopes alone.
    pub(crate) const ALL: [(Self, &str, &str); 11] = [
        (
            Self::SelectAll,
            "Select all envelope points",
            "automation volume pan clip",
        ),
        (
            Self::InvertSelection,
            "Invert envelope selection",
            "toggle points",
        ),
        (
            Self::ClearSelection,
            "Clear envelope selection",
            "deselect points none",
        ),
        (
            Self::PasteBetween,
            "Paste between envelope points",
            "merge insert",
        ),
        (
            Self::ReverseTime,
            "Reverse envelope time",
            "mirror backwards points",
        ),
        (
            Self::FlipValues,
            "Flip envelope values",
            "invert upside down mirror points",
        ),
        (
            Self::InsertShape,
            "Insert envelope shape…",
            "sine triangle square ramp adsr lfo tremolo",
        ),
        (
            Self::CleanUp,
            "Clean up envelope…",
            "smooth simplify thin reduce points",
        ),
        (Self::Reset, "Reset envelope", "clear remove volume pan"),
        (
            Self::ResetRange,
            "Reset envelope range",
            "clear time default",
        ),
        (
            Self::ResetAll,
            "Reset all envelopes of the clip",
            "clear remove volume pan adsr",
        ),
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EnvelopeTarget {
    pub(crate) stamp: Stamp,
    pub(crate) clip: ClipId,
    pub(crate) lane: ClipEnvelopeLane,
}

#[derive(Clone, Copy)]
pub(crate) struct EnvelopeContext {
    pub(crate) target: EnvelopeTarget,
    /// The widget that gives the envelope the keyboard.
    pub(crate) widget: egui::Id,
    pub(super) points: usize,
    pub(super) selected: usize,
    pub(super) range: bool,
    pub(super) clipboard: bool,
}

impl EnvelopeContext {
    pub(crate) fn can(self, command: EnvelopeCommand) -> bool {
        use EnvelopeCommand::*;
        match command {
            SelectAll | InvertSelection | Reset => self.points > 0,
            ClearSelection => self.range || self.selected > 0,
            PasteBetween => self.clipboard,
            ReverseTime | FlipValues => self.range || self.selected > 1,
            InsertShape | ResetAll => true,
            CleanUp => self.points >= 3,
            ResetRange => self.range && self.points > 0,
            // They stop here even with nothing to act on, so none reaches the clip behind.
            Cut | Copy | Paste | Duplicate | Delete => true,
        }
    }
}
