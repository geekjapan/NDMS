// SPDX-License-Identifier: AGPL-3.0-only
//! What a control does, in the words of Nota's hover texts at ea4778c2: `tip` in
//! SamplerInstrumentCard.cs, SamplerSlicePanel.cs, PhysicalInstrumentCard.cs,
//! BassInstrumentCard.cs and GrainInstrumentCard.cs, with en.json for the wording.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use crate::devices_editor::{bass, grain, physical, sampler};

/// The hover text of an instrument's parameter.
pub(super) fn parameter(kind: i32, id: &str) -> Option<&'static str> {
    Some(match (kind, id) {
        (sampler::KIND, id) => return sampler_parameter(id),
        (physical::KIND, "malletstiff") => {
            "Stiffness sets the contact time: soft = long and dark, hard = short and bright"
        }
        (physical::KIND, "resmix") => {
            "Res 1 against Res 2 — both at full level in the middle; in 1→2, res 1's own sound \
             against the body it rings"
        }
        (physical::KIND, "r2on") => "Resonator 2 on / off — resonator 1 always rings",
        (physical::KIND, "structure") => {
            "1→2: resonator 1 rings into resonator 2 · 1+2: both struck, mixed"
        }
        (physical::KIND, "mono") => {
            "Poly: 8 voices ring over each other · Mono: a new strike chokes the sounding note"
        }
        (physical::KIND, "noteoff") => {
            "How hard a released key damps the body — at 0 it rings on, fully up it stops at once"
        }
        (bass::KIND, "legato") => "Slide into a note played over a held one without a new attack",
        (grain::KIND, "scanmode") => {
            "Scan moves through the file · Freeze holds Position · Key moves it with the note"
        }
        (grain::KIND, "drywet") => "Blend the sample itself (dry) with the grain cloud (wet)",
        _ => return None,
    })
}

fn sampler_parameter(id: &str) -> Option<&'static str> {
    Some(match id {
        "loopmode" => "Off plays once · Fwd loops · Ping bounces · Rev loops backwards",
        "loopxfade" => "Blends the loop's end into its start (forward loops)",
        "gain" => "The sample's level before the envelope",
        "reverse" => "Play the active sample or slice in reverse",
        "velstart" => "Shift playback start with note velocity (±100% of active window)",
        "randstart" => "Randomize playback start within active window",
        "transpose" => "Shift every note, ±24 semitones",
        "detune" => "Fine tune, ±50 cents",
        "pitchtrack" => {
            "How far the key moves the pitch — 100% chromatic, 0% every key plays the root"
        }
        "bendrange" => "Pitch bend range in semitones (0–24 st)",
        "pressurelevel" => "Aftertouch / MPE pressure boost to voice level",
        "filtertype" | "filternotch" => "Off · low-pass · high-pass · band-pass · notch",
        "filterdrive" => "Pre-filter saturation drive (0–24 dB)",
        "keytrack" => "The cutoff follows the key, 0–100%",
        "envcutoff" => "Let the amp envelope open (or close) the filter — the depth is Env",
        "envamount" => "How far the envelope moves the cutoff, ±6 octaves",
        "wheelcutoff" => "Mod wheel depth to filter cutoff (±6 octaves)",
        "velfilter" => "Note velocity sweep to filter cutoff (±6 octaves)",
        "mpepressure" => "Aftertouch / MPE pressure sweep to filter cutoff (±4 octaves)",
        "mpeslide" => "MPE slide (CC74) sweep to filter cutoff (±4 octaves)",
        "lfosync" => "Lock LFO rate to project tempo divisions",
        "lforetrig" => "Reset LFO phase on each incoming note",
        "wheellfo" => "Scale LFO modulation depth with the Mod wheel",
        "spread" => "Unison stereo width across voices",
        "panrandom" => "Random per-note stereo pan offset",
        "voicemode" => {
            "Poly: 16 voices in Repitch, four in Stretch and Sync · Mono: one at a time · \
             Choke: a new note cuts the ringing ones"
        }
        "glide" => {
            "Slide from the last note in Repitch with Slice off. In Mono, notes slide without \
             retriggering."
        }
        "pedal" => "Hold released notes while Sustain pedal (CC64) is down",
        "output" => "The level after everything",
        "velamount" => "How much velocity sets the level",
        _ => return None,
    })
}

/// The hover text of a Sampler setting that is no parameter, by its label on the card.
pub(in crate::devices_editor) fn setting(label: &str) -> Option<&'static str> {
    Some(match label {
        "Playback" => {
            "Playback engine: Repitch changes speed with pitch · Stretch keeps duration · Sync \
             follows project tempo"
        }
        "Polyphony" => {
            "Maximum simultaneous polyphonic voices (1–16 in Repitch, up to 4 in Stretch/Sync)"
        }
        "Source BPM" => "Source tempo in BPM — drag or click to edit",
        "Warp algorithm" => {
            "Time-stretch algorithm: Complex · Complex Pro (formants) · Beats · Tones · Texture"
        }
        "Formant" => "Formant shift in Complex Pro mode (±12 semitones)",
        "Slice policy" => {
            "Trigger plays each slice to its end · Gate stops on note-off · Thru continues \
             through later markers to End"
        }
        "Slice loop" => "Loop mode for individual slices: Off · Forward · Ping-pong",
        "Fade in" => "De-click fade-in at the start of each voice or slice (0–500 ms)",
        "Fade out" => "De-click fade-out at the end of each voice or slice (0–500 ms)",
        "First MIDI note" => {
            "First slice MIDI note — drag or type to transpose the slice key range"
        }
        "Slice" => "Slice the active sample region into up to 64 MIDI-triggered regions",
        "Beat division" => "Beat division relative to a bar (1/16 = sixteenth note)",
        "Snap to zero" => "Move Start, End and the loop to the nearest zero crossing — no clicks",
        "Trim silence" => "Move Start and End to where the sound begins and fades out (−48 dB)",
        "Create MIDI clip" => {
            "Create a MIDI clip playing the slices in order at their original beats"
        }
        "Slice to Drum Rack" => {
            "Split slices into a new Drum Rack track and create an ordered MIDI clip"
        }
        "Detect BPM" => "Detect source BPM from transients",
        "÷2" => "Halve the source BPM",
        "×2" => "Double the source BPM",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_explained_parameter_exists() {
        for (kind, count) in [
            (sampler::KIND, 31),
            (physical::KIND, 6),
            (bass::KIND, 1),
            (grain::KIND, 2),
        ] {
            let registration = ndms_instruments::REGISTRATIONS
                .iter()
                .find(|entry| entry.kind == kind)
                .unwrap();
            let ids = registration.parameters.iter().map(|p| p.id);
            let found: Vec<_> = ids.filter(|id| parameter(kind, id).is_some()).collect();
            assert_eq!(found.len(), count, "{kind}: {found:?}");
        }
    }
}
