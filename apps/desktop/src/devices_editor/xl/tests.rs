// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{
    self, Context, Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, Rect,
    accesskit::{Action, ActionRequest},
    vec2,
};
use ndms_project::ProjectDocument;
use ndms_session::{Command, DeviceKind, ProjectSession, TrackId};

use crate::{
    devices_editor::{DeviceEditor, tests as editor},
    settings::Language,
    theme::WELL,
};

struct Dock {
    ctx: Context,
    editor: DeviceEditor,
    size: egui::Vec2,
}

impl Dock {
    fn new() -> Self {
        let ctx = editor::test_context();
        ctx.enable_accesskit();
        ctx.set_embed_viewports(true);
        Self {
            ctx,
            editor: DeviceEditor::default(),
            size: vec2(1050.0, 1100.0),
        }
    }

    fn draw(
        &mut self,
        song: &ProjectSession,
        track: TrackId,
        events: Vec<Event>,
    ) -> (FullOutput, Vec<Command>) {
        let mut commands = Vec::new();
        let output = self.ctx.run(
            RawInput {
                events,
                time: Some(self.ctx.input(|input| input.time) + 0.1),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                ..Default::default()
            },
            |ctx| {
                commands.clear();
                egui::CentralPanel::default().show(ctx, |ui| {
                    self.editor
                        .show_dock(ui, song, Some(track), Language::English, &mut commands);
                });
                self.editor.show_window(
                    ctx,
                    song,
                    Language::English,
                    false,
                    &mut commands,
                    |_, _| {},
                );
            },
        );
        assert!(
            output
                .viewport_output
                .keys()
                .all(|id| *id == egui::ViewportId::ROOT)
        );
        (output, commands)
    }
}

fn click(output: &FullOutput, label: &str) -> Event {
    click_above(output, label, f64::INFINITY)
}

fn click_above(output: &FullOutput, label: &str, limit: f64) -> Event {
    let target = output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .filter_map(|(id, node)| {
            (node.supports_action(Action::Click)
                && node.label().is_some_and(|text| text.ends_with(label)))
            .then(|| node.bounds().map(|bounds| (id, bounds.y0, bounds.x0)))
            .flatten()
        })
        .filter(|(_, y, _)| *y < limit)
        // The last card is the lowest in the stack and the furthest right in the row.
        .max_by(|a, b| a.1.total_cmp(&b.1).then(a.2.total_cmp(&b.2)))
        .unwrap_or_else(|| panic!("missing {label}"))
        .0;
    Event::AccessKitActionRequest(ActionRequest {
        action: Action::Click,
        target: *target,
        data: None,
    })
}

fn plots(output: &FullOutput) -> Vec<Rect> {
    output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect) if rect.fill == WELL => Some(rect.rect),
            _ => None,
        })
        .collect()
}

fn pointer(at: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn session() -> ProjectSession {
    ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(serde_json::json!({
                "formatVersion": 39,
                "tracks": [
                    {"type": 0, "devices": [{"builtinKind": 7}, {"builtinKind": 7}]},
                    {"type": 0, "devices": [{"builtinKind": 7}]}
                ]
            }))
            .unwrap(),
    )
}

fn view(song: &ProjectSession, slot: usize) -> f64 {
    song.document().manifest()["tracks"][0]["devices"][slot]["params"][26]
        .as_f64()
        .unwrap_or(0.0)
}

#[test]
fn f1376_xl_dock_moves_the_graph_and_preserves_edits_and_preset_view() {
    let mut song = session();
    let track = song.track_id(0).unwrap();
    let device = song.device_id(track, DeviceKind::Audio, 1).unwrap();
    let mut dock = Dock::new();
    dock.editor.select_one(Some(device));

    let (large, _) = dock.draw(&song, track, vec![]);
    // Both cards of the row are open (DeviceChainView.cs:230). This one is the second.
    let [_, l] = &plots(&large)[..] else {
        panic!("expected the L graphs of both cards")
    };
    let activate = click(&large, "XL device view");
    let (_, edits) = dock.draw(&song, track, vec![activate]);
    song.apply(song.stamp(), &edits).unwrap();
    assert_eq!(view(&song, 1), 2.0);

    let (expanded, no_edits) = dock.draw(&song, track, vec![]);
    assert!(no_edits.is_empty());
    let [xl, _] = plots(&expanded)[..] else {
        panic!("expected one XL graph over the other card")
    };
    assert!(xl.width() > l.width() + 100.0 && xl.height() > l.height() + 50.0);
    let place = editor::text_position(&expanded.shapes, "Show XL editor above");
    assert!(xl.bottom() < place.y);
    let after_size = song.document().manifest().clone();

    let start = xl.center();
    let end = start + vec2(-xl.width() * 0.2, -20.0);
    assert!(
        dock.draw(
            &song,
            track,
            vec![Event::PointerMoved(start), pointer(start, true)]
        )
        .1
        .is_empty()
    );
    assert!(
        dock.draw(&song, track, vec![Event::PointerMoved(end)])
            .1
            .is_empty()
    );
    let (_, edits) = dock.draw(&song, track, vec![pointer(end, false)]);
    assert!(edits.iter().any(|edit| matches!(
        edit,
        Command::SetDeviceParameter { device: target, index: 0, value }
            if *target == device && *value < 0.5
    )));
    song.apply(song.stamp(), &edits).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(*song.document().manifest(), after_size);

    let (expanded, _) = dock.draw(&song, track, vec![]);
    let next = click(&expanded, "Next preset");
    let (_, edits) = dock.draw(&song, track, vec![next]);
    assert!(matches!(&edits[..], [Command::ApplyDevicePreset { .. }]));
    song.apply(song.stamp(), &edits).unwrap();
    assert_eq!(view(&song, 1), 2.0);

    let mut reopened = Dock::new();
    reopened.size = vec2(240.0, 350.0);
    let reopened_song = ProjectSession::new(song.document().clone());
    let reopened_track = reopened_song.track_id(0).unwrap();
    let (narrow, edits) = reopened.draw(&reopened_song, reopened_track, vec![]);
    assert!(edits.is_empty());
    let [graph] = plots(&narrow)[..] else {
        panic!("expected one narrow XL graph")
    };
    assert!(graph.width() > 100.0 && graph.right() <= reopened.size.x);
    let close = click(&narrow, "Close XL");
    let (_, edits) = reopened.draw(&reopened_song, reopened_track, vec![close]);
    assert!(matches!(
        &edits[..],
        [Command::SetDeviceParameter {
            index: 26,
            value: 0.0,
            ..
        }]
    ));
}

#[test]
fn f1376_xl_dock_replaces_its_owner_and_can_pop_out() {
    let mut song = session();
    let track = song.track_id(0).unwrap();
    let first = song.device_id(track, DeviceKind::Audio, 0).unwrap();
    song.apply(
        song.stamp(),
        &[Command::SetDeviceParameter {
            device: first,
            index: 26,
            value: 2.0,
        }],
    )
    .unwrap();

    let mut dock = Dock::new();
    let (first_xl, _) = dock.draw(&song, track, vec![]);
    let other = click(&first_xl, "XL device view");
    let (_, edits) = dock.draw(&song, track, vec![other]);
    song.apply(song.stamp(), &edits).unwrap();
    assert_eq!([view(&song, 0), view(&song, 1)], [0.0, 2.0]);
    song.undo(song.stamp()).unwrap();
    assert_eq!([view(&song, 0), view(&song, 1)], [2.0, 0.0]);
    song.redo(song.stamp()).unwrap();

    let (elsewhere, _) = dock.draw(&song, song.track_id(1).unwrap(), vec![]);
    assert!(editor::find_text_position(&elsewhere.shapes, "Close XL").is_none());
    let (expanded, _) = dock.draw(&song, track, vec![]);
    let [graph, _] = plots(&expanded)[..] else {
        panic!("expected the new owner's XL graph over the other card")
    };
    let pop_out = click_above(
        &expanded,
        "Open this device in a separate window",
        f64::from(graph.top()),
    );
    let (_, edits) = dock.draw(&song, track, vec![pop_out]);
    assert!(matches!(
        &edits[..],
        [Command::SetDeviceParameter {
            index: 26,
            value: 0.0,
            ..
        }]
    ));
    song.apply(song.stamp(), &edits).unwrap();
    assert_eq!(view(&song, 1), 0.0);
    dock.draw(&song, track, vec![]);
    let (detached, edits) = dock.draw(&song, track, vec![]);
    assert!(edits.is_empty());
    assert!(editor::find_text_position(&detached.shapes, "Envelope").is_some());
    assert!(editor::find_text_position(&detached.shapes, "Show XL editor above").is_none());
}

#[test]
fn f1330_f1433_eq_sizes_move_the_single_graph_and_expand_the_detached_inspector() {
    for (kind, index, details) in [(0, 63, "Pink target"), (13, 92, "3 ms lookahead")] {
        let mut song = ProjectSession::new(ProjectDocument::new().with_manifest(serde_json::json!({
            "formatVersion":39,"tracks":[{"type":0, "devices":[{"builtinKind":kind}]},{"type":0,"name":"Key bus"}]
        })).unwrap());
        let track = song.track_id(0).unwrap();
        let mut dock = Dock::new();
        dock.editor
            .select_one(song.device_id(track, DeviceKind::Audio, 0));
        let graph = |out: &FullOutput| {
            let graphs = plots(out)
                .into_iter()
                .filter(|rect| rect.height() >= 120. && rect.width() > 100.)
                .collect::<Vec<_>>();
            assert_eq!(graphs.len(), 1, "{kind}: {graphs:?}");
            graphs[0]
        };
        let (large, _) = dock.draw(&song, track, vec![]);
        let l = graph(&large);
        let (_, edits) = dock.draw(&song, track, vec![click(&large, "Small device view")]);
        song.apply(song.stamp(), &edits).unwrap();
        let (small, _) = dock.draw(&song, track, vec![]);
        let s = graph(&small);
        assert!(s.width() <= 260. && s.height() < l.height());
        let (_, edits) = dock.draw(&song, track, vec![click(&small, "XL device view")]);
        song.apply(song.stamp(), &edits).unwrap();
        let saved = |song: &ProjectSession| {
            song.document().manifest()["tracks"][0]["devices"][0]["params"][index]
                .as_f64()
                .unwrap()
        };
        assert_eq!(saved(&song), 2.);
        song.undo(song.stamp()).unwrap();
        assert_eq!(saved(&song), 1.);
        song.redo(song.stamp()).unwrap();
        let (expanded, edits) = dock.draw(&song, track, vec![]);
        assert!(edits.is_empty());
        let xl = graph(&expanded);
        eprintln!(
            "EQ {kind} S {:?} / L {:?} / XL {:?}",
            s.size(),
            l.size(),
            xl.size()
        );
        assert!(xl.width() > l.width() + 100. && xl.height() > l.height() + 50.);
        assert!(xl.bottom() < editor::text_position(&expanded.shapes, "Audio Effects").y);
        let check_inspector = |out: &FullOutput, plot: Rect| {
            for text in ["Sidechain source", details] {
                let p = editor::text_position(&out.shapes, text);
                assert!(
                    p.x > plot.right() && p.x < 1050.,
                    "{text} {p:?} vs {plot:?}"
                );
            }
        };
        check_inspector(&expanded, xl);
        let before_route = song.document().manifest().clone();
        let press = |out: &FullOutput, name: &str| {
            let at = editor::text_position(&out.shapes, name);
            vec![
                Event::PointerMoved(at),
                pointer(at, true),
                pointer(at, false),
            ]
        };
        dock.draw(&song, track, press(&expanded, "Internal"));
        let (picker, _) = dock.draw(&song, track, vec![]);
        let (_, edits) = dock.draw(&song, track, press(&picker, "Key bus"));
        song.apply(song.stamp(), &edits).unwrap();
        assert_eq!(
            song.document().manifest()["tracks"][0]["devices"][0]["sidechainSource"],
            1
        );
        song.undo(song.stamp()).unwrap();
        assert_eq!(*song.document().manifest(), before_route);
        let (expanded, _) = dock.draw(&song, track, vec![]);
        let open = click_above(
            &expanded,
            "Open this device in a separate window",
            f64::from(xl.top()),
        );
        let (_, edits) = dock.draw(&song, track, vec![open]);
        song.apply(song.stamp(), &edits).unwrap();
        assert_eq!(saved(&song), 0.);
        dock.draw(&song, track, vec![]);
        let (detached, edits) = dock.draw(&song, track, vec![]);
        assert!(edits.is_empty());
        let popout = graph(&detached);
        eprintln!("EQ {kind} popout {:?}", popout.size());
        check_inspector(&detached, popout);
    }
}

#[test]
fn f1490_lens_sizes_keep_the_saved_graph_and_restore_the_docked_analyzer() {
    use crate::devices_editor::effect_panel::tests::{reopen, session};
    let mut song = session(22);
    let track = song.track_id(0).unwrap();
    let device = song.device_id(track, DeviceKind::Audio, 0).unwrap();
    let mut dock = Dock::new();
    dock.editor.select_one(Some(device));
    for (mode, control, index, value) in [
        (0., "Peak hold", 11, 0.),
        (0.5, "Single", 17, 1.),
        (1., "60 s", 29, 1.),
    ] {
        if mode != 0. {
            song.apply(
                song.stamp(),
                &[Command::SetDeviceParameter {
                    device,
                    index: 0,
                    value: mode,
                }],
            )
            .unwrap();
        }
        let before = song.document().manifest().clone();
        let (large, _) = dock.draw(&song, track, vec![]);
        let graph = plots(&large)[0];
        let (_, edits) = dock.draw(&song, track, vec![click(&large, "XL device view")]);
        song.apply(song.stamp(), &edits).unwrap();
        let mut xl = reopen(&song);
        assert_eq!(
            xl.document().manifest()["tracks"][0]["devices"][0]["params"][42],
            2.
        );
        let mut restored = Dock::new();
        let xl_track = xl.track_id(0).unwrap();
        let (expanded, edits) = restored.draw(&xl, xl_track, vec![]);
        assert!(edits.is_empty());
        let [plot] = plots(&expanded)[..] else {
            panic!("expected one XL plot")
        };
        assert!(plot.height() > graph.height() + 50. && plot.width() > graph.width() + 100.);
        assert!(plot.bottom() < editor::text_position(&expanded.shapes, "Audio Effects").y);
        editor::text_position(&expanded.shapes, "Show XL editor above");
        let pop_out = click_above(
            &expanded,
            "Open this device in a separate window",
            plot.top().into(),
        );
        let (_, edits) = restored.draw(&xl, xl_track, vec![pop_out]);
        assert!(matches!(
            edits[..],
            [Command::SetDeviceParameter {
                index: 42,
                value: 0.,
                ..
            }]
        ));
        xl.apply(xl.stamp(), &edits).unwrap();
        restored.draw(&xl, xl_track, vec![]);
        let (detached, edits) = restored.draw(&xl, xl_track, vec![]);
        assert!(edits.is_empty());
        assert!(editor::find_text_position(&detached.shapes, "Show XL editor above").is_none());
        editor::text_position(&detached.shapes, "Dock device editor");
        let (_, edits) = restored.draw(&xl, xl_track, vec![click(&detached, control)]);
        assert!(
            matches!(edits[..], [Command::SetDeviceParameter { index: i, value: v, .. }]
            if i == index && v == value),
            "{control}: {edits:?}"
        );
        xl.apply(xl.stamp(), &edits).unwrap();
        xl.undo(xl.stamp()).unwrap();
        assert_eq!(
            xl.document().manifest()["tracks"][0]["devices"][0]["params"][0],
            mode
        );

        let (expanded, _) = dock.draw(&song, track, vec![]);
        let (_, edits) = dock.draw(
            &song,
            track,
            vec![click_above(
                &expanded,
                "Small device view",
                plot.top().into(),
            )],
        );
        song.apply(song.stamp(), &edits).unwrap();
        let (small, _) = dock.draw(&song, track, vec![]);
        assert!(plots(&small)[0].width() <= 260.);
        editor::text_position(&small.shapes, "Smooth %");
        assert!(editor::find_text_position(&small.shapes, "Waterfall").is_none());
        assert_eq!(
            song.document().manifest()["tracks"][0]["devices"][0]["params"][0],
            mode
        );
        song.undo(song.stamp()).unwrap();
        song.undo(song.stamp()).unwrap();
        assert_eq!(song.document().manifest(), &before);
    }
}
