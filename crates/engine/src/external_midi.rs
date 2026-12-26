// SPDX-License-Identifier: AGPL-3.0-only

pub use ndms_midi::{ExpressionDimension, MidiEvent, MidiEventKind, PedalRoutes};

use crate::{Renderer, TrackSource, rack::TrackInstrument};

/// A destination prepared by the audio host. Called from the audio thread.
pub trait ExternalMidiOutput: Send {
    fn submit(&mut self, events: &[MidiEvent], sample_rate: u32);
    fn flush(&mut self);
}

impl Renderer {
    /// Connect an external MIDI transport to a prepared track before graph publication.
    pub fn connect_external_midi(
        &mut self,
        track: usize,
        output: Box<dyn ExternalMidiOutput>,
    ) -> bool {
        if !self.mixer.track_audible(track) {
            return false;
        }
        let Some(TrackSource::Instrument(source)) = self.tracks.get_mut(track) else {
            return false;
        };
        let TrackInstrument::ExternalMidi(destination) = &mut source.instrument else {
            return false;
        };
        *destination = Some(output);
        true
    }
}
