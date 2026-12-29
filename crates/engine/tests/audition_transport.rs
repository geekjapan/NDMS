// SPDX-License-Identifier: AGPL-3.0-only
// AuditionRig::render at ea4778c2 (io/Audition.cpp 270-300): a phrase that does not roll reports
// a stopped transport to the instrument, while MIDI effects and devices always see it running.

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use serde_json::{Value, json};

const RATE: u32 = 48_000;
const BLOCK: usize = 256;

fn song(track: Value) -> ProjectDocument {
    ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"transport":{"bpm":120},"tracks":[track]}))
        .unwrap()
}

/// Peak of each half beat over two bars.
fn peaks(doc: &ProjectDocument, rolling: bool) -> Vec<f32> {
    let mut renderer = Renderer::prepare_audition(doc, RATE, rolling).unwrap();
    let mut frames = vec![[0.0; 2]; RATE as usize * 4];
    for block in frames.chunks_mut(BLOCK) {
        renderer.process_offline(block).unwrap();
    }
    frames
        .chunks(RATE as usize / 4)
        .map(|half| {
            half.iter()
                .flatten()
                .fold(0.0_f32, |peak, v| peak.max(v.abs()))
        })
        .collect()
}

#[test]
fn a_rolling_phrase_runs_the_instrument_pattern_and_a_resting_one_only_plays_its_notes() {
    let doc = song(json!({"type":1,"instrument":{"kind":12},"midiClips":[
        {"startBeat":0,"lengthBeats":8,"notes":[
            {"pitch":36,"velocity":0.9,"start":0,"length":0.25}]}]}));
    let rolling = peaks(&doc, true);
    let resting = peaks(&doc, false);
    assert!(resting[0] > 0.01, "{resting:?}");
    assert!(
        resting[8..].iter().all(|&peak| peak < 1e-4),
        "Rhythm added its own pattern: {resting:?}"
    );
    assert!(
        rolling[8..].iter().any(|&peak| peak > 0.01),
        "Rhythm did not play its pattern: {rolling:?}"
    );
}

#[test]
fn midi_effects_keep_running_while_the_instrument_hears_a_stopped_transport() {
    // A held key through the arpeggiator still becomes a run of separate notes.
    let params = ndms_midi_effects::parameter_values(&json!({"kind":0})).unwrap();
    let doc = song(json!({"type":1,"instrument":{"kind":0},
        "midiEffects":[{"kind":0,"params":params}],
        "midiClips":[{"startBeat":0,"lengthBeats":8,"notes":[
            {"pitch":60,"velocity":0.8,"start":0,"length":7.5}]}]}));
    let direct = song(json!({"type":1,"instrument":{"kind":0},
        "midiClips":[{"startBeat":0,"lengthBeats":8,"notes":[
            {"pitch":60,"velocity":0.8,"start":0,"length":7.5}]}]}));
    let mut arp = vec![[0.0; 2]; RATE as usize];
    let mut held = arp.clone();
    for (doc, frames) in [(&doc, &mut arp), (&direct, &mut held)] {
        let mut renderer = Renderer::prepare_audition(doc, RATE, false).unwrap();
        for block in frames.chunks_mut(BLOCK) {
            renderer.process_offline(block).unwrap();
        }
        assert!(frames.iter().flatten().any(|v| v.abs() > 0.01));
    }
    assert!(arp != held);
}
