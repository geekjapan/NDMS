// SPDX-License-Identifier: AGPL-3.0-only
//! Editor gestures heard on a playing rack before the project saves them.

/// A continuous rack control. Macro, instrument and MIDI parameters carry their own index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RackControl {
    Macro,
    Volume,
    DryWet,
    Selector,
    Glide,
    Swing,
    Humanize,
    Gain(usize),
    Pan(usize),
    Tune(usize),
    Decay(usize),
    Transpose(usize),
    VelocityScale(usize),
    Instrument(usize),
    Midi { chain: usize, slot: usize },
}

/// How a value reaches a control.
#[derive(Clone, Copy)]
pub(crate) enum Write {
    /// Lanes, cables and macros. Heard only while no editor holds the control.
    Playback(f32),
    Hold(f32),
    Release,
}

impl Write {
    pub(crate) fn touch(value: Option<f32>) -> Self {
        value.map_or(Self::Release, Self::Hold)
    }

    pub(crate) fn map(self, change: impl FnOnce(f32) -> f32) -> Self {
        match self {
            Self::Playback(value) => Self::Playback(change(value)),
            Self::Hold(value) => Self::Hold(change(value)),
            Self::Release => Self::Release,
        }
    }

    /// Pass the value to a device that keeps its own playing and held values.
    pub(crate) fn send<T: ?Sized>(
        self,
        device: &mut T,
        play: impl FnOnce(&mut T, f32),
        touch: impl FnOnce(&mut T, Option<f32>),
    ) {
        match self {
            Self::Playback(value) => play(device, value),
            Self::Hold(value) => touch(device, Some(value)),
            Self::Release => touch(device, None),
        }
    }
}

/// The latest played value of a control and the value an editor holds over it.
#[derive(Clone, Copy)]
pub(crate) struct Level {
    playing: f32,
    held: Option<f32>,
}

impl Level {
    pub(crate) fn new(playing: f32) -> Self {
        Self {
            playing,
            held: None,
        }
    }

    pub(crate) fn get(self) -> f32 {
        self.held.unwrap_or(self.playing)
    }

    pub(crate) fn playing(self) -> f32 {
        self.playing
    }

    pub(crate) fn write(&mut self, write: Write) {
        match write {
            Write::Playback(value) => self.playing = value,
            Write::Hold(value) => self.held = Some(value),
            Write::Release => self.held = None,
        }
    }
}
