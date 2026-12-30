// SPDX-License-Identifier: AGPL-3.0-only
// Expected behaviour: Nota ArrangementView.LaneControl.cs:651 at the pinned release.

use super::*;

fn project() -> Harness {
    let mut ui = Harness::with_tracks(json!([
        {"type":1, "name":"Lead", "midiClips":[
            {"name":"One", "startBeat":1, "lengthBeats":4, "notes":[]}]},
        {"type":1, "name":"Other"}
    ]));
    ui.app.show_mixer = false;
    ui
}

fn lane(ui: &mut Harness) -> Rect {
    bounds(control(&ui.frame(vec![]), "Lead arrangement lane").1)
}

fn first_beat(ui: &Harness) -> f64 {
    ui.workspace().arrangement.first_beat
}

fn hold(ui: &mut Harness, from: Pos2, to: Pos2, frames: usize) {
    ui.frame(vec![Event::PointerMoved(from), pointer(from, true)]);
    ui.frame(vec![Event::PointerMoved(to)]);
    for _ in 0..frames {
        ui.frame(vec![]);
    }
}

#[test]
fn f0170_a_clip_held_at_the_edge_scrolls_the_timeline_and_lands_there() {
    let mut ui = project();
    let row = lane(&mut ui);
    let clip = bounds(control(&ui.frame(vec![]), "One").1);
    let before = ui.manifest().clone();
    let from = clip.center();
    let edge = pos2(row.right() - 20., from.y);
    hold(&mut ui, from, edge, 6);
    // Half way into the 40 points it moves a beat on every frame.
    let scrolled = first_beat(&ui);
    assert!((6. ..=8.).contains(&scrolled), "{scrolled}");
    // Away from the edge it stops, and the clip is still in hand.
    let middle = row.center();
    ui.frame(vec![Event::PointerMoved(middle)]);
    let still = first_beat(&ui);
    ui.frame(vec![]);
    assert_eq!(first_beat(&ui), still);
    ui.frame(vec![pointer(middle, false)]);
    let start = ui.manifest()["tracks"][0]["midiClips"][0]["startBeat"]
        .as_f64()
        .unwrap();
    let wanted = still + f64::from(middle.x - row.left() - (from.x - clip.left())) / 48.;
    assert!((start - wanted).abs() <= 0.5, "{start} {wanted}");
    ui.history_and_save(&before);

    // The left edge scrolls back as far as the start.
    let clip = bounds(control(&ui.frame(vec![]), "One").1);
    let from = clip.center();
    let home = pos2(row.left() + 5., from.y);
    hold(&mut ui, from, home, 12);
    assert_eq!(first_beat(&ui), 0.);
    ui.frame(vec![pointer(home, false)]);
}

#[test]
fn f0170_a_trim_goes_on_after_its_clip_has_scrolled_out_of_view() {
    let mut ui = project();
    let row = lane(&mut ui);
    let clip = bounds(control(&ui.frame(vec![]), "One").1);
    let from = pos2(clip.right() - 3., clip.top() + 6.);
    let edge = pos2(row.right() - 1., from.y);
    hold(&mut ui, from, edge, 10);
    let left = first_beat(&ui);
    assert!(left > 5., "the clip's authored end is out of view: {left}");
    ui.frame(vec![pointer(edge, false)]);
    let clip = &ui.manifest()["tracks"][0]["midiClips"][0];
    let end = clip["startBeat"].as_f64().unwrap() + clip["lengthBeats"].as_f64().unwrap();
    let wanted = left + f64::from(row.width()) / 48.;
    assert!((end - wanted).abs() <= 1., "{end} {wanted}");
    assert_eq!(clip["startBeat"], 1);
}

#[test]
fn f0170_empty_lanes_and_marquees_do_not_scroll_at_the_edge() {
    let mut ui = project();
    let row = lane(&mut ui);
    let from = row.center();
    hold(&mut ui, from, pos2(row.right() - 5., from.y), 5);
    assert_eq!(first_beat(&ui), 0.);
}

#[test]
fn f0170_a_folded_group_counts_the_tracks_it_hides() {
    let mut ui = Harness::with_tracks(json!([
        {"type":3, "name":"A group with a rather long name for its header"},
        {"type":0, "name":"One", "groupId":0},
        {"type":3, "name":"Inner", "groupId":0},
        {"type":1, "name":"Two", "groupId":2},
        {"type":1, "name":"Three", "groupId":2},
        {"type":0, "name":"Outside"}
    ]));
    let counts = |frame: &FullOutput| {
        paints(frame, |shape, clip| {
            matches!(shape, Shape::Text(text) if text.galley.text() == "· 3"
                && clip.contains_rect(text.visual_bounding_rect()))
        })
    };
    assert!(!counts(&ui.frame(vec![])));
    let workspace = ui.app.workspace.as_mut().unwrap();
    let group = workspace.song.tracks[0].id;
    workspace.arrangement.toggle_group(group);
    assert!(counts(&ui.frame(vec![])));
}
