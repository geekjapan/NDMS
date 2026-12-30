// SPDX-License-Identifier: AGPL-3.0-only
// The L/R view follows Nota ClipStereoWave.cs and StereoWaveforms.cs at ea4778c2.

use super::*;
use std::time::{Duration, Instant};

const STEREO: &str = "samples/stereo.wav";
const MONO: &str = "samples/mono.wav";

/// One stereo clip with a loud left and a soft right channel, and one mono clip.
fn project(root: &std::path::Path) -> ProjectSession {
    std::fs::create_dir_all(root.join("samples")).unwrap();
    let audio = ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.75, -0.25]; 96_000],
    };
    for (name, channels) in [(STEREO, 2), (MONO, 1)] {
        audio
            .write_wav_with_channels(&root.join(name), channels)
            .unwrap();
    }
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["tracks"] = json!([{"type":0,"audioClips":[
        {"sample":STEREO,"startBeat":0,"lengthFrames":96_000},
        {"sample":MONO,"startBeat":4,"lengthFrames":96_000}
    ]}]);
    std::fs::write(root.join("project.json"), manifest.to_string()).unwrap();
    ProjectSession::new(ProjectDocument::open(root).unwrap())
}

fn load(session: &ProjectSession, ctx: &Context, streaming: bool) -> Assets {
    let mut assets = Assets::load_with_streaming(session.document(), ctx, streaming);
    let deadline = Instant::now() + Duration::from_secs(10);
    while [STEREO, MONO]
        .iter()
        .any(|name| !assets.waveforms.contains_key(*name))
    {
        assert!(Instant::now() < deadline, "waveforms did not load");
        assets.poll();
        std::thread::sleep(Duration::from_millis(2));
    }
    assets
}

/// The painted peaks: each drawing's clip rectangle with its reach above and below its middle.
fn traces(output: &FullOutput, ink: Color32) -> Vec<(Rect, [f32; 2])> {
    let ink = ink.gamma_multiply(140.0 / 255.0);
    output
        .shapes
        .iter()
        .filter_map(|shape| {
            let Shape::Mesh(mesh) = &shape.shape else {
                return None;
            };
            let mid = shape.clip_rect.center().y;
            let reach = mesh
                .vertices
                .iter()
                .filter(|vertex| vertex.color == ink)
                .map(|vertex| mid - vertex.pos.y);
            let up = reach.clone().max_by(f32::total_cmp)?;
            let down = reach.min_by(f32::total_cmp)?;
            Some((shape.clip_rect, [up, down]))
        })
        .collect()
}

#[test]
fn split_channels_puts_left_above_right_for_stereo_clips_and_is_remembered() {
    for streaming in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let session = project(temp.path());
        let mut view = EnvelopeView::new();
        view.assets = load(&session, &view.ctx, streaming);
        let ink = track_color(Song::read(&session, &view.assets).tracks[0].color);

        // AudioClipSplitChannels starts off (ClipPanelPrefs.cs:25), so both channels share one shape.
        let (together, _) = view.draw(&session, 0, 0., vec![]);
        let area = traces(&together, ink);
        let [(whole, [up, down])] = area.as_slice() else {
            panic!("{area:?}")
        };
        let amp = whole.height() / 2. - 1.;
        assert!((up - 0.75 * amp).abs() < 1., "{up} of {amp}");
        assert!((down + 0.25 * amp).abs() < 1., "{down} of {amp}");

        let (_, edits) = view.click(&session, 0, 0., &together, "L/R");
        assert!(edits.is_empty() && !session.can_undo());
        let (split, _) = view.draw(&session, 0, 0., vec![]);
        let area = traces(&split, ink);
        let [
            (left, [left_up, left_down]),
            (right, [right_up, right_down]),
        ] = area.as_slice()
        else {
            panic!("{area:?}")
        };
        // StereoWaveforms.SplitRects leaves 2 px between two equal halves.
        assert_eq!(left.min, whole.min);
        assert_eq!(right.max, whole.max);
        assert!((right.top() - left.bottom() - 2.).abs() < 0.01);
        assert!((left.height() - right.height()).abs() < 0.01);
        let amp = left.height() / 2. - 1.;
        // Each half shows its own constant level, so no trace reaches the other channel's.
        for (level, reach) in [
            (0.75, [left_up, left_down]),
            (-0.25, [right_up, right_down]),
        ] {
            for edge in reach {
                assert!((edge - level * amp).abs() < 1., "{area:?}");
            }
        }

        // A mono file has nothing to split. Its clip hides the switch and keeps one shape.
        let (mono, _) = view.draw(&session, 1, 0., vec![]);
        assert_eq!(traces(&mono, ink).len(), 1);
        assert!(!shows(&mono, "L/R"));

        // The choice is a saved preference for every audio clip.
        let saved = serde_json::to_value(view.editor.clip_panel).unwrap();
        let mut reopened = EnvelopeView::new();
        reopened.assets = load(&session, &reopened.ctx, streaming);
        reopened.editor.clip_panel = serde_json::from_value(saved).unwrap();
        let (again, _) = reopened.draw(&session, 0, 0., vec![]);
        assert_eq!(traces(&again, ink).len(), 2);
        let (_, edits) = reopened.click(&session, 0, 0., &again, "L/R");
        assert!(edits.is_empty());
        let (together, _) = reopened.draw(&session, 0, 0., vec![]);
        assert_eq!(traces(&together, ink).len(), 1);
    }
}

fn shows(output: &FullOutput, label: &str) -> bool {
    output
        .shapes
        .iter()
        .any(|shape| matches!(&shape.shape, Shape::Text(text) if text.galley.text() == label))
}
