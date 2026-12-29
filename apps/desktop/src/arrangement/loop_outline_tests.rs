// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

fn render(
    zoom: f64,
    first: f64,
    period: f64,
    phase: f64,
    length: f64,
    height: f32,
) -> (FullOutput, Rect) {
    let mut ui = Harness::new(zoom);
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["transport"] = json!({"bpm":120});
    let region = json!({"begin":1.0,"end":1.0+period,"offset":phase,"duration":length});
    manifest["tracks"] = json!([
        {"type":1,"name":"Lead","midiClips":[{"name":"Repeated","startBeat":1,"lengthBeats":length,"loop":region}]},
        {"type":0,"name":"Audio","audioClips":[{"name":"Signal","startBeat":1,"lengthFrames":48000,"loop":region}]}
    ]);
    let mut workspace = Workspace::new(doc.with_manifest(manifest).unwrap(), &ui.ctx, false);
    let arr = &mut workspace.arrangement;
    arr.initial_view = false;
    arr.pixels_per_beat = zoom;
    arr.first_beat = first;
    arr.sizing
        .set_heights(&[workspace.song.tracks[0].id], height);
    ui.app.workspace = Some(workspace);
    let output = ui.frame(vec![]);
    let lane = bounds(control(&output, "Lead arrangement lane").1);
    (output, lane)
}

fn seams(output: &FullOutput, clip: Rect) -> Vec<(f32, f32)> {
    output
        .shapes
        .iter()
        .filter_map(|shape| {
            let Shape::LineSegment {
                points: [top, bottom],
                stroke,
            } = &shape.shape
            else {
                return None;
            };
            (top.x == bottom.x
                && clip.contains(*top)
                && clip.contains(*bottom)
                && (top.y - clip.top() - (clip.bottom() - bottom.y)).abs() < 0.01
                && stroke.color.a() < 100
                && bottom.y > top.y)
                .then_some((top.x, top.y - clip.top()))
        })
        .collect()
}

#[test]
fn loop_seams_follow_phase_and_partial_audio_and_midi_ends() {
    let (frame, lane) = render(48., 0., 2., -0.5, 4.67, 72.);
    for label in ["Repeated", "Signal"] {
        let clip = bounds(control(&frame, label).1);
        let actual = seams(&frame, clip);
        assert_eq!(actual.len(), 3, "{label} {actual:?}");
        let x = actual[1].0;
        for (y, sign) in [(clip.top(), 1.), (clip.bottom(), -1.)] {
            for side in [-1., 1.] {
                assert!(
                    paints(&frame, |shape, _| {
                        let Shape::Path(path) = shape else {
                            return false;
                        };
                        path.fill != Color32::TRANSPARENT
                            && path
                                .points
                                .iter()
                                .any(|p| p.distance(pos2(x, y + sign * 6.)) < 0.01)
                            && path
                                .points
                                .iter()
                                .any(|p| p.distance(pos2(x + side * 6., y)) < 0.01)
                    }),
                    "missing curved corner at {x}, {y}"
                );
            }
        }
        for ((x, r), (beat, radius)) in actual.into_iter().zip([(1.5, 6.), (3.5, 6.), (5.5, 2.16)])
        {
            assert!((x - lane.left() - beat * 48.).abs() < 0.01);
            assert!((r - radius).abs() < 0.01, "{label} {r}");
        }
    }
}

#[test]
fn loop_seams_use_the_tempo_axis_on_both_sides_of_a_step() {
    let mut ui = Harness::new(48.);
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["master"] = json!({"automation":[{"target":6,"points":[
        {"beat":0,"value":120},{"beat":1,"value":120},{"beat":1,"value":240}
    ]}]});
    manifest["tracks"] = json!([{"type":1,"midiClips":[{"name":"Step","startBeat":0,
        "lengthBeats":4,"loop":{"begin":0,"end":0.25,"offset":0}}]}]);
    let mut ws = Workspace::new(doc.with_manifest(manifest).unwrap(), &ui.ctx, false);
    ws.arrangement.pixels_per_beat = 48.;
    ui.app.workspace = Some(ws);
    let frame = ui.frame(vec![]);
    let clip = bounds(control(&frame, "Step").1);
    let joints = seams(&frame, clip);
    assert!(joints.contains(&(clip.left() + 36., 6.)));
    assert!(joints.contains(&(clip.left() + 48., 3.)));
    assert!(joints.contains(&(clip.left() + 54., 3.)));
}

#[test]
fn loop_seams_skip_crowded_edges_and_subpixel_repeats_at_low_zoom() {
    for (period, phase, length) in [(1., 0., 1.), (1., 0., 1.1), (0.1, 0., 80.), (4., 3.95, 2.)] {
        let (frame, _) = render(6., 0., period, phase, length, 72.);
        assert!(seams(&frame, bounds(control(&frame, "Repeated").1)).is_empty());
    }
    let (frame, lane) = render(6., 0., 1., 0., 4., 30.);
    let clip = bounds(control(&frame, "Repeated").1);
    assert_eq!(seams(&frame, clip), [(lane.left() + 18., 3.)]);
}

#[test]
fn scrolling_a_long_loop_draws_only_the_visible_notches() {
    let (frame, lane) = render(48., 8001.25, 1., 0.25, 10000., 72.);
    let clip = bounds(control(&frame, "Repeated").1);
    let joints = seams(&frame, clip);
    assert_eq!(joints.first(), Some(&(lane.left() + 24., 6.)));
    assert!(joints.len() > 5);
    assert!(joints.last().unwrap().0 <= lane.right() + 12.);
    assert!(joints.windows(2).all(|w| w[1].0 - w[0].0 == 48.));
}
