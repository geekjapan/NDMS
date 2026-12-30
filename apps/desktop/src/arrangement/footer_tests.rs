// SPDX-License-Identifier: AGPL-3.0-only
// Expected behaviour: Nota ArrangementView.cs:223 (the footer under the track list), 2310 and
// 3332 (its cap) and 3452 (the Master card) at the pinned release.

use super::*;
use ndms_remote::Fader;

fn project(regular: usize, returns: usize) -> Harness {
    let mut tracks: Vec<Value> = (0..regular)
        .map(|i| json!({"type":0, "name":format!("Audio {i}")}))
        .collect();
    tracks.extend(
        (0..returns).map(|i| json!({"type":2, "name":format!("Return {i}"), "returnIndex":i})),
    );
    let mut ui = Harness::with_tracks(Value::Array(tracks));
    let mut data = ui.manifest().clone();
    data["master"] = json!({"automation":[{"target":6, "points":[{"beat":0, "value":120}]}]});
    let doc = ProjectDocument::new().with_manifest(data).unwrap();
    ui.app.replace(doc, &ui.ctx);
    let arrangement = &mut ui.app.workspace.as_mut().unwrap().arrangement;
    arrangement.pixels_per_beat = 48.;
    // The Master lane marks where its row is.
    arrangement.automation.toggle(None);
    ui.app.show_mixer = false;
    ui
}

fn node(frame: &FullOutput, name: &str) -> Option<Rect> {
    frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(name) && node.bounds().is_some())
        .map(|(_, node)| bounds(node))
}

fn lane(frame: &FullOutput, name: &str) -> Option<Rect> {
    node(frame, &format!("{name} arrangement lane"))
}

fn wheel(ui: &mut Harness, at: Pos2, delta: f32) -> FullOutput {
    ui.frame(vec![
        Event::PointerMoved(at),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0., delta),
            modifiers: Modifiers::NONE,
        },
    ]);
    for _ in 0..30 {
        ui.frame(vec![]);
    }
    ui.frame(vec![])
}

fn master(frame: &FullOutput) -> Rect {
    node(frame, "Master tempo automation lane").expect("Master lane")
}

#[test]
fn f0170_returns_stay_above_master_while_the_tracks_scroll() {
    let mut ui = project(20, 2);
    let first = ui.frame(vec![]);
    let bottom = master(&first);
    let rows = [0, 1].map(|i| lane(&first, &format!("Return {i}")).expect("a Return in view"));
    assert_eq!(rows[0].bottom(), rows[1].top());
    assert_eq!(rows[1].bottom(), bottom.top());

    let over_tracks = lane(&first, "Audio 1").unwrap().center();
    let scrolled = wheel(&mut ui, over_tracks, -400.);
    assert!(
        lane(&scrolled, "Audio 1").is_none_or(|row| row.top() < over_tracks.y - 100.),
        "the tracks scroll"
    );
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(lane(&scrolled, &format!("Return {i}")), Some(*row));
    }
    assert_eq!(master(&scrolled), bottom);

    // The last track can still be scrolled clear of the pinned rows.
    let end = wheel(&mut ui, over_tracks, -5000.);
    let last = lane(&end, "Audio 19").expect("the last track");
    assert!(last.bottom() <= rows[0].top() + 0.5, "{last:?} {rows:?}");
}

#[test]
fn f0170_many_returns_take_half_of_the_height_and_scroll_with_master() {
    // One pane holds the Returns and Master (ArrangementView.cs:479, 3331-3336).
    let bottom = master(&project(3, 1).frame(vec![])).bottom();
    let mut ui = project(3, 12);
    // Keep 72 px rows here so 12 Returns plus Master exceed half the pane height and overflow.
    let ws = ui.app.workspace.as_mut().unwrap();
    ws.arrangement.sizing.set_all_heights(&ws.song, 72.);
    let first = ui.frame(vec![]);
    let track = lane(&first, "Audio 0").unwrap();
    let ruler = node(&first, "Seek using time ruler").unwrap();
    let top = lane(&first, "Return 0").unwrap().top();
    let half = ((bottom - ruler.bottom()) * 0.5).floor();
    assert!((bottom - top - half).abs() <= 1., "{top} {bottom} {half}");
    assert!(
        lane(&first, "Return 11").is_none() && master(&first).top() >= bottom,
        "below the footer's end"
    );

    let at = lane(&first, "Return 0").unwrap().center();
    let end = wheel(&mut ui, at, -5000.);
    let row = master(&end);
    let last = lane(&end, "Return 11").expect("scrolled to the last Return");
    assert!((row.bottom() - bottom).abs() < 1., "{row:?} {bottom}");
    assert!((last.bottom() - row.top()).abs() < 1., "{last:?} {row:?}");
    assert_eq!(lane(&end, "Audio 0"), Some(track), "the tracks stay");

    // The tempo curve is still edited there, and a drag on it does not scroll the pane.
    let before = ui.manifest().clone();
    let at = pos2(row.left() + 4. * 48., row.center().y);
    for _ in 0..2 {
        ui.frame(vec![Event::PointerMoved(at), pointer(at, true)]);
        ui.frame(vec![pointer(at, false)]);
    }
    let points = |ui: &Harness| {
        crate::song::array(&ui.manifest()["master"]["automation"][0]["points"]).len()
    };
    assert_eq!(points(&ui), 2);
    ui.frame(vec![pointer(at, true)]);
    ui.frame(vec![Event::PointerMoved(at + vec2(40., -12.))]);
    let held = ui.frame(vec![Event::PointerMoved(at + vec2(80., -18.))]);
    assert_eq!(master(&held), row);
    ui.frame(vec![pointer(at + vec2(80., -18.), false)]);
    assert_eq!(points(&ui), 2);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    ui.history_and_save(&before);
}

#[test]
fn f0170_clips_and_marquees_do_not_reach_the_returns() {
    let mut ui = Harness::with_tracks(json!([
        {"type":1, "name":"Lead", "midiClips":[
            {"name":"One", "startBeat":1, "lengthBeats":2, "notes":[]}]},
        {"type":2, "name":"Room", "returnIndex":0}
    ]));
    ui.app.show_mixer = false;
    let before = ui.manifest().clone();
    let first = ui.frame(vec![]);
    let from = bounds(control(&first, "One").1).center();
    let room = lane(&first, "Room").unwrap();
    ui.drag_selection(from, pos2(from.x, room.center().y), Modifiers::NONE);
    ui.frame(vec![]);
    let clips = |track: &Value| crate::song::array(&track["midiClips"]).len();
    let tracks = crate::song::array(&ui.manifest()["tracks"]);
    assert_eq!(tracks.len(), before["tracks"].as_array().unwrap().len());
    assert_eq!(clips(&tracks[1]), 0, "a Return holds no clip");
    assert_eq!(clips(&tracks[0]), 1);
    // Selecting a Return by its header still works from the footer.
    let header = node(&ui.frame(vec![]), "Room").unwrap();
    let at = pos2(header.left() + 90., header.top() + 14.);
    ui.frame(vec![Event::PointerMoved(at), pointer(at, true)]);
    ui.frame(vec![pointer(at, false)]);
    let selected = ui.workspace().arrangement.selection.unwrap().track;
    assert_eq!(selected, ui.workspace().song.tracks[1].id);
}

#[test]
fn f0170_master_row_shows_its_level_and_meter_at_every_height() {
    let mut ui = project(1, 1);
    for height in [30., 54., 72., 128.] {
        ui.app
            .workspace
            .as_mut()
            .unwrap()
            .arrangement
            .sizing
            .set_master_height(height);
        let frame = ui.frame(vec![]);
        let row = master(&frame);
        assert_eq!(row.height(), height);
        let volume = node(&frame, "Arrangement volume Master")
            .unwrap_or_else(|| panic!("no Master volume at {height}"));
        let meter = node(&frame, "Reset Arrangement Master meter peak hold").unwrap();
        let header = Rect::from_x_y_ranges(0.0..=row.left(), row.y_range());
        for part in [volume, meter] {
            assert!(header.contains_rect(part), "{height}: {part:?} {header:?}");
        }
        assert!(volume.right() <= meter.left());
    }
}

#[test]
fn f0170_master_volume_in_the_footer_sounds_while_dragged_and_writes_once() {
    let mut ui = project(1, 0);
    let before = ui.manifest().clone();
    let stamp = ui.workspace().session.stamp();
    let bar = node(&ui.frame(vec![]), "Arrangement volume Master").unwrap();
    let from = bar.center();
    ui.frame(vec![Event::PointerMoved(from), pointer(from, true)]);
    let to = from - vec2(bar.width() / 3., 0.);
    // Touching the volume turns the Master lane from the tempo to it. The bar stays in place.
    let held = ui.frame(vec![Event::PointerMoved(to)]);
    assert_eq!(node(&held, "Arrangement volume Master"), Some(bar));
    let held: Vec<_> = crate::mixer::map_mix_previews(&ui.ctx, stamp).collect();
    let [(Fader::MasterVolume, value)] = held[..] else {
        panic!("{held:?}");
    };
    assert!((value - 0.5).abs() < 1e-3, "{value}");
    assert_eq!(ui.workspace().session.stamp(), stamp);
    ui.frame(vec![pointer(to, false)]);
    let saved = ui.manifest()["transport"]["masterVolume"].as_f64().unwrap();
    assert!((saved - 0.5).abs() < 1e-3, "{saved}");
    assert_eq!(ui.workspace().session.stamp().revision, stamp.revision + 1);
    ui.history_and_save(&before);
}
