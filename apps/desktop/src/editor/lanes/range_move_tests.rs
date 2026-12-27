// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{
    CentralPanel, Context, Event, FullOutput, Key, Modifiers, PointerButton, Pos2, RawInput, Rect,
    Shape, pos2, vec2,
};
use ndms_midi::{MidiEventKind, MidiTimeline};
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession};
use serde_json::{Value, json};

use super::{AMBER_WELL, WELL, array, lane_value, point};
use crate::arrangement::Selection;
use crate::editor::{Editor, Page};
use crate::song::{Assets, Song};

struct Harness {
    ctx: Context,
    session: ProjectSession,
    editor: Editor,
}

impl Harness {
    fn new(automation: Value) -> Self {
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = json!([{
            "name": "Test", "type": 1, "volume": 0.5,
            "midiClips": [{"startBeat": 0, "lengthBeats": 4}],
            "automation": automation,
        }]);
        let ctx = Context::default();
        crate::theme::install(&ctx);
        Self {
            ctx,
            session: ProjectSession::new(document.with_manifest(manifest).unwrap()),
            editor: Editor {
                page: Page::Automation,
                ..Editor::default()
            },
        }
    }

    fn frame(&mut self, events: Vec<Event>, modifiers: Modifiers) -> (FullOutput, Vec<Command>) {
        let assets = Assets::load(self.session.document(), &self.ctx);
        let song = Song::read(&self.session, &assets);
        let mut commands = Vec::new();
        let output = self.ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 460.0))),
                events,
                modifiers,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    commands = self.editor.show(
                        ui,
                        &self.session,
                        &song,
                        &assets,
                        Some(Selection {
                            track: song.tracks[0].id,
                            clip: Some(0),
                        }),
                        0.0,
                    );
                });
            },
        );
        (output, commands)
    }

    fn pointer(
        &mut self,
        pos: Pos2,
        pressed: bool,
        modifiers: Modifiers,
    ) -> (FullOutput, Vec<Command>) {
        self.frame(
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers,
                },
            ],
            modifiers,
        )
    }

    fn drag(&mut self, pos: Pos2, modifiers: Modifiers) -> FullOutput {
        let (output, edits) = self.frame(vec![Event::PointerMoved(pos)], modifiers);
        assert!(edits.is_empty());
        output
    }

    fn click(&mut self, pos: Pos2) -> FullOutput {
        assert!(self.pointer(pos, true, Modifiers::NONE).1.is_empty());
        let (output, commands) = self.pointer(pos, false, Modifiers::NONE);
        assert!(commands.is_empty());
        output
    }

    fn select(&mut self, rect: Rect) {
        let start = pos2(rect.left() + rect.width() / 4.0, rect.center().y);
        let end = pos2(rect.right() - rect.width() / 4.0, rect.center().y);
        assert!(self.pointer(start, true, Modifiers::SHIFT).1.is_empty());
        self.drag(end, Modifiers::SHIFT);
        let (output, commands) = self.pointer(end, false, Modifiers::SHIFT);
        assert!(commands.is_empty());
        assert!(output.shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Rect(mark) if mark.fill == AMBER_WELL
                && (mark.rect.left() - start.x).abs() < 0.1
                && (mark.rect.right() - end.x).abs() < 0.1)
        }));
    }

    fn lane(&self, index: usize) -> &Value {
        &self.session.document().manifest()["tracks"][0]["automation"][index]["points"]
    }

    fn stamp(&self) -> ndms_session::Stamp {
        self.session.stamp()
    }
}

fn plot(output: &FullOutput) -> Rect {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Rect(rect) if rect.fill == WELL && rect.rect.height() > 100.0 => {
                Some(rect.rect.shrink2(vec2(6.0, 4.0)))
            }
            _ => None,
        })
        .unwrap()
}

fn text(output: &FullOutput, label: &str) -> Pos2 {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Text(text) if text.galley.text() == label => {
                Some(text.pos + text.galley.size() / 2.0)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing visible text {label:?}"))
}

fn points(data: &Value) -> Vec<super::Point> {
    array(data)
        .iter()
        .map(|row| {
            point(
                row["beat"].as_f64().unwrap(),
                row["value"].as_f64().unwrap(),
                row["curve"].as_f64().unwrap(),
            )
            .unwrap()
        })
        .collect()
}

#[test]
fn selected_volume_moves_vertically_with_fine_preview_escape_and_one_undo() {
    let mut harness = Harness::new(json!([
        {"target":0,"points":[
            {"beat":0.0,"value":0.25,"curve":0.6},
            {"beat":2.0,"value":0.5,"curve":-0.5},
            {"beat":4.0,"value":0.75,"curve":0.0}
        ]},
        {"target":1,"points":[{"beat":2.0,"value":-0.5,"curve":0.0}]},
    ]));
    let before = harness.lane(0).clone();
    let pan = harness.lane(1).clone();
    let stamp = harness.stamp();
    let (output, _) = harness.frame(vec![], Modifiers::NONE);
    let rect = plot(&output);
    harness.select(rect);
    let start = rect.center();
    let moved = start - vec2(32.0, rect.height() / 4.0);
    let fine = moved - vec2(19.0, rect.height() / 4.0);

    assert!(harness.pointer(start, true, Modifiers::NONE).1.is_empty());
    let preview = harness.drag(moved, Modifiers::NONE);
    text(&preview, "+25 %");
    assert_eq!(harness.lane(0), &before);
    let cancelled = harness.frame(
        vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
    );
    assert!(cancelled.1.is_empty());
    assert!(harness.pointer(moved, false, Modifiers::NONE).1.is_empty());
    assert_eq!(harness.stamp(), stamp);
    assert!(!harness.session.can_undo());

    assert!(harness.pointer(start, true, Modifiers::NONE).1.is_empty());
    harness.drag(moved, Modifiers::NONE);
    let preview = harness.drag(fine, Modifiers::SHIFT);
    text(&preview, "+31 %");
    let y = rect.bottom() - rect.height() * 1.125 / 2.0;
    assert!(preview.shapes.iter().any(|shape| {
        matches!(&shape.shape, Shape::Circle(dot) if
            (dot.center.x - rect.center().x).abs() < 0.1 && (dot.center.y - y).abs() < 0.1)
    }));
    let (_, commands) = harness.pointer(fine, false, Modifiers::SHIFT);
    assert!(!commands.is_empty());
    harness.session.apply(stamp, &commands).unwrap();
    let updated = harness.lane(0).clone();
    assert!(
        array(&updated)
            .iter()
            .any(|p| p["beat"] == 2.0 && p["value"] == 1.125)
    );
    for beat in [0.0, 0.25, 0.5, 0.95, 3.05, 3.5, 4.0] {
        assert!(
            (lane_value(&points(&updated), beat) - lane_value(&points(&before), beat)).abs()
                < 1e-10
        );
    }
    assert_eq!(harness.lane(1), &pan);
    assert_eq!(harness.stamp().revision, stamp.revision + 1);
    harness.session.undo(harness.stamp()).unwrap();
    assert_eq!(harness.lane(0), &before);
    assert!(!harness.session.can_undo());
    harness.session.redo(harness.stamp()).unwrap();
    assert_eq!(harness.lane(0), &updated);

    harness.frame(vec![], Modifiers::NONE);
    let beyond = start - vec2(0.0, rect.height());
    assert!(harness.pointer(start, true, Modifiers::NONE).1.is_empty());
    harness.drag(beyond, Modifiers::NONE);
    let (_, commands) = harness.pointer(beyond, false, Modifiers::NONE);
    harness.session.apply(harness.stamp(), &commands).unwrap();
    let repeated = points(harness.lane(0));
    assert_eq!(repeated.len(), array(&updated).len());
    let after = points(&updated);
    let high = lane_value(&after, 3.0);
    assert_eq!(lane_value(&repeated, 3.0), 2.0);
    assert!((lane_value(&repeated, 2.0) - (1.125 + 2.0 - high)).abs() < 1e-10);

    let click_pos = start + vec2(58.0, 25.0);
    let click = |pressed| Event::PointerButton {
        pos: click_pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let (output, commands) = harness.frame(
        vec![Event::PointerMoved(click_pos), click(true), click(false)],
        Modifiers::NONE,
    );
    assert!(commands.is_empty());
    assert!(!output.shapes.iter().any(|shape| {
        matches!(&shape.shape, Shape::Rect(mark) if mark.fill == AMBER_WELL
            && mark.rect.height() > 100.0)
    }));
}

#[test]
fn selected_sustain_moves_a_whole_level_and_schedules_exact_switch_events() {
    let mut harness = Harness::new(json!([
        {"target":7,"paramIndex":64,"points":[
            {"beat":0.0,"value":0.25,"curve":0.0},
            {"beat":4.0,"value":0.75,"curve":0.0}
        ]},
    ]));
    let (output, _) = harness.frame(vec![], Modifiers::NONE);
    let menu = harness.click(text(&output, "MIDI switches"));
    let menu = if menu
        .shapes
        .iter()
        .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == "CC64 Sustain"))
    {
        menu
    } else {
        harness.frame(vec![], Modifiers::NONE).0
    };
    harness.click(text(&menu, "CC64 Sustain"));
    let (output, _) = harness.frame(vec![], Modifiers::NONE);
    text(&output, "CC64");
    let rect = plot(&output);
    harness.select(rect);
    let press = rect.center();
    let near = press - vec2(0.0, rect.height() / 4.0);
    let high = press - vec2(0.0, rect.height() * 0.75);
    assert!(harness.pointer(press, true, Modifiers::NONE).1.is_empty());
    harness.drag(near, Modifiers::NONE);
    assert!(harness.pointer(near, false, Modifiers::NONE).1.is_empty());
    assert!(!harness.session.can_undo());

    assert!(harness.pointer(press, true, Modifiers::NONE).1.is_empty());
    let preview = harness.drag(high, Modifiers::NONE);
    text(&preview, "+1 level");
    let before = harness.lane(0).clone();
    let (_, commands) = harness.pointer(high, false, Modifiers::NONE);
    harness.session.apply(harness.stamp(), &commands).unwrap();
    let running = MidiTimeline::prepare(
        harness.session.document(),
        &harness.session.playback_tempo().unwrap(),
        32_768,
    )
    .unwrap();
    let mut events = Vec::new();
    running.arrangement_events(0, 65_537, |event| {
        if let MidiEventKind::ControlChange {
            controller: 64,
            value,
        } = event.kind
        {
            assert_eq!((event.track, event.channel), (0, 0));
            events.push((event.frame_offset, value));
        }
    });
    assert_eq!(
        events,
        [
            (0, 32),
            (16_368, 32),
            (16_384, 127),
            (49_152, 127),
            (49_168, 32),
            (65_536, 95),
        ]
    );
    harness.session.undo(harness.stamp()).unwrap();
    assert_eq!(harness.lane(0), &before);
    assert!(!harness.session.can_undo());
}
