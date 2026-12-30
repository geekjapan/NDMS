// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use egui::accesskit::{Action as AccessAction, ActionRequest, Node, NodeId};
use egui::{Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, Shape};
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;
use serde_json::json;

struct Harness {
    app: Desktop,
    ctx: Context,
}

impl Harness {
    fn new(document: ProjectDocument) -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        install_offscreen(&ctx, false);
        let mut app = Desktop::empty(None, Vec::new());
        app.replace(document, &ctx);
        app.workspace
            .as_mut()
            .unwrap()
            .arrangement
            .zoom_at(72.0 / 28.0, 0.0);
        Self { app, ctx }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.frame_at_width(1440.0, events)
    }

    fn frame_at_width(&mut self, width: f32, events: Vec<Event>) -> FullOutput {
        self.ctx.run(
            RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 800.0))),
                ..Default::default()
            },
            |ctx| {
                let mut actions = Vec::new();
                self.app.draw(ctx, &mut actions);
                for action in actions {
                    self.app.dispatch(action, ctx);
                }
            },
        )
    }

    fn click(&mut self, at: Pos2) -> FullOutput {
        self.frame(vec![Event::PointerMoved(at), pointer(at, true)]);
        self.frame(vec![pointer(at, false)]);
        self.frame(vec![])
    }

    fn session(&self) -> &ndms_session::ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
    }

    fn drag(&mut self, label: &str, delta: egui::Vec2, expected: f64) {
        let at = bounds(node(&self.frame(vec![]), label).1).center();
        self.frame(vec![Event::PointerMoved(at), pointer(at, true)]);
        let first = at + delta * 0.5;
        self.frame(vec![Event::PointerMoved(first)]);
        let end = at + delta;
        let stamp = self.session().stamp();
        let preview = self.frame(vec![Event::PointerMoved(end)]);
        assert_eq!(node(&preview, label).1.numeric_value(), Some(expected));
        assert_eq!(self.session().stamp(), stamp);
        self.frame(vec![pointer(end, false)]);
    }
}

fn node<'a>(output: &'a FullOutput, label: &str) -> (NodeId, &'a Node) {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find_map(|(id, node)| (node.label() == Some(label)).then_some((*id, node)))
        .unwrap_or_else(|| panic!("missing {label}"))
}

fn bounds(node: &Node) -> Rect {
    let rect = node.bounds().unwrap();
    Rect::from_min_max(
        pos2(rect.x0 as f32, rect.y0 as f32),
        pos2(rect.x1 as f32, rect.y1 as f32),
    )
}

fn pointer(at: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos: at,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::NONE,
    }
}

fn access(output: &FullOutput, label: &str, action: AccessAction) -> Event {
    Event::AccessKitActionRequest(ActionRequest {
        target: node(output, label).0,
        action,
        data: None,
    })
}

fn text_position(output: &FullOutput, text: &str, region: Rect) -> Option<Pos2> {
    fn find(shape: &Shape, text: &str, region: Rect) -> Option<Pos2> {
        match shape {
            Shape::Text(shape) if shape.galley.text() == text && region.contains(shape.pos) => {
                Some(shape.pos)
            }
            Shape::Vec(children) => children.iter().find_map(|shape| find(shape, text, region)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|entry| find(&entry.shape, text, region.intersect(entry.clip_rect)))
}

const POSITION: &str = "Switch between bars and time";
const BPM: &str = "Tempo in BPM";
const NUMERATOR: &str = "Time signature numerator";
const DENOMINATOR: &str = "Time signature denominator";

#[test]
fn f0120_position_and_rulers_switch_using_meter_and_integrated_tempo() {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["meterMarkers"] = json!([
        {"bar": 0, "numerator": 4, "denominator": 4},
        {"bar": 2, "numerator": 3, "denominator": 8}
    ]);
    manifest["master"]["automation"] = json!([{"target": 6, "points": [
        {"beat": 0, "value": 120}, {"beat": 4, "value": 120}, {"beat": 4, "value": 60}
    ]}]);
    manifest["tracks"] = json!([{"type": 1, "name": "Lead", "midiClips": [
        {"name": "Phrase", "startBeat": 4, "lengthBeats": 12, "notes": [
            {"pitch": 60, "start": 0.5, "length": 1}
        ]}
    ]}]);
    let mut ui = Harness::new(doc.with_manifest(manifest).unwrap());
    ui.app.dispatch(Action::Seek(9.25), &ui.ctx);
    let initial = ui.frame(vec![]);
    let clip = bounds(node(&initial, "Phrase").1).center();
    ui.app.editor_visible = true;
    ui.click(clip);
    assert!((4.0..16.0).contains(&ui.app.playback.beat));
    assert_ne!(ui.app.playback.beat, 9.25);
    ui.app.dispatch(Action::Seek(9.25), &ui.ctx);
    let bars = ui.frame(vec![]);
    let position = bounds(node(&bars, POSITION).1);
    let ruler = bounds(node(&bars, "Seek using time ruler").1);
    assert!(text_position(&bars, "3.3.50 bars", position).is_some());
    let bar = text_position(&bars, "3", ruler).expect("third bar after tempo change");
    assert!((bar.x - (ruler.left() + 6.0 * 144.0 + 5.0)).abs() < 1.0);
    assert!(text_position(&bars, "Lead / Phrase", ui.ctx.content_rect()).is_some());

    let time = ui.click(position.center());
    assert!(text_position(&time, "0:07.250 time", position).is_some());
    let tick = text_position(&time, "0:05", ruler)
        .or_else(|| text_position(&time, "0:05.0", ruler))
        .expect("seconds ruler after tempo step");
    assert!((tick.x - (ruler.left() + 5.0 * 144.0 + 4.0)).abs() < 1.0);
    assert!(text_position(&time, "3", ruler).is_none());
    let clip_dock = Rect::from_min_max(pos2(0.0, 540.0), pos2(1440.0, 800.0));
    assert!(
        ["0:02", "0:02.0", "0:02.00"]
            .into_iter()
            .any(|text| { text_position(&time, text, clip_dock).is_some() })
    );
    assert_eq!(ui.app.playback.beat, 9.25);
    assert!(!ui.session().can_undo());

    ui.frame(vec![access(&time, POSITION, AccessAction::Click)]);
    let bars_again = ui.frame(vec![]);
    assert!(text_position(&bars_again, "3.3.50 bars", position).is_some());
    assert!(text_position(&bars_again, "3", ruler).is_some());
    assert!(text_position(&bars_again, "0:05", ruler).is_none());
    assert!(text_position(&bars_again, "0:05.0", ruler).is_none());
}

#[test]
fn f0138_transport_drags_commit_one_edit_and_preserve_legacy_meter_parts() {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["timeSigNumerator"] = json!(7);
    manifest["transport"]["timeSigDenominator"] = json!(4);
    let mut ui = Harness::new(doc.with_manifest(manifest).unwrap());
    ui.app.dispatch(Action::Seek(6.25), &ui.ctx);
    ui.drag(BPM, vec2(50.0, -42.0), 141.0);
    assert_eq!(
        ui.session().document().manifest()["transport"]["bpm"],
        141.0
    );
    // The stopped playhead keeps its time: reference Transport.h 47-59.
    assert_eq!(ui.app.playback.beat, 6.25 * 141.0 / 120.0);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.session().playback_tempo().unwrap().bpm_at(0.0), 120.0);
    assert!(!ui.session().can_undo());
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert_eq!(ui.session().playback_tempo().unwrap().bpm_at(0.0), 141.0);

    ui.drag(DENOMINATOR, vec2(6.0, -10.0), 8.0);
    assert_eq!(
        ui.session().document().manifest()["transport"]["timeSigDenominator"],
        8
    );
    assert_eq!(
        ui.session().document().manifest()["transport"]["timeSigNumerator"],
        7
    );

    ui.drag(NUMERATOR, vec2(0.0, -80.0), 16.0);
    assert_eq!(
        ui.session().document().manifest()["transport"]["timeSigNumerator"],
        16
    );
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(
        ui.session().document().manifest()["transport"]["timeSigNumerator"],
        7
    );
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(
        ui.session().document().manifest()["transport"]["timeSigDenominator"],
        4
    );
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert_eq!(
        ui.session().document().manifest()["transport"]["timeSigDenominator"],
        8
    );
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert_eq!(
        ui.session().document().manifest()["transport"]["timeSigNumerator"],
        16
    );
}

#[test]
fn f0138_bar_lines_follow_a_signature_while_it_is_dragged() {
    let mut ui = Harness::new(ProjectDocument::new());
    ui.app.dispatch(Action::Seek(6.5), &ui.ctx);
    let bars = |ui: &Harness| {
        let song = &ui.app.workspace.as_ref().unwrap().song;
        let second = [&song.bars, &song.meter].map(|map| map.beat_at_bar(1));
        (second, song.meter.at_beat(0.0).marker.denominator)
    };
    let shown = |output: &FullOutput| node(output, POSITION).1.value().unwrap().to_owned();
    let start = ui.frame(vec![]);
    assert_eq!(
        (bars(&ui), shown(&start).as_str()),
        (([4.0, 4.0], 4), "2.3.50 bars")
    );
    let stamp = ui.session().stamp();

    let numerator = bounds(node(&start, NUMERATOR).1).center();
    let at = |steps: f32| Event::PointerMoved(numerator - vec2(0.0, 2.0 * steps));
    ui.frame(vec![at(0.0), pointer(numerator, true)]);
    ui.frame(vec![at(4.0)]);
    for (steps, second, position) in [(-1.0, 3.0, "3.1.50 bars"), (2.0, 6.0, "2.1.50 bars")] {
        ui.frame(vec![at(steps)]);
        let output = ui.frame(vec![]);
        assert_eq!(bars(&ui), ([second, second], 4));
        assert_eq!(shown(&output), position);
        assert_eq!(ui.session().stamp(), stamp);
        assert!(!ui.session().can_undo());
    }

    // Escape gives the saved signature back.
    ui.frame(vec![Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    ui.frame(vec![]);
    assert_eq!(bars(&ui), ([4.0, 4.0], 4));
    ui.frame(vec![pointer(numerator - vec2(0.0, 4.0), false)]);
    assert_eq!(ui.session().stamp(), stamp);

    // The written bar follows the lower number, and the release is one step.
    ui.drag(DENOMINATOR, vec2(0.0, -10.0), 8.0);
    ui.frame(vec![]);
    assert_eq!(bars(&ui), ([4.0, 2.0], 8));
    ui.app.dispatch(Action::Undo, &ui.ctx);
    ui.frame(vec![]);
    assert_eq!(bars(&ui), ([4.0, 4.0], 4));
    assert!(!ui.session().can_undo());
}

#[test]
fn f0075_bpm_entry_keeps_the_exported_sample_through_history_and_reopen() {
    let folder = tempfile::tempdir().unwrap();
    let bundle = folder.path().join("Tempo.nota");
    std::fs::create_dir_all(bundle.join("samples")).unwrap();
    let mut audio = ndms_media::Audio {
        sample_rate: 48_000,
        frames: vec![[0.; 2]; 12_000],
    };
    audio.frames[257] = [0.5, -0.25];
    audio.write_wav(&bundle.join("samples/pulse.wav")).unwrap();
    let mut manifest = ProjectDocument::new().manifest().clone();
    manifest["transport"]["bpm"] = json!(120);
    manifest["tracks"] = json!([{"type": 0, "audioClips": [
        {"sample":"samples/pulse.wav", "startBeat":8, "lengthFrames":12000}
    ]}]);
    std::fs::write(bundle.join("project.json"), manifest.to_string()).unwrap();
    let export = |doc: &ProjectDocument, name: &str| {
        let path = folder.path().join(name);
        ndms_export::export_mix(
            doc,
            &path,
            &ndms_export::ExportOptions {
                sample_rate: 48_000,
                block_size: 127,
                ..Default::default()
            },
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        ndms_media::Audio::read(&path).unwrap().frames
    };
    let original = ProjectDocument::open(&bundle).unwrap();
    let before = export(&original, "before.wav");
    assert_eq!(before.iter().position(|f| *f != [0.; 2]), Some(192_257));

    let mut ui = Harness::new(original);
    let field = bounds(node(&ui.frame(vec![]), BPM).1).center();
    ui.click(field);
    ui.frame(vec![Event::Text("60".into())]);
    ui.frame(vec![Event::Key {
        key: Key::Enter,
        physical_key: Some(Key::Enter),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    let check = |ui: &Harness, bpm: f64, beat: f64| {
        let song = ui.session().document().manifest();
        assert_eq!(song["transport"]["bpm"].as_f64(), Some(bpm));
        assert_eq!(
            song["tracks"][0]["audioClips"][0]["startBeat"].as_f64(),
            Some(beat)
        );
    };
    check(&ui, 60., 4.);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    check(&ui, 120., 8.);
    ui.app.dispatch(Action::Redo, &ui.ctx);
    check(&ui, 60., 4.);
    let saved = folder.path().join("Reopen.nota");
    ndms_storage::save_as(ui.session().document(), &saved).unwrap();
    let reopened = ProjectDocument::open(&saved).unwrap();
    assert!(export(&reopened, "after.wav") == before);
}

#[test]
fn f0138_meter_map_owns_the_active_signature_and_bpm_typing_keeps_precision() {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["transport"]["meterMarkers"] = json!([
        {"bar": 0, "numerator": 4, "denominator": 4},
        {"bar": 1, "numerator": 5, "denominator": 32}
    ]);
    manifest["master"]["automation"] =
        json!([{"target": 6, "points": [{"beat": 0, "value": 145.0}]}]);
    let mut ui = Harness::new(doc.with_manifest(manifest.clone()).unwrap());
    ui.app.dispatch(Action::Seek(4.25), &ui.ctx);
    let initial = ui.frame(vec![]);
    let (_, denominator) = node(&initial, DENOMINATOR);
    assert_eq!(denominator.numeric_value(), Some(32.0));
    assert!(denominator.is_disabled());
    let (_, numerator) = node(&initial, NUMERATOR);
    assert_eq!(numerator.numeric_value(), Some(5.0));
    assert!(numerator.is_disabled());

    let field = bounds(node(&initial, BPM).1).center();
    ui.frame(vec![Event::PointerMoved(field), pointer(field, true)]);
    ui.frame(vec![Event::PointerMoved(field + vec2(54.0, 0.0))]);
    ui.frame(vec![pointer(field + vec2(54.0, 0.0), false)]);
    assert!(!ui.session().tempo_overridden());
    assert!(!ui.session().can_undo());

    ui.click(field);
    ui.frame(vec![Event::Text("151.37".into())]);
    ui.frame(vec![Event::Key {
        key: Key::Enter,
        physical_key: Some(Key::Enter),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    assert!(ui.session().tempo_overridden());
    assert_eq!(ui.session().manual_tempo_bpm(), Some(151.37));
    assert_eq!(
        ui.session().document().manifest()["master"]["automation"],
        manifest["master"]["automation"]
    );
}

#[test]
fn f0120_audio_ruler_tracks_the_played_origin_in_source_and_reversed_warp_views() {
    const SAMPLE: &str = "samples/pulse.wav";
    // The reversed view mirrors source beat 6 of 8 to x = 1 - 6/8 (Nota's FracToX).
    for (warped, reversed, start_x) in [
        (false, false, 0.0),
        (true, false, 0.125),
        (true, true, 0.25),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("transport.nota");
        std::fs::create_dir_all(bundle.join("samples")).unwrap();
        let audio = ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.0; 2]; 192_000],
        };
        audio.write_wav(&bundle.join(SAMPLE)).unwrap();
        let mut manifest = ProjectDocument::new().manifest().clone();
        let mut clip =
            json!({"name": "Pulse", "sample": SAMPLE, "startBeat": 4, "lengthFrames": 192000});
        if warped {
            clip["warpEnabled"] = json!(1);
            clip["warpMode"] = json!(0);
            clip["warpBeats"] = json!(8);
            clip["warpPlayStart"] = json!(1);
            clip["warpPlayEnd"] = json!(6);
            clip["warpMarkers"] = json!([{"src":0,"beat":0}, {"src":192000,"beat":8}]);
            clip["reversed"] = json!(reversed);
        }
        manifest["tracks"] = json!([{"type": 0, "audioClips": [clip]}]);
        std::fs::write(
            bundle.join("project.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let session = ndms_session::ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        let mut assets = crate::song::Assets::empty(false);
        assets.waveforms.insert(
            SAMPLE.into(),
            Ok(std::sync::Arc::new(crate::song::Waveform::from_audio(
                audio,
            ))),
        );
        let song = crate::song::Song::read(&session, &assets);
        let ctx = Context::default();
        install_offscreen(&ctx, false);
        let selection = crate::arrangement::Selection {
            track: session.track_id(0).unwrap(),
            clip: Some(0),
        };
        let mut editor = crate::editor::Editor::default();
        let mut render = |show_time| {
            editor.show_time = show_time;
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 400.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        assert!(
                            editor
                                .show(ui, &session, &song, &assets, Some(selection), 4.0)
                                .is_empty()
                        );
                    });
                },
            )
        };
        let bars = render(false);
        let time = render(true);
        let rect = time
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                Shape::Rect(shape)
                    if shape.fill == color(WELL)
                        && shape.rect.width() > 500.0
                        && shape.rect.width() < 560.0
                        && shape.rect.height() > 100.0 =>
                {
                    Some(shape.rect)
                }
                _ => None,
            })
            .expect("waveform");
        let bar = text_position(&bars, "2", rect).expect("bar two at the clip start");
        let tick = ["0:02.0", "0:02.00", "0:02"]
            .into_iter()
            .find_map(|label| text_position(&time, label, rect))
            .expect("two seconds at the clip start");
        let expected_x = rect.left() + rect.width() * start_x + 4.0;
        assert!((bar.x - expected_x).abs() < 1.0);
        assert!((tick.x - expected_x).abs() < 1.0);
        assert!(text_position(&time, "2", rect).is_none());
    }
}

const TEMPO_ARM: &str = "Automation Record";

#[test]
fn f0075_armed_drag_writes_a_master_tempo_pass_and_undoes_once() {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["master"]["automation"] = json!([
        {"target": 1, "points": [{"beat": 0, "value": 0.2, "curve": 0}]},
        {"target": 6, "points": [
            {"beat": 0, "value": 120, "curve": 0},
            {"beat": 6, "value": 120, "curve": 0},
            {"beat": 8, "value": 90, "curve": 0}
        ]}
    ]);
    let document = doc.with_manifest(manifest.clone()).unwrap();
    let mut ui = Harness::new(document);
    let initial = ui.frame(vec![]);
    let arm = bounds(node(&initial, TEMPO_ARM).1).center();
    ui.click(arm);
    let armed = ui.frame(vec![]);
    let field = bounds(node(&armed, BPM).1).center();

    ui.app.playback.playing = true;
    ui.app.playback.beat = 1.0;
    ui.frame(vec![Event::PointerMoved(field), pointer(field, true)]);
    let first = field + vec2(0.0, -40.0);
    ui.app.playback.beat = 2.0;
    let preview = ui.frame(vec![Event::PointerMoved(first)]);
    assert_eq!(node(&preview, BPM).1.numeric_value(), Some(140.0));
    ui.app.playback.beat = 2.5;
    ui.frame(vec![]);
    let last = field + vec2(0.0, -80.0);
    ui.app.playback.beat = 3.0;
    ui.frame(vec![Event::PointerMoved(last)]);
    assert_eq!(ui.session().document().manifest(), &manifest);
    assert!(!ui.session().can_undo());
    ui.app.playback.beat = 4.0;
    ui.frame(vec![pointer(last, false)]);

    let stored = ui.session().document().manifest();
    let map = ui.session().playback_tempo().unwrap();
    assert!(ui.session().tempo_automated());
    assert_eq!(stored["transport"]["bpm"], manifest["transport"]["bpm"]);
    assert_eq!(
        stored["master"]["automation"][0],
        manifest["master"]["automation"][0]
    );
    assert_eq!(map.bpm_at(1.0), 120.0);
    assert_eq!(map.seconds_at(2.0), 1.0);
    assert_eq!(map.bpm_before(2.0), 120.0);
    assert_eq!(map.bpm_at(2.0), 140.0);
    assert_eq!(map.bpm_at(2.5), 140.0);
    assert_eq!(map.bpm_at(3.0), 160.0);
    assert_eq!(map.bpm_at(4.0), 160.0);
    assert_eq!(map.bpm_at(6.0), 120.0);
    assert_eq!(map.bpm_at(8.0), 90.0);
    assert_eq!(ui.app.playback.beat, 4.0);

    let saved = tempfile::tempdir().unwrap();
    let path = saved.path().join("tempo.nota");
    crate::files::save_copy(ui.session().document(), &path, false).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(TempoMap::from_manifest(reopened.manifest()).unwrap(), map);

    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.session().document().manifest(), &manifest);
    assert!(!ui.session().can_undo());
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert_eq!(ui.session().playback_tempo().unwrap(), map);
}

#[test]
fn f1022_transport_record_writes_pointer_and_controller_automation_without_a_take() {
    use egui::accesskit::Toggled;
    use ndms_session::Command;

    // Record arms an audio or instrument row (TransportViewModel.cs 217-223), a return never.
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"tracks":[{"type":2,"returnIndex":0,"volume":1.0}]
        }))
        .unwrap();
    let mut ui = Harness::new(doc);
    let before = ui.session().document().manifest().clone();

    let initial = ui.frame(vec![]);
    let record = bounds(node(&initial, "Record").1).center();
    let armed = ui.click(record);
    assert_eq!(node(&armed, "Record").1.toggled(), Some(Toggled::True));
    assert_eq!(node(&armed, TEMPO_ARM).1.toggled(), Some(Toggled::False));
    assert!(!ui.app.playback.playing);
    assert!(!ui.app.recording.busy());
    assert_eq!(ui.session().document().manifest(), &before);

    ui.app.playback.playing = true;
    ui.app.playback.beat = 2.0;
    ui.drag(BPM, vec2(0.0, -40.0), 140.0);
    assert_eq!(ui.session().playback_tempo().unwrap().bpm_at(2.0), 140.0);
    let after_pointer = ui.session().document().manifest().clone();

    let track = ui.session().track_id(0).unwrap();
    ui.app.playback.beat = 3.0;
    ui.app.dispatch(
        Action::ControllerCommands(vec![Command::SetVolume { track, value: 0.5 }]),
        &ui.ctx,
    );
    assert_eq!(ui.session().document().manifest(), &after_pointer);
    ui.app.playback.beat = 4.0;
    ui.app.dispatch(Action::Stop, &ui.ctx);

    let stopped = ui.frame(vec![]);
    assert_eq!(node(&stopped, "Record").1.toggled(), Some(Toggled::False));
    assert_eq!(
        ui.session().document().manifest()["tracks"][0]["automation"][0]["points"],
        json!([{"beat":3.0,"value":1.0}, {"beat":3.0,"value":0.5}, {"beat":4.0,"value":0.5}])
    );
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.session().document().manifest(), &after_pointer);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.session().document().manifest(), &before);
    assert!(!ui.session().can_undo());
}

#[test]
fn f1022_transport_record_off_keeps_playback_and_explicit_automation_armed() {
    use egui::accesskit::Toggled;
    use ndms_session::Command;

    let mut ui = Harness::new(ProjectDocument::new());
    let initial = ui.frame(vec![]);
    ui.click(bounds(node(&initial, TEMPO_ARM).1).center());
    ui.app.playback.playing = true;
    ui.app.playback.beat = 2.0;
    let explicit = ui.frame(vec![]);
    let record = bounds(node(&explicit, "Record").1).center();
    ui.click(record);

    ui.app.dispatch(
        Action::ControllerCommands(vec![Command::SetMasterPan { pan: 0.5 }]),
        &ui.ctx,
    );
    ui.app.playback.beat = 3.0;
    let off = ui.click(record);
    assert_eq!(node(&off, "Record").1.toggled(), Some(Toggled::False));
    assert_eq!(node(&off, TEMPO_ARM).1.toggled(), Some(Toggled::True));
    assert!(ui.app.playback.playing);
    assert_eq!(
        ui.session().document().manifest()["master"]["automation"][0]["points"]
            .as_array()
            .unwrap()
            .last(),
        Some(&json!({"beat":3.0,"value":0.5}))
    );
}

fn transport_pass_across_edit(tempo_conflict: bool) -> (Harness, Pos2, serde_json::Value) {
    use ndms_session::Command;
    // Record arms an audio or instrument row (TransportViewModel.cs 217-223), a return never.
    let doc = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,"tracks":[{"type":2,"returnIndex":0,"volume":1.0}]
        }))
        .unwrap();
    let mut ui = Harness::new(doc);
    let initial = ui.frame(vec![]);
    let track = ui.session().track_id(0).unwrap();
    ui.click(bounds(node(&initial, "Record").1).center());
    ui.app.playback.playing = true;
    ui.app.playback.beat = 2.0;
    let playing = ui.frame(vec![]);
    let field = bounds(node(&playing, BPM).1).center();
    ui.frame(vec![Event::PointerMoved(field), pointer(field, true)]);
    let moved = field + vec2(0.0, -40.0);
    ui.frame(vec![Event::PointerMoved(moved)]);
    ui.app.dispatch(
        Action::ControllerCommands(vec![Command::SetVolume { track, value: 0.5 }]),
        &ui.ctx,
    );
    assert!(!ui.session().can_undo());

    let edit = if tempo_conflict {
        Command::SetTempo { bpm: 130.0 }
    } else {
        Command::SetMute { track, value: true }
    };
    ui.app.dispatch(Action::Commands(vec![edit]), &ui.ctx);
    let after_edit = ui.session().document().manifest().clone();
    ui.frame(vec![]);
    ui.app.playback.beat = 3.0;
    (ui, moved, after_edit)
}

#[test]
fn f1022_transport_record_stop_finishes_compatible_writes_across_project_edits() {
    use egui::accesskit::Toggled;

    for tempo_conflict in [false, true] {
        let (mut ui, moved, after_edit) = transport_pass_across_edit(tempo_conflict);
        ui.app.dispatch(Action::Stop, &ui.ctx);
        let stopped = ui.frame(vec![pointer(moved, false)]);
        assert_eq!(node(&stopped, "Record").1.toggled(), Some(Toggled::False));
        assert!(!ui.app.playback.playing);
        assert_eq!(
            ui.session().document().manifest()["tracks"][0]["automation"][0]["points"],
            json!([{"beat":2.0,"value":1.0}, {"beat":2.0,"value":0.5}, {"beat":3.0,"value":0.5}])
        );
        let tempo = ui.session().playback_tempo().unwrap();
        let expected_bpm = if tempo_conflict { 130.0 } else { 140.0 };
        assert_eq!(tempo.bpm_at(2.0), expected_bpm);
        assert_eq!(tempo.bpm_at(3.0), expected_bpm);
        assert_eq!(
            ui.app.notice.as_ref().is_some_and(|notice| notice.error),
            tempo_conflict
        );

        ui.app.dispatch(Action::Undo, &ui.ctx);
        if !tempo_conflict {
            ui.app.dispatch(Action::Undo, &ui.ctx);
        }
        assert_eq!(ui.session().document().manifest(), &after_edit);
        assert_eq!(ui.session().can_undo(), tempo_conflict);
    }
}

#[test]
fn f1022_conflicting_drag_blocks_seek_but_never_prevents_stop() {
    for remote in [false, true] {
        for stop in [false, true] {
            let (mut ui, _, _) = transport_pass_across_edit(true);
            if remote {
                ui.app.mcp.port = 0;
                ui.app.mcp.allow_transport = true;
                ui.app.dispatch(Action::StartMcp, &ui.ctx);
                let (tool, args) = if stop {
                    ("stop", json!({}))
                } else {
                    ("seek", json!({"beat": 9.0}))
                };
                let reply = crate::mcp_host::test_call(&mut ui.app, &ui.ctx, tool, args, |_| {});
                ui.app.stop_mcp();
                assert_eq!(reply["result"]["isError"], !stop, "{reply}");
            } else {
                ui.app.dispatch(
                    if stop {
                        Action::Stop
                    } else {
                        Action::Seek(9.0)
                    },
                    &ui.ctx,
                );
            }
            assert_eq!(ui.app.playback.playing, !stop);
            assert_eq!(ui.app.tempo_recording.transport_armed, !stop);
            if !stop {
                assert_eq!(ui.app.playback.beat, 3.);
            }
            assert_eq!(ui.session().playback_tempo().unwrap().bpm_at(3.), 130.);
            assert_eq!(
                ui.session().document().manifest()["tracks"][0]["automation"][0]["points"][2],
                json!({"beat":3.0,"value":0.5})
            );
            assert!(
                ui.app
                    .notice
                    .as_ref()
                    .is_some_and(|n| n.error && n.message.contains("Could not record tempo"))
            );
        }
    }
}

#[test]
fn f1022_revoked_output_reports_a_discarded_tempo_drag_and_flushes_the_controller() {
    let (mut ui, _, _) = transport_pass_across_edit(true);
    ui.app.playback.playing = false;
    ui.app.finish_revoked_output(
        &ui.ctx,
        "Rack plug-in approval revoked. Audio output stopped.",
    );
    assert!(!ui.app.tempo_recording.transport_armed);
    let notice = ui.app.notice.as_ref().unwrap();
    assert!(notice.error);
    assert!(notice.message.contains("approval revoked"));
    assert!(notice.message.contains("Could not record tempo"));
    assert_eq!(
        ui.session().document().manifest()["tracks"][0]["automation"][0]["points"][2],
        json!({"beat":3.0,"value":0.5})
    );
}

#[test]
fn f0075_cancelled_recording_has_no_effect_and_stopped_entry_is_manual() {
    let mut ui = Harness::new(ProjectDocument::new());
    let initial = ui.frame(vec![]);
    ui.click(bounds(node(&initial, TEMPO_ARM).1).center());
    let armed = ui.frame(vec![]);
    let field = bounds(node(&armed, BPM).1).center();
    let baseline = ui.session().document().manifest().clone();
    ui.app.playback.playing = true;
    ui.app.playback.beat = 2.0;
    ui.frame(vec![Event::PointerMoved(field), pointer(field, true)]);
    let end = field + vec2(0.0, -80.0);
    ui.frame(vec![Event::PointerMoved(end)]);
    ui.frame(vec![Event::Key {
        key: Key::Escape,
        physical_key: Some(Key::Escape),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
    ui.frame(vec![pointer(end, false)]);
    assert_eq!(ui.session().document().manifest(), &baseline);
    assert!(!ui.session().can_undo());

    ui.app.playback.playing = false;
    ui.drag(BPM, vec2(0.0, -60.0), 150.0);
    assert_eq!(ui.session().playback_tempo().unwrap().bpm_at(0.0), 150.0);
    assert!(!ui.session().tempo_automated());
}

#[test]
fn f1022_record_off_stops_writes_until_explicit_resume() {
    use egui::accesskit::Toggled;
    use ndms_session::Command;

    let mut ui = Harness::new(ProjectDocument::new());
    let initial = ui.frame(vec![]);
    let selected = ui.click(bounds(node(&initial, TEMPO_ARM).1).center());
    let record = bounds(node(&selected, "Record").1).center();
    ui.app.playback.playing = true;
    ui.app.playback.beat = 1.0;
    ui.click(record);
    let pan = |pan| Action::ControllerCommands(vec![Command::SetMasterPan { pan }]);
    ui.app.dispatch(pan(0.25), &ui.ctx);
    ui.app.playback.beat = 2.0;
    let off = ui.click(record);
    let lane = ui.session().document().manifest()["master"]["automation"].clone();
    assert_eq!(lane[0]["points"][2], json!({"beat":2.0,"value":0.25}));
    assert_eq!(node(&off, "Record").1.toggled(), Some(Toggled::False));
    assert_eq!(node(&off, TEMPO_ARM).1.toggled(), Some(Toggled::True));

    ui.app.playback.beat = 3.0;
    ui.app.dispatch(pan(-0.5), &ui.ctx);
    ui.app.playback.beat = 4.0;
    ui.app.dispatch(Action::Seek(5.0), &ui.ctx);
    assert_eq!(
        ui.session().document().manifest()["master"]["automation"],
        lane
    );
    assert!(ui.app.playback.playing);
    let paused = ui.frame(vec![]);
    ui.click(bounds(node(&paused, "Resume").1).center());
    let before = ui.session().document().manifest().clone();
    ui.app.dispatch(pan(0.75), &ui.ctx);
    ui.app.playback.beat = 6.0;
    ui.app.dispatch(Action::Stop, &ui.ctx);
    let after = ui.session().document().manifest().clone();
    assert_eq!(
        after["master"]["automation"][0]["points"]
            .as_array()
            .unwrap()
            .last(),
        Some(&json!({"beat":6.0,"value":0.75}))
    );
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(ui.session().document().manifest(), &before);
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert_eq!(ui.session().document().manifest(), &after);
    let saved = tempfile::tempdir().unwrap();
    let path = saved.path().join("pass.nota");
    crate::files::save_copy(ui.session().document(), &path, false).unwrap();
    let mut reopened = Harness::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(
        reopened.session().document().manifest()["master"]["automation"],
        after["master"]["automation"]
    );
    let initial = reopened.frame(vec![]);
    for label in ["Record", TEMPO_ARM] {
        assert_eq!(node(&initial, label).1.toggled(), Some(Toggled::False));
    }
}

#[test]
fn f1022_record_button_does_not_restart_writes_after_transport_interruption() {
    use ndms_session::Command;

    for stop in ["stop", "pause", "play-stop", "mcp", "output"] {
        let mut ui = Harness::new(ProjectDocument::new());
        ui.app.dispatch(Action::ToggleTempoRecording, &ui.ctx);
        ui.app.dispatch(
            Action::Recording(crate::record::RecordingAction::Toggle),
            &ui.ctx,
        );
        ui.app.playback.playing = true;
        ui.app.playback.beat = 1.0;
        ui.app.dispatch(
            Action::ControllerCommands(vec![Command::SetMasterPan { pan: 0.25 }]),
            &ui.ctx,
        );
        ui.app.playback.beat = 2.0;
        match stop {
            "stop" => ui.app.dispatch(Action::Stop, &ui.ctx),
            "pause" => ui.app.dispatch(Action::PlayPause, &ui.ctx),
            "play-stop" => ui.app.dispatch(Action::PlayStop, &ui.ctx),
            "mcp" => {
                ui.app.mcp.port = 0;
                ui.app.mcp.allow_transport = true;
                ui.app.dispatch(Action::StartMcp, &ui.ctx);
                let reply =
                    crate::mcp_host::test_call(&mut ui.app, &ui.ctx, "stop", json!({}), |_| {});
                ui.app.stop_mcp();
                assert_eq!(reply["result"]["isError"], false, "{reply}");
            }
            _ => {
                ui.app.playback.playing = false;
                ui.app.finish_revoked_output(&ui.ctx, "Output revoked");
            }
        }
        let lanes = ui.session().document().manifest()["master"]["automation"].clone();
        assert_eq!(
            lanes[0]["points"][2],
            json!({"beat":2.0,"value":0.25}),
            "{stop}"
        );
        assert!(!ui.app.playback.playing);
        ui.app.playback.playing = true;
        ui.app.playback.beat = 5.0;
        ui.drag(BPM, vec2(0.0, -40.0), 140.0);
        assert_eq!(
            ui.session().document().manifest()["master"]["automation"],
            lanes,
            "{stop}"
        );
        assert_eq!(ui.session().playback_tempo().unwrap().bpm_at(0.0), 140.0);
    }
}

#[test]
fn f1022_standalone_auto_rec_stays_visible_and_enabled_across_playback_restarts() {
    use egui::accesskit::Toggled;
    let mut ui = Harness::new(ProjectDocument::new());
    ui.app.dispatch(Action::ToggleTempoRecording, &ui.ctx);
    ui.app.playback.playing = true;
    ui.app.dispatch(Action::Stop, &ui.ctx);
    ui.app.playback.playing = true;
    ui.app.playback.beat = 5.0;
    let playing = ui.frame(vec![]);
    assert_eq!(node(&playing, TEMPO_ARM).1.toggled(), Some(Toggled::True));
    assert_eq!(node(&playing, "Record").1.toggled(), Some(Toggled::False));
    ui.drag(BPM, vec2(0.0, -40.0), 140.0);
    assert!(ui.session().tempo_automated());
    assert_eq!(ui.session().playback_tempo().unwrap().bpm_at(5.0), 140.0);
}

#[test]
fn f1022_count_in_cancel_releases_record_before_the_take_finishes() {
    for stop in ["pause", "record", "stop"] {
        cancel_count_in_with(stop);
    }
}

fn cancel_count_in_with(stop: &str) {
    use egui::accesskit::Toggled;
    let tmp = tempfile::tempdir().unwrap();
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39, "transport":{"bpm":120},
            "tracks":[{"type":0,"armed":true,"recordInput":-1}]
        }))
        .unwrap();
    let mut ui = Harness::new(document);
    ui.app.recording = crate::record::RecordingState::with_recovery_root(Some(tmp.path()));
    ui.app.recording.set_test_count_in(1);
    let session = &ui.app.workspace.as_ref().unwrap().session;
    ui.app.playback.connect_recording_test_clock(session);
    let before = session.stamp();
    ui.app.dispatch(Action::ToggleTempoRecording, &ui.ctx);
    let initial = ui.frame(vec![]);
    let recording = ui.click(bounds(node(&initial, "Record").1).center());
    assert_eq!(node(&recording, "Record").1.toggled(), Some(Toggled::True));
    assert!(ui.app.playback.slot_count_pending());
    let pan =
        || Action::ControllerCommands(vec![ndms_session::Command::SetMasterPan { pan: 0.25 }]);
    ui.app.dispatch(pan(), &ui.ctx);
    assert!(text_position(&recording, "Paused", Rect::EVERYTHING).is_none());
    match stop {
        "pause" => ui.app.dispatch(Action::PlayPause, &ui.ctx),
        button => {
            let label = if button == "record" { "Record" } else { "Stop" };
            let pos = bounds(node(&recording, label).1).center();
            let window = ui
                .ctx
                .memory(|memory| memory.area_rect(egui::Id::new("ndms recording")));
            assert!(
                !window.is_some_and(|rect| rect.contains(pos)),
                "{label} at {pos:?} covered by {window:?}"
            );
            ui.click(pos);
        }
    }
    let stopped = ui.frame(vec![]);
    assert_eq!(
        node(&stopped, "Record").1.toggled(),
        Some(Toggled::False),
        "stop via {stop}"
    );
    let deadline = Instant::now() + std::time::Duration::from_secs(2);
    while ui.app.recording.capturing() {
        ui.app.recording_tick(&ui.ctx);
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(ui.session().stamp(), before);
    assert!(!ui.session().can_undo());
    assert!(!ui.app.playback.slot_count_pending());
    ui.app.playback.playing = true;
    let playing = ui.frame(vec![]);
    node(&playing, "Resume");
    ui.app.dispatch(pan(), &ui.ctx);
    ui.app.dispatch(Action::Stop, &ui.ctx);
    assert!(ui.session().document().manifest()["master"]["automation"].is_null());
}

/// TransportViewModel.cs 347-365: the count-in takes the readout and its unit, in time
/// display too. The click still chooses what follows it.
#[test]
fn f0120_the_position_shows_the_count_in_until_the_take_starts() {
    let tmp = tempfile::tempdir().unwrap();
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion": 39, "transport": {"bpm": 120},
            "tracks": [{"type": 0, "armed": true, "recordInput": -1}]
        }))
        .unwrap();
    let mut ui = Harness::new(document);
    ui.app.recording = crate::record::RecordingState::with_recovery_root(Some(tmp.path()));
    ui.app.recording.set_test_count_in(2);
    let mut clock = crate::record::stepped::SteppedClock::connect(&mut ui.app);
    let region = bounds(node(&ui.frame(vec![]), POSITION).1);
    ui.app.dispatch(
        Action::Recording(crate::record::RecordingAction::Start),
        &ui.ctx,
    );
    let shows = |ui: &mut Harness, text: &str| {
        let output = ui.frame(vec![]);
        assert!(
            text_position(&output, text, region).is_some(),
            "{text}: {:?}",
            node(&output, POSITION).1.value()
        );
    };
    shows(&mut ui, "\u{2212}2.1 count-in");
    assert!(ui.app.playback.playing);
    // One beat is 24,000 frames, or 46.875 blocks.
    clock.render(47);
    shows(&mut ui, "\u{2212}2.2 count-in");
    ui.click(region.center());
    shows(&mut ui, "\u{2212}2.2 count-in");
    clock.render(47 * 3);
    shows(&mut ui, "\u{2212}1.1 count-in");
    ui.app.settings.current.language = Language::Japanese;
    let japanese = ui.frame(vec![]);
    let position = node(&japanese, "小節表示と時間表示を切り替え").1;
    assert_eq!(position.value(), Some("\u{2212}1.1 カウントイン"));
    ui.app.settings.current.language = Language::English;
    clock.run_until(&mut ui.app, "the take", |app| {
        !app.playback.slot_count_pending()
    });
    let output = ui.frame(vec![]);
    let value = node(&output, POSITION).1.value().unwrap();
    assert!(
        value.starts_with("0:00.") && value.ends_with(" time"),
        "{value}"
    );
    ui.app.dispatch(Action::Stop, &ui.ctx);
}

#[test]
fn f1022_tempo_drag_survives_loop_wrap_and_saves_its_release_or_stop() {
    let document = ProjectDocument::new()
        .with_manifest(json!({
            "formatVersion":39,
            "transport":{"bpm":120,"loopOn":true,"loopStart":2,"loopEnd":6},
            "master":{"automation":[{"target":6,"points":[
                {"beat":0,"value":120},{"beat":4,"value":120},{"beat":6,"value":120},{"beat":8,"value":90}
            ]}]}
        }))
        .unwrap();
    for stop in [false, true] {
        let mut ui = Harness::new(document.clone());
        let original = ui.session().document().manifest().clone();
        let initial = ui.frame(vec![]);
        ui.click(bounds(node(&initial, "Record").1).center());
        ui.app.playback.playing = true;
        ui.app.playback.beat = 5.;
        let field = bounds(node(&ui.frame(vec![]), BPM).1).center();
        ui.frame(vec![Event::PointerMoved(field), pointer(field, true)]);
        let first = field + vec2(0., -40.);
        let second = field + vec2(0., -80.);
        ui.frame(vec![Event::PointerMoved(first)]);
        ui.app.playback.beat = 5.75;
        ui.frame(vec![]);
        ui.app.playback.beat = 2.;
        ui.frame(vec![]);
        ui.app.playback.beat = 2.5;
        ui.frame(vec![Event::PointerMoved(second)]);
        assert_eq!(ui.session().document().manifest(), &original);
        ui.app.playback.beat = 3.;
        if stop {
            ui.app.dispatch(Action::Stop, &ui.ctx);
        }
        ui.frame(vec![pointer(second, false)]);
        let after = ui.session().document().manifest().clone();
        let map = ui.session().playback_tempo().unwrap();
        for (beat, bpm) in [
            (1., 120.),
            (2., 140.),
            (2.5, 160.),
            (3., 160.),
            (4., 120.),
            (5., 140.),
            (6., 140.),
            (8., 90.),
        ] {
            assert_eq!(map.bpm_at(beat), bpm, "beat {beat}, stop {stop}");
        }
        let points = after["master"]["automation"][0]["points"]
            .as_array()
            .unwrap();
        assert_eq!(
            points.iter().filter(|point| point["beat"] == 6.0).count(),
            1
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("loop-tempo.nota");
        crate::files::save_copy(ui.session().document(), &path, false).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        assert_eq!(TempoMap::from_manifest(reopened.manifest()).unwrap(), map);
        assert_eq!(
            reopened.manifest()["master"]["automation"],
            after["master"]["automation"]
        );
        ui.app.dispatch(Action::Undo, &ui.ctx);
        assert_eq!(ui.session().document().manifest(), &original);
        assert!(!ui.session().can_undo());
        ui.app.dispatch(Action::Redo, &ui.ctx);
        assert_eq!(ui.session().document().manifest(), &after);
    }
}

#[test]
fn f1022_narrow_transport_shows_auto_rec_pause_and_resume_without_opening_a_menu() {
    use egui::accesskit::Toggled;
    let mut ui = Harness::new(ProjectDocument::new());
    ui.app.dispatch(Action::ToggleTempoRecording, &ui.ctx);
    ui.app.playback.playing = true;
    let active = ui.frame_at_width(720., vec![]);
    assert!(text_position(&active, "AUTO REC", Rect::EVERYTHING).is_some());
    ui.app.dispatch(
        Action::Recording(crate::record::RecordingAction::Toggle),
        &ui.ctx,
    );
    ui.app.dispatch(Action::Stop, &ui.ctx);
    let paused = ui.frame_at_width(720., vec![]);
    assert!(text_position(&paused, "Paused", Rect::EVERYTHING).is_some());
    let pos = bounds(node(&paused, "Resume").1).center();
    assert!(pos.x < 720.);
    ui.frame_at_width(720., vec![Event::PointerMoved(pos), pointer(pos, true)]);
    ui.frame_at_width(720., vec![pointer(pos, false)]);
    let resumed = ui.frame_at_width(720., vec![]);
    assert_eq!(node(&resumed, TEMPO_ARM).1.toggled(), Some(Toggled::True));
    assert!(text_position(&resumed, "Paused", Rect::EVERYTHING).is_none());
}

#[test]
fn f1022_empty_tempo_lane_reopens_with_the_last_held_beat() {
    let mut ui = Harness::new(ProjectDocument::new());
    let initial = ui.frame(vec![]);
    ui.click(bounds(node(&initial, "Record").1).center());
    ui.app.playback.playing = true;
    ui.app.playback.beat = 2.;
    let field = bounds(node(&ui.frame(vec![]), BPM).1).center();
    ui.frame(vec![Event::PointerMoved(field), pointer(field, true)]);
    let moved = field + vec2(0., -40.);
    ui.frame(vec![Event::PointerMoved(moved)]);
    ui.app.playback.beat = 3.;
    ui.frame(vec![]);
    ui.app.playback.beat = 5.;
    ui.app.dispatch(Action::Stop, &ui.ctx);
    ui.frame(vec![pointer(moved, false)]);
    let saved = tempfile::tempdir().unwrap();
    let path = saved.path().join("held.nota");
    crate::files::save_copy(ui.session().document(), &path, false).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    let points = reopened.manifest()["master"]["automation"][0]["points"]
        .as_array()
        .unwrap();
    let held = points
        .iter()
        .filter(|p| p["value"] == 140.0)
        .map(|p| p["beat"].as_f64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(held, [2., 5.]);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert!(!ui.session().tempo_automated());
    ui.app.dispatch(Action::Redo, &ui.ctx);
    assert_eq!(
        ui.session().document().manifest()["master"],
        reopened.manifest()["master"]
    );
}

/// MiniFader.cs and MainWindow.axaml.cs:962-975.
#[test]
fn f2014_the_master_bar_shows_its_gain_types_resets_and_drags_from_where_it_is() {
    const MASTER: &str = "Master volume";
    let mut ui = Harness::new(ProjectDocument::new());
    let width = 2200.0;
    let master = |ui: &Harness| {
        ui.session().document().manifest()["transport"]["masterVolume"]
            .as_f64()
            .unwrap_or(1.0)
    };
    let press = |ui: &mut Harness, at: Pos2, modifiers: Modifiers| {
        let button = |pressed| Event::PointerButton {
            pos: at,
            pressed,
            button: PointerButton::Primary,
            modifiers,
        };
        let input = |events| RawInput {
            events,
            modifiers,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 800.0))),
            ..Default::default()
        };
        for events in [
            vec![Event::PointerMoved(at), button(true)],
            vec![button(false)],
        ] {
            let _ = ui.ctx.clone().run(input(events), |ctx| {
                let mut actions = Vec::new();
                ui.app.draw(ctx, &mut actions);
                for action in actions {
                    ui.app.dispatch(action, ctx);
                }
            });
        }
        ui.frame_at_width(width, vec![])
    };
    let enter = |ui: &mut Harness, text: &str| {
        ui.frame_at_width(width, vec![Event::Text(text.into())]);
        for pressed in [true, false] {
            ui.frame_at_width(
                width,
                vec![Event::Key {
                    key: Key::Enter,
                    physical_key: Some(Key::Enter),
                    pressed,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
            );
        }
        ui.frame_at_width(width, vec![])
    };
    ui.frame_at_width(width, vec![]);
    let output = ui.frame_at_width(width, vec![]);
    let bar = bounds(node(&output, MASTER).1);
    assert_eq!(bar.size(), vec2(120.0, 16.0));
    let text = text_position(&output, "0.0 dB", bar).expect("the gain is written in the bar");
    let start = ui.session().stamp();

    // Alt-click types anywhere on the bar, and the press itself changes nothing.
    let edge = pos2(bar.right() - 4.0, bar.center().y);
    press(&mut ui, edge, Modifiers::ALT);
    assert_eq!(ui.session().stamp(), start);
    let output = enter(&mut ui, "-6 dB");
    assert!((master(&ui) - 0.501_187).abs() < 1e-5, "{}", master(&ui));
    assert_eq!(ui.session().stamp().revision, start.revision + 1);
    assert!(text_position(&output, "−6.0 dB", bar).is_some());

    // The text of the field alone, or a value above the bar.
    let quiet = ui.session().stamp();
    press(&mut ui, edge, Modifiers::ALT);
    enter(&mut ui, "−6.0 dB");
    assert_eq!(ui.session().stamp(), quiet);
    press(&mut ui, edge, Modifiers::ALT);
    enter(&mut ui, "+20");
    assert_eq!(master(&ui), 1.5);

    // A double-click away from the text resets, in one step. The first click does nothing.
    let loud = ui.session().stamp();
    press(&mut ui, edge, Modifiers::NONE);
    assert_eq!(ui.session().stamp(), loud);
    press(&mut ui, edge, Modifiers::NONE);
    assert_eq!(master(&ui), 1.0);
    assert_eq!(ui.session().stamp().revision, loud.revision + 1);

    // On the text it types.
    ui.frame_at_width(width, vec![Event::PointerGone]);
    let unity = ui.session().stamp();
    let on_text = text + vec2(10.0, 6.0);
    press(&mut ui, on_text, Modifiers::NONE);
    press(&mut ui, on_text, Modifiers::NONE);
    assert_eq!(ui.session().stamp(), unity);
    enter(&mut ui, "-inf");
    assert_eq!(master(&ui), 0.0);
    ui.app.dispatch(Action::Undo, &ui.ctx.clone());
    assert_eq!(master(&ui), 1.0);

    // A drag moves the value by its own length and saves once. Escape gives it up.
    for (escape, expected) in [(true, 1.0), (false, 0.75)] {
        let before = ui.session().stamp();
        let from = bar.center();
        ui.frame_at_width(width, vec![Event::PointerMoved(from), pointer(from, true)]);
        for step in [10.0, 20.0] {
            let at = from - vec2(step, 0.0);
            ui.frame_at_width(width, vec![Event::PointerMoved(at)]);
        }
        let output = ui.frame_at_width(width, vec![]);
        assert!((node(&output, MASTER).1.numeric_value().unwrap() - 0.75).abs() < 1e-6);
        assert_eq!(ui.session().stamp(), before);
        if escape {
            ui.frame_at_width(
                width,
                vec![Event::Key {
                    key: Key::Escape,
                    physical_key: Some(Key::Escape),
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
            );
        }
        ui.frame_at_width(width, vec![pointer(from - vec2(20.0, 0.0), false)]);
        assert!((master(&ui) - expected).abs() < 1e-6, "{}", master(&ui));
    }
}
