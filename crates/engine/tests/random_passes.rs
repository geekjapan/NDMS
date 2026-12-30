// SPDX-License-Identifier: AGPL-3.0-only
// The pinned engine resets a track's MIDI effects when playback stops and on a seek while it
// rolls (RenderBlockLoop.cpp:429-445). A seek on a stopped transport resets nothing, so it does
// not start another Random pass.

use ndms_engine::Renderer;
use ndms_project::ProjectDocument;
use serde_json::json;

const BLOCK: usize = 256;

fn renderer() -> Renderer {
    let mut params = ndms_midi_effects::parameter_values(&json!({"kind":5})).unwrap();
    params[0] = 1.0;
    params[1] = 12.0;
    let notes: Vec<_> = (0..4)
        .map(|i| json!({"pitch":60 + i,"velocity":0.8,"start":f64::from(i) * 0.25,"length":0.2}))
        .collect();
    let doc = ProjectDocument::new()
        .with_manifest(
            json!({"formatVersion":39,"transport":{"bpm":120},"tracks":[{
            "type":1,"instrument":{"kind":0},
            "midiEffects":[{"kind":5,"params":params}],
            "devices":[{"builtinKind":20}],
            "midiClips":[{"startBeat":0,"lengthBeats":4,"notes":notes}]}]}),
        )
        .unwrap();
    Renderer::prepare(&doc, 48_000).unwrap()
}

fn roll(renderer: &mut Renderer) -> Vec<[f32; 2]> {
    let mut frames = vec![[0.0; 2]; BLOCK * 100];
    for block in frames.chunks_mut(BLOCK) {
        renderer.process(block);
    }
    frames
}

#[test]
fn a_seek_after_stopped_blocks_starts_no_random_pass() {
    let mut passes = Vec::new();
    // A stop, the blocks of a ringing effect, and the seeks before the next roll.
    for (blocks, seeks) in [(0, 0), (0, 2), (3, 1), (3, 3)] {
        let mut renderer = renderer();
        let mut rolls = vec![roll(&mut renderer)];
        for _ in 0..2 {
            renderer.stop_with_session_changes(0, |_| {});
            for seek in 0..seeks.max(1) {
                for _ in 0..blocks {
                    // The first seek ends the tail.
                    assert_eq!(renderer.has_live_preview(), seek == 0);
                    renderer.process_live_preview(&mut [[0.0; 2]; BLOCK], None);
                }
                if seeks > 0 {
                    renderer.seek_with_session_changes(0, |_| {});
                }
            }
            // Compare the notes, not what is left of an effect.
            renderer.seek_for_graph_install(0);
            rolls.push(roll(&mut renderer));
        }
        assert!(rolls[0] != rolls[1] && rolls[1] != rolls[2]);
        passes.push(rolls);
    }
    for rolls in &passes[1..] {
        assert!(*rolls == passes[0], "a stopped seek counted a pass");
    }
}
