// SPDX-License-Identifier: AGPL-3.0-only
// Settings follow Nota ClipToolPrefs.cs and ToolOptions.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use serde::{Deserialize, Serialize};

use super::{CHORDS, Editor, STEPS, Tool};
use crate::editor::lanes::controller::gesture::LineShape;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::editor) enum PaintPattern {
    Repeat,
    Up,
    Down,
    Random,
}

/// A length of a drawn note. A bar follows the time signature (GridStep.Beats).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(in crate::editor) enum DrawLength {
    Beats(f64),
    Bar,
}

/// The secondary tool and the options of each tool. They are settings, shared by every clip
/// editor. The primary tool starts as Select on every launch, so it is not one of them.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Options {
    pub(in crate::editor) secondary: Tool,
    pub(in crate::editor) lasso: bool,
    /// The length of a drawn note. None takes the last used length, else a grid step.
    pub(in crate::editor) draw_step: Option<DrawLength>,
    pub(in crate::editor) draw_velocity: u8,
    pub(in crate::editor) chord: usize,
    pub(in crate::editor) paint_step: f64,
    pub(in crate::editor) paint_pattern: PaintPattern,
    pub(in crate::editor) paint_velocity: u8,
    pub(in crate::editor) line_shape: LineShape,
    pub(in crate::editor) line_step: f64,
    pub(in crate::editor) split_pointer: bool,
    pub(in crate::editor) split_all: bool,
    pub(in crate::editor) keep_scale: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            secondary: Tool::Draw,
            lasso: false,
            draw_step: None,
            draw_velocity: 100,
            chord: 0,
            paint_step: 0.25,
            paint_pattern: PaintPattern::Repeat,
            paint_velocity: 100,
            line_shape: LineShape::Line,
            line_step: 0.25,
            split_pointer: false,
            split_all: false,
            keep_scale: false,
        }
    }
}

impl Options {
    /// Settings that a file holds outside their range go back into it.
    fn valid(mut self) -> Self {
        let step = |step: f64| STEPS.iter().any(|&(beats, _)| beats == step);
        let default = Self::default();
        self.draw_step = self
            .draw_step
            .filter(|length| !matches!(length, DrawLength::Beats(beats) if !step(*beats)));
        for (value, fallback) in [
            (&mut self.paint_step, default.paint_step),
            (&mut self.line_step, default.line_step),
        ] {
            if !step(*value) {
                *value = fallback;
            }
        }
        for velocity in [&mut self.draw_velocity, &mut self.paint_velocity] {
            *velocity = (*velocity).clamp(1, 127);
        }
        if self.chord >= CHORDS.len() {
            self.chord = 0;
        }
        self
    }
}

impl Editor {
    /// Takes the tool options from the settings before a frame.
    pub(crate) fn set_tool_options(&mut self, options: Options) {
        let options = options.valid();
        self.tools.options = options;
        self.tools.lent = options;
        self.lanes.cc_line_shape = options.line_shape;
        self.audio_tools
            .set_options(options.secondary, options.line_shape, options.line_step);
    }

    /// The tool options for the settings after a frame, wherever that frame changed them.
    pub(crate) fn tool_options(&self) -> Options {
        let lent = self.tools.lent;
        let mut options = self.tools.options;
        let (secondary, shape, step) = self.audio_tools.options();
        if secondary != lent.secondary {
            options.secondary = secondary;
        }
        if step != lent.line_step {
            options.line_step = step;
        }
        for shape in [self.lanes.cc_line_shape, shape] {
            if shape != lent.line_shape {
                options.line_shape = shape;
            }
        }
        options
    }
}
