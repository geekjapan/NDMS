// SPDX-License-Identifier: AGPL-3.0-only

//! Nota ea4778c2 leaves the transport and the Session slots alone when an output device opens
//! again (io/AudioSessionManager.cpp 60-143). A graph prepared for the new device goes on from
//! the one that the closed device played.

use ndms_engine::{Renderer, SessionTransition};
use ndms_project::ProjectDocument;
use serde_json::json;

const SOURCE_RATE: u32 = 48_000;
const BLOCK: usize = 96;
/// Where the first device closes, inside the second pass of the slot. The second place is between
/// two frames at 44.1 kHz.
const CLOSES: [usize; 2] = [300 * BLOCK, 301 * BLOCK];

/// Track 0 loops one beat of a slow sine from a slot. Track 1 is a synth with a slot to launch.
fn project() -> (tempfile::TempDir, ProjectDocument) {
    let folder = tempfile::tempdir().unwrap();
    let frames = (0..SOURCE_RATE / 2)
        .map(|frame| [(frame as f32 * 0.01).sin() * 0.5; 2])
        .collect();
    ndms_media::Audio {
        sample_rate: SOURCE_RATE,
        frames,
    }
    .write_wav(&folder.path().join("loop.wav"))
    .unwrap();
    let document = ProjectDocument::new()
        .with_asset_roots(&[folder.path().to_owned()])
        .unwrap()
        .with_manifest(json!({
            "formatVersion": 39, "sceneCount": 2, "transport": {"bpm": 120},
            "session": {"launchQuant": 4},
            "tracks": [
                {"type": 0, "sessionSlots": [{"scene": 0, "lengthBeats": 1, "loop": true,
                    "audio": {"sample": "loop.wav", "lengthFrames": SOURCE_RATE / 2}}]},
                {"type": 1, "sessionSlots": [{"scene": 1, "lengthBeats": 1, "loop": true,
                    "notes": [{"pitch": 60, "start": 0, "length": 0.5}]}]}
            ]
        }))
        .unwrap();
    (folder, document)
}

/// Launch the slots and play up to `beat`. The second one waits for beat 4.
fn started(document: &ProjectDocument, rate: u32, beat: f64) -> Renderer {
    let mut renderer = Renderer::prepare(document, rate).unwrap();
    renderer.queue_slot_with_arrangement(0, 0, true).unwrap();
    let mut left = (beat * f64::from(rate) / 2.0) as usize;
    let mut block = [[0.0; 2]; BLOCK];
    renderer.process(&mut block[..0]);
    while left != 0 {
        let count = left.min(BLOCK);
        renderer.process(&mut block[..count]);
        left -= count;
        if renderer.pending_slot(1).is_none() && renderer.active_slot(1).is_none() {
            renderer.queue_slot(1, 1).unwrap();
        }
    }
    renderer
}

fn play(renderer: &mut Renderer, beats: f64) -> (Vec<[f32; 2]>, Vec<SessionTransition>) {
    let mut pcm = vec![[0.0; 2]; (beats * renderer.sample_rate() / 2.0) as usize];
    let mut changes = Vec::new();
    for block in pcm.chunks_mut(BLOCK) {
        renderer.process_with_session_changes(block, |change| changes.push(change));
    }
    (pcm, changes)
}

#[test]
fn a_reopened_device_plays_on_with_the_slots_and_launches_of_the_closed_one() {
    let (_folder, document) = project();
    for (rate, close) in [48_000, 96_000, 44_100]
        .into_iter()
        .flat_map(|rate| CLOSES.map(|close| (rate, close)))
    {
        let beat = close as f64 * 2.0 / f64::from(SOURCE_RATE);
        let mut closed = started(&document, SOURCE_RATE, beat);
        assert_eq!(closed.active_slot(0), Some(0), "{rate}");
        assert_eq!(closed.pending_slot(1), Some(1), "{rate}");
        let mut reopened = Renderer::prepare(&document, rate).unwrap();
        reopened.resume_from(&mut closed);
        assert_eq!(reopened.active_slot(0), Some(0), "{rate}");
        assert_eq!(reopened.pending_slot(1), Some(1), "{rate}");
        assert!((reopened.session_beat() - beat).abs() < 1e-9, "{rate}");

        // It sounds like a device that played at this rate from the start, unless its frames lie
        // between those of that device.
        let whole = (beat * f64::from(rate) / 2.0).fract() == 0.0;
        let mut steady = started(&document, rate, beat);
        let (actual, changes) = play(&mut reopened, 4.0);
        let (expected, steady_changes) = play(&mut steady, 4.0);
        let launch = |changes: &[SessionTransition]| {
            (changes.iter())
                .find(|change| change.track == 1 && change.started)
                .map(|change| change.frame)
        };
        assert_eq!(launch(&changes), Some(u64::from(rate) * 2), "{rate}");
        assert_eq!(launch(&steady_changes), launch(&changes), "{rate}");
        // A voice that starts inside its sample fades in.
        let settled = rate as usize / 50;
        let tolerance = if rate == 44_100 { 1e-2 } else { 0.0 };
        for (frame, (actual, expected)) in actual.iter().zip(&expected).enumerate().skip(settled) {
            assert!(
                !whole || (actual[0] - expected[0]).abs() <= tolerance,
                "{rate}: frame {frame} {actual:?} {expected:?}"
            );
        }
    }
}

#[test]
fn a_reopened_device_plays_on_in_an_arrangement_without_slots() {
    let (_folder, document) = project();
    let mut closed = Renderer::prepare(&document, SOURCE_RATE).unwrap();
    closed.seek(12_345);
    closed.process(&mut [[0.0; 2]; BLOCK]);
    let mut reopened = Renderer::prepare(&document, 96_000).unwrap();
    reopened.resume_from(&mut closed);
    assert_eq!(reopened.position(), 2 * (12_345 + BLOCK as u64));
    assert_eq!(reopened.active_slot(0), None);
    let mut twice = Renderer::prepare(&document, 48_000).unwrap();
    twice.resume_from(&mut reopened);
    assert_eq!(twice.position(), 12_345 + BLOCK as u64);

    // 160 frames are 147 at this rate, so the playhead lands on every fraction of a sample.
    let mut reopened = Renderer::prepare(&document, 44_100).unwrap();
    for frame in 12_345..12_345 + 160 {
        closed.seek(frame);
        reopened.resume_from(&mut closed);
        let position = (frame as f64 * 44_100.0 / 48_000.0).round() as u64;
        assert_eq!(reopened.position(), position);
        let beat = reopened.session_beat();
        assert!(
            (beat - frame as f64 / 24_000.0).abs() < 1e-9,
            "{frame}: {beat}"
        );
    }
}
