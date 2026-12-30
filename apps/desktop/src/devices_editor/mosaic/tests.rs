// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Arc;

use eframe::egui::{Context, Event, FullOutput, Modifiers, Pos2, Shape, Vec2};
use ndms_engine::Renderer;
use ndms_media::Audio;
use ndms_project::{PreparedAudio, ProjectDocument};
use serde_json::json;

use super::*;
mod drops;
mod missing;
mod picker;
mod pitch_tools;
mod priority3;
mod sample_tools;
mod sounds;
use crate::devices_editor::{
    DeviceEditor,
    tests::{find_text_position, frame_with_events_at_height, test_context, text_position},
};

const PROGRAM: &str = "mosaic 1\nfile bundleSample:0\ngroup seq=2\ngroup\n\
    zone f=0 root=60 klo=56 khi=65 vlo=56 vhi=110 seq=1\n\
    zone f=0 root=61 klo=56 khi=65 vlo=56 vhi=110 seq=2 xvil=56 xvih=68\n\
    zone f=0 g=1 root=64 klo=64 khi=67 vlo=68 vhi=113\n\
    zone f=0 root=60 klo=56 khi=65 vlo=56 vhi=110 trig=1\n";

struct Harness {
    ctx: Context,
    editor: DeviceEditor,
    session: ProjectSession,
    track: TrackId,
}

impl Harness {
    fn new() -> Self {
        Self::with_sample(
            Audio {
                sample_rate: 48_000,
                frames: (0..4800)
                    .map(|i| [((i % 64) as f32 - 32.0) * 0.01; 2])
                    .collect(),
            },
            1,
        )
    }

    fn with_sample(audio: Audio, channels: u16) -> Self {
        let document = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{"type":1,"name":"Map test","instrument":{"kind":17},"midiClips":[{
                    "startBeat":0,"lengthBeats":1,
                    "notes":[{"pitch":60,"start":0,"length":1,"velocity":0.60}]
                }]}],
            }))
            .unwrap();
        let mut session = ProjectSession::new(document);
        let track = session.track_id(0).unwrap();
        let sample = PreparedAudio::stage(Arc::new(audio), channels).unwrap();
        let (preview, _) = session
            .preview_mosaic_program(
                session.stamp(),
                Some(track),
                "Map test",
                PROGRAM,
                vec![sample],
                &[],
            )
            .unwrap();
        session.commit_preview(preview).unwrap();
        Self::with_session(session)
    }

    fn with_session(session: ProjectSession) -> Self {
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        let editor = DeviceEditor {
            selected: Some(device),
            ..Default::default()
        };
        let ctx = test_context();
        ctx.enable_accesskit();
        Self {
            ctx,
            editor,
            session,
            track,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> (FullOutput, Vec<Command>) {
        frame_with_events_at_height(
            &self.ctx,
            &mut self.editor,
            &self.session,
            self.track,
            events,
            1000.0,
        )
    }

    fn render(&mut self) -> FullOutput {
        let (output, commands) = self.frame(vec![]);
        assert!(commands.is_empty());
        output
    }

    fn click(&mut self, pos: Pos2) -> FullOutput {
        let (_, commands) = self.frame(vec![Event::PointerMoved(pos), button(pos, true)]);
        assert!(commands.is_empty());
        let (output, commands) = self.frame(vec![button(pos, false)]);
        assert!(commands.is_empty());
        output
    }

    fn drag(&mut self, from: Pos2, offset: Vec2) -> FullOutput {
        assert!(
            self.frame(vec![Event::PointerMoved(from), button(from, true)])
                .1
                .is_empty()
        );
        let end = from + offset;
        let (preview, commands) = self.frame(vec![Event::PointerMoved(end)]);
        assert!(commands.is_empty());
        let (_, commands) = self.frame(vec![button(end, false)]);
        assert_eq!(commands.len(), 1);
        self.session.apply(self.session.stamp(), &commands).unwrap();
        preview
    }

    fn audition_frame(&mut self, events: Vec<Event>) -> Option<(usize, u8)> {
        let mut audition = None;
        let mut commands = Vec::new();
        self.editor.refresh(&self.session, Some(self.track));
        let _ = self.ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(940.0, 1000.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::SidePanel::right("device-test")
                    .exact_width(248.0)
                    .show(ctx, |ui| {
                        self.editor
                            .show(ui, &self.session, Some(self.track), &mut commands)
                    });
                audition = take_audition(ctx, &self.session).or(audition);
            },
        );
        assert!(commands.is_empty());
        audition
    }

    fn zones(&self) -> Vec<MosaicZoneLayout> {
        self.session.mosaic_zone_layout(self.track).unwrap()
    }
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::NONE,
    }
}

fn plot(output: &FullOutput) -> Rect {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Rect(shape)
                if shape.fill == theme::color(theme::WELL) && shape.rect.height() == 110.0 =>
            {
                Some(shape.rect)
            }
            _ => None,
        })
        .expect("the Mosaic card draws a full map")
}

fn selected_tile(output: &FullOutput, plot: Rect) -> Rect {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            // MosaicViews.cs:238.
            Shape::Rect(shape)
                if shape.stroke.width == 1.5
                    && shape.stroke.color == theme::role("AccentBright")
                    && plot.intersects(shape.rect) =>
            {
                Some(shape.rect)
            }
            _ => None,
        })
        .expect("the selected tile is outlined")
}

fn rendered_pcm(document: &ProjectDocument) -> Vec<[f32; 2]> {
    Renderer::prepare(document, 48_000)
        .unwrap()
        .render(2400, 120)
        .unwrap()
        .frames
}

#[test]
fn mosaic_map_moves_round_robin_preview_once_and_saves_playback_ranges() {
    let mut h = Harness::new();
    let zones = h.zones();
    let audible = rendered_pcm(h.session.document());
    assert!(audible.iter().flatten().any(|sample| sample.abs() > 0.001));

    let output = h.render();
    let tree = output.platform_output.accesskit_update.as_ref().unwrap();
    for label in ["Key low", "Key high", "Velocity low", "Velocity high"] {
        assert!(
            tree.nodes
                .iter()
                .any(|(_, node)| node.label() == Some(label)),
            "{label}"
        );
    }
    let plot = plot(&output);
    let tile = selected_tile(&output, plot);
    let picked = h.click(tile.center());
    text_position(&picked.shapes, "2 · C♯4");

    let step = vec2(plot.width() / 49.0, plot.height() / 128.0);
    let before = h.session.stamp();
    let preview = h.drag(tile.center(), step * vec2(8.0, -7.0));
    let moved_tile = selected_tile(&preview, plot);
    assert!((moved_tile.left() - tile.left() - 8.0 * step.x).abs() < 0.01);
    assert!((moved_tile.top() - tile.top() + 7.0 * step.y).abs() < 0.01);
    assert_eq!(h.session.stamp().revision, before.revision + 1);

    let moved = h.zones();
    for i in 0..2 {
        assert_eq!(
            moved[i],
            MosaicZoneLayout {
                keys: [64, 73],
                velocities: [63, 117],
                ..zones[i]
            }
        );
    }
    assert_eq!(moved[2..], zones[2..]);
    let silent = rendered_pcm(h.session.document());
    assert!(
        silent
            .iter()
            .flatten()
            .all(|sample| sample.abs() < 0.000001)
    );

    let folder = tempfile::tempdir().unwrap();
    let bundle = folder.path().join("Mosaic map.nota");
    ndms_storage::save_as(h.session.document(), &bundle).unwrap();
    let reopened = ProjectDocument::open(&bundle).unwrap();
    assert_eq!(rendered_pcm(&reopened), silent);
    let reopened = ProjectSession::new(reopened);
    assert_eq!(
        reopened
            .mosaic_zone_layout(reopened.track_id(0).unwrap())
            .unwrap(),
        moved
    );

    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.zones(), zones);
    assert_eq!(rendered_pcm(h.session.document()), audible);
    h.session.redo(h.session.stamp()).unwrap();
    assert_eq!(h.zones(), moved);
}

#[test]
fn mosaic_zone_tone_controls_edit_only_the_selected_layer_and_persist() {
    use eframe::egui::accesskit::{Action, ActionData, ActionRequest};

    let mut h = Harness::new();
    let initial = h.zones();
    for (label, value) in [
        ("Zone root", 72.0),
        ("Zone tune (cents)", 25.0),
        ("Zone gain (dB)", -9.5),
        ("Zone pan", -1.0),
    ] {
        let tree = h.render().platform_output.accesskit_update.unwrap();
        let (target, _) = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label) && node.supports_action(Action::SetValue))
            .unwrap_or_else(|| panic!("missing accessible control: {label}"));
        let (_, commands) = h.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            target: *target,
            action: Action::SetValue,
            data: Some(ActionData::NumericValue(value)),
        })]);
        assert_eq!(commands.len(), 1);
        h.session.apply(h.session.stamp(), &commands).unwrap();

        let (_, stale_commands) = h.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            target: *target,
            action: Action::SetValue,
            data: Some(ActionData::NumericValue(value + 1.0)),
        })]);
        assert!(stale_commands.is_empty());
    }

    let edited = h.zones();
    assert_eq!(
        edited[0],
        MosaicZoneLayout {
            root: 72,
            tune_cents: 25.0,
            gain_db: -9.5,
            pan: -1.0,
            ..initial[0]
        }
    );
    assert_eq!(edited[1..], initial[1..]);
    let pcm = rendered_pcm(h.session.document());
    assert!(pcm.iter().any(|sample| sample[0].abs() > 0.001));
    assert!(pcm.iter().all(|sample| sample[1].abs() < 0.000001));

    let folder = tempfile::tempdir().unwrap();
    let bundle = folder.path().join("Mosaic zone tone.nota");
    ndms_storage::save_as(h.session.document(), &bundle).unwrap();
    let reopened = ProjectDocument::open(&bundle).unwrap();
    assert_eq!(rendered_pcm(&reopened), pcm);
    let reopened = ProjectSession::new(reopened);
    assert_eq!(
        reopened
            .mosaic_zone_layout(reopened.track_id(0).unwrap())
            .unwrap(),
        edited,
    );

    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.zones()[0].pan, initial[0].pan);
    assert!(
        rendered_pcm(h.session.document())
            .iter()
            .any(|sample| sample[1].abs() > 0.001)
    );
    h.session.redo(h.session.stamp()).unwrap();
    assert_eq!(h.zones(), edited);
}

#[test]
fn mosaic_zone_tab_leaves_untouched_values_exactly_as_loaded() {
    use eframe::egui::accesskit::{Action, ActionRequest};

    let mut unexpected = Vec::new();
    for (tune, gain, pan) in [(300.0, -55.0, 0.0), (12.345, -3.123, 0.12345)] {
        let mut h = Harness::new();
        h.session
            .apply(
                h.session.stamp(),
                &[Command::EditMosaic {
                    track: h.track,
                    edit: MosaicEdit::Zone {
                        index: 0,
                        changes: Some(MosaicZoneEdit {
                            tune_cents: Some(tune),
                            gain_db: Some(gain),
                            pan: Some(pan),
                            ..Default::default()
                        }),
                    },
                }],
            )
            .unwrap();

        for label in ["Zone tune (cents)", "Zone gain (dB)", "Zone pan"] {
            let tree = h.render().platform_output.accesskit_update.unwrap();
            let (target, _) = tree
                .nodes
                .iter()
                .find(|(_, node)| {
                    node.label() == Some(label) && node.supports_action(Action::SetValue)
                })
                .unwrap_or_else(|| panic!("missing accessible control: {label}"));
            let (focused, commands) = h.frame(vec![Event::AccessKitActionRequest(ActionRequest {
                target: *target,
                action: Action::Focus,
                data: None,
            })]);
            assert!(commands.is_empty());
            assert_eq!(
                focused.platform_output.accesskit_update.unwrap().focus,
                *target
            );
            let (_, mut commands) = h.frame(vec![Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
            let (after, trailing) = h.frame(vec![]);
            assert_ne!(
                after.platform_output.accesskit_update.unwrap().focus,
                *target
            );
            commands.extend(trailing);
            if !commands.is_empty() {
                unexpected.push((tune, gain, pan, label, commands));
            }
        }
    }

    assert!(
        unexpected.is_empty(),
        "Tab committed untouched values: {unexpected:?}"
    );
}

#[test]
fn mosaic_map_resizes_each_edge_and_drops_a_stale_drag() {
    let mut h = Harness::new();
    let zones = h.zones();
    for (x, y, dk, dv, keys, velocities) in [
        (0.0, 0.5, -3.0, 9.0, [53, 65], [56, 110]),
        (1.0, 0.5, 4.0, 9.0, [53, 69], [56, 110]),
        (0.5, 0.0, 4.0, 9.0, [53, 69], [56, 119]),
        (0.5, 1.0, 4.0, -7.0, [53, 69], [49, 119]),
    ] {
        let output = h.render();
        let plot = plot(&output);
        let tile = selected_tile(&output, plot);
        let from = pos2(egui::lerp(tile.x_range(), x), egui::lerp(tile.y_range(), y));
        h.drag(
            from,
            vec2(plot.width() / 49.0 * dk, -plot.height() / 128.0 * dv),
        );
        let edited = h.zones();
        for i in 0..2 {
            assert_eq!(
                edited[i],
                MosaicZoneLayout {
                    keys,
                    velocities,
                    ..zones[i]
                }
            );
        }
        assert_eq!(edited[2..], zones[2..]);
    }

    let output = h.render();
    let zone_map = plot(&output);
    let tile = selected_tile(&output, zone_map);
    let start = tile.center();
    let end = start + vec2(20.0, -10.0);
    assert!(
        h.frame(vec![Event::PointerMoved(start), button(start, true)])
            .1
            .is_empty()
    );
    assert!(h.frame(vec![Event::PointerMoved(end)]).1.is_empty());
    let before = h.zones();
    h.session
        .apply(
            h.session.stamp(),
            &[Command::SetPan {
                track: h.track,
                value: 0.1,
            }],
        )
        .unwrap();
    assert!(h.frame(vec![button(end, false)]).1.is_empty());
    assert_eq!(h.zones(), before);

    use eframe::egui::accesskit::{Action, ActionRequest};
    let output = h.render();
    let tree = output.platform_output.accesskit_update.unwrap();
    let (release, _) = tree
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Release") && node.supports_action(Action::Click))
        .expect("release view switch");
    let (release_view, changes) = h.frame(vec![Event::AccessKitActionRequest(ActionRequest {
        target: *release,
        action: Action::Click,
        data: None,
    })]);
    assert!(changes.is_empty());
    text_position(&release_view.shapes, "4 · C4");
    let zone_map = plot(&release_view);
    let tile = selected_tile(&release_view, zone_map);
    assert!((tile.top() - zone_map.top() - 17.0 * zone_map.height() / 128.0).abs() < 0.01);
    let keyboard = pos2(
        zone_map.left() + 24.5 * zone_map.width() / 49.0,
        zone_map.bottom() + 5.0,
    );
    assert_eq!(
        h.audition_frame(vec![Event::PointerMoved(keyboard), button(keyboard, true)]),
        Some((0, 60))
    );
    assert_eq!(
        h.audition_frame(vec![Event::PointerMoved(pos2(0.0, 0.0))]),
        Some((0, 60))
    );
    assert_eq!(h.audition_frame(vec![Event::WindowFocused(false)]), None);
}

#[test]
fn saved_mosaic_card_shows_file_progress_and_forgets_the_previous_revision() {
    use ndms_instruments::{MosaicAddress, MosaicLoader};

    let mut h = Harness::new();
    let sample = |level| {
        PreparedAudio::stage(
            Arc::new(Audio {
                sample_rate: 48000,
                frames: vec![[level; 2]; 4096],
            }),
            1,
        )
        .unwrap()
    };
    let text = "mosaic 1\nfile bundleSample:0\nfile bundleSample:1\ngroup\nzone f=0 root=60\nzone f=1 root=64\n";
    let (preview, _) = h
        .session
        .preview_mosaic_program(
            h.session.stamp(),
            Some(h.track),
            "Pair",
            text,
            vec![sample(0.25), sample(-0.25)],
            &[],
        )
        .unwrap();
    h.session.commit_preview(preview).unwrap();
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.zones().len(), 4);
    h.session.redo(h.session.stamp()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Pair.nota");
    ndms_storage::save_as(h.session.document(), &path).unwrap();
    drop(h);
    let mut h = Harness::with_session(ProjectSession::new(ProjectDocument::open(&path).unwrap()));
    assert_eq!(h.zones().len(), 2);
    let (send, receive) = std::sync::mpsc::channel();
    let loader = MosaicLoader::new(Arc::default(), move |address, progress| {
        send.send((address, progress)).unwrap();
    });
    let _renderer = Renderer::prepare_with_mosaic_loading(
        h.session.document(),
        48000,
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        Vec::new(),
        &Default::default(),
        ndms_engine::StreamingPolicy::Memory,
        Some(&loader),
    )
    .unwrap();
    let (target, progress) = receive.try_iter().find(|(_, p)| p.files_done == 1).unwrap();
    let label = "1 / 2 files · 16.0 / 32.0 KiB";
    assert_eq!(progress.fraction(), 0.5);
    assert_eq!(target, MosaicAddress::Track(0));
    h.editor
        .set_mosaic_progress(&h.session, Some((MosaicAddress::Track(1), progress)));
    assert!(find_text_position(&h.render().shapes, label).is_none());
    h.editor
        .set_mosaic_progress(&h.session, Some((target, progress)));
    let output = h.render();
    text_position(&output.shapes, "Loading 50%");
    text_position(&output.shapes, label);
    h.session
        .apply(
            h.session.stamp(),
            &[Command::SetPan {
                track: h.track,
                value: 0.1,
            }],
        )
        .unwrap();
    assert!(find_text_position(&h.render().shapes, label).is_none());
}

#[test]
fn mosaic_card_counts_the_samples_that_the_player_could_not_read() {
    let mut h = Harness::new();
    let folder = tempfile::tempdir().unwrap();
    let mut samples = ndms_mcp::SfzSamples::default();
    for name in ["a.wav", "b.wav"] {
        let audio = Audio {
            sample_rate: 48_000,
            frames: vec![[0.25; 2]; 480],
        };
        let path = folder.path().join(name);
        audio.write_wav_with_channels(&path, 2).unwrap();
        let file = std::fs::File::open(path).unwrap();
        assert!(samples.add(file, || false).unwrap());
    }
    let samples = samples.into_files();
    let second = samples[1].path().to_owned();
    let (preview, _) = h
        .session
        .preview_mosaic_program(
            h.session.stamp(),
            Some(h.track),
            "Two files",
            "mosaic 1\nfile bundleSample:0\nfile bundleSample:1\nzone f=0 root=60\nzone f=1 root=72\n",
            samples,
            &[],
        )
        .unwrap();
    h.session.commit_preview(preview).unwrap();
    let label = "Missing · 1 / 2 files";
    for damaged in [false, true] {
        if damaged {
            std::fs::write(&second, "not audio").unwrap();
        }
        let stamp = h.session.stamp();
        let graph = ndms_realtime::GraphStamp {
            generation: stamp.generation,
            revision: stamp.revision,
        };
        let mut renderer = Renderer::prepare(h.session.document(), 48_000).unwrap();
        h.editor.device_meters =
            crate::playback::DeviceMeters::observe(&mut renderer, graph).unwrap();
        assert_eq!(
            find_text_position(&h.render().shapes, label).is_some(),
            damaged
        );
    }
}

#[test]
fn mosaic_map_numeric_edit_and_live_scope_reach_the_card() {
    use eframe::egui::accesskit::{Action, ActionData, ActionRequest};
    use ndms_realtime::GraphStamp;

    let mut h = Harness::new();
    let initial = h.zones();
    let stamp = h.session.stamp();
    let graph = GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    };
    let mut renderer = Renderer::prepare(h.session.document(), 48_000).unwrap();
    h.editor.device_meters = crate::playback::DeviceMeters::observe(&mut renderer, graph).unwrap();
    let (mut control, mut audio) = ndms_realtime::connect(renderer, graph);
    control.play();
    for _ in 0..4 {
        audio.process(&mut [[0.0; 2]; 128]);
    }
    let mut commands = Vec::new();
    h.editor.refresh(&h.session, Some(h.track));
    let wide = h.ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 1000.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                h.editor.show(ui, &h.session, Some(h.track), &mut commands)
            });
        },
    );
    assert!(commands.is_empty());
    let voices = text_position(&wide.shapes, "1 / 64 voices");
    assert!(voices.x > plot(&wide).right());

    let output = h.render();
    let map = plot(&output);
    // MosaicViews.cs:275.
    assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
        Shape::Rect(rect) if rect.fill == theme::role("Accent")
            && map.contains_rect(rect.rect))));
    assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
        Shape::Rect(rect) if rect.fill == theme::color(theme::AMBER)
            && rect.rect.top() > map.bottom()
            && (rect.rect.left() - map.left() - 24.0 * map.width() / 49.0).abs() < 0.01)));

    let tree = output.platform_output.accesskit_update.unwrap();
    let (target, _) = tree
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Key low") && node.supports_action(Action::SetValue))
        .expect("Key low is accessible as a numeric control");
    let (_, commands) = h.frame(vec![Event::AccessKitActionRequest(ActionRequest {
        target: *target,
        action: Action::SetValue,
        data: Some(ActionData::NumericValue(54.0)),
    })]);
    h.session.apply(h.session.stamp(), &commands).unwrap();
    let edited = h.zones();
    assert_eq!(edited[0].keys, [54, 65]);
    assert_eq!(edited[1..], initial[1..]);
    let stale = h.render();
    assert!(!stale.shapes.iter().any(|shape| matches!(&shape.shape,
        Shape::Rect(rect) if rect.fill == theme::role("Accent")
            && map.contains_rect(rect.rect))));

    let view = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|registration| registration.kind == KIND)
        .unwrap()
        .parameters
        .iter()
        .position(|parameter| parameter.id == "view")
        .unwrap();
    let device = h
        .session
        .device_id(h.track, DeviceKind::Instrument, 0)
        .unwrap();
    h.session
        .apply(
            h.session.stamp(),
            &[Command::SetDeviceParameter {
                device,
                index: view,
                value: 1.0,
            }],
        )
        .unwrap();
    let mini = h.render();
    assert!(
        mini.shapes.iter().any(|shape| matches!(&shape.shape,
        Shape::Rect(rect) if rect.fill == theme::color(theme::WELL) && rect.rect.height() == 47.0))
    );
    assert!(crate::devices_editor::tests::find_text_position(&mini.shapes, "Key low").is_none());
}

#[test]
fn mosaic_waveform_edits_four_markers_with_undo_and_persistence() {
    use std::time::{Duration, Instant};

    use ndms_session::MosaicLoop;

    fn wave(h: &mut Harness) -> Rect {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let output = h.render();
            if let Some(rect) = output.shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Rect(shape)
                    if shape.fill == theme::color(theme::WELL) && shape.rect.height() == 96.0 =>
                {
                    Some(shape.rect.shrink(7.0))
                }
                _ => None,
            }) {
                assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
                    Shape::LineSegment { points, stroke } if stroke.color == theme::role("VizInk") // SamplerViews.cs:541
                        && rect.contains(points[0]) && points[0].y != points[1].y)));
                let tree = output.platform_output.accesskit_update.unwrap();
                for name in ["Sample start", "Sample end", "Loop start", "Loop end"] {
                    assert!(
                        tree.nodes
                            .iter()
                            .any(|(_, node)| node.label() == Some(name)),
                        "{name}"
                    );
                }
                return rect;
            }
            assert!(Instant::now() < deadline, "Mosaic waveform did not load");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    let mut h = Harness::new();
    h.session
        .apply(
            h.session.stamp(),
            &[Command::EditMosaic {
                track: h.track,
                edit: MosaicEdit::Zone {
                    index: 0,
                    changes: Some(MosaicZoneEdit {
                        loop_mode: Some(MosaicLoop::Forward),
                        ..Default::default()
                    }),
                },
            }],
        )
        .unwrap();
    let read = |session: &ProjectSession, zone| {
        session
            .command_snapshot()
            .mosaic_zone_sample(session.track_id(0).unwrap(), zone)
            .unwrap()
            .unwrap()
            .markers
    };
    let defaults = [0.0, -1.0, -1.0, -1.0];
    let mut expected = defaults;
    assert_eq!(read(&h.session, 0), defaults);

    for (index, (edge, offset, y, value)) in [
        (0.0, 0.125, 0.25, 600.0),
        (1.0, -0.125, 0.25, 4200.0),
        (0.125, 0.125, 0.75, 1200.0),
        (0.875, -0.125, 0.75, 3600.0),
    ]
    .into_iter()
    .enumerate()
    {
        let plot = wave(&mut h);
        let from = pos2(
            egui::lerp(plot.x_range(), edge),
            egui::lerp(plot.y_range(), y),
        );
        let before = h.session.stamp();
        let preview = h.drag(from, vec2(plot.width() * offset, 0.0));
        let marker_x = from.x + plot.width() * offset;
        assert!(preview.shapes.iter().any(|shape| matches!(&shape.shape,
            Shape::LineSegment { points, stroke }
                if stroke.width == 1.5 && (points[0].x - marker_x).abs() < 0.01
                    && points[0].x == points[1].x && (points[0].y - points[1].y).abs() == plot.height())));
        expected[index] = value;
        assert_eq!(h.session.stamp().revision, before.revision + 1);
        assert_eq!(read(&h.session, 0), expected);
        assert_eq!(read(&h.session, 1), defaults);
    }

    let plot = wave(&mut h);
    let start = pos2(egui::lerp(plot.x_range(), 0.125), plot.top() + 10.0);
    let end = start + vec2(20.0, 0.0);
    assert!(
        h.frame(vec![Event::PointerMoved(start), button(start, true)])
            .1
            .is_empty()
    );
    assert!(h.frame(vec![Event::PointerMoved(end)]).1.is_empty());
    h.session
        .apply(
            h.session.stamp(),
            &[Command::SetPan {
                track: h.track,
                value: 0.1,
            }],
        )
        .unwrap();
    assert!(h.frame(vec![button(end, false)]).1.is_empty());
    assert_eq!(read(&h.session, 0), expected);
    h.session.undo(h.session.stamp()).unwrap();
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(read(&h.session, 0), [600.0, 4200.0, 1200.0, -1.0]);
    h.session.redo(h.session.stamp()).unwrap();
    assert_eq!(read(&h.session, 0), expected);

    let folder = tempfile::tempdir().unwrap();
    let bundle = folder.path().join("Mosaic waveform.nota");
    ndms_storage::save_as(h.session.document(), &bundle).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    assert_eq!(read(&reopened, 0), expected);
    assert_eq!(read(&reopened, 1), defaults);
}

/// MosaicWaveSection.cs 73 and 74 writes "Loading…" inside the view, whose size is fixed.
#[test]
fn f1121_what_follows_the_mosaic_waveform_stays_in_place_when_it_arrives() {
    use crate::devices_editor::tests::find_text_position;
    use ndms_session::MosaicLoop;

    let cases = [
        (MosaicLoop::Off, ["Sample start", "Sample end"]),
        (MosaicLoop::PingPong, ["Sample end", "Loop end"]),
    ];
    for (mode, markers) in cases {
        let mut h = Harness::new();
        let edit = Command::EditMosaic {
            track: h.track,
            edit: MosaicEdit::Zone {
                index: 0,
                changes: Some(MosaicZoneEdit {
                    loop_mode: Some(mode),
                    ..Default::default()
                }),
            },
        };
        h.session.apply(h.session.stamp(), &[edit]).unwrap();
        // Tall enough for the whole card.
        let mut draw = || {
            let (ctx, editor) = (&h.ctx, &mut h.editor);
            frame_with_events_at_height(ctx, editor, &h.session, h.track, vec![], 4000.0)
                .0
                .shapes
        };
        let loading = draw();
        text_position(&loading, "Loading waveform…");
        let below = |shapes: &[_]| markers.map(|text| text_position(shapes, text).y);
        let before = below(&loading);
        let loaded = loop {
            let shapes = draw();
            if find_text_position(&shapes, "Loading waveform…").is_none() {
                break shapes;
            }
            std::thread::yield_now();
        };
        assert!(find_text_position(&loaded, "Waveform unavailable").is_none());
        assert_eq!(below(&loaded), before);
    }
}

#[test]
fn mosaic_waveform_edits_large_stereo_sample_after_reopen() {
    use eframe::egui::accesskit::{Action, ActionData, ActionRequest};

    let frames = 9_000_000;
    let mut pcm = vec![[0.0, 0.0]; frames];
    pcm[frames - 1] = [-0.75, 0.5];
    let h = Harness::with_sample(
        Audio {
            sample_rate: 48_000,
            frames: pcm,
        },
        2,
    );

    let folder = tempfile::tempdir().unwrap();
    let bundle = folder.path().join("Large Mosaic waveform.nota");
    ndms_storage::save_as(h.session.document(), &bundle).unwrap();
    drop(h);
    let reopened = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
    let mut h = Harness::with_session(reopened);
    let field = loop {
        let output = h.render();
        assert!(
            find_text_position(&output.shapes, "Waveform unavailable").is_none(),
            "reopened stereo waveform failed to load"
        );
        let tree = output.platform_output.accesskit_update.unwrap();
        if let Some((field, node)) = tree.nodes.iter().find(|(_, node)| {
            node.label() == Some("Sample end") && node.supports_action(Action::SetValue)
        }) {
            assert_eq!(node.numeric_value(), Some(frames as f64));
            assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
                Shape::LineSegment { points, stroke } if stroke.color == theme::role("VizInk") // SamplerViews.cs:541
                    && (points[0].y - points[1].y).abs() > 45.0)));
            break *field;
        }
        assert!(
            find_text_position(&output.shapes, "Loading waveform…").is_some(),
            "reopened stereo waveform stopped loading before Sample end appeared"
        );
        std::thread::yield_now();
    };
    let end = (frames - 128) as f64;
    let (_, commands) = h.frame(vec![Event::AccessKitActionRequest(ActionRequest {
        target: field,
        action: Action::SetValue,
        data: Some(ActionData::NumericValue(end)),
    })]);
    assert_eq!(commands.len(), 1);
    h.session.apply(h.session.stamp(), &commands).unwrap();
    let markers = h
        .session
        .command_snapshot()
        .mosaic_zone_sample(h.track, 0)
        .unwrap()
        .unwrap()
        .markers;
    assert_eq!(markers, [0.0, end, -1.0, -1.0]);
}

impl Harness {
    fn edit_number(&mut self, label: &str, value: f64) {
        use eframe::egui::accesskit::{Action, ActionData, ActionRequest};
        let tree = self.render().platform_output.accesskit_update.unwrap();
        let (target, _) = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label) && node.supports_action(Action::SetValue))
            .unwrap_or_else(|| panic!("missing control {label}"));
        let (_, commands) = self.frame(vec![Event::AccessKitActionRequest(ActionRequest {
            target: *target,
            action: Action::SetValue,
            data: Some(ActionData::NumericValue(value)),
        })]);
        assert_eq!(commands.len(), 1, "{label}");
        self.session
            .apply_manual(self.session.stamp(), &commands)
            .unwrap();
    }

    fn click_edit(&mut self, label: &str) {
        let pos = text_position(&self.render().shapes, label);
        let (_, commands) = self.frame(vec![
            Event::PointerMoved(pos),
            button(pos, true),
            button(pos, false),
        ]);
        assert_eq!(commands.len(), 1, "{label}");
        self.session
            .apply_manual(self.session.stamp(), &commands)
            .unwrap();
    }
}

#[test]
fn mosaic_layers_edit_round_robin_and_group_exclusions_as_single_gestures() {
    let mut h = Harness::new();
    let before = h.session.mosaic_layout(h.track).unwrap();
    let panel = h.render();
    h.click(text_position(&panel.shapes, "Groups"));
    h.edit_number("Group gain (dB)", -6.5);
    h.edit_number("Group tune (cents)", 14.);
    h.edit_number("Seq len", 3.);
    h.click_edit("No repeat");
    h.edit_number("Exclusive group", 24.);
    h.edit_number("Off by", 12.);
    let layout = h.session.mosaic_layout(h.track).unwrap();
    let group = &layout.groups[0];
    assert_eq!(
        (
            group.gain_db,
            group.tune_cents,
            group.steps,
            group.round_robin
        ),
        (-6.5, 14., 3, 2)
    );
    assert_eq!(layout.groups[1], before.groups[1]);
    for i in [0, 1, 3] {
        assert_eq!(
            (layout.zones[i].exclusive_group, layout.zones[i].off_by),
            (24, 12)
        );
    }
    assert_eq!(layout.zones[2], before.zones[2]);
    h.click_edit("Clear exclusions");
    assert_eq!(h.zones(), before.zones);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.zones(), layout.zones);
    h.session.redo(h.session.stamp()).unwrap();
    assert_eq!(h.zones(), before.zones);
    h.click_edit("+ Group");
    let panel = h.render();
    text_position(&panel.shapes, "3 · Group 3");
    h.click(text_position(&panel.shapes, "Zones"));
    h.edit_number("RR step", 3.);
    assert_eq!(h.zones()[0].step, 3);
    let panel = h.render();
    h.click(text_position(&panel.shapes, "1 · Group 1"));
    h.render();
    h.click_edit("3 · Group 3");
    h.click_edit("Release trigger");
    assert_eq!(h.zones()[0].group, 2);
    assert!(h.zones()[0].release);
    assert_eq!(h.zones()[1..], before.zones[1..]);
    h.session.undo(h.session.stamp()).unwrap();
    assert!(!h.zones()[0].release);
}

impl Harness {
    fn import(&mut self, paths: Vec<std::path::PathBuf>) {
        let device = self
            .session
            .device_id(self.track, DeviceKind::Instrument, 0)
            .unwrap();
        let key = (
            self.session.stamp(),
            Target::Track {
                track: self.track,
                device,
            },
        );
        self.editor.mosaic.import = Some(import::Import::choosing(key, async move { Some(paths) }));
    }

    fn wait_for(&mut self, label: &str) -> FullOutput {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let panel = self.render();
            if crate::devices_editor::tests::find_text_position(&panel.shapes, label).is_some() {
                return panel;
            }
            if std::time::Instant::now() > deadline {
                let labels: Vec<_> = panel
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        Shape::Text(t) => Some(t.galley.text()),
                        _ => None,
                    })
                    .collect();
                panic!("waiting for {label} in {labels:?}");
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

fn synthetic_wav(path: &std::path::Path) {
    Audio {
        sample_rate: 48_000,
        frames: (0..8192)
            .map(|i| [0.2 * (i as f32 * 0.03425).sin(); 2])
            .collect(),
    }
    .write_wav(path)
    .unwrap();
}

#[test]
fn mosaic_file_import_replaces_only_after_confirmation_and_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let files = ["Pulse_C4.wav", "Pulse_F4.wav"].map(|name| dir.path().join(name));
    for file in &files {
        synthetic_wav(file);
    }
    let mut h = Harness::new();
    let original = h.zones();
    let stamp = h.session.stamp();
    text_position(&h.render().shapes, "Load files…");
    h.import(files.to_vec());
    let ready = h.wait_for("Replace program");
    assert_eq!(h.session.stamp(), stamp);
    h.click(text_position(&ready.shapes, "Cancel"));
    assert_eq!(h.zones(), original);
    h.import(files.to_vec());
    h.wait_for("Replace program");
    h.click_edit("Replace program");
    let updated = h.zones();
    assert_eq!(updated.iter().map(|z| z.root).collect::<Vec<_>>(), [60, 65]);
    let pcm = rendered_pcm(h.session.document());
    assert!(pcm.iter().flatten().any(|v| v.abs() > 0.001));
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.zones(), original);
    h.session.redo(h.session.stamp()).unwrap();
    assert_eq!(h.zones(), updated);
    let save_dir = tempfile::tempdir().unwrap();
    let path = save_dir.path().join("import.nota");
    ndms_storage::save_as(h.session.document(), &path).unwrap();
    drop(dir);
    assert_eq!(rendered_pcm(&ProjectDocument::open(&path).unwrap()), pcm);
}

#[test]
fn mosaic_sfz_requires_selected_samples_and_drops_stale_completions() {
    let dir = tempfile::tempdir().unwrap();
    let sfz = dir.path().join("synthetic.sfz");
    std::fs::write(
        &sfz,
        "<region> sample=pulse.wav key=58 ampeg_sustain=25 bend_up=1200 cutoff=200",
    )
    .unwrap();
    let wave = dir.path().join("pulse.wav");
    synthetic_wav(&wave);
    let mut h = Harness::new();
    let stamp = h.session.stamp();
    let original = h.zones();
    h.import(vec![sfz.clone()]);
    let failed = h.wait_for("Dismiss");
    h.click(text_position(&failed.shapes, "Dismiss"));
    assert_eq!(h.session.stamp(), stamp);
    assert_eq!(h.zones(), original);
    h.import(vec![sfz.clone(), wave.clone()]);
    h.wait_for("Replace program");
    h.edit_number("Zone root", 72.);
    let fresh = h.render();
    text_position(&fresh.shapes, "Load files…");
    assert!(
        crate::devices_editor::tests::find_text_position(&fresh.shapes, "Replace program")
            .is_none()
    );
    assert_eq!(h.zones()[0].root, 72);
    h.import(vec![sfz, wave]);
    h.wait_for("Replace program");
    h.click_edit("Replace program");
    assert_eq!(h.zones().len(), 1);
    assert_eq!(h.zones()[0].root, 58);
    let doc = h.session.document();
    let state = doc.manifest()["tracks"][0]["instrument"]["state"]
        .as_str()
        .unwrap();
    let values = ndms_instruments::parameter_values(KIND, doc.staged_plugin_bytes(state)).unwrap();
    let parameters = ndms_instruments::REGISTRATIONS
        .iter()
        .find(|entry| entry.kind == KIND)
        .unwrap()
        .parameters;
    for (id, expected) in [
        ("sustain", 0.25),
        ("bendrange", 0.5),
        ("filtertype", 1. / 3.),
        ("cutoff", 1. / 3.),
    ] {
        let index = parameters.iter().position(|p| p.id == id).unwrap();
        assert!(
            (values[index] - expected).abs() < 1e-6,
            "{id} = {}",
            values[index]
        );
    }
}

#[test]
fn mosaic_rack_import_only_replaces_the_confirmed_chain() {
    use ndms_racks::RackKind;
    for (kind, outer_chain) in [
        (RackKind::Instrument, None),
        (RackKind::Drum, None),
        (RackKind::Drum, Some(1)),
    ] {
        check_rack_import(kind, outer_chain);
    }
}

fn check_rack_import(kind: ndms_racks::RackKind, outer_chain: Option<usize>) {
    use ndms_racks::{Chain, Child, RackKind, RackState};
    let mut state = RackState::empty(kind);
    for index in 0..2 {
        state.chains.push(Chain {
            trigger: if kind == RackKind::Drum {
                36 + index
            } else {
                -1
            },
            instrument: Child {
                kind: KIND,
                ..Default::default()
            },
            ..Default::default()
        });
    }
    if let Some(outer) = outer_chain {
        let mut root = RackState::empty(RackKind::Instrument);
        root.chains.resize_with(outer, Chain::default);
        root.chains.push(Chain {
            instrument: Child {
                kind: 4,
                payload: ndms_racks::Payload::Rack(Box::new(state)),
                ..Child::default()
            },
            ..Chain::default()
        });
        state = root;
    }
    let code = if state.kind == RackKind::Drum { 4 } else { 3 };
    let (doc, reference) = ProjectDocument::new()
        .with_plugin_state(&state.encode().unwrap())
        .unwrap();
    let mut session = ProjectSession::new(
        doc.with_manifest(json!({
            "formatVersion":39, "tracks":[{"type":1,"instrument":{"kind":code,"state":reference}}]
        }))
        .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let target = Target::Rack {
        rack,
        outer_chain,
        chain: 1,
    };
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Pulse_C4.wav");
    synthetic_wav(&file);
    let mut editor = Editor::default();
    let ctx = test_context();
    let mut commands = Vec::new();
    let mut draw = |editor: &mut Editor, events| {
        ctx.run(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    editor.show(ui, &session, target, &[], &mut commands, Live::default());
                });
            },
        )
    };
    text_position(&draw(&mut editor, vec![]).shapes, "Load files…");
    editor.import = Some(import::Import::choosing(
        (session.stamp(), target),
        async move { Some(vec![file]) },
    ));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let pos = loop {
        let panel = draw(&mut editor, vec![]);
        if let Some(pos) =
            crate::devices_editor::tests::find_text_position(&panel.shapes, "Replace program")
        {
            break pos;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    draw(
        &mut editor,
        vec![Event::PointerMoved(pos), button(pos, true)],
    );
    draw(&mut editor, vec![button(pos, false)]);
    assert_eq!(commands.len(), 1);
    session.apply(session.stamp(), &commands).unwrap();
    assert!(
        session
            .rack_mosaic_zone_layout_at(rack, outer_chain, 0)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        session
            .rack_mosaic_zone_layout_at(rack, outer_chain, 1)
            .unwrap()[0]
            .root,
        60
    );
    session.undo(session.stamp()).unwrap();
    assert!(
        session
            .rack_mosaic_zone_layout_at(rack, outer_chain, 1)
            .unwrap()
            .is_empty()
    );
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session
            .rack_mosaic_zone_layout_at(rack, outer_chain, 1)
            .unwrap()[0]
            .root,
        60
    );
}

#[test]
fn mosaic_layer_curves_edit_the_shared_release_and_velocity_without_changing_zones() {
    let mut h = Harness::new();
    let original = h.zones();
    let parameters = |doc: &ProjectDocument| {
        let values = ndms_instruments::read_parameter_values(
            doc,
            &doc.manifest()["tracks"][0]["instrument"],
        )
        .unwrap();
        let reg = ndms_instruments::REGISTRATIONS
            .iter()
            .find(|r| r.kind == KIND)
            .unwrap();
        ["relon", "relvol", "rellen", "velcurve"]
            .map(|id| values[reg.parameters.iter().position(|p| p.id == id).unwrap()])
    };
    let dry = rendered_pcm(h.session.document());
    let panel = h.render();
    h.click(text_position(&panel.shapes, "Groups"));
    h.click_edit("Release samples");
    h.edit_number("Release volume (dB)", -15.);
    h.edit_number("dB after 2 s", -12.);
    let before = parameters(h.session.document());
    assert_eq!(before, [0., 0.5, 0.5, 0.5]);
    let velocity = h
        .render()
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Rect(r) if r.rect.height() == 34. && r.fill == theme::color(theme::WELL) => {
                Some(r.rect.center())
            }
            _ => None,
        })
        .next_back()
        .unwrap();
    h.drag(velocity, vec2(0., 17.));
    assert_eq!(parameters(h.session.document()), [0., 0.5, 0.5, 0.75]);
    assert_eq!(h.zones(), original);
    let hard = rendered_pcm(h.session.document());
    assert_ne!(dry, hard);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(parameters(h.session.document()), before);
    assert_eq!(rendered_pcm(h.session.document()), dry);
    h.session.redo(h.session.stamp()).unwrap();
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("curves.nota");
    ndms_storage::save_as(h.session.document(), &file).unwrap();
    let reopened = ProjectDocument::open(&file).unwrap();
    assert_eq!(parameters(&reopened), [0., 0.5, 0.5, 0.75]);
    assert_eq!(rendered_pcm(&reopened), hard);
}

#[test]
fn mosaic_group_exclusion_stops_the_other_layer_on_the_next_note() {
    let session = Harness::new().session;
    let doc = session.document().clone();
    let mut manifest = doc.manifest().clone();
    // 60 only starts layer one, 67 only starts layer two.
    manifest["tracks"][0]["midiClips"][0]["notes"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "pitch":67,"start":0.03,"length":0.5,"velocity":0.60
        }));
    let mut h = Harness::with_session(ProjectSession::new(doc.with_manifest(manifest).unwrap()));
    let panel = h.render();
    h.click(text_position(&panel.shapes, "Groups"));
    h.edit_number("Off by", 9.);
    let panel = h.render();
    h.click(text_position(&panel.shapes, "1 · Group 1"));
    let panel = h.render();
    h.click(text_position(&panel.shapes, "2 · Group 2"));
    h.edit_number("Group gain (dB)", -24.);
    let before = rendered_pcm(h.session.document());
    h.edit_number("Exclusive group", 9.);
    let after = rendered_pcm(h.session.document());
    assert_eq!(before[..512], after[..512]);
    let level = |pcm: &[[f32; 2]]| {
        pcm[1600..]
            .iter()
            .flatten()
            .map(|value| value.abs())
            .sum::<f32>()
    };
    assert!(level(&before) > 0.1 && level(&after) < 0.2 * level(&before));
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(rendered_pcm(h.session.document()), before);
    h.session.redo(h.session.stamp()).unwrap();
    assert_eq!(rendered_pcm(h.session.document()), after);
}

// Reuse the generated SoundFont bytes without relying on the MCP host test module.
include!("../../../../../crates/mcp/tests/support/synthetic_sf2.rs");

#[test]
fn mosaic_soundfont_failure_keeps_the_program_and_a_retry_embeds_the_samples() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("tone.sf2");
    std::fs::write(&file, b"not an SF2").unwrap();
    let mut h = Harness::new();
    let before = h.zones();
    let stamp = h.session.stamp();
    h.import(vec![file.clone()]);
    let failed = h.wait_for("Dismiss");
    h.click(text_position(&failed.shapes, "Dismiss"));
    assert_eq!(h.session.stamp(), stamp);
    assert_eq!(h.zones(), before);

    std::fs::write(&file, synthetic_sf2()).unwrap();
    h.import(vec![file]);
    h.wait_for("Replace program");
    drop(dir);
    h.click_edit("Replace program");
    assert_eq!(h.zones().len(), 1);
    let pcm = rendered_pcm(h.session.document());
    assert!(pcm.iter().flatten().any(|v| v.abs() > 0.001));
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.zones(), before);
    h.session.redo(h.session.stamp()).unwrap();
    assert_eq!(rendered_pcm(h.session.document()), pcm);
}

#[test]
fn zone_rail_follows_the_selected_take_across_trigger_undo_and_redo() {
    let mut h = Harness::new();
    let before = h.zones();
    let open = h.render();
    text_position(&open.shapes, "C4 · Group 1 · rr 1/2");
    text_position(&open.shapes, "Keys G♯3–F4 · Vel 56–110");
    h.click(text_position(&open.shapes, "Next"));
    text_position(&h.render().shapes, "C♯4 · Group 1 · rr 2/2");
    h.click_edit("Release trigger");
    text_position(&h.render().shapes, "C♯4 · release");
    let mut expected = before.clone();
    expected[1].release = true;
    assert_eq!(h.zones(), expected);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(h.zones(), before);
    text_position(&h.render().shapes, "C♯4 · Group 1 · rr 2/2");
    h.session.redo(h.session.stamp()).unwrap();
    text_position(&h.render().shapes, "C♯4 · release");
    let next = text_position(&h.render().shapes, "Next");
    // Deliver motion before pressing so the scroll area does not drag with the pointer.
    assert!(h.frame(vec![Event::PointerMoved(next)]).1.is_empty());
    h.click(next);
    text_position(&h.render().shapes, "4 · C4");
    let prev = text_position(&h.render().shapes, "Prev");
    h.click(prev);
    text_position(&h.render().shapes, "2 · C♯4");
    text_position(&h.render().shapes, "Xf vel 12");
    h.edit_number("Zone gain (dB)", -7.5);
    expected[1].gain_db = -7.5;
    assert_eq!(h.zones(), expected);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("zone.nota");
    ndms_storage::save_as(h.session.document(), &path).unwrap();
    let reopened =
        Harness::with_session(ProjectSession::new(ProjectDocument::open(&path).unwrap()));
    assert_eq!(reopened.zones(), expected);
}

#[test]
fn voices_rail_changes_playback_without_editing_the_selected_zone() {
    let mut h = Harness::new();
    let zones = h.zones();
    let pcm = rendered_pcm(h.session.document());
    let header = text_position(&h.render().shapes, "Voices");
    h.click(header);
    h.click_edit("Mono");
    let parameters = |session: &ProjectSession| {
        let doc = session.document();
        ndms_instruments::read_parameter_values(doc, &doc.manifest()["tracks"][0]["instrument"])
            .unwrap()
    };
    let values = parameters(&h.session);
    assert_eq!(values[11], 0.5);
    h.click_edit("Choke");
    assert_eq!(parameters(&h.session)[11], 1.0);
    h.click_edit("Poly 64");
    h.click_edit("CC64");
    assert_eq!(parameters(&h.session)[26], 0.0);
    h.edit_number("Volume %", 0.0);
    let muted = rendered_pcm(h.session.document());
    assert_ne!(muted, pcm);
    assert!(muted.iter().flatten().all(|v| *v == 0.0));
    assert_eq!(h.zones(), zones);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(rendered_pcm(h.session.document()), pcm);
    h.session.redo(h.session.stamp()).unwrap();
    assert_eq!(rendered_pcm(h.session.document()), muted);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("voices.nota");
    ndms_storage::save_as(h.session.document(), &path).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    assert_eq!(parameters(&reopened), parameters(&h.session));
    assert_eq!(rendered_pcm(reopened.document()), muted);
}

#[test]
fn f2014_mosaic_types_release_and_velocity_curves_without_moving_zones() {
    use crate::devices_editor::effect_panel::tests::{click, key};
    use egui::{Key, Modifiers, PointerButton};
    let mut h = Harness::new();
    let original = h.session.document().manifest().clone();
    let zones = h.zones();
    let panel = h.render();
    h.click(text_position(&panel.shapes, "Groups"));
    for (slot, text, expected) in [(0, "-9 dB", 0.375), (1, "+50 hard", 0.75)] {
        let at = h
            .render()
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Rect(r) if r.rect.height() == 34. && r.fill == theme::color(theme::WELL) => {
                    Some(r.rect.center())
                }
                _ => None,
            })
            .nth(slot)
            .unwrap();
        assert!(
            h.frame(click(at, PointerButton::Primary, Modifiers::ALT))
                .1
                .is_empty()
        );
        h.frame(vec![]);
        assert!(h.ctx.wants_keyboard_input());
        h.frame(vec![Event::Text(text.into())]);
        let edits = h.frame(key(Key::Enter, Modifiers::NONE)).1;
        assert!(
            matches!(&edits[..],[Command::SetDeviceParameter{value,..}] if (*value-expected).abs()<1e-6),
            "{edits:?}"
        );
        h.session.apply_manual(h.session.stamp(), &edits).unwrap();
    }
    let after = h.session.document().manifest().clone();
    assert_eq!(h.zones(), zones);
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("typed.nota");
    ndms_storage::save_as(h.session.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    // Saving embeds the imported sample. Compare the decoded state and audio.
    let values = |doc: &ProjectDocument| {
        ndms_instruments::read_parameter_values(doc, &doc.manifest()["tracks"][0]["instrument"])
            .unwrap()
    };
    assert_eq!(values(&reopened), values(h.session.document()));
    assert_eq!(rendered_pcm(&reopened), rendered_pcm(h.session.document()));
    for _ in 0..2 {
        h.session.undo(h.session.stamp()).unwrap();
    }
    assert_eq!(h.session.document().manifest(), &original);
    for _ in 0..2 {
        h.session.redo(h.session.stamp()).unwrap();
    }
    assert_eq!(h.session.document().manifest(), &after);
}

#[test]
fn mosaic_locate_soundfont_requires_a_confirmed_selection_and_keeps_the_map() {
    use std::fs;
    let folder = tempfile::tempdir().unwrap();
    let moved = folder.path().join("Name 1.sf2");
    let other = folder.path().join("Other.sf2");
    fs::write(&moved, synthetic_sf2()).unwrap();
    fs::write(&other, b"not an SF2").unwrap();
    let text = "mosaic 1\nsource sf2 D:\\Fonts\\Name%201.SF2 0:5\npidx 0\n\
                file D:\\Fonts\\Name%201.SF2 sf2=0\nzone f=0 root=57 gain=-3 s=100\n";
    let state = ndms_instruments::with_mosaic_program(None, text).unwrap();
    let (doc, reference) = ProjectDocument::new().with_plugin_state(&state).unwrap();
    let doc = doc.with_manifest(json!({
        "formatVersion":39, "tracks":[{"type":1,"instrument":{"kind":17,"state":reference},"midiClips":[{
            "startBeat":0,"lengthBeats":1,"notes":[{"pitch":60,"start":0,"length":1,"velocity":0.8}]
        }]}]
    })).unwrap();
    let output = tempfile::tempdir().unwrap();
    let original = output.path().join("Original.nota");
    ndms_storage::save_as(&doc, &original).unwrap();
    let mut h = Harness::with_session(ProjectSession::new(
        ProjectDocument::open(&original).unwrap(),
    ));
    let stamp = h.session.stamp();
    let zones = h.zones();
    let silent = rendered_pcm(h.session.document());
    assert!(silent.iter().flatten().all(|&v| v == 0.));
    let panel = h.render();
    text_position(&panel.shapes, "External SF2 · Name 1.SF2");
    let select = |h: &mut Harness, files| {
        let pos = text_position(&h.render().shapes, "Locate SF2…");
        h.click(pos);
        h.editor
            .mosaic
            .import
            .as_mut()
            .unwrap()
            .select_for_test(files);
    };
    select(&mut h, vec![other.clone()]);
    let failed = h.wait_for("Dismiss");
    h.click(text_position(&failed.shapes, "Dismiss"));
    select(&mut h, vec![moved.clone()]);
    let ready = h.wait_for("Relink & copy");
    h.click(text_position(&ready.shapes, "Cancel"));
    assert_eq!(h.session.stamp(), stamp);
    select(&mut h, vec![other, moved.clone()]);
    let ready = h.wait_for("Relink & copy");
    text_position(&ready.shapes, "Name 1.sf2");
    assert_eq!(rendered_pcm(h.session.document()), silent);
    h.click_edit("Relink & copy");
    assert_eq!(h.zones(), zones);
    text_position(&h.render().shapes, "WAV copy · Name 1.sf2");
    let restored = rendered_pcm(h.session.document());
    assert!(restored.iter().flatten().any(|v| v.abs() > 0.001));
    fs::write(&moved, b"changed").unwrap();
    assert_eq!(rendered_pcm(h.session.document()), restored);
    h.session.undo(h.session.stamp()).unwrap();
    assert_eq!(rendered_pcm(h.session.document()), silent);
    h.session.redo(h.session.stamp()).unwrap();
    let saved = output.path().join("Saved.nota");
    ndms_storage::save_as(h.session.document(), &saved).unwrap();
    drop(folder);
    let reopened = ProjectDocument::open(&saved).unwrap();
    assert_eq!(rendered_pcm(&reopened), restored);
    assert_eq!(
        rendered_pcm(&ProjectDocument::open(&original).unwrap()),
        silent
    );
}

#[test]
fn mosaic_portable_imports_do_not_follow_moved_sources_or_replace_a_lost_copy() {
    use std::fs;

    for ext in ["sf2", "sfz"] {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path();
        let source = dir.join(format!("Test.{ext}"));
        let wav = dir.join("selected.wav");
        let inputs = if ext == "sf2" {
            fs::write(&source, synthetic_sf2()).unwrap();
            vec![source.clone()]
        } else {
            fs::write(&source, "<region> sample=selected.wav key=60").unwrap();
            synthetic_wav(&wav);
            vec![source.clone(), wav.clone()]
        };
        let mut h = Harness::new();
        h.import(inputs);
        h.wait_for("Replace program");
        h.click_edit("Replace program");
        let pcm = rendered_pcm(h.session.document());
        assert!(pcm.iter().flatten().any(|s| s.abs() > 0.001));
        let bundle = dir.join("Portable.nota");
        ndms_storage::save_as(h.session.document(), &bundle).unwrap();
        let moved = dir.join(format!("Moved.{ext}"));
        fs::rename(&source, &moved).unwrap();
        fs::write(&source, b"replacement").unwrap();
        let reopened = ProjectDocument::open(&bundle).unwrap();
        let sample = &reopened.manifest()["tracks"][0]["instrument"]["mosaicSamples"][0]["sample"];
        let copy = reopened.resolve_sample(sample.as_str().unwrap()).unwrap();
        assert_eq!(rendered_pcm(&reopened), pcm);
        fs::remove_file(&copy).unwrap();

        let doc = ProjectDocument::open(&bundle).unwrap();
        let mut h = Harness::with_session(ProjectSession::new(doc));
        let silent = rendered_pcm(h.session.document());
        assert!(silent.iter().flatten().all(|&v| v == 0.));
        let stamp = h.session.stamp();
        h.wait_for("Sample unavailable");
        h.import(if ext == "sf2" {
            vec![moved]
        } else {
            vec![moved, wav]
        });
        h.wait_for("Replace program");
        assert_eq!(h.session.stamp(), stamp);
        assert_eq!(rendered_pcm(h.session.document()), silent);
        h.click_edit("Replace program");
        assert_eq!(rendered_pcm(h.session.document()), pcm);
        h.session.undo(h.session.stamp()).unwrap();
        assert_eq!(rendered_pcm(h.session.document()), silent);
        h.session.redo(h.session.stamp()).unwrap();
        let recovered = dir.join("Recovered.nota");
        ndms_storage::save_as(h.session.document(), &recovered).unwrap();
        assert_eq!(
            rendered_pcm(&ProjectDocument::open(&recovered).unwrap()),
            pcm
        );
    }
}
