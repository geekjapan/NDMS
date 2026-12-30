// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use super::*;
use crate::song::{Assets, Waveform};
use crate::studio::{SessionLayout, StudioSlots};
use egui::{Rect, Shape, epaint::Mesh};

const KEYS: &str = "Keys · Bass · Scene 1";
const LOOP: &str = "Loop · Drums · Scene 1";

struct Cells {
    ctx: egui::Context,
    panel: StudioState,
    session: ProjectSession,
    runtime: StudioRuntime,
    assets: Assets,
    inspector: bool,
    height: f32,
    events: Vec<egui::Event>,
}

impl Cells {
    fn new() -> Self {
        Self::with_scenes(2)
    }

    fn with_scenes(scenes: usize) -> Self {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"sceneCount":scenes,
                "tracks":[
                    {"type":1,"name":"Bass","sessionSlots":[
                        {"scene":0,"name":"Keys","lengthBeats":4,"notes":[
                            {"start":0,"length":1,"pitch":60},
                            {"start":2,"length":4,"pitch":64},
                            {"start":5,"length":1,"pitch":68}]},
                        {"scene":1,"name":"Next","lengthBeats":10,"notes":[]}]},
                    {"type":0,"name":"Drums","sessionSlots":[
                        {"scene":0,"name":"Loop","lengthBeats":4,"audio":{
                            "sample":"pulse.wav","sourceOffsetFrames":440,"lengthFrames":880}}]}]
            }))
            .unwrap();
        let mut frames = vec![[-1., 1.]; 440];
        frames.extend([[-0.125, 0.125]; 440]);
        frames.extend([[-0.5, 0.25]; 440]);
        let mut assets = Assets::empty(false);
        let wave = Waveform::from_frames(48_000, &frames);
        assets
            .waveforms
            .insert("pulse.wav".into(), Ok(Arc::new(wave)));
        Self {
            ctx: edit_context(),
            panel: StudioState::default(),
            session: ProjectSession::new(document),
            runtime: StudioRuntime {
                launch: Ok(StudioLaunch {
                    slots: Some(StudioSlots::default()),
                    audio_slots: true,
                    playing: true,
                    ..Default::default()
                }),
                session_recording: false,
                connectable: false,
            },
            assets,
            inspector: false,
            height: 620.,
            events: vec![],
        }
    }

    fn slots(&mut self) -> &mut StudioSlots {
        let launch = self.runtime.launch.as_mut().unwrap();
        launch.slots.as_mut().unwrap()
    }

    fn paint(&mut self) -> (Vec<egui::epaint::ClippedShape>, accesskit::TreeUpdate) {
        let layout = SessionLayout {
            inspector: self.inspector,
            assets: Some(&self.assets),
            ..Default::default()
        };
        let events = std::mem::take(&mut self.events);
        let mut run = |events| {
            self.ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(940., self.height),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        self.panel.show_session_with_layout(
                            ui,
                            &self.session,
                            &self.runtime,
                            TRACK_MENU,
                            layout,
                            &crate::mixer::CueOutput::Disabled,
                        );
                    });
                },
            )
        };
        run(events);
        let output = run(vec![]);
        let tree = output.platform_output.accesskit_update.unwrap();
        (output.shapes, tree)
    }
}

fn bounds(tree: &accesskit::TreeUpdate, label: &str) -> Rect {
    let bounds = control(tree, label).1.bounds().unwrap();
    Rect::from_min_max(
        egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
        egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
    )
}

/// The rectangles of the only mesh drawn inside `cell`, all of whose place is in view.
fn bars(shapes: &[egui::epaint::ClippedShape], cell: Rect, place: Rect) -> Vec<Rect> {
    let mut meshes = shapes.iter().filter_map(|shape| match &shape.shape {
        Shape::Mesh(mesh) if cell.contains_rect(shape.clip_rect) => Some((mesh, shape.clip_rect)),
        _ => None,
    });
    let (mesh, shown): (&Arc<Mesh>, _) = meshes.next().expect("a miniature");
    assert_eq!(shown, place);
    assert!(meshes.next().is_none(), "one miniature in each cell");
    mesh.vertices
        .chunks(4)
        .map(|corners| {
            let mut rect = Rect::NOTHING;
            corners
                .iter()
                .for_each(|corner| rect.extend_with(corner.pos));
            rect
        })
        .collect()
}

fn texts(shapes: &[egui::epaint::ClippedShape], cell: Rect) -> Vec<String> {
    shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Text(text) if cell.contains(text.visual_bounding_rect().center()) => {
                Some(text.galley.text().to_owned())
            }
            _ => None,
        })
        .collect()
}

fn near(actual: &[f32], expected: &[f32]) {
    assert_eq!(actual.len(), expected.len());
    for (a, b) in actual.iter().zip(expected) {
        assert!((a - b).abs() < 0.02, "{actual:?} != {expected:?}");
    }
}

/// The miniature's place in a cell (SessionView.Grid.cs:651): 7 points in from each side.
fn area(cell: Rect) -> Rect {
    Rect::from_min_max(
        cell.min + egui::vec2(7., 24.),
        cell.max - egui::vec2(7., 9.),
    )
}

#[test]
fn cells_show_each_clips_name_length_and_content() {
    let mut cells = Cells::new();
    let (shapes, tree) = cells.paint();

    // Notes: 3 points high, spread between the lowest and highest pitch; the third note
    // starts after the clip's end (SessionView.Grid.cs:671-683).
    let cell = bounds(&tree, KEYS);
    let place = area(cell);
    let notes = bars(&shapes, cell, place);
    assert_eq!(notes.len(), 2);
    let across = |part: f32| place.left() + part * place.width();
    near(
        &[
            notes[0].left(),
            notes[0].right(),
            notes[1].left(),
            notes[1].right(),
        ],
        &[across(0.), across(0.25), across(0.5), across(1.)],
    );
    near(
        &[notes[0].top(), notes[0].height(), notes[1].top()],
        &[
            place.bottom() - 3.,
            3.,
            place.top() + (place.height() - 3.) / 2.,
        ],
    );
    assert_eq!(texts(&shapes, cell), ["Keys", "1 bar"]);
    let next = bounds(&tree, "Next · Bass · Scene 2");
    assert_eq!(texts(&shapes, next), ["Next", "2.2 bars"]);

    // Peaks: 44 bars of the trimmed part, scaled to its loudest (SessionView.Grid.cs:752-764).
    let cell = bounds(&tree, LOOP);
    let place = area(cell);
    let peaks = bars(&shapes, cell, place);
    assert_eq!(peaks.len(), 44);
    let step = place.width() / 44.;
    near(
        &[peaks[3].left(), peaks[3].width(), peaks[3].center().y],
        &[
            place.left() + 3. * step,
            (step * 0.62).max(1.),
            place.center().y,
        ],
    );
    near(
        &[peaks[3].height(), peaks[40].height()],
        &[place.height() / 4., place.height()],
    );
}

/// A row is 58 points high in every view, and the rows scroll (SessionView.cs:40,
/// SessionView.Axis.cs:54, 111).
#[test]
fn rows_of_a_low_view_keep_their_height_and_content_and_scroll() {
    for height in [900., 620., 440.] {
        let mut cells = Cells::with_scenes(8);
        cells.height = height;
        let (shapes, tree) = cells.paint();
        let cell = bounds(&tree, KEYS);
        assert_eq!(cell.height(), 58.);
        for name in [
            "Launch Keys on Bass in scene 1",
            "Edit slot on Bass in scene 1",
            "Launch Scene 1",
            "Scene 1",
            "Edit scene 1",
        ] {
            assert_eq!(bounds(&tree, name).y_range(), cell.y_range(), "{name}");
        }
        assert_eq!(texts(&shapes, cell), ["Keys", "1 bar"]);
        assert_eq!(bars(&shapes, cell, area(cell)).len(), 2);
        let next = bounds(&tree, "Next · Bass · Scene 2");
        assert_eq!(next.top() - cell.top(), 61.);

        let last = "Edit slot on Bass in scene 8";
        let whole = |tree: &accesskit::TreeUpdate| {
            tree.nodes.iter().any(|(_, node)| {
                node.label() == Some(last) && node.bounds().unwrap().y1 <= f64::from(height) - 8.
            })
        };
        assert_eq!(whole(&tree), height == 900.);
        cells.events = wheel(&tree, KEYS, egui::vec2(0., -2000.));
        for _ in 0..15 {
            cells.paint();
        }
        let (_, tree) = cells.paint();
        assert!(whole(&tree), "{height}");
        assert_eq!(bounds(&tree, last).height(), 58.);
    }
}

#[test]
fn a_playing_cell_shows_its_progress_until_another_clip_waits_to_take_over() {
    let mut cells = Cells::new();
    let track = cells.session.track_id(0).unwrap();
    let launch = "Launch Keys on Bass in scene 1";
    let line = |shapes: &[egui::epaint::ClippedShape], cell: Rect| {
        shapes.iter().find_map(|shape| match shape.shape {
            Shape::LineSegment { points: [a, b], .. } if a.x == b.x && cell.contains(a) => {
                Some(a.x)
            }
            _ => None,
        })
    };
    let (shapes, tree) = cells.paint();
    assert_eq!(texts(&shapes, bounds(&tree, launch)), ["▶"]);
    assert_eq!(line(&shapes, bounds(&tree, KEYS)), None);

    // Beat 7 of a looping 4-beat clip is three quarters through it.
    cells.slots().active = vec![(track, 0)];
    cells.slots().positions = vec![(track, 7.)];
    let (shapes, tree) = cells.paint();
    let cell = bounds(&tree, KEYS);
    let place = area(cell);
    let expected = (place.left() + 0.75 * place.width()).round() + 0.5;
    assert_eq!(line(&shapes, cell), Some(expected));
    let button = bounds(&tree, launch);
    assert!(texts(&shapes, button).is_empty());
    let pie = shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Mesh(mesh) if button.contains_rect(mesh.calc_bounds()) => {
                Some(mesh.calc_bounds())
            }
            _ => None,
        })
        .expect("progress pie");
    assert!((pie.width() - 11.).abs() < 0.1);
    assert!((pie.center().x - button.center().x).abs() < 0.1);

    cells.slots().pending = vec![(track, 1)];
    let (shapes, tree) = cells.paint();
    assert_eq!(texts(&shapes, bounds(&tree, launch)), ["▶"]);
}

#[test]
fn the_inspector_draws_the_selected_clip() {
    let mut cells = Cells::new();
    cells.inspector = true;
    let track = cells.session.track_id(0).unwrap();
    cells.panel.select_slot(cells.session.stamp(), track, 0);
    let (shapes, tree) = cells.paint();
    let grid = bounds(&tree, KEYS);
    // Five-point notes in a 68-point strip, 10 points in (SessionView.Inspector.cs:677-690).
    let notes: Vec<_> = shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Mesh(mesh) if shape.clip_rect.bottom() < grid.top() => {
                Some((shape.clip_rect, mesh))
            }
            _ => None,
        })
        .collect();
    let [(place, mesh)] = notes[..] else {
        panic!("expected one inspector miniature, got {}", notes.len())
    };
    assert_eq!(place.height(), 48.);
    let drawn = mesh.calc_bounds();
    near(
        &[drawn.left(), drawn.right(), drawn.bottom(), drawn.top()],
        &[
            place.left(),
            place.right(),
            place.bottom(),
            place.top() + (place.height() - 5.) / 2.,
        ],
    );
}
