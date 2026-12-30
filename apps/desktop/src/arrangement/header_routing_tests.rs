// SPDX-License-Identifier: AGPL-3.0-only

use egui::accesskit::{self, Toggled};

use super::*;

fn activate(ui: &mut Harness, label: &str) {
    let frame = ui.frame(vec![]);
    ui.frame(vec![Event::AccessKitActionRequest(
        accesskit::ActionRequest {
            target: control(&frame, label).0,
            action: accesskit::Action::Click,
            data: None,
        },
    )]);
}

fn contains(frame: &FullOutput, label: &str) -> bool {
    frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .any(|(_, node)| node.label() == Some(label))
}

fn replace_project(ui: &mut Harness, tracks: Value) {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["sceneCount"] = json!(2);
    manifest["tracks"] = tracks;
    ui.app.workspace = Some(Workspace::new(
        doc.with_manifest(manifest).unwrap(),
        &ui.ctx,
        false,
    ));
    ui.app.browser_visible = false;
    ui.app.show_inspector = false;
    ui.app.show_mixer = false;
}

#[test]
fn f0418_arrangement_and_session_share_cue_without_a_step_and_reopen() {
    let mut ui = Harness::new(48.);
    replace_project(
        &mut ui,
        json!([
            {"type": 1, "name": "Lead", "mute": true, "mainOutput": 1},
            {"type": 3, "name": "Bus", "cue": true, "solo": true},
            {"type": 2, "name": "Room", "returnIndex": 0}
        ]),
    );
    let initial = ui.frame(vec![]);
    let label = "Cue Lead";
    let cue = control(&initial, label).1;
    assert_eq!(cue.toggled(), Some(Toggled::False));
    assert!(bounds(cue).right() < bounds(control(&initial, "Arrangement arm Lead").1).left());
    assert!(!contains(&initial, "Cue Master"));
    let selected = ui.workspace().arrangement.selection;

    activate(&mut ui, label);
    assert_eq!(ui.workspace().arrangement.selection, selected);
    let document = ui.workspace().session.document();
    let lead = &document.manifest()["tracks"][0];
    assert_eq!(lead["cue"], true);
    assert_eq!(lead["mute"], true);
    assert_eq!(lead["mainOutput"], 1);
    let bundle = tempfile::tempdir().unwrap();
    let path = bundle.path().join("Cue.nota");
    ndms_storage::save_as(document, &path).unwrap();

    ui.app.view = crate::View::Session;
    let frame = ui.frame(vec![]);
    assert_eq!(control(&frame, label).1.toggled(), Some(Toggled::True));
    assert_eq!(
        control(&frame, "Cue Room").1.toggled(),
        Some(Toggled::False)
    );
    activate(&mut ui, label);
    ui.app.view = crate::View::Arrangement;
    let frame = ui.frame(vec![]);
    assert_eq!(control(&frame, label).1.toggled(), Some(Toggled::False));
    // Cue is a live switch, not a step (TrackLifecycle.cpp:61-66).
    assert!(!ui.workspace().session.can_undo());
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(
        control(&ui.frame(vec![]), label).1.toggled(),
        Some(Toggled::False)
    );

    ui.app.workspace = Some(Workspace::new(
        ProjectDocument::open(&path).unwrap(),
        &ui.ctx,
        false,
    ));
    ui.app.view = crate::View::Session;
    let frame = ui.frame(vec![]);
    assert_eq!(control(&frame, label).1.toggled(), Some(Toggled::True));
    assert_eq!(control(&frame, "Cue Bus").1.toggled(), Some(Toggled::True));
    activate(&mut ui, label);
    activate(&mut ui, "Cue Bus");
    let frame = ui.frame(vec![]);
    assert!(!contains(&frame, label));
    assert!(!contains(&frame, "Cue Room"));
}

#[test]
fn f0442_arrangement_midi_picker_preserves_routes_and_rejects_cycles() {
    let mut ui = Harness::new(48.);
    replace_project(
        &mut ui,
        json!([
            {"type": 1, "name": "Keys"},
            {"type": 1, "name": "Arp"},
            {"type": 1, "name": "Lead", "midiFrom": 0},
            {"type": 0, "name": "Audio"},
        ]),
    );
    // The picker needs a taller row than the default.
    let ws = ui.app.workspace.as_mut().unwrap();
    ws.arrangement.sizing.set_all_heights(&ws.song, 72.);
    let label = "MIDI from for Lead";
    let frame = ui.frame(vec![]);
    let picker = control(&frame, label).1;
    assert_eq!(picker.value(), Some("Keys"));
    assert!(bounds(picker).right() <= bounds(control(&frame, "Lead arrangement lane").1).left());
    assert!(!contains(&frame, "MIDI from for Audio"));
    let selected = ui.workspace().arrangement.selection;
    activate(&mut ui, label);
    activate(&mut ui, "Arp as MIDI source for Lead");
    assert_eq!(ui.workspace().arrangement.selection, selected);
    assert_eq!(
        control(&ui.frame(vec![]), label).1.value(),
        Some("2 MIDI sources")
    );

    let document = ui.workspace().session.document();
    assert_eq!(
        document.manifest()["tracks"][2]["midiFromTracks"],
        json!([0, 1])
    );
    let stamp = ui.workspace().session.stamp();
    activate(&mut ui, label);
    activate(&mut ui, "MIDI from for Arp");
    activate(&mut ui, "Lead as MIDI source for Arp");
    assert_eq!(ui.workspace().session.stamp(), stamp);
    assert!(
        ui.app
            .notice
            .as_ref()
            .is_some_and(|notice| notice.error && notice.message.contains("cycle"))
    );

    let bundle = tempfile::tempdir().unwrap();
    let path = bundle.path().join("Routing.nota");
    ndms_storage::save_as(ui.workspace().session.document(), &path).unwrap();

    activate(&mut ui, "Undo");
    assert_eq!(control(&ui.frame(vec![]), label).1.value(), Some("Keys"));
    assert!(!ui.workspace().session.can_undo());

    ui.app.workspace = Some(Workspace::new(
        ProjectDocument::open(&path).unwrap(),
        &ui.ctx,
        false,
    ));
    let ws = ui.app.workspace.as_mut().unwrap();
    ws.arrangement.sizing.set_all_heights(&ws.song, 72.);
    assert_eq!(
        control(&ui.frame(vec![]), label).1.value(),
        Some("2 MIDI sources")
    );
}

#[test]
fn f0442_small_arrangement_header_fits_cue_and_keeps_midi_sources_in_the_menu() {
    fn drag(ui: &mut Harness, from: Pos2, to: Pos2) {
        ui.frame(vec![Event::PointerMoved(from), pointer(from, true)]);
        ui.frame(vec![Event::PointerMoved(to)]);
        ui.frame(vec![pointer(to, false)]);
    }

    let mut ui = Harness::new(48.);
    replace_project(
        &mut ui,
        json!([
            {"type": 1, "name": "Lead", "midiFrom": 1, "cue": true},
            {"type": 1, "name": "Keys"},
        ]),
    );
    let frame = ui.frame(vec![]);
    let divider = bounds(control(&frame, "Arrangement header width").1).center();
    drag(&mut ui, divider, divider - vec2(100.0, 0.0));
    let frame = ui.frame(vec![]);
    let row = bounds(control(&frame, "Arrangement row height for Lead").1).center();
    drag(&mut ui, row, row - vec2(0.0, 80.0));

    let frame = ui.frame(vec![]);
    let lane = bounds(control(&frame, "Lead arrangement lane").1);
    let title = bounds(control(&frame, "Lead").1);
    let cue = bounds(control(&frame, "Cue Lead").1);
    let arm = bounds(control(&frame, "Arrangement arm Lead").1);
    assert_eq!(lane.height(), 30.0);
    assert_eq!(lane.left(), 160.0);
    assert!(title.right() < cue.left() && cue.right() < arm.left() && arm.right() < lane.left());
    assert!(cue.top() >= lane.top() && cue.bottom() < lane.bottom());

    let picker = "MIDI from for Lead";
    assert!(!contains(&frame, picker));
    let pos = title.center();
    for pressed in [true, false] {
        ui.frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    assert_eq!(control(&ui.frame(vec![]), picker).1.value(), Some("Keys"));
    activate(&mut ui, picker);
    activate(&mut ui, "Keys as MIDI source for Lead");
    assert_eq!(
        ui.workspace().session.document().manifest()["tracks"][0]["midiFromTracks"],
        json!([])
    );
}

/// ArrangementView.AutoEditor.cs 87-96 places the target pill at the lane's top left (x+4, y+3, h=16).
#[test]
fn f1006_the_smallest_header_with_a_cue_key_still_picks_the_lanes_target() {
    let mut ui = Harness::new(48.);
    replace_project(
        &mut ui,
        json!([
            {"type": 1, "name": "Lead", "cue": true},
            {"type": 1, "name": "Keys"},
        ]),
    );
    let mut drag = |label: &str, by: egui::Vec2| {
        let frame = ui.frame(vec![]);
        let from = bounds(control(&frame, label).1).center();
        ui.frame(vec![Event::PointerMoved(from), pointer(from, true)]);
        ui.frame(vec![Event::PointerMoved(from + by)]);
        ui.frame(vec![pointer(from + by, false)]);
    };
    drag("Arrangement header width", vec2(-100., 0.));
    drag("Arrangement row height for Lead", vec2(0., -80.));
    ui.app.dispatch(Action::ToggleAutomationMode, &ui.ctx);
    let frame = ui.frame(vec![]);
    let row = bounds(control(&frame, "Lead automation · Volume").1);
    assert_eq!((row.left(), row.height()), (160., 30.));
    let picker = bounds(control(&frame, "Lead automation destination").1);
    let key = bounds(control(&frame, "Lead automation lane").1);
    let cue = bounds(control(&frame, "Cue Lead").1);
    assert_eq!(picker.min, row.min + vec2(4., 3.), "{picker:?} in {row:?}");
    assert!((picker.height() - 16.).abs() <= 0.5, "{picker:?}");
    assert!(picker.bottom() <= row.bottom() - 6., "{picker:?}");
    assert!(!picker.intersects(key) && !picker.intersects(cue));
}

/// ArrangementView.cs 2449 and 3203-3228: the type follows the name on its line, and the name gives
/// way to it. Lines 2513-2517: a row under 50 px drops it in a column narrower than 200 px.
#[test]
fn a_row_without_a_type_line_names_the_type_after_the_track() {
    let mut ui = Harness::new(48.);
    let long = "A track name that is longer than its header";
    replace_project(
        &mut ui,
        json!([
            {"type": 0, "name": "Vox"},
            {"type": 1, "name": long},
            {"type": 3, "name": "Bus"},
            {"type": 2, "name": "Room", "returnIndex": 0}
        ]),
    );
    // Each text of the header with the span it covers.
    let line = |frame: &FullOutput, row: &str| {
        let lane = bounds(control(frame, &format!("{row} arrangement lane")).1);
        let mut line = Vec::new();
        for shape in &frame.shapes {
            if let Shape::Text(text) = &shape.shape {
                let area = text.visual_bounding_rect();
                if area.right() < lane.left() && lane.y_range().contains(area.center().y) {
                    line.push((text.galley.text().to_owned(), area));
                }
            }
        }
        line
    };
    let find = |line: &[(String, egui::Rect)], text: &str| {
        (line.iter().find(|(shown, _)| shown == text)).map(|(_, area)| *area)
    };
    let frame = ui.frame(vec![]);
    for (name, kind) in [("Vox", "Audio"), (long, "MIDI")] {
        let line = line(&frame, name);
        let (name, kind) = (find(&line, name).unwrap(), find(&line, kind).expect(kind));
        assert!((kind.center().y - name.center().y).abs() < 3.0);
        // A long name ends after a whole letter, so its own end may fall short of its room.
        let gap = kind.left() - name.right();
        assert!((4.0..16.0).contains(&gap), "{name:?} {kind:?}");
        let mute = bounds(control(&frame, "M").1);
        assert!(kind.right() < mute.left());
    }
    assert!(find(&line(&frame, "Bus"), "Group").is_none());
    assert!(find(&line(&frame, "Room"), "Return").is_none());

    for (width, height, shown) in [(204., 30., true), (190., 30., false), (190., 54., true)] {
        let ws = ui.app.workspace.as_mut().unwrap();
        ws.arrangement.sizing.set_all_heights(&ws.song, height);
        let frame = ui.frame(vec![]);
        let grip = bounds(control(&frame, "Arrangement header width").1).center();
        ui.frame(vec![Event::PointerMoved(grip), pointer(grip, true)]);
        let to = pos2(width, grip.y);
        ui.frame(vec![Event::PointerMoved(to)]);
        ui.frame(vec![pointer(to, false)]);
        let frame = ui.frame(vec![]);
        let line = line(&frame, "Vox");
        assert_eq!(
            find(&line, "Audio").is_some(),
            shown,
            "{width} x {height}: {line:?}"
        );
    }
}

const LINK: &str = "Arrangement link tracks in Bus";

/// A group with automation beside a cued track, so its header holds every key it can have.
fn keyed_group(side: TrackHeadersSide, lanes: bool) -> Harness {
    let mut ui = Harness::new(48.);
    let pan = json!([{"target":1, "points":[{"beat":0, "value":-0.4}]}]);
    replace_project(
        &mut ui,
        json!([
            {"type":3, "name":"Bus", "automation":pan},
            {"type":1, "name":"Lead", "groupId":0, "cue":true, "automation":pan},
            {"type":0, "name":"Kick", "automation":pan},
        ]),
    );
    ui.app.settings.current.dock_placement.track_headers = side;
    ui.app
        .workspace
        .as_mut()
        .unwrap()
        .arrangement
        .set_automation_mode(lanes);
    ui
}

fn resize(ui: &mut Harness, side: TrackHeadersSide, width: f32, height: f32) -> FullOutput {
    let workspace = ui.app.workspace.as_mut().unwrap();
    let tracks: Vec<_> = workspace.song.tracks.iter().map(|track| track.id).collect();
    workspace.arrangement.sizing.set_heights(&tracks, height);
    let frame = ui.frame(vec![]);
    let edge = bounds(control(&frame, "Arrangement header width").1).center();
    let to = match side {
        TrackHeadersSide::Left => width,
        TrackHeadersSide::Right => SCREEN.right() - width,
    };
    ui.frame(vec![Event::PointerMoved(edge), pointer(edge, true)]);
    ui.frame(vec![Event::PointerMoved(pos2(to, edge.y))]);
    ui.frame(vec![pointer(pos2(to, edge.y), false)]);
    ui.frame(vec![])
}

fn header(frame: &FullOutput, side: TrackHeadersSide, width: f32, name: &str, pan: bool) -> Rect {
    let lane = if pan {
        format!("{name} automation · Pan")
    } else {
        format!("{name} arrangement lane")
    };
    let lane = bounds(control(frame, &lane).1);
    let left = match side {
        TrackHeadersSide::Left => 0.,
        TrackHeadersSide::Right => SCREEN.right() - width,
    };
    Rect::from_x_y_ranges(left..=left + width, lane.y_range())
}

fn key_in(frame: &FullOutput, row: Rect, label: &str) -> Rect {
    frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .filter(|(_, node)| node.label() == Some(label) && node.bounds().is_some())
        .map(|(_, node)| bounds(node))
        .find(|rect| row.contains(rect.center()))
        .unwrap_or_else(|| panic!("no {label:?} in {row:?}"))
}

fn covered(a: Rect, b: Rect) -> bool {
    let shared = a.intersect(b);
    shared.width() > 0. && shared.height() > 0.
}

#[test]
fn f1006_group_keys_stay_apart_in_pinned_order_at_every_header_size() {
    for side in [TrackHeadersSide::Left, TrackHeadersSide::Right] {
        for lanes in [false, true] {
            let mut ui = keyed_group(side, lanes);
            for height in [30., 40., 54., 72., 128.] {
                for width in [160., 176., 190., 204., 252.] {
                    let frame = resize(&mut ui, side, width, height);
                    let right = side == TrackHeadersSide::Right;
                    let at = format!("right {right} lanes {lanes} {width}x{height}");
                    let row = header(&frame, side, width, "Bus", lanes);
                    let key = |label| key_in(&frame, row, label);
                    let fold = key("Collapse Bus in Arrangement");
                    let automation = key("Bus automation lane");
                    let strip = [key("M"), key("S"), key("Cue Bus"), key(LINK)];
                    let mut keys = vec![fold, automation];
                    keys.extend(strip);
                    if lanes {
                        // The lane's target is at its top left (ArrangementView.AutoEditor.cs:96).
                        let target = bounds(control(&frame, "Bus automation destination").1);
                        let lane = bounds(control(&frame, "Bus automation · Pan").1);
                        assert_eq!(target.min, lane.min + vec2(4., 3.), "{at}");
                        assert!(!covered(target, row), "{at}: {target:?} in {row:?}");
                    }
                    for (i, &a) in keys.iter().enumerate() {
                        assert!(
                            row.expand(0.1).contains_rect(a),
                            "{at}: {a:?} leaves {row:?}"
                        );
                        for &b in &keys[i + 1..] {
                            assert!(!covered(a, b), "{at}: {a:?} covers {b:?}");
                        }
                    }
                    // Nota BuildGroupBar: fold, name, then automation, M, S, Cue and Link.
                    let mut line = vec![fold];
                    if height < 68. {
                        line.push(automation);
                    }
                    line.extend(strip);
                    for pair in line.windows(2) {
                        assert!(pair[0].right() <= pair[1].left(), "{at}: {pair:?}");
                    }
                    let level = strip[0].center().y;
                    assert!(
                        strip.iter().all(|key| (key.center().y - level).abs() < 0.6),
                        "{at}: {strip:?}"
                    );
                }
            }
        }
    }
}

/// Nota draws the mark as lines (ArrangementView.cs:2313, Controls/Glyph.cs:248-256), so it shows
/// whatever fonts the machine has.
#[test]
fn f1006_group_fold_mark_is_a_drawn_chevron_that_turns() {
    fn chevron(frame: &FullOutput, label: &str) -> [egui::Vec2; 2] {
        let key = bounds(control(frame, label).1);
        let marks: Vec<_> = frame
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Path(path) if !path.closed && path.points.len() == 3 => {
                    Some(&path.points)
                }
                _ => None,
            })
            .filter(|points| points.iter().all(|&point| key.contains(point)))
            .collect();
        assert_eq!(marks.len(), 1, "one mark in {label:?}");
        [marks[0][1] - marks[0][0], marks[0][2] - marks[0][1]]
    }

    let mut ui = keyed_group(TrackHeadersSide::Left, false);
    let [a, b] = chevron(&ui.frame(vec![]), "Collapse Bus in Arrangement");
    assert!(a.x > 0. && a.y > 0. && b.x > 0. && b.y < 0., "points down");
    activate(&mut ui, "Collapse Bus in Arrangement");
    let [a, b] = chevron(&ui.frame(vec![]), "Expand Bus in Arrangement");
    assert!(a.x > 0. && a.y > 0. && b.x < 0. && b.y > 0., "points right");
}

#[test]
fn f1006_header_text_never_runs_over_the_automation_key() {
    for side in [TrackHeadersSide::Left, TrackHeadersSide::Right] {
        let mut ui = keyed_group(side, false);
        for height in [30., 54., 72., 128.] {
            for width in [160., 176., 204.] {
                let frame = resize(&mut ui, side, width, height);
                for name in ["Bus", "Lead", "Kick"] {
                    let row = header(&frame, side, width, name, false);
                    let key = key_in(&frame, row, &format!("{name} automation lane"));
                    paints(&frame, |shape, clip| {
                        if let Shape::Text(text) = shape
                            && !text.galley.text().is_empty()
                        {
                            let ink = text.visual_bounding_rect().intersect(clip);
                            assert!(
                                text.galley.text() == "A" || !covered(ink, key),
                                "{name} {width}x{height}: {:?} at {ink:?} runs over {key:?}",
                                text.galley.text()
                            );
                        }
                        false
                    });
                }
            }
        }
    }
}

#[test]
fn f1006_every_key_of_a_narrow_low_group_answers_over_its_whole_width() {
    let mut ui = keyed_group(TrackHeadersSide::Left, false);
    let frame = resize(&mut ui, TrackHeadersSide::Left, 160., 30.);
    let row = header(&frame, TrackHeadersSide::Left, 160., "Bus", false);
    let bus = |ui: &Harness| ui.workspace().session.document().manifest()["tracks"][0].clone();
    for (label, field) in [
        ("M", "mute"),
        ("S", "solo"),
        ("Cue Bus", "cue"),
        (LINK, "editLink"),
    ] {
        let key = key_in(&frame, row, label);
        for (x, on) in [(key.left() + 1., true), (key.right() - 1., false)] {
            let before = bus(&ui);
            let at = pos2(x, key.center().y);
            // The Link key takes a new id with each edit, so show the edited row before the press.
            ui.frame(vec![Event::PointerMoved(at)]);
            ui.frame(vec![pointer(at, true)]);
            ui.frame(vec![pointer(at, false)]);
            let mut expected = before;
            expected[field] = json!(on);
            if (field, on) == ("editLink", false) {
                expected.as_object_mut().unwrap().remove(field);
            }
            assert_eq!(bus(&ui), expected, "{label} at {x}");
        }
    }
    let stamp = ui.workspace().session.stamp();
    let key = key_in(&frame, row, "Bus automation lane");
    for (x, lane) in [
        (key.left() + 1., "Bus automation · Pan"),
        (key.right() - 1., "Bus arrangement lane"),
    ] {
        let at = pos2(x, key.center().y);
        ui.frame(vec![Event::PointerMoved(at), pointer(at, true)]);
        ui.frame(vec![pointer(at, false)]);
        assert!(contains(&ui.frame(vec![]), lane), "automation key at {x}");
    }
    assert_eq!(ui.workspace().session.stamp(), stamp);
}
